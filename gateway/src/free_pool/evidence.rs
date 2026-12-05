//! Local evidence for one committed FreePool publication.

use super::{merge::Provenance, Registry, SourceId};
use crate::{model::EgressProto, router::FreePoolPublication};
use serde::Serialize;
use std::sync::LazyLock;

pub(super) const LOG_TARGET: &str = "free_pool_evidence";
static RUN_ID: LazyLock<String> = LazyLock::new(|| format!("{:032x}", rand::random::<u128>()));

#[derive(Serialize)]
pub(super) struct FullCheckEvidence {
    completed_unix_ms: u64,
    primary_source: String,
    sources: Vec<String>,
}

impl FullCheckEvidence {
    pub(super) fn new(completed_unix_ms: u64, provenance: &Provenance) -> Self {
        Self {
            completed_unix_ms,
            primary_source: provenance.primary_source.to_string(),
            sources: provenance.sources.iter().map(SourceId::to_string).collect(),
        }
    }
}

#[derive(Serialize)]
struct PublishedNodeEvidence<'a> {
    node_id: &'a str,
    protocol: &'static str,
    weight: u32,
    full_check: Option<&'a FullCheckEvidence>,
}

#[derive(Serialize)]
pub(super) struct PublicationEvidence<'a> {
    run_id: &'static str,
    generation: u64,
    published_unix_ms: u64,
    published_nodes: usize,
    nodes: Vec<PublishedNodeEvidence<'a>>,
}

impl<'a> PublicationEvidence<'a> {
    /// Resolve evidence against the receipt, never against a later route snapshot.
    pub(super) fn from_receipt(receipt: &FreePoolPublication, registry: &'a Registry) -> Self {
        let nodes = receipt
            .nodes
            .iter()
            .filter_map(|node| {
                let entry = registry.entries.get(&node.addr)?;
                if entry.node.supply_id != node.supply_id {
                    return None;
                }
                Some(PublishedNodeEvidence {
                    node_id: &entry.evidence_id,
                    protocol: match node.proto {
                        EgressProto::Http => "http",
                        EgressProto::Socks4 => "socks4",
                        EgressProto::Socks5 => "socks5",
                    },
                    weight: node.weight,
                    full_check: entry.full_check.as_ref(),
                })
            })
            .collect();
        Self {
            run_id: &RUN_ID,
            generation: receipt.generation,
            published_unix_ms: receipt.published_unix_ms,
            published_nodes: receipt.nodes.len(),
            nodes,
        }
    }

    pub(super) fn log(&self) {
        match serde_json::to_string(self) {
            Ok(json) => log::debug!(target: LOG_TARGET, "{json}"),
            Err(_) => log::warn!(target: LOG_TARGET, "could not serialize publication evidence"),
        }
    }
}
