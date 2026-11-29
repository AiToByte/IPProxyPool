//! Cross-source candidate merging and deterministic intake selection.
//!
//! This layer knows discovery provenance, but deliberately does not know about
//! Registry health or Router state.  A duplicate candidate is verified once and
//! keeps all source IDs for quality attribution.

use super::{RawNode, SourceId};
use std::collections::{BTreeSet, HashMap};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provenance {
    pub primary_source: SourceId,
    pub sources: BTreeSet<SourceId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedCandidate {
    pub node: RawNode,
    pub provenance: Provenance,
}

/// Merge candidates by address and protocol while preserving first-seen order.
/// Higher source priority wins primary attribution; source sets are always
/// merged so duplicate supply can be measured instead of discarded silently.
pub fn merge_candidates(
    candidates: Vec<RawNode>,
    priorities: &HashMap<String, u16>,
) -> Vec<MergedCandidate> {
    let mut order = Vec::new();
    let mut merged: HashMap<String, MergedCandidate> = HashMap::new();

    for candidate in candidates {
        let key = candidate_key(&candidate);
        let source_id = match SourceId::parse(&candidate.source) {
            Ok(source_id) => source_id,
            Err(_) => continue,
        };
        if let Some(existing) = merged.get_mut(&key) {
            existing.provenance.sources.insert(source_id.clone());
            let current_priority = priorities
                .get(existing.provenance.primary_source.as_str())
                .copied()
                .unwrap_or(0);
            let incoming_priority = priorities.get(&candidate.source).copied().unwrap_or(0);
            if incoming_priority > current_priority
                || (incoming_priority == current_priority
                    && source_id < existing.provenance.primary_source)
            {
                existing.node = candidate;
                existing.provenance.primary_source = source_id;
            }
            continue;
        }

        let mut sources = BTreeSet::new();
        sources.insert(source_id.clone());
        order.push(key.clone());
        merged.insert(
            key,
            MergedCandidate {
                node: candidate,
                provenance: Provenance {
                    primary_source: source_id,
                    sources,
                },
            },
        );
    }

    order
        .into_iter()
        .filter_map(|key| merged.remove(&key))
        .collect()
}

/// Deterministic fair intake: one candidate per source per pass, with Elite
/// addresses promoted within each source.  `cap` remains a hard upper bound.
pub fn fair_intake(
    candidates: Vec<MergedCandidate>,
    cap: usize,
    elite_addresses: &BTreeSet<String>,
) -> Vec<MergedCandidate> {
    if candidates.len() <= cap {
        return candidates;
    }
    if cap == 0 {
        return Vec::new();
    }

    let mut groups: Vec<(String, Vec<MergedCandidate>)> = Vec::new();
    for candidate in candidates {
        let source = candidate.provenance.primary_source.to_string();
        if let Some((_, group)) = groups.iter_mut().find(|(id, _)| *id == source) {
            group.push(candidate);
        } else {
            groups.push((source, vec![candidate]));
        }
    }
    for (_, group) in &mut groups {
        group.sort_by_key(|candidate| {
            !elite_addresses.contains(&format!("{}:{}", candidate.node.ip, candidate.node.port))
        });
    }

    let mut selected = Vec::with_capacity(cap);
    while selected.len() < cap {
        let before = selected.len();
        for (_, group) in &mut groups {
            if let Some(candidate) = group.first().cloned() {
                group.remove(0);
                selected.push(candidate);
                if selected.len() == cap {
                    return selected;
                }
            }
        }
        if selected.len() == before {
            break;
        }
    }
    selected
}

fn candidate_key(candidate: &RawNode) -> String {
    format!("{}:{}:{:?}", candidate.ip, candidate.port, candidate.proto)
}
