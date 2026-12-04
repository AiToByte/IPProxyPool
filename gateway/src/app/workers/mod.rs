//! Background registration and supervision. Bootstrap owns startup order.

mod health;
mod supervisor;

pub(super) use self::health::{monitor_redis_health, monitor_required_listener};
pub(super) use supervisor::startup_jitter;
pub(crate) use supervisor::supervise_until;

mod probe;
mod supply;
pub(super) use probe::start_prober;
pub(super) use supply::start_free_pool;

mod maintenance;
mod redis;
mod sweep;
mod warehouse;

const STREAM_KEY: &str = "stream:proxy:telemetry";

pub(super) use self::redis::{start_redis, TelemetryInput};
pub(super) use maintenance::{start_metrics, start_prewarm};
pub(super) use sweep::start_sweep;
pub(super) use warehouse::start_warehouse;
