//! Feed listener and Redis observations into runtime readiness.

use crate::health;
use std::{sync::Arc, time::Duration};

/// Poll the configured data-plane socket until Pingora has successfully bound it.
///
/// This is a bounded, local TCP connect probe rather than a request-path dependency
/// check. It closes immediately after confirming the listener accepts connections.
pub(in crate::app) async fn monitor_required_listener(
    addr: String,
    health: Arc<health::RuntimeHealthState>,
) {
    const PROBE_INTERVAL: Duration = Duration::from_secs(5);
    const PROBE_TIMEOUT: Duration = Duration::from_millis(250);

    loop {
        let listener_ready = matches!(
            tokio::time::timeout(PROBE_TIMEOUT, tokio::net::TcpStream::connect(&addr)).await,
            Ok(Ok(_stream))
        );
        health.set_required_listener_ready(listener_ready);
        tokio::time::sleep(PROBE_INTERVAL).await;
    }
}

pub(in crate::app) async fn monitor_redis_health(
    client: redis::Client,
    tenant_store_requires_redis: bool,
    health: Arc<health::RuntimeHealthState>,
) {
    const PROBE_INTERVAL: Duration = Duration::from_secs(5);
    const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

    loop {
        tokio::time::sleep(PROBE_INTERVAL).await;
        let probe = async {
            let mut connection = client.get_multiplexed_async_connection().await?;
            redis::cmd("PING")
                .query_async::<String>(&mut connection)
                .await
        };
        let redis_available = matches!(
            tokio::time::timeout(PROBE_TIMEOUT, probe).await,
            Ok(Ok(response)) if response == "PONG"
        );
        let (required_ready, optional_ready) =
            health::redis_dependency_facts(tenant_store_requires_redis, redis_available);
        health.set_required_dependency_ready(required_ready);
        health.set_optional_dependencies_ready(optional_ready);
    }
}
