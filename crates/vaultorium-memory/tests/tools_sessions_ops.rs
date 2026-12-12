//! Behavioural tests for session workflows and engine operations.

use std::fs;
use std::path::Path;
use std::sync::Arc;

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

fn note_body(claims: &[(&str, &str, &str)]) -> String {
    let mut body = String::from("---\nvaultorium:\n  claims:\n");
    for (subject, predicate, object) in claims {
        body.push_str(&format!(
            "    - subject: {subject}\n      predicate: {predicate}\n      object: {object}\n"
        ));
    }
    body.push_str("---\n\n# Note\n");
    body
}

fn write_note(dir: &Path, name: &str, claims: &[(&str, &str, &str)]) {
    fs::write(dir.join(name), note_body(claims)).unwrap();
}

#[test]
fn session_open_checkpoint_resume_close_flow() {
    let dir = TempDir::new().unwrap();
    write_note(dir.path(), "a.md", &[("Alice", "uses", "Rust")]);
    let mut service = open(dir.path());
    service.ingest(true, false).unwrap();

    let opened = service
        .dispatch(
            "memory_session_open",
            json!({"actor": "tester", "title": "cycle", "query": "Rust", "budget": 1000}),
        )
        .unwrap();
    let session_id = opened["session_id"].as_str().unwrap().to_string();
    assert!(session_id.starts_with("ses_"), "{opened}");
    assert_eq!(opened["status"], "open", "{opened}");
    assert_eq!(opened["actor"], "tester", "{opened}");
    assert_eq!(opened["context"]["budget"], 1000, "{opened}");
    assert!(
        !opened["context"]["items"].as_array().unwrap().is_empty(),
        "{opened}"
    );

    let checkpoint = service
        .dispatch(
            "memory_checkpoint",
            json!({
                "session_id": session_id,
                "summary": "Decided to keep the router thin.",
                "claims": [{
                    "subject": "Vaultorium",
                    "predicate": "keeps",
                    "object": "thin router",
                }],
                "labels": ["architecture"],
            }),
        )
        .unwrap();
    let checkpoint_id = checkpoint["checkpoint_id"].as_str().unwrap().to_string();
    assert!(checkpoint_id.starts_with("ckpt_"), "{checkpoint}");
    assert!(
        checkpoint["note_path"]
            .as_str()
            .unwrap()
            .contains("sessions/"),
        "{checkpoint}"
    );
    assert!(checkpoint["document_id"].is_string(), "{checkpoint}");
    let written = checkpoint["written_claims"].as_array().unwrap();
    assert_eq!(written.len(), 1, "{checkpoint}");
    assert!(
        checkpoint["ingest"]["claims"].as_i64().unwrap() >= 1,
        "{checkpoint}"
    );

    let search = service
        .dispatch("memory_search", json!({"query": "thin router"}))
        .unwrap();
    assert!(
        search["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| hit["claim"]["claim_id"] == written[0]),
        "{search}"
    );

    let resumed = service
        .dispatch(
            "memory_session_resume",
            json!({"session_id": session_id, "query": "Rust"}),
        )
        .unwrap();
    assert_eq!(resumed["session"]["status"], "open", "{resumed}");
    assert_eq!(
        resumed["checkpoints"].as_array().unwrap().len(),
        1,
        "{resumed}"
    );
    assert_eq!(
        resumed["checkpoints"][0]["checkpoint_id"], checkpoint_id,
        "{resumed}"
    );
    assert_eq!(
        resumed["checkpoints"][0]["summary"], "Decided to keep the router thin.",
        "{resumed}"
    );
    assert!(
        !resumed["claims"].as_array().unwrap().is_empty(),
        "{resumed}"
    );
    assert!(
        !resumed["evidence"].as_array().unwrap().is_empty(),
        "{resumed}"
    );
    assert!(
        !resumed["context"]["items"].as_array().unwrap().is_empty(),
        "{resumed}"
    );
    assert_eq!(resumed["warnings"]["stale_evidence"], 0, "{resumed}");

    let closed = service
        .dispatch("memory_session_close", json!({"session_id": session_id}))
        .unwrap();
    assert_eq!(closed["status"], "closed", "{closed}");
    assert_eq!(closed["retained"], 0, "{closed}");
    assert_eq!(closed["checkpoints"], 1, "{closed}");
    assert!(
        closed["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["claim_id"] == written[0]),
        "{closed}"
    );
    assert!(closed["candidate_count"].as_u64().unwrap() >= 1, "{closed}");

    assert!(
        service
            .dispatch("memory_session_close", json!({"session_id": session_id}))
            .is_err(),
        "closing twice must conflict"
    );
    assert!(
        service
            .dispatch(
                "memory_checkpoint",
                json!({"session_id": session_id, "summary": "late"})
            )
            .is_err(),
        "checkpointing a closed session must fail"
    );
    assert!(
        service
            .dispatch(
                "memory_session_resume",
                json!({"session_id": "ses_missing"})
            )
            .is_err()
    );
}

#[test]
fn checkpoint_rejects_invalid_input_without_writing() {
    let dir = TempDir::new().unwrap();
    let mut service = open(dir.path());
    let opened = service
        .dispatch("memory_session_open", json!({"actor": "tester"}))
        .unwrap();
    let session_id = opened["session_id"].as_str().unwrap().to_string();

    assert!(
        service
            .dispatch(
                "memory_checkpoint",
                json!({"session_id": "ses_missing", "summary": "x"})
            )
            .is_err()
    );
    assert!(
        service
            .dispatch(
                "memory_checkpoint",
                json!({"session_id": session_id, "summary": "   "})
            )
            .is_err()
    );
    assert!(
        service
            .dispatch(
                "memory_checkpoint",
                json!({
                    "session_id": session_id,
                    "summary": "both object and literal",
                    "claims": [{"subject": "a", "predicate": "b", "object": "c", "literal": "d"}],
                })
            )
            .is_err()
    );
    assert!(
        service
            .dispatch(
                "memory_checkpoint",
                json!({
                    "session_id": session_id,
                    "summary": "unknown link",
                    "claim_ids": ["claim_missing"],
                })
            )
            .is_err()
    );
    let oversized: Vec<serde_json::Value> = (0..101)
        .map(|index| json!({"subject": format!("s{index}"), "predicate": "p", "object": "o"}))
        .collect();
    assert!(
        service
            .dispatch(
                "memory_checkpoint",
                json!({"session_id": session_id, "summary": "too many", "claims": oversized})
            )
            .is_err()
    );
    assert!(
        service
            .dispatch(
                "memory_checkpoint",
                json!({"session_id": session_id, "summary": "x".repeat(8001)})
            )
            .is_err()
    );

    let store = dir.path().join(".vaultorium/memories");
    let written = fs::read_dir(&store).map(|dir| dir.count()).unwrap_or(0);
    assert_eq!(
        written, 0,
        "rejected checkpoints must not leave notes behind"
    );
    let checkpoints = service
        .dispatch("memory_session_resume", json!({"session_id": session_id}))
        .unwrap();
    assert!(checkpoints["checkpoints"].as_array().unwrap().is_empty());
}

#[test]
fn integrity_check_reports_ok_and_finds_problems() {
    let dir = TempDir::new().unwrap();
    write_note(dir.path(), "a.md", &[("Alice", "uses", "Rust")]);
    let mut service = open(dir.path());
    service.ingest(true, false).unwrap();
    service.dispatch("memory_consolidate", json!({})).unwrap();

    let check = service
        .dispatch("memory_integrity_check", json!({}))
        .unwrap();
    assert_eq!(check["ok"], true, "{check}");
    assert_eq!(check["integrity_check"], "ok", "{check}");
    assert!(
        check["foreign_key_violations"]
            .as_array()
            .unwrap()
            .is_empty(),
        "{check}"
    );
    assert_eq!(check["missing_files"]["count"], 0, "{check}");
    assert_eq!(check["checks"]["fts_rows_without_index"], 0, "{check}");
    assert_eq!(check["checks"]["fts_index_without_rows"], 0, "{check}");
    assert_eq!(check["checks"]["stale_evidence"], 0, "{check}");

    write_note(dir.path(), "a.md", &[("Alice", "uses", "Python")]);
    service
        .dispatch("memory_verify_evidence", json!({}))
        .unwrap();
    let check = service
        .dispatch("memory_integrity_check", json!({}))
        .unwrap();
    assert_eq!(check["ok"], true, "{check}");
    assert!(
        check["checks"]["stale_evidence"].as_i64().unwrap() >= 1,
        "{check}"
    );

    fs::remove_file(dir.path().join("a.md")).unwrap();
    let check = service
        .dispatch("memory_integrity_check", json!({}))
        .unwrap();
    assert_eq!(check["ok"], false, "{check}");
    assert_eq!(check["missing_files"]["count"], 1, "{check}");
    assert_eq!(
        check["missing_files"]["items"][0]["path"], "a.md",
        "{check}"
    );
}

#[test]
fn diagnostics_reports_storage_state() {
    let dir = TempDir::new().unwrap();
    write_note(dir.path(), "a.md", &[("Alice", "uses", "Rust")]);
    let mut service = open(dir.path());
    service.ingest(true, false).unwrap();
    service
        .dispatch("memory_session_open", json!({"actor": "tester"}))
        .unwrap();

    let diagnostics = service.dispatch("memory_diagnostics", json!({})).unwrap();
    assert_eq!(diagnostics["protocol_version"], 1, "{diagnostics}");
    assert!(
        diagnostics["schema_version"].as_i64().unwrap() >= 3,
        "{diagnostics}"
    );
    assert!(
        diagnostics["database"]
            .as_str()
            .unwrap()
            .ends_with("memory.sqlite3"),
        "{diagnostics}"
    );
    assert!(
        diagnostics["database_bytes"].as_u64().unwrap() > 0,
        "{diagnostics}"
    );
    assert_eq!(diagnostics["journal_mode"], "wal", "{diagnostics}");
    assert!(diagnostics["fts5"].as_bool().unwrap(), "{diagnostics}");
    assert!(
        diagnostics["integrity_ok"].as_bool().unwrap(),
        "{diagnostics}"
    );
    assert!(
        diagnostics["logical_hash"].as_str().unwrap().len() >= 32,
        "{diagnostics}"
    );
    assert!(diagnostics["last_ingest_at"].is_string(), "{diagnostics}");
    assert!(
        diagnostics["tables"]["documents"].as_i64().unwrap() >= 1,
        "{diagnostics}"
    );
    assert!(
        diagnostics["tables"]["sessions"].as_i64().unwrap() >= 1,
        "{diagnostics}"
    );
    assert_eq!(diagnostics["sessions_open"], 1, "{diagnostics}");
    assert!(
        diagnostics["page_size"].as_i64().unwrap() > 0,
        "{diagnostics}"
    );
}

#[test]
fn maintenance_runs_bounded_operations() {
    let dir = TempDir::new().unwrap();
    write_note(dir.path(), "a.md", &[("Alice", "uses", "Rust")]);
    let mut service = open(dir.path());
    service.ingest(true, false).unwrap();
    service.dispatch("memory_consolidate", json!({})).unwrap();

    let before = service.dispatch("memory_diagnostics", json!({})).unwrap();
    let dry = service
        .dispatch(
            "memory_maintenance",
            json!({"dry_run": true, "vacuum": true, "fts_rebuild": true, "prune_events": true}),
        )
        .unwrap();
    assert_eq!(dry["dry_run"], true, "{dry}");
    assert_eq!(dry["ran"][0], "dry_run", "{dry}");
    let after_dry = service.dispatch("memory_diagnostics", json!({})).unwrap();
    assert_eq!(
        before["tables"]["events"], after_dry["tables"]["events"],
        "dry run must not change state"
    );

    let ran = service
        .dispatch(
            "memory_maintenance",
            json!({
                "fts_rebuild": true,
                "prune_events": true,
                "event_retention_days": 3650,
                "vacuum": true,
            }),
        )
        .unwrap();
    let steps: Vec<&str> = ran["ran"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|step| step.as_str())
        .collect();
    assert!(steps.contains(&"revalidate"), "{ran}");
    assert!(
        steps.iter().any(|step| step.starts_with("fts_rebuild(")),
        "{ran}"
    );
    assert!(
        steps.iter().any(|step| step.starts_with("prune_events(")),
        "{ran}"
    );
    assert!(steps.contains(&"analyze"), "{ran}");
    assert!(steps.contains(&"vacuum"), "{ran}");
    assert!(steps.contains(&"wal_checkpoint"), "{ran}");
    assert_eq!(ran["prunable_events"], 0, "{ran}");
    assert!(ran["duration_ms"].is_u64(), "{ran}");

    let search = service
        .dispatch("memory_search", json!({"query": "Rust"}))
        .unwrap();
    assert!(
        !search["hits"].as_array().unwrap().is_empty(),
        "search must still work after the full-text rebuild: {search}"
    );
    let check = service
        .dispatch("memory_integrity_check", json!({}))
        .unwrap();
    assert_eq!(check["ok"], true, "{check}");
    assert_eq!(check["checks"]["fts_index_without_rows"], 0, "{check}");
    assert_eq!(check["checks"]["fts_rows_without_index"], 0, "{check}");
}
