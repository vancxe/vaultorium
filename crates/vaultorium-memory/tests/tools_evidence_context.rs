//! Behavioural tests for the evidence-integrity and context-delivery tools.

use std::collections::BTreeSet;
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

fn topic_summary(service: &mut MemoryService, query: &str) -> String {
    let plan = service
        .dispatch(
            "memory_context_plan",
            json!({"query": query, "budget": 4000}),
        )
        .unwrap();
    plan["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["level"] == "topic_summary")
        .unwrap_or_else(|| panic!("no topic summary in plan: {plan}"))["id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn verify_evidence_reports_citation_state() {
    let dir = TempDir::new().unwrap();
    write_note(dir.path(), "a.md", &[("Alice", "uses", "Rust")]);
    let mut service = open(dir.path());
    service.ingest(true, false).unwrap();
    let claim = claim_id(&mut service, "Rust");

    let verified = service
        .dispatch("memory_verify_evidence", json!({"claim_id": claim}))
        .unwrap();
    assert_eq!(verified["total"], 1, "{verified}");
    let item = &verified["items"][0];
    assert_eq!(item["excerpt_found"], true, "{verified}");
    assert_eq!(item["citation_lines_match"], true, "{verified}");
    assert_eq!(item["source_hash_matches"], true, "{verified}");
    assert_eq!(item["status"], "valid", "{verified}");
    assert_eq!(verified["source_changed"], 0, "{verified}");
    assert_eq!(verified["excerpt_missing"], 0, "{verified}");
    assert_eq!(verified["citation_mismatch"], 0, "{verified}");

    write_note(dir.path(), "a.md", &[("Alice", "uses", "Python")]);
    let stale = service
        .dispatch("memory_verify_evidence", json!({"claim_id": claim}))
        .unwrap();
    let item = &stale["items"][0];
    assert_eq!(item["source_hash_matches"], false, "{stale}");
    assert_eq!(item["excerpt_found"], false, "{stale}");
    assert_eq!(item["status"], "stale", "{stale}");
    assert_eq!(stale["source_changed"], 1, "{stale}");
    assert_eq!(stale["excerpt_missing"], 1, "{stale}");
}

#[test]
fn verify_evidence_detects_and_repairs_line_shift() {
    let dir = TempDir::new().unwrap();
    write_note(dir.path(), "a.md", &[("Alice", "uses", "Rust")]);
    let mut service = open(dir.path());
    service.ingest(true, false).unwrap();
    let claim = claim_id(&mut service, "Rust");

    let shifted = note_body(&[("Alice", "uses", "Rust")])
        .replace("vaultorium:\n", "vaultorium:\n  # shifted\n");
    fs::write(dir.path().join("a.md"), shifted).unwrap();

    let verified = service
        .dispatch("memory_verify_evidence", json!({"claim_id": claim}))
        .unwrap();
    let item = &verified["items"][0];
    assert_eq!(item["source_hash_matches"], false, "{verified}");
    assert_eq!(item["excerpt_found"], true, "{verified}");
    assert_eq!(item["citation_lines_match"], false, "{verified}");

    let ingested = service
        .dispatch("memory_source_ingest", json!({"path": "a.md"}))
        .unwrap();
    assert_eq!(ingested["changed"], true, "{ingested}");
    let repaired = service
        .dispatch("memory_verify_evidence", json!({"claim_id": claim}))
        .unwrap();
    assert!(
        repaired["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| { item["status"] == "valid" && item["citation_lines_match"] == true }),
        "{repaired}"
    );
}

#[test]
fn trace_reaches_evidence_and_dependents() {
    let dir = TempDir::new().unwrap();
    write_note(
        dir.path(),
        "a.md",
        &[("Alice", "uses", "Rust"), ("Rust", "powers", "Vaultorium")],
    );
    let mut service = open(dir.path());
    service.ingest(true, false).unwrap();
    service.dispatch("memory_consolidate", json!({})).unwrap();
    let claim = claim_id(&mut service, "Rust");

    let traced = service
        .dispatch("memory_trace", json!({"claim_id": claim}))
        .unwrap();
    assert_eq!(traced["root"]["kind"], "claim", "{traced}");
    assert!(
        !traced["assertions"].as_array().unwrap().is_empty(),
        "{traced}"
    );
    assert!(
        !traced["dependents"].as_array().unwrap().is_empty(),
        "{traced}"
    );
    assert!(
        !traced["evidence"].as_array().unwrap().is_empty(),
        "{traced}"
    );
    assert!(
        traced["evidence"][0]["excerpt_hash"]
            .as_str()
            .unwrap()
            .len()
            >= 32,
        "{traced}"
    );

    let summary_id = topic_summary(&mut service, "Alice");
    let traced = service
        .dispatch("memory_trace", json!({"summary_id": summary_id}))
        .unwrap();
    assert_eq!(traced["root"]["kind"], "summary", "{traced}");
    assert!(!traced["nodes"].as_array().unwrap().is_empty(), "{traced}");
    assert!(!traced["claims"].as_array().unwrap().is_empty(), "{traced}");
    assert!(
        !traced["evidence"].as_array().unwrap().is_empty(),
        "{traced}"
    );
    let evidence = &traced["evidence"][0];
    assert!(
        evidence["excerpt_hash"].as_str().unwrap().len() >= 32,
        "{traced}"
    );
    assert!(
        evidence["path"].as_str().unwrap().ends_with("a.md"),
        "{traced}"
    );
}

#[test]
fn source_inspect_reports_history_and_revisions() {
    let dir = TempDir::new().unwrap();
    write_note(dir.path(), "a.md", &[("Alice", "uses", "Rust")]);
    let mut service = open(dir.path());
    service.ingest(true, false).unwrap();
    fs::rename(dir.path().join("a.md"), dir.path().join("b.md")).unwrap();
    service.ingest(false, false).unwrap();
    fs::write(
        dir.path().join("b.md"),
        note_body(&[("Alice", "uses", "Rust"), ("Bob", "uses", "Python")]),
    )
    .unwrap();
    service.ingest(false, false).unwrap();

    let inspected = service
        .dispatch("memory_source_inspect", json!({"path": "b.md"}))
        .unwrap();
    assert_eq!(inspected["document"]["path"], "b.md", "{inspected}");
    assert!(
        inspected["document"]["revision"].as_i64().unwrap() >= 2,
        "{inspected}"
    );
    assert!(
        inspected["path_history"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["path"] == "a.md"),
        "{inspected}"
    );
    assert!(
        inspected["revisions"].as_array().unwrap().len() >= 2,
        "{inspected}"
    );
    assert_eq!(inspected["source"]["hash_matches"], true, "{inspected}");
    assert!(
        inspected["assertion_counts"]["active"].as_i64().unwrap() >= 2,
        "{inspected}"
    );
    assert!(
        inspected["evidence_counts"]["valid"].as_i64().unwrap() >= 1,
        "{inspected}"
    );

    let document_id = inspected["document"]["document_id"].as_str().unwrap();
    let by_id = service
        .dispatch("memory_source_inspect", json!({"document_id": document_id}))
        .unwrap();
    assert_eq!(by_id["document"]["path"], "b.md", "{by_id}");
}

#[test]
fn source_ingest_is_bounded_and_idempotent() {
    let dir = TempDir::new().unwrap();
    write_note(dir.path(), "a.md", &[("Alice", "uses", "Rust")]);
    let mut service = open(dir.path());

    let first = service
        .dispatch("memory_source_ingest", json!({"path": "a.md"}))
        .unwrap();
    assert_eq!(first["changed"], true, "{first}");
    assert_eq!(first["reindexed"], true, "{first}");
    assert!(first["active_assertions"].as_i64().unwrap() >= 1, "{first}");

    let second = service
        .dispatch("memory_source_ingest", json!({"path": "a.md"}))
        .unwrap();
    assert_eq!(second["changed"], false, "{second}");
    assert_eq!(second["reindexed"], false, "{second}");
    assert_eq!(second["document_id"], first["document_id"], "{second}");

    for bad in [
        "../escape.md",
        "/etc/passwd",
        "missing.md",
        "nested/../../escape.md",
    ] {
        assert!(
            service
                .dispatch("memory_source_ingest", json!({"path": bad}))
                .is_err(),
            "{bad} was accepted"
        );
    }

    let forced = service
        .dispatch(
            "memory_source_ingest",
            json!({"path": "a.md", "force": true}),
        )
        .unwrap();
    assert_eq!(forced["forced"], true, "{forced}");
    assert_eq!(forced["document_id"], first["document_id"], "{forced}");
    assert!(
        forced["revision"].as_i64().unwrap() > first["revision"].as_i64().unwrap(),
        "{forced}"
    );
}

#[test]
fn context_plan_and_continue_walk_the_budget() {
    let dir = TempDir::new().unwrap();
    write_note(
        dir.path(),
        "a.md",
        &[
            ("Alice", "uses", "Rust"),
            ("Bob", "uses", "Python"),
            ("Carol", "uses", "Go"),
            ("Dave", "uses", "Java"),
            ("Erin", "uses", "Haskell"),
            ("Frank", "uses", "Elixir"),
        ],
    );
    let mut service = open(dir.path());
    service.ingest(true, false).unwrap();

    let plan = service
        .dispatch(
            "memory_context_plan",
            json!({"query": "uses", "budget": 100000, "limit": 2}),
        )
        .unwrap();
    assert!(plan["planned_tokens"].as_u64().unwrap() <= 100000, "{plan}");
    let items = plan["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{plan}");
    assert_eq!(plan["truncated"], true, "{plan}");
    assert!(
        items
            .iter()
            .all(|item| item["tokens"].as_u64().unwrap() >= 1),
        "{plan}"
    );
    let total = plan["item_count"].as_u64().unwrap() as usize;
    assert!(total >= 3, "{plan}");

    let mut seen: Vec<String> = items
        .iter()
        .map(|item| item["id"].as_str().unwrap().to_string())
        .collect();
    let first_cursor = plan["cursor"].as_str().unwrap().to_string();
    let mut next = Some(first_cursor.clone());
    let mut pages = 0;
    while let Some(cursor) = next {
        let page = service
            .dispatch(
                "memory_context_continue",
                json!({"cursor": cursor, "limit": 2}),
            )
            .unwrap();
        assert_eq!(page["stale_cursor"], false, "{page}");
        for item in page["items"].as_array().unwrap() {
            seen.push(item["id"].as_str().unwrap().to_string());
        }
        pages += 1;
        assert!(pages < 10, "cursor loop did not terminate");
        next = page["next_cursor"].as_str().map(str::to_string);
    }
    assert!(pages >= 2, "expected multiple pages, got {pages}");
    assert_eq!(seen.len(), total, "{plan}");
    let unique: BTreeSet<&String> = seen.iter().collect();
    assert_eq!(
        unique.len(),
        seen.len(),
        "duplicate ids across pages: {seen:?}"
    );

    assert!(
        service
            .dispatch("memory_context_continue", json!({"cursor": "not-a-cursor"}))
            .is_err()
    );

    retained_claim(
        &mut service,
        json!({"subject": "Eve", "predicate": "uses", "object": "Haskell"}),
    );
    let stale = service
        .dispatch(
            "memory_context_continue",
            json!({"cursor": first_cursor, "limit": 2}),
        )
        .unwrap();
    assert_eq!(stale["stale_cursor"], true, "{stale}");
}

#[test]
fn context_expand_reaches_evidence_within_budget() {
    let dir = TempDir::new().unwrap();
    write_note(
        dir.path(),
        "a.md",
        &[("Alice", "uses", "Rust"), ("Rust", "powers", "Vaultorium")],
    );
    let mut service = open(dir.path());
    service.ingest(true, false).unwrap();
    service.dispatch("memory_consolidate", json!({})).unwrap();
    let summary_id = topic_summary(&mut service, "Alice");

    let expanded = service
        .dispatch(
            "memory_context_expand",
            json!({"summary_id": summary_id, "budget": 4000, "limit": 50}),
        )
        .unwrap();
    assert!(expanded["tokens"].as_u64().unwrap() <= 4000, "{expanded}");
    let kinds: Vec<String> = expanded["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|node| node["kind"].as_str().unwrap().to_string())
        .collect();
    assert!(kinds.contains(&"topic".to_string()), "{expanded}");
    assert!(kinds.contains(&"cluster".to_string()), "{expanded}");
    assert!(
        !expanded["claims"].as_array().unwrap().is_empty(),
        "{expanded}"
    );
    assert!(
        !expanded["evidence"].as_array().unwrap().is_empty(),
        "{expanded}"
    );
    assert!(
        expanded["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["excerpt_hash"].as_str().unwrap().len() >= 32),
        "{expanded}"
    );

    let tiny = service
        .dispatch(
            "memory_context_expand",
            json!({"summary_id": summary_id, "budget": 5}),
        )
        .unwrap();
    assert!(tiny["tokens"].as_u64().unwrap() <= 5, "{tiny}");
    assert!(!tiny["omitted"].as_array().unwrap().is_empty(), "{tiny}");

    let claim = claim_id(&mut service, "Rust");
    let by_claim = service
        .dispatch(
            "memory_context_expand",
            json!({"claim_id": claim, "budget": 1000}),
        )
        .unwrap();
    assert_eq!(by_claim["root"]["kind"], "claim", "{by_claim}");
    assert!(
        !by_claim["evidence"].as_array().unwrap().is_empty(),
        "{by_claim}"
    );
}

#[test]
fn context_compare_reports_overlap_and_coverage() {
    let dir = TempDir::new().unwrap();
    write_note(
        dir.path(),
        "a.md",
        &[
            ("Alice", "uses", "Rust"),
            ("Bob", "uses", "Python"),
            ("Carol", "uses", "Go"),
            ("Dave", "uses", "Java"),
            ("Erin", "uses", "Haskell"),
            ("Frank", "uses", "Elixir"),
        ],
    );
    let mut service = open(dir.path());
    service.ingest(true, false).unwrap();

    let compared = service
        .dispatch(
            "memory_context_compare",
            json!({"query_a": "uses", "budget_a": 50, "budget_b": 100000}),
        )
        .unwrap();
    let a_items = compared["a"]["items"].as_u64().unwrap();
    let b_items = compared["b"]["items"].as_u64().unwrap();
    assert!(b_items > a_items, "{compared}");
    assert!(
        compared["a"]["tokens"].as_u64().unwrap() <= 50,
        "{compared}"
    );
    assert_eq!(compared["b"]["evidence_coverage"], 1.0, "{compared}");
    assert!(
        compared["shared"].as_array().unwrap().len() as u64 <= a_items,
        "{compared}"
    );
    assert!(
        !compared["only_b"].as_array().unwrap().is_empty(),
        "{compared}"
    );
    assert_eq!(
        compared["token_delta"].as_i64().unwrap(),
        compared["b"]["tokens"].as_i64().unwrap() - compared["a"]["tokens"].as_i64().unwrap(),
        "{compared}"
    );
}
