//! Register Pingora protocol listeners and serve the pre-bound Admin socket.

use super::{
    config::{default_grace_secs, env_str},
    workers::monitor_required_listener,
};
use crate::{
    admin::{self, AdminState},
    connect::ConnectServerApp,
    gateway::SmartProxyGateway,
};
use pingora_core::server::{
    configuration::{Opt, ServerConf},
    Server,
};
use std::net::SocketAddr;
use tokio::net::TcpListener;

pub(super) fn new_server() -> Server {
    // 5. Pingora data plane.
    let opt = Opt::parse_args();
    let mut conf = ServerConf::new().expect("ServerConf defaults");
    // OPT-R14 B1/B2：平台感知默认值 + 不响响岔告警。
    let grace_default = default_grace_secs(cfg!(windows));
    let grace_secs: u64 = env_str("GATEWAY_GRACE_SECS", "")
        .parse::<u64>()
        .ok()
        .filter(|v| *v > 0)
        .unwrap_or(grace_default);
    conf.grace_period_seconds = Some(grace_secs);
    if cfg!(windows) {
        // 不响响 = 运维会当成随机崩溃（无 panic、无错误码，只有一句
        // "All runtimes exited" 就消失）。不说清楚就永远很难定位。
        log::warn!(
            "[OPT-R14] Windows 上 Pingora 0.6 不等待信号：Server::run() 把 shutdown_type \
             硬编码为 Graceful 并 sleep(grace_period) 后退出（pingora-core 0.6 \
             src/server/mod.rs 的 #[cfg(windows)] 分支）。本机已实测退出存活 \
             305~308s，与配置无关。本轮已把默认 grace 改为 {grace_secs}s \
             以绕过该限制；长期正确修法是升级 Pingora。 \
             需短命进程（如测试）可显式设 GATEWAY_GRACE_SECS=1 覆盖。"
        );
    }
    let mut server = Server::new_with_opt_and_conf(Some(opt), conf);
    server.bootstrap();

    server
}

pub(super) fn register_http(server: &mut Server, gateway_addr: &str, gateway: SmartProxyGateway) {
    let health = gateway.health.clone();
    let mut proxy_service = pingora_proxy::http_proxy_service(&server.configuration, gateway);
    proxy_service.add_tcp(gateway_addr);

    let listener_probe_addr = gateway_addr.to_owned();
    tokio::spawn(async move {
        monitor_required_listener(listener_probe_addr, health).await;
    });

    log::info!(
        "Pingora Smart Proxy Gateway (GW-4 tenants + arbitrage + metrics) on {gateway_addr}"
    );
    server.add_service(proxy_service);
}

pub(super) fn register_connect(server: &mut Server, address: SocketAddr, app: ConnectServerApp) {
    let mut service =
        pingora_core::services::listening::Service::new("HTTP/1.1 CONNECT Tunnel".to_string(), app);
    service.add_tcp(&address.to_string());
    log::info!("[CONNECT] HTTP/1.1 CONNECT listener on {address}");
    server.add_service(service);
}

pub(super) fn serve_admin(admin_listener: TcpListener, admin_state: AdminState) {
    let admin_app = admin::router(admin_state);
    tokio::spawn(async move {
        let bound_addr = admin_listener.local_addr().ok();
        if let Some(bound_addr) = bound_addr {
            log::info!("[GW-5] Admin REST API on http://{bound_addr}/api/v1");
        } else {
            log::info!("[GW-5] Admin REST API listener started");
        }
        if let Err(error) = axum::serve(admin_listener, admin_app).await {
            log::error!("[GW-5] Admin 服务退出: {error:?}");
        }
    });
}
