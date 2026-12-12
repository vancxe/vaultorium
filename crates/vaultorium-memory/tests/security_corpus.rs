//! Security regression corpus: concurrency, hostile input, and path escapes.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::thread;

use chrono::{DateTime, Utc};
use serde_json::json;
use tempfile::TempDir;
use vaultorium_memory::{FixedClock, MemoryConfig, MemoryService};

fn clock() -> Arc<FixedClock> {
    let at: DateTime<Utc> = "2026-12-01T00:00:00Z".parse().unwrap();
    Arc::new(FixedClock(at))
}

fn config() -> MemoryConfig {
    MemoryConfig {
        auto_index: false,
        ..MemoryConfig::default()
    }
}

fn open(dir: &Path) -> MemoryService {
    MemoryService::open(dir, clock(), config()).unwrap()
}

#[test]
fn concurrent_writers_keep_the_index_consistent() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().to_path_buf();
    {
        let mut service = open(&root);
        service.ingest(true, false).unwrap();
    }
    let mut handles = Vec::new();
    for writer in 0..3 {
        let root = root.clone();
        handles.push(thread::spawn(move || {
            let mut service = open(&root);
            for item in 0..3 {
                let retained = service
                    .dispatch(
                        "memory_retain",
                        json!({
                            "subject": format!("writer{writer}"),
                            "predicate": "records",
                            "object": format!("item{item}"),
                            "note": "concurrent writer",
                        }),
                    )
                    .unwrap();
                assert!(retained["claim_id"].is_string(), "{retained}");
            }
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }

    let mut service = open(&root);
    let check = service
        .dispatch("memory_integrity_check", json!({}))
        .unwrap();
    assert_eq!(check["ok"], true, "{check}");
    let diagnostics = service.dispatch("memory_diagnostics", json!({})).unwrap();
    assert!(
        diagnostics["tables"]["claims"].as_i64().unwrap() >= 9,
        "{diagnostics}"
    );
    let search = service
        .dispatch("memory_search", json!({"query": "records", "limit": 50}))
        .unwrap();
    assert!(
        search["hits"].as_array().unwrap().len() >= 9,
        "every concurrent write must be searchable: {search}"
    );
}

#[test]
fn unknown_ops_and_malformed_arguments_are_rejected() {
    let dir = TempDir::new().unwrap();
    let mut service = open(dir.path());
    assert!(service.dispatch("memory_nope", json!({})).is_err());
    assert!(
        service
            .dispatch("memory_search", json!({"query": "x", "limit": "many"}))
            .is_err()
    );
    assert!(
        service
            .dispatch(
                "memory_retain",
                json!({"subject": "a", "predicate": "b", "object": "c", "literal": "d"})
            )
            .is_err()
    );
    assert!(
        service
            .dispatch("memory_graph_path", json!({"from": "a"}))
            .is_err()
    );
    assert!(
        service
            .dispatch("memory_session_resume", json!({}))
            .is_err()
    );
    assert!(
        service
            .dispatch("memory_context_continue", json!({"cursor": "{}"}))
            .is_err()
    );
    assert!(
        service
            .dispatch("memory_maintenance", json!({"event_retention_days": 99999}))
            .is_ok(),
        "out-of-range values are clamped, not fatal"
    );
    assert!(service.dispatch("memory_status", json!({})).is_ok());
}

#[test]
fn symlinked_sources_outside_the_vault_are_rejected() {
    let dir = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    fs::write(outside.path().join("secret.md"), "# Secret\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path().join("secret.md"), dir.path().join("link.md"))
        .unwrap();

    let mut service = open(dir.path());
    service.ingest(true, false).unwrap();
    let diagnostics = service.dispatch("memory_diagnostics", json!({})).unwrap();
    assert_eq!(
        diagnostics["tables"]["documents"], 0,
        "a symlink must not be indexed: {diagnostics}"
    );
    assert!(
        service
            .dispatch("memory_source_inspect", json!({"path": "link.md"}))
            .is_err()
    );
    assert!(
        service
            .dispatch("memory_source_ingest", json!({"path": "link.md"}))
            .is_err()
    );
}

#[test]
fn oversized_and_binary_sources_are_skipped() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("ok.md"), "# Fine\n").unwrap();
    fs::write(dir.path().join("huge.md"), "x".repeat(9 * 1024 * 1024)).unwrap();
    fs::write(dir.path().join("binary.md"), [0u8, 159, 146, 150, 0u8, 255]).unwrap();

    let mut service = open(dir.path());
    let report = service.ingest(true, false).unwrap();
    assert_eq!(report.indexed, 1, "{report:?}");
    assert!(
        report.errors.iter().any(|error| error.contains("huge.md")),
        "the oversized note must be reported: {report:?}"
    );
    assert!(
        report
            .errors
            .iter()
            .any(|error| error.contains("binary.md")),
        "the binary note must be reported: {report:?}"
    );
    assert_eq!(report.claims, 0, "{report:?}");

    let diagnostics = service.dispatch("memory_diagnostics", json!({})).unwrap();
    assert_eq!(diagnostics["tables"]["documents"], 1, "{diagnostics}");
    let check = service
        .dispatch("memory_integrity_check", json!({}))
        .unwrap();
    assert_eq!(check["ok"], true, "{check}");
}

#[test]
fn claim_input_bounds_and_no_host_paths_in_results() {
    let dir = TempDir::new().unwrap();
    let mut service = open(dir.path());
    service.ingest(true, false).unwrap();

    let long_subject = "a".repeat(5000);
    let error = service
        .dispatch(
            "memory_retain",
            json!({
                "subject": long_subject,
                "predicate": "records",
                "object": "value",
            }),
        )
        .unwrap_err();
    assert!(
        error.to_string().contains("subject"),
        "oversized subjects must be rejected: {error}"
    );

    let error = service
        .dispatch(
            "memory_retain",
            json!({
                "subject": "bad\u{0}subject",
                "predicate": "records",
                "object": "value",
            }),
        )
        .unwrap_err();
    assert!(
        error.to_string().contains("control"),
        "control characters must be rejected: {error}"
    );

    let retained = service
        .dispatch(
            "memory_retain",
            json!({
                "subject": "Alice",
                "predicate": "records",
                "object": "value",
                "note": "evidence",
            }),
        )
        .unwrap();
    assert!(
        retained.get("absolute_path").is_none(),
        "tool output must not expose host paths: {retained}"
    );
    assert!(
        !retained["note"]
            .as_str()
            .unwrap_or_default()
            .starts_with('/'),
        "the note reference must stay vault-relative: {retained}"
    );
}
