use super::*;
use crate::app::config::{
    clamp_free_ttl, env_bool, env_secs, env_str, env_u32_clamped, env_u64_clamped, split_env_list,
};
use crate::app::{setup_gateway, supervise_until};
use crate::shutdown::{bounded_flush, BoundedFlushError};
#[cfg(unix)]
use std::os::unix::ffi::OsStringExt;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;

#[test]
fn background_runtime_stays_alive_during_service_handoff() {
    let (release, wait_for_serve) = tokio::sync::oneshot::channel();
    let (ack, observed) = std::sync::mpsc::channel();
    crate::run_with_background_runtime(
        async move {
            tokio::spawn(async move {
                wait_for_serve.await.unwrap();
                ack.send(()).unwrap();
            });
            release
        },
        |release| {
            release.send(()).unwrap();
            observed.recv_timeout(Duration::from_secs(2)).unwrap();
        },
    );
}

/// CONNECT 配置缺省关闭，显式地址必须合法，误配不静默打开其他端口。
#[tokio::test]
async fn shutdown_flush_is_bounded_when_storage_hangs() {
    use std::future::pending;

    let result = bounded_flush(
        pending::<Result<(), &'static str>>(),
        Duration::from_millis(1),
    )
    .await;
    assert!(matches!(result, Err(BoundedFlushError::TimedOut)));
}

#[test]
fn connect_listener_config_is_explicit() {
    assert_eq!(startup_config::parse_connect_addr(None).unwrap(), None);
    assert_eq!(startup_config::parse_connect_addr(Some("")).unwrap(), None);
    assert_eq!(
        startup_config::parse_connect_addr(Some("  ")).unwrap(),
        None
    );
    assert_eq!(
        startup_config::parse_connect_addr(Some("127.0.0.1:8917"))
            .unwrap()
            .unwrap()
            .to_string(),
        "127.0.0.1:8917"
    );
    assert!(startup_config::parse_connect_addr(Some("0.0.0.0:8917")).is_err());
    assert!(startup_config::parse_connect_addr(Some("localhost:8917")).is_err());
    assert!(startup_config::parse_connect_addr(Some("bad-address")).is_err());
}

#[test]
fn non_unicode_redis_shards_aborts_before_admin_bind() {
    #[cfg(not(unix))]
    return;

    #[cfg(unix)]
    {
        use std::process::{Command, Stdio};

        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::startup_config_child", "--nocapture"])
            .env("STARTUP_CONFIG_TEST_CHILD", "1")
            .env("ADMIN_ADDR", "127.0.0.1:0")
            .env("TENANT_STORE", "memory")
            .env("REDIS_URL", "redis://127.0.0.1:6379/")
            .env(
                "REDIS_STREAM_SHARDS",
                std::ffi::OsString::from_vec(vec![0xff]),
            )
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        let logs = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            logs.contains("REDIS_STREAM_SHARDS must be valid Unicode"),
            "{logs}"
        );
        assert!(!logs.contains("listener bind failed"), "{logs}");
    }
}

#[test]
fn startup_config_child() {
    if std::env::var_os("STARTUP_CONFIG_TEST_CHILD").is_none() {
        return;
    }
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(setup_gateway());
    panic!("invalid startup configuration must abort setup");
}

#[test]
fn admin_addr_startup_child() {
    if std::env::var_os("ADMIN_ADDR_STARTUP_TEST_CHILD").is_none() {
        return;
    }
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(setup_gateway());
    panic!("invalid admin address must abort setup");
}

#[test]
fn invalid_admin_addr_aborts_before_redis_setup() {
    use std::process::{Command, Stdio};

    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "tests::admin_addr_startup_child", "--nocapture"])
        .env("ADMIN_ADDR_STARTUP_TEST_CHILD", "1")
        .env("ADMIN_ADDR", "admin-address-secret-sentinel")
        .env("ADMIN_API_KEY", "")
        .env("CONNECT_ADDR", "")
        .env("CONNECT_MAX_CONCURRENT", "256")
        .env("REDIS_STREAM_SHARDS", "1")
        .env(
            "REDIS_URL",
            "redis://user:redis-url-secret-sentinel@127.0.0.1:0/",
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("invalid ADMIN_ADDR did not abort setup promptly");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let logs = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(logs.contains("ADMIN_ADDR"), "{logs}");
    assert!(!logs.contains("admin-address-secret-sentinel"));
    assert!(!logs.contains("invalid-redis-url-secret-sentinel"));
    assert!(!logs.contains("Invalid Redis URL"));
    assert!(!logs.contains("[GW-2]"));
}

#[test]
fn occupied_admin_addr_aborts_before_redis_setup() {
    use std::process::{Command, Stdio};

    let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = reserved.local_addr().unwrap().to_string();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "tests::admin_addr_startup_child", "--nocapture"])
        .env("ADMIN_ADDR_STARTUP_TEST_CHILD", "1")
        .env("ADMIN_ADDR", addr)
        .env("ADMIN_API_KEY", "")
        .env("CONNECT_ADDR", "")
        .env("CONNECT_MAX_CONCURRENT", "256")
        .env("REDIS_STREAM_SHARDS", "1")
        .env(
            "REDIS_URL",
            "redis://user:redis-url-secret-sentinel@127.0.0.1:0/",
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("occupied ADMIN_ADDR did not abort setup promptly");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let logs = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(logs.contains("ADMIN_ADDR listener bind failed"), "{logs}");
    assert!(!logs.contains("invalid-redis-url-secret-sentinel"));
    assert!(!logs.contains("Invalid Redis URL"));
    assert!(!logs.contains("[GW-2]"));
    drop(reserved);
}

#[test]
fn redis_shard_startup_child() {
    // 子进程单独运行 setup，避免修改父进程环境或启动真实 workers。
    if std::env::var_os("REDIS_SHARD_STARTUP_TEST_CHILD").is_none() {
        return;
    }
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(setup_gateway());
    panic!("invalid shard configuration must abort setup");
}

#[test]
fn redis_shard_config_aborts_before_redis_setup() {
    use std::process::{Command, Stdio};

    // 无效 URL 检查校验顺序；不可达 URL 检查降级不能绕过校验。
    for redis_url in [
        "invalid-redis-url-secret-sentinel",
        "redis://user:redis-secret-sentinel@127.0.0.1:0/",
    ] {
        for value in ["2", "0", "", "invalid-shards-secret-sentinel"] {
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "tests::redis_shard_startup_child", "--nocapture"])
                .env("REDIS_SHARD_STARTUP_TEST_CHILD", "1")
                .env("REDIS_STREAM_SHARDS", value)
                .env("REDIS_URL", redis_url)
                .env("RUST_LOG", "info")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while child.try_wait().unwrap().is_none() {
                if Instant::now() >= deadline {
                    child.kill().unwrap();
                    child.wait().unwrap();
                    panic!("invalid shard configuration did not abort setup promptly");
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let output = child.wait_with_output().unwrap();
            assert_eq!(output.status.code(), Some(1));
            let logs = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(logs.contains("REDIS_STREAM_SHARDS"), "{logs}");
            assert!(logs.contains("single stream"), "{logs}");
            assert!(!logs.contains("secret-sentinel"));
            assert!(!logs.contains("[GW-2]"));
            assert!(!logs.contains("Invalid Redis URL"));
        }
    }
}

#[test]
fn env_str_defaults_and_overrides() {
    // R2-8：缺省回落 code 默认；空串视为未设；显式值生效。
    assert_eq!(env_str("R2T_MISSING_KEY_XYZ", "dflt"), "dflt");
    std::env::set_var("R2T_STR_KEY", "v1");
    assert_eq!(env_str("R2T_STR_KEY", "dflt"), "v1");
    std::env::set_var("R2T_STR_KEY", "");
    assert_eq!(env_str("R2T_STR_KEY", "dflt"), "dflt");
    std::env::remove_var("R2T_STR_KEY");
}

#[test]
fn env_secs_parses_and_falls_back() {
    // R2-8：合法秒数生效；缺失/非法/0 回落默认。
    assert_eq!(
        env_secs("R2T_MISSING_SECS_XYZ", 60),
        Duration::from_secs(60)
    );
    std::env::set_var("R2T_SECS_KEY", "30");
    assert_eq!(env_secs("R2T_SECS_KEY", 60), Duration::from_secs(30));
    std::env::set_var("R2T_SECS_KEY", "abc");
    assert_eq!(env_secs("R2T_SECS_KEY", 60), Duration::from_secs(60));
    std::env::set_var("R2T_SECS_KEY", "0");
    assert_eq!(env_secs("R2T_SECS_KEY", 60), Duration::from_secs(60));
    std::env::remove_var("R2T_SECS_KEY");
}

#[test]
fn free_env_defaults() {
    // 免费线总开关默认关闭；显式开生效（key 唯一防并行污染，用后清理）。
    assert_eq!(env_str("R2T_FREE_ENABLED_XYZ", "0"), "0");
    std::env::set_var("R2T_FREE_FLAG", "1");
    assert_eq!(env_str("R2T_FREE_FLAG", "0"), "1");
    std::env::remove_var("R2T_FREE_FLAG");
}

#[test]
fn clamp_free_ttl_bounds() {
    // 复审 FLAG：FREE_TTL 非法大值不得传导到 `now + ttl`（upsert/reverify 会 panic）。
    // 常规值原样过；u64::MAX 级钳到 30 天（远超合理 TTL，默认 30min）。
    assert_eq!(
        clamp_free_ttl(Duration::from_secs(1800)),
        Duration::from_secs(1800)
    );
    assert_eq!(
        clamp_free_ttl(Duration::from_secs(u64::MAX)),
        Duration::from_secs(30 * 86400)
    );
}

#[test]
fn split_env_list_filters_non_http() {
    // URL parsing allows case-insensitive HTTP schemes and rejects non-HTTP protocols.
    std::env::set_var(
        "R2T_FREE_URLS",
        "https://a.example/list, file:///etc/passwd ,dict://b:80/x,, HTTP://c.example/p",
    );
    let urls = split_env_list("R2T_FREE_URLS", "HTTPS://dflt.example/");
    assert_eq!(urls, vec!["https://a.example/list", "http://c.example/p"]);
    std::env::remove_var("R2T_FREE_URLS");
    assert_eq!(
        split_env_list("R2T_FREE_URLS_MISSING_XYZ", "HTTPS://dflt.example/"),
        vec!["https://dflt.example/"]
    );
}

#[test]
fn probe_active_health_env_parsing_is_bounded() {
    // 步骤 54：阈值/开关 env 解析必须钳制/回落，不允许 0 或超大值造成
    // “一次抖动即永久摘除”。测试用唯一键名，避免与其它并行测试互踩。
    std::env::set_var("R2T_PROBE_THRESHOLD", "0");
    assert_eq!(
        env_u32_clamped(
            "R2T_PROBE_THRESHOLD",
            router::DEFAULT_PROBE_FAILURE_THRESHOLD,
            1,
            router::PROBE_FAILURE_THRESHOLD_MAX
        ),
        1
    );
    std::env::set_var("R2T_PROBE_THRESHOLD", "999");
    assert_eq!(
        env_u32_clamped(
            "R2T_PROBE_THRESHOLD",
            router::DEFAULT_PROBE_FAILURE_THRESHOLD,
            1,
            router::PROBE_FAILURE_THRESHOLD_MAX
        ),
        router::PROBE_FAILURE_THRESHOLD_MAX
    );
    std::env::set_var("R2T_PROBE_THRESHOLD", "not-a-number");
    assert_eq!(
        env_u32_clamped(
            "R2T_PROBE_THRESHOLD",
            router::DEFAULT_PROBE_FAILURE_THRESHOLD,
            1,
            router::PROBE_FAILURE_THRESHOLD_MAX
        ),
        router::DEFAULT_PROBE_FAILURE_THRESHOLD
    );
    std::env::remove_var("R2T_PROBE_THRESHOLD");

    std::env::set_var("R2T_PROBE_COOLDOWN", "0");
    assert_eq!(
        env_u64_clamped(
            "R2T_PROBE_COOLDOWN",
            router::DEFAULT_PROBE_UNHEALTHY_COOLDOWN_SECS,
            1,
            router::PROBE_UNHEALTHY_COOLDOWN_MAX_SECS
        ),
        1
    );
    std::env::set_var("R2T_PROBE_COOLDOWN", "999999999");
    assert_eq!(
        env_u64_clamped(
            "R2T_PROBE_COOLDOWN",
            router::DEFAULT_PROBE_UNHEALTHY_COOLDOWN_SECS,
            1,
            router::PROBE_UNHEALTHY_COOLDOWN_MAX_SECS
        ),
        router::PROBE_UNHEALTHY_COOLDOWN_MAX_SECS
    );
    std::env::remove_var("R2T_PROBE_COOLDOWN");

    std::env::set_var("R2T_PROBE_ENABLED", "off");
    assert!(!env_bool("R2T_PROBE_ENABLED", true));
    std::env::set_var("R2T_PROBE_ENABLED", "YES");
    assert!(env_bool("R2T_PROBE_ENABLED", false));
    std::env::set_var("R2T_PROBE_ENABLED", "typo");
    assert!(env_bool("R2T_PROBE_ENABLED", true));
    std::env::remove_var("R2T_PROBE_ENABLED");
}

#[tokio::test]
async fn probe_semaphore_closed_acquire_fails() {
    // A3 走查锚点：Semaphore::close 后 acquire_owned 必 Err（守卫的触发条件真实
    // 存在；原 `let _permit = sem.acquire_owned().await;` 把该 Err 吞掉，关闭后
    // 仍全并发执行 probe_node，与 pool.rs:92 口径不一致）。
    let sem = Arc::new(Semaphore::new(1));
    sem.close();
    assert!(sem.acquire_owned().await.is_err());
}

#[tokio::test]
async fn supervise_until_immediate_stop_no_restart() {
    // OPT-R4 S5：预置 stop 即返，不起 worker、不计数（60s 上限防挂）。
    use crate::metrics::MetricsRegistry;
    let metrics = Arc::new(MetricsRegistry::new());
    let (tx, rx) = tokio::sync::watch::channel(false);
    tx.send(true).expect("preset stop");
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let runs2 = runs.clone();
    tokio::time::timeout(
        Duration::from_secs(60),
        supervise_until(
            "t-stop",
            metrics,
            move || {
                let runs2 = runs2.clone();
                async move {
                    runs2.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            },
            rx,
        ),
    )
    .await
    .expect("stop must return promptly");
    assert_eq!(runs.load(std::sync::atomic::Ordering::Relaxed), 0);
}

#[tokio::test]
async fn supervise_until_restart_then_stop() {
    // OPT-R4 S3/S5：worker 退出一次记一次重启；随后 stop 即停不再拉。
    use crate::metrics::MetricsRegistry;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let metrics = Arc::new(MetricsRegistry::new());
    let (tx, rx) = tokio::sync::watch::channel(false);
    let runs = Arc::new(AtomicUsize::new(0));
    let runs2 = runs.clone();
    let h = tokio::spawn(supervise_until(
        "t-restart",
        metrics.clone(),
        move || {
            let runs2 = runs2.clone();
            async move {
                runs2.fetch_add(1, Ordering::Relaxed);
            }
        },
        rx,
    ));
    // 等一次退出重启发生（worker 空转即返，backoff 首轮 1s）。
    let deadline = Instant::now() + Duration::from_secs(20);
    while runs.load(Ordering::Relaxed) == 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(runs.load(Ordering::Relaxed) >= 1, "worker must run first");
    tx.send(true).expect("stop");
    tokio::time::timeout(Duration::from_secs(60), h)
        .await
        .expect("stop must join promptly")
        .expect("supervise task panicked");
    let n = runs.load(Ordering::Relaxed);
    // 停后不再拉：静置 1.5s（>首轮 backoff 1s）计数冻结。
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(runs.load(Ordering::Relaxed), n, "no respawn after stop");
}

// ---- OPT-R6 V1：supervisor 覆盖补齐（P1）回归锁定 ----

/// V1 核心语义：包进 supervise 的后台循环**崩溃后会被重启**。
///
/// 本项覆盖 V1 新接入的三条循环（prewarmer/prober/sweep）所依赖的机制：
/// worker panic → JoinHandle 返回 `Err` → supervisor 退避重启 → 指标计数。
/// 修复前这三条是裸 spawn，panic 等于该功能永久静默死亡。
#[tokio::test]
async fn opt_r6_v1_supervisor_restarts_panicking_worker() {
    use crate::metrics::MetricsRegistry;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let metrics = Arc::new(MetricsRegistry::new());
    let (tx, rx) = tokio::sync::watch::channel(false);
    let runs = Arc::new(AtomicUsize::new(0));
    let runs2 = runs.clone();
    let h = tokio::spawn(supervise_until(
        "opt-r6-v1-prober",
        metrics.clone(),
        move || {
            let runs2 = runs2.clone();
            async move {
                runs2.fetch_add(1, Ordering::Relaxed);
                // 模拟 V1 关心的场景：worker 内部 panic（旧实现下这条裸 spawn
                // 会随 panic 静默死亡）。
                panic!("simulated worker panic");
            }
        },
        rx,
    ));

    // 等两次重启发生（首轮 + 至少一次 backoff 后重启）。
    let deadline = Instant::now() + Duration::from_secs(20);
    while runs.load(Ordering::Relaxed) < 2 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let n = runs.load(Ordering::Relaxed);
    assert!(
        n >= 2,
        "panic 后必须被 supervisor 重启（实际重启到第 {n} 次）"
    );

    tx.send(true).expect("stop");
    tokio::time::timeout(Duration::from_secs(60), h)
        .await
        .expect("stop must join promptly")
        .expect("supervise task itself must not panic");
}

/// V1 telemetry 的**有尽监督**语义：`Receiver` 一次性，崩溃后不重启，
/// 但必须**记一次指标**（否则就是静默死亡——正是 V1 要消灭的行为）。
#[tokio::test]
async fn opt_r6_v1_telemetry_finite_supervision_counts_but_does_not_restart() {
    use crate::metrics::MetricsRegistry;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let metrics = Arc::new(MetricsRegistry::new());
    let runs = Arc::new(AtomicUsize::new(0));
    let runs2 = runs.clone();
    // 复刻 main.rs 中 telemetry 的有尽监督包装：spawn worker → await JoinHandle
    // → 无论 Ok/Err 都记一次重启计数，且**不再拉起第二轮**。
    let render_metrics = metrics.clone();
    let wrapped = tokio::spawn(async move {
        let handle = tokio::spawn(async move {
            runs2.fetch_add(1, Ordering::Relaxed);
            panic!("simulated telemetry panic");
        });
        match handle.await {
            Ok(()) => log::error!("[Telemetry] worker exited unexpectedly"),
            Err(e) => log::error!("[Telemetry] worker panicked ({e:?})"),
        }
        render_metrics.note_supervisor_restart("telemetry");
    });

    tokio::time::timeout(Duration::from_secs(30), wrapped)
        .await
        .expect("finite supervision must return promptly")
        .expect("wrapper must not panic");
    // 只跑了一轮（无重启）。
    assert_eq!(runs.load(Ordering::Relaxed), 1, "telemetry 不得重启");
    // 但指标已记——可观测，不静默。
    let rendered = metrics.render();
    assert!(
        rendered.contains(r#"supervisor_restarts_total{worker="telemetry"} 1"#),
        "telemetry 崩溃必须记 supervisor_restarts_total（渲染中未见）"
    );
}

/// V1 接入后 stop 语义不回归：stop 置位后 prober/sweep/prewarmer 立刻停止拉起，
/// 不会在优雅退出窗口里继续 churn。
#[tokio::test]
async fn opt_r6_v1_stop_prevents_further_restarts() {
    use crate::metrics::MetricsRegistry;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let metrics = Arc::new(MetricsRegistry::new());
    let (tx, rx) = tokio::sync::watch::channel(false);
    let runs = Arc::new(AtomicUsize::new(0));
    let runs2 = runs.clone();
    let h = tokio::spawn(supervise_until(
        "opt-r6-v1-sweep",
        metrics,
        move || {
            let runs2 = runs2.clone();
            async move {
                runs2.fetch_add(1, Ordering::Relaxed);
            }
        },
        rx,
    ));

    let deadline = Instant::now() + Duration::from_secs(20);
    while runs.load(Ordering::Relaxed) == 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(runs.load(Ordering::Relaxed) >= 1, "worker must run first");
    tx.send(true).expect("stop");
    tokio::time::timeout(Duration::from_secs(60), h)
        .await
        .expect("stop must join promptly")
        .expect("supervise task panicked");
    let n = runs.load(Ordering::Relaxed);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(runs.load(Ordering::Relaxed), n, "no respawn after stop");
}

// ---- OPT-R14 B3：平台感知 grace 默认值 ----

/// Unix 侧行为**零变化**：仍是 300s（真正的优雅停机等待窗口）。
#[test]
fn opt_r14_default_grace_unix_unchanged() {
    assert_eq!(
        crate::default_grace_secs(false),
        300,
        "Unix 默认必须保持 300（存量行为零变化）"
    );
}

/// Windows 侧必须**远大于 300s**，否则框架会在 300s 后杀死进程。
#[test]
fn opt_r14_default_grace_windows_avoids_300s_self_kill() {
    let g = crate::default_grace_secs(true);
    assert!(g > 300, "Windows 默认 grace 必须 >300s，实测 {g}");
    assert_ne!(g, 0, "绝不能为 0：会让 Windows 上立即退出，比现状更糟");
    assert_eq!(g, 86_400, "实测值锁定为 1 天（避免静默改动意外不知情）");
}

/// 两平台必须**不同**：相同就白白定了平台感知的意义。
#[test]
fn opt_r14_default_grace_platforms_differ() {
    assert_ne!(
        crate::default_grace_secs(true),
        crate::default_grace_secs(false),
        "两平台默认值必须不同"
    );
}

/// 当前构建平台上的实际默认值，与 `cfg!(windows)` 一致且**非零**。
#[test]
fn opt_r14_actual_platform_default_is_nonzero() {
    let g = crate::default_grace_secs(cfg!(windows));
    assert!(g > 0, "当前平台的实际默认不得为 0（否则立退）");
}
