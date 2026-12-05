//! Verify the Admin → node registry → routing commit boundary on disk failure.

use super::{send_json, test_node, test_state};
use crate::admin::{router, AdminState};
use crate::node_registry::NodeRegistry;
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
    assert_eq!(error["code"], 500);
    assert!(
        error["error"].as_str().is_some_and(
            |message| message.starts_with("node registry persistence failed: atomic rename ")
        ),
        "expected a persistence error: {error}"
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
