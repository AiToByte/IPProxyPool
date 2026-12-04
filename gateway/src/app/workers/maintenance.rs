//! Register metrics exposition and connection prewarming.

use super::supervise_until;
use crate::{app::config::env_secs, metrics::serve_metrics, pool::ConnectionPrewarmer};
use crate::{metrics::MetricsRegistry, router::RouterEngine};
use std::sync::Arc;
use tokio::sync::watch;

pub(in crate::app) fn start_metrics(
    metrics: &Arc<MetricsRegistry>,
    serve_addr: String,
    stop: watch::Receiver<bool>,
) {
    // OPT-R4 S3/S5: metrics serve under supervise_until.
    let serve_metrics_clone = metrics.clone();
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
        stop,
    ));
}

pub(in crate::app) fn start_prewarm(
    router: &Arc<RouterEngine>,
    metrics: &Arc<MetricsRegistry>,
    stop: watch::Receiver<bool>,
) {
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
        stop,
    ));
}
