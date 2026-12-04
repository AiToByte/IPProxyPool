//! GW-4 entrypoint: enterprise gateway (self-healing + LinUCB + tenants).
//!
//! Assembly: telemetry batch worker → circuit-breaker consumer → PubSub delta
//! sync → canary prober → warm-ticket keeper → vendor SLA arbitrage →
//! Prometheus exposition (:9091) → Pingora data plane on :8916 (tenant gate +
//! LinUCB select + Chrome profile + byte metering per request).
//!
//! Redis is optional at boot (degraded: log-only telemetry). ClickHouse is
//! consumed lazily by the arbitrage worker (query errors hold weights).

/// test-only 的全局分配计数器（供各模块的「零分配契约」测试共用）。
///
/// # 归属：crate 级而非模块私有
///
/// 初版放在 `router::tests` 里（OPT-R9 C1），OPT-R10 B1 要在 `gateway::tests`
/// 里做同类的零分配断言时无法访问（模块私有）。两个测试要的是**同一个计数器**
/// （`#[global_allocator]` 本来就作用于整个 test binary），故提升到 crate 级。
///
/// # 已知局限（两个模块的测试都受影响）
///
/// 计数器是**进程级**的，而 Rust 测试默认多线程并行——其它测试此刻的分配会
/// 污染读数。**对策不是放宽判据**（那会让真实回归溜过：实测「并行不误报」
/// 设计下，把 `format!` 塞回热路径产生的 2000 次分配被当作「污染」放行），
/// 而是给两个测试都标 `#[ignore]` 并由 CI **串行**跑
/// （见 `.github/workflows/ci.yml` 的 allocation-contract 步骤）。
#[cfg(test)]
pub mod test_allocs {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// 进程级分配计数（**全测试共享**）。用其他测试的断言时需自行取差值。
    pub static ALLOCS: AtomicUsize = AtomicUsize::new(0);

    /// 薄包装：完全委托给系统分配器，只在前面加一次原子加。
    ///
    /// # Safety
    ///
    /// 满足 `GlobalAlloc` 契约：布局与对齐原样传给 `System`，不缓存任何指针、
    /// 不改变生命周期语义；`realloc`/`alloc_zeroed` 同样委托。唯一副作用是对
    /// `ALLOCS` 的原子累加（`Relaxed` 序——测试不需要跨线程顺序保证）。
    pub struct Counting;

    // SAFETY: 见类型注释——纯委托，无自定义内存管理。
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, l: Layout) -> *mut u8 {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
            System.alloc(l)
        }
        unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
            System.dealloc(p, l)
        }
        unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
            System.alloc_zeroed(l)
        }
        unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
            System.realloc(p, l, n)
        }
    }

    /// **多轮采样取最小值**的零分配断言辅助函数。
    ///
    /// # 为什么不能只测一次
    ///
    /// 直觉写法是「取一次 before/after 差值，断言为 0」。那只在**被测代码
    /// 真的是零分配**、且**采样窗口内没有别的分配**时成立。后者在实践中不成立：
    /// 分配器本身有**惰性/一次性开销**，与被测代码无关，但会计入全局计数器。
    ///
    /// 已踩到的两类实例：
    ///   1. `rand::thread_rng()` 的线程局部熵源首次调用要分配；
    ///   2. glibc 的 malloc 首次触碰尚未映射的新 arena 页时要分配。
    ///      实测：OPT-R11 B1 的零分配测试在 Linux CI 上稳定 `left: 2`，
    ///      而同一份代码在 Windows 上恒过（MSVC 的堆行为不同）。
    ///
    /// # 为什么取最小值是正确的判定
    ///
    /// - 热路径**零分配**：每轮 delta 都为 0 ⇒ min = 0 ⇒ 通过。
    /// - 热路径**真有分配**：每轮都会累加 ⇒ min > 0 ⇒ 失败。
    ///
    /// 也就是说，多轮采样不削弱对真回归的鉴别力，只吸收分配器的
    /// 一次性噪声（那类噪声只会出现在**个别**轮次，不会每一轮都出现）。
    ///
    /// # 前提
    ///
    /// 调用方必须**串行**执行（CI 用 `--test-threads=1`）。计数器是
    /// 进程级的，并行时其它线程的分配会污染读数——这是本函数不自己
    /// 解决、需由调用方保证的约束。
    pub fn assert_min_zero_alloc_across_rounds<F, R>(what: &str, mut body: F)
    where
        F: FnMut() -> R,
    {
        const WARMUP_ROUNDS: usize = 2;
        const MEASURED_ROUNDS: usize = 5;

        // 预热：把分配器的惰性初始化（含 glibc 新 arena 页）全部消化掉，
        // 这些分配与被测代码无关。
        for _ in 0..WARMUP_ROUNDS {
            let _ = body();
        }

        let mut min_delta = usize::MAX;
        let mut deltas = Vec::with_capacity(MEASURED_ROUNDS);
        for _ in 0..MEASURED_ROUNDS {
            let before = ALLOCS.load(Ordering::Relaxed);
            let _ = body();
            let after = ALLOCS.load(Ordering::Relaxed);
            let delta = after.saturating_sub(before);
            deltas.push(delta);
            min_delta = min_delta.min(delta);
        }

        assert_eq!(
            min_delta, 0,
            "热路径应零分配，但 `{what}` 在 {MEASURED_ROUNDS} 轮采样中最小仍为 \
             {min_delta} 次（各轮: {deltas:?}）。\n\
             判据：最小值为 0 说明只是分配器惰性噪声；最小值 > 0 说明热路径\
             确实引入了分配（不是噪声）。\n\
             排查方向：候选迭代器是否 collect/clone 了 String 或 Vec、\
             key 是否每次重新 format、是否在热路径构造了临时容器。\n\
             前提：本测试须以 --test-threads=1 串行执行（计数器是进程级的）。"
        );
    }
}

// 安装到整个 test binary——**必须**在模块级（不在函数体内）。
// 放在 main.rs 末尾以确保它是本 binary 唯一的 global_allocator。
#[cfg(test)]
#[global_allocator]
static GLOBAL_ALLOC: test_allocs::Counting = test_allocs::Counting;

mod admin;
mod analytics;
mod bandit;
mod ch_sink;
mod circuit_breaker;
mod connect;
mod fingerprint;
mod free_pool;
mod gateway;
mod geo;
mod health;
mod janitor;
mod metrics;
mod model;
mod net_connector;
mod node_registry;
mod pool;
mod prober;
mod redis_shard;
mod router;
mod shutdown;
mod socks_bridge;
mod socks_handshake;
mod startup_config;
mod telemetry;
mod tenant;
mod vendor_arbitrage;

use admin::{router as admin_router, AdminState, AutotuneConfig};
use analytics::AnalyticsEngine;
use bandit::{LinUCBEngine, DEFAULT_ALPHA};
use ch_sink::ChSinkWorker;
use circuit_breaker::{PassiveCircuitBreaker, DELTA_CHANNEL};
use dashmap::DashMap;
use free_pool::{
    select_enabled_candidates, FreePoolConfig, FreePoolWorker, API_MAX_PAGES, DEFAULT_API_URL,
    DEFAULT_FULL_CHECK_BASE, DEFAULT_GITHUB_URL, DEFAULT_HTML_URL, DEFAULT_URI_URL,
};
use gateway::{is_loopback_addr, SmartProxyGateway};
use metrics::{serve_metrics, MetricsRegistry};
use model::ProxyNode;
use node_registry::NodeRegistry;
use pingora_core::server::configuration::Opt;
use pingora_core::server::Server;
use pool::ConnectionPrewarmer;
use prober::CanaryProber;
use rand::Rng;
use redis::aio::ConnectionManager;
use router::{ProbeFailureOutcome, RouterEngine};
use socks_bridge::SocksBridge;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;
use telemetry::{TelemetryEvent, TelemetryPublisher, TelemetryWorker, TELEMETRY_CHANNEL_CAP};
use tenant::TenantManager;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use vendor_arbitrage::VendorArbitrageWorker;

const REDIS_URL: &str = "redis://127.0.0.1:6379/";
const STREAM_KEY: &str = "stream:proxy:telemetry";
const CONSUMER_GROUP: &str = "circuit_breaker_group";
/// R2-7 三 60s ticker 启动错峰窗口（prober/sweep/arbitrage 各睡 0..5s 再进首轮，
/// 稳态节拍不变；日志以 `staggered start` 行对齐验证）。
const STARTUP_JITTER_WINDOW: Duration = Duration::from_secs(5);
const CLICKHOUSE_URL: &str = "http://127.0.0.1:8123";
const CLICKHOUSE_USER: &str = "proxy";
const CLICKHOUSE_PASSWORD: &str = "123456";
const CLICKHOUSE_DB: &str = "proxy";

/// R2-7 启动错峰：返回 0..`STARTUP_JITTER_WINDOW` 的随机延迟，后台 ticker
/// 进首轮前各睡一次（prober/sweep/arbitrage 三 60s 同相位打散；稳态节拍不变）。
fn startup_jitter() -> Duration {
    Duration::from_millis(rand::thread_rng().gen_range(0..STARTUP_JITTER_WINDOW.as_millis() as u64))
}

/// R2-8 环境覆盖读值（空串视为未设，沿用 code 默认；compose 示例同步）。
fn env_str(key: &str, default: &str) -> String {
    std::env::var(key)
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default.to_string())
}

/// An unreadable security setting must never fall back to an empty policy.
fn free_source_policy_env(key: &'static str) -> Result<String, &'static str> {
    match std::env::var(key) {
        Ok(value) => Ok(value),
        Err(std::env::VarError::NotPresent) => Ok(String::new()),
        Err(std::env::VarError::NotUnicode(_)) => Err(key),
    }
}

/// R2-8 间隔秒数读值（非法/0 回落默认；单位秒）。
fn env_secs(key: &str, default_secs: u64) -> Duration {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| *v > 0)
        .map(Duration::from_secs)
        .unwrap_or_else(|| Duration::from_secs(default_secs))
}

/// 步骤 54：布尔 env 读值。
///
/// 接受 `1/true/yes/on` 与 `0/false/no/off`（大小写不敏感）；其他值回落默认，
/// 不 panic、不把拼写错误静默解释成 true/false。`PROBE_ACTIVE_HEALTH_ENABLED`
/// 是主动健康摘除的总开关。
fn env_bool(key: &str, default: bool) -> bool {
    match std::env::var(key) {
        Ok(v) => match v.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => true,
            "0" | "false" | "no" | "off" => false,
            _ => default,
        },
        Err(_) => default,
    }
}

/// 步骤 54：u32 env 读值 + 上下限钳制；缺失/非法回落默认。
fn env_u32_clamped(key: &str, default: u32, min: u32, max: u32) -> u32 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .unwrap_or(default)
        .clamp(min, max)
}

/// 步骤 54：u64 env 读值 + 上下限钳制；缺失/非法回落默认。
fn env_u64_clamped(key: &str, default: u64, min: u64, max: u64) -> u64 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(default)
        .clamp(min, max)
}

/// OPT-R14 B1：`GATEWAY_GRACE_SECS` 的**平台感知默认值**。
///
/// # 为什么要分平台（P0，本轮定位到依赖源码行）
///
/// `pingora-core 0.6.0` 的 `Server::run()` 里：
///
/// ```text
/// let shutdown_type = server_runtime.get_handle().block_on(self.main_loop(run_args));
/// #[cfg(windows)]
/// let shutdown_type = ShutdownType::Graceful;   // ① Windows：无条件置为优雅停机
/// if matches!(shutdown_type, ShutdownType::Graceful) {
///     thread::sleep(Duration::from_secs(exit_timeout));   // ② 然后 sleep(grace)
/// }
/// ```
///
/// ① 的直接后果：**Windows 上 `main_loop` 从不被 await**（那段是
/// `#[cfg(unix)]`），没有信号等待，`shutdown_type` 被硬编码为 Graceful ⇒
/// 网关**先 sleep(grace) 再退出**。
///
/// 本轮实测（跨 FreePool 开关均复现）：退出存活 **305~308s**
/// ，正好是 300s sleep 与数秒启动之和。当时被误判为
/// “与 FreePool 相关”（伪相关：只是那几次跑得够久）。
///
/// # 为什么 Windows 取 86400（而不是 0）
///
/// - 取 **0** 会让 Windows 上立即退出，比现状更糟。
/// - 取 **86400（1 天）**：本机用途是开发/验证，“最多活一天”
///   实际等价于“不会自己死”；且仍**可显式覆盖**
///   （`GATEWAY_GRACE_SECS=0` 依旧可让它立即退出，便于测试）。
/// - Unix 保持 **300**：那里它是真正的优雅停机等待窗口，**行为零变化**。
///
/// # 长期正确的修法
///
/// 升级 Pingora 到修复 Windows `main_loop` 路径的版本。本轮不做（需
/// 联网解析新版本并重验整条数据面，成本与风险不成比例）。
#[inline]
pub fn default_grace_secs(is_windows: bool) -> u64 {
    if is_windows {
        // 仅为绕过框架在 Windows 上的自杀行为。
        86_400
    } else {
        300
    }
}

/// 复审钳制：FREE_TTL 上限（`now + ttl` 在 upsert/reverify，非法大值即 panic；
/// 后台任务 panic 在 abort 下带走进程）。30 天远超合理 TTL（默认 30min），钳制无行为影响。
pub fn clamp_free_ttl(ttl: Duration) -> Duration {
    ttl.min(Duration::from_secs(30 * 86400))
}

/// OPT-R11 A2 钳制：SOCKS 桥接单跳超时上限。
///
/// 背景见 `setup_gateway` 里 `SocksBridge::new` 的注释：该值最终参与
/// `Instant::now() + budget`，而 `Instant` 内部有符号表示，秒数越过
/// `i64::MAX` 即 panic。`env_secs` 无上限过滤，所以必须在此钳制。
///
/// 上限取 1 天（复用 `QUARANTINE_MAX_TTL_SECS` 的值以避免再造常量语义）——
/// 远高于默认 20s，对存量部署**行为零变化**；`clamp_free_ttl` 的单测
/// 同样锁定了「合理值原样通过」，此处保持一致风格。
pub fn clamp_bridge_timeout(tt: Duration) -> Duration {
    tt.min(Duration::from_secs(router::QUARANTINE_MAX_TTL_SECS))
}

fn split_env_list(key: &str, default: &str) -> Vec<String> {
    split_uri_env_list(key, default)
}

fn split_uri_env_list(key: &str, default: &str) -> Vec<String> {
    env_str(key, default)
        .split(',')
        .map(str::trim)
        .filter_map(|value| reqwest::Url::parse(value).ok())
        .filter(|url| matches!(url.scheme(), "http" | "https") && url.host().is_some())
        .map(|url| url.to_string())
        .collect()
}

// OPT-R4 S5 stop-aware supervisor: stop broadcast aborts current run without respawn.
// Boundary: in-flight ticks are not drained (abort lands on await points;
// telemetry loss stays counted via channel_dropped/flush_dropped). Data-plane
// drain remains governed by pingora grace; this only stops background revival.
async fn supervise_until<Make, Fut>(
    worker: &'static str,
    metrics: Arc<MetricsRegistry>,
    make: Make,
    mut stop: tokio::sync::watch::Receiver<bool>,
) where
    Make: Fn() -> Fut,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let mut backoff = Duration::from_secs(1);
    loop {
        // S5: stop broadcasts are honored at iteration boundaries and during
        // backoff sleeps. In-flight runs are NOT aborted (bounded by worker
        // tick timeouts); respawns stop, so shutdown windows see no churn.
        if *stop.borrow() {
            log::warn!("[Supervisor] {worker} stop set, exiting loop");
            return;
        }
        let started = Instant::now();
        match tokio::spawn(make()).await {
            Ok(()) => log::error!("[Supervisor] {worker} exited unexpectedly, restarting"),
            Err(e) => log::error!("[Supervisor] {worker} panicked ({e:?}), restarting"),
        }
        metrics.note_supervisor_restart(worker);
        if started.elapsed() > Duration::from_secs(60) {
            backoff = Duration::from_secs(1);
        }
        tokio::select! {
            biased;
            _ = stop.wait_for(|s| *s) => {
                log::warn!("[Supervisor] {worker} stop during backoff, exiting loop");
                return;
            }
            _ = tokio::time::sleep(backoff) => {}
        }
        backoff = (backoff * 2).min(Duration::from_secs(60));
    }
}

/// OPT-R4 S1/S7 同步入口.
/// 后台 workers 跑在本 runtime 上（binding 活到进程结束，run_forever 永不返回）。
fn main() {
    // S7：panic 首行落盘（stderr 进 log/gw.err）＋缺省开 backtrace。
    std::panic::set_hook(Box::new(|info| {
        eprintln!("[panic] {info}");
    }));
    if std::env::var("RUST_BACKTRACE").is_err() {
        std::env::set_var("RUST_BACKTRACE", "1");
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let server = runtime.block_on(setup_gateway());
    // runtime 不 drop（workers 在上面跑；run_forever 发散，drop 走不到）。
    let _keep_alive = runtime;
    server.run_forever();
}

#[cfg(test)]
use shutdown::{bounded_flush, BoundedFlushError};

/// Poll the configured data-plane socket until Pingora has successfully bound it.
///
/// This is a bounded, local TCP connect probe rather than a request-path dependency
/// check. It closes immediately after confirming the listener accepts connections.
async fn monitor_required_listener(addr: String, health: Arc<health::RuntimeHealthState>) {
    const PROBE_INTERVAL: Duration = Duration::from_secs(5);
    const PROBE_TIMEOUT: Duration = Duration::from_millis(250);

    loop {
        let listener_ready = matches!(
            tokio::time::timeout(PROBE_TIMEOUT, tokio::net::TcpStream::connect(&addr)).await,
            Ok(Ok(_stream))
        );
        health.set_required_listener_ready(listener_ready);
        tokio::time::sleep(PROBE_INTERVAL).await;
    }
}

async fn monitor_redis_health(
    client: redis::Client,
    tenant_store_requires_redis: bool,
    health: Arc<health::RuntimeHealthState>,
) {
    const PROBE_INTERVAL: Duration = Duration::from_secs(5);
    const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

    loop {
        tokio::time::sleep(PROBE_INTERVAL).await;
        let probe = async {
            let mut connection = client.get_multiplexed_async_connection().await?;
            redis::cmd("PING")
                .query_async::<String>(&mut connection)
                .await
        };
        let redis_available = matches!(
            tokio::time::timeout(PROBE_TIMEOUT, probe).await,
            Ok(Ok(response)) if response == "PONG"
        );
        let (required_ready, optional_ready) =
            health::redis_dependency_facts(tenant_store_requires_redis, redis_available);
        health.set_required_dependency_ready(required_ready);
        health.set_optional_dependencies_ready(optional_ready);
    }
}

async fn setup_gateway() -> Server {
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
    let redis_client = redis::Client::open(startup.redis_url).expect("validated Redis URL");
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
        runtime_health.set_optional_dependencies_ready(optional_dependencies_ready);
        let redis_health_client = redis_client.clone();
        let redis_health_state = runtime_health.clone();
        tokio::spawn(async move {
            monitor_redis_health(redis_health_client, false, redis_health_state).await;
        });
    }

    // 2a. OPT-2 API Key 环境门：D3 起默认开启（`REQUIRE_API_KEY=0` 显式关闭）。
    // 开启后，未带 `X-API-Key` 头的请求在网关入口直接 403（见 gateway.rs）；
    // 本机开发用默认 Key `default_key`（启动即注册宽限额，见 OPERATION/USAGE）。
    let require_api_key = std::env::var("REQUIRE_API_KEY").as_deref() != Ok("0");
    if require_api_key {
        log::info!(
            "[OPT-2] API key gate ON (default since D3), missing X-API-Key requests get 403"
        );
    }

    // 2. Initial mock egress pool (GW-4 arbitrage derates/restores via reload).
    // Third vendor (mock-c, GB/mobile) joins so the arbitrage has 3 to poll.
    //
    // 步骤 52：这组 seeds **只在 `NODES_FILE` 不存在时**作为托管清单初值；
    // 文件一旦存在（控制面增删过节点），启动即以文件为准。
    let seeds = vec![
        ProxyNode::new(
            "127.0.0.1".to_string(),
            8888,
            None,
            None,
            "US".to_string(),
            "residential".to_string(),
            "mock-a".to_string(),
            100,
        ),
        ProxyNode::new(
            "127.0.0.1".to_string(),
            8889,
            None,
            None,
            "JP".to_string(),
            "datacenter".to_string(),
            "mock-b".to_string(),
            80,
        ),
        ProxyNode::new(
            "127.0.0.1".to_string(),
            8890,
            None,
            None,
            "GB".to_string(),
            "mobile".to_string(),
            "mock-c".to_string(),
            60,
        ),
    ];
    // OPT-R15 步骤 46：测试节点注入通道。
    //
    // 存在的原因：节点池由 `RouterEngine` 的 `ArcSwap` 持有，**没有运行时注入节点的
    // 公开 API**。要端到端验证「网关对端口 443 节点走 TLS」（步骤 45 解冻的 `is_tls`），
    // 必须能把一个 127.0.0.1:443 的 HTTPS 代理放进候选池——否则该验证只能停在代码级，
    // 真实 TLS 握手链始终无人验证过（步骤 45 的遗留项）。
    //
    // 格式：逗号分隔，每项 `ip:port:tier:country:provider:weight`
    // 例：`127.0.0.1:443:residential:US:https-proxy:100`
    //
    // 安全边界（刻意收紧，避免变成生产后门）：
    //   - **默认空 ⇒ 零影响**：不设该变量时行为与本改动前逐字节一致。
    //   - **仅接受回环地址**：非 `127.0.0.1` / `localhost` / `::1` 的条目直接拒绝并告警，
    //     杜绝"用测试通道把任意公网地址塞进池"这一类误用。
    //   - 解析失败的条目跳过并 `warn`，不 panic（测试通道不该有能力打挂网关）。
    let mut test_nodes = Vec::new();
    for spec in std::env::var("TEST_POOL_NODES")
        .unwrap_or_default()
        .split(',')
    {
        let spec = spec.trim();
        if spec.is_empty() {
            continue;
        }
        let f: Vec<&str> = spec.split(':').collect();
        let ok = f.len() == 6
            && is_loopback_addr(&format!("{}:0", f[0]))
            && f[1].parse::<u16>().is_ok()
            && f[5].parse::<u8>().is_ok();
        if !ok {
            log::warn!(
                "[TEST_POOL_NODES] rejected malformed/non-loopback spec {spec:?} \
                 (want ip:port:tier:country:provider:weight, loopback only)"
            );
            continue;
        }
        let node = ProxyNode::new(
            f[0].to_string(),
            f[1].parse().expect("checked"),
            None,
            None,
            f[3].to_string(),
            f[2].to_string(),
            f[4].to_string(),
            f[5].parse().expect("checked"),
        );
        log::info!("[TEST_POOL_NODES] injected test node {}", node.addr);
        test_nodes.push(node);
    }

    // 2a. 控制面托管节点（步骤 52）：`NODES_FILE` 存在则以文件为准。
    //
    // 文件损坏/版本不符 ⇒ **拒绝启动**（配置损坏属误配；静默回退 seeds 会让
    // 运维以为配置生效了）。`NODES_FILE=""` 显式关闭持久化（仅内存）。
    // 免费池 `free-*` 与 `TEST_POOL_NODES` 都不进文件：前者每轮 merge 重建，
    // 后者是测试通道、进程即弃。
    let nodes_file_raw = std::env::var("NODES_FILE").ok();
    let nodes_path = node_registry::path_from_env(nodes_file_raw.as_deref());
    let node_registry = match NodeRegistry::load(nodes_path.clone(), seeds) {
        Ok(r) => Arc::new(r),
        Err(e) => {
            let shown = nodes_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "<persistence off>".to_string());
            log::error!(
                "[NodeRegistry] startup aborted: {e} (NODES_FILE={shown})。\
                 损坏的节点表不会被静默忽略：修复或删除该文件后重启。"
            );
            std::process::exit(1);
        }
    };
    match node_registry.path() {
        Some(p) => log::info!(
            "[NodeRegistry] managed={} file={} (free-*/TEST_POOL_NODES are never persisted)",
            node_registry.len(),
            p.display()
        ),
        None => log::info!(
            "[NodeRegistry] managed={} persistence=off (NODES_FILE empty)",
            node_registry.len()
        ),
    }
    let mut live_nodes = node_registry.snapshot();
    live_nodes.extend(test_nodes);

    // 步骤 54：主动健康策略。阈值/冷却均钳制，非法 env 不会造成永久摘除。
    let probe_failure_threshold = env_u32_clamped(
        "PROBE_FAILURE_THRESHOLD",
        router::DEFAULT_PROBE_FAILURE_THRESHOLD,
        1,
        router::PROBE_FAILURE_THRESHOLD_MAX,
    );
    let probe_cooldown_secs = env_u64_clamped(
        "PROBE_UNHEALTHY_COOLDOWN_SECS",
        router::DEFAULT_PROBE_UNHEALTHY_COOLDOWN_SECS,
        1,
        router::PROBE_UNHEALTHY_COOLDOWN_MAX_SECS,
    );
    // 总开关：探针目标本身异常时，运维可关闭“结果回灌选路”，探测/指标仍保留。
    let probe_health_enabled = env_bool("PROBE_ACTIVE_HEALTH_ENABLED", true);
    let router = Arc::new(RouterEngine::new_with_probe_policy(
        live_nodes,
        probe_failure_threshold,
        probe_cooldown_secs,
    ));

    // 2b. GW-4 tenants: default key with wide limits keeps GW-1~3 curls green.
    // R2-3 burst=qps/10（单源口径，见 `TenantManager::default_burst_for_qps`）。
    // GATEWAY_ADDR 已在 startup preflight 解析，保持同一默认与覆写语义。
    let gateway_addr = startup.gateway_addr;

    // OPT-R18 P2-2：租户状态持久化后端（`TENANT_STORE=memory|redis`，缺省 memory）。
    //
    // 缺省保持 memory 的理由：写穿会在计量热路径上多一次 `String` 克隆，且依赖
    // Redis 可用。做成**显式开关**，避免升级后行为悄悄变化——但也正因如此，
    // 缺省值必须被文档写清楚（OPERATION §2.2），否则"以为余额会保住"。
    let tenant_store = match startup.tenant_store {
        TenantStoreMode::Redis => {
            let conn = redis_conn
                .as_ref()
                .expect("required Redis is checked before tenant setup");
            let prefix = env_str("TENANT_REDIS_PREFIX", "ipp:tenant");
            log::info!("[Tenant] persistence=redis prefix={prefix}");
            tenant::Store::Redis {
                conn: conn.clone(),
                prefix,
            }
        }
        TenantStoreMode::Memory => tenant::Store::Memory,
    };
    let tenant_mgr = Arc::new(TenantManager::with_store(tenant_store));

    // OPT-R12 B1：`API_KEY` env 覆盖。**设了它 `default_key` 就立即失效**
    // （不再注册默认 key ⇒ 旧客户端拿 `default_key` 会 403）——本轮选定的最强档。
    // 未设置时回退 `default_key`，保持本机开发与本仓自检可用（零行为变更）。
    // 误配（空串／等于 `default_key`）**fail-closed**：不注册默认租户、全部 403。
    let api_key_env = startup.api_key.as_deref();
    let effective_key = match tenant::resolve_api_key(api_key_env) {
        Ok(Some(k)) => {
            log::info!(
                "[OPT-R12] API_KEY set: default tenant uses the operator-supplied key; \
                 the public default key no longer authenticates"
            );
            k
        }
        Ok(None) => {
            log::warn!(
                "[OPT-R12] API_KEY not set: falling back to the PUBLIC default key {:?}. \
                 Fine for local dev; set API_KEY for any real deployment.",
                tenant::DEFAULT_API_KEY
            );
            tenant::DEFAULT_API_KEY.to_string()
        }
        Err(e) => {
            // fail-closed：与其接受一个"等于没配"的 key，不如不注册。
            log::error!("[OPT-R12] {e}; no default tenant will be registered (all requests 403)");
            String::new()
        }
    };
    // `resolve_api_key` 只在 `Ok(Some)` 分支产出非默认值；空串是 fail-closed 标记。
    if !effective_key.is_empty() {
        let qps = tenant::TENANT_SENTINEL_QUOTA;
        let max_conc = tenant::TENANT_SENTINEL_QUOTA as usize;
        tenant_mgr.register_tenant(
            "default",
            &effective_key,
            qps,
            max_conc,
            TenantManager::default_burst_for_qps(qps),
        );

        // OPT-R12 A1：危险组合响亮告警（弱默认 ＋ 满配额 ＋ 非回环）。
        // 三者缺一不告警——本机开发与生产正确配置都不该被这条打扰。
        if let Some(w) = tenant::weak_auth_warning(
            effective_key == tenant::DEFAULT_API_KEY,
            qps,
            max_conc,
            &gateway_addr,
        ) {
            log::warn!("[OPT-R12] {w}");
        }
    }

    // OPT-R18 P2-2：**先加载，再启动 flush 循环**，顺序不可颠倒。
    //
    // 反过来的话，`register_tenant` 刚标脏的初始状态（余额 100）会被首轮 flush
    // 立刻写回 Redis，把上次运行时的真实余额覆盖掉——一个只在"重启后"才暴露的
    // 静默清零。实测证据见 TASK_PLAN 步骤 60。
    let persisted_load = if tenant_store_requires_redis {
        tokio::time::timeout(Duration::from_secs(3), tenant_mgr.load_persisted_report())
            .await
            .map_err(|_| "timeout")
            .and_then(|result| {
                result
                    .map_err(|_| "unavailable")
                    .and_then(|report| (!report.is_incomplete()).then_some(()).ok_or("incomplete"))
            })
    } else {
        tenant_mgr
            .load_persisted()
            .await
            .map(|_| ())
            .map_err(|_| "unavailable")
    };
    match persisted_load {
        Ok(()) => {
            if tenant_store_requires_redis {
                runtime_health.set_required_dependency_ready(true);
                let redis_health_client = redis_client.clone();
                let redis_health_state = runtime_health.clone();
                tokio::spawn(async move {
                    monitor_redis_health(redis_health_client, true, redis_health_state).await;
                });
            }
            log::info!("[Tenant] persisted tenant state loaded");
        }
        Err(_) if tenant_store_requires_redis => {
            eprintln!("[Tenant] startup aborted: failed to load Redis tenant state");
            std::process::exit(1);
        }
        Err(_) => log::warn!("[Tenant] optional state load failed; starting from config defaults"),
    }
    let tenant_flush_secs = env_secs("TENANT_FLUSH_SECS", 5);
    let flusher_control = tenant_mgr
        .spawn_flusher(tenant_flush_secs)
        .map(shutdown::TenantFlusher::new);
    if flusher_control.is_some() {
        log::info!(
            "[Tenant] write-through flusher online (max lag {}s)",
            tenant_flush_secs.as_secs()
        );
    }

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
    // OPT-R4 S3/S5: metrics serve under supervise_until.
    let serve_metrics_clone = metrics.clone();
    let serve_addr = startup.metrics_addr.clone();
    tokio::spawn(supervise_until(
        "metrics",
        metrics.clone(),
        move || {
            let m = serve_metrics_clone.clone();
            let addr = serve_addr.clone();
            async move {
                serve_metrics(m, &addr).await;
            }
        },
        shutdown_tx.clone().subscribe(),
    ));

    // 3. Zero-blocking telemetry pipe (capacity 10,000).
    // R2-4 降级零构造：无 Redis 时 publisher 不创建，网关 `logging` 走 None 分支，
    // 每请求省掉 Event 的 6+ String 构造；metrics 双计数器常驻渲染不受影响。
    let (tx, rx) = tokio::sync::mpsc::channel::<TelemetryEvent>(TELEMETRY_CHANNEL_CAP);
    let mut rx_opt = Some(rx);
    let telemetry: Option<Arc<TelemetryPublisher>> = redis_conn
        .as_ref()
        .map(|_| Arc::new(TelemetryPublisher::new(tx, channel_dropped.clone())));

    // 3b. GW-3 LinUCB engine + arm table + warm-ticket keeper.
    // R2-8：预热间隔 env 化（`PREWARM_INTERVAL_SECS`，默认 30s）。
    let bandit_engine = Arc::new(LinUCBEngine::new(DEFAULT_ALPHA));
    let bandit_arms = Arc::new(DashMap::new());
    // OPT-R6 V1：prewarmer 此前是裸 spawn——panic 会让预热循环静默死亡，
    // 节点首包延迟回升（无即时指标暴露）。包进 supervise。
    // `ConnectionPrewarmer::run(self)` 消耗 self，故每次重启需重建实例——
    // router 是 `Arc` clone 零成本，预热器本身无状态，重建无副作用。
    let prewarm_router = router.clone();
    let prewarm_interval = env_secs("PREWARM_INTERVAL_SECS", 30);
    let prewarm_metrics = metrics.clone();
    tokio::spawn(supervise_until(
        "prewarmer",
        prewarm_metrics,
        move || {
            let prewarmer = ConnectionPrewarmer::new(Arc::clone(&prewarm_router))
                .with_interval(prewarm_interval);
            prewarmer.run()
        },
        shutdown_tx.subscribe(),
    ));

    // 3c. P3 exit-IP 画像库（R3-4：装配＋状态日志移出 FREE 块，不开 FREE 也可见库状态，
    // 避免静默 misconfig；`with_geo` 仍只在 FREE 分支内 attach，行为不变）。
    // `GEOIP_MMDB_PATH` 空/不可读→Disabled 降级，只观察不执法。
    let geo_db = Arc::new(geo::GeoDb::open(env_str("GEOIP_MMDB_PATH", "").as_str()));
    if !geo_db.enabled() {
        log::info!(
            "[GeoIP] disabled ({}), free exit-country checks observe-skip",
            geo_db.reason()
        );
    }

    // 4e. FreePool 第二供应线（默认关闭；FREE_ENABLED=1 开启；全 env 见计划 §2）。
    if env_str("FREE_ENABLED", "0") == "1" {
        let mut full_base = env_str("FREE_FULL_CHECK_URL", DEFAULT_FULL_CHECK_BASE);
        if !full_base.starts_with("https://") {
            log::warn!("[FreePool] FREE_FULL_CHECK_URL must be https, falling back to default");
            full_base = DEFAULT_FULL_CHECK_BASE.to_string();
        }
        let free_geo = geo_db.clone();
        let free_config = FreePoolConfig {
            api_urls: split_env_list("FREE_API_URLS", DEFAULT_API_URL),
            // NEXT-B2：API 分页数（默认 1＝单页礼貌轮询；生产开 3 即 ~300 raw）。
            api_pages: env_str("FREE_API_PAGES", "1")
                .parse::<usize>()
                .unwrap_or(1)
                .clamp(1, API_MAX_PAGES),
            html_urls: split_env_list("FREE_HTML_URLS", DEFAULT_HTML_URL),
            github_urls: split_env_list("FREE_GITHUB_URLS", DEFAULT_GITHUB_URL),
            uri_urls: split_uri_env_list("FREE_URI_URLS", DEFAULT_URI_URL),
            // New catalog sources require an explicit comma-separated ID allowlist.
            // Empty means no researched candidate is activated.
            candidate_sources: select_enabled_candidates(
                &env_str("FREE_SOURCE_IDS", "")
                    .split(',')
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .map(str::to_string)
                    .collect::<Vec<_>>(),
            )
            .unwrap_or_else(|error| {
                log::error!("[FreePool] invalid FREE_SOURCE_IDS: {error}");
                Vec::new()
            }),
            fetch_interval: env_secs("FREE_FETCH_INTERVAL_SECS", 600),
            ttl: clamp_free_ttl(env_secs("FREE_TTL_SECS", 1800)),
            verify_timeout: env_secs("FREE_VERIFY_TIMEOUT_SECS", 3),
            // OPT-R4 B3：单源抓取超时＋intake 上限因子（干旱/洪峰运维可调）。
            fetch_timeout: env_secs("FREE_FETCH_TIMEOUT_SECS", 15),
            intake_factor: env_str("FREE_INTAKE_FACTOR", "2")
                .parse::<usize>()
                .unwrap_or(2)
                .max(1),
            max_latency_ms: env_str("FREE_MAX_LATENCY_MS", "3000")
                .parse::<u64>()
                .unwrap_or(3000),
            max_concurrent: env_str("FREE_MAX_CONCURRENT", "50")
                .parse::<usize>()
                .unwrap_or(50),
            full_concurrent: env_str("FREE_FULL_CONCURRENT", "20")
                .parse::<usize>()
                .unwrap_or(20),
            max_nodes: env_str("FREE_MAX_NODES", "2000")
                .parse::<usize>()
                .unwrap_or(2000),
            full_check_base: full_base,
            // NEXT-B4：备用复检基址列表（逗号分隔；仅 https 入选，默认空＝单基址）。
            full_check_bases: split_env_list("FREE_FULL_CHECK_URLS", "")
                .into_iter()
                .filter(|u| u.starts_with("https://"))
                .collect(),
            require_elite: env_str("FREE_REQUIRE_ELITE", "0") == "1",
            max_zero_cycles: env_str("FREE_SOURCE_MAX_ZERO_CYCLES", "3")
                .parse::<u32>()
                .unwrap_or(3),
            suspend_retry_every: env_str("FREE_SUSPEND_RETRY_EVERY", "3")
                .parse::<u64>()
                .unwrap_or(3),
            geo_enforce: env_str("GEOIP_ENFORCE_MISMATCH", "0") == "1",
        };
        let source_client = (|| {
            free_pool::SourceHttpClient::new(
                &free_source_policy_env("FREE_SOURCE_DENY_CIDRS")?,
                &free_source_policy_env("FREE_SOURCE_EXTRA_PORTS")?,
                free_config.fetch_timeout,
            )
        })();
        let free_router = router.clone();
        let free_metrics = metrics.clone();
        let free_stop = shutdown_tx.subscribe();
        let free_stop_for_worker = free_stop.clone();
        tokio::spawn(async move {
            tokio::time::sleep(startup_jitter()).await;
            let source_client = match source_client {
                Ok(client) => client,
                Err(error) => {
                    log::error!("[FreePool] source collection disabled: {error}");
                    return;
                }
            };
            log::info!("[FreePool] staggered start (second supply line)");
            supervise_until(
                "free_pool",
                free_metrics.clone(),
                move || {
                    let w = FreePoolWorker::new(
                        free_router.clone(),
                        free_metrics.clone(),
                        free_config.clone(),
                    )
                    .with_geo(free_geo.clone());
                    let worker_stop = free_stop_for_worker.clone();
                    let source_client = source_client.clone();
                    async move {
                        w.run(free_pool::shared_client(), source_client, worker_stop)
                            .await
                    }
                },
                free_stop,
            )
            .await;
        });
    }

    if let Some(ref conn) = redis_conn {
        // GW-6：启动阶段已完成严格校验；这里仅使用经过校验的单 stream 配置。
        // 多分片纯工具保留供消费端接通后的后续迭代，不在当前链路误启用。
        // Telemetry batch worker → Redis Stream（OPT-4：传入共享丢弃计数器）。
        let tele_worker = TelemetryWorker::new(
            rx_opt.take().expect("telemetry rx held for worker"),
            conn.clone(),
            telemetry_dropped.clone(),
            metrics.clone(),
            redis_stream_shards,
        );
        // OPT-R6 V1：telemetry 此前是裸 spawn。**有意不复用 `supervise_until`**：
        // `TelemetryWorker` 持有 `mpsc::Receiver`，它既非 `Clone` 又**一次性**——
        // 崩溃后流已被消费/关闭，重建 worker 拿不到第二个 Receiver，重启无语义。
        // 若强行套用 `supervise_until` 只会得到一个「记一次重启计数后反复
        // 拿不到数据」的空转循环，反而更坏。
        //
        // 因此本处采用**有尽监督**：崩溃/退出时记一次
        // `supervisor_restarts_total{worker="telemetry"}`（可观测、不静默），
        // 然后就此停止，不假装能自愈。遥测丢弃另有
        // `telemetry_dropped_total`/`telemetry_channel_dropped_total` 常驻计数，
        // 数据丢失本身始终可观测。
        //
        // `run(self)` 返回 `()`（内部死循环），因此「正常退出」等价于「异常退出」；
        // 真正的崩溃由 JoinHandle 捕获。
        let tele_metrics = metrics.clone();
        let tele_handle = tokio::spawn(tele_worker.run());
        tokio::spawn(async move {
            match tele_handle.await {
                Ok(()) => log::error!(
                    "[Telemetry] worker exited unexpectedly, not restarting (one-shot receiver)"
                ),
                Err(e) => log::error!(
                    "[Telemetry] worker panicked ({e:?}), not restarting (one-shot receiver)"
                ),
            }
            tele_metrics.note_supervisor_restart("telemetry");
        });

        // Passive circuit breaker consumer (R2-8: supervisor 包重启计数 + backoff)。
        let cb_conn = conn.clone();
        let cb_router = router.clone();
        let cb_metrics = metrics.clone();
        tokio::spawn(supervise_until(
            "circuit_breaker",
            cb_metrics.clone(),
            move || {
                PassiveCircuitBreaker::new(
                    cb_conn.clone(),
                    STREAM_KEY.to_string(),
                    CONSUMER_GROUP.to_string(),
                    "worker_01".to_string(),
                    cb_router.clone(),
                    cb_metrics.clone(),
                )
                .run()
            },
            shutdown_tx.clone().subscribe(),
        ));

        // PubSub delta sync → in-memory quarantine.
        // NEXT-A0：连接/订阅失败/流终止不再永久失联——包进 supervise，
        // 退出即 backoff 重连＋`supervisor_restarts_total{worker="pubsub_delta"}` 计数。
        let router_clone = router.clone();
        let sub_client = redis_client.clone();
        let sync_metrics = metrics.clone();
        tokio::spawn(supervise_until(
            "pubsub_delta",
            sync_metrics,
            move || {
                let router_clone = router_clone.clone();
                let sub_client = sub_client.clone();
                async move {
                    let mut pubsub = match sub_client.get_async_pubsub().await {
                        Ok(p) => p,
                        Err(e) => {
                            log::error!("[Sync] PubSub connect failed: {e:?}");
                            return;
                        }
                    };
                    if let Err(e) = pubsub.subscribe(DELTA_CHANNEL).await {
                        log::error!("[Sync] PubSub subscribe failed: {e:?}");
                        return;
                    }
                    let mut stream = pubsub.on_message();
                    use futures::StreamExt;
                    while let Some(msg) = stream.next().await {
                        let payload: String = msg.get_payload().unwrap_or_default();
                        if crate::circuit_breaker::apply_delta(&router_clone, &payload) {
                            log::info!("[Sync] Applied delta quarantine: {payload}");
                        }
                    }
                    log::warn!("[Sync] delta stream ended, restarting");
                }
            },
            shutdown_tx.clone().subscribe(),
        ));
    } else {
        // R2-4：降级收发两端都丢弃（tx 随 publisher 闭包释放、rx 在此释放），
        // 通道彻底关闭，无残留缓冲。
        drop(rx_opt);
    }

    // 4. Periodic canary prober over **all weighted nodes** (step 54).
    // R2-7：JoinSet + 信号量 20 并发探测（百节点串行堵死 ticker 已成历史；
    // 单节点 2.5s 超时 × 串行曾可达数分钟）+ 每轮淘汰闲置 Client + 启动错峰。
    // R2-8：探测间隔 env 化（`PROBE_INTERVAL_SECS`，默认 60s）。
    // 步骤 54：候选从 `get_healthy_candidates` 改为 `probe_candidates`（全池
    // weight>0，含已被主动健康摘除的节点），否则摘除即“永不探测、永不恢复”。
    let probe_router = router.clone();
    let probe_interval = env_secs("PROBE_INTERVAL_SECS", 60);
    // 步骤 54 / OPT-R18：免费池探测抽样比例。付费节点**永远 100%** 覆盖，
    // 只有免费池按轮转游标抽样（游标保证 ceil(100/pct) 轮内全覆盖）。
    // 1 为下限：比例算出来可能是 0，那等于免费池永不探测、永不恢复。
    let probe_free_sample_percent = env_u32_clamped(
        "PROBE_FREE_SAMPLE_PERCENT",
        router::DEFAULT_PROBE_FREE_SAMPLE_PERCENT,
        1,
        100,
    );
    log::info!(
        "[Prober] active_health={} threshold={} cooldown={}s interval={}s free_sample={}%",
        if probe_health_enabled {
            "enabled"
        } else {
            "disabled"
        },
        router.probe_failure_threshold(),
        router.probe_unhealthy_cooldown_secs(),
        probe_interval.as_secs(),
        probe_free_sample_percent
    );
    // OPT-R6 V1：prober 此前是裸 spawn——panic（如节点字段意外导致 unwrap）会让
    // 整个探测循环静默死亡且零指标，池健康度从此不可知。包进 supervise 后
    // panic 退避重启并记 `supervisor_restarts_total{worker="prober"}`。
    // Client 缓存与信号量**下沉进闭包内**：supervise 的 `make` 必须可重复调用，
    // 若留在闭包外，重启会复用同一批 Client（Client 内部连接池可能已随断连
    // 不可用，重启语义失真）。
    let probe_metrics = metrics.clone();
    // 订阅在 `async move` 块**外**取得：块内若用 `shutdown_tx.clone().subscribe()`，
    // 闭包会连带捕获 `shutdown_tx` 本身，与后续 sweep/arbitrage 处的借用冲突
    // （`shutdown_tx` 须保留到末尾 signal watcher 独占）。
    let probe_stop_rx = shutdown_tx.subscribe();
    tokio::spawn(async move {
        tokio::time::sleep(startup_jitter()).await;
        log::info!("[Prober] staggered start (R2-7 jitter)");
        supervise_until(
            "prober",
            probe_metrics.clone(),
            move || {
                let probe_router = probe_router.clone();
                let probe_metrics = probe_metrics.clone();
                async move {
                    let prober = Arc::new(CanaryProber::new());
                    let semaphore = Arc::new(Semaphore::new(prober::PROBE_MAX_CONCURRENT));
                    let mut ticker = tokio::time::interval(probe_interval);
                    loop {
                        ticker.tick().await;
                        // 闲置 Client 随 60s 滴答淘汰（R2-7；账密 rotation 后明文 key 不常驻）。
                        let evicted = prober.evict_idle_clients();
                        if evicted > 0 {
                            log::info!("[Prober] evicted {evicted} idle clients");
                        }
                        // 步骤 54：先清到期/僵尸健康状态，再取**全池**候选。
                        // 这里刻意不再按 default-spec/健康候选过滤：被摘除节点
                        // 必须继续被探测，否则永远没有恢复机会；socks 节点也
                        // 因 weight>0 自然包含，不再需要三路并取。
                        probe_router.sweep_active_health();
                        let candidates = probe_router.probe_candidates(probe_free_sample_percent);
                        // OPT-5：复用 Client 池大小随滴答打 debug（稳定即无建链抖动）。
                        log::debug!(
                            "[Prober] tick start nodes={} clients={}",
                            candidates.len(),
                            prober.client_count()
                        );
                        // OPT-R18 日志策略：状态**迁移**（摘除/恢复）逐条 warn/info，
                        // 常规结果只计数、由 tick 末尾一行汇总输出。理由：免费池
                        // 常态是大量 Dead，逐条 warn 会把真正的付费节点故障淹掉，
                        // 也会让 log/gw.err 每轮膨胀上百行。
                        let mut healthy = 0usize;
                        let mut degraded = 0usize;
                        let mut dead = 0usize;
                        let mut paid_dead = 0usize;
                        let mut skipped = 0usize;
                        let mut set = JoinSet::new();
                        for node in candidates {
                            let prober = prober.clone();
                            let sem = semaphore.clone();
                            set.spawn(async move {
                                // 步骤 54：信号量关闭（acquire Err）表示**探针自身**
                                // 无法执行，不是节点死亡——返回 None，调用方既不更新
                                // 主动健康、也不记探测结果指标（旧实现记 Dead 会把
                                // 关机/过载误判成节点故障）。
                                let _permit = match sem.acquire_owned().await {
                                    Ok(p) => p,
                                    Err(_) => {
                                        log::debug!(
                                            "[Prober] semaphore closed, skipped probe for {}:{}",
                                            node.ip,
                                            node.port
                                        );
                                        return (node, None);
                                    }
                                };
                                let result = prober.probe_node(&node).await;
                                (node, Some(result))
                            });
                        }
                        while let Some(joined) = set.join_next().await {
                            match joined {
                                Ok((
                                    node,
                                    Some(prober::ProbeResult::Healthy {
                                        latency_ms,
                                        exit_ip,
                                    }),
                                )) => {
                                    healthy += 1;
                                    probe_metrics.note_active_probe_result("healthy");
                                    // 恢复是状态迁移，值得一条 info（低频、可追溯）；
                                    // 常规成功只打 debug，避免每轮数百行。
                                    if probe_health_enabled
                                        && probe_router.record_probe_success(&node.addr)
                                    {
                                        log::info!(
                                            "[Prober] {}:{} recovered -> active-healthy",
                                            node.ip,
                                            node.port
                                        );
                                    }
                                    log::debug!(
                                        "[Prober] {}:{} healthy via {exit_ip} ({latency_ms}ms)",
                                        node.ip,
                                        node.port
                                    );
                                }
                                Ok((node, Some(prober::ProbeResult::Degraded { reason }))) => {
                                    degraded += 1;
                                    probe_metrics.note_active_probe_result("degraded");
                                    // 可达但状态异常：按成功清连续失败。Cloudflare/
                                    // 备源对代理出口返回 403/5xx 不代表节点传输层已死；
                                    // 把它当失败会制造大面积误摘。
                                    if probe_health_enabled
                                        && probe_router.record_probe_success(&node.addr)
                                    {
                                        log::info!(
                                            "[Prober] {}:{} recovered -> active-healthy (degraded)",
                                            node.ip,
                                            node.port
                                        );
                                    }
                                    // 付费节点降级要人看；免费节点降级是常态，只留 debug。
                                    if node_registry::is_free_provider(&node.provider) {
                                        log::debug!(
                                            "[Prober] {}:{} degraded: {reason}",
                                            node.ip,
                                            node.port
                                        );
                                    } else {
                                        log::warn!(
                                            "[Prober] {}:{} degraded: {reason}",
                                            node.ip,
                                            node.port
                                        );
                                    }
                                }
                                Ok((node, Some(prober::ProbeResult::Dead { error }))) => {
                                    dead += 1;
                                    let free = node_registry::is_free_provider(&node.provider);
                                    if !free {
                                        paid_dead += 1;
                                    }
                                    probe_metrics.note_active_probe_result("dead");
                                    if probe_health_enabled {
                                        match probe_router.record_probe_failure(&node.addr) {
                                            // 摘除/刷新/安全阀抑制都是**状态迁移**，
                                            // 低频且必须可追溯——不论付费/免费都 warn。
                                            ProbeFailureOutcome::MarkedUnhealthy => log::warn!(
                                                "[Prober] {}:{} dead -> active-unhealthy for {}s: {error}",
                                                node.ip,
                                                node.port,
                                                probe_cooldown_secs
                                            ),
                                            ProbeFailureOutcome::RefreshedUnhealthy => log::warn!(
                                                "[Prober] {}:{} dead -> active-unhealthy refreshed for {}s: {error}",
                                                node.ip,
                                                node.port,
                                                probe_cooldown_secs
                                            ),
                                            ProbeFailureOutcome::SuppressedLastNode => log::warn!(
                                                "[Prober] {}:{} dead but active-health suppressed \
                                                 (last eligible node): {error}",
                                                node.ip,
                                                node.port
                                            ),
                                            // 未达阈值属常态噪声：付费节点 warn，免费节点 debug。
                                            ProbeFailureOutcome::BelowThreshold => {
                                                let failures = probe_router
                                                    .probe_consecutive_failures(&node.addr);
                                                if free {
                                                    log::debug!(
                                                        "[Prober] {}:{} dead ({failures}/{probe_failure_threshold}): {error}",
                                                        node.ip,
                                                        node.port
                                                    );
                                                } else {
                                                    log::warn!(
                                                        "[Prober] {}:{} dead ({failures}/{probe_failure_threshold}): {error}",
                                                        node.ip,
                                                        node.port
                                                    );
                                                }
                                            }
                                            ProbeFailureOutcome::NodeGone => log::debug!(
                                                "[Prober] {}:{} removed/derated during probe: {error}",
                                                node.ip,
                                                node.port
                                            ),
                                        }
                                    } else if free {
                                        log::debug!(
                                            "[Prober] {}:{} dead (active health disabled): {error}",
                                            node.ip,
                                            node.port
                                        );
                                    } else {
                                        log::warn!(
                                            "[Prober] {}:{} dead (active health disabled): {error}",
                                            node.ip,
                                            node.port
                                        );
                                    }
                                }
                                Ok((_node, None)) => {
                                    // 探针自身跳过（信号量关闭）：不更新健康、
                                    // 不记探测结果指标。
                                    skipped += 1;
                                }
                                Err(e) => {
                                    log::warn!("[Prober] probe task join failed: {e:?}");
                                }
                            }
                        }
                        // tick 结束再 sweep 一次（探测期间可能有冷却到期），并同步 gauge。
                        // `active_unhealthy_len()` 是全表精确扫描，只在此处每 tick 调一次。
                        probe_router.sweep_active_health();
                        let unhealthy = probe_router.active_unhealthy_len() as u64;
                        probe_metrics.set_active_probe_unhealthy(unhealthy);
                        // 汇总一行：付费节点故障单独计数并升到 warn，免费池噪声不进 warn。
                        if paid_dead > 0 {
                            log::warn!(
                                "[Prober] tick done probes={} healthy={healthy} degraded={degraded} \
                                 dead={dead} paid_dead={paid_dead} skipped={skipped} unhealthy={unhealthy}",
                                healthy + degraded + dead + skipped
                            );
                        } else {
                            log::info!(
                                "[Prober] tick done probes={} healthy={healthy} degraded={degraded} \
                                 dead={dead} skipped={skipped} unhealthy={unhealthy}",
                                healthy + degraded + dead + skipped
                            );
                        }
                    }
                }
            },
            probe_stop_rx,
        )
        .await;
    });

    // 4b. GW-4 vendor SLA arbitrage (lazy CH: query errors hold weights).
    // R2-8：CH 连接 + 审计间隔 env 化；supervisor 包重启计数 + backoff。
    // OPT-R7：`CH_BATCH_SIZE` env 可调批量插入尺寸（默认 5000，下限 1）。
    let ch_batch_size: usize = std::env::var("CH_BATCH_SIZE")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(analytics::ANALYTICS_BATCH_SIZE);
    let analytics = Arc::new(AnalyticsEngine::new_with_batch(
        &env_str("CLICKHOUSE_URL", CLICKHOUSE_URL),
        &env_str("CLICKHOUSE_USER", CLICKHOUSE_USER),
        &env_str("CLICKHOUSE_PASSWORD", CLICKHOUSE_PASSWORD),
        &env_str("CLICKHOUSE_DB", CLICKHOUSE_DB),
        ch_batch_size,
    ));
    match analytics.ping().await {
        Ok(()) => log::info!("[GW-4] ClickHouse online, arbitrage audits live"),
        Err(e) => log::warn!("[GW-4] ClickHouse unreachable ({e:?}), arbitrage holds weights"),
    }
    let arb_interval = env_secs("ARBITRAGE_INTERVAL_SECS", 60);
    let arb_analytics = analytics.clone();
    let arb_router = router.clone();
    let arb_metrics = metrics.clone();
    let arb_stop = shutdown_tx.subscribe();
    tokio::spawn(async move {
        tokio::time::sleep(startup_jitter()).await;
        log::info!("[Arbitrage] staggered start (R2-7 jitter)");
        supervise_until(
            "arbitrage",
            arb_metrics,
            move || {
                VendorArbitrageWorker::new(
                    arb_analytics.clone(),
                    arb_router.clone(),
                    vec![
                        "mock-a".to_string(),
                        "mock-b".to_string(),
                        "mock-c".to_string(),
                    ],
                    vec!["US".to_string(), "JP".to_string(), "GB".to_string()],
                )
                .with_interval(arb_interval)
                .run()
            },
            arb_stop,
        )
        .await;
    });

    // 4c. GW-R2 sink pump: Stream → ClickHouse (needs Redis; CH errors hold).
    // R2-8：supervisor 包重启计数 + backoff。
    if let Some(ref conn) = redis_conn {
        let pump_conn = conn.clone();
        let pump_analytics = analytics.clone();
        let pump_metrics = metrics.clone();
        // OPT-R15：`ChSinkWorker` 也要上报 ClickHouse 落地端健康，故闭包里需要
        // 自己一份 `Arc`；`supervise_until` 那份用于重启计数，故这里必须 clone 两次。
        let pump_metrics_for_sink = pump_metrics.clone();
        tokio::spawn(supervise_until(
            "ch_sink",
            pump_metrics,
            move || {
                ChSinkWorker::new(
                    pump_conn.clone(),
                    pump_analytics.clone(),
                    STREAM_KEY.to_string(),
                    pump_metrics_for_sink.clone(),
                )
                .run()
            },
            shutdown_tx.clone().subscribe(),
        ));
    } else {
        log::warn!("[GW-R2] sink pump offline (no Redis), warehouse landings paused");
    }

    // 4d. OPT-1 职守清理：每 60s 清过期会话/隔离 + 修剪游离臂，防长稳内存泄漏。
    // R2-7：启动错峰（与 prober/arbitrage 三 60s ticker 打散，不再对齐惊群）。
    // R2-8：清理间隔 env 化（`SWEEP_INTERVAL_SECS`，默认 60s）。
    // P2-7：同节拍淘汰 bridge 闲置 Client（socks 节点下线/账密 rotation 后 key 不常驻）。
    let sweep_router = router.clone();
    let sweep_arms = bandit_arms.clone();
    let sweep_metrics = metrics.clone();
    let sweep_interval = env_secs("SWEEP_INTERVAL_SECS", 60);
    // P2 SOCKS 翻译桥（显式 socks 请求出站执行器；env 见计划 §2）。
    // OPT-R11 A2：桥接超时上限钳制。`env_secs` 只过滤 `<= 0`、**无上限**，
    // 故 `SOCKS_BRIDGE_TIMEOUT_SECS` 可被设为 `u64::MAX`；该值经
    // `socks_overall_budget`（只 `saturating_add(8s)`、不封顶）落到
    // `gateway.rs` 的 `Instant::now() + budget` 即 **panic**（`Instant` 内部
    // 有符号表示，秒数越过 `i64::MAX` 溢出）。触发只需一个 env ＋ 一个
    // `X-Proxy-Proto: socks5` 请求，**无需任何权限**——比 A1 更易触发。
    //
    // 钳在**读入处**（而非使用处）以杜绝多处防漏：`SocksBridge::new` 是这个
    // 值的唯一入口，钳一次即覆盖全部下游算式。
    //
    // 复用 `QUARANTINE_MAX_TTL_SECS`（86400s=1 天）作上限，与既有的
    // `clamp_free_ttl`（30 天）同一风格——**远高于任何合理桥接超时**（默认 20s），
    // 故对存量部署**行为零变化**。
    let socks_bridge = Arc::new(SocksBridge::new(
        clamp_bridge_timeout(env_secs("SOCKS_BRIDGE_TIMEOUT_SECS", 20)),
        env_str("SOCKS_MAX_BODY_BYTES", "10485760")
            .parse::<u64>()
            .unwrap_or(10 * 1024 * 1024),
    ));
    let sweep_bridge = socks_bridge.clone();
    // OPT-R6 V1：sweep 此前是裸 spawn——这正是 S2（P0）下溢缺陷的放大器：
    // debug 下 `before - len()` 的 panic 会静默杀死整个淘汰循环（JoinHandle 被
    // 丢弃、无日志、无指标），此后会话表/隔离表**无界增长直至 OOM**。
    // S2 已用饱和减法消除 panic 根因，V1 再补监督兜底——两层防护：
    // 即使将来引入新的 panic 源，淘汰循环也会退避重启而非永久死亡。
    // supervise 的 `make` 是 `Fn`（非 `FnOnce`），故两份 `Arc` 各克隆一次：
    // 一份交给 supervisor 记指标，一份被闭包捕获供每轮重建使用。
    let sweep_supervisor_metrics = sweep_metrics.clone();
    // 订阅在闭包外取得：`shutdown_tx` 本身要留给末尾的 signal watcher 独占，
    // 不能被本闭包捕获（prober 用的是 `clone().subscribe()` 的同口径写法）。
    let sweep_stop_rx = shutdown_tx.subscribe();
    tokio::spawn(async move {
        tokio::time::sleep(startup_jitter()).await;
        log::info!("[Sweep] staggered start (R2-7 jitter)");
        supervise_until(
            "sweep",
            sweep_supervisor_metrics,
            move || {
                let sweep_router = sweep_router.clone();
                let sweep_arms = sweep_arms.clone();
                let sweep_bridge = sweep_bridge.clone();
                let sweep_metrics = sweep_metrics.clone();
                async move {
                    let mut ticker = tokio::time::interval(sweep_interval);
                    loop {
                        ticker.tick().await;
                        let (sessions, quarantines) = sweep_router.sweep_expired();
                        // NEXT-A4：隔离水位同步（过期清理后读 len，gauge 语义）。
                        sweep_metrics
                            .set_quarantine_nodes(sweep_router.quarantine_len() as u64);
                        sweep_metrics.set_quarantine_domains(sweep_router.quarantine_domains() as u64);
                        let arms = gateway::prune_stale_arms(&sweep_arms, &sweep_router);
                        let bridged = sweep_bridge.evict_idle();
                        if sessions + quarantines + arms + bridged > 0 {
                            log::info!(
                                "[Sweep] cleared sessions={sessions} quarantines={quarantines} arms={arms} bridge={bridged}"
                            );
                        }
                    }
                }
            },
            sweep_stop_rx,
        )
        .await;
    });

    // OPT-R4 S5: signal watcher holds the only shutdown Sender alive.
    // ctrl_c everywhere; SIGTERM additionally on unix. Firing stops
    // background respawns (data-plane drain stays governed by pingora grace).
    let runtime_health_for_signal = runtime_health.clone();
    let signal_tx = shutdown_tx;
    let flush_on_shutdown = tenant_mgr.clone();
    let flusher_control_on_shutdown = flusher_control;
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            let mut term =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                    .expect("SIGTERM handler");
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
        let report = shutdown::shutdown_tenants(
            runtime_health_for_signal,
            signal_tx,
            flush_on_shutdown,
            flusher_control_on_shutdown,
            Duration::from_secs(5),
        )
        .await;
        if report.locally_complete() {
            log::info!("[Shutdown] local tenant shutdown completed: {report:?}");
        } else {
            log::warn!("[Shutdown] local tenant shutdown incomplete: {report:?}");
        }
        // Pingora still owns listener/runtime termination independently.
    });
    // 5. Pingora data plane.
    let opt = Opt::parse_args();
    let mut conf =
        pingora_core::server::configuration::ServerConf::new().expect("ServerConf defaults");
    // OPT-R14 B1/B2：平台感知默认值 + 不响响岔告警。
    let grace_default = default_grace_secs(cfg!(windows));
    let grace_secs: u64 = env_str("GATEWAY_GRACE_SECS", "")
        .parse::<u64>()
        .ok()
        .filter(|v| *v > 0)
        .unwrap_or(grace_default);
    conf.grace_period_seconds = Some(grace_secs);
    if cfg!(windows) {
        // 不响响 = 运维会当成随机崩溃（无 panic、无错误码，只有一句
        // "All runtimes exited" 就消失）。不说清楚就永远很难定位。
        log::warn!(
            "[OPT-R14] Windows 上 Pingora 0.6 不等待信号：Server::run() 把 shutdown_type \
             硬编码为 Graceful 并 sleep(grace_period) 后退出（pingora-core 0.6 \
             src/server/mod.rs 的 #[cfg(windows)] 分支）。本机已实测退出存活 \
             305~308s，与配置无关。本轮已把默认 grace 改为 {grace_secs}s \
             以绕过该限制；长期正确修法是升级 Pingora。 \
             需短命进程（如测试）可显式设 GATEWAY_GRACE_SECS=1 覆盖。"
        );
    }
    let mut server = Server::new_with_opt_and_conf(Some(opt), conf);
    server.bootstrap();

    let mut proxy_service = pingora_proxy::http_proxy_service(
        &server.configuration,
        SmartProxyGateway {
            health: runtime_health.clone(),
            router: router.clone(),
            telemetry,
            bandit_engine: bandit_engine.clone(),
            bandit_arms: bandit_arms.clone(),
            tenant_mgr: tenant_mgr.clone(),
            metrics: metrics.clone(),
            require_api_key,
            bridge: Some(socks_bridge.clone()),
            tier_quota_window: std::sync::Mutex::new(std::collections::VecDeque::new()),
        },
    );
    proxy_service.add_tcp(&gateway_addr);

    let listener_probe_health = runtime_health.clone();
    let listener_probe_addr = gateway_addr.clone();
    tokio::spawn(async move {
        monitor_required_listener(listener_probe_addr, listener_probe_health).await;
    });

    log::info!(
        "Pingora Smart Proxy Gateway (GW-4 tenants + arbitrage + metrics) on {gateway_addr}"
    );
    server.add_service(proxy_service);

    // The local monitor flips readiness only after a real TCP accept path succeeds.
    // CONNECT 专项使用独立 Pingora ServerApp listener；环境变量缺省或空值时不注册，
    // 因而既有普通 ProxyHttp 端口及行为保持不变。
    if let Some(connect_addr) = connect_addr {
        let mut connect_service = pingora_core::services::listening::Service::new(
            "HTTP/1.1 CONNECT Tunnel".to_string(),
            connect::ConnectServerApp::with_max_concurrent_and_metrics_and_health(
                router.clone(),
                tenant_mgr.clone(),
                connect_max_concurrent,
                metrics.clone(),
                runtime_health.clone(),
            ),
        );
        connect_service.add_tcp(&connect_addr.to_string());
        log::info!("[CONNECT] HTTP/1.1 CONNECT listener on {connect_addr}");
        server.add_service(connect_service);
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
    let admin_app = admin_router(admin_state);
    tokio::spawn(async move {
        let bound_addr = admin_listener.local_addr().ok();
        if let Some(bound_addr) = bound_addr {
            log::info!("[GW-5] Admin REST API on http://{bound_addr}/api/v1");
        } else {
            log::info!("[GW-5] Admin REST API listener started");
        }
        if let Err(error) = axum::serve(admin_listener, admin_app).await {
            log::error!("[GW-5] Admin 服务退出: {error:?}");
        }
    });

    server
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::ffi::OsStringExt;

    /// CONNECT 配置缺省关闭，显式地址必须合法，误配不静默打开其他端口。
    #[tokio::test]
    async fn shutdown_flush_is_bounded_when_storage_hangs() {
        use std::future::pending;

        let result = bounded_flush(
            pending::<Result<(), &'static str>>(),
            Duration::from_millis(1),
        )
        .await;
        assert!(matches!(result, Err(BoundedFlushError::TimedOut)));
    }

    #[test]
    fn connect_listener_config_is_explicit() {
        assert_eq!(startup_config::parse_connect_addr(None).unwrap(), None);
        assert_eq!(startup_config::parse_connect_addr(Some("")).unwrap(), None);
        assert_eq!(
            startup_config::parse_connect_addr(Some("  ")).unwrap(),
            None
        );
        assert_eq!(
            startup_config::parse_connect_addr(Some("127.0.0.1:8917"))
                .unwrap()
                .unwrap()
                .to_string(),
            "127.0.0.1:8917"
        );
        assert!(startup_config::parse_connect_addr(Some("0.0.0.0:8917")).is_err());
        assert!(startup_config::parse_connect_addr(Some("localhost:8917")).is_err());
        assert!(startup_config::parse_connect_addr(Some("bad-address")).is_err());
    }

    #[test]
    fn non_unicode_redis_shards_aborts_before_admin_bind() {
        #[cfg(not(unix))]
        return;

        #[cfg(unix)]
        {
            use std::process::{Command, Stdio};

            let child = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "tests::startup_config_child", "--nocapture"])
                .env("STARTUP_CONFIG_TEST_CHILD", "1")
                .env("ADMIN_ADDR", "127.0.0.1:0")
                .env("TENANT_STORE", "memory")
                .env("REDIS_URL", "redis://127.0.0.1:6379/")
                .env(
                    "REDIS_STREAM_SHARDS",
                    std::ffi::OsString::from_vec(vec![0xff]),
                )
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let output = child.wait_with_output().unwrap();
            assert_eq!(output.status.code(), Some(1));
            let logs = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                logs.contains("REDIS_STREAM_SHARDS must be valid Unicode"),
                "{logs}"
            );
            assert!(!logs.contains("listener bind failed"), "{logs}");
        }
    }

    #[test]
    fn startup_config_child() {
        if std::env::var_os("STARTUP_CONFIG_TEST_CHILD").is_none() {
            return;
        }
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(setup_gateway());
        panic!("invalid startup configuration must abort setup");
    }

    #[test]
    fn admin_addr_startup_child() {
        if std::env::var_os("ADMIN_ADDR_STARTUP_TEST_CHILD").is_none() {
            return;
        }
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(setup_gateway());
        panic!("invalid admin address must abort setup");
    }

    #[test]
    fn invalid_admin_addr_aborts_before_redis_setup() {
        use std::process::{Command, Stdio};

        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::admin_addr_startup_child", "--nocapture"])
            .env("ADMIN_ADDR_STARTUP_TEST_CHILD", "1")
            .env("ADMIN_ADDR", "admin-address-secret-sentinel")
            .env("ADMIN_API_KEY", "")
            .env("CONNECT_ADDR", "")
            .env("CONNECT_MAX_CONCURRENT", "256")
            .env("REDIS_STREAM_SHARDS", "1")
            .env(
                "REDIS_URL",
                "redis://user:redis-url-secret-sentinel@127.0.0.1:0/",
            )
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("invalid ADMIN_ADDR did not abort setup promptly");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        let logs = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(logs.contains("ADMIN_ADDR"), "{logs}");
        assert!(!logs.contains("admin-address-secret-sentinel"));
        assert!(!logs.contains("invalid-redis-url-secret-sentinel"));
        assert!(!logs.contains("Invalid Redis URL"));
        assert!(!logs.contains("[GW-2]"));
    }

    #[test]
    fn occupied_admin_addr_aborts_before_redis_setup() {
        use std::process::{Command, Stdio};

        let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = reserved.local_addr().unwrap().to_string();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::admin_addr_startup_child", "--nocapture"])
            .env("ADMIN_ADDR_STARTUP_TEST_CHILD", "1")
            .env("ADMIN_ADDR", addr)
            .env("ADMIN_API_KEY", "")
            .env("CONNECT_ADDR", "")
            .env("CONNECT_MAX_CONCURRENT", "256")
            .env("REDIS_STREAM_SHARDS", "1")
            .env(
                "REDIS_URL",
                "redis://user:redis-url-secret-sentinel@127.0.0.1:0/",
            )
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("occupied ADMIN_ADDR did not abort setup promptly");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        let logs = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(logs.contains("ADMIN_ADDR listener bind failed"), "{logs}");
        assert!(!logs.contains("invalid-redis-url-secret-sentinel"));
        assert!(!logs.contains("Invalid Redis URL"));
        assert!(!logs.contains("[GW-2]"));
        drop(reserved);
    }

    #[test]
    fn redis_shard_startup_child() {
        // 子进程单独运行 setup，避免修改父进程环境或启动真实 workers。
        if std::env::var_os("REDIS_SHARD_STARTUP_TEST_CHILD").is_none() {
            return;
        }
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(setup_gateway());
        panic!("invalid shard configuration must abort setup");
    }

    #[test]
    fn redis_shard_config_aborts_before_redis_setup() {
        use std::process::{Command, Stdio};

        // 无效 URL 检查校验顺序；不可达 URL 检查降级不能绕过校验。
        for redis_url in [
            "invalid-redis-url-secret-sentinel",
            "redis://user:redis-secret-sentinel@127.0.0.1:0/",
        ] {
            for value in ["2", "0", "", "invalid-shards-secret-sentinel"] {
                let mut child = Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "tests::redis_shard_startup_child", "--nocapture"])
                    .env("REDIS_SHARD_STARTUP_TEST_CHILD", "1")
                    .env("REDIS_STREAM_SHARDS", value)
                    .env("REDIS_URL", redis_url)
                    .env("RUST_LOG", "info")
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap();
                let deadline = Instant::now() + Duration::from_secs(5);
                while child.try_wait().unwrap().is_none() {
                    if Instant::now() >= deadline {
                        child.kill().unwrap();
                        child.wait().unwrap();
                        panic!("invalid shard configuration did not abort setup promptly");
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                let output = child.wait_with_output().unwrap();
                assert_eq!(output.status.code(), Some(1));
                let logs = format!(
                    "{}{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
                assert!(logs.contains("REDIS_STREAM_SHARDS"), "{logs}");
                assert!(logs.contains("single stream"), "{logs}");
                assert!(!logs.contains("secret-sentinel"));
                assert!(!logs.contains("[GW-2]"));
                assert!(!logs.contains("Invalid Redis URL"));
            }
        }
    }

    #[test]
    fn env_str_defaults_and_overrides() {
        // R2-8：缺省回落 code 默认；空串视为未设；显式值生效。
        assert_eq!(env_str("R2T_MISSING_KEY_XYZ", "dflt"), "dflt");
        std::env::set_var("R2T_STR_KEY", "v1");
        assert_eq!(env_str("R2T_STR_KEY", "dflt"), "v1");
        std::env::set_var("R2T_STR_KEY", "");
        assert_eq!(env_str("R2T_STR_KEY", "dflt"), "dflt");
        std::env::remove_var("R2T_STR_KEY");
    }

    #[test]
    fn env_secs_parses_and_falls_back() {
        // R2-8：合法秒数生效；缺失/非法/0 回落默认。
        assert_eq!(
            env_secs("R2T_MISSING_SECS_XYZ", 60),
            Duration::from_secs(60)
        );
        std::env::set_var("R2T_SECS_KEY", "30");
        assert_eq!(env_secs("R2T_SECS_KEY", 60), Duration::from_secs(30));
        std::env::set_var("R2T_SECS_KEY", "abc");
        assert_eq!(env_secs("R2T_SECS_KEY", 60), Duration::from_secs(60));
        std::env::set_var("R2T_SECS_KEY", "0");
        assert_eq!(env_secs("R2T_SECS_KEY", 60), Duration::from_secs(60));
        std::env::remove_var("R2T_SECS_KEY");
    }

    #[test]
    fn free_env_defaults() {
        // 免费线总开关默认关闭；显式开生效（key 唯一防并行污染，用后清理）。
        assert_eq!(env_str("R2T_FREE_ENABLED_XYZ", "0"), "0");
        std::env::set_var("R2T_FREE_FLAG", "1");
        assert_eq!(env_str("R2T_FREE_FLAG", "0"), "1");
        std::env::remove_var("R2T_FREE_FLAG");
    }

    #[test]
    fn clamp_free_ttl_bounds() {
        // 复审 FLAG：FREE_TTL 非法大值不得传导到 `now + ttl`（upsert/reverify 会 panic）。
        // 常规值原样过；u64::MAX 级钳到 30 天（远超合理 TTL，默认 30min）。
        assert_eq!(
            clamp_free_ttl(Duration::from_secs(1800)),
            Duration::from_secs(1800)
        );
        assert_eq!(
            clamp_free_ttl(Duration::from_secs(u64::MAX)),
            Duration::from_secs(30 * 86400)
        );
    }

    #[test]
    fn split_env_list_filters_non_http() {
        // URL parsing allows case-insensitive HTTP schemes and rejects non-HTTP protocols.
        std::env::set_var(
            "R2T_FREE_URLS",
            "https://a.example/list, file:///etc/passwd ,dict://b:80/x,, HTTP://c.example/p",
        );
        let urls = split_env_list("R2T_FREE_URLS", "HTTPS://dflt.example/");
        assert_eq!(urls, vec!["https://a.example/list", "http://c.example/p"]);
        std::env::remove_var("R2T_FREE_URLS");
        assert_eq!(
            split_env_list("R2T_FREE_URLS_MISSING_XYZ", "HTTPS://dflt.example/"),
            vec!["https://dflt.example/"]
        );
    }

    #[test]
    fn probe_active_health_env_parsing_is_bounded() {
        // 步骤 54：阈值/开关 env 解析必须钳制/回落，不允许 0 或超大值造成
        // “一次抖动即永久摘除”。测试用唯一键名，避免与其它并行测试互踩。
        std::env::set_var("R2T_PROBE_THRESHOLD", "0");
        assert_eq!(
            env_u32_clamped(
                "R2T_PROBE_THRESHOLD",
                router::DEFAULT_PROBE_FAILURE_THRESHOLD,
                1,
                router::PROBE_FAILURE_THRESHOLD_MAX
            ),
            1
        );
        std::env::set_var("R2T_PROBE_THRESHOLD", "999");
        assert_eq!(
            env_u32_clamped(
                "R2T_PROBE_THRESHOLD",
                router::DEFAULT_PROBE_FAILURE_THRESHOLD,
                1,
                router::PROBE_FAILURE_THRESHOLD_MAX
            ),
            router::PROBE_FAILURE_THRESHOLD_MAX
        );
        std::env::set_var("R2T_PROBE_THRESHOLD", "not-a-number");
        assert_eq!(
            env_u32_clamped(
                "R2T_PROBE_THRESHOLD",
                router::DEFAULT_PROBE_FAILURE_THRESHOLD,
                1,
                router::PROBE_FAILURE_THRESHOLD_MAX
            ),
            router::DEFAULT_PROBE_FAILURE_THRESHOLD
        );
        std::env::remove_var("R2T_PROBE_THRESHOLD");

        std::env::set_var("R2T_PROBE_COOLDOWN", "0");
        assert_eq!(
            env_u64_clamped(
                "R2T_PROBE_COOLDOWN",
                router::DEFAULT_PROBE_UNHEALTHY_COOLDOWN_SECS,
                1,
                router::PROBE_UNHEALTHY_COOLDOWN_MAX_SECS
            ),
            1
        );
        std::env::set_var("R2T_PROBE_COOLDOWN", "999999999");
        assert_eq!(
            env_u64_clamped(
                "R2T_PROBE_COOLDOWN",
                router::DEFAULT_PROBE_UNHEALTHY_COOLDOWN_SECS,
                1,
                router::PROBE_UNHEALTHY_COOLDOWN_MAX_SECS
            ),
            router::PROBE_UNHEALTHY_COOLDOWN_MAX_SECS
        );
        std::env::remove_var("R2T_PROBE_COOLDOWN");

        std::env::set_var("R2T_PROBE_ENABLED", "off");
        assert!(!env_bool("R2T_PROBE_ENABLED", true));
        std::env::set_var("R2T_PROBE_ENABLED", "YES");
        assert!(env_bool("R2T_PROBE_ENABLED", false));
        std::env::set_var("R2T_PROBE_ENABLED", "typo");
        assert!(env_bool("R2T_PROBE_ENABLED", true));
        std::env::remove_var("R2T_PROBE_ENABLED");
    }

    #[tokio::test]
    async fn probe_semaphore_closed_acquire_fails() {
        // A3 走查锚点：Semaphore::close 后 acquire_owned 必 Err（守卫的触发条件真实
        // 存在；原 `let _permit = sem.acquire_owned().await;` 把该 Err 吞掉，关闭后
        // 仍全并发执行 probe_node，与 pool.rs:92 口径不一致）。
        let sem = Arc::new(Semaphore::new(1));
        sem.close();
        assert!(sem.acquire_owned().await.is_err());
    }

    #[tokio::test]
    async fn supervise_until_immediate_stop_no_restart() {
        // OPT-R4 S5：预置 stop 即返，不起 worker、不计数（60s 上限防挂）。
        use crate::metrics::MetricsRegistry;
        let metrics = Arc::new(MetricsRegistry::new());
        let (tx, rx) = tokio::sync::watch::channel(false);
        tx.send(true).expect("preset stop");
        let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let runs2 = runs.clone();
        tokio::time::timeout(
            Duration::from_secs(60),
            supervise_until(
                "t-stop",
                metrics,
                move || {
                    let runs2 = runs2.clone();
                    async move {
                        runs2.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                },
                rx,
            ),
        )
        .await
        .expect("stop must return promptly");
        assert_eq!(runs.load(std::sync::atomic::Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn supervise_until_restart_then_stop() {
        // OPT-R4 S3/S5：worker 退出一次记一次重启；随后 stop 即停不再拉。
        use crate::metrics::MetricsRegistry;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let metrics = Arc::new(MetricsRegistry::new());
        let (tx, rx) = tokio::sync::watch::channel(false);
        let runs = Arc::new(AtomicUsize::new(0));
        let runs2 = runs.clone();
        let h = tokio::spawn(supervise_until(
            "t-restart",
            metrics.clone(),
            move || {
                let runs2 = runs2.clone();
                async move {
                    runs2.fetch_add(1, Ordering::Relaxed);
                }
            },
            rx,
        ));
        // 等一次退出重启发生（worker 空转即返，backoff 首轮 1s）。
        let deadline = Instant::now() + Duration::from_secs(20);
        while runs.load(Ordering::Relaxed) == 0 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(runs.load(Ordering::Relaxed) >= 1, "worker must run first");
        tx.send(true).expect("stop");
        tokio::time::timeout(Duration::from_secs(60), h)
            .await
            .expect("stop must join promptly")
            .expect("supervise task panicked");
        let n = runs.load(Ordering::Relaxed);
        // 停后不再拉：静置 1.5s（>首轮 backoff 1s）计数冻结。
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(runs.load(Ordering::Relaxed), n, "no respawn after stop");
    }

    // ---- OPT-R6 V1：supervisor 覆盖补齐（P1）回归锁定 ----

    /// V1 核心语义：包进 supervise 的后台循环**崩溃后会被重启**。
    ///
    /// 本项覆盖 V1 新接入的三条循环（prewarmer/prober/sweep）所依赖的机制：
    /// worker panic → JoinHandle 返回 `Err` → supervisor 退避重启 → 指标计数。
    /// 修复前这三条是裸 spawn，panic 等于该功能永久静默死亡。
    #[tokio::test]
    async fn opt_r6_v1_supervisor_restarts_panicking_worker() {
        use crate::metrics::MetricsRegistry;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let metrics = Arc::new(MetricsRegistry::new());
        let (tx, rx) = tokio::sync::watch::channel(false);
        let runs = Arc::new(AtomicUsize::new(0));
        let runs2 = runs.clone();
        let h = tokio::spawn(supervise_until(
            "opt-r6-v1-prober",
            metrics.clone(),
            move || {
                let runs2 = runs2.clone();
                async move {
                    runs2.fetch_add(1, Ordering::Relaxed);
                    // 模拟 V1 关心的场景：worker 内部 panic（旧实现下这条裸 spawn
                    // 会随 panic 静默死亡）。
                    panic!("simulated worker panic");
                }
            },
            rx,
        ));

        // 等两次重启发生（首轮 + 至少一次 backoff 后重启）。
        let deadline = Instant::now() + Duration::from_secs(20);
        while runs.load(Ordering::Relaxed) < 2 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let n = runs.load(Ordering::Relaxed);
        assert!(
            n >= 2,
            "panic 后必须被 supervisor 重启（实际重启到第 {n} 次）"
        );

        tx.send(true).expect("stop");
        tokio::time::timeout(Duration::from_secs(60), h)
            .await
            .expect("stop must join promptly")
            .expect("supervise task itself must not panic");
    }

    /// V1 telemetry 的**有尽监督**语义：`Receiver` 一次性，崩溃后不重启，
    /// 但必须**记一次指标**（否则就是静默死亡——正是 V1 要消灭的行为）。
    #[tokio::test]
    async fn opt_r6_v1_telemetry_finite_supervision_counts_but_does_not_restart() {
        use crate::metrics::MetricsRegistry;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let metrics = Arc::new(MetricsRegistry::new());
        let runs = Arc::new(AtomicUsize::new(0));
        let runs2 = runs.clone();
        // 复刻 main.rs 中 telemetry 的有尽监督包装：spawn worker → await JoinHandle
        // → 无论 Ok/Err 都记一次重启计数，且**不再拉起第二轮**。
        let render_metrics = metrics.clone();
        let wrapped = tokio::spawn(async move {
            let handle = tokio::spawn(async move {
                runs2.fetch_add(1, Ordering::Relaxed);
                panic!("simulated telemetry panic");
            });
            match handle.await {
                Ok(()) => log::error!("[Telemetry] worker exited unexpectedly"),
                Err(e) => log::error!("[Telemetry] worker panicked ({e:?})"),
            }
            render_metrics.note_supervisor_restart("telemetry");
        });

        tokio::time::timeout(Duration::from_secs(30), wrapped)
            .await
            .expect("finite supervision must return promptly")
            .expect("wrapper must not panic");
        // 只跑了一轮（无重启）。
        assert_eq!(runs.load(Ordering::Relaxed), 1, "telemetry 不得重启");
        // 但指标已记——可观测，不静默。
        let rendered = metrics.render();
        assert!(
            rendered.contains(r#"supervisor_restarts_total{worker="telemetry"} 1"#),
            "telemetry 崩溃必须记 supervisor_restarts_total（渲染中未见）"
        );
    }

    /// V1 接入后 stop 语义不回归：stop 置位后 prober/sweep/prewarmer 立刻停止拉起，
    /// 不会在优雅退出窗口里继续 churn。
    #[tokio::test]
    async fn opt_r6_v1_stop_prevents_further_restarts() {
        use crate::metrics::MetricsRegistry;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let metrics = Arc::new(MetricsRegistry::new());
        let (tx, rx) = tokio::sync::watch::channel(false);
        let runs = Arc::new(AtomicUsize::new(0));
        let runs2 = runs.clone();
        let h = tokio::spawn(supervise_until(
            "opt-r6-v1-sweep",
            metrics,
            move || {
                let runs2 = runs2.clone();
                async move {
                    runs2.fetch_add(1, Ordering::Relaxed);
                }
            },
            rx,
        ));

        let deadline = Instant::now() + Duration::from_secs(20);
        while runs.load(Ordering::Relaxed) == 0 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(runs.load(Ordering::Relaxed) >= 1, "worker must run first");
        tx.send(true).expect("stop");
        tokio::time::timeout(Duration::from_secs(60), h)
            .await
            .expect("stop must join promptly")
            .expect("supervise task panicked");
        let n = runs.load(Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(runs.load(Ordering::Relaxed), n, "no respawn after stop");
    }

    // ---- OPT-R14 B3：平台感知 grace 默认值 ----

    /// Unix 侧行为**零变化**：仍是 300s（真正的优雅停机等待窗口）。
    #[test]
    fn opt_r14_default_grace_unix_unchanged() {
        assert_eq!(
            crate::default_grace_secs(false),
            300,
            "Unix 默认必须保持 300（存量行为零变化）"
        );
    }

    /// Windows 侧必须**远大于 300s**，否则框架会在 300s 后杀死进程。
    #[test]
    fn opt_r14_default_grace_windows_avoids_300s_self_kill() {
        let g = crate::default_grace_secs(true);
        assert!(g > 300, "Windows 默认 grace 必须 >300s，实测 {g}");
        assert_ne!(g, 0, "绝不能为 0：会让 Windows 上立即退出，比现状更糟");
        assert_eq!(g, 86_400, "实测值锁定为 1 天（避免静默改动意外不知情）");
    }

    /// 两平台必须**不同**：相同就白白定了平台感知的意义。
    #[test]
    fn opt_r14_default_grace_platforms_differ() {
        assert_ne!(
            crate::default_grace_secs(true),
            crate::default_grace_secs(false),
            "两平台默认值必须不同"
        );
    }

    /// 当前构建平台上的实际默认值，与 `cfg!(windows)` 一致且**非零**。
    #[test]
    fn opt_r14_actual_platform_default_is_nonzero() {
        let g = crate::default_grace_secs(cfg!(windows));
        assert!(g > 0, "当前平台的实际默认不得为 0（否则立退）");
    }
}
