//! Register Redis consumers and transfer the telemetry receiver to its single owner.

use super::{supervise_until, STREAM_KEY};
use crate::{
    circuit_breaker::{PassiveCircuitBreaker, DELTA_CHANNEL},
    health::RuntimeHealthState,
    telemetry::{TelemetryEvent, TelemetryWorker},
};
use crate::{metrics::MetricsRegistry, router::RouterEngine};
use redis::aio::ConnectionManager;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::sync::watch;

const CONSUMER_GROUP: &str = "circuit_breaker_group";

pub(in crate::app) struct TelemetryInput {
    pub(in crate::app) receiver: mpsc::Receiver<TelemetryEvent>,
    pub(in crate::app) dropped: Arc<AtomicU64>,
    pub(in crate::app) shards: usize,
    pub(in crate::app) health: Arc<RuntimeHealthState>,
}

pub(in crate::app) fn start_redis(
    redis_conn: Option<&ConnectionManager>,
    redis_client: &redis::Client,
    router: &Arc<RouterEngine>,
    metrics: &Arc<MetricsRegistry>,
    telemetry: TelemetryInput,
    shutdown_tx: &watch::Sender<bool>,
) {
    if let Some(conn) = redis_conn {
        // GW-6：启动阶段已完成严格校验；这里仅使用经过校验的单 stream 配置。
        // 多分片纯工具保留供消费端接通后的后续迭代，不在当前链路误启用。
        // Telemetry batch worker → Redis Stream（OPT-4：传入共享丢弃计数器）。
        let tele_worker = TelemetryWorker::new(
            telemetry.receiver,
            conn.clone(),
            telemetry.dropped,
            metrics.clone(),
            telemetry.shards,
        );
        // Telemetry owns a one-shot receiver; a stopped worker cannot be rebuilt safely.
        // Reflect that terminal state in readiness so the data plane is not reported ready.
        let tele_health = telemetry.health.clone();
        let tele_metrics = metrics.clone();
        telemetry.health.set_telemetry_worker_ready(true);
        let tele_handle = tokio::spawn(tele_worker.run());
        tokio::spawn(async move {
            let reason = match tele_handle.await {
                Ok(()) => {
                    log::error!("[Telemetry] worker exited unexpectedly; readiness disabled");
                    "exited"
                }
                Err(error) => {
                    log::error!("[Telemetry] worker panicked ({error:?}); readiness disabled");
                    "panicked"
                }
            };
            tele_health.set_telemetry_worker_ready(false);
            tele_metrics.note_supervisor_restart("telemetry");
            log::error!("[Telemetry] worker terminal state={reason}");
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
            shutdown_tx.subscribe(),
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
            shutdown_tx.subscribe(),
        ));
    } else {
        // R2-4：降级收发两端都丢弃（tx 随 publisher 闭包释放、rx 在此释放），
        // 通道彻底关闭，无残留缓冲。
        drop(telemetry.receiver);
    }
}
