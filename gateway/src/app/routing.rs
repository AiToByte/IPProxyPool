//! Load managed nodes and construct the initial router view.
use super::config::{env_bool, env_u32_clamped, env_u64_clamped};
use crate::{
    gateway::is_loopback_addr,
    model::ProxyNode,
    node_registry::{self, NodeRegistry},
    router::{self, RouterEngine},
};
use std::sync::Arc;

pub(super) fn load_routing() -> (Arc<NodeRegistry>, Arc<RouterEngine>, bool) {
    // 2. Initial mock egress pool (GW-4 arbitrage derates/restores via reload).
    // Third vendor (mock-c, GB/mobile) joins so the arbitrage has 3 to poll.
    //
    // 步骤 52：这组 seeds **只在 `NODES_FILE` 不存在时**作为托管清单初值；
    // 文件一旦存在（控制面增删过节点），启动即以文件为准。
    let seeds = vec![
        ProxyNode::new(
            "127.0.0.1".to_string(),
            8888,
            None,
            None,
            "US".to_string(),
            "residential".to_string(),
            "mock-a".to_string(),
            100,
        ),
        ProxyNode::new(
            "127.0.0.1".to_string(),
            8889,
            None,
            None,
            "JP".to_string(),
            "datacenter".to_string(),
            "mock-b".to_string(),
            80,
        ),
        ProxyNode::new(
            "127.0.0.1".to_string(),
            8890,
            None,
            None,
            "GB".to_string(),
            "mobile".to_string(),
            "mock-c".to_string(),
            60,
        ),
    ];
    // OPT-R15 步骤 46：测试节点注入通道。
    //
    // 存在的原因：节点池由 `RouterEngine` 的 `ArcSwap` 持有，**没有运行时注入节点的
    // 公开 API**。要端到端验证「网关对端口 443 节点走 TLS」（步骤 45 解冻的 `is_tls`），
    // 必须能把一个 127.0.0.1:443 的 HTTPS 代理放进候选池——否则该验证只能停在代码级，
    // 真实 TLS 握手链始终无人验证过（步骤 45 的遗留项）。
    //
    // 格式：逗号分隔，每项 `ip:port:tier:country:provider:weight`
    // 例：`127.0.0.1:443:residential:US:https-proxy:100`
    //
    // 安全边界（刻意收紧，避免变成生产后门）：
    //   - **默认空 ⇒ 零影响**：不设该变量时行为与本改动前逐字节一致。
    //   - **仅接受回环地址**：非 `127.0.0.1` / `localhost` / `::1` 的条目直接拒绝并告警，
    //     杜绝"用测试通道把任意公网地址塞进池"这一类误用。
    //   - 解析失败的条目跳过并 `warn`，不 panic（测试通道不该有能力打挂网关）。
    let mut test_nodes = Vec::new();
    for spec in std::env::var("TEST_POOL_NODES")
        .unwrap_or_default()
        .split(',')
    {
        let spec = spec.trim();
        if spec.is_empty() {
            continue;
        }
        let f: Vec<&str> = spec.split(':').collect();
        let ok = f.len() == 6
            && is_loopback_addr(&format!("{}:0", f[0]))
            && f[1].parse::<u16>().is_ok()
            && f[5].parse::<u8>().is_ok();
        if !ok {
            log::warn!(
                "[TEST_POOL_NODES] rejected malformed/non-loopback spec {spec:?} \
                 (want ip:port:tier:country:provider:weight, loopback only)"
            );
            continue;
        }
        let node = ProxyNode::new(
            f[0].to_string(),
            f[1].parse().expect("checked"),
            None,
            None,
            f[3].to_string(),
            f[2].to_string(),
            f[4].to_string(),
            f[5].parse().expect("checked"),
        );
        log::info!("[TEST_POOL_NODES] injected test node {}", node.addr);
        test_nodes.push(node);
    }

    // 2a. 控制面托管节点（步骤 52）：`NODES_FILE` 存在则以文件为准。
    //
    // 文件损坏/版本不符 ⇒ **拒绝启动**（配置损坏属误配；静默回退 seeds 会让
    // 运维以为配置生效了）。`NODES_FILE=""` 显式关闭持久化（仅内存）。
    // 免费池 `free-*` 与 `TEST_POOL_NODES` 都不进文件：前者每轮 merge 重建，
    // 后者是测试通道、进程即弃。
    let nodes_file_raw = std::env::var("NODES_FILE").ok();
    let nodes_path = node_registry::path_from_env(nodes_file_raw.as_deref());
    let node_registry = match NodeRegistry::load(nodes_path.clone(), seeds) {
        Ok(r) => Arc::new(r),
        Err(e) => {
            let shown = nodes_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "<persistence off>".to_string());
            log::error!(
                "[NodeRegistry] startup aborted: {e} (NODES_FILE={shown})。\
                 损坏的节点表不会被静默忽略：修复或删除该文件后重启。"
            );
            std::process::exit(1);
        }
    };
    match node_registry.path() {
        Some(p) => log::info!(
            "[NodeRegistry] managed={} file={} (free-*/TEST_POOL_NODES are never persisted)",
            node_registry.len(),
            p.display()
        ),
        None => log::info!(
            "[NodeRegistry] managed={} persistence=off (NODES_FILE empty)",
            node_registry.len()
        ),
    }
    let mut live_nodes = node_registry.snapshot();
    live_nodes.extend(test_nodes);

    // 步骤 54：主动健康策略。阈值/冷却均钳制，非法 env 不会造成永久摘除。
    let probe_failure_threshold = env_u32_clamped(
        "PROBE_FAILURE_THRESHOLD",
        router::DEFAULT_PROBE_FAILURE_THRESHOLD,
        1,
        router::PROBE_FAILURE_THRESHOLD_MAX,
    );
    let probe_cooldown_secs = env_u64_clamped(
        "PROBE_UNHEALTHY_COOLDOWN_SECS",
        router::DEFAULT_PROBE_UNHEALTHY_COOLDOWN_SECS,
        1,
        router::PROBE_UNHEALTHY_COOLDOWN_MAX_SECS,
    );
    // 总开关：探针目标本身异常时，运维可关闭“结果回灌选路”，探测/指标仍保留。
    let probe_health_enabled = env_bool("PROBE_ACTIVE_HEALTH_ENABLED", true);
    let router = Arc::new(RouterEngine::new_with_probe_policy(
        live_nodes,
        probe_failure_threshold,
        probe_cooldown_secs,
    ));
    (node_registry, router, probe_health_enabled)
}
