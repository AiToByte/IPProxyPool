//! Compose the gateway in startup dependency order.

use super::{config::env_u32_clamped, lifecycle, listeners, routing, tenants, workers};
use crate::{
    admin::{AdminState, AutotuneConfig},
    bandit::{LinUCBEngine, DEFAULT_ALPHA},
    connect,
    gateway::SmartProxyGateway,
    health,
    metrics::MetricsRegistry,
    startup_config,
    telemetry::{TelemetryEvent, TelemetryPublisher, TELEMETRY_CHANNEL_CAP},
};
use dashmap::DashMap;
use pingora_core::server::Server;
use redis::aio::ConnectionManager;
use std::{
    sync::{atomic::AtomicU64, Arc},
    time::Duration,
};

const REDIS_URL: &str = "redis://127.0.0.1:6379/";

pub(crate) async fn setup_gateway() -> Server {
    // 先完成所有纯配置校验，再创建 listener 或发起任何外部依赖连接。
    let startup_input = startup_config::StartupConfigInput::from_environment();
    let startup = match startup_config::parse_startup_config(startup_input, REDIS_URL) {
        Ok(config) => config,
        Err(message) => {
            eprintln!("[GW-5] invalid startup configuration: {message}");
            std::process::exit(1);
        }
    };
    let admin_addr = startup.admin_addr.clone();
    let connect_addr = startup.connect_addr;
    let redis_stream_shards = startup.redis_stream_shards;

    let admin_listener = match tokio::net::TcpListener::bind(&admin_addr).await {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("[GW-5] ADMIN_ADDR listener bind failed: {error}");
            std::process::exit(1);
        }
    };
    let runtime_health = health::RuntimeHealthState::new();
    runtime_health.set_config_valid(true);

    // Redis stream shard count was validated in startup config before any I/O.
    // 显式开关在纯配置阶段已校验，不设置时不创建 listener。
    // CONNECT listener 的总并发上限（未认证连接也必须受限）。
    let connect_max_concurrent = env_u32_clamped("CONNECT_MAX_CONCURRENT", 256, 1, 10_000);
    let _ = rustls::crypto::ring::default_provider().install_default();

    env_logger::init_from_env(env_logger::Env::default().default_filter_or("info"));

    use startup_config::TenantStoreMode;
    let tenant_store_requires_redis = startup.tenant_store == TenantStoreMode::Redis;
    let redis_client =
        redis::Client::open(startup.redis_url.as_str()).expect("validated Redis URL");
    runtime_health.set_tenant_store_requires_redis(tenant_store_requires_redis);
    let redis_conn: Option<ConnectionManager> = match tokio::time::timeout(
        Duration::from_secs(3),
        ConnectionManager::new(redis_client.clone()),
    )
    .await
    {
        Ok(Ok(manager)) => {
            log::info!("[GW-2] Redis connected");
            Some(manager)
        }
        failure => {
            let reason = if failure.is_err() {
                "connection timed out"
            } else {
                "connection failed"
            };
            if tenant_store_requires_redis {
                eprintln!("[Tenant] startup aborted: TENANT_STORE=redis requires a Redis connection ({reason})");
                std::process::exit(1);
            }
            log::warn!("[GW-2] Redis {reason}, running degraded without telemetry/CB workers");
            None
        }
    };

    if !tenant_store_requires_redis {
        let (required_dependency_ready, optional_dependencies_ready) =
            health::redis_dependency_facts(false, redis_conn.is_some());
        runtime_health.set_required_dependency_ready(required_dependency_ready);
        runtime_health.set_redis_monitor_ready(optional_dependencies_ready);
        let redis_health_client = redis_client.clone();
        let redis_health_state = runtime_health.clone();
        tokio::spawn(async move {
            workers::monitor_redis_health(redis_health_client, false, redis_health_state).await;
        });
    }

    // 2a. OPT-2 API Key 环境门：D3 起默认开启（`REQUIRE_API_KEY=0` 显式关闭）。
    // 开启后，未带 `X-API-Key` 头的请求在网关入口直接 403（见 gateway.rs）；
    // 本机开发用默认 Key `default_key`（启动即注册宽限额，见 OPERATION/USAGE）。
    let require_api_key = startup.require_api_key;
    if require_api_key {
        log::info!(
            "[OPT-2] API key gate ON (default since D3), missing X-API-Key requests get 403"
        );
    }

    let (node_registry, router, probe_health_enabled) = routing::load_routing();

    // 2b. GW-4 tenants: default key with wide limits keeps GW-1~3 curls green.
    // R2-3 burst=qps/10（单源口径，见 `TenantManager::default_burst_for_qps`）。
    // GATEWAY_ADDR 已在 startup preflight 解析，保持同一默认与覆写语义。
    let (tenant_mgr, flusher_control) = tenants::restore_tenants(
        &startup,
        redis_conn.as_ref(),
        &redis_client,
        &runtime_health,
    )
    .await;

    // 2c. GW-4 Prometheus registry + exposition endpoint.
    // OPT-4：落库丢弃计数由 worker 与 metrics 共享（worker 直写、metrics 只读渲染）。
    // R2-4：再加通道丢弃计数（publisher 直写）；两行各自渲染、口径分离。
    // R2-8：`METRICS_ADDR` env 化。
    // R3-4：GeoIP 库状态启动即打（移出 FREE 块：不开 FREE 也可见，避免静默 misconfig）。
    let telemetry_dropped = Arc::new(AtomicU64::new(0));
    let channel_dropped = Arc::new(AtomicU64::new(0));
    let metrics = Arc::new(MetricsRegistry::new_with_dropped(
        telemetry_dropped.clone(),
        channel_dropped.clone(),
    ));
    // OPT-R4 S5 shutdown broadcast (signal task holds the only Sender).
    let (shutdown_tx, _shutdown_rx0) = tokio::sync::watch::channel(false);
    workers::start_metrics(
        &metrics,
        startup.metrics_addr.clone(),
        shutdown_tx.subscribe(),
    );

    // 3. Zero-blocking telemetry pipe (capacity 10,000).
    // R2-4 降级零构造：无 Redis 时 publisher 不创建，网关 `logging` 走 None 分支，
    // 每请求省掉 Event 的 6+ String 构造；metrics 双计数器常驻渲染不受影响。
    let (tx, rx) = tokio::sync::mpsc::channel::<TelemetryEvent>(TELEMETRY_CHANNEL_CAP);
    let telemetry: Option<Arc<TelemetryPublisher>> = redis_conn
        .as_ref()
        .map(|_| Arc::new(TelemetryPublisher::new(tx, channel_dropped.clone())));

    // 3b. GW-3 LinUCB engine + arm table + warm-ticket keeper.
    // R2-8：预热间隔 env 化（`PREWARM_INTERVAL_SECS`，默认 30s）。
    let bandit_engine = Arc::new(LinUCBEngine::new(DEFAULT_ALPHA));
    let bandit_arms = Arc::new(DashMap::new());
    workers::start_prewarm(&router, &metrics, shutdown_tx.subscribe());

    workers::start_free_pool(&router, &metrics, &shutdown_tx);

    workers::start_redis(
        redis_conn.as_ref(),
        &redis_client,
        &router,
        &metrics,
        workers::TelemetryInput {
            receiver: rx,
            dropped: telemetry_dropped,
            shards: redis_stream_shards,
            health: runtime_health.clone(),
        },
        &shutdown_tx,
    );

    workers::start_prober(
        &router,
        &metrics,
        probe_health_enabled,
        shutdown_tx.subscribe(),
    );

    workers::start_warehouse(
        &router,
        &metrics,
        redis_conn.as_ref(),
        &startup,
        &shutdown_tx,
    )
    .await;

    let socks_bridge = workers::start_sweep(&router, &bandit_arms, &metrics, &shutdown_tx);

    lifecycle::install_signal_watcher(
        runtime_health.clone(),
        shutdown_tx,
        tenant_mgr.clone(),
        flusher_control,
    );

    let mut server = listeners::new_server();
    listeners::register_http(
        &mut server,
        &startup.gateway_addr,
        SmartProxyGateway {
            health: runtime_health.clone(),
            router: router.clone(),
            telemetry,
            bandit_engine,
            bandit_arms,
            tenant_mgr: tenant_mgr.clone(),
            metrics: metrics.clone(),
            require_api_key,
            bridge: Some(socks_bridge),
            tier_quota_window: std::sync::Mutex::new(std::collections::VecDeque::new()),
        },
    );

    // CONNECT is registered only when preflight returned an explicit address.
    if let Some(connect_addr) = connect_addr {
        listeners::register_connect(
            &mut server,
            connect_addr,
            connect::ConnectServerApp::with_max_concurrent_and_metrics_and_health(
                router.clone(),
                tenant_mgr.clone(),
                connect_max_concurrent,
                metrics.clone(),
                runtime_health.clone(),
            ),
        );
    }

    // GW-5 Admin REST API：独立端口（:9092），与数据面 :8916 和指标 :9091 完全隔离。
    // 由 axum 驱动，所有端点走 `X-Admin-Key` 认证（env `ADMIN_API_KEY`）；
    // 未设置时服务仍启动，但全部 401（fail-closed），不泄露任何节点/租户信息。
    let admin_api_key = startup.admin_api_key.clone().unwrap_or_default();
    if admin_api_key.is_empty() {
        log::warn!(
            "[GW-5] ADMIN_API_KEY 未设置：Admin API 服务启动但全部请求将返回 401（fail-closed）。\
             生产环境请显式设置 ADMIN_API_KEY 为强随机值。"
        );
    }
    let admin_state = AdminState {
        router: router.clone(),
        nodes: node_registry.clone(),
        tenant_mgr: tenant_mgr.clone(),
        metrics: metrics.clone(),
        admin_api_key,
        autotune: Arc::new(AutotuneConfig::new()),
        health: runtime_health.clone(),
    };
    listeners::serve_admin(admin_listener, admin_state);

    server
}
