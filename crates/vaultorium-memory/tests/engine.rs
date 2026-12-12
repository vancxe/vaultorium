use std::fs;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use tempfile::TempDir;
use vaultorium_memory::{FixedClock, MemoryConfig, MemoryService};

struct Vault {
    dir: TempDir,
}

impl Vault {
    fn new() -> Self {
        Self {
            dir: TempDir::new().unwrap(),
        }
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.dir.path().join(path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, text).unwrap();
    }

    fn service_at(&self, timestamp: &str) -> MemoryService {
        let clock: DateTime<Utc> = timestamp.parse::<DateTime<Utc>>().unwrap();
        MemoryService::open(
            self.dir.path(),
            Arc::new(FixedClock(clock)),
            MemoryConfig {
                auto_index: false,
                ..MemoryConfig::default()
            },
        )
        .unwrap()
    }

    fn service(&self) -> MemoryService {
        self.service_at("2026-12-01T00:00:00Z")
    }

    fn service_auto(&self) -> MemoryService {
        MemoryService::open(
            self.dir.path(),
            Arc::new(FixedClock("2026-12-01T00:00:00Z".parse().unwrap())),
            MemoryConfig::default(),
        )
        .unwrap()
    }
}

fn note(claim: &str) -> String {
    format!("---\nvaultorium:\n  claims:\n    - {claim}\n---\n\n# Note\n")
}

fn note_vaultorium(yaml: &str) -> String {
    format!("---\nvaultorium:\n{yaml}---\n\n# Note\n")
}

fn call(service: &mut MemoryService, op: &str, args: Value) -> Value {
    service.dispatch(op, args).unwrap()
}

fn hits(value: &Value) -> &[Value] {
    value["hits"].as_array().unwrap()
}

fn summary<'a>(snapshot: &'a Value, scope_key: &str) -> &'a Value {
    snapshot["summaries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|summary| summary["scope_key"] == scope_key)
        .unwrap()
}

#[test]
fn incremental_and_full_rebuild_are_logically_equal() {
    let vault = Vault::new();
    vault.write(
        "Projects/Vaultorium.md",
        &note("subject: user\n      predicate: builds\n      object: Vaultorium"),
    );
    vault.write(
        "Finance/Crypto.md",
        &note("subject: user\n      predicate: keeps\n      object: Tangem"),
    );
    let mut service = vault.service();
    service.ingest(false, false).unwrap();
    let incremental = service.engine().logical_hash().unwrap();
    service.ingest(false, true).unwrap();
    assert_eq!(incremental, service.engine().logical_hash().unwrap());
    service.ingest(false, false).unwrap();
    assert_eq!(incremental, service.engine().logical_hash().unwrap());
}

#[test]
fn full_rebuild_is_deterministic_across_vaults() {
    let one = Vault::new();
    let two = Vault::new();
    for vault in [&one, &two] {
        vault.write(
            "A.md",
            &note("subject: user\n      predicate: uses\n      object: Rust"),
        );
        vault.write(
            "B.md",
            &note("subject: user\n      predicate: uses\n      object: SQLite"),
        );
    }
    let mut first = one.service();
    let mut second = two.service();
    first.ingest(false, false).unwrap();
    second.ingest(false, false).unwrap();
    assert_eq!(
        first.engine().logical_hash().unwrap(),
        second.engine().logical_hash().unwrap()
    );
}

#[test]
fn valid_time_and_knowledge_time_are_distinct() {
    let vault = Vault::new();
    vault.write(
        "A.md",
        &note_vaultorium(
            "  claims:\n    - subject: user\n      predicate: uses\n      object: Binance\n      valid_from: 2026-01-01\n      valid_until: 2026-03-01\n",
        ),
    );
    let mut early = vault.service_at("2026-01-15T00:00:00Z");
    early.ingest(false, false).unwrap();

    vault.write(
        "B.md",
        &note_vaultorium(
            "  claims:\n    - subject: user\n      predicate: uses\n      object: MEXC\n      valid_from: 2026-03-01\n",
        ),
    );
    let mut late = vault.service_at("2026-04-01T00:00:00Z");
    late.ingest(false, false).unwrap();

    let mexc_before = call(
        &mut late,
        "memory_search",
        json!({"query": "MEXC", "as_of_knowledge": "2026-02-01", "status": "all"}),
    );
    assert!(
        hits(&mexc_before).is_empty(),
        "knowledge time leak: {mexc_before}"
    );

    let mexc_after = call(
        &mut late,
        "memory_search",
        json!({"query": "MEXC", "as_of_knowledge": "2026-05-01", "status": "all"}),
    );
    assert_eq!(hits(&mexc_after).len(), 1);

    let bnb_february = call(
        &mut late,
        "memory_search",
        json!({"query": "Binance", "as_of": "2026-02-01"}),
    );
    assert_eq!(hits(&bnb_february).len(), 1);
    let bnb_march = call(
        &mut late,
        "memory_search",
        json!({"query": "Binance", "as_of": "2026-03-15"}),
    );
    assert!(hits(&bnb_march).is_empty());
}

#[test]
fn rename_preserves_document_identity() {
    let vault = Vault::new();
    vault.write(
        "Old.md",
        &note("subject: user\n      predicate: uses\n      object: Rust"),
    );
    let mut service = vault.service();
    service.ingest(false, false).unwrap();
    let before = service.snapshot().unwrap();
    let id = before["documents"][0]["id"].as_str().unwrap().to_string();
    fs::rename(
        vault.dir.path().join("Old.md"),
        vault.dir.path().join("New.md"),
    )
    .unwrap();
    service.ingest(false, false).unwrap();
    let after = service.snapshot().unwrap();
    assert_eq!(after["documents"][0]["id"], id);
    assert_eq!(after["documents"][0]["path"], "New.md");
    assert_eq!(after["claims"].as_array().unwrap().len(), 1);
}

#[test]
fn editing_one_topic_does_not_invalidate_another() {
    let vault = Vault::new();
    vault.write(
        "Alpha.md",
        &note_vaultorium(
            "  claims:\n    - subject: user\n      predicate: uses\n      object: Rust\n      qualifiers:\n        topic: alpha\n",
        ),
    );
    vault.write(
        "Beta.md",
        &note_vaultorium(
            "  claims:\n    - subject: user\n      predicate: uses\n      object: SQLite\n      qualifiers:\n        topic: beta\n",
        ),
    );
    let mut service = vault.service();
    service.ingest(false, false).unwrap();
    let before = service.snapshot().unwrap();
    let beta_before = summary(&before, "beta")["dependency_hash"].clone();
    vault.write(
        "Alpha.md",
        &note_vaultorium(
            "  claims:\n    - subject: user\n      predicate: uses\n      object: Go\n      qualifiers:\n        topic: alpha\n",
        ),
    );
    service.ingest(false, false).unwrap();
    let after = service.snapshot().unwrap();
    assert_eq!(summary(&after, "beta")["dependency_hash"], beta_before);
    assert_ne!(
        summary(&after, "alpha")["dependency_hash"],
        summary(&before, "alpha")["dependency_hash"]
    );
}

#[test]
fn contradiction_respects_predicate_semantics_and_time() {
    let vault = Vault::new();
    vault.write(
        "Exchange.md",
        &note_vaultorium(
            "  predicates:\n    primary_exchange:\n      functional: true\n  claims:\n    - subject: user\n      predicate: primary_exchange\n      object: Binance\n      valid_from: 2026-01-01\n      valid_until: 2026-03-01\n    - subject: user\n      predicate: primary_exchange\n      object: MEXC\n      valid_from: 2026-02-01\n      valid_until: 2026-04-01\n    - subject: user\n      predicate: uses\n      object: Binance\n      valid_from: 2026-01-01\n    - subject: user\n      predicate: uses\n      object: MEXC\n      valid_from: 2026-01-01\n    - subject: user\n      predicate: home\n      object: Bali\n      valid_from: 2026-01-01\n      valid_until: 2026-02-01\n    - subject: user\n      predicate: home\n      object: Jakarta\n      valid_from: 2026-03-01\n",
        ),
    );
    let mut service = vault.service();
    service.ingest(false, false).unwrap();
    let found = call(
        &mut service,
        "memory_contradictions",
        json!({"status": "open"}),
    );
    assert_eq!(found["count"], 1, "{found}");
    let item = &found["items"][0];
    let objects = [
        item["a"]["object"].as_str().unwrap(),
        item["b"]["object"].as_str().unwrap(),
    ];
    assert!(objects.contains(&"Binance") && objects.contains(&"MEXC"));
}

#[test]
fn correction_supersedes_and_records_resolution() {
    let vault = Vault::new();
    vault.write(
        "Exchange.md",
        &note_vaultorium(
            "  predicates:\n    primary_exchange:\n      functional: true\n  claims:\n    - subject: user\n      predicate: primary_exchange\n      object: Binance\n      valid_from: 2026-01-01\n    - subject: user\n      predicate: primary_exchange\n      object: MEXC\n      valid_from: 2026-01-01\n",
        ),
    );
    let mut service = vault.service();
    service.ingest(false, false).unwrap();
    let search = call(&mut service, "memory_search", json!({"query": "Binance"}));
    let claim_id = hits(&search)[0]["claim"]["claim_id"]
        .as_str()
        .unwrap()
        .to_string();
    let corrected = call(
        &mut service,
        "memory_correct",
        json!({"claim_id": claim_id, "object": "Kraken", "reason": "moved"}),
    );
    assert_eq!(corrected["superseded_claim"], claim_id);
    let history = call(
        &mut service,
        "memory_search",
        json!({"query": "Binance", "status": "history"}),
    );
    assert_eq!(hits(&history)[0]["claim"]["assertion_status"], "superseded");
    let resolutions = call(
        &mut service,
        "memory_contradictions",
        json!({"status": "all"}),
    );
    assert!(
        resolutions["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["contradiction"]["status"] == "resolved"),
        "{resolutions}"
    );
}

#[test]
fn evidence_tracks_line_shifts_without_changing_identity() {
    let vault = Vault::new();
    let body =
        "# Decisions\n\n```vaultorium\n- subject: user\n  predicate: uses\n  object: SQLite\n```\n";
    vault.write("Note.md", &format!("---\ntitle: Note\n---\n\n{body}"));
    let mut service = vault.service();
    service.ingest(false, false).unwrap();
    let before = call(&mut service, "memory_search", json!({"query": "SQLite"}));
    let claim = &hits(&before)[0]["claim"];
    let claim_id = claim["claim_id"].as_str().unwrap();
    let assertion = claim["assertion_id"].as_str().unwrap();
    let start = claim["evidence"]["start_line"].as_i64().unwrap();
    let hash = claim["evidence"]["excerpt_hash"]
        .as_str()
        .unwrap()
        .to_string();

    vault.write(
        "Note.md",
        &format!("---\ntitle: Note\n---\n\nIntro line.\n\n{body}"),
    );
    service.ingest(false, false).unwrap();
    let after = call(
        &mut service,
        "memory_evidence",
        json!({"claim_id": claim_id}),
    );
    let active = after["assertions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|assertion| assertion["status"] == "active")
        .unwrap();
    assert_eq!(active["assertion_id"], assertion);
    assert_eq!(active["evidence"]["excerpt_hash"], hash);
    assert!(active["evidence"]["start_line"].as_i64().unwrap() > start);
}

#[test]
fn forget_retracts_active_knowledge() {
    let vault = Vault::new();
    vault.write(
        "A.md",
        &note("subject: user\n      predicate: uses\n      object: Rust"),
    );
    let mut service = vault.service();
    service.ingest(false, false).unwrap();
    let found = call(&mut service, "memory_search", json!({"query": "Rust"}));
    let claim_id = hits(&found)[0]["claim"]["claim_id"]
        .as_str()
        .unwrap()
        .to_string();
    let result = call(
        &mut service,
        "memory_forget",
        json!({"scope": "claim", "id": claim_id}),
    );
    assert_eq!(result["retracted_assertions"], 1);
    let after = call(&mut service, "memory_search", json!({"query": "Rust"}));
    assert!(hits(&after).is_empty());
    let evidence = call(
        &mut service,
        "memory_evidence",
        json!({"claim_id": claim_id}),
    );
    assert_eq!(evidence["assertions"][0]["status"], "retracted");
}

#[test]
fn retain_writes_markdown_and_is_searchable() {
    let vault = Vault::new();
    let mut service = vault.service();
    let result = call(
        &mut service,
        "memory_retain",
        json!({
            "subject": "agent",
            "predicate": "decided",
            "object": "Rust",
            "note": "The router stays Rust.",
        }),
    );
    let rel = result["note"].as_str().unwrap();
    assert!(rel.starts_with(".vaultorium/memories/"));
    assert!(vault.dir.path().join(rel).is_file());
    let found = call(&mut service, "memory_search", json!({"query": "Rust"}));
    assert_eq!(hits(&found).len(), 1);
}

#[test]
fn context_never_exceeds_budget() {
    let vault = Vault::new();
    for index in 0..12 {
        vault.write(
            &format!("Topic{index}.md"),
            &note(&format!(
                "subject: user\n      predicate: uses\n      object: Tool{index}"
            )),
        );
    }
    let mut service = vault.service();
    service.ingest(false, false).unwrap();
    let context = call(
        &mut service,
        "memory_context",
        json!({"query": "Tool", "budget": 40}),
    );
    let tokens = context["tokens"].as_u64().unwrap() as usize;
    assert!(tokens <= 40, "{context}");
    assert!(!context["items"].as_array().unwrap().is_empty());
    assert!(!context["omitted"].as_array().unwrap().is_empty());
}

#[test]
fn malformed_and_oversized_sources_are_reported_not_indexed() {
    let vault = Vault::new();
    vault.write("Broken.md", "---\nvaultorium: [\n---\n");
    let mut service = vault.service();
    let report = service.ingest(false, false).unwrap();
    assert!(!report.errors.is_empty());
    assert_eq!(report.documents_seen, 1);

    let vault = Vault::new();
    vault.write("Big.md", &"x".repeat(4096));
    let mut service = MemoryService::open(
        vault.dir.path(),
        Arc::new(FixedClock("2026-12-01T00:00:00Z".parse().unwrap())),
        MemoryConfig {
            auto_index: false,
            max_note_bytes: 1024,
            ..MemoryConfig::default()
        },
    )
    .unwrap();
    let report = service.ingest(false, false).unwrap();
    assert!(report.errors.iter().any(|error| error.contains("above")));
}

#[cfg(unix)]
#[test]
fn symlinked_notes_are_not_followed() {
    let vault = Vault::new();
    let outside = TempDir::new().unwrap();
    fs::write(outside.path().join("secret.md"), "# secret\n").unwrap();
    std::os::unix::fs::symlink(
        outside.path().join("secret.md"),
        vault.dir.path().join("link.md"),
    )
    .unwrap();
    let mut service = vault.service();
    let report = service.ingest(false, false).unwrap();
    assert_eq!(report.documents_seen, 0);
}

#[test]
fn search_refreshes_changed_sources() {
    let vault = Vault::new();
    vault.write(
        "A.md",
        &note("subject: user\n      predicate: uses\n      object: Base0000"),
    );
    let mut service = vault.service_auto();
    service.ingest(false, false).unwrap();
    let first = call(&mut service, "memory_search", json!({"query": "Base0000"}));
    assert_eq!(hits(&first).len(), 1);

    // Sleep past the filesystem's timestamp granularity and keep the rewrite
    // the same length, so the mtime comparison is what detects the change.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    vault.write(
        "A.md",
        &note("subject: user\n      predicate: uses\n      object: Diff0000"),
    );
    let changed = call(&mut service, "memory_search", json!({"query": "Diff0000"}));
    assert_eq!(hits(&changed).len(), 1, "{changed}");
    let old = call(&mut service, "memory_search", json!({"query": "Original"}));
    assert!(hits(&old).is_empty(), "{old}");
}

#[test]
fn hostile_query_text_does_not_break_storage() {
    let vault = Vault::new();
    vault.write(
        "A.md",
        &note("subject: user\n      predicate: uses\n      object: Rust"),
    );
    let mut service = vault.service();
    service.ingest(false, false).unwrap();
    let result = call(
        &mut service,
        "memory_search",
        json!({"query": "x'; DROP TABLE claims; --"}),
    );
    assert!(result["hits"].is_array());
    let status = call(&mut service, "memory_status", json!({}));
    assert_eq!(status["claims"], 1);
}
