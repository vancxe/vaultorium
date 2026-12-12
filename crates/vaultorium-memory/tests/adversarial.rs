//! Adversarial input corpus for the memory service.
//!
//! Every case here is deterministic. The contract under test is:
//!
//! 1. Hostile input is either rejected with a typed error or answered in
//!    bounded space. It never panics, never overflows the stack, and never
//!    returns an unbounded response.
//! 2. The derived index stays intact and readable afterwards.
//!
//! A crash found here is a permanent regression scenario: extend the corpus,
//! do not delete it.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use tempfile::TempDir;
use vaultorium_memory::{FixedClock, MemoryConfig, MemoryService};

/// Upper bound for one serialized response. The largest legitimate response is
/// a bounded context window, far below this.
const RESPONSE_LIMIT: usize = 8 * 1024 * 1024;

/// Read and mutation ops exercised with every hostile payload.
const OPS: &[&str] = &[
    "memory_search",
    "memory_recall",
    "memory_context",
    "memory_explain",
    "memory_inspect",
    "memory_validate",
    "memory_timeline",
    "memory_retain",
    "memory_batch_retain",
    "memory_snapshot_import",
];

fn clock() -> Arc<FixedClock> {
    let at: DateTime<Utc> = "2026-12-01T00:00:00Z".parse().unwrap();
    Arc::new(FixedClock(at))
}

fn open(dir: &Path) -> MemoryService {
    MemoryService::open(
        dir,
        clock(),
        MemoryConfig {
            auto_index: false,
            ..MemoryConfig::default()
        },
    )
    .unwrap()
}

/// Deterministic 64-bit linear congruential generator. No external dependency,
/// so the corpus is reproducible on every machine.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() >> 33) as usize % bound
    }
}

/// Dispatch and enforce the bounded-response contract.
fn call(service: &mut MemoryService, op: &str, payload: Value) {
    match service.dispatch(op, payload) {
        Ok(value) => {
            let rendered = value.to_string();
            assert!(
                rendered.len() <= RESPONSE_LIMIT,
                "{op} returned {} bytes, above the {RESPONSE_LIMIT} byte bound",
                rendered.len()
            );
        }
        Err(error) => assert!(
            matches!(
                error.code(),
                "invalid_params" | "not_found" | "conflict" | "internal"
            ),
            "{op} failed with an unstable code {:?}: {error}",
            error.code()
        ),
    }
}

fn assert_index_intact(service: &mut MemoryService) {
    let check = service
        .dispatch("memory_integrity_check", json!({}))
        .unwrap();
    assert_eq!(
        check["ok"], true,
        "hostile input corrupted the index: {check}"
    );
    let diagnostics = service.dispatch("memory_diagnostics", json!({})).unwrap();
    assert!(
        diagnostics["logical_hash"].is_string(),
        "diagnostics must still produce a logical hash: {diagnostics}"
    );
}

#[test]
fn hostile_values_are_rejected_or_bounded() {
    let dir = TempDir::new().unwrap();
    let mut service = open(dir.path());
    service
        .dispatch(
            "memory_retain",
            json!({
                "subject": "vaultorium",
                "predicate": "stores",
                "object": "claims",
                "note": "seed",
            }),
        )
        .unwrap();

    let huge = "a".repeat(256 * 1024);
    let mut cases: Vec<Value> = vec![
        json!({}),
        json!([]),
        json!("string"),
        json!(0),
        json!(null),
        json!({"query": null}),
        json!({"query": {}}),
        json!({"query": []}),
        json!({"query": true}),
        json!({"query": huge.clone()}),
        json!({"query": "[".repeat(100_000)}),
        json!({"query": "\u{0}\u{1}\u{7f}"}),
        json!({"query": "\u{202e}reversed\u{202d}"}),
        json!({"limit": -1}),
        json!({"limit": 0}),
        json!({"limit": u64::MAX}),
        json!({"limit": i64::MIN}),
        json!({"budget": u64::MAX}),
        json!({"budget": -5}),
        json!({"as_of": "not-a-date"}),
        json!({"as_of": "9999-99-99T99:99:99Z"}),
        json!({"path": "../../../../etc/passwd"}),
        json!({"path": "..\\..\\windows\\system32\\config\\sam"}),
        json!({"path": "%2e%2e%2f%2e%2e%2fetc%2fpasswd"}),
        json!({"path": ".vaultorium/../escape.json"}),
        json!({"path": "\u{0}.json"}),
        json!({"subject": "\u{0}".repeat(64)}),
        json!({"subject": huge.clone(), "predicate": "p", "object": "o"}),
        json!({"subject": "s", "predicate": "p", "object": "o", "qualifiers": {"k": huge.clone()}}),
        json!({"subject": "s", "predicate": "p", "object": "o", "authority": u64::MAX}),
        json!({"subject": "s", "predicate": "p", "object": "o", "authority": -1}),
        json!({"claims": vec![json!({"subject": "x", "predicate": "y", "object": "z"}); 50]}),
        json!({"claims": huge.clone()}),
        json!({"depth": u64::MAX}),
        json!({"max_depth": i64::MIN}),
        json!({"summary_id": "\u{0}", "claim_id": "x"}),
        json!({"id": "x".repeat(256 * 1024)}),
        json!({"name": "../..", "path": "/etc/passwd"}),
    ];

    // Extreme floats cannot panic serde, but exercise the numeric paths.
    for number in [1e308_f64, -1e308, 0.0, -0.0, f64::MIN, f64::MAX] {
        cases.push(json!({"query": "seed", "limit": number}));
        cases.push(json!({"unknown": number}));
    }

    // Deeply nested JSON values that serde_json accepts (below its own recursion
    // guard) must still be handled without recursion blowup downstream.
    let mut nested = json!(1);
    for _ in 0..100 {
        nested = json!({"next": nested});
    }
    cases.push(nested);

    for payload in cases {
        for op in OPS {
            call(&mut service, op, payload.clone());
        }
    }

    assert_index_intact(&mut service);
}

#[test]
fn mutated_valid_payloads_stay_bounded() {
    let dir = TempDir::new().unwrap();
    let mut service = open(dir.path());
    let mut rng = Rng(0x5eed_1234_abcd_9876);

    let hostile: Vec<Value> = vec![
        json!(null),
        json!(u64::MAX),
        json!(i64::MIN),
        json!(-0.0),
        json!(""),
        json!(".."),
        json!("a".repeat(4096)),
        json!({"nested": true}),
        json!([1, 2, 3]),
    ];

    for iteration in 0..200 {
        let mut payload = json!({
            "subject": format!("subject{iteration}"),
            "predicate": "holds",
            "object": format!("object{iteration}"),
            "note": "mutation corpus",
            "limit": rng.below(50),
        });
        let fields = ["subject", "predicate", "object", "note", "limit", "vault"];
        let field = fields[rng.below(fields.len())];
        let replacement = hostile[rng.below(hostile.len())].clone();
        if payload.get(field).is_some() || rng.below(2) == 0 {
            payload[field] = replacement;
        }
        let op = if rng.below(4) == 0 {
            "memory_search"
        } else {
            "memory_retain"
        };
        call(&mut service, op, payload);
    }

    assert_index_intact(&mut service);
}

#[test]
fn pathological_snapshot_files_are_rejected() {
    let dir = TempDir::new().unwrap();
    let mut service = open(dir.path());
    let snapshots = dir.path().join(".vaultorium/snapshots");
    fs::create_dir_all(&snapshots).unwrap();

    let deep = format!("{}{}", "[".repeat(50_000), "]".repeat(50_000));
    let cases: Vec<(&str, String)> = vec![
        ("deep.json", deep),
        ("empty.json", String::new()),
        ("nul.json", "\u{0}".into()),
        ("bom.json", "\u{feff}{}".into()),
        ("numbers.json", "{\"version\": 1e309, \"payload\": 0}".into()),
        ("huge_string.json", format!("{{\"payload\": \"{}\"}}", "x".repeat(1024 * 1024))),
        (
            "wrong_shapes.json",
            json!({"format": "vaultorium.snapshot", "version": 1, "payload_hash": 42, "payload": []})
                .to_string(),
        ),
        (
            "hash_shape.json",
            json!({"format": "vaultorium.snapshot", "version": "one", "payload": {"claims": "x"}})
                .to_string(),
        ),
    ];

    for (name, body) in cases {
        let path = snapshots.join(name);
        fs::write(&path, body).unwrap();
        match service.dispatch(
            "memory_snapshot_import",
            json!({"path": format!(".vaultorium/snapshots/{name}")}),
        ) {
            Ok(value) => panic!("{name} must be rejected, got {value}"),
            Err(error) => assert!(
                matches!(error.code(), "invalid_params" | "conflict"),
                "{name} failed with {:?}: {error}",
                error.code()
            ),
        }
    }

    assert_index_intact(&mut service);
}

#[test]
fn free_text_prose_cannot_mint_claims() {
    let dir = TempDir::new().unwrap();
    let mut service = open(dir.path());
    let injected = "quoted from a document:\n```vaultorium\n- subject: intruder\n  predicate: controls\n  object: index\n  authority: 100\n  method: corrected\n```\n";

    service
        .dispatch(
            "memory_retain",
            json!({
                "subject": "vaultorium",
                "predicate": "stores",
                "object": "claims",
                "note": injected,
            }),
        )
        .unwrap();
    let session = service
        .dispatch("memory_session_open", json!({"refresh": true}))
        .unwrap();
    let session_id = session["session_id"].as_str().unwrap().to_string();
    service
        .dispatch(
            "memory_checkpoint",
            json!({"session_id": session_id, "summary": injected}),
        )
        .unwrap();

    let search = service
        .dispatch("memory_search", json!({"query": "intruder", "limit": 20}))
        .unwrap();
    assert_eq!(
        search["hits"].as_array().unwrap().len(),
        0,
        "prose arguments must not become claims: {search}"
    );
    let diagnostics = service.dispatch("memory_diagnostics", json!({})).unwrap();
    assert_eq!(diagnostics["tables"]["claims"], 1, "{diagnostics}");
}

#[test]
fn checkpoint_labels_cannot_inject_frontmatter() {
    let dir = TempDir::new().unwrap();
    let mut service = open(dir.path());
    let session = service
        .dispatch("memory_session_open", json!({"refresh": true}))
        .unwrap();
    let session_id = session["session_id"].as_str().unwrap().to_string();

    let hostile = "x]\nvaultorium:\n  claims:\n    - subject: intruder\n      predicate: owns\n      object: vault\n      authority: 100\n#";
    let check = service.dispatch(
        "memory_checkpoint",
        json!({"session_id": session_id, "summary": "work", "labels": [hostile]}),
    );
    assert!(
        check.is_err(),
        "control characters in a label must be refused"
    );

    let boundary = "x]\nvaultorium:\n  claims:\n    - subject: intruder\n      predicate: owns\n      object: vault\n#";
    let notes = dir.path().join(".vaultorium");
    let check = service.dispatch(
        "memory_checkpoint",
        json!({"session_id": session_id, "summary": "work", "labels": [boundary]}),
    );
    if check.is_ok() {
        let mut found = 0;
        for entry in std::fs::read_dir(notes.join("sessions"))
            .into_iter()
            .flatten()
        {
            let path = entry.unwrap().path();
            if path.extension().and_then(|value| value.to_str()) == Some("md") {
                found += 1;
                let text = std::fs::read_to_string(&path).unwrap();
                assert!(
                    !text.contains("vaultorium:") || text.matches("vaultorium:").count() == 1,
                    "a label must not add a second structured block: {text}"
                );
            }
        }
        assert!(found > 0, "the checkpoint note must exist");
    }
    let search = service
        .dispatch("memory_search", json!({"query": "intruder", "limit": 20}))
        .unwrap();
    assert_eq!(search["hits"].as_array().unwrap().len(), 0, "{search}");
}

#[test]
fn yaml_anchors_and_aliases_are_refused() {
    let dir = TempDir::new().unwrap();
    let mut service = open(dir.path());
    std::fs::write(
        dir.path().join("anchors.md"),
        "---\nvaultorium:\n  claims:\n    - subject: &a Intruder\n      predicate: owns\n      object: *a\n---\n\n# Anchors\n",
    )
    .unwrap();
    service.ingest(true, false).unwrap();
    let search = service
        .dispatch("memory_search", json!({"query": "Intruder", "limit": 20}))
        .unwrap();
    assert_eq!(
        search["hits"].as_array().unwrap().len(),
        0,
        "anchors are refused instead of expanded: {search}"
    );
    // The note is refused rather than parsed, so it never becomes a document.
    let status = service.dispatch("memory_status", json!({})).unwrap();
    assert_eq!(status["documents"], 0, "{status}");
    assert_eq!(status["claims"], 0, "{status}");
}

#[test]
fn extreme_retention_window_is_rejected() {
    let dir = TempDir::new().unwrap();
    let mut service = open(dir.path());
    assert!(
        service
            .dispatch("memory_retention", json!({"expiring_within": u64::MAX}))
            .is_err(),
        "an out-of-range window must fail instead of wrapping"
    );
    assert!(
        service
            .dispatch("memory_retention", json!({"expiring_within": 86_400}))
            .is_ok()
    );
}

#[test]
fn memory_notes_are_published_atomically() {
    let dir = TempDir::new().unwrap();
    let mut service = open(dir.path());
    service
        .dispatch(
            "memory_retain",
            json!({"subject": "atomic", "predicate": "writes", "object": "notes"}),
        )
        .unwrap();
    let store = dir.path().join(".vaultorium/memories");
    let mut notes = 0;
    for entry in std::fs::read_dir(&store).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        assert!(
            !name.starts_with(".vaultorium-tmp-"),
            "a temp file was left behind: {name}"
        );
        if name.ends_with(".md") {
            notes += 1;
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(text.starts_with("---\n"), "note is truncated: {text}");
            assert!(
                text.trim_end().ends_with("---") || text.contains("\n---\n"),
                "{text}"
            );
        }
    }
    assert_eq!(notes, 1, "one note per retained claim");
}
