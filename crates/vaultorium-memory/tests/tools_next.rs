//! Behavioural tests for the knowledge, validation, batch, and graph tools.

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

fn write_note(dir: &Path, name: &str, claims: &[(&str, &str, &str)]) {
    let mut body = String::from("---\nvaultorium:\n  claims:\n");
    for (subject, predicate, object) in claims {
        body.push_str(&format!(
            "    - subject: {subject}\n      predicate: {predicate}\n      object: {object}\n"
        ));
    }
    body.push_str("---\n\n# Note\n");
    fs::write(dir.join(name), body).unwrap();
}

fn claim_id(service: &mut MemoryService, query: &str) -> String {
    let search = service
        .dispatch("memory_search", json!({"query": query}))
        .unwrap();
    search["hits"][0]["claim"]["claim_id"]
        .as_str()
        .unwrap()
        .to_string()
}

fn retained_claim(service: &mut MemoryService, args: serde_json::Value) -> String {
    let retained = service.dispatch("memory_retain", args).unwrap();
    retained["claim_id"].as_str().unwrap().to_string()
}

#[test]
fn inspect_returns_assertions_summaries_and_events() {
    let dir = TempDir::new().unwrap();
    write_note(dir.path(), "a.md", &[("Alice", "uses", "Rust")]);
    let mut service = open(dir.path());
    service.ingest(true, false).unwrap();
    service.dispatch("memory_consolidate", json!({})).unwrap();
    let claim = claim_id(&mut service, "Rust");
    let inspected = service
        .dispatch("memory_inspect", json!({"claim_id": claim}))
        .unwrap();
    assert_eq!(inspected["claim"]["subject"], "Alice", "{inspected}");
    assert_eq!(inspected["claim"]["object"], "Rust", "{inspected}");
    assert!(
        !inspected["assertions"].as_array().unwrap().is_empty(),
        "{inspected}"
    );
    assert!(
        !inspected["summaries"].as_array().unwrap().is_empty(),
        "{inspected}"
    );
    assert!(inspected["contradictions"].is_array(), "{inspected}");
    assert!(inspected["revisions"].is_array(), "{inspected}");
    assert!(inspected["events"].is_array(), "{inspected}");
}

#[test]
fn compare_classifies_identical_succession_and_distinct() {
    let dir = TempDir::new().unwrap();
    let mut service = open(dir.path());
    let binance = retained_claim(
        &mut service,
        json!({
            "subject": "Alice",
            "predicate": "uses",
            "object": "Binance",
            "valid_from": "2026-01-01T00:00:00Z",
            "valid_until": "2026-02-01T00:00:00Z"
        }),
    );
    let mexc = retained_claim(
        &mut service,
        json!({
            "subject": "Alice",
            "predicate": "uses",
            "object": "MEXC",
            "valid_from": "2026-03-01T00:00:00Z"
        }),
    );
    let python = retained_claim(
        &mut service,
        json!({"subject": "Bob", "predicate": "uses", "object": "Python"}),
    );

    let identical = service
        .dispatch(
            "memory_compare",
            json!({"claim_a": binance, "claim_b": binance}),
        )
        .unwrap();
    assert_eq!(
        identical["comparison"]["verdict"], "identical",
        "{identical}"
    );

    let succession = service
        .dispatch(
            "memory_compare",
            json!({"claim_a": binance, "claim_b": mexc}),
        )
        .unwrap();
    assert_eq!(
        succession["comparison"]["verdict"], "succession",
        "{succession}"
    );
    assert_eq!(
        succession["comparison"]["temporal_overlap"], false,
        "{succession}"
    );

    let distinct = service
        .dispatch(
            "memory_compare",
            json!({"claim_a": binance, "claim_b": python}),
        )
        .unwrap();
    assert_eq!(distinct["comparison"]["verdict"], "distinct", "{distinct}");
}

#[test]
fn validate_flags_retracted_claims() {
    let dir = TempDir::new().unwrap();
    write_note(dir.path(), "a.md", &[("Alice", "uses", "Rust")]);
    let mut service = open(dir.path());
    service.ingest(true, false).unwrap();
    let claim = claim_id(&mut service, "Rust");

    let before = service
        .dispatch("memory_validate", json!({"claim_ids": [claim]}))
        .unwrap();
    assert_eq!(before["ok"], true, "{before}");

    service
        .dispatch(
            "memory_forget",
            json!({"scope": "claim", "id": claim, "reason": "test"}),
        )
        .unwrap();

    let after = service
        .dispatch("memory_validate", json!({"claim_ids": [claim]}))
        .unwrap();
    assert_eq!(after["ok"], false, "{after}");
    let issues = after["items"][0]["issues"].as_array().unwrap();
    assert!(
        issues.iter().any(|issue| issue == "no active assertion"),
        "{after}"
    );
}

#[test]
fn batch_retain_is_all_or_nothing() {
    let dir = TempDir::new().unwrap();
    let mut service = open(dir.path());
    let store = dir.path().join(".vaultorium/memories");

    let valid = service
        .dispatch(
            "memory_batch_retain",
            json!({"claims": [
                {"subject": "agent", "predicate": "prefers", "object": "Rust"},
                {"subject": "agent", "predicate": "prefers", "object": "SQLite"},
                {"subject": "agent", "predicate": "avoids", "literal": "vendored blobs"}
            ]}),
        )
        .unwrap();
    assert_eq!(valid["count"], 3, "{valid}");
    let notes_after_valid = fs::read_dir(&store).unwrap().count();
    assert_eq!(notes_after_valid, 3, "expected three memory notes");

    let invalid = service.dispatch(
        "memory_batch_retain",
        json!({"claims": [
            {"subject": "agent", "predicate": "prefers", "object": "Go"},
            {"subject": "agent", "predicate": "prefers"}
        ]}),
    );
    assert!(invalid.is_err(), "invalid batch must fail: {invalid:?}");
    assert_eq!(
        fs::read_dir(&store).unwrap().count(),
        notes_after_valid,
        "failed batch must not leave notes behind"
    );

    let status = service.dispatch("memory_status", json!({})).unwrap();
    assert_eq!(status["claims"], 3, "{status}");
    let search = service
        .dispatch("memory_search", json!({"query": "vendored blobs"}))
        .unwrap();
    assert!(!search["hits"].as_array().unwrap().is_empty(), "{search}");
}

#[test]
fn graph_tools_traverse_entity_relations() {
    let dir = TempDir::new().unwrap();
    write_note(
        dir.path(),
        "a.md",
        &[
            ("Alice", "uses", "Rust"),
            ("Rust", "powers", "Vaultorium"),
            ("Bob", "uses", "Python"),
        ],
    );
    let mut service = open(dir.path());
    service.ingest(true, false).unwrap();

    let neighbors = service
        .dispatch("memory_graph_neighbors", json!({"entity": "Alice"}))
        .unwrap();
    assert_eq!(neighbors["count"], 1, "{neighbors}");
    assert_eq!(neighbors["edges"][0]["entity"], "Rust", "{neighbors}");

    let path = service
        .dispatch(
            "memory_graph_path",
            json!({"from": "Alice", "to": "Vaultorium", "max_depth": 3}),
        )
        .unwrap();
    assert_eq!(path["found"], true, "{path}");
    assert_eq!(path["hops"], 2, "{path}");

    let explore = service
        .dispatch(
            "memory_graph_explore",
            json!({"entity": "Rust", "depth": 1}),
        )
        .unwrap();
    assert!(explore["nodes"].as_array().unwrap().len() >= 3, "{explore}");

    let impact = service
        .dispatch("memory_impact", json!({"scope": "entity", "id": "Rust"}))
        .unwrap();
    assert!(impact["claims"].as_array().unwrap().len() >= 2, "{impact}");
}

#[test]
fn impact_for_document_lists_claims_and_summaries() {
    let dir = TempDir::new().unwrap();
    write_note(dir.path(), "a.md", &[("Alice", "uses", "Rust")]);
    let mut service = open(dir.path());
    service.ingest(true, false).unwrap();
    service.dispatch("memory_consolidate", json!({})).unwrap();

    let impact = service
        .dispatch("memory_impact", json!({"scope": "document", "id": "a.md"}))
        .unwrap();
    assert!(!impact["claims"].as_array().unwrap().is_empty(), "{impact}");
    assert!(
        !impact["summaries"].as_array().unwrap().is_empty(),
        "{impact}"
    );
    assert_eq!(impact["counts"]["stale_evidence"], 0, "{impact}");
}
