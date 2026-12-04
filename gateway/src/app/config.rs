//! Environment readers and platform defaults used during startup.

use crate::router;
use std::time::Duration;

/// R2-8 环境覆盖读值（空串视为未设，沿用 code 默认；compose 示例同步）。
pub(crate) fn env_str(key: &str, default: &str) -> String {
    std::env::var(key)
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default.to_string())
}

/// An unreadable security setting must never fall back to an empty policy.
pub(crate) fn free_source_policy_env(key: &'static str) -> Result<String, &'static str> {
    match std::env::var(key) {
        Ok(value) => Ok(value),
        Err(std::env::VarError::NotPresent) => Ok(String::new()),
        Err(std::env::VarError::NotUnicode(_)) => Err(key),
    }
}

/// R2-8 间隔秒数读值（非法/0 回落默认；单位秒）。
pub(crate) fn env_secs(key: &str, default_secs: u64) -> Duration {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| *v > 0)
        .map(Duration::from_secs)
        .unwrap_or_else(|| Duration::from_secs(default_secs))
}

/// 步骤 54：布尔 env 读值。
///
/// 接受 `1/true/yes/on` 与 `0/false/no/off`（大小写不敏感）；其他值回落默认，
/// 不 panic、不把拼写错误静默解释成 true/false。`PROBE_ACTIVE_HEALTH_ENABLED`
/// 是主动健康摘除的总开关。
pub(crate) fn env_bool(key: &str, default: bool) -> bool {
    match std::env::var(key) {
        Ok(v) => match v.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => true,
            "0" | "false" | "no" | "off" => false,
            _ => default,
        },
        Err(_) => default,
    }
}

/// 步骤 54：u32 env 读值 + 上下限钳制；缺失/非法回落默认。
pub(crate) fn env_u32_clamped(key: &str, default: u32, min: u32, max: u32) -> u32 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .unwrap_or(default)
        .clamp(min, max)
}

/// 步骤 54：u64 env 读值 + 上下限钳制；缺失/非法回落默认。
pub(crate) fn env_u64_clamped(key: &str, default: u64, min: u64, max: u64) -> u64 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(default)
        .clamp(min, max)
}

/// OPT-R14 B1：`GATEWAY_GRACE_SECS` 的**平台感知默认值**。
///
/// # 为什么要分平台（P0，本轮定位到依赖源码行）
///
/// `pingora-core 0.6.0` 的 `Server::run()` 里：
///
/// ```text
/// let shutdown_type = server_runtime.get_handle().block_on(self.main_loop(run_args));
/// #[cfg(windows)]
/// let shutdown_type = ShutdownType::Graceful;   // ① Windows：无条件置为优雅停机
/// if matches!(shutdown_type, ShutdownType::Graceful) {
///     thread::sleep(Duration::from_secs(exit_timeout));   // ② 然后 sleep(grace)
/// }
/// ```
///
/// ① 的直接后果：**Windows 上 `main_loop` 从不被 await**（那段是
/// `#[cfg(unix)]`），没有信号等待，`shutdown_type` 被硬编码为 Graceful ⇒
/// 网关**先 sleep(grace) 再退出**。
///
/// 本轮实测（跨 FreePool 开关均复现）：退出存活 **305~308s**
/// ，正好是 300s sleep 与数秒启动之和。当时被误判为
/// “与 FreePool 相关”（伪相关：只是那几次跑得够久）。
///
/// # 为什么 Windows 取 86400（而不是 0）
///
/// - 取 **0** 会让 Windows 上立即退出，比现状更糟。
/// - 取 **86400（1 天）**：本机用途是开发/验证，“最多活一天”
///   足以覆盖日常验证；测试可显式设 `GATEWAY_GRACE_SECS=1` 缩短等待。
///   监听器配置只接受正整数，`0` 会回落到平台默认值。
/// - Unix 保持 **300**：那里它是真正的优雅停机等待窗口，**行为零变化**。
///
/// # 长期正确的修法
///
/// 升级 Pingora 到修复 Windows `main_loop` 路径的版本。本轮不做（需
/// 联网解析新版本并重验整条数据面，成本与风险不成比例）。
#[inline]
pub(crate) fn default_grace_secs(is_windows: bool) -> u64 {
    if is_windows {
        // 仅为绕过框架在 Windows 上的自杀行为。
        86_400
    } else {
        300
    }
}

/// 复审钳制：FREE_TTL 上限（`now + ttl` 在 upsert/reverify，非法大值即 panic；
/// 后台任务 panic 在 abort 下带走进程）。30 天远超合理 TTL（默认 30min），钳制无行为影响。
pub(crate) fn clamp_free_ttl(ttl: Duration) -> Duration {
    ttl.min(Duration::from_secs(30 * 86400))
}

/// OPT-R11 A2 钳制：SOCKS 桥接单跳超时上限。
///
/// `workers::sweep` 在构造 `SocksBridge` 前调用此函数：该值最终参与
/// `Instant::now() + budget`，而 `Instant` 内部有符号表示，秒数越过
/// `i64::MAX` 即 panic。`env_secs` 无上限过滤，所以必须在此钳制。
///
/// 上限取 1 天（复用 `QUARANTINE_MAX_TTL_SECS` 的值以避免再造常量语义）——
/// 远高于默认 20s，对存量部署**行为零变化**；`clamp_free_ttl` 的单测
/// 同样锁定了「合理值原样通过」，此处保持一致风格。
pub(crate) fn clamp_bridge_timeout(tt: Duration) -> Duration {
    tt.min(Duration::from_secs(router::QUARANTINE_MAX_TTL_SECS))
}

pub(crate) fn split_env_list(key: &str, default: &str) -> Vec<String> {
    split_uri_env_list(key, default)
}

pub(crate) fn split_uri_env_list(key: &str, default: &str) -> Vec<String> {
    env_str(key, default)
        .split(',')
        .map(str::trim)
        .filter_map(|value| reqwest::Url::parse(value).ok())
        .filter(|url| matches!(url.scheme(), "http" | "https") && url.host().is_some())
        .map(|url| url.to_string())
        .collect()
}
