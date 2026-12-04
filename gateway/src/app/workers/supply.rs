//! Configure GeoIP and start the opt-in FreePool worker.
use super::{startup_jitter, supervise_until};
use crate::app::config::{
    clamp_free_ttl, env_secs, env_str, free_source_policy_env, split_env_list, split_uri_env_list,
};
use crate::{
    free_pool::{
        self, select_enabled_candidates, FreePoolConfig, FreePoolWorker, API_MAX_PAGES,
        DEFAULT_API_URL, DEFAULT_FULL_CHECK_BASE, DEFAULT_GITHUB_URL, DEFAULT_HTML_URL,
        DEFAULT_URI_URL,
    },
    geo,
    metrics::MetricsRegistry,
    router::RouterEngine,
};
use std::sync::Arc;
use tokio::sync::watch;

pub(in crate::app) fn start_free_pool(
    router: &Arc<RouterEngine>,
    metrics: &Arc<MetricsRegistry>,
    shutdown_tx: &watch::Sender<bool>,
) {
    // 3c. P3 exit-IP 画像库（R3-4：装配＋状态日志移出 FREE 块，不开 FREE 也可见库状态，
    // 避免静默 misconfig；`with_geo` 仍只在 FREE 分支内 attach，行为不变）。
    // `GEOIP_MMDB_PATH` 空/不可读→Disabled 降级，只观察不执法。
    let geo_db = Arc::new(geo::GeoDb::open(env_str("GEOIP_MMDB_PATH", "").as_str()));
    if !geo_db.enabled() {
        log::info!(
            "[GeoIP] disabled ({}), free exit-country checks observe-skip",
            geo_db.reason()
        );
    }

    // 4e. FreePool 第二供应线（默认关闭；FREE_ENABLED=1 开启；全 env 见计划 §2）。
    if env_str("FREE_ENABLED", "0") == "1" {
        let mut full_base = env_str("FREE_FULL_CHECK_URL", DEFAULT_FULL_CHECK_BASE);
        if !full_base.starts_with("https://") {
            log::warn!("[FreePool] FREE_FULL_CHECK_URL must be https, falling back to default");
            full_base = DEFAULT_FULL_CHECK_BASE.to_string();
        }
        let free_geo = geo_db.clone();
        let free_config = FreePoolConfig {
            api_urls: split_env_list("FREE_API_URLS", DEFAULT_API_URL),
            // NEXT-B2：API 分页数（默认 1＝单页礼貌轮询；生产开 3 即 ~300 raw）。
            api_pages: env_str("FREE_API_PAGES", "1")
                .parse::<usize>()
                .unwrap_or(1)
                .clamp(1, API_MAX_PAGES),
            html_urls: split_env_list("FREE_HTML_URLS", DEFAULT_HTML_URL),
            github_urls: split_env_list("FREE_GITHUB_URLS", DEFAULT_GITHUB_URL),
            uri_urls: split_uri_env_list("FREE_URI_URLS", DEFAULT_URI_URL),
            // New catalog sources require an explicit comma-separated ID allowlist.
            // Empty means no researched candidate is activated.
            candidate_sources: select_enabled_candidates(
                &env_str("FREE_SOURCE_IDS", "")
                    .split(',')
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .map(str::to_string)
                    .collect::<Vec<_>>(),
            )
            .unwrap_or_else(|error| {
                log::error!("[FreePool] invalid FREE_SOURCE_IDS: {error}");
                Vec::new()
            }),
            fetch_interval: env_secs("FREE_FETCH_INTERVAL_SECS", 600),
            ttl: clamp_free_ttl(env_secs("FREE_TTL_SECS", 1800)),
            verify_timeout: env_secs("FREE_VERIFY_TIMEOUT_SECS", 3),
            // OPT-R4 B3：单源抓取超时＋intake 上限因子（干旱/洪峰运维可调）。
            fetch_timeout: env_secs("FREE_FETCH_TIMEOUT_SECS", 15),
            intake_factor: env_str("FREE_INTAKE_FACTOR", "2")
                .parse::<usize>()
                .unwrap_or(2)
                .max(1),
            max_latency_ms: env_str("FREE_MAX_LATENCY_MS", "3000")
                .parse::<u64>()
                .unwrap_or(3000),
            max_concurrent: env_str("FREE_MAX_CONCURRENT", "50")
                .parse::<usize>()
                .unwrap_or(50),
            full_concurrent: env_str("FREE_FULL_CONCURRENT", "20")
                .parse::<usize>()
                .unwrap_or(20),
            max_nodes: env_str("FREE_MAX_NODES", "2000")
                .parse::<usize>()
                .unwrap_or(2000),
            full_check_base: full_base,
            // NEXT-B4：备用复检基址列表（逗号分隔；仅 https 入选，默认空＝单基址）。
            full_check_bases: split_env_list("FREE_FULL_CHECK_URLS", "")
                .into_iter()
                .filter(|u| u.starts_with("https://"))
                .collect(),
            require_elite: env_str("FREE_REQUIRE_ELITE", "0") == "1",
            max_zero_cycles: env_str("FREE_SOURCE_MAX_ZERO_CYCLES", "3")
                .parse::<u32>()
                .unwrap_or(3),
            suspend_retry_every: env_str("FREE_SUSPEND_RETRY_EVERY", "3")
                .parse::<u64>()
                .unwrap_or(3),
            geo_enforce: env_str("GEOIP_ENFORCE_MISMATCH", "0") == "1",
        };
        let source_client = (|| {
            free_pool::SourceHttpClient::new(
                &free_source_policy_env("FREE_SOURCE_DENY_CIDRS")?,
                &free_source_policy_env("FREE_SOURCE_EXTRA_PORTS")?,
                free_config.fetch_timeout,
            )
        })();
        let free_router = router.clone();
        let free_metrics = metrics.clone();
        let free_stop = shutdown_tx.subscribe();
        let free_stop_for_worker = free_stop.clone();
        tokio::spawn(async move {
            tokio::time::sleep(startup_jitter()).await;
            let source_client = match source_client {
                Ok(client) => client,
                Err(error) => {
                    log::error!("[FreePool] source collection disabled: {error}");
                    return;
                }
            };
            log::info!("[FreePool] staggered start (second supply line)");
            supervise_until(
                "free_pool",
                free_metrics.clone(),
                move || {
                    let w = FreePoolWorker::new(
                        free_router.clone(),
                        free_metrics.clone(),
                        free_config.clone(),
                    )
                    .with_geo(free_geo.clone());
                    let worker_stop = free_stop_for_worker.clone();
                    let source_client = source_client.clone();
                    async move {
                        w.run(free_pool::shared_client(), source_client, worker_stop)
                            .await
                    }
                },
                free_stop,
            )
            .await;
        });
    }
}
