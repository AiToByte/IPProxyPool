//! Tenant settlement ownership and pricing.
//!
//! This child module preserves the parent `crate::tenant` facade while owning
//! the synchronous, exactly-once accounting guard.

use super::{TenantAccount, TenantManager};
use std::sync::Arc;

/// Egress $/GB price table.
pub const PRICE_DC_PER_GB: f64 = 0.2;
pub const PRICE_RESIDENTIAL_PER_GB: f64 = 3.0;
pub const PRICE_MOBILE_PER_GB: f64 = 15.0;
/// 免费线 $/GB 单价（R2-FreePool：免费节点仍计量字节，单价 0）。
pub const PRICE_FREE_PER_GB: f64 = 0.0;
pub(crate) const BYTES_PER_GB: f64 = 1024.0 * 1024.0 * 1024.0;

pub fn price_per_gb(tier: &str) -> f64 {
    match tier.to_ascii_lowercase().as_str() {
        "residential" | "res" => PRICE_RESIDENTIAL_PER_GB,
        "mobile" => PRICE_MOBILE_PER_GB,
        "free" => PRICE_FREE_PER_GB,
        _ => PRICE_DC_PER_GB,
    }
}

/// Cancellation-safe owner of an authenticated tenant slot and its final accounting.
///
/// The guard records response bytes as callbacks observe them. If Pingora skips the
/// logging callback because a request future is cancelled, Drop still settles once.
pub(crate) struct TenantSettlement {
    manager: Arc<TenantManager>,
    account: Option<Arc<TenantAccount>>,
    bytes: u64,
    price_per_gb: f64,
}

impl TenantSettlement {
    pub(crate) fn new(manager: Arc<TenantManager>, account: Arc<TenantAccount>) -> Self {
        Self {
            manager,
            account: Some(account),
            bytes: 0,
            price_per_gb: PRICE_DC_PER_GB,
        }
    }

    pub(crate) fn set_bytes(&mut self, bytes: u64) {
        self.bytes = bytes;
    }

    pub(crate) fn reset_bytes(&mut self) {
        self.bytes = 0;
    }

    pub(crate) fn add_bytes(&mut self, bytes: u64) {
        self.bytes = self.bytes.saturating_add(bytes);
    }

    pub(crate) fn set_tier(&mut self, tier: &str) {
        self.price_per_gb = price_per_gb(tier);
    }

    pub(crate) fn settle(mut self, bytes: u64, tier: &str) {
        self.set_tier(tier);
        self.bytes = bytes;
        self.release();
    }

    fn release(&mut self) {
        if let Some(account) = self.account.take() {
            self.manager
                .release_and_meter_at_price(&account, self.bytes, self.price_per_gb);
        }
    }
}

impl Drop for TenantSettlement {
    fn drop(&mut self) {
        self.release();
    }
}
