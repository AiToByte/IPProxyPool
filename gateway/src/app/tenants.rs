//! Restore persisted tenant state before starting the only periodic writer.
use super::{
    config::{env_secs, env_str},
    workers::monitor_redis_health,
};
use crate::{
    health::RuntimeHealthState,
    shutdown::TenantFlusher,
    startup_config::{StartupConfig, TenantStoreMode},
    tenant::{self, TenantManager},
};
use redis::aio::ConnectionManager;
use std::{sync::Arc, time::Duration};

pub(super) async fn restore_tenants(
    startup: &StartupConfig,
    redis_conn: Option<&ConnectionManager>,
    redis_client: &redis::Client,
    runtime_health: &Arc<RuntimeHealthState>,
) -> (Arc<TenantManager>, Option<TenantFlusher>) {
    let tenant_store_requires_redis = startup.tenant_store == TenantStoreMode::Redis;
    // OPT-R18 P2-2：租户状态持久化后端（`TENANT_STORE=memory|redis`，缺省 memory）。
    //
    // 缺省保持 memory 的理由：写穿会在计量热路径上多一次 `String` 克隆，且依赖
    // Redis 可用。做成**显式开关**，避免升级后行为悄悄变化——但也正因如此，
    // 缺省值必须被文档写清楚（OPERATION §2.2），否则"以为余额会保住"。
    let tenant_store = match startup.tenant_store {
        TenantStoreMode::Redis => {
            let conn = redis_conn.expect("required Redis is checked before tenant setup");
            let prefix = env_str("TENANT_REDIS_PREFIX", "ipp:tenant");
            log::info!("[Tenant] persistence=redis prefix={prefix}");
            tenant::Store::Redis {
                conn: conn.clone(),
                prefix,
            }
        }
        TenantStoreMode::Memory => tenant::Store::Memory,
    };
    let tenant_mgr = Arc::new(TenantManager::with_store(tenant_store));

    // OPT-R12 B1：`API_KEY` env 覆盖。**设了它 `default_key` 就立即失效**
    // （不再注册默认 key ⇒ 旧客户端拿 `default_key` 会 403）——本轮选定的最强档。
    // 未设置时回退 `default_key`，保持本机开发与本仓自检可用（零行为变更）。
    // 误配（空串／等于 `default_key`）**fail-closed**：不注册默认租户、全部 403。
    let api_key_env = startup.api_key.as_deref();
    let effective_key = match tenant::resolve_api_key(api_key_env) {
        Ok(Some(k)) => {
            log::info!(
                "[OPT-R12] API_KEY set: default tenant uses the operator-supplied key; \
                 the public default key no longer authenticates"
            );
            k
        }
        Ok(None) => {
            log::warn!(
                "[OPT-R12] API_KEY not set: falling back to the PUBLIC default key {:?}. \
                 Fine for local dev; set API_KEY for any real deployment.",
                tenant::DEFAULT_API_KEY
            );
            tenant::DEFAULT_API_KEY.to_string()
        }
        Err(e) => {
            // fail-closed：与其接受一个"等于没配"的 key，不如不注册。
            log::error!("[OPT-R12] {e}; no default tenant will be registered (all requests 403)");
            String::new()
        }
    };
    // `resolve_api_key` 只在 `Ok(Some)` 分支产出非默认值；空串是 fail-closed 标记。
    if !effective_key.is_empty() {
        let qps = tenant::TENANT_SENTINEL_QUOTA;
        let max_conc = tenant::TENANT_SENTINEL_QUOTA as usize;
        tenant_mgr.register_tenant(
            "default",
            &effective_key,
            qps,
            max_conc,
            TenantManager::default_burst_for_qps(qps),
        );

        // OPT-R12 A1：危险组合响亮告警（弱默认 ＋ 满配额 ＋ 非回环）。
        // 三者缺一不告警——本机开发与生产正确配置都不该被这条打扰。
        if let Some(w) = tenant::weak_auth_warning(
            effective_key == tenant::DEFAULT_API_KEY,
            qps,
            max_conc,
            &startup.gateway_addr,
        ) {
            log::warn!("[OPT-R12] {w}");
        }
    }

    // OPT-R18 P2-2：**先加载，再启动 flush 循环**，顺序不可颠倒。
    //
    // 反过来的话，`register_tenant` 刚标脏的初始状态（余额 100）会被首轮 flush
    // 立刻写回 Redis，把上次运行时的真实余额覆盖掉——一个只在"重启后"才暴露的
    // 静默清零。实测证据见 TASK_PLAN 步骤 60。
    let persisted_load = if tenant_store_requires_redis {
        tokio::time::timeout(Duration::from_secs(3), tenant_mgr.load_persisted_report())
            .await
            .map_err(|_| "timeout")
            .and_then(|result| {
                result
                    .map_err(|_| "unavailable")
                    .and_then(|report| (!report.is_incomplete()).then_some(()).ok_or("incomplete"))
            })
    } else {
        tenant_mgr
            .load_persisted()
            .await
            .map(|_| ())
            .map_err(|_| "unavailable")
    };
    match persisted_load {
        Ok(()) => {
            if tenant_store_requires_redis {
                runtime_health.set_required_dependency_ready(true);
                let redis_health_client = redis_client.clone();
                let redis_health_state = runtime_health.clone();
                tokio::spawn(async move {
                    monitor_redis_health(redis_health_client, true, redis_health_state).await;
                });
            }
            log::info!("[Tenant] persisted tenant state loaded");
        }
        Err(_) if tenant_store_requires_redis => {
            eprintln!("[Tenant] startup aborted: failed to load Redis tenant state");
            std::process::exit(1);
        }
        Err(_) => log::warn!("[Tenant] optional state load failed; starting from config defaults"),
    }
    let tenant_flush_secs = env_secs("TENANT_FLUSH_SECS", 5);
    let flusher_control = tenant_mgr
        .spawn_flusher(tenant_flush_secs)
        .map(TenantFlusher::new);
    if flusher_control.is_some() {
        log::info!(
            "[Tenant] write-through flusher online (max lag {}s)",
            tenant_flush_secs.as_secs()
        );
    }
    (tenant_mgr, flusher_control)
}
