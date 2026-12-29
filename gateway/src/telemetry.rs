//! GW-2 zero-blocking telemetry bus: MPSC ring + batched Redis Stream flush.
//!
//! Data-plane workers must never perform synchronous network I/O. Events are
//! pushed via [`TelemetryPublisher::emit`] (`try_send`, dropped when full) and
//! flushed by [`TelemetryWorker`] in batches of 200 / every 100ms into
//! `stream:proxy:telemetry` as `XADD * payload=<json> domain=<d> status=<code>`.

use std::time::Duration;

mod event;
mod publisher;
mod redis_worker;

pub use event::TelemetryEvent;
pub use publisher::TelemetryPublisher;
pub use redis_worker::TelemetryWorker;

/// OPT-R15：`telemetry_sink_up{backend="redis"}` 的 backend 标签。
/// Redis 挂了 ⇒ 数据进不了 stream，`ChSinkWorker` 也就无源可读，整条遥测链断在第一级。
pub const SINK_BACKEND_REDIS: &str = "redis";

/// Data-plane channel capacity: full queue drops, never blocks (GW-2a).
pub const TELEMETRY_CHANNEL_CAP: usize = 10_000;
/// Batch flush thresholds (GW-2a).
pub const TELEMETRY_BATCH_SIZE: usize = 200;
pub const TELEMETRY_FLUSH_INTERVAL: Duration = Duration::from_millis(100);
/// OPT-4 落库重试间隔：首次 XADD 失败后睡这么久再重发一次。
pub const TELEMETRY_FLUSH_RETRY_DELAY: Duration = Duration::from_millis(100);
/// R2-5 Stream 上限（约数）：CB/sink 双双挂掉时 Redis 不爆内存。
/// 10 万条按当前量级是数小时缓冲；追不上的消费组以新数据为准（文档写明）。
pub const STREAM_MAXLEN: usize = 100_000;

#[cfg(test)]
use crate::metrics::MetricsRegistry;
#[cfg(test)]
use crate::telemetry::redis_worker::encode_batch;
#[cfg(test)]
use redis::aio::ConnectionManager;
#[cfg(test)]
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
#[cfg(test)]
use tokio::sync::mpsc;
#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> TelemetryEvent {
        TelemetryEvent {
            event_id: "7-123-0".to_string(),
            trace_id: String::new(),
            client_ip: "10.0.1.2".to_string(),
            target_domain: "api.target.com".to_string(),
            out_ip: "185.220.101.5".to_string(),
            provider: "mock-a".to_string(),
            tier: "residential".to_string(),
            country: "US".to_string(),
            status_code: 403,
            latency_ms: 42,
            transferred_bytes: 0,
            retry_count: 0,
            tenant_id: None,
            error_type: None,
            timestamp: 1_700_000_000,
        }
    }

    #[test]
    fn event_json_roundtrip() {
        let e = sample();
        let json = serde_json::to_string(&e).unwrap();
        let back: TelemetryEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(e, back);
    }

    #[test]
    fn legacy_json_without_id_deserializes() {
        // R2-4：滚动升级中老 JSON 无 event_id，反序列化得 ""（worker 回填兜底）。
        let back: TelemetryEvent =
            serde_json::from_str(r#"{"client_ip":"c","target_domain":"d","out_ip":"o","provider":"p","tier":"t","country":"c","status_code":200,"latency_ms":1,"transferred_bytes":0,"retry_count":0,"tenant_id":null,"error_type":null,"timestamp":1}"#)
                .unwrap();
        assert_eq!(back.event_id, "");
    }

    #[test]
    fn emit_assigns_unique_ids_and_keeps_preset() {
        // R2-4：空 id 配号唯一；预置 id 不覆盖。
        let (tx, mut rx) = mpsc::channel::<TelemetryEvent>(10);
        let publisher = TelemetryPublisher::new(tx, Arc::new(AtomicU64::new(0)));
        let mut a = sample();
        a.event_id.clear();
        let mut b = sample();
        b.event_id.clear();
        let mut c = sample();
        c.event_id = "keep-me".to_string();
        publisher.emit(a);
        publisher.emit(b);
        publisher.emit(c);
        let ra = rx.try_recv().unwrap();
        let rb = rx.try_recv().unwrap();
        let rc = rx.try_recv().unwrap();
        assert!(!ra.event_id.is_empty());
        assert!(!rb.event_id.is_empty());
        assert_ne!(ra.event_id, rb.event_id);
        assert_eq!(rc.event_id, "keep-me");
    }

    #[test]
    fn emit_never_blocks_when_full() {
        let (tx, _rx) = mpsc::channel::<TelemetryEvent>(1);
        // R2-4：满队列丢弃计数（首个占槽，后两个丢弃）。
        let dropped = Arc::new(AtomicU64::new(0));
        let publisher = TelemetryPublisher::new(tx, dropped.clone());
        // Fill the single slot, then overflow must still return immediately.
        publisher.emit(sample());
        publisher.emit(sample());
        publisher.emit(sample());
        assert_eq!(dropped.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn a2_flush_counts_queued_not_batch_len() {
        // A2：5 条中 2 条序列化失败 → 实际进 pipe 只有 3 条；
        // 落库失败只能按 queued=3 计数（原来按整批 5 累加，虚高）。
        let mut batch = vec![sample(), sample(), sample(), sample(), sample()];
        batch[1].client_ip = "ser-fail".to_string();
        batch[3].client_ip = "ser-fail".to_string();
        let mut pipe = redis::pipe();
        let queued = encode_batch(&batch, "stream:test", &mut pipe, |e| {
            if e.client_ip == "ser-fail" {
                None
            } else {
                serde_json::to_string(e).ok()
            }
        });
        let batch_len = batch.len() as u64;
        assert_eq!(queued, 3);
        assert_eq!(batch_len.saturating_sub(queued), 2);
        assert_ne!(queued, batch_len);
    }

    #[test]
    fn a2_zero_queued_counts_batch_instead_of_missing() {
        // A2：整批序列化失败（queued==0）时丢数 = 整批 batch_len，
        // 不能像原来那样直接 return 记 0（漏计）。
        let batch = vec![sample(), sample()];
        let mut pipe = redis::pipe();
        let queued = encode_batch(&batch, "stream:test", &mut pipe, |_| None);
        assert_eq!(queued, 0);
        let batch_len = batch.len() as u64;
        let ser_failed = batch_len.saturating_sub(queued);
        assert_eq!(ser_failed, batch_len);
        assert_ne!(ser_failed, 0);
    }

    /// Live Redis integration: worker batch-flushes one event into a test
    /// stream. Skips (passes) when Redis is unreachable, e.g. Docker daemon
    /// down on Windows dev boxes. Run with `cargo test -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn live_flush_writes_stream() {
        use redis::AsyncCommands;
        // OPT-R4 C6：live 测试读 REDIS_URL（带密 compose），缺省沿用无密本机。
        let url =
            std::env::var("REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:6379/".to_string());
        let client = match redis::Client::open(url) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("SKIP live_flush_writes_stream: bad URL ({e:?})");
                return;
            }
        };
        let manager = match tokio::time::timeout(
            Duration::from_secs(2),
            ConnectionManager::new(client.clone()),
        )
        .await
        {
            Ok(Ok(m)) => m,
            _ => {
                eprintln!("SKIP live_flush_writes_stream: Redis unreachable");
                return;
            }
        };
        let (tx, rx) = mpsc::channel::<TelemetryEvent>(TELEMETRY_CHANNEL_CAP);
        // OPT-4：live 工人持独立计数器（与线上 main 的共享装配语义一致，单测不污染全局）。
        let dropped = Arc::new(AtomicU64::new(0));
        // GW-6：shards=1 时 key 固定为 `stream:proxy:telemetry`（与新建逻辑一致）。
        let stream_key = crate::redis_shard::TELEMETRY_STREAM_BASE.to_string();
        let worker = TelemetryWorker::new(
            rx,
            manager.clone(),
            dropped,
            Arc::new(MetricsRegistry::new()),
            1, // stream_shards：单 stream，兼容现有行为
        );
        tokio::spawn(worker.run());
        // R2-4：publisher 持独立通道计数器（live 只断言落库，不污染 flush 口径）。
        TelemetryPublisher::new(tx, Arc::new(AtomicU64::new(0))).emit(sample());
        tokio::time::sleep(Duration::from_millis(600)).await;
        let mut conn = manager.clone();
        let reply: redis::RedisResult<redis::streams::StreamRangeReply> =
            conn.xrange_all(&stream_key).await;
        match reply {
            Ok(entries) => assert!(!entries.ids.is_empty(), "stream should hold flushed event"),
            Err(e) => panic!("xrange failed on reachable Redis: {e:?}"),
        }
        let _: () = conn.del(&stream_key).await.unwrap_or(());
    }
}
