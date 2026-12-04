//! Restartable background tasks. Stop prevents new runs and interrupts backoff.
//! A running task retains responsibility for observing shutdown.

use crate::metrics::MetricsRegistry;
use rand::Rng;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

/// R2-7 三 60s ticker 启动错峰窗口（prober/sweep/arbitrage 各睡 0..5s 再进首轮，
/// 稳态节拍不变；日志以 `staggered start` 行对齐验证）。
const STARTUP_JITTER_WINDOW: Duration = Duration::from_secs(5);
/// R2-7 启动错峰：返回 0..`STARTUP_JITTER_WINDOW` 的随机延迟，后台 ticker
/// 进首轮前各睡一次（prober/sweep/arbitrage 三 60s 同相位打散；稳态节拍不变）。
pub(in crate::app) fn startup_jitter() -> Duration {
    Duration::from_millis(rand::thread_rng().gen_range(0..STARTUP_JITTER_WINDOW.as_millis() as u64))
}

pub(crate) async fn supervise_until<Make, Fut>(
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
