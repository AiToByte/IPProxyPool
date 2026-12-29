use super::classify::{
    advance_reclaim_cursor, parse_entry, SeenIds, INSERT_BACKOFF, RECLAIM_IDLE, SEEN_IDS_CAP,
    SINK_BACKEND_CLICKHOUSE, SINK_GROUP,
};
use crate::analytics::{AnalyticsEngine, TelemetryRow};
use crate::metrics::MetricsRegistry;
use redis::{aio::ConnectionManager, AsyncCommands};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

pub struct ChSinkWorker {
    redis_conn: ConnectionManager,
    pub(super) analytics: Arc<AnalyticsEngine>,
    stream_key: String,
    pub(super) group: String,
    pub(super) consumer: String,
    batch_size: usize,
    flush_interval: Duration,
    pub(super) reclaim_cursor: String,
    /// R2-5 去重窗：仅当前进程内存有效，不能消除跨重启重放。
    seen: SeenIds,
    /// OPT-R15：落地端健康上报口（ClickHouse 这一级；Redis 级由 `TelemetryWorker` 上报）。
    metrics: Arc<MetricsRegistry>,
}

impl ChSinkWorker {
    pub fn new(
        redis_conn: ConnectionManager,
        analytics: Arc<AnalyticsEngine>,
        stream_key: String,
        metrics: Arc<MetricsRegistry>,
    ) -> Self {
        let batch_size = analytics.batch_size();
        let flush_interval = analytics.flush_interval();
        Self {
            redis_conn,
            analytics,
            stream_key,
            group: SINK_GROUP.to_string(),
            consumer: format!("sink_{}", std::process::id()),
            batch_size,
            flush_interval,
            reclaim_cursor: "0-0".to_string(),
            seen: SeenIds::new(SEEN_IDS_CAP),
            metrics,
        }
    }

    /// R2-5 单条目分类（纯内存操作，无网络 I/O，可单测）：
    /// - 毒丸（坏 JSON）→ `skip_ids`（即时 ack，永不卡组）；
    /// - 重复 event_id → `skip_ids`（debug，不进仓）；
    /// - 有效 → `rows` + `valid_ids`（超 `rows_cap` 则两边都不进，
    ///   不 ack 不丢，留待下轮，内存有界）；
    /// - 空 id 老事件 → 按有效处理（永不去重）。
    /// - P5 重放直通：`is_redelivery` 为 true（autoclaim 取回的 hold 条目，
    ///   同 stream id 重现）时跳过去重检查，直进 rows——hold 条目首读已进当前进程的去重窗，
    ///   若再检查必被误判重复而吞掉（P5-2 CH 中断演练抓获的静默丢数，见 EXEC_LOG）。
    ///   进程重启后内存窗会丢失，因此这里不提供跨重启去重保证。
    ///   重试新条目恒走 fresh 路径（不同 stream id），去重语义不受影响。
    ///   自由函数（不借 `self`）：单测无需构造 worker（免 Redis/CH）。
    // 8 参数沿 ProxyNode::new 惯例放行（调用点皆为固定容器＋标量，打包反增分配）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn classify_entry(
        seen: &mut SeenIds,
        id: String,
        fields: &HashMap<String, redis::Value>,
        rows: &mut Vec<TelemetryRow>,
        valid_ids: &mut Vec<String>,
        skip_ids: &mut Vec<String>,
        rows_cap: usize,
        is_redelivery: bool,
    ) {
        match parse_entry(fields) {
            Some((row, event_id)) => {
                if !is_redelivery && !event_id.is_empty() && seen.check_and_insert(&event_id) {
                    log::debug!("[ChSink] duplicate {event_id} ({id}) acked+skipped");
                    skip_ids.push(id);
                } else if rows.len() < rows_cap {
                    rows.push(row);
                    valid_ids.push(id);
                } else {
                    log::warn!("[ChSink] rows cap {rows_cap} hit, holding {id} for next cycle");
                }
            }
            None => {
                log::warn!("[ChSink] poison entry {id} acked+skipped");
                skip_ids.push(id);
            }
        }
    }

    /// One reclaim + read + land cycle. Returns rows landed (0 on idle/error).
    pub async fn pump_once(&mut self) -> usize {
        let mut valid_ids: Vec<String> = Vec::new();
        let mut skip_ids: Vec<String> = Vec::new();
        let mut rows: Vec<TelemetryRow> = Vec::new();
        // R2-5 背压上限：单轮 reclaim(batch) + fresh(batch) 至多 2×batch，
        // 显式 cap 截断护内存（CH 宕机时不积压）。
        let rows_cap = self.batch_size.saturating_mul(2).max(1);

        // 1. Reclaim stale pending from crashed consumers.
        let mut conn = self.redis_conn.clone();
        let opts = redis::streams::StreamAutoClaimOptions::default().count(self.batch_size);
        let reclaim_start = self.reclaim_cursor.clone();
        if let Ok(reply) = conn
            .xautoclaim_options(
                &self.stream_key,
                &self.group,
                &self.consumer,
                RECLAIM_IDLE.as_millis() as usize,
                &reclaim_start,
                opts,
            )
            .await
        {
            let reply: redis::streams::StreamAutoClaimReply = reply;
            // Redis returns the next scan position even when no entries were claimed.
            // Advance only after a successful command; pending entries remain durable
            // when ClickHouse insertion fails, and the next cycle continues the scan.
            advance_reclaim_cursor(&mut self.reclaim_cursor, &reply);
            for entry in reply.claimed {
                Self::classify_entry(
                    &mut self.seen,
                    entry.id,
                    &entry.map,
                    &mut rows,
                    &mut valid_ids,
                    &mut skip_ids,
                    rows_cap,
                    true, // P5：重放直通（hold 条目首读已进窗，再检查必误判重复而吞数）
                );
            }
        }

        // 2. Read fresh entries (block up to one flush interval).
        let read_opts = redis::streams::StreamReadOptions::default()
            .group(&self.group, &self.consumer)
            .count(self.batch_size)
            .block(self.flush_interval.as_millis() as usize);
        match conn
            .xread_options(&[&self.stream_key], &[">"], &read_opts)
            .await
        {
            Ok(reply) => {
                let reply: redis::streams::StreamReadReply = reply;
                for key in reply.keys {
                    for entry in key.ids {
                        Self::classify_entry(
                            &mut self.seen,
                            entry.id,
                            &entry.map,
                            &mut rows,
                            &mut valid_ids,
                            &mut skip_ids,
                            rows_cap,
                            false, // 新条目走去重检查（重试 XADD 对消于此）
                        );
                    }
                }
            }
            Err(e) => {
                log::debug!("[ChSink] stream read error: {e:?}");
            }
        }

        // 3. Poison/duplicate entries are ACKed independently from valid data.
        if !skip_ids.is_empty() {
            match conn
                .xack::<_, _, _, usize>(&self.stream_key, &self.group, &skip_ids)
                .await
            {
                Ok(acked) if acked == skip_ids.len() => {}
                Ok(acked) => {
                    log::warn!(
                        "[ChSink] skip ACK incomplete: acked {acked}/{} entries",
                        skip_ids.len()
                    );
                    self.metrics.note_sink_ack_failure();
                }
                Err(error) => {
                    log::warn!("[ChSink] skip ACK failed: {error}");
                    self.metrics.note_sink_ack_failure();
                }
            }
        }
        if rows.is_empty() {
            return 0;
        }

        match self.analytics.insert_batch(&rows).await {
            Ok(()) => {
                let landed = rows.len();
                match conn
                    .xack::<_, _, _, usize>(&self.stream_key, &self.group, &valid_ids)
                    .await
                {
                    Ok(acked) if acked == valid_ids.len() => {
                        log::info!("[ChSink] landed and ACKed {landed} rows to ClickHouse");
                        self.metrics.mark_sink_ok(SINK_BACKEND_CLICKHOUSE);
                        landed
                    }
                    Ok(acked) => {
                        log::error!(
                            "[ChSink] ClickHouse landed {landed} rows but ACK was incomplete: {acked}/{}; redelivery may duplicate rows",
                            valid_ids.len()
                        );
                        self.metrics.note_sink_ack_failure();
                        0
                    }
                    Err(error) => {
                        log::error!(
                            "[ChSink] ClickHouse landed {landed} rows but ACK failed: {error}; redelivery may duplicate rows"
                        );
                        self.metrics.note_sink_ack_failure();
                        0
                    }
                }
            }
            Err(e) => {
                log::error!("[ChSink] insert failed ({e:?}), holding acks for redelivery");
                // OPT-R15：置 `up=0`。注意"读 stream 失败"（上面的 debug 分支）**不**标记——
                // 那是 Redis 侧问题，归 Redis 那条序列管，否则两级会互相掩盖。
                self.metrics.mark_sink_failed(SINK_BACKEND_CLICKHOUSE);
                tokio::time::sleep(INSERT_BACKOFF).await;
                0
            }
        }
    }

    /// 启动时观测闲置消费者，但不自动执行 `XGROUP DELCONSUMER`。
    ///
    /// Redis 的 `XINFO CONSUMERS` 与 `XGROUP DELCONSUMER` 无法在客户端两条命令
    /// 之间保持原子。即使查询时 pending 为零，旧消费者也可能在删除前恢复并
    /// 领取消息；随后删除消费者会使新 PEL 永久不可 `XAUTOCLAIM`。在具备服务端
    /// 原子脚本或显式运维确认前，宁可保留消费者元数据，也不能为清理付出丢数风险。
    async fn observe_stale_consumers(&self) {
        let mut conn = self.redis_conn.clone();
        let reply: redis::RedisResult<redis::streams::StreamInfoConsumersReply> =
            conn.xinfo_consumers(&self.stream_key, &self.group).await;
        match reply {
            Ok(info) => {
                for c in info.consumers {
                    if c.name != self.consumer && c.idle as u64 > RECLAIM_IDLE.as_millis() as u64 {
                        log::info!(
                            "[ChSink] stale consumer observed {} (idle {}ms, pending {}); automatic deletion disabled",
                            c.name,
                            c.idle,
                            c.pending
                        );
                    }
                }
            }
            Err(e) => {
                log::debug!("[ChSink] xinfo consumers failed: {e:?}");
            }
        }
    }

    /// Background loop until process exit.
    pub async fn run(mut self) {
        let mut conn = self.redis_conn.clone();
        let _: redis::RedisResult<()> = conn
            .xgroup_create_mkstream(&self.stream_key, &self.group, "$")
            .await;
        log::info!(
            "[ChSink] pump online (group={} batch={})",
            self.group,
            self.batch_size
        );
        self.observe_stale_consumers().await;
        loop {
            self.pump_once().await;
        }
    }
}
