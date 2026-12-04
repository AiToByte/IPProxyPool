//! Process entrypoint and runtime handoff.

#[cfg(test)]
pub mod test_allocs;

// 测试二进制只安装一个全局分配器，各模块共用同一个计数器。
// CI 串行运行分配契约测试，避免其他测试污染计数。
#[cfg(test)]
#[global_allocator]
static GLOBAL_ALLOC: test_allocs::Counting = test_allocs::Counting;

mod admin;
mod analytics;
mod app;
mod bandit;
mod ch_sink;
mod circuit_breaker;
mod connect;
mod fingerprint;
mod free_pool;
mod gateway;
mod geo;
mod health;
mod janitor;
mod metrics;
mod model;
mod net_connector;
mod node_registry;
mod pool;
mod prober;
mod redis_shard;
mod router;
mod shutdown;
mod socks_bridge;
mod socks_handshake;
mod startup_config;
mod telemetry;
mod tenant;
mod vendor_arbitrage;

#[cfg(test)]
pub(crate) use app::config::{clamp_bridge_timeout, default_grace_secs};

/// OPT-R4 S1/S7 同步入口.
/// 后台 workers 跑在本 runtime 上（binding 活到进程结束，run_forever 永不返回）。
fn main() {
    // S7：panic 首行落盘（stderr 进 log/gw.err）＋缺省开 backtrace。
    std::panic::set_hook(Box::new(|info| {
        eprintln!("[panic] {info}");
    }));
    if std::env::var("RUST_BACKTRACE").is_err() {
        std::env::set_var("RUST_BACKTRACE", "1");
    }
    run_with_background_runtime(app::setup_gateway(), |server| server.run_forever());
}

/// Keep Tokio workers running while Pingora drives its listeners synchronously.
fn run_with_background_runtime<T>(
    setup: impl std::future::Future<Output = T>,
    serve: impl FnOnce(T),
) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    serve(runtime.block_on(setup));
}

#[cfg(test)]
#[path = "startup_tests.rs"]
mod tests;
