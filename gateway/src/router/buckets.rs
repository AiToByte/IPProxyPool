//! Immutable routing generation and its derived candidate index.

use super::{scale_key, RouterEngine};
use crate::model::{EgressProto, NodeInstanceId, ProxyNode};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

#[derive(Hash, PartialEq, Eq)]
struct BucketKey {
    tier: String,
    country: String,
    proto: EgressProto,
}

impl BucketKey {
    fn new(tier: &str, country: &str, proto: EgressProto) -> Self {
        Self {
            tier: tier.to_owned(),
            // Match the ASCII case-insensitive comparison in the full scan.
            country: country.to_ascii_uppercase(),
            proto,
        }
    }
}

/// The buckets use the same node allocations and preserve pool order. Build
/// the entire generation before publishing it, including an empty pool.
pub(super) struct RoutingSnapshot {
    pub(super) generation: u64,
    nodes: Vec<Arc<ProxyNode>>,
    buckets: HashMap<BucketKey, Vec<Arc<ProxyNode>>>,
    probe_instances: HashSet<NodeInstanceId>,
}

impl RoutingSnapshot {
    pub(super) fn new(generation: u64, nodes: Vec<Arc<ProxyNode>>) -> Self {
        let mut buckets: HashMap<_, Vec<_>> = HashMap::new();
        let mut probe_instances = HashSet::new();
        for node in nodes.iter().filter(|n| n.weight > 0) {
            probe_instances.extend(node.instance_id());
            buckets
                .entry(BucketKey::new(&node.tier, &node.country, node.proto))
                .or_default()
                .push(Arc::clone(node));
        }
        Self {
            generation,
            nodes,
            buckets,
            probe_instances,
        }
    }

    pub(super) fn contains_probe_instance(&self, id: NodeInstanceId) -> bool {
        self.probe_instances.contains(&id)
    }

    pub(super) fn nodes(&self) -> &[Arc<ProxyNode>] {
        &self.nodes
    }

    pub(super) fn bucket(
        &self,
        tier: &str,
        country: &str,
        proto: EgressProto,
    ) -> &[Arc<ProxyNode>] {
        self.buckets
            .get(&BucketKey::new(tier, country, proto))
            .map_or(&[], Vec::as_slice)
    }
}

impl RouterEngine {
    pub fn free_factor(&self, vendor: &str, country: &str) -> f64 {
        self.free_scale
            .get(&scale_key(vendor, country))
            .map(|v| *v.value())
            .unwrap_or(1.0)
    }
}
