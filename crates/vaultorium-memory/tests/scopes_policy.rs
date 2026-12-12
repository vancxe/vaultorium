//! Scoped knowledge and memory-policy behaviour: scope qualifiers, global
//! inclusion, expiry filtering, scope listing, and the retention report.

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

fn retain(service: &mut MemoryService, predicate: &str, qualifiers: Value) {
    service
        .dispatch(
            "memory_retain",
            json!({
                "subject": "Scopey",
                "predicate": predicate,
                "literal": "x",
                "qualifiers": qualifiers,
            }),
        )
        .unwrap();
}

/// Six claims: three scoped, one unscoped, one already expired, one expiring
/// in 2027. The clock is fixed at 2026-12-01.
fn seeded(dir: &Path) -> MemoryService {
    let mut service = open(dir);
    retain(&mut service, "lang", json!({"scope": "project/vaultorium"}));
    retain(&mut service, "theme", json!({"scope": "global"}));
    retain(&mut service, "editor", json!({"scope": "personal"}));
    retain(&mut service, "city", json!({}));
    retain(&mut service, "temp", json!({"expires_at": "2025-01-01"}));
    retain(&mut service, "temp2", json!({"expires_at": "2027-06-01"}));
    service
}

fn predicates(result: &Value) -> Vec<String> {
    let array = result["hits"]
        .as_array()
        .or_else(|| result["items"].as_array())
        .unwrap_or_else(|| panic!("no hits array in {result}"));
    let mut list: Vec<String> = array
        .iter()
        .map(|hit| hit["claim"]["predicate"].as_str().unwrap().to_string())
        .collect();
    list.sort();
    list
}

#[test]
fn expired_claims_are_hidden_by_default() {
    let dir = TempDir::new().unwrap();
    let mut service = seeded(dir.path());
    let all = service
        .dispatch("memory_search", json!({"query": "Scopey", "limit": 20}))
        .unwrap();
    assert_eq!(
        predicates(&all),
        vec!["city", "editor", "lang", "temp2", "theme"],
        "{all}"
    );
    let with_expired = service
        .dispatch(
            "memory_search",
            json!({"query": "Scopey", "limit": 20, "include_expired": true}),
        )
        .unwrap();
    assert_eq!(
        predicates(&with_expired),
        vec!["city", "editor", "lang", "temp", "temp2", "theme"],
        "{with_expired}"
    );
    // Expiry is policy, not deletion: the hidden claim stays inspectable.
    let all = service
        .dispatch(
            "memory_search",
            json!({"query": "Scopey", "limit": 30, "include_expired": true, "status": "all"}),
        )
        .unwrap();
    assert!(all["hits"].as_array().unwrap().len() >= 6, "{all}");
}

#[test]
fn exclusions_are_explained_with_their_policy_reason() {
    let dir = TempDir::new().unwrap();
    let mut service = seeded(dir.path());
    let explained = service
        .dispatch(
            "memory_search",
            json!({"query": "Scopey", "limit": 20, "explain": true}),
        )
        .unwrap();
    let reasons = explained["trace"]["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["included"] == json!(false))
        .map(|row| row["reason"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    assert!(
        reasons.iter().any(|reason| reason == "claim expired"),
        "{reasons:?}"
    );
    let scoped = service
        .dispatch(
            "memory_search",
            json!({"query": "Scopey", "limit": 20, "scope": "personal", "explain": true}),
        )
        .unwrap();
    let reasons = scoped["trace"]["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["included"] == json!(false))
        .map(|row| row["reason"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    assert!(
        reasons.iter().any(|reason| reason == "scope filter"),
        "{reasons:?}"
    );
}

#[test]
fn scope_filter_partitions_with_global_included_by_default() {
    let dir = TempDir::new().unwrap();
    let mut service = seeded(dir.path());
    let scoped = service
        .dispatch(
            "memory_search",
            json!({"query": "Scopey", "limit": 20, "scope": "project/vaultorium"}),
        )
        .unwrap();
    // Strict isolation: the matching scope plus the global layer; unscoped
    // claims and other partitions are excluded.
    assert_eq!(predicates(&scoped), vec!["lang", "theme"], "{scoped}");
    let strict = service
        .dispatch(
            "memory_search",
            json!({
                "query": "Scopey", "limit": 20,
                "scope": "project/vaultorium", "include_global": false
            }),
        )
        .unwrap();
    assert_eq!(predicates(&strict), vec!["lang"], "{strict}");
    let personal = service
        .dispatch(
            "memory_search",
            json!({"query": "Scopey", "limit": 20, "scope": "personal"}),
        )
        .unwrap();
    assert_eq!(predicates(&personal), vec!["editor", "theme"], "{personal}");
    let recalled = service
        .dispatch(
            "memory_recall",
            json!({"query": "Scopey", "limit": 20, "scope": "personal", "include_global": false}),
        )
        .unwrap();
    let items = recalled["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{recalled}");
    assert_eq!(items[0]["claim"]["predicate"], "editor");
}

#[test]
fn unscoped_claims_only_appear_when_a_scope_allows_them() {
    let dir = TempDir::new().unwrap();
    let mut service = seeded(dir.path());
    let explained = service
        .dispatch(
            "memory_search",
            json!({"query": "Scopey", "limit": 20, "scope": "project/vaultorium", "explain": true}),
        )
        .unwrap();
    // Every claim outside the requested partition — unscoped ones included —
    // fails the scope filter; expiry is a separate policy reported when it is
    // the first filter that fails.
    let excluded = explained["trace"]["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["included"] == json!(false))
        .map(|row| {
            (
                row["claim_id"].as_str().unwrap().to_string(),
                row["reason"].as_str().unwrap().to_string(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(excluded.len(), 4, "{excluded:?}");
    assert!(
        excluded.iter().all(|(_, reason)| reason == "scope filter"),
        "{excluded:?}"
    );
    // With the global layer disabled only the exact partition remains.
    let strict = service
        .dispatch(
            "memory_search",
            json!({
                "query": "Scopey", "limit": 20,
                "scope": "project/vaultorium", "include_global": false, "explain": true
            }),
        )
        .unwrap();
    let excluded = strict["trace"]["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["included"] == json!(false))
        .map(|row| row["reason"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    assert_eq!(excluded.len(), 5, "{excluded:?}");
    assert!(
        excluded.iter().all(|reason| reason == "scope filter"),
        "{excluded:?}"
    );
}

#[test]
fn scopes_lists_qualifiers_and_unscoped_total() {
    let dir = TempDir::new().unwrap();
    let mut service = seeded(dir.path());
    let report = service.dispatch("memory_scopes", json!({})).unwrap();
    let scopes: Vec<&str> = report["scopes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["scope"].as_str().unwrap())
        .collect();
    assert_eq!(
        scopes,
        vec!["global", "personal", "project/vaultorium"],
        "{report}"
    );
    assert_eq!(report["unscoped"], 3, "{report}");
    assert_eq!(report["total_claims"], 6, "{report}");
}

#[test]
fn retention_reports_expiry_and_supersession_without_deleting() {
    let dir = TempDir::new().unwrap();
    let mut service = seeded(dir.path());
    let old = service
        .dispatch(
            "memory_search",
            json!({"query": "Scopey temp2", "limit": 5}),
        )
        .unwrap()["hits"][0]["claim"]["claim_id"]
        .as_str()
        .unwrap()
        .to_string();
    // A correction inherits qualifiers and supersedes the previous assertion.
    service
        .dispatch("memory_correct", json!({"claim_id": old, "literal": "y"}))
        .unwrap();
    let report = service
        .dispatch("memory_retention", json!({"expiring_within": 31536000}))
        .unwrap();
    assert_eq!(report["expired"], 1, "{report}");
    assert_eq!(report["expiring"], 1, "{report}");
    assert_eq!(report["no_expiry"], 4, "{report}");
    assert!(
        report["superseded_assertions"].as_i64().unwrap() >= 1,
        "{report}"
    );
    let window = report["window_expiring"].as_array().unwrap();
    assert_eq!(window.len(), 1, "{window:?}");
    // A bare date expires at the start of the following day.
    assert_eq!(window[0]["expires_at"], "2027-06-02T00:00:00Z");
    let tight = service
        .dispatch("memory_retention", json!({"expiring_within": 3600}))
        .unwrap();
    assert_eq!(tight["window_expiring"].as_array().unwrap().len(), 0);
    // Nothing was deleted: every claim remains inspectable.
    let all = service
        .dispatch(
            "memory_search",
            json!({"query": "Scopey", "limit": 30, "include_expired": true, "status": "all"}),
        )
        .unwrap();
    assert!(all["hits"].as_array().unwrap().len() >= 6, "{all}");
}
