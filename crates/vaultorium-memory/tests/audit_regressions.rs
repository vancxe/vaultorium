//! Regressions for defects found in the 0.3.0 hardening audit.

use std::path::Path;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use tempfile::TempDir;
use vaultorium_memory::{FixedClock, MemoryConfig, MemoryService};

fn open(dir: &Path) -> MemoryService {
    let at: DateTime<Utc> = "2026-12-01T00:00:00Z".parse().unwrap();
    MemoryService::open(
        dir,
        Arc::new(FixedClock(at)),
        MemoryConfig {
            auto_index: false,
            ..MemoryConfig::default()
        },
    )
    .unwrap()
}

fn retain(service: &mut MemoryService, predicate: &str, qualifiers: Value) -> String {
    let result = service
        .dispatch(
            "memory_retain",
            json!({
                "subject": "Audit",
                "predicate": predicate,
                "literal": "value",
                "qualifiers": qualifiers,
            }),
        )
        .unwrap();
    result["claim_id"].as_str().unwrap().to_string()
}

#[test]
fn invalid_valid_until_is_refused_before_writing() {
    let dir = TempDir::new().unwrap();
    let mut service = open(dir.path());
    let error = service
        .dispatch(
            "memory_retain",
            json!({
                "subject": "Bob",
                "predicate": "uses",
                "object": "Redis",
                "valid_until": "not-a-date",
            }),
        )
        .unwrap_err();
    assert!(format!("{error}").contains("invalid"), "{error}");
    let notes = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".md"))
        .count();
    assert_eq!(notes, 0, "a refused claim must not leave a note");
}

#[test]
fn padded_qualifiers_keep_the_returned_id_resolvable() {
    let dir = TempDir::new().unwrap();
    let mut service = open(dir.path());
    let claim = retain(&mut service, "uses", json!({"scope": " core "}));
    service
        .dispatch("memory_inspect", json!({"claim_id": claim}))
        .unwrap();
    let scopes = service.dispatch("memory_scopes", json!({})).unwrap();
    assert_eq!(scopes["scopes"][0]["scope"], "core", "{scopes}");
}

#[test]
fn scopes_count_only_active_claims() {
    let dir = TempDir::new().unwrap();
    let mut service = open(dir.path());
    let kept = retain(&mut service, "keeps", json!({"scope": "project"}));
    let dropped = retain(&mut service, "drops", json!({"scope": "project"}));
    service
        .dispatch(
            "memory_forget",
            json!({"scope": "claim", "id": dropped, "reason": "test"}),
        )
        .unwrap();
    let scopes = service.dispatch("memory_scopes", json!({})).unwrap();
    assert_eq!(scopes["total_claims"], 1, "{scopes}");
    assert_eq!(scopes["scopes"][0]["claims"], 1, "{scopes}");
    let _ = kept;
}

#[test]
fn checkpoints_in_one_second_stay_distinct() {
    let dir = TempDir::new().unwrap();
    let mut service = open(dir.path());
    let opened = service
        .dispatch(
            "memory_session_open",
            json!({"actor": "tester", "title": "audit", "query": "Audit", "budget": 500}),
        )
        .unwrap();
    let session = opened["session_id"].as_str().unwrap().to_string();
    let first = service
        .dispatch(
            "memory_checkpoint",
            json!({
                "session_id": session,
                "summary": "first checkpoint",
                "claims": [{"subject": "Audit", "predicate": "tracks", "object": "one"}],
            }),
        )
        .unwrap();
    let second = service
        .dispatch(
            "memory_checkpoint",
            json!({
                "session_id": session,
                "summary": "second checkpoint",
                "claims": [{"subject": "Audit", "predicate": "tracks", "object": "two"}],
            }),
        )
        .unwrap();
    assert_ne!(first["checkpoint_id"], second["checkpoint_id"], "{second}");
    assert_ne!(first["note_path"], second["note_path"], "{second}");
    for checkpoint in [&first, &second] {
        let path = dir.path().join(checkpoint["note_path"].as_str().unwrap());
        assert!(path.is_file(), "missing checkpoint note {}", path.display());
    }
}

#[test]
fn rebuild_force_preserves_sessions_and_checkpoints() {
    let dir = TempDir::new().unwrap();
    let mut service = open(dir.path());
    let opened = service
        .dispatch(
            "memory_session_open",
            json!({"actor": "tester", "title": "audit", "query": "Audit", "budget": 500}),
        )
        .unwrap();
    let session = opened["session_id"].as_str().unwrap().to_string();
    service
        .dispatch(
            "memory_checkpoint",
            json!({
                "session_id": session,
                "summary": "checkpoint before rebuild",
                "claims": [{"subject": "Audit", "predicate": "keeps", "object": "session"}],
            }),
        )
        .unwrap();
    service
        .dispatch("memory_rebuild", json!({"force": true}))
        .unwrap();
    service
        .dispatch("memory_session_resume", json!({"session_id": session}))
        .unwrap();
}
