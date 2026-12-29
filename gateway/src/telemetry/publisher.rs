use super::TelemetryEvent;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use tokio::sync::mpsc;

/// Data-plane handle: ultra-fast non-blocking push.
pub struct TelemetryPublisher {
    sender: mpsc::Sender<TelemetryEvent>,
    /// R2-4 发号器：`emit` 为空 `event_id` 配 `{ms}-{pid}-{seq}`（本进程唯一）。
    seq: AtomicU64,
    /// R2-4 通道丢弃计数（满队列/已关闭）：与 metrics 共享（publisher 直写，
    /// metrics 只读渲染 `telemetry_channel_dropped_total`）。
    channel_dropped: Arc<AtomicU64>,
}

impl TelemetryPublisher {
    pub fn new(sender: mpsc::Sender<TelemetryEvent>, channel_dropped: Arc<AtomicU64>) -> Self {
        Self {
            sender,
            seq: AtomicU64::new(0),
            channel_dropped,
        }
    }

    /// Push an event; drops (counted) when the queue is full or closed.
    /// Never blocks the data plane.
    #[inline]
    pub fn emit(&self, mut event: TelemetryEvent) {
        if event.event_id.is_empty() {
            let n = self.seq.fetch_add(1, Ordering::Relaxed);
            event.event_id = format!(
                "{}-{}-{n}",
                TelemetryEvent::now_unix_ms(),
                std::process::id()
            );
        }
        if self.sender.try_send(event).is_err() {
            self.channel_dropped.fetch_add(1, Ordering::Relaxed);
            log::debug!("[Telemetry] channel full/closed, event dropped");
        }
    }
}
