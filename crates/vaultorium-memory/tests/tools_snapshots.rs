//! Behavioural tests for portable knowledge snapshots.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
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

fn rich_vault(dir: &Path) {
    fs::write(
        dir.join("a.md"),
        "---\nvaultorium:\n  claims:\n    - subject: Alice\n      predicate: uses\n      object: Rust\n      qualifiers:\n        scope: project\n      valid_from: 2026-01-01\n    - subject: Alice\n      predicate: prefers\n      literal: dark mode\n    - subject: Bob\n      predicate: uses\n      object: Python\n---\n\n# A\n",
    )
    .unwrap();
}

const SNAPSHOT_PATH: &str = ".vaultorium/memories/snapshots/roundtrip.json";

fn export(dir: &Path) -> Value {
    let mut service = open(dir);
    service.ingest(true, false).unwrap();
    service
        .dispatch("memory_snapshot_export", json!({"name": "roundtrip"}))
        .unwrap()
}

#[test]
fn export_and_import_round_trip() {
    let source = TempDir::new().unwrap();
    rich_vault(source.path());
    let exported = export(source.path());
    assert_eq!(exported["counts"]["claims"], 3, "{exported}");
    assert_eq!(exported["path"], SNAPSHOT_PATH, "{exported}");
    assert!(
        exported["payload_hash"].as_str().unwrap().len() >= 32,
        "{exported}"
    );
    let text = fs::read_to_string(source.path().join(SNAPSHOT_PATH)).unwrap();
    let document: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(document["payload"]["format"], "vaultorium-snapshot");
    assert_eq!(document["payload"]["claims"].as_array().unwrap().len(), 3);
    assert!(
        document["payload"]["claims"]
            .as_array()
            .unwrap()
            .iter()
            .any(|claim| claim["literal"] == "dark mode"),
        "{document}"
    );

    // Materialize the snapshot into a different, empty vault.
    let target = TempDir::new().unwrap();
    fs::create_dir_all(target.path().join(".vaultorium/memories/snapshots")).unwrap();
    fs::copy(
        source.path().join(SNAPSHOT_PATH),
        target.path().join(SNAPSHOT_PATH),
    )
    .unwrap();
    let mut service = open(target.path());
    let imported = service
        .dispatch("memory_snapshot_import", json!({"path": SNAPSHOT_PATH}))
        .unwrap();
    assert_eq!(imported["claims"], 3, "{imported}");
    assert_eq!(imported["materialized"], 3, "{imported}");
    assert_eq!(imported["skipped"], 0, "{imported}");
    assert_eq!(imported["matched_claim_ids"], 3, "{imported}");
    assert!(
        imported["missing_claim_ids"].as_array().unwrap().is_empty(),
        "{imported}"
    );

    let diagnostics = service.dispatch("memory_diagnostics", json!({})).unwrap();
    assert_eq!(diagnostics["tables"]["claims"], 3, "{diagnostics}");
    let search = service
        .dispatch("memory_search", json!({"query": "prefers", "limit": 5}))
        .unwrap();
    let hits = search["hits"].as_array().unwrap();
    assert!(
        hits.iter().any(|hit| hit["claim"]["object"] == "dark mode"),
        "the literal claim must survive the round trip: {search}"
    );
    let scoped = service
        .dispatch("memory_search", json!({"query": "Rust", "limit": 5}))
        .unwrap();
    assert!(
        scoped["hits"].as_array().unwrap().iter().any(|hit| {
            hit["claim"]["qualifiers"]["scope"] == "project"
                && hit["claim"]["valid_from"] == "2026-01-01T00:00:00Z"
        }),
        "qualifiers and valid bounds must survive the round trip: {scoped}"
    );

    // Importing again is idempotent.
    let again = service
        .dispatch("memory_snapshot_import", json!({"path": SNAPSHOT_PATH}))
        .unwrap();
    assert_eq!(again["matched_claim_ids"], 3, "{again}");
    let diagnostics = service.dispatch("memory_diagnostics", json!({})).unwrap();
    assert_eq!(diagnostics["tables"]["claims"], 3, "{diagnostics}");
    let check = service
        .dispatch("memory_integrity_check", json!({}))
        .unwrap();
    assert_eq!(check["ok"], true, "{check}");
}

#[test]
fn import_dry_run_writes_nothing() {
    let source = TempDir::new().unwrap();
    rich_vault(source.path());
    export(source.path());

    let target = TempDir::new().unwrap();
    fs::create_dir_all(target.path().join(".vaultorium/memories/snapshots")).unwrap();
    fs::copy(
        source.path().join(SNAPSHOT_PATH),
        target.path().join(SNAPSHOT_PATH),
    )
    .unwrap();
    let mut service = open(target.path());
    let planned = service
        .dispatch(
            "memory_snapshot_import",
            json!({"path": SNAPSHOT_PATH, "dry_run": true}),
        )
        .unwrap();
    assert_eq!(planned["dry_run"], true, "{planned}");
    assert_eq!(planned["writable"], 3, "{planned}");
    assert!(
        !target
            .path()
            .join(planned["note_path"].as_str().unwrap())
            .exists(),
        "a dry run must not write the note"
    );
    let diagnostics = service.dispatch("memory_diagnostics", json!({})).unwrap();
    assert_eq!(diagnostics["tables"]["claims"], 0, "{diagnostics}");
}

#[test]
fn import_rejects_tampered_and_invalid_snapshots() {
    let source = TempDir::new().unwrap();
    rich_vault(source.path());
    export(source.path());

    let target = TempDir::new().unwrap();
    let snapshot_dir = target.path().join(".vaultorium/memories/snapshots");
    fs::create_dir_all(&snapshot_dir).unwrap();
    let original = fs::read_to_string(source.path().join(SNAPSHOT_PATH)).unwrap();
    fs::write(snapshot_dir.join("roundtrip.json"), &original).unwrap();

    // A tampered payload no longer matches its hash.
    let mut document: Value = serde_json::from_str(&original).unwrap();
    document["payload"]["claims"][0]["object"] = json!("Tampered");
    fs::write(
        snapshot_dir.join("tampered.json"),
        serde_json::to_string(&document).unwrap(),
    )
    .unwrap();

    // An unsupported version is rejected before any write.
    let mut document: Value = serde_json::from_str(&original).unwrap();
    document["payload"]["version"] = json!(2);
    let version_hash = {
        let payload = document["payload"].clone();
        vaultorium_memory::hash_str(&serde_json::to_string(&payload).unwrap())
    };
    document["payload_hash"] = json!(version_hash);
    fs::write(
        snapshot_dir.join("version.json"),
        serde_json::to_string(&document).unwrap(),
    )
    .unwrap();

    // A wrong format marker is rejected.
    let mut document: Value = serde_json::from_str(&original).unwrap();
    document["payload"]["format"] = json!("other");
    let format_hash = {
        let payload = document["payload"].clone();
        vaultorium_memory::hash_str(&serde_json::to_string(&payload).unwrap())
    };
    document["payload_hash"] = json!(format_hash);
    fs::write(
        snapshot_dir.join("format.json"),
        serde_json::to_string(&document).unwrap(),
    )
    .unwrap();

    fs::write(snapshot_dir.join("broken.json"), "{ not json").unwrap();

    let mut service = open(target.path());
    let base = ".vaultorium/memories/snapshots";
    for bad in [
        format!("{base}/tampered.json"),
        format!("{base}/version.json"),
        format!("{base}/format.json"),
        format!("{base}/broken.json"),
        format!("{base}/missing.json"),
        "../outside.json".to_string(),
        format!("{base}/roundtrip.txt"),
    ] {
        let result = service.dispatch("memory_snapshot_import", json!({"path": bad}));
        assert!(result.is_err(), "{bad} was accepted: {result:?}");
    }
    let diagnostics = service.dispatch("memory_diagnostics", json!({})).unwrap();
    assert_eq!(diagnostics["tables"]["claims"], 0, "{diagnostics}");

    // The untampered snapshot still imports.
    let imported = service
        .dispatch(
            "memory_snapshot_import",
            json!({"path": format!("{base}/roundtrip.json")}),
        )
        .unwrap();
    assert_eq!(imported["matched_claim_ids"], 3, "{imported}");
}

#[test]
fn export_includes_history_on_request() {
    let dir = TempDir::new().unwrap();
    rich_vault(dir.path());
    let mut service = open(dir.path());
    service.ingest(true, false).unwrap();
    let search = service
        .dispatch("memory_search", json!({"query": "Rust", "limit": 5}))
        .unwrap();
    let claim = search["hits"][0]["claim"]["claim_id"]
        .as_str()
        .unwrap()
        .to_string();
    service
        .dispatch(
            "memory_correct",
            json!({"claim_id": claim, "object": "Rust 2024", "reason": "edition"}),
        )
        .unwrap();

    let plain = service
        .dispatch("memory_snapshot_export", json!({"name": "plain"}))
        .unwrap();
    assert_eq!(plain["counts"]["history"], 0, "{plain}");
    let with_history = service
        .dispatch(
            "memory_snapshot_export",
            json!({"name": "history", "include_history": true}),
        )
        .unwrap();
    assert!(
        with_history["counts"]["history"].as_i64().unwrap() >= 2,
        "{with_history}"
    );
    let text = fs::read_to_string(
        dir.path()
            .join(".vaultorium/memories/snapshots/history.json"),
    )
    .unwrap();
    let document: Value = serde_json::from_str(&text).unwrap();
    assert!(
        document["payload"]["history"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["status"] == "superseded"),
        "{document}"
    );
    assert!(
        !document["payload"]["entities"]
            .as_array()
            .unwrap()
            .is_empty(),
        "{document}"
    );
}

#[test]
fn export_rejects_hidden_paths_and_requires_overwrite() {
    let dir = TempDir::new().unwrap();
    rich_vault(dir.path());
    let mut service = open(dir.path());
    service.ingest(true, false).unwrap();

    let hidden = service
        .dispatch(
            "memory_snapshot_export",
            json!({"path": ".git/config.json"}),
        )
        .unwrap_err();
    assert!(
        hidden.to_string().contains("hidden"),
        "hidden directory must be rejected: {hidden}"
    );

    let relative = "notes/custom.json";
    fs::create_dir_all(dir.path().join("notes")).unwrap();
    let first = service
        .dispatch("memory_snapshot_export", json!({"path": relative}))
        .unwrap();
    assert_eq!(first["path"], relative, "{first}");

    let conflict = service
        .dispatch("memory_snapshot_export", json!({"path": relative}))
        .unwrap_err();
    assert!(
        conflict.to_string().contains("already exists"),
        "an existing snapshot must not be clobbered silently: {conflict}"
    );

    let replaced = service
        .dispatch(
            "memory_snapshot_export",
            json!({"path": relative, "overwrite": true}),
        )
        .unwrap();
    assert_eq!(replaced["path"], relative, "{replaced}");
}

#[cfg(unix)]
#[test]
fn export_rejects_a_symlinked_parent() {
    let dir = TempDir::new().unwrap();
    rich_vault(dir.path());
    let outside = TempDir::new().unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();

    let mut service = open(dir.path());
    service.ingest(true, false).unwrap();
    let error = service
        .dispatch(
            "memory_snapshot_export",
            json!({"path": "link/snapshot.json"}),
        )
        .unwrap_err();
    assert!(
        error.to_string().contains("symlink"),
        "symlink parents must be rejected: {error}"
    );
    assert!(
        !outside.path().join("snapshot.json").exists(),
        "nothing may be written outside the vault"
    );
}

#[test]
fn yaml_reserved_words_survive_a_round_trip() {
    let source = TempDir::new().unwrap();
    fs::write(
        source.path().join("a.md"),
        "---\nvaultorium:\n  claims:\n    - subject: Config\n      predicate: defaults\n      literal: 'null'\n    - subject: Config\n      predicate: counts\n      literal: '007'\n---\n\n# A\n",
    )
    .unwrap();
    let exported = export(source.path());
    assert_eq!(exported["counts"]["claims"], 2, "{exported}");

    let target = TempDir::new().unwrap();
    fs::create_dir_all(target.path().join(".vaultorium/memories/snapshots")).unwrap();
    fs::copy(
        source.path().join(SNAPSHOT_PATH),
        target.path().join(SNAPSHOT_PATH),
    )
    .unwrap();
    let mut service = open(target.path());
    let imported = service
        .dispatch("memory_snapshot_import", json!({"path": SNAPSHOT_PATH}))
        .unwrap();
    assert_eq!(
        imported["matched_claim_ids"], 2,
        "reserved words must be quoted on import: {imported}"
    );
    let diagnostics = service.dispatch("memory_diagnostics", json!({})).unwrap();
    assert_eq!(diagnostics["tables"]["claims"], 2, "{diagnostics}");
}

#[test]
fn import_refuses_a_materialized_note_above_the_configured_limit() {
    let source = TempDir::new().unwrap();
    let mut service = open(source.path());
    for index in 0..40 {
        service
            .dispatch(
                "memory_retain",
                json!({
                    "subject": format!("subject{index}"),
                    "predicate": "records",
                    "object": format!("value{index}"),
                }),
            )
            .unwrap();
    }
    service
        .dispatch("memory_snapshot_export", json!({"name": "big"}))
        .unwrap();

    let target = TempDir::new().unwrap();
    let snapshots = target.path().join(".vaultorium/memories/snapshots");
    fs::create_dir_all(&snapshots).unwrap();
    fs::copy(
        source
            .path()
            .join(".vaultorium/memories/snapshots/big.json"),
        snapshots.join("big.json"),
    )
    .unwrap();

    let mut service = MemoryService::open(
        target.path(),
        clock(),
        MemoryConfig {
            auto_index: false,
            max_note_bytes: 1024,
            ..MemoryConfig::default()
        },
    )
    .unwrap();
    let error = service
        .dispatch(
            "memory_snapshot_import",
            json!({"path": ".vaultorium/memories/snapshots/big.json"}),
        )
        .unwrap_err();
    assert!(error.to_string().contains("max_note_bytes"), "{error}");
}
