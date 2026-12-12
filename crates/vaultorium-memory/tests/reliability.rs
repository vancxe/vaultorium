//! Reliability, concurrency, fault-injection, metamorphic, and property tests.
//!
//! These run against the public service API on real vaults. They complement the
//! VES measures quality and resources at scale; these tests pin the
//! failure behaviour that the resource numbers depend on.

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

fn open_service(dir: &Path) -> MemoryService {
    MemoryService::open(dir, clock(), config()).unwrap()
}

fn note_body(topic: &str, claims: usize) -> String {
    let mut body = String::from("---\nvaultorium:\n  claims:\n");
    for claim in 0..claims {
        body.push_str(&format!(
            "    - subject: {topic}\n      predicate: uses\n      object: tool{claim}\n"
        ));
    }
    body.push_str("---\n\n# Note\n");
    body
}

fn vault(notes: usize, claims: usize, reverse: bool) -> TempDir {
    let dir = TempDir::new().unwrap();
    let order: Vec<usize> = if reverse {
        (0..notes).rev().collect()
    } else {
        (0..notes).collect()
    };
    for note in order {
        fs::write(
            dir.path().join(format!("note{note}.md")),
            note_body(&format!("topic{note}"), claims),
        )
        .unwrap();
    }
    dir
}

fn status(service: &mut MemoryService) -> serde_json::Value {
    service.dispatch("memory_status", json!({})).unwrap()
}

/// A reader on a second connection keeps working while a writer reindexes.
#[test]
fn concurrent_readers_survive_reindexing() {
    let dir = vault(20, 3, false);
    let mut writer = open_service(dir.path());
    writer.ingest(true, false).unwrap();

    let reader_root = dir.path().to_path_buf();
    let reader = std::thread::spawn(move || {
        let mut service = MemoryService::open(&reader_root, clock(), config()).unwrap();
        for _ in 0..30 {
            let out = service
                .dispatch("memory_search", json!({"query": "topic1", "limit": 5}))
                .unwrap();
            assert!(out["hits"].is_array(), "{out}");
        }
    });

    for _ in 0..10 {
        writer.ingest(true, true).unwrap();
    }
    reader.join().unwrap();

    let fresh = open_service(dir.path());
    assert_eq!(
        writer.engine().logical_hash().unwrap(),
        fresh.engine().logical_hash().unwrap()
    );
}

/// A truncated index file is discarded and rebuilt from Markdown.
#[test]
fn truncated_index_is_rebuilt_from_markdown() {
    let dir = vault(10, 2, false);
    let mut service = open_service(dir.path());
    service.ingest(true, false).unwrap();
    let expected = service.engine().logical_hash().unwrap();
    drop(service);

    let db = dir.path().join(".vaultorium").join("memory.sqlite3");
    let file = fs::OpenOptions::new().write(true).open(&db).unwrap();
    file.set_len(128).unwrap();
    drop(file);

    let mut recovered = open_service(dir.path());
    recovered.ingest(true, true).unwrap();
    assert_eq!(recovered.engine().logical_hash().unwrap(), expected);
}

/// Deleting a note retracts its assertions and leaves other notes alone.
#[test]
fn deleted_source_retracts_only_its_claims() {
    let dir = vault(2, 2, false);
    let mut service = open_service(dir.path());
    service.ingest(true, false).unwrap();
    assert_eq!(status(&mut service)["documents"], 2);

    fs::remove_file(dir.path().join("note0.md")).unwrap();
    service.ingest(true, false).unwrap();

    let after = status(&mut service);
    assert_eq!(after["documents"], 1, "{after}");
    assert_eq!(after["active_assertions"], 2, "{after}");

    let all = service
        .dispatch("memory_search", json!({"query": "topic0", "status": "all"}))
        .unwrap();
    for item in all["hits"].as_array().unwrap() {
        assert_ne!(item["claim"]["assertion_status"], "active", "{all}");
    }
}

/// Deterministic malformed-input corpus: ingestion must never panic, and a
/// clean rebuild afterwards must be stable.
#[test]
fn malformed_markdown_corpus_never_panics() {
    let dir = TempDir::new().unwrap();
    let mut service = open_service(dir.path());
    let cases = malformed_corpus();

    for (name, bytes) in &cases {
        fs::write(dir.path().join(name), bytes).unwrap();
        // Either outcome is valid; a panic is not.
        let _ = service.ingest(true, true);
    }

    for (name, _) in &cases {
        let _ = fs::remove_file(dir.path().join(name));
    }
    service.ingest(true, true).unwrap();
    let first = service.engine().logical_hash().unwrap();
    service.ingest(true, true).unwrap();
    assert_eq!(service.engine().logical_hash().unwrap(), first);
}

/// Property: retain then search by the retained object always finds it.
#[test]
fn retained_claims_are_searchable() {
    let dir = TempDir::new().unwrap();
    let mut service = open_service(dir.path());

    for i in 0..40 {
        let object = format!("obj{i}");
        service
            .dispatch(
                "memory_retain",
                json!({"subject": format!("subject{}", i % 7), "predicate": "uses", "object": object}),
            )
            .unwrap();
        service.ingest(true, false).unwrap();
        let found = service
            .dispatch("memory_search", json!({"query": object, "limit": 5}))
            .unwrap();
        assert!(
            found["hits"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["claim"]["object"] == object),
            "{found}"
        );
    }
}

/// Metamorphic: writing the same notes in a different order yields the same
/// ranked result sequence.
#[test]
fn ranking_does_not_depend_on_write_order() {
    let forward = vault(12, 3, false);
    let reverse = vault(12, 3, true);

    let mut a = open_service(forward.path());
    let mut b = open_service(reverse.path());
    a.ingest(true, false).unwrap();
    b.ingest(true, false).unwrap();

    let query = json!({"query": "topic4 uses tool1", "limit": 10});
    let first = a.dispatch("memory_search", query.clone()).unwrap();
    let second = b.dispatch("memory_search", query).unwrap();
    let key = |out: &serde_json::Value| -> Vec<String> {
        out["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["claim"]["claim_id"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(key(&first), key(&second));
}

fn malformed_corpus() -> Vec<(String, Vec<u8>)> {
    let mut cases: Vec<(String, Vec<u8>)> =
        vec![
        ("empty.md".into(), Vec::new()),
        ("nul.md".into(), b"\0\0\0\0".to_vec()),
        ("binary.md".into(), (0u8..=255).collect()),
        (
            "unclosed.md".into(),
            b"---\nvaultorium:\n  claims:\n    - subject: a\n".to_vec(),
        ),
        (
            "bad-yaml.md".into(),
            b"---\nvaultorium: [unclosed\n---\n\n# Note\n".to_vec(),
        ),
        (
            "deep.md".into(),
            format!("---\nvaultorium:\n  claims:\n    - {}\n---\n", "  - ".repeat(64)).into_bytes(),
        ),
        (
            "unicode.md".into(),
            "\u{202e}\u{0301}\u{feff}---\nvaultorium:\n  claims:\n    - subject: \u{1f600}\n---\n"
                .as_bytes()
                .to_vec(),
        ),
    ];

    let mut big = String::from("---\nvaultorium:\n  claims:\n");
    for i in 0..200 {
        big.push_str(&format!(
            "    - subject: s{i}\n      predicate: uses\n      object: o{i}\n"
        ));
    }
    big.push_str("---\n");
    cases.push(("large.md".into(), big.into_bytes()));

    // Seeded random byte streams, deterministic across runs.
    let mut state: u64 = 0x9e3779b97f4a7c15;
    for i in 0..40 {
        let mut bytes = Vec::with_capacity(512);
        for _ in 0..(i * 13 % 512) {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            bytes.push((state >> 33) as u8);
        }
        cases.push((format!("random{i}.md"), bytes));
    }
    cases
}
