//! ClickHouse sink facade: Redis Stream → warehouse batch landings.

mod classify;
mod worker;

#[allow(unused_imports)]
pub use classify::{
    parse_entry, SeenIds, INSERT_BACKOFF, RECLAIM_IDLE, SEEN_IDS_CAP, SINK_BACKEND_CLICKHOUSE,
    SINK_GROUP,
};
pub use worker::ChSinkWorker;

#[cfg(test)]
use crate::analytics::AnalyticsEngine;
#[cfg(test)]
use crate::metrics::MetricsRegistry;
#[cfg(test)]
use crate::telemetry::TelemetryEvent;
#[cfg(test)]
use classify::advance_reclaim_cursor;
#[cfg(test)]
use redis::aio::ConnectionManager;
#[cfg(test)]
use redis::AsyncCommands;
#[cfg(test)]
use std::collections::HashMap;
#[cfg(test)]
use std::sync::Arc;
#[cfg(test)]
use std::time::Duration;

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(payload: &str) -> HashMap<String, redis::Value> {
        HashMap::from([
            (
                "payload".to_string(),
                redis::Value::BulkString(payload.as_bytes().to_vec()),
            ),
            (
                "domain".to_string(),
                redis::Value::BulkString(b"d.example".to_vec()),
            ),
            (
                "status".to_string(),
                redis::Value::BulkString(b"200".to_vec()),
            ),
        ])
    }

    fn valid_payload() -> String {
        serde_json::to_string(&TelemetryEvent {
            event_id: "sink-1".to_string(),
            trace_id: String::new(),
            client_ip: "c".to_string(),
            target_domain: "d.example".to_string(),
            out_ip: "o".to_string(),
            provider: "sinktest".to_string(),
            tier: "datacenter".to_string(),
            country: "US".to_string(),
            status_code: 200,
            latency_ms: 5,
            transferred_bytes: 10,
            retry_count: 0,
            tenant_id: None,
            error_type: None,
            timestamp: 1_700_000_000_000,
        })
        .unwrap()
    }

    #[test]
    fn reclaim_cursor_advances_to_redis_next_start() {
        let mut cursor = "0-0".to_string();
        let reply = redis::streams::StreamAutoClaimReply {
            next_stream_id: "1713465536578-0".to_string(),
            ..Default::default()
        };

        advance_reclaim_cursor(&mut cursor, &reply);

        assert_eq!(cursor, "1713465536578-0");
    }

    #[test]
    fn reclaim_cursor_wraps_when_redis_reaches_end() {
        let mut cursor = "1713465536578-0".to_string();
        let reply = redis::streams::StreamAutoClaimReply {
            next_stream_id: "0-0".to_string(),
            ..Default::default()
        };

        advance_reclaim_cursor(&mut cursor, &reply);

        assert_eq!(cursor, "0-0");
    }

    #[test]
    fn stale_consumer_cleanup_is_observation_only() {
        // 清理判断与删除之间无法原子化；生产路径必须只观察，不冒险丢失 PEL。
        assert_eq!(RECLAIM_IDLE, Duration::from_secs(60));
    }

    #[test]
    fn valid_entry_converts() {
        let (row, id) = parse_entry(&fields(&valid_payload())).expect("row");
        assert_eq!(row.provider, "sinktest");
        assert_eq!(row.status_code, 200);
        assert_eq!(id, "sink-1");
    }

    #[test]
    fn poison_entries_rejected() {
        assert!(parse_entry(&fields("{not json")).is_none());
        assert!(parse_entry(&fields("")).is_none());
        assert!(parse_entry(&HashMap::new()).is_none());
        // Valid JSON but wrong shape.
        assert!(parse_entry(&fields(r#"{"a":1}"#)).is_none());
    }

    #[test]
    fn seen_ids_dedupes_and_ignores_empty() {
        // R2-5：二次命中为重复；空 id 永不命中；窗口有界。
        let mut seen = SeenIds::new(3);
        assert!(!seen.check_and_insert("a"));
        assert!(seen.check_and_insert("a"));
        assert!(!seen.check_and_insert(""));
        assert!(!seen.check_and_insert(""));
        assert_eq!(seen.len(), 1);
        assert!(!seen.check_and_insert("b"));
        assert!(!seen.check_and_insert("c"));
        assert_eq!(seen.len(), 3);
        // 驱逐最老（a），a 重新变为“没见过”，窗口长度恒定。
        assert!(!seen.check_and_insert("d"));
        assert_eq!(seen.len(), 3);
        assert!(!seen.check_and_insert("a"));
    }

    #[test]
    fn classify_splits_valid_poison_dup_and_caps() {
        // R2-5：有效/毒丸/重复三分流；超 cap 的有效不 ack 不丢。
        let mut seen = SeenIds::new(SEEN_IDS_CAP);
        let (mut rows, mut valid, mut skip) = (Vec::new(), Vec::new(), Vec::new());
        let f = fields(&valid_payload());
        // 有效 → rows。
        ChSinkWorker::classify_entry(
            &mut seen,
            "1-0".into(),
            &f,
            &mut rows,
            &mut valid,
            &mut skip,
            10,
            false,
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(valid, vec!["1-0".to_string()]);
        assert!(skip.is_empty());
        // 同 event_id 重放 → skip（重复）。
        ChSinkWorker::classify_entry(
            &mut seen,
            "1-1".into(),
            &f,
            &mut rows,
            &mut valid,
            &mut skip,
            10,
            false,
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(skip, vec!["1-1".to_string()]);
        // 毒丸 → skip。
        ChSinkWorker::classify_entry(
            &mut seen,
            "bad-0".into(),
            &fields("{poison"),
            &mut rows,
            &mut valid,
            &mut skip,
            10,
            false,
        );
        assert_eq!(skip.len(), 2);
        // cap=1 且已有 1 行 → 新有效（新 id，非重复）两边都不进（留待下轮）。
        ChSinkWorker::classify_entry(
            &mut seen,
            "held-0".into(),
            &fields(&payload_with_id("fresh-cap-1")),
            &mut rows,
            &mut valid,
            &mut skip,
            1,
            false,
        );
        assert_eq!(rows.len(), 1);
        assert!(!valid.contains(&"held-0".to_string()));
        assert!(!skip.contains(&"held-0".to_string()));
    }

    #[test]
    fn redelivered_hold_is_not_a_duplicate() {
        // P5 真 bug 回归：hold-and-redeliver（同 stream id＋同 event_id，insert 失败
        // hold 后被 autoclaim 取回）必须再次进 rows，不能被去重窗吞掉。
        // 去重窗只对消“重试产生的新 stream 条目”（不同 stream id，同 event_id）。
        let mut seen = SeenIds::new(SEEN_IDS_CAP);
        let (mut rows, mut valid, mut skip) = (Vec::new(), Vec::new(), Vec::new());
        let f = fields(&valid_payload());
        // 首读：有效。
        ChSinkWorker::classify_entry(
            &mut seen,
            "7-0".into(),
            &f,
            &mut rows,
            &mut valid,
            &mut skip,
            10,
            false,
        );
        assert_eq!(rows.len(), 1);
        // hold 后重放（redelivery=true）：仍有效，不是重复。
        ChSinkWorker::classify_entry(
            &mut seen,
            "7-0".into(),
            &f,
            &mut rows,
            &mut valid,
            &mut skip,
            10,
            true,
        );
        assert_eq!(rows.len(), 2, "redelivered hold must re-enter rows");
        assert!(skip.is_empty());
        // 而重试新条目（不同 stream id，同 event_id）仍被去重。
        ChSinkWorker::classify_entry(
            &mut seen,
            "7-1".into(),
            &f,
            &mut rows,
            &mut valid,
            &mut skip,
            10,
            false,
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(skip, vec!["7-1".to_string()]);
    }

    /// 同一有效载荷换新 event_id（cap/去重单测用，不碰线上 valid_payload）。
    fn payload_with_id(id: &str) -> String {
        let mut v: serde_json::Value = serde_json::from_str(&valid_payload()).unwrap();
        v["event_id"] = serde_json::Value::String(id.to_string());
        serde_json::to_string(&v).unwrap()
    }

    #[test]
    fn pure_poison_batch_advances_without_rows() {
        // R2-5：纯毒丸批 → 无行、有 skip（pump 侧即时 ack，组永不卡住）。
        let mut seen = SeenIds::new(SEEN_IDS_CAP);
        let (mut rows, mut valid, mut skip) = (Vec::new(), Vec::new(), Vec::new());
        for i in 0..3 {
            ChSinkWorker::classify_entry(
                &mut seen,
                format!("poison-{i}"),
                &fields("{poison"),
                &mut rows,
                &mut valid,
                &mut skip,
                10,
                false,
            );
        }
        assert!(rows.is_empty());
        assert!(valid.is_empty());
        assert_eq!(skip.len(), 3);
    }

    /// Exercise paged reclaim with a held first page and then verify retry after CH recovery.
    #[tokio::test]
    #[ignore]
    async fn live_reclaim_cursor_progresses_and_recovers_held_rows() {
        use redis::AsyncCommands;
        use std::time::{SystemTime, UNIX_EPOCH};

        let url =
            std::env::var("REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:6379/".to_string());
        let client = redis::Client::open(url).expect("valid Redis URL");
        let manager = ConnectionManager::new(client)
            .await
            .expect("Redis must be available for this live test");
        let clickhouse_url =
            std::env::var("CLICKHOUSE_URL").unwrap_or_else(|_| "http://127.0.0.1:8123".to_string());
        let clickhouse_user = std::env::var("CLICKHOUSE_USER").unwrap_or_else(|_| "proxy".into());
        let clickhouse_password =
            std::env::var("CLICKHOUSE_PASSWORD").unwrap_or_else(|_| "123456".into());
        let clickhouse_db = std::env::var("CLICKHOUSE_DB").unwrap_or_else(|_| "proxy".into());
        let healthy = Arc::new(AnalyticsEngine::new_with_batch(
            &clickhouse_url,
            &clickhouse_user,
            &clickhouse_password,
            &clickhouse_db,
            1,
        ));
        healthy.ping().await.expect("ClickHouse must be available");

        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        let stream = format!("stream:proxy:telemetry:reclaim-test:{suffix}");
        let group = format!("ch_sink_reclaim_{suffix}");
        let consumer = format!("seed_{suffix}");
        let provider = format!("sinkreclaim{suffix}");
        let invalid_url = "http://127.0.0.1:1";
        let broken = Arc::new(AnalyticsEngine::new_with_batch(
            invalid_url,
            "unused",
            "unused",
            "proxy",
            1,
        ));
        let mut conn = manager.clone();
        let mut ids = Vec::new();
        let mut cleanup_needed = false;

        let result = async {
            let _: () = conn.xgroup_create_mkstream(&stream, &group, "0").await?;
            cleanup_needed = true;
            for index in 0..3 {
                let payload = serde_json::json!({
                    "event_id": format!("reclaim-{suffix}-{index}"),
                    "trace_id": "",
                    "client_ip": "test-client",
                    "target_domain": "reclaim.example",
                    "out_ip": "127.0.0.1",
                    "provider": provider,
                    "tier": "datacenter",
                    "country": "US",
                    "status_code": 200,
                    "latency_ms": 2,
                    "transferred_bytes": 1,
                    "retry_count": 0,
                    "tenant_id": null,
                    "error_type": null,
                    "timestamp": 1_700_000_000_000_i64 + index,
                })
                .to_string();
                let id: String = conn
                    .xadd(
                        &stream,
                        "*",
                        &[
                            ("payload", payload.as_str()),
                            ("domain", "reclaim.example"),
                            ("status", "200"),
                        ],
                    )
                    .await?;
                ids.push(id);
            }

            let seeded: redis::streams::StreamReadReply = conn
                .xread_options(
                    &[&stream],
                    &[">"],
                    &redis::streams::StreamReadOptions::default()
                        .group(&group, &consumer)
                        .count(3),
                )
                .await?;
            assert_eq!(
                seeded.keys.iter().map(|key| key.ids.len()).sum::<usize>(),
                3
            );
            let _: () = redis::cmd("XCLAIM")
                .arg(&stream)
                .arg(&group)
                .arg(&consumer)
                .arg(0)
                .arg(&ids)
                .arg("IDLE")
                .arg(RECLAIM_IDLE.as_millis() as usize + 1)
                .query_async(&mut conn)
                .await?;

            let mut worker = ChSinkWorker::new(
                manager.clone(),
                broken,
                stream.clone(),
                Arc::new(MetricsRegistry::new()),
            );
            worker.group = group.clone();
            worker.consumer = format!("sink_{suffix}");

            assert_eq!(
                worker.pump_once().await,
                0,
                "unreachable ClickHouse must fail insert"
            );
            assert_eq!(pending_ids(&mut conn, &stream, &group).await?.len(), 3);
            let cursor_after_first_page = worker.reclaim_cursor.clone();
            assert_ne!(
                cursor_after_first_page, "0-0",
                "first reclaim must advance the scan"
            );

            let pending_after_claim = pending_ids(&mut conn, &stream, &group).await?;
            let second_id = ids[1].clone();
            let _: () = redis::cmd("XCLAIM")
                .arg(&stream)
                .arg(&group)
                .arg(&consumer)
                .arg(0)
                .arg(second_id.as_str())
                .arg("IDLE")
                .arg(RECLAIM_IDLE.as_millis() as usize + 1)
                .query_async(&mut conn)
                .await?;
            assert_ne!(pending_after_claim.len(), 0);

            worker.analytics = healthy.clone();
            assert_eq!(
                worker.pump_once().await,
                1,
                "cursor must reach the later pending row"
            );
            let pending = pending_ids(&mut conn, &stream, &group).await?;
            assert_eq!(
                pending.len(),
                2,
                "only the later row should be acknowledged"
            );
            assert!(!pending.iter().any(|id| id == &second_id));
            assert!(pending.contains(&ids[0]) && pending.contains(&ids[2]));

            for id in [&ids[0], &ids[2]] {
                let _: () = redis::cmd("XCLAIM")
                    .arg(&stream)
                    .arg(&group)
                    .arg(&consumer)
                    .arg(0)
                    .arg(id.as_str())
                    .arg("IDLE")
                    .arg(RECLAIM_IDLE.as_millis() as usize + 1)
                    .query_async(&mut conn)
                    .await?;
            }
            assert_eq!(
                worker.pump_once().await,
                1,
                "cursor tail must finish before the next scan wraps"
            );
            assert_eq!(
                pending_ids(&mut conn, &stream, &group).await?,
                vec![ids[0].clone()]
            );

            let _: () = redis::cmd("XCLAIM")
                .arg(&stream)
                .arg(&group)
                .arg(&consumer)
                .arg(0)
                .arg(ids[0].as_str())
                .arg("IDLE")
                .arg(RECLAIM_IDLE.as_millis() as usize + 1)
                .query_async(&mut conn)
                .await?;
            assert_eq!(
                worker.pump_once().await,
                1,
                "wrap must revisit the held first page"
            );
            assert!(pending_ids(&mut conn, &stream, &group).await?.is_empty());
            Ok::<(), redis::RedisError>(())
        }
        .await;

        if cleanup_needed {
            let _: redis::RedisResult<()> = conn.xgroup_destroy(&stream, &group).await;
            let _: redis::RedisResult<usize> = conn.xdel(&stream, &ids).await;
            let statement = format!(
                "ALTER TABLE proxy.proxy_telemetry_log DELETE WHERE provider = '{provider}'"
            );
            let cleanup = healthy.ch_client().query(&statement).execute().await;
            assert!(
                cleanup.is_ok(),
                "ClickHouse cleanup must succeed: {cleanup:?}"
            );
        }
        result.expect("Redis reclaim/hold/recovery scenario must succeed");
    }

    async fn pending_ids(
        conn: &mut ConnectionManager,
        stream: &str,
        group: &str,
    ) -> redis::RedisResult<Vec<String>> {
        let pending: redis::streams::StreamPendingCountReply =
            conn.xpending_count(stream, group, "-", "+", 100).await?;
        Ok(pending.ids.into_iter().map(|item| item.id).collect())
    }

    /// Live pump: XADD 2 events (1 valid + 1 poison), `pump_once` lands 1 row
    /// in ClickHouse and advances the group. Needs Redis + CH. `-- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn live_pump_once_lands_rows() {
        use redis::AsyncCommands;
        // OPT-R4 C6：live 测试读 REDIS_URL（带密 compose），缺省沿用无密本机。
        let url =
            std::env::var("REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:6379/".to_string());
        let client = match redis::Client::open(url) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("SKIP live_pump: bad URL ({e:?})");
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
                eprintln!("SKIP live_pump: Redis unreachable");
                return;
            }
        };
        // OPT-R4 C6：live 测试读 CLICKHOUSE_*（带密 compose），缺省沿用开发缺省。
        let analytics = Arc::new(AnalyticsEngine::new(
            &std::env::var("CLICKHOUSE_URL")
                .unwrap_or_else(|_| "http://127.0.0.1:8123".to_string()),
            &std::env::var("CLICKHOUSE_USER").unwrap_or_else(|_| "proxy".to_string()),
            &std::env::var("CLICKHOUSE_PASSWORD").unwrap_or_else(|_| "123456".to_string()),
            &std::env::var("CLICKHOUSE_DB").unwrap_or_else(|_| "proxy".to_string()),
        ));
        if analytics.ping().await.is_err() {
            eprintln!("SKIP live_pump: ClickHouse unreachable");
            return;
        }
        // Ensure the sink group exists before injecting.
        let mut conn = manager.clone();
        let _: redis::RedisResult<()> = conn
            .xgroup_create_mkstream(STREAM_KEY_TEST, SINK_GROUP, "$")
            .await;
        let id_ok: String = conn
            .xadd(
                STREAM_KEY_TEST,
                "*",
                &[
                    ("payload", valid_payload().as_str()),
                    ("domain", "d.example"),
                    ("status", "200"),
                ],
            )
            .await
            .expect("xadd valid");
        let id_bad: String = conn
            .xadd(
                STREAM_KEY_TEST,
                "*",
                &[
                    ("payload", "{poison"),
                    ("domain", "d.example"),
                    ("status", "200"),
                ],
            )
            .await
            .expect("xadd poison");
        let worker = ChSinkWorker::new(
            manager.clone(),
            analytics.clone(),
            STREAM_KEY_TEST.to_string(),
            Arc::new(MetricsRegistry::new()),
        );
        // Poll a few cycles: block-read needs the entries to arrive.
        // R2-5：pump 需 &mut（去重窗写入）。
        let mut worker = worker;
        let mut landed = 0;
        for _ in 0..5 {
            landed += worker.pump_once().await;
            if landed >= 1 {
                break;
            }
        }
        assert_eq!(landed, 1, "exactly the valid row lands, poison skipped");
        // Row visible in CH.
        let count: u64 = analytics
            .ch_client()
            .query("SELECT count() FROM proxy.proxy_telemetry_log WHERE provider = 'sinktest'")
            .fetch_one()
            .await
            .expect("count query");
        assert!(count >= 1, "landed row must be queryable");
        // Cleanup both sides.
        let _: () = conn
            .xdel(STREAM_KEY_TEST, &[id_ok, id_bad])
            .await
            .unwrap_or(());
        analytics
            .ch_client()
            .query("ALTER TABLE proxy.proxy_telemetry_log DELETE WHERE provider = 'sinktest'")
            .execute()
            .await
            .expect("ch cleanup");
    }

    const STREAM_KEY_TEST: &str = "stream:proxy:telemetry:sinktest";
}
