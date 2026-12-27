use super::dto::registry_error_response;
use super::{error_response, AdminState, ApiError, NodeView, RouterEngine, StatusCode};
use crate::model::ProxyNode;

/// Admin-side command adapter for managed node mutations.
///
/// Keeps HTTP handlers thin while preserving the ordering contract: persist the
/// managed catalog first, then apply the matching change to the runtime router.
pub(super) struct NodeCommands {
    registry: std::sync::Arc<crate::node_registry::NodeRegistry>,
    router: std::sync::Arc<RouterEngine>,
}

impl NodeCommands {
    pub(super) fn new(state: &AdminState) -> Self {
        Self {
            registry: std::sync::Arc::clone(&state.nodes),
            router: std::sync::Arc::clone(&state.router),
        }
    }

    pub(super) fn contains_runtime_node(&self, addr: &str) -> bool {
        self.router.get_node_by_addr(addr).is_some()
    }

    pub(super) async fn add(&self, node: ProxyNode) -> Result<ProxyNode, ApiError> {
        if self.contains_runtime_node(&node.addr) {
            return Err(error_response(
                StatusCode::CONFLICT,
                format!("node {} already exists", node.addr),
            ));
        }
        self.registry
            .add(node, |node| self.router.add_node(node.clone()))
            .await
            .map_err(registry_error_response)
    }

    pub(super) async fn remove(&self, addr: &str) -> Result<ProxyNode, ApiError> {
        let Some(existing) = self.router.get_node_by_addr(addr) else {
            return Err(error_response(
                StatusCode::NOT_FOUND,
                format!("node {addr} not found"),
            ));
        };
        if existing.provider.to_ascii_lowercase().starts_with("free-")
            || existing.provider.eq_ignore_ascii_case("free")
        {
            return Err(error_response(
                StatusCode::CONFLICT,
                format!(
                    "node {addr} is managed by FreePool and will be re-added on the next merge; \
                     use PATCH /api/v1/nodes/{addr}/weight with weight=0 instead"
                ),
            ));
        }
        self.registry
            .remove(addr, |address| self.router.remove_node(address).is_some())
            .await
            .map_err(|error| match error {
                crate::node_registry::RegistryError::NotFound(_) => error_response(
                    StatusCode::CONFLICT,
                    format!(
                        "node {addr} is not operator-managed (e.g. injected via TEST_POOL_NODES); \
                         it is not persisted and will disappear on restart"
                    ),
                ),
                other => registry_error_response(other),
            })
    }

    pub(super) async fn set_group_weight(
        &self,
        addr: &str,
        weight: u32,
    ) -> Result<NodeView, ApiError> {
        if weight > crate::node_registry::MAX_WEIGHT {
            return Err(error_response(
                StatusCode::BAD_REQUEST,
                format!("weight must be 0..={}", crate::node_registry::MAX_WEIGHT),
            ));
        }
        let target = self.router.get_node_by_addr(addr).ok_or_else(|| {
            error_response(StatusCode::NOT_FOUND, format!("node {addr} not found"))
        })?;
        self.registry
            .set_group_weight(
                &target.provider,
                &target.country,
                weight,
                |provider, country, value| {
                    self.router.adjust_vendor_weight(provider, country, value);
                    Ok(())
                },
            )
            .await
            .map_err(registry_error_response)?;
        self.router
            .get_node_by_addr(addr)
            .map(|node| super::dto::node_view(&node))
            .ok_or_else(|| error_response(StatusCode::NOT_FOUND, format!("node {addr} not found")))
    }
}
