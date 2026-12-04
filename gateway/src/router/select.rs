//! Candidate filtering and weighted selection over one immutable routing generation.

use super::*;
use crate::model::{ProxyNode, RoutingSpec};

use rand::Rng;

use std::sync::Arc;

use std::time::Instant;

impl RouterEngine {
    pub(crate) fn matches(&self, node: &ProxyNode, spec: &RoutingSpec, now: Instant) -> bool {
        // R2-1：weight==0 视为摘除（保留在池内以便 restore，只在选路时过滤）。
        // `snapshot_all` 绕过本函数，故修剪白名单不受影响。
        if node.weight == 0 {
            return false;
        }
        // P2：按出站协议隔离。显式约束须精确命中；默认（None）只放行 Http——
        // SOCKS 节点永不服务默认流量（翻译桥只处理显式 socks 请求，见 gateway filter）。
        if let Some(want) = spec.proto {
            if node.proto != want {
                return false;
            }
        } else if node.proto != crate::model::EgressProto::Http {
            return false;
        }
        if let Some(ref c) = spec.country {
            if !node.country.eq_ignore_ascii_case(c) {
                return false;
            }
        }
        if let Some(ref t) = spec.tier {
            // REVIEW-R2 Q8：两侧皆已归一（节点 `ProxyNode::new`＋本文件入口），
            // 直接比对零分配；短名/大小写语义与旧双分支一致（归一函数单源）。
            if node.tier != *t {
                return false;
            }
        }
        // OPT-R9 C1：隔离查表走 `is_node_quarantined`（零分配内层查表）。
        // 本函数只负责**保证入参已归一**：`get_healthy_candidates_excluding` /
        // `select_node_excluding` 的 sticky 复核路径都在节点循环**外**算一次
        // `normalize_domain` 并填入 `spec.target_domain` 旁的 `normalized_domain`。
        // 这里的 `&spec.target_domain` 由调用方保证已是归一值（见两处入口的
        // `spec.target_domain = normalize_domain(...)`），故**不重复归一**。
        if self.is_node_quarantined(node, &spec.target_domain, now) {
            return false;
        }
        // 步骤 54：主动健康摘除（探针判定节点整体不可用，与域级隔离无关）。
        // 必须在选路侧过这一关——否则摘除只影响指标与探测，数据面照旧发流量。
        // 查表而非计数器（见 `health::is_active_unhealthy` 的"为什么没有计数器"）。
        if self.is_active_unhealthy(&node.addr, now) {
            return false;
        }
        true
    }
    pub(crate) fn is_node_quarantined(
        &self,
        node: &ProxyNode,
        normalized_domain: &str,
        now: Instant,
    ) -> bool {
        self.is_quarantined_normalized(normalized_domain, &node.ip, now)
            || node
                .exit_ip
                .as_deref()
                .is_some_and(|e| self.is_quarantined_normalized(normalized_domain, e, now))
    }
    pub fn get_healthy_candidates(&self, spec: &RoutingSpec) -> Vec<Arc<ProxyNode>> {
        self.get_healthy_candidates_excluding(spec, &[])
    }
    /// Borrow one generation for every synchronous pass in `f`.
    pub fn with_pools<R>(&self, f: impl FnOnce(&[Arc<ProxyNode>]) -> R) -> R {
        let snapshot = self.snapshot.load();
        f(snapshot.nodes())
    }
    pub fn matches_node(&self, node: &ProxyNode, spec: &RoutingSpec, now: Instant) -> bool {
        self.matches(node, spec, now)
    }
    pub fn get_healthy_candidates_excluding(
        &self,
        spec: &RoutingSpec,
        excluded: &[String],
    ) -> Vec<Arc<ProxyNode>> {
        let now = Instant::now();
        let snapshot = self.snapshot.load();
        // REVIEW-R2 Q8：tier 请求侧归一一次（逐节点循环外；matches 内零分配）。
        let mut spec = spec.clone();
        spec.tier = spec.tier.map(|t| crate::model::canonical_tier(&t));
        // OPT-R9 C1：目标域同样归一一次（逐节点循环外）。`matches` 内的隔离查表
        // 直接用该值做外层 `DashMap` 查找，**循环内零分配**——旧实现在
        // `is_quarantined` 里对每个节点做 `format!("{}:{ip}", normalize_domain(...))`，
        // 池 N 时每请求 2N 次堆分配（免费池缺省 2000 节点 ≈ 4000 次/请求）。
        // 归一后语义与旧实现完全一致（隔离查表键的第一层就是归一化 domain）。
        spec.target_domain = normalize_domain(&spec.target_domain);
        snapshot
            .nodes()
            .iter()
            .filter(|n| !excluded.iter().any(|e| e == &n.addr))
            .filter(|n| self.matches(n, &spec, now))
            .cloned()
            .collect()
    }
    /// Select without exclusions, as used by the CONNECT listener.
    pub fn select_node(&self, spec: &RoutingSpec) -> Option<Arc<ProxyNode>> {
        self.select_node_excluding(spec, &[])
    }
    pub fn select_node_excluding(
        &self,
        spec: &RoutingSpec,
        excluded: &[String],
    ) -> Option<Arc<ProxyNode>> {
        let now = Instant::now();
        let mut spec = spec.clone();
        spec.tier = spec.tier.map(|tier| crate::model::canonical_tier(&tier));
        spec.target_domain = normalize_domain(&spec.target_domain);
        let snapshot = self.snapshot.load();
        self.select_in_snapshot(&snapshot, &spec, excluded, now)
    }

    pub(super) fn select_in_snapshot(
        &self,
        snapshot: &buckets::RoutingSnapshot,
        spec: &RoutingSpec,
        excluded: &[String],
        now: Instant,
    ) -> Option<Arc<ProxyNode>> {
        if let Some(node) = self.sticky_node(snapshot, spec, excluded, now) {
            return Some(node);
        }
        let candidates = match (spec.tier.as_deref(), spec.country.as_deref(), spec.proto) {
            (Some(tier), Some(country), Some(proto)) => snapshot.bucket(tier, country, proto),
            _ => snapshot.nodes(),
        };
        let selected = pick_weighted_streaming(
            || {
                candidates.iter().filter(|n| {
                    !excluded.iter().any(|e| e == &n.addr) && self.matches(n, spec, now)
                })
            },
            &mut rand::thread_rng(),
        );
        if let (Some(session_id), Some(node)) = (&spec.session_id, &selected) {
            if session_sticky_allowed(&self.session_store, session_id) {
                self.session_store
                    .insert(session_id.clone(), (Arc::clone(node), now));
            }
        }
        selected
    }

    fn sticky_node(
        &self,
        snapshot: &buckets::RoutingSnapshot,
        spec: &RoutingSpec,
        excluded: &[String],
        now: Instant,
    ) -> Option<Arc<ProxyNode>> {
        let session_id = spec
            .session_id
            .as_ref()
            .filter(|id| id.len() <= SESSION_ID_MAX_BYTES)?;
        let entry = self.session_store.get(session_id)?;
        let (bound, created_at) = entry.value();
        if now.saturating_duration_since(*created_at).as_secs() >= SESSION_TTL_SECS
            || excluded.iter().any(|addr| addr == &bound.addr)
        {
            return None;
        }
        // A binding identifies an address. Only the current generation can
        // supply its metadata (including protocol, credentials and exit IP).
        snapshot
            .nodes()
            .iter()
            .find(|node| node.addr == bound.addr)
            .filter(|node| self.matches(node, spec, now))
            .cloned()
    }
}

pub(crate) fn pick_weighted_streaming<'a, I, F>(
    mut make_iter: F,
    rng: &mut impl Rng,
) -> Option<Arc<ProxyNode>>
where
    F: FnMut() -> I,
    I: Iterator<Item = &'a Arc<ProxyNode>>,
{
    // 第 1 趟：权重总和与候选个数（不物化、不克隆）。
    let mut total: u64 = 0;
    let mut count: usize = 0;
    for n in make_iter() {
        total += n.weight as u64;
        count += 1;
    }
    if count == 0 {
        return None;
    }
    if total == 0 {
        // 防御分支（matches 已滤 0，正常走不到）：退化均匀。
        // `choose` 内部对非空切片即 `gen_range(0..len)`，故与物化版同源。
        let idx = rng.gen_range(0..count);
        return make_iter().nth(idx).map(Arc::clone);
    }
    // 第 2 趟：按同一顺序消耗 roll。
    let mut roll = rng.gen_range(0..total);
    for n in make_iter() {
        let w = n.weight as u64;
        if roll < w {
            return Some(Arc::clone(n));
        }
        roll -= w;
    }
    None
}
