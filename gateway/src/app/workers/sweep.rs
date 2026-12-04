//! Construct the SOCKS bridge and schedule runtime-state cleanup.

use super::{startup_jitter, supervise_until};
use crate::app::config::{clamp_bridge_timeout, env_secs, env_str};
use crate::{bandit::BanditArm, gateway, socks_bridge::SocksBridge};
use crate::{metrics::MetricsRegistry, router::RouterEngine};
use dashmap::DashMap;
use std::sync::Arc;
use tokio::sync::watch;

pub(in crate::app) fn start_sweep(
    router: &Arc<RouterEngine>,
    bandit_arms: &Arc<DashMap<String, Arc<BanditArm>>>,
    metrics: &Arc<MetricsRegistry>,
    shutdown_tx: &watch::Sender<bool>,
) -> Arc<SocksBridge> {
    // 4d. OPT-1 职守清理：每 60s 清过期会话/隔离 + 修剪游离臂，防长稳内存泄漏。
    // R2-7：启动错峰（与 prober/arbitrage 三 60s ticker 打散，不再对齐惊群）。
    // R2-8：清理间隔 env 化（`SWEEP_INTERVAL_SECS`，默认 60s）。
    // P2-7：同节拍淘汰 bridge 闲置 Client（socks 节点下线/账密 rotation 后 key 不常驻）。
    let sweep_router = router.clone();
    let sweep_arms = bandit_arms.clone();
    let sweep_metrics = metrics.clone();
    let sweep_interval = env_secs("SWEEP_INTERVAL_SECS", 60);
    // Bound the timeout before the bridge uses it in request deadline arithmetic.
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

    socks_bridge
}
