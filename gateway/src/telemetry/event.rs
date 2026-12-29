use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

/// Telemetry event. Wire format keeps manual-A2 fields (`payload` JSON +
/// `domain`/`status` index fields); GW-4 columns (`provider/tier/country/…`)
/// ride inside the JSON payload so no signature change is needed later.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TelemetryEvent {
    /// R2-4 幂等 ID：`{unix_ms}-{pid}-{seq}`，随 payload 进 Stream，sink 侧
    /// `SeenIds` 窗按它去重（R2-5）。注意它不是 Redis Stream ID（R2-9 更正：
    /// Stream ID 只允许数字型 `<ms>-<seq>`，XADD 一律用自动 `*`）。
    /// 滚动升级中的老 JSON（无此字段）按 `""` 反序列化，worker 侧回填兜底；
    /// 跨实例同毫秒同 seq 的理论碰撞由 pid 隔离。
    #[serde(default)]
    pub event_id: String,
    /// GW-6 链路追踪 ID（`{unix_ms}-{pid}-{seq}`，贯穿五阶段；老 JSON 缺失时
    /// 按 `""` 反序列化，不影响既有查询）。
    #[serde(default)]
    pub trace_id: String,
    pub client_ip: String,
    pub target_domain: String,
    pub out_ip: String,
    pub provider: String,
    pub tier: String,
    pub country: String,
    pub status_code: u16,
    pub latency_ms: u64,
    pub transferred_bytes: u64,
    pub retry_count: u8,
    pub tenant_id: Option<String>,
    pub error_type: Option<String>,
    pub timestamp: u64,
}

impl TelemetryEvent {
    pub fn now_unix_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }
}
