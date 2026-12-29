use super::{
    TelemetryEvent, SINK_BACKEND_REDIS, STREAM_MAXLEN, TELEMETRY_BATCH_SIZE,
    TELEMETRY_FLUSH_INTERVAL, TELEMETRY_FLUSH_RETRY_DELAY,
};
use crate::metrics::MetricsRegistry;
use crate::redis_shard::RedisStreamSharder;
use redis::aio::ConnectionManager;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use std::time::Duration;
use tokio::sync::mpsc;

/// A2：把 batch 逐条序列化后装进 pipe，返回实际进 pipe 的条数 `queued`。
///
/// 序列化失败的事件直接跳过，由调用方按 `batch.len() - queued` 单独计数
///（落库失败只按 `queued` 计，不再按整批累加）。
/// `serialize` 参数供单测注入失败：线上 `serde_json` 对本 struct 几乎不失败，
/// 不可注入则 `queued==0` 全失败分支与部分失败都不可测。
pub(super) fn encode_batch(
    batch: &[TelemetryEvent],
    stream_key: &str,
    pipe: &mut redis::Pipeline,
    serialize: impl Fn(&TelemetryEvent) -> Option<String>,
) -> u64 {
    let mut queued = 0u64;
    for event in batch {
        if let Some(json_data) = serialize(event) {
            queued += 1;
            // R2-9：XADD 必须用自动 ID `*`。R2-4 的显式 ID（`{ms}-{pid}-{seq}`
            // 三段式）不是合法 Redis Stream ID（只允许数字型 `<ms>-<seq>`），
            // 对真 Redis 全部落库失败（R2-9 curl 回归抓获；此前 live 全为
            // Docker 宕机下的自跳过，见 EXEC_LOG 更正）。
            // 幂等不靠 Stream ID：重试产生的新条目由 payload 内 `event_id`
            // 经 sink 侧 `SeenIds` 窗去重（R2-5），CB 消费组按 payload 语义
            // 处理，两边都不依赖 Stream ID 相等。
            // R2-5：MAXLEN ~ 上限，消费组全挂时 Redis 不爆（老数据先丢）。
            pipe.xadd_maxlen(
                stream_key,
                redis::streams::StreamMaxlen::Approx(STREAM_MAXLEN),
                "*",
                &[
                    ("payload", json_data),
                    ("domain", event.target_domain.clone()),
                    ("status", event.status_code.to_string()),
                ],
            );
        }
    }
    queued
}

/// Background batch worker: aggregates events and pipelines XADD to Redis.
pub struct TelemetryWorker {
    receiver: mpsc::Receiver<TelemetryEvent>,
    redis_conn: ConnectionManager,
    batch_size: usize,
    flush_interval: Duration,
    /// OPT-4 丢弃计数：flush 重试一次仍失败时累加于此。
    /// 与 `MetricsRegistry` 持有同一个 `Arc`（main 装配），由 metrics 侧渲染，
    /// 网关 `logging` 无需经手——worker 直写，数据面零阻塞语义不变。
    /// A2 口径：落库失败按实际进 pipe 的 `queued` 计数；序列化失败
    ///（`batch_len - queued`，含 `queued==0` 全失败分支）单独累加于此，
    /// 不再按整批 `batch_len` 累加。通道满另计 `channel_dropped`。
    flush_dropped: Arc<AtomicU64>,
    /// OPT-R15：落地端健康上报口（与 `flush_dropped` 同一个 `MetricsRegistry`）。
    /// 只在真正与 Redis 交互成功/失败时调用——序列化失败不算落地端问题。
    metrics: Arc<MetricsRegistry>,
    /// R2-4 空 id 回填序号（正常只走 emit 配号；直调 worker 的单测/旧代码走这里）。
    fallback_seq: u64,
    /// GW-6：Redis Stream 分片数（默认 1=单 stream，兼容现有行为）。
    stream_shards: usize,
}

impl TelemetryWorker {
    /// 新建落库 worker。
    ///
    /// - `flush_dropped` 必须与 metrics 注册表共享同一个 `Arc`（见 `main.rs`），
    ///   以便丢弃数实时进 `telemetry_dropped_total`；
    /// - 签名变更（OPT-4/R2-4/GW-6）：调用方（main + live 单测）需同步传入计数器
    ///   与分片数；`stream_key` 内部由 `RedisStreamSharder` 决定（shards=1 时即
    ///   `stream:proxy:telemetry`，与历史行为一致）。
    pub fn new(
        receiver: mpsc::Receiver<TelemetryEvent>,
        redis_conn: ConnectionManager,
        flush_dropped: Arc<AtomicU64>,
        metrics: Arc<MetricsRegistry>,
        stream_shards: usize,
    ) -> Self {
        Self {
            receiver,
            redis_conn,
            batch_size: TELEMETRY_BATCH_SIZE,
            flush_interval: TELEMETRY_FLUSH_INTERVAL,
            flush_dropped,
            metrics,
            fallback_seq: 0,
            stream_shards: stream_shards.max(1),
        }
    }

    pub async fn run(mut self) {
        let mut buffer = Vec::with_capacity(self.batch_size);
        // R2-4：interval 节拍替代每轮新建 sleep，低 QPS 下 flush 延迟稳定，
        // 高 QPS 下满批即刷不等待节拍。
        let mut ticker = tokio::time::interval(self.flush_interval);
        ticker.tick().await; // 首 tick 立即就绪：跳过，避免启动空转一次。

        loop {
            tokio::select! {
                Some(event) = self.receiver.recv() => {
                    buffer.push(event);
                    if buffer.len() >= self.batch_size {
                        self.flush(&mut buffer).await;
                    }
                }
                _ = ticker.tick() => {
                    if !buffer.is_empty() {
                        self.flush(&mut buffer).await;
                    }
                }
            }
        }
    }

    async fn flush(&mut self, buffer: &mut Vec<TelemetryEvent>) {
        if buffer.is_empty() {
            return;
        }

        // 先整批移出：重发/丢弃都按实际口径计数，避免移出后长度丢失。
        let mut batch: Vec<TelemetryEvent> = std::mem::take(buffer);
        // R2-4/R2-9：空 id 兜底回填（payload 级幂等键完整，sink 去重窗消费它）。
        for event in &mut batch {
            if event.event_id.is_empty() {
                self.fallback_seq += 1;
                event.event_id = format!("{}-fallback-{}", event.timestamp, self.fallback_seq);
            }
        }
        // GW-6：按 shard 分流。shards=1 时走原单 stream 逻辑（零行为变更）。
        let sharder = RedisStreamSharder::new(self.stream_shards);
        let mut shard_batches: Vec<Vec<TelemetryEvent>> = vec![Vec::new(); sharder.shards()];
        for event in batch {
            let i = sharder.shard_for_domain(&event.target_domain);
            shard_batches[i].push(event);
        }

        for (i, shard_batch) in shard_batches.into_iter().enumerate() {
            if shard_batch.is_empty() {
                continue;
            }
            let stream_key = sharder.stream_key_for(i);
            let mut pipe = redis::pipe();
            // A2：只统计实际进 pipe 的 queued；序列化失败单独计数，不按整批累加。
            let queued = encode_batch(&shard_batch, &stream_key, &mut pipe, |e| {
                serde_json::to_string(e).ok()
            });
            let ser_failed = (shard_batch.len() as u64).saturating_sub(queued);
            if ser_failed > 0 {
                self.flush_dropped.fetch_add(ser_failed, Ordering::Relaxed);
            }

            // OPT-4：失败 → 睡 100ms 重发一次 → 仍失败则丢弃并计数。
            // R2-9：重试是同一 pipe 重放（自动 ID 下产生新条目，重复由 sink 侧
            // payload `event_id` 去重窗对消）。
            // A2：queued==0 说明整批序列化失败：上面已单独计数，这里打 warn 后返回；
            // 空 pipe 不 query。
            if queued == 0 {
                log::warn!(
                    "[TelemetryWorker] shard {i} serialize failed, dropped {} events",
                    shard_batch.len()
                );
                // OPT-R15：序列化失败**不**标记落地端不健康——那是网关自己的问题，
                // 标到 Redis/ClickHouse 上会把责任指错方向，也无法靠改依赖解决。
                continue;
            }
            let mut conn = self.redis_conn.clone();
            if let Err(first) = pipe.query_async::<()>(&mut conn).await {
                log::warn!("[TelemetryWorker] shard {i} flush failed ({first:?}), retrying once");
                // OPT-R15：首次失败即置 `up=0`（语义是"最近一次尝试"，告警侧用持续时间过滤毛刺）。
                self.metrics.mark_sink_failed(SINK_BACKEND_REDIS);
                tokio::time::sleep(TELEMETRY_FLUSH_RETRY_DELAY).await;
                let mut retry_conn = self.redis_conn.clone();
                if let Err(second) = pipe.query_async::<()>(&mut retry_conn).await {
                    // A2：按实际进 pipe 的 queued 计数（原来按整批 batch_len，
                    // 含未进 pipe 的序列化失败，虚高），供 SLA 审计。
                    self.flush_dropped.fetch_add(queued, Ordering::Relaxed);
                    log::error!(
                        "[TelemetryWorker] shard {i} retry failed, dropped {queued} events: {second:?}"
                    );
                }
            } else {
                // OPT-R15：XADD 成功——Redis 这一级健康。
                self.metrics.mark_sink_ok(SINK_BACKEND_REDIS);
            }
        }
    }
}
