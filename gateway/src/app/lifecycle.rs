//! Transfer shutdown ownership to the signal watcher and tenant coordinator.
use crate::{
    health::RuntimeHealthState,
    shutdown::{self, TenantFlusher},
    tenant::TenantManager,
};
use std::{sync::Arc, time::Duration};
use tokio::sync::watch;

pub(super) fn install_signal_watcher(
    runtime_health: Arc<RuntimeHealthState>,
    shutdown_tx: watch::Sender<bool>,
    tenant_mgr: Arc<TenantManager>,
    flusher_control: Option<TenantFlusher>,
) {
    // OPT-R4 S5: signal watcher holds the only shutdown Sender alive.
    // ctrl_c everywhere; SIGTERM additionally on unix. Firing stops
    // background respawns (data-plane drain stays governed by pingora grace).
    let runtime_health_for_signal = runtime_health.clone();
    let signal_tx = shutdown_tx;
    let flush_on_shutdown = tenant_mgr.clone();
    let flusher_control_on_shutdown = flusher_control;
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            let mut term =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                    .expect("SIGTERM handler");
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
        let report = shutdown::shutdown_tenants(
            runtime_health_for_signal,
            signal_tx,
            flush_on_shutdown,
            flusher_control_on_shutdown,
            Duration::from_secs(5),
        )
        .await;
        if report.locally_complete() {
            log::info!("[Shutdown] local tenant shutdown completed: {report:?}");
        } else {
            log::warn!("[Shutdown] local tenant shutdown incomplete: {report:?}");
        }
        // Pingora still owns listener/runtime termination independently.
    });
}
