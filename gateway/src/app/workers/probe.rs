//! Register active probes with bounded concurrency and apply router health feedback.
use super::{startup_jitter, supervise_until};
use crate::app::config::{env_secs, env_u32_clamped};
use crate::{
    metrics::MetricsRegistry,
    node_registry,
    prober::{self, CanaryProber},
    router::{self, ProbeFailureOutcome, RouterEngine},
};
use std::sync::Arc;
use tokio::{
    sync::{watch, Semaphore},
    task::JoinSet,
};

pub(in crate::app) fn start_prober(
    router: &Arc<RouterEngine>,
    metrics: &Arc<MetricsRegistry>,
    probe_health_enabled: bool,
    probe_stop_rx: watch::Receiver<bool>,
) {
    // 4. Periodic canary prober over **all weighted nodes** (step 54).
    // R2-7：JoinSet + 信号量 20 并发探测（百节点串行堵死 ticker 已成历史；
    // 单节点 2.5s 超时 × 串行曾可达数分钟）+ 每轮淘汰闲置 Client + 启动错峰。
    // R2-8：探测间隔 env 化（`PROBE_INTERVAL_SECS`，默认 60s）。
    // 步骤 54：候选从 `get_healthy_candidates` 改为 `probe_candidates`（全池
    // weight>0，含已被主动健康摘除的节点），否则摘除即“永不探测、永不恢复”。
    let probe_router = router.clone();
    let probe_interval = env_secs("PROBE_INTERVAL_SECS", 60);
    // 步骤 54 / OPT-R18：免费池探测抽样比例。付费节点**永远 100%** 覆盖，
    // 只有免费池按轮转游标抽样（游标保证 ceil(100/pct) 轮内全覆盖）。
    // 1 为下限：比例算出来可能是 0，那等于免费池永不探测、永不恢复。
    let probe_free_sample_percent = env_u32_clamped(
        "PROBE_FREE_SAMPLE_PERCENT",
        router::DEFAULT_PROBE_FREE_SAMPLE_PERCENT,
        1,
        100,
    );
    log::info!(
        "[Prober] active_health={} threshold={} cooldown={}s interval={}s free_sample={}%",
        if probe_health_enabled {
            "enabled"
        } else {
            "disabled"
        },
        router.probe_failure_threshold(),
        router.probe_unhealthy_cooldown_secs(),
        probe_interval.as_secs(),
        probe_free_sample_percent
    );
    // OPT-R6 V1：prober 此前是裸 spawn——panic（如节点字段意外导致 unwrap）会让
    // 整个探测循环静默死亡且零指标，池健康度从此不可知。包进 supervise 后
    // panic 退避重启并记 `supervisor_restarts_total{worker="prober"}`。
    // Client 缓存与信号量**下沉进闭包内**：supervise 的 `make` 必须可重复调用，
    // 若留在闭包外，重启会复用同一批 Client（Client 内部连接池可能已随断连
    // 不可用，重启语义失真）。
    let probe_metrics = metrics.clone();
    // 订阅在 `async move` 块**外**取得：块内若用 `shutdown_tx.clone().subscribe()`，
    // 闭包会连带捕获 `shutdown_tx` 本身，与后续 sweep/arbitrage 处的借用冲突
    // （`shutdown_tx` 须保留到末尾 signal watcher 独占）。
    let probe_failure_threshold = router.probe_failure_threshold();
    let probe_cooldown_secs = router.probe_unhealthy_cooldown_secs();
    tokio::spawn(async move {
        tokio::time::sleep(startup_jitter()).await;
        log::info!("[Prober] staggered start (R2-7 jitter)");
        supervise_until(
            "prober",
            probe_metrics.clone(),
            move || {
                let probe_router = probe_router.clone();
                let probe_metrics = probe_metrics.clone();
                async move {
                    let prober = Arc::new(CanaryProber::new());
                    let semaphore = Arc::new(Semaphore::new(prober::PROBE_MAX_CONCURRENT));
                    let mut ticker = tokio::time::interval(probe_interval);
                    loop {
                        ticker.tick().await;
                        // 闲置 Client 随 60s 滴答淘汰（R2-7；账密 rotation 后明文 key 不常驻）。
                        let evicted = prober.evict_idle_clients();
                        if evicted > 0 {
                            log::info!("[Prober] evicted {evicted} idle clients");
                        }
                        // 步骤 54：先清到期/僵尸健康状态，再取**全池**候选。
                        // 这里刻意不再按 default-spec/健康候选过滤：被摘除节点
                        // 必须继续被探测，否则永远没有恢复机会；socks 节点也
                        // 因 weight>0 自然包含，不再需要三路并取。
                        probe_router.sweep_active_health();
                        let candidates = probe_router.probe_candidates(probe_free_sample_percent);
                        // OPT-5：复用 Client 池大小随滴答打 debug（稳定即无建链抖动）。
                        log::debug!(
                            "[Prober] tick start nodes={} clients={}",
                            candidates.len(),
                            prober.client_count()
                        );
                        // OPT-R18 日志策略：状态**迁移**（摘除/恢复）逐条 warn/info，
                        // 常规结果只计数、由 tick 末尾一行汇总输出。理由：免费池
                        // 常态是大量 Dead，逐条 warn 会把真正的付费节点故障淹掉，
                        // 也会让 log/gw.err 每轮膨胀上百行。
                        let mut healthy = 0usize;
                        let mut degraded = 0usize;
                        let mut dead = 0usize;
                        let mut paid_dead = 0usize;
                        let mut skipped = 0usize;
                        let mut set = JoinSet::new();
                        for node in candidates {
                            let prober = prober.clone();
                            let sem = semaphore.clone();
                            set.spawn(async move {
                                // 步骤 54：信号量关闭（acquire Err）表示**探针自身**
                                // 无法执行，不是节点死亡——返回 None，调用方既不更新
                                // 主动健康、也不记探测结果指标（旧实现记 Dead 会把
                                // 关机/过载误判成节点故障）。
                                let _permit = match sem.acquire_owned().await {
                                    Ok(p) => p,
                                    Err(_) => {
                                        log::debug!(
                                            "[Prober] semaphore closed, skipped probe for {}:{}",
                                            node.ip,
                                            node.port
                                        );
                                        return (node, None);
                                    }
                                };
                                let result = prober.probe_node(&node).await;
                                (node, Some(result))
                            });
                        }
                        while let Some(joined) = set.join_next().await {
                            match joined {
                                Ok((
                                    node,
                                    Some(prober::ProbeResult::Healthy {
                                        latency_ms,
                                        exit_ip,
                                    }),
                                )) => {
                                    healthy += 1;
                                    probe_metrics.note_active_probe_result("healthy");
                                    // 恢复是状态迁移，值得一条 info（低频、可追溯）；
                                    // 常规成功只打 debug，避免每轮数百行。
                                    if probe_health_enabled
                                        && probe_router.record_probe_success(&node.addr)
                                    {
                                        log::info!(
                                            "[Prober] {}:{} recovered -> active-healthy",
                                            node.ip,
                                            node.port
                                        );
                                    }
                                    log::debug!(
                                        "[Prober] {}:{} healthy via {exit_ip} ({latency_ms}ms)",
                                        node.ip,
                                        node.port
                                    );
                                }
                                Ok((node, Some(prober::ProbeResult::Degraded { reason }))) => {
                                    degraded += 1;
                                    probe_metrics.note_active_probe_result("degraded");
                                    // 可达但状态异常：按成功清连续失败。Cloudflare/
                                    // 备源对代理出口返回 403/5xx 不代表节点传输层已死；
                                    // 把它当失败会制造大面积误摘。
                                    if probe_health_enabled
                                        && probe_router.record_probe_success(&node.addr)
                                    {
                                        log::info!(
                                            "[Prober] {}:{} recovered -> active-healthy (degraded)",
                                            node.ip,
                                            node.port
                                        );
                                    }
                                    // 付费节点降级要人看；免费节点降级是常态，只留 debug。
                                    if node_registry::is_free_provider(&node.provider) {
                                        log::debug!(
                                            "[Prober] {}:{} degraded: {reason}",
                                            node.ip,
                                            node.port
                                        );
                                    } else {
                                        log::warn!(
                                            "[Prober] {}:{} degraded: {reason}",
                                            node.ip,
                                            node.port
                                        );
                                    }
                                }
                                Ok((node, Some(prober::ProbeResult::Dead { error }))) => {
                                    dead += 1;
                                    let free = node_registry::is_free_provider(&node.provider);
                                    if !free {
                                        paid_dead += 1;
                                    }
                                    probe_metrics.note_active_probe_result("dead");
                                    if probe_health_enabled {
                                        match probe_router.record_probe_failure(&node.addr) {
                                            // 摘除/刷新/安全阀抑制都是**状态迁移**，
                                            // 低频且必须可追溯——不论付费/免费都 warn。
                                            ProbeFailureOutcome::MarkedUnhealthy => log::warn!(
                                                "[Prober] {}:{} dead -> active-unhealthy for {}s: {error}",
                                                node.ip,
                                                node.port,
                                                probe_cooldown_secs
                                            ),
                                            ProbeFailureOutcome::RefreshedUnhealthy => log::warn!(
                                                "[Prober] {}:{} dead -> active-unhealthy refreshed for {}s: {error}",
                                                node.ip,
                                                node.port,
                                                probe_cooldown_secs
                                            ),
                                            ProbeFailureOutcome::SuppressedLastNode => log::warn!(
                                                "[Prober] {}:{} dead but active-health suppressed \
                                                 (last eligible node): {error}",
                                                node.ip,
                                                node.port
                                            ),
                                            // 未达阈值属常态噪声：付费节点 warn，免费节点 debug。
                                            ProbeFailureOutcome::BelowThreshold => {
                                                let failures = probe_router
                                                    .probe_consecutive_failures(&node.addr);
                                                if free {
                                                    log::debug!(
                                                        "[Prober] {}:{} dead ({failures}/{probe_failure_threshold}): {error}",
                                                        node.ip,
                                                        node.port
                                                    );
                                                } else {
                                                    log::warn!(
                                                        "[Prober] {}:{} dead ({failures}/{probe_failure_threshold}): {error}",
                                                        node.ip,
                                                        node.port
                                                    );
                                                }
                                            }
                                            ProbeFailureOutcome::NodeGone => log::debug!(
                                                "[Prober] {}:{} removed/derated during probe: {error}",
                                                node.ip,
                                                node.port
                                            ),
                                        }
                                    } else if free {
                                        log::debug!(
                                            "[Prober] {}:{} dead (active health disabled): {error}",
                                            node.ip,
                                            node.port
                                        );
                                    } else {
                                        log::warn!(
                                            "[Prober] {}:{} dead (active health disabled): {error}",
                                            node.ip,
                                            node.port
                                        );
                                    }
                                }
                                Ok((_node, None)) => {
                                    // 探针自身跳过（信号量关闭）：不更新健康、
                                    // 不记探测结果指标。
                                    skipped += 1;
                                }
                                Err(e) => {
                                    log::warn!("[Prober] probe task join failed: {e:?}");
                                }
                            }
                        }
                        // tick 结束再 sweep 一次（探测期间可能有冷却到期），并同步 gauge。
                        // `active_unhealthy_len()` 是全表精确扫描，只在此处每 tick 调一次。
                        probe_router.sweep_active_health();
                        let unhealthy = probe_router.active_unhealthy_len() as u64;
                        probe_metrics.set_active_probe_unhealthy(unhealthy);
                        // 汇总一行：付费节点故障单独计数并升到 warn，免费池噪声不进 warn。
                        if paid_dead > 0 {
                            log::warn!(
                                "[Prober] tick done probes={} healthy={healthy} degraded={degraded} \
                                 dead={dead} paid_dead={paid_dead} skipped={skipped} unhealthy={unhealthy}",
                                healthy + degraded + dead + skipped
                            );
                        } else {
                            log::info!(
                                "[Prober] tick done probes={} healthy={healthy} degraded={degraded} \
                                 dead={dead} skipped={skipped} unhealthy={unhealthy}",
                                healthy + degraded + dead + skipped
                            );
                        }
                    }
                }
            },
            probe_stop_rx,
        )
        .await;
    });
}
