//! Initialize warehouse health and register SLA auditing and ingestion.

use super::{startup_jitter, supervise_until, STREAM_KEY};
use crate::app::config::{env_secs, env_str};
use crate::{
    analytics::{self, AnalyticsEngine},
    ch_sink::ChSinkWorker,
    vendor_arbitrage::VendorArbitrageWorker,
};
use crate::{metrics::MetricsRegistry, router::RouterEngine, startup_config::StartupConfig};
use redis::aio::ConnectionManager;
use std::sync::Arc;
use tokio::sync::watch;

const CLICKHOUSE_URL: &str = "http://127.0.0.1:8123";
const CLICKHOUSE_USER: &str = "proxy";
const CLICKHOUSE_PASSWORD: &str = "123456";
const CLICKHOUSE_DB: &str = "proxy";

pub(in crate::app) async fn start_warehouse(
    router: &Arc<RouterEngine>,
    metrics: &Arc<MetricsRegistry>,
    redis_conn: Option<&ConnectionManager>,
    startup: &StartupConfig,
    shutdown_tx: &watch::Sender<bool>,
) {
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
        startup
            .clickhouse_password
            .as_deref()
            .unwrap_or(CLICKHOUSE_PASSWORD),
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
    if let Some(conn) = redis_conn {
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
            shutdown_tx.subscribe(),
        ));
    } else {
        log::warn!("[GW-R2] sink pump offline (no Redis), warehouse landings paused");
    }
}
