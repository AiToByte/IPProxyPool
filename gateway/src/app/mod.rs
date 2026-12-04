//! Wire existing services together before starting the proxy listeners.

mod bootstrap;
pub(crate) mod config;
mod lifecycle;
mod listeners;
mod routing;
mod tenants;
mod workers;

pub(crate) use bootstrap::setup_gateway;
#[cfg(test)]
pub(crate) use workers::supervise_until;
