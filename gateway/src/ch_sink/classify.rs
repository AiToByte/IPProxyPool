use crate::analytics::TelemetryRow;
use crate::circuit_breaker::field_text;
use crate::telemetry::TelemetryEvent;
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;

/// OPT-R15：`telemetry_sink_up{backend="clickhouse"}` 的 backend 标签。
/// CH 挂 ⇒ stream 里数据堆积但不 ack，pending 持续增长（这一层与 Redis 级互相独立：
/// Redis 好、CH 坏时 `backend="redis"` 仍是 1，只有 CH 这条转 0）。
pub const SINK_BACKEND_CLICKHOUSE: &str = "clickhouse";

/// Sink consumer group (separate from the circuit-breaker group).
pub const SINK_GROUP: &str = "ch_sink_group";
/// Pending entries idle longer than this are reclaimed after a crash.
pub const RECLAIM_IDLE: Duration = Duration::from_secs(60);
/// Backoff when ClickHouse insert fails (weights/acks hold, loop continues).
pub const INSERT_BACKOFF: Duration = Duration::from_secs(1);
/// R2-5 已见 event_id 窗口（仅当前进程内存有效，不跨重启持久化）。
/// 用于同进程内对消重复的 fresh XADD；不能作为崩溃恢复或跨重启去重保证。
pub const SEEN_IDS_CAP: usize = 10_000;

pub(super) fn advance_reclaim_cursor(
    cursor: &mut String,
    reply: &redis::streams::StreamAutoClaimReply,
) {
    *cursor = reply.next_stream_id.clone();
}

/// Parse one stream entry into a warehouse row (`None` = poison, ack+skip).
/// R2-5：返回 `(row, event_id)`，空 id 表示滚动升级中的老事件（永不去重）。
pub fn parse_entry(fields: &HashMap<String, redis::Value>) -> Option<(TelemetryRow, String)> {
    let payload = field_text(fields, "payload")?;
    let event: TelemetryEvent = serde_json::from_str(&payload).ok()?;
    let id = event.event_id.clone();
    Some((TelemetryRow::from(&event), id))
}

/// R2-5 已见 ID 环形窗（仅当前进程内存有效，重启后不持久化）。
/// `check_and_insert` 是复合操作，调用方无需二次查找。
pub struct SeenIds {
    set: HashSet<String>,
    order: VecDeque<String>,
    cap: usize,
}

impl SeenIds {
    pub fn new(cap: usize) -> Self {
        Self {
            set: HashSet::with_capacity(cap.min(1024)),
            order: VecDeque::with_capacity(cap.min(1024)),
            cap: cap.max(1),
        }
    }

    /// 没见过 → 记录并返回 false；见过 → true（重复）。
    /// 空串永不记录、永不命中（老事件全放行）。
    pub fn check_and_insert(&mut self, id: &str) -> bool {
        if id.is_empty() {
            return false;
        }
        if self.set.contains(id) {
            return true;
        }
        if self.order.len() >= self.cap {
            if let Some(old) = self.order.pop_front() {
                self.set.remove(&old);
            }
        }
        self.set.insert(id.to_string());
        self.order.push_back(id.to_string());
        false
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.set.len()
    }
}
