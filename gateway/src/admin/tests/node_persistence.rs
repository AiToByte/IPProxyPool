//! Verify the Admin → node registry → routing commit boundary on disk failure.

use super::{send_json, test_node, test_state};
use crate::admin::{dto::registry_error_response, router, AdminState};
use crate::node_registry::{NodeRegistry, RegistryError};
use axum::http::StatusCode;
use std::{fs, path::PathBuf, sync::Arc};

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "ipp-admin-persistence-{:032x}",
            rand::random::<u128>()
        ));
        fs::create_dir(&path).expect("create isolated test directory");
        Self(path)
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            log::warn!("could not clean up Admin persistence test directory: {error}");
        }
    }
}

async fn assert_persist_failure_does_not_publish(method: &str, path: &str, body: Option<&str>) {
    let directory = TestDirectory::new();
    let file = directory.0.join("nodes.json");
    let seeds = vec![
        test_node("203.0.113.10", 8080, "US", "residential"),
        test_node("203.0.113.12", 8080, "US", "residential"),
    ];
    let state = AdminState {
        nodes: Arc::new(
            NodeRegistry::load(Some(file.clone()), seeds.clone()).expect("load seeded registry"),
        ),
        ..test_state(seeds, &[])
    };
    // Block the final rename, not the initial load or the sibling temp write.
    fs::create_dir(&file).expect("block replacement of the node file");
    let marker = file.join("keep");
    fs::write(&marker, b"unchanged").expect("seed destination marker");
    let engine = Arc::clone(&state.router);
    let registry = Arc::clone(&state.nodes);
    let generation_before = engine.snapshot_generation();
    let routing_before = engine.snapshot_all();
    let registry_before = registry.snapshot();

    let (status, error) = send_json(router(state), method, path, body).await;

    assert_eq!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "{method} {path}: {error}"
    );
    assert_eq!(
        error,
        serde_json::json!({"error": "Internal server error", "code": 500}),
        "client response must not include persistence details"
    );
    assert_eq!(
        engine.snapshot_generation(),
        generation_before,
        "failed {method} must not publish a generation"
    );
    assert_eq!(
        engine.snapshot_all(),
        routing_before,
        "failed {method} must not change routing nodes or weights"
    );
    assert_eq!(
        registry.snapshot(),
        registry_before,
        "failed {method} must not change the managed catalog"
    );
    assert_eq!(fs::read(marker).expect("destination marker"), b"unchanged");
    let entries = fs::read_dir(&directory.0)
        .expect("read test directory")
        .map(|entry| entry.expect("read directory entry").path())
        .collect::<Vec<_>>();
    assert_eq!(
        entries,
        vec![file],
        "failed rename must not leave a temp file"
    );
}

#[tokio::test]
async fn add_does_not_publish_when_node_file_write_fails() {
    assert_persist_failure_does_not_publish(
        "POST",
        "/api/v1/nodes",
        Some(r#"{"ip":"203.0.113.11","port":8080,"country":"US","tier":"residential","provider":"mock-a","weight":50}"#),
    ).await;
}

#[tokio::test]
async fn delete_does_not_publish_when_node_file_write_fails() {
    assert_persist_failure_does_not_publish("DELETE", "/api/v1/nodes/203.0.113.10:8080", None)
        .await;
}

#[tokio::test]
async fn reweight_does_not_publish_when_node_file_write_fails() {
    assert_persist_failure_does_not_publish(
        "PATCH",
        "/api/v1/nodes/203.0.113.10:8080/weight",
        Some(r#"{"weight":0}"#),
    )
    .await;
}

#[test]
fn apply_failure_returns_only_the_generic_500() {
    let (status, axum::Json(body)) = registry_error_response(RegistryError::Apply(
        "private apply diagnostic for test only".into(),
    ));

    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        serde_json::to_value(body).expect("serialize error response"),
        serde_json::json!({"error": "Internal server error", "code": 500})
    );
}

/// The child runs the same test with its own process-global logger. The
/// authenticated request still checks the generic response and unchanged state.
#[tokio::test]
async fn persistence_failure_keeps_details_in_server_log() {
    const CHILD: &str = "IPP_ADMIN_PERSISTENCE_LOG_CHILD";
    if std::env::var_os(CHILD).is_some() {
        env_logger::Builder::new()
            .filter_level(log::LevelFilter::Error)
            .try_init()
            .expect("child process owns the logger");
        assert_persist_failure_does_not_publish("DELETE", "/api/v1/nodes/203.0.113.10:8080", None)
            .await;
        return;
    }

    let output = std::process::Command::new(std::env::current_exe().expect("test executable"))
        .args([
            "--exact",
            "admin::tests::node_persistence::persistence_failure_keeps_details_in_server_log",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, "1")
        .output()
        .expect("run isolated logger test");
    let log = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "isolated logger test failed: {log}
{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        log.lines().any(|line| {
            line.contains(
                "[Admin] node registry error: node registry persistence failed: atomic rename ",
            ) && line.contains("ipp-admin-persistence-")
                && line.contains("nodes.json.tmp.")
                && line.contains("nodes.json:")
        }),
        "expected the Admin error log to retain the rename stage and both paths: {log}"
    );
}
