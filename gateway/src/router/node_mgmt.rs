//! Serialized node publication and weight policy updates.

use super::*;
use crate::model::{NodeInstance, ProxyNode};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

pub(super) fn new_instance(node: ProxyNode) -> Arc<ProxyNode> {
    Arc::new(ProxyNode {
        instance: Some(Arc::new(NodeInstance {
            id: NodeInstanceId::fresh(),
            blocked_after_retirement: AtomicBool::new(false),
        })),
        ..node
    })
}

fn with_weight(node: &Arc<ProxyNode>, weight: u32) -> Arc<ProxyNode> {
    if node.weight == weight {
        return Arc::clone(node);
    }
    let updated = ProxyNode {
        weight,
        ..(**node).clone()
    };
    if (node.weight == 0) != (weight == 0) {
        new_instance(updated)
    } else {
        Arc::new(updated)
    }
}

fn scaled_weight(weight: u32, factor: f64) -> u32 {
    if factor <= 0.0 {
        0
    } else if (factor - 1.0).abs() <= f64::EPSILON {
        weight
    } else {
        ((weight as f64 * factor).round() as u32).max(1)
    }
}

/// Compare only connection identity; health survives harmless metadata refreshes.
fn reconcile_free_node(previous: Option<&ProxyNode>, node: ProxyNode) -> Arc<ProxyNode> {
    let Some(previous) = previous.filter(|old| {
        old.supply_id == node.supply_id
            && old.provider == node.provider
            && old.proto == node.proto
            && old.username == node.username
            && old.password == node.password
            && (old.weight == 0) == (node.weight == 0)
    }) else {
        return new_instance(node);
    };
    Arc::new(ProxyNode {
        instance: previous.instance.clone(),
        ..node
    })
}

impl RouterEngine {
    /// Call while holding `write_lock` from the start of the read-modify-write.
    fn store_nodes(&self, next: Vec<Arc<ProxyNode>>) -> u64 {
        let generation = self
            .snapshot
            .load()
            .generation
            .checked_add(1)
            .expect("routing generation IDs exhausted");
        let next = Arc::new(buckets::RoutingSnapshot::new(generation, next));
        self.block_retired_nodes(&next);
        self.snapshot.store(Arc::clone(&next));
        // No feedback can reinsert retired entries while publication holds the lock.
        self.active_health
            .retain(|id, _| next.contains_probe_instance(*id));
        generation
    }
    fn block_retired_nodes(&self, next: &buckets::RoutingSnapshot) {
        let disabled: std::collections::HashSet<_> = next
            .nodes()
            .iter()
            .filter(|node| node.weight == 0)
            .map(|node| node.addr.as_str())
            .collect();
        let now = Instant::now();
        for node in self
            .snapshot
            .load()
            .nodes()
            .iter()
            .filter(|node| node.weight > 0)
        {
            let Some(instance) = node.instance.as_ref() else {
                continue;
            };
            if !next.contains_probe_instance(instance.id)
                && (disabled.contains(node.addr.as_str()) || self.is_active_unhealthy(node, now))
            {
                // Set before health cleanup so old readers cannot observe both as clear.
                instance
                    .blocked_after_retirement
                    .store(true, Ordering::Release);
            }
        }
    }

    /// 全量原子替换池子（稳定 API：控制面热更新，零停机）。
    /// 生产流量走快照读；测试与运维手工调用。
    ///
    /// `cfg_attr(not(test), allow(dead_code))`：控制面现役写路径是
    /// `replace_vendor_nodes` / `adjust_vendor_weight` / `set_paid_weight_boost`
    /// / `scale_vendor_weights`，本入口**只被单测消费**（`router/tests.rs`）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn reload_nodes(&self, new_nodes: Vec<ProxyNode>) {
        let _guard = self.write_lock.lock();
        // 全量替换建立新的节点生命周期；旧节点的自动状态不能按地址复用。
        self.paid_base_weight.clear();
        self.sla_derated_nodes.clear();
        let pools_vec: Vec<Arc<ProxyNode>> = new_nodes.into_iter().map(new_instance).collect();
        self.store_nodes(pools_vec);
    }
    #[cfg(test)]
    pub fn replace_vendor_nodes(&self, prefix: &str, nodes: Vec<ProxyNode>) {
        let _guard = self.write_lock.lock();
        let guard = self.snapshot.load();
        let replaced_addrs: Vec<String> = guard
            .nodes()
            .iter()
            .filter(|n| n.provider.starts_with(prefix))
            .map(|n| n.addr.clone())
            .collect();
        let mut next: Vec<Arc<ProxyNode>> = guard
            .nodes()
            .iter()
            .filter(|n| !n.provider.starts_with(prefix))
            .map(Arc::clone)
            .collect();
        drop(guard);
        for addr in replaced_addrs {
            self.paid_base_weight.remove(&addr);
            self.sla_derated_nodes.remove(&addr);
        }
        next.extend(nodes.into_iter().map(new_instance));
        self.store_nodes(next);
        // OPT-R4 B11：merge（含空快照）后顺带清理僵尸因子。
        self.prune_free_policy_locked();
    }
    /// Reconcile raw FreePool supply and apply the latest policy in one transaction.
    pub(crate) fn publish_free_nodes(&self, nodes: Vec<ProxyNode>) -> FreePoolPublication {
        let _lock = self.write_lock.lock();
        let snapshot = self.snapshot.load();
        let mut previous = std::collections::HashMap::new();
        let mut next = Vec::with_capacity(snapshot.nodes().len().saturating_add(nodes.len()));
        for node in snapshot.nodes() {
            if is_free_provider(&node.provider) {
                previous.insert(node.addr.as_str(), node.as_ref());
            } else {
                next.push(Arc::clone(node));
            }
        }
        let first_free = next.len();
        for node in nodes.into_iter().filter(|n| is_free_provider(&n.provider)) {
            let weight = if self
                .disabled_free_groups
                .contains(&scale_key(&node.provider, &node.country))
            {
                0
            } else {
                scaled_weight(node.weight, self.free_factor(&node.provider, &node.country))
            };
            next.push(reconcile_free_node(
                previous.get(node.addr.as_str()).copied(),
                ProxyNode { weight, ..node },
            ));
        }
        drop(previous);
        drop(snapshot);
        let published = next[first_free..].to_vec();
        let generation = self.store_nodes(next);
        let published_unix_ms = crate::telemetry::TelemetryEvent::now_unix_ms();
        self.prune_free_policy_locked();
        FreePoolPublication {
            generation,
            published_unix_ms,
            nodes: published,
        }
    }

    pub fn add_node(&self, node: ProxyNode) -> Result<(), String> {
        let _guard = self.write_lock.lock();
        let guard = self.snapshot.load();
        if guard.nodes().iter().any(|n| n.addr == node.addr) {
            return Err(format!("node {} already exists", node.addr));
        }
        let mut next = guard.nodes().to_vec();
        next.push(new_instance(node));
        drop(guard);
        self.store_nodes(next);
        Ok(())
    }
    pub fn remove_node(&self, addr: &str) -> Option<ProxyNode> {
        let _guard = self.write_lock.lock();
        let guard = self.snapshot.load();
        let removed = guard
            .nodes()
            .iter()
            .find(|n| n.addr == addr)
            .map(|n| (**n).clone())?;
        let next: Vec<Arc<ProxyNode>> = guard
            .nodes()
            .iter()
            .filter(|n| n.addr != addr)
            .cloned()
            .collect();
        drop(guard);
        self.store_nodes(next);
        // 自动调权基准表与 SLA 自动摘除意图均不能跨节点生命周期复用。
        self.paid_base_weight.remove(addr);
        self.sla_derated_nodes.remove(addr);
        Some(removed)
    }
    pub fn adjust_vendor_weight(&self, vendor: &str, country: &str, weight: u32) {
        let _guard = self.write_lock.lock();
        if is_free_provider(vendor) {
            let key = scale_key(vendor, country);
            if weight == 0 {
                self.disabled_free_groups.insert(key);
            } else if self.disabled_free_groups.remove(&key).is_some() {
                // Explicit re-enable starts with no stale automatic scale.
                self.free_scale.remove(&key);
            }
        }
        let guard = self.snapshot.load();
        let next: Vec<Arc<ProxyNode>> = guard
            .nodes()
            .iter()
            .map(|n| {
                if n.provider == vendor && n.country.eq_ignore_ascii_case(country) {
                    // 手动调权代表新的基准意图，含零权重摘除；后续 boost 不得恢复旧基准。
                    if !n.provider.starts_with("free") {
                        self.paid_base_weight.insert(n.addr.clone(), weight);
                    }
                    self.sla_derated_nodes.remove(&n.addr);
                    with_weight(n, weight)
                } else {
                    Arc::clone(n)
                }
            })
            .collect();
        drop(guard);
        self.store_nodes(next);
    }
    /// 自动 SLA 调整入口：记录自动摘除意图，以区分 SLA 权重 0 与人工禁用。
    pub fn adjust_vendor_weight_from_sla(&self, vendor: &str, country: &str, weight: u32) {
        let _guard = self.write_lock.lock();
        let guard = self.snapshot.load();
        let mut next: Vec<Arc<ProxyNode>> = Vec::with_capacity(guard.nodes().len());
        for node in guard.nodes().iter() {
            if node.provider != vendor || !node.country.eq_ignore_ascii_case(country) {
                next.push(Arc::clone(node));
                continue;
            }

            if weight == 0 {
                if node.weight == 0 {
                    next.push(Arc::clone(node));
                    continue;
                }
                self.sla_derated_nodes.insert(node.addr.clone());
                next.push(with_weight(node, 0));
                continue;
            }

            if node.weight == 0 {
                if self.sla_derated_nodes.remove(&node.addr).is_some() {
                    let restored_weight = self
                        .paid_base_weight
                        .get(&node.addr)
                        .map(|base| *base)
                        .filter(|base| *base > 0)
                        .unwrap_or(weight);
                    next.push(with_weight(node, restored_weight.min(200)));
                } else {
                    next.push(Arc::clone(node));
                }
                continue;
            }

            next.push(with_weight(node, weight));
        }
        drop(guard);
        self.store_nodes(next);
    }
    pub fn set_paid_weight_boost(&self, boost_percent: u32) {
        let _guard = self.write_lock.lock();
        let boost = boost_percent.clamp(1, 500);
        let guard = self.snapshot.load();
        let next: Vec<Arc<ProxyNode>> = guard
            .nodes()
            .iter()
            .map(|n| {
                // 零权重表示显式摘除，含关闭自动调权的因子 100 也不得复活。
                if n.provider.starts_with("free") || n.weight == 0 {
                    return Arc::clone(n);
                }
                let base = *self
                    .paid_base_weight
                    .entry(n.addr.clone())
                    .or_insert_with(|| n.weight);
                with_weight(
                    n,
                    base.saturating_mul(boost).saturating_div(100).clamp(1, 200),
                )
            })
            .collect();
        drop(guard);
        self.store_nodes(next);
    }
    pub fn get_node_by_addr(&self, addr: &str) -> Option<Arc<ProxyNode>> {
        let guard = self.snapshot.load();
        guard.nodes().iter().find(|n| n.addr == addr).cloned()
    }
    pub fn list_nodes(&self, filter: &NodeFilter) -> Vec<Arc<ProxyNode>> {
        let guard = self.snapshot.load();
        let tier = filter.tier.as_deref().map(|t: &str| t.to_ascii_lowercase());
        let country = filter
            .country
            .as_deref()
            .map(|c: &str| c.to_ascii_lowercase());
        let proto = filter
            .proto
            .as_deref()
            .map(|p: &str| p.to_ascii_lowercase());
        guard
            .nodes()
            .iter()
            .filter(|n| {
                tier.as_deref()
                    .is_none_or(|t| n.tier.eq_ignore_ascii_case(t))
                    && country
                        .as_deref()
                        .is_none_or(|c| n.country.eq_ignore_ascii_case(c))
                    && proto
                        .as_deref()
                        .is_none_or(|p| format!("{:?}", n.proto).to_ascii_lowercase() == *p)
            })
            .cloned()
            .collect()
    }
    pub(super) fn prune_free_scales(&self) {
        let _guard = self.write_lock.lock();
        self.prune_free_policy_locked();
    }

    fn prune_free_policy_locked(&self) {
        let live: std::collections::HashSet<(String, String)> = self
            .snapshot
            .load()
            .nodes()
            .iter()
            .map(|n| scale_key(&n.provider, &n.country))
            .collect();
        self.free_scale.retain(|k, _| live.contains(k));
    }
    pub fn scale_vendor_weights(&self, vendor: &str, country: &str, factor: f64) {
        let _guard = self.write_lock.lock();
        // NEXT-B6：因子同步记表（含 factor<=0 显式摘除，合并后依然生效）。
        // OPT-R4 B11：显式 1.0 等价缺省——删键不残留（表随 scale 插入永不清理即僵尸）。
        let key = scale_key(vendor, country);
        if self.disabled_free_groups.contains(&key) {
            return;
        }
        if factor == 1.0 {
            self.free_scale.remove(&key);
        } else {
            self.free_scale.insert(key, factor);
        }
        let guard = self.snapshot.load();
        let next: Vec<Arc<ProxyNode>> = guard
            .nodes()
            .iter()
            .map(|n| {
                if n.provider == vendor && n.country.eq_ignore_ascii_case(country) {
                    let weight = if factor == 1.0 {
                        n.weight.max(1)
                    } else {
                        scaled_weight(n.weight, factor)
                    };
                    with_weight(n, weight)
                } else {
                    Arc::clone(n)
                }
            })
            .collect();
        drop(guard);
        // Publish the updated weights and rebuilt buckets together.
        self.store_nodes(next);
    }
}
