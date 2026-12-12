use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{Value, json};

use crate::error::{MemoryError, Result};
use crate::service::{MemoryConfig, MemoryService};
use crate::text::hash_str;
use crate::time::{FixedClock, format};

pub const VES_VERSION: &str = "1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VesMode {
    Quick,
    Full,
    Stress,
    Soak,
    All,
}

impl VesMode {
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "quick" => Ok(Self::Quick),
            "full" => Ok(Self::Full),
            "stress" => Ok(Self::Stress),
            "soak" => Ok(Self::Soak),
            "all" => Ok(Self::All),
            other => Err(MemoryError::Invalid(format!(
                "mode must be quick, full, stress, soak or all, got {other:?}"
            ))),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Quick => "quick",
            Self::Full => "full",
            Self::Stress => "stress",
            Self::Soak => "soak",
            Self::All => "all",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Gate {
    pub name: String,
    pub value: f64,
    pub threshold: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct DatasetMetrics {
    pub name: String,
    pub dataset_hash: String,
    pub notes: usize,
    pub claims: usize,
    pub metrics: BTreeMap<String, f64>,
    pub failures: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct VesReport {
    pub ves_version: String,
    pub mode: String,
    pub started_at: String,
    pub finished_at: String,
    pub metadata: Value,
    pub datasets: Vec<DatasetMetrics>,
    pub gates: Vec<Gate>,
    pub passed: bool,
    pub resources: Value,
    pub failures: Vec<String>,
    pub regressions: Vec<String>,
}

struct TempVault {
    path: PathBuf,
}

impl TempVault {
    fn new(prefix: &str) -> Result<Self> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "vaultorium-ves-{prefix}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    fn write(&self, rel: &str, text: &str) -> Result<()> {
        let path = self.path.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, text)?;
        Ok(())
    }

    fn service(&self, timestamp: &str) -> Result<MemoryService> {
        let clock = FixedClock(
            timestamp
                .parse()
                .map_err(|error| MemoryError::Invalid(format!("clock: {error}")))?,
        );
        MemoryService::open(
            &self.path,
            Arc::new(clock),
            MemoryConfig {
                auto_index: false,
                ..MemoryConfig::default()
            },
        )
    }

    fn service_with(&self, timestamp: &str, config: MemoryConfig) -> Result<MemoryService> {
        let clock = FixedClock(
            timestamp
                .parse()
                .map_err(|error| MemoryError::Invalid(format!("clock: {error}")))?,
        );
        MemoryService::open(&self.path, Arc::new(clock), config)
    }
}

impl Drop for TempVault {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[derive(Debug, Clone)]
struct GoldQuery {
    id: String,
    query: String,
    expected: Vec<String>,
}

struct Dataset {
    notes: Vec<(String, String)>,
    queries: Vec<GoldQuery>,
    contradictions: Vec<(String, String, String, String)>,
}

fn note_yaml(claims: &[Value], aliases: Value, predicates: Value) -> String {
    let mut root = serde_json::Map::new();
    if !claims.is_empty() {
        root.insert("claims".into(), Value::Array(claims.to_vec()));
    }
    if !aliases.is_null() {
        root.insert("aliases".into(), aliases);
    }
    if !predicates.is_null() {
        root.insert("predicates".into(), predicates);
    }
    let yaml = serde_yaml::to_string(&json!({ "vaultorium": root })).unwrap_or_default();
    format!("---\n{yaml}---\n\n# Note\n")
}

fn claim(
    subject: &str,
    predicate: &str,
    object: &str,
    from: Option<&str>,
    until: Option<&str>,
) -> Value {
    let mut map = serde_json::Map::new();
    map.insert("subject".into(), json!(subject));
    map.insert("predicate".into(), json!(predicate));
    map.insert("object".into(), json!(object));
    if let Some(from) = from {
        map.insert("valid_from".into(), json!(from));
    }
    if let Some(until) = until {
        map.insert("valid_until".into(), json!(until));
    }
    Value::Object(map)
}

fn generate_dataset(
    _name: &str,
    topics: &[&str],
    notes_per_topic: usize,
    per_note: usize,
) -> Dataset {
    let mut notes = Vec::new();
    let mut queries = Vec::new();
    let predicates = json!({
        "primary_exchange": { "functional": true },
        "home": { "functional": true }
    });
    notes.push((
        "Definitions.md".into(),
        note_yaml(&[], json!({ "BTC": "Bitcoin" }), predicates),
    ));
    for topic in topics {
        for note in 0..notes_per_topic {
            let mut claims = Vec::new();
            let mut expected = Vec::new();
            for item in 0..per_note {
                let object = format!("{topic}note{note}item{item}");
                expected.push(object.clone());
                claims.push(claim("user", "works_on", &object, None, None));
            }
            notes.push((
                format!("{topic}/Note{note}.md"),
                note_yaml(&claims, Value::Null, Value::Null),
            ));
            queries.push(GoldQuery {
                id: format!("RET-{topic}-{note}"),
                query: format!("{topic}note{note}"),
                expected,
            });
        }
    }
    // Harder queries: an ambiguous topic token with many relevant claims.
    for topic in topics.iter().take(3) {
        let expected = (0..notes_per_topic)
            .flat_map(|note| (0..per_note).map(move |item| format!("{topic}note{note}item{item}")))
            .collect::<Vec<_>>();
        queries.push(GoldQuery {
            id: format!("HARD-{topic}"),
            query: topic.to_string(),
            expected,
        });
    }
    // Alias and duplicate facts.
    notes.push((
        "Facts/Alias.md".into(),
        note_yaml(
            &[
                claim("user", "holds", "BTC", None, None),
                claim("user", "holds", "Bitcoin", None, None),
            ],
            Value::Null,
            Value::Null,
        ),
    ));
    notes.push((
        "Facts/DuplicateA.md".into(),
        note_yaml(
            &[claim("user", "prefers", "Ethereum", None, None)],
            Value::Null,
            Value::Null,
        ),
    ));
    notes.push((
        "Facts/DuplicateB.md".into(),
        note_yaml(
            &[claim("user", "prefers", "Ethereum", None, None)],
            Value::Null,
            Value::Null,
        ),
    ));
    queries.push(GoldQuery {
        id: "RET-alias".into(),
        query: "Bitcoin".into(),
        expected: vec!["Bitcoin".into()],
    });
    queries.push(GoldQuery {
        id: "RET-duplicate".into(),
        query: "Ethereum".into(),
        expected: vec!["Ethereum".into()],
    });
    notes.push((
        "Facts/Exchange.md".into(),
        note_yaml(
            &[
                claim(
                    "user",
                    "primary_exchange",
                    "Binance",
                    Some("2026-01-01"),
                    Some("2026-06-01"),
                ),
                claim(
                    "user",
                    "primary_exchange",
                    "MEXC",
                    Some("2026-02-01"),
                    Some("2026-07-01"),
                ),
                claim("user", "uses", "Binance", Some("2026-01-01"), None),
                claim("user", "uses", "MEXC", Some("2026-01-01"), None),
                claim(
                    "alice",
                    "home",
                    "Bali",
                    Some("2026-01-01"),
                    Some("2026-02-01"),
                ),
                claim("alice", "home", "Jakarta", Some("2026-03-01"), None),
            ],
            Value::Null,
            Value::Null,
        ),
    ));
    Dataset {
        notes,
        queries,
        contradictions: vec![(
            "user".into(),
            "primary_exchange".into(),
            "Binance".into(),
            "MEXC".into(),
        )],
    }
}

fn write_dataset(vault: &TempVault, dataset: &Dataset) -> Result<String> {
    let mut hasher = Vec::new();
    for (path, text) in &dataset.notes {
        vault.write(path, text)?;
        hasher.extend_from_slice(path.as_bytes());
        hasher.extend_from_slice(b"\0");
        hasher.extend_from_slice(text.as_bytes());
        hasher.extend_from_slice(b"\0");
    }
    Ok(hash_str(&String::from_utf8_lossy(&hasher)))
}

fn call(service: &mut MemoryService, op: &str, args: Value) -> Result<Value> {
    service.dispatch(op, args)
}

fn hits(value: &Value) -> Vec<Value> {
    value
        .get("hits")
        .or_else(|| value.get("items"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn claim_objects(hit: &Value) -> String {
    hit.get("claim")
        .and_then(|claim| claim.get("object"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn eval_retrieval(
    service: &mut MemoryService,
    queries: &[GoldQuery],
) -> Result<(BTreeMap<String, f64>, Vec<String>)> {
    let mut p5 = 0.0;
    let mut r5 = 0.0;
    let mut mrr = 0.0;
    let mut ndcg = 0.0;
    let mut evidence_valid = 0usize;
    let mut evidence_total = 0usize;
    let mut failures = Vec::new();
    for query in queries {
        let result = call(
            service,
            "memory_search",
            json!({"query": query.query, "limit": 10}),
        )?;
        let found = hits(&result);
        for hit in &found {
            if let Some(status) = hit
                .get("claim")
                .and_then(|claim| claim.get("evidence"))
                .and_then(|evidence| evidence.get("status"))
                .and_then(Value::as_str)
            {
                evidence_total += 1;
                if status == "valid" {
                    evidence_valid += 1;
                }
            }
        }
        let relevant = found
            .iter()
            .enumerate()
            .filter(|(_, hit)| query.expected.contains(&claim_objects(hit)))
            .map(|(index, _)| index + 1)
            .collect::<Vec<_>>();
        let top5_relevant = relevant.iter().filter(|rank| **rank <= 5).count();
        let denominator = query.expected.len().clamp(1, 5);
        p5 += top5_relevant as f64 / denominator as f64;
        r5 += top5_relevant as f64 / query.expected.len().max(1) as f64;
        let first = relevant.first().copied().unwrap_or(usize::MAX);
        if first <= 10 {
            mrr += 1.0 / first as f64;
        }
        let dcg: f64 = (1..=10)
            .map(|rank| {
                if relevant.contains(&rank) {
                    1.0 / ((rank as f64 + 1.0).log2())
                } else {
                    0.0
                }
            })
            .sum();
        let ideal: f64 = (1..=query.expected.len().min(10))
            .map(|rank| 1.0 / ((rank as f64 + 1.0).log2()))
            .sum();
        ndcg += if ideal > 0.0 { dcg / ideal } else { 1.0 };
        if first > 5 && failures.len() < 10 {
            failures.push(format!(
                "{}: first relevant rank {} for {:?}",
                query.id, first, query.query
            ));
        }
    }
    let count = queries.len().max(1) as f64;
    let mut metrics = BTreeMap::new();
    metrics.insert("precision_at_5".into(), p5 / count);
    metrics.insert("recall_at_5".into(), r5 / count);
    metrics.insert("mrr_at_10".into(), mrr / count);
    metrics.insert("ndcg_at_10".into(), ndcg / count);
    metrics.insert(
        "evidence_coverage".into(),
        if evidence_total == 0 {
            1.0
        } else {
            evidence_valid as f64 / evidence_total as f64
        },
    );
    metrics.insert("queries".into(), queries.len() as f64);
    Ok((metrics, failures))
}

fn eval_temporal() -> Result<(BTreeMap<String, f64>, Vec<String>)> {
    let vault = TempVault::new("temporal")?;
    vault.write(
        "A.md",
        &note_yaml(
            &[
                claim(
                    "user",
                    "exchange",
                    "Binance",
                    Some("2026-01-01"),
                    Some("2026-03-01"),
                ),
                claim("project", "status", "planning", Some("2025-01-01"), None),
            ],
            Value::Null,
            Value::Null,
        ),
    )?;
    let mut first = vault.service("2026-01-15T00:00:00Z")?;
    first.ingest(false, false)?;
    vault.write(
        "B.md",
        &note_yaml(
            &[claim("user", "exchange", "MEXC", Some("2026-03-01"), None)],
            Value::Null,
            Value::Null,
        ),
    )?;
    vault.write(
        "C.md",
        &note_yaml(
            &[claim(
                "project",
                "status",
                "launched",
                Some("2026-02-01"),
                None,
            )],
            Value::Null,
            Value::Null,
        ),
    )?;
    let mut second = vault.service("2026-04-01T00:00:00Z")?;
    second.ingest(false, false)?;
    let cases = vec![
        (
            "T-valid-binance",
            json!({"query": "Binance", "as_of": "2026-02-01"}),
            1u64,
        ),
        (
            "T-valid-binance-ended",
            json!({"query": "Binance", "as_of": "2026-04-01"}),
            0,
        ),
        (
            "T-valid-mexc",
            json!({"query": "MEXC", "as_of": "2026-04-01"}),
            1,
        ),
        (
            "T-knowledge-mexc-before",
            json!({"query": "MEXC", "as_of_knowledge": "2026-02-01", "status": "all"}),
            0,
        ),
        (
            "T-knowledge-mexc-after",
            json!({"query": "MEXC", "as_of_knowledge": "2026-05-01", "status": "all"}),
            1,
        ),
        (
            "T-late-arrival-known-later",
            json!({"query": "launched", "as_of_knowledge": "2026-01-15", "status": "all"}),
            0,
        ),
        (
            "T-late-arrival-valid",
            json!({"query": "launched", "as_of": "2026-02-15"}),
            1,
        ),
    ];
    let mut passed = 0;
    let mut failures = Vec::new();
    for (id, args, expected) in &cases {
        let result = call(&mut second, "memory_search", args.clone())?;
        let count = hits(&result).len() as u64;
        if count == *expected {
            passed += 1;
        } else {
            failures.push(format!("{id}: expected {expected}, got {count}"));
        }
    }
    let mut metrics = BTreeMap::new();
    metrics.insert(
        "temporal_accuracy".into(),
        passed as f64 / cases.len() as f64,
    );
    Ok((metrics, failures))
}

fn eval_contradictions(
    service: &mut MemoryService,
    expected: &[(String, String, String, String)],
) -> Result<(BTreeMap<String, f64>, Vec<String>)> {
    let result = call(
        service,
        "memory_contradictions",
        json!({"status": "open", "limit": 500}),
    )?;
    let items = result["items"].as_array().cloned().unwrap_or_default();
    let mut predicted = BTreeSet::new();
    for item in &items {
        let a = &item["a"];
        let b = &item["b"];
        let subject = a["subject"].as_str().unwrap_or("");
        let predicate = a["predicate"].as_str().unwrap_or("");
        let mut objects = [
            a["object"].as_str().unwrap_or("").to_string(),
            b["object"].as_str().unwrap_or("").to_string(),
        ];
        objects.sort();
        predicted.insert((
            subject.to_string(),
            predicate.to_string(),
            objects[0].clone(),
            objects[1].clone(),
        ));
    }
    let expected: BTreeSet<_> = expected
        .iter()
        .map(|(subject, predicate, a, b)| {
            let mut objects = [a.clone(), b.clone()];
            objects.sort();
            (
                subject.clone(),
                predicate.clone(),
                objects[0].clone(),
                objects[1].clone(),
            )
        })
        .collect();
    let true_positive = predicted.intersection(&expected).count() as f64;
    let false_positive = predicted.difference(&expected).count() as f64;
    let false_negative = expected.difference(&predicted).count() as f64;
    let precision = if true_positive + false_positive == 0.0 {
        1.0
    } else {
        true_positive / (true_positive + false_positive)
    };
    let recall = if true_positive + false_negative == 0.0 {
        1.0
    } else {
        true_positive / (true_positive + false_negative)
    };
    let f1 = if precision + recall == 0.0 {
        0.0
    } else {
        2.0 * precision * recall / (precision + recall)
    };
    let false_rate = if predicted.is_empty() {
        0.0
    } else {
        false_positive / predicted.len() as f64
    };
    let mut metrics = BTreeMap::new();
    metrics.insert("contradiction_precision".into(), precision);
    metrics.insert("contradiction_recall".into(), recall);
    metrics.insert("contradiction_f1".into(), f1);
    metrics.insert("false_contradiction_rate".into(), false_rate);
    let mut failures = Vec::new();
    if false_negative > 0.0 {
        failures.push(format!("missed contradictions: {false_negative}"));
    }
    if false_positive > 0.0 {
        failures.push(format!("spurious contradictions: {false_positive}"));
    }
    Ok((metrics, failures))
}

fn eval_stale() -> Result<(BTreeMap<String, f64>, Vec<String>)> {
    let vault = TempVault::new("stale")?;
    vault.write(
        "Stale.md",
        &note_yaml(
            &[claim("user", "uses", "Original", None, None)],
            Value::Null,
            Value::Null,
        ),
    )?;
    vault.write(
        "Stable.md",
        &note_yaml(
            &[claim("user", "uses", "Untouched", None, None)],
            Value::Null,
            Value::Null,
        ),
    )?;
    let mut service = vault.service("2026-12-01T00:00:00Z")?;
    service.ingest(false, false)?;
    let found = call(&mut service, "memory_search", json!({"query": "Original"}))?;
    let hit = hits(&found).first().cloned().unwrap_or(Value::Null);
    let claim_id = hit["claim"]["claim_id"].as_str().unwrap_or("").to_string();
    vault.write(
        "Stale.md",
        &note_yaml(
            &[claim("user", "uses", "Changed", None, None)],
            Value::Null,
            Value::Null,
        ),
    )?;
    let _ = call(&mut service, "memory_status", json!({}))?;
    let evidence = call(
        &mut service,
        "memory_evidence",
        json!({"claim_id": claim_id}),
    )?;
    let stale = evidence["assertions"]
        .as_array()
        .map(|rows| rows.iter().any(|row| row["status"] == "stale"))
        .unwrap_or(false);
    let stable = call(&mut service, "memory_search", json!({"query": "Untouched"}))?;
    let stable_ok = hits(&stable)
        .iter()
        .all(|hit| hit["claim"]["evidence"]["status"] == "valid");
    let mut metrics = BTreeMap::new();
    metrics.insert(
        "stale_detection_accuracy".into(),
        if stale { 1.0 } else { 0.0 },
    );
    let mut failures = Vec::new();
    if !stale {
        failures.push("changed source was not marked stale".into());
    }
    if !stable_ok {
        failures.push("unrelated evidence was marked stale".into());
    }
    Ok((metrics, failures))
}

fn eval_context(
    service: &mut MemoryService,
    queries: &[GoldQuery],
) -> Result<(BTreeMap<String, f64>, Vec<String>)> {
    let mut cases = 0usize;
    let mut passed = 0usize;
    let mut evidence_items = 0usize;
    let mut evidence_with_citation = 0usize;
    let mut failures = Vec::new();
    for query in queries.iter().take(10) {
        for budget in [40u64, 80, 160] {
            cases += 1;
            let result = call(
                service,
                "memory_context",
                json!({"query": query.query, "budget": budget}),
            )?;
            let tokens = result["tokens"].as_u64().unwrap_or(0);
            let items = result["items"].as_array().cloned().unwrap_or_default();
            let mut ids = BTreeSet::new();
            let unique = items
                .iter()
                .all(|item| ids.insert(item["id"].as_str().unwrap_or("")));
            let mut citations = true;
            for item in &items {
                if item["level"] == "claim" {
                    evidence_items += 1;
                    if item["evidence"]
                        .as_array()
                        .is_some_and(|evidence| !evidence.is_empty())
                    {
                        evidence_with_citation += 1;
                    } else {
                        citations = false;
                    }
                }
            }
            if tokens <= budget && unique && citations {
                passed += 1;
            } else if failures.len() < 10 {
                failures.push(format!(
                    "{}: budget={budget} tokens={tokens} unique={unique} citations={citations}",
                    query.id
                ));
            }
        }
    }
    let mut metrics = BTreeMap::new();
    metrics.insert(
        "context_budget_compliance".into(),
        passed as f64 / cases.max(1) as f64,
    );
    metrics.insert(
        "context_evidence_coverage".into(),
        if evidence_items == 0 {
            1.0
        } else {
            evidence_with_citation as f64 / evidence_items as f64
        },
    );
    Ok((metrics, failures))
}

fn eval_summaries(service: &mut MemoryService) -> Result<(BTreeMap<String, f64>, Vec<String>)> {
    let snapshot = service.snapshot()?;
    let summaries = snapshot["summaries"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let ids: BTreeSet<String> = summaries
        .iter()
        .filter_map(|summary| summary["id"].as_str().map(str::to_string))
        .collect();
    let mut checks = 0usize;
    let mut passed = 0usize;
    let mut failures = Vec::new();
    for summary in &summaries {
        checks += 1;
        let text_ok = summary["text"]
            .as_str()
            .is_some_and(|text| !text.is_empty());
        let hash_ok = summary["dependency_hash"]
            .as_str()
            .is_some_and(|hash| !hash.is_empty());
        let children = summary["children"].as_array().cloned().unwrap_or_default();
        let children_ok = summary["level"] != 0
            || (!children.is_empty()
                && children
                    .iter()
                    .all(|child| child.as_str().is_some_and(|child| ids.contains(child))));
        if text_ok && hash_ok && children_ok {
            passed += 1;
        } else if failures.len() < 5 {
            failures.push(format!(
                "summary {}: text={text_ok} hash={hash_ok} children={children_ok}",
                summary["id"].as_str().unwrap_or("?")
            ));
        }
    }
    let mut metrics = BTreeMap::new();
    metrics.insert(
        "summary_faithfulness".into(),
        passed as f64 / checks.max(1) as f64,
    );
    Ok((metrics, failures))
}

fn eval_rebuild(service: &mut MemoryService) -> Result<(BTreeMap<String, f64>, Vec<String>)> {
    let before = service.engine().logical_hash()?;
    let _ = call(
        service,
        "memory_rebuild",
        json!({"force": true, "prune": true}),
    )?;
    let after = service.engine().logical_hash()?;
    let mut metrics = BTreeMap::new();
    metrics.insert(
        "rebuild_equivalence".into(),
        if before == after { 1.0 } else { 0.0 },
    );
    let mut failures = Vec::new();
    if before != after {
        failures.push(format!("logical hash changed: {before} -> {after}"));
    }
    Ok((metrics, failures))
}

fn eval_determinism(
    service: &mut MemoryService,
    queries: &[GoldQuery],
) -> Result<(BTreeMap<String, f64>, Vec<String>)> {
    let mut checks = 0usize;
    let mut passed = 0usize;
    let mut failures = Vec::new();
    for query in queries.iter().take(10) {
        let mut signatures = Vec::new();
        for _ in 0..5 {
            let result = call(
                service,
                "memory_search",
                json!({"query": query.query, "limit": 10}),
            )?;
            let signature = hits(&result)
                .iter()
                .map(|hit| hit["claim"]["claim_id"].as_str().unwrap_or("").to_string())
                .collect::<Vec<_>>();
            signatures.push(signature);
        }
        checks += 1;
        if signatures.windows(2).all(|pair| pair[0] == pair[1]) {
            passed += 1;
        } else if failures.len() < 5 {
            failures.push(format!("{}: ranking is not deterministic", query.id));
        }
    }
    let mut metrics = BTreeMap::new();
    metrics.insert(
        "ranking_determinism".into(),
        passed as f64 / checks.max(1) as f64,
    );
    Ok((metrics, failures))
}

fn eval_security() -> Result<(BTreeMap<String, f64>, Vec<String>)> {
    let mut checks = 0usize;
    let mut passed = 0usize;
    let mut failures = Vec::new();

    let vault = TempVault::new("security")?;
    vault.write(
        "A.md",
        &note_yaml(
            &[claim("user", "uses", "Rust", None, None)],
            Value::Null,
            Value::Null,
        ),
    )?;
    let mut service = vault.service("2026-12-01T00:00:00Z")?;
    service.ingest(false, false)?;
    checks += 1;
    let hostile = call(
        &mut service,
        "memory_search",
        json!({"query": "x'; DROP TABLE claims; --"}),
    )?;
    let status = call(&mut service, "memory_status", json!({}))?;
    if hostile["hits"].is_array() && status["claims"] == 1 {
        passed += 1;
    } else {
        failures.push("hostile query damaged or confused storage".into());
    }

    let malformed = TempVault::new("malformed")?;
    malformed.write("Broken.md", "---\nvaultorium: [\n---\n")?;
    let mut service = malformed.service("2026-12-01T00:00:00Z")?;
    checks += 1;
    let report = service.ingest(false, false)?;
    if !report.errors.is_empty() {
        passed += 1;
    } else {
        failures.push("malformed frontmatter was accepted".into());
    }

    let oversized = TempVault::new("oversized")?;
    oversized.write("Big.md", &"x".repeat(4096))?;
    let mut config = MemoryConfig {
        auto_index: false,
        ..MemoryConfig::default()
    };
    config.max_note_bytes = 1024;
    let mut service = oversized.service_with("2026-12-01T00:00:00Z", config)?;
    checks += 1;
    let report = service.ingest(false, false)?;
    if report.errors.iter().any(|error| error.contains("above")) {
        passed += 1;
    } else {
        failures.push("oversized source was not rejected".into());
    }

    #[cfg(unix)]
    {
        let linked = TempVault::new("symlink")?;
        let outside = TempVault::new("outside")?;
        outside.write("secret.md", "# secret\n")?;
        std::os::unix::fs::symlink(outside.path.join("secret.md"), linked.path.join("link.md"))?;
        let mut service = linked.service("2026-12-01T00:00:00Z")?;
        checks += 1;
        let report = service.ingest(false, false)?;
        if report.documents_seen == 0 {
            passed += 1;
        } else {
            failures.push("symlink was followed".into());
        }
    }

    let mut metrics = BTreeMap::new();
    metrics.insert(
        "security_pass_rate".into(),
        passed as f64 / checks.max(1) as f64,
    );
    Ok((metrics, failures))
}

fn rss_kib() -> u64 {
    let Ok(status) = fs::read_to_string("/proc/self/status") else {
        return 0;
    };
    for line in status.lines() {
        if let Some(value) = line.strip_prefix("VmRSS:") {
            return value
                .split_whitespace()
                .next()
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
        }
    }
    0
}

fn peak_rss_kib() -> u64 {
    let Ok(status) = fs::read_to_string("/proc/self/status") else {
        return 0;
    };
    for line in status.lines() {
        if let Some(value) = line.strip_prefix("VmHWM:") {
            return value
                .split_whitespace()
                .next()
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
        }
    }
    0
}

fn percentile(values: &mut [u128], percentile: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_unstable();
    let index = ((values.len() - 1) as f64 * percentile).round() as usize;
    values[index] as f64 / 1_000_000.0
}

fn dataset_report(
    name: &str,
    hash: String,
    notes: usize,
    claims: usize,
    metrics: BTreeMap<String, f64>,
    failures: Vec<String>,
) -> DatasetMetrics {
    DatasetMetrics {
        name: name.into(),
        dataset_hash: hash,
        notes,
        claims,
        metrics,
        failures,
    }
}

fn run_dev(
    mode: VesMode,
    output: &mut Vec<DatasetMetrics>,
    failures: &mut Vec<String>,
) -> Result<Value> {
    let mut resources = json!({});
    if mode == VesMode::Stress || mode == VesMode::Soak {
        return Ok(resources);
    }
    for (name, topics, notes_per_topic, per_note) in [
        (
            "dev",
            vec![
                "alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta", "theta",
            ],
            5,
            5,
        ),
        (
            "heldout",
            vec!["iota", "kappa", "lambda", "mu", "nu", "xi"],
            7,
            5,
        ),
    ] {
        let dataset = generate_dataset(name, &topics, notes_per_topic, per_note);
        let vault = TempVault::new(name)?;
        let hash = write_dataset(&vault, &dataset)?;
        let mut service = vault.service("2026-12-01T00:00:00Z")?;
        let baseline_rss = rss_kib();
        let started = Instant::now();
        let report = service.ingest(false, false)?;
        let ingest_ms = started.elapsed().as_secs_f64() * 1000.0;
        let rss = rss_kib();
        let snapshot = service.snapshot()?;
        let claim_count = snapshot["claims"].as_array().map(Vec::len).unwrap_or(0);
        let mut metrics = BTreeMap::new();
        let (retrieval, mut retrieval_failures) = eval_retrieval(&mut service, &dataset.queries)?;
        metrics.extend(retrieval);
        failures.append(&mut retrieval_failures);
        let (contradiction, mut contradiction_failures) =
            eval_contradictions(&mut service, &dataset.contradictions)?;
        metrics.extend(contradiction);
        failures.append(&mut contradiction_failures);
        let (summaries, mut summary_failures) = eval_summaries(&mut service)?;
        metrics.extend(summaries);
        failures.append(&mut summary_failures);
        let (rebuild, mut rebuild_failures) = eval_rebuild(&mut service)?;
        metrics.extend(rebuild);
        failures.append(&mut rebuild_failures);
        let (determinism, mut determinism_failures) =
            eval_determinism(&mut service, &dataset.queries)?;
        metrics.extend(determinism);
        failures.append(&mut determinism_failures);
        let (context, mut context_failures) = eval_context(&mut service, &dataset.queries)?;
        metrics.extend(context);
        failures.append(&mut context_failures);
        metrics.insert("ingest_ms".into(), ingest_ms);
        metrics.insert("rss_kib".into(), rss as f64);
        metrics.insert(
            "rss_delta_kib".into(),
            rss.saturating_sub(baseline_rss) as f64,
        );
        metrics.insert("peak_rss_kib".into(), peak_rss_kib() as f64);
        metrics.insert("documents_seen".into(), report.documents_seen as f64);
        output.push(dataset_report(
            name,
            hash,
            report.documents_seen,
            claim_count,
            metrics,
            Vec::new(),
        ));
        if name == "dev" {
            resources = json!({
                "dev_ingest_ms": ingest_ms,
                "dev_rss_kib": rss,
                "dev_rss_delta_kib": rss.saturating_sub(baseline_rss),
                "dev_peak_rss_kib": peak_rss_kib(),
                "dev_database_bytes": service.engine().db_bytes(),
            });
        }
    }
    let (temporal, mut temporal_failures) = eval_temporal()?;
    let (stale, mut stale_failures) = eval_stale()?;
    let (security, mut security_failures) = eval_security()?;
    let mut special = BTreeMap::new();
    special.extend(temporal);
    special.extend(stale);
    special.extend(security);
    failures.append(&mut temporal_failures);
    failures.append(&mut stale_failures);
    failures.append(&mut security_failures);
    output.push(dataset_report(
        "special",
        String::new(),
        0,
        0,
        special,
        Vec::new(),
    ));
    Ok(resources)
}

fn run_stress(output: &mut Vec<DatasetMetrics>, failures: &mut Vec<String>) -> Result<Value> {
    let mut resources = json!({});
    let only = std::env::var("VES_STRESS_SCALE").ok();
    for (name, notes, per_note) in [
        ("500", 25usize, 20usize),
        ("10k", 400usize, 25usize),
        ("50k", 1000usize, 50usize),
        ("100k", 2000usize, 50usize),
    ] {
        if let Some(only) = &only
            && only != name
        {
            continue;
        }
        eprintln!("[ves] {name}: writing {notes} notes");
        let vault = TempVault::new(name)?;
        let mut hasher = String::new();
        for note in 0..notes {
            let mut text = String::from("---\nvaultorium:\n  claims:\n");
            for item in 0..per_note {
                text.push_str(&format!(
                    "    - subject: user\n      predicate: processes\n      object: task{note}item{item}\n"
                ));
            }
            text.push_str("---\n\n# Scale\n");
            let path = format!("Scale/Note{note}.md");
            vault.write(&path, &text)?;
            hasher.push_str(&path);
            hasher.push('\0');
            hasher.push_str(&text);
            hasher.push('\0');
        }
        let hash = hash_str(&hasher);
        eprintln!("[ves] {name}: opening index");
        let mut service = vault.service("2026-12-01T00:00:00Z")?;
        let baseline = rss_kib();
        eprintln!("[ves] {name}: indexing");
        let started = Instant::now();
        service.ingest(false, false)?;
        let ingest_ms = started.elapsed().as_secs_f64() * 1000.0;
        eprintln!("[ves] {name}: indexed in {ingest_ms:.0} ms");
        let rss = rss_kib();
        let peak_index = peak_rss_kib();
        let snapshot = service.snapshot()?;
        let claims = snapshot["claims"].as_array().map(Vec::len).unwrap_or(0);
        drop(snapshot);
        eprintln!("[ves] {name}: searching");
        let mut latencies = Vec::new();
        let queries = 100usize.min(notes);
        for note in 0..queries {
            let started = Instant::now();
            let result = call(
                &mut service,
                "memory_search",
                json!({"query": format!("task{note}"), "limit": 20}),
            )?;
            let _ = hits(&result).len();
            latencies.push(started.elapsed().as_nanos());
        }
        let p95 = percentile(&mut latencies, 0.95);
        let steady = rss_kib();
        let peak = peak_rss_kib();
        let mut metrics = BTreeMap::new();
        metrics.insert("index_ms".into(), ingest_ms);
        metrics.insert("rss_kib".into(), rss as f64);
        metrics.insert("steady_rss_kib".into(), steady as f64);
        metrics.insert("peak_index_rss_kib".into(), peak_index as f64);
        metrics.insert("rss_delta_kib".into(), rss.saturating_sub(baseline) as f64);
        metrics.insert("peak_rss_kib".into(), peak as f64);
        metrics.insert("search_p95_ms".into(), p95);
        metrics.insert("database_bytes".into(), service.engine().db_bytes() as f64);
        resources[name] = json!({
            "index_ms": ingest_ms,
            "rss_kib": rss,
            "steady_rss_kib": steady,
            "peak_index_rss_kib": peak_index,
            "rss_delta_kib": rss.saturating_sub(baseline),
            "peak_rss_kib": peak,
            "search_p95_ms": p95,
            "database_bytes": service.engine().db_bytes(),
        });
        output.push(dataset_report(
            name,
            hash,
            notes,
            claims,
            metrics,
            Vec::new(),
        ));
        let limit_ms = if notes >= 2000 { 300_000.0 } else { 60_000.0 };
        if ingest_ms > limit_ms {
            failures.push(format!("{name}: ingestion took {ingest_ms:.0} ms"));
        }
    }
    Ok(resources)
}

fn run_soak(seconds: u64, output: &mut Vec<DatasetMetrics>) -> Result<Value> {
    let dataset = generate_dataset("soak", &["alpha", "beta", "gamma"], 3, 5);
    let vault = TempVault::new("soak")?;
    let hash = write_dataset(&vault, &dataset)?;
    let mut service = vault.service("2026-12-01T00:00:00Z")?;
    service.ingest(false, false)?;
    let started = Instant::now();
    let mut samples = Vec::new();
    let mut queries = 0u64;
    while started.elapsed() < Duration::from_secs(seconds) {
        let query = &dataset.queries[(queries as usize) % dataset.queries.len()];
        let _ = call(
            &mut service,
            "memory_search",
            json!({"query": query.query, "limit": 10}),
        )?;
        let _ = call(
            &mut service,
            "memory_context",
            json!({"query": query.query, "budget": 80}),
        )?;
        queries += 1;
        if queries.is_multiple_of(50) {
            samples.push(rss_kib());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    samples.push(rss_kib());
    let first = samples.iter().take(5).copied().collect::<Vec<_>>();
    let last = samples.iter().rev().take(5).copied().collect::<Vec<_>>();
    let average = |values: &[u64]| {
        if values.is_empty() {
            0.0
        } else {
            values.iter().sum::<u64>() as f64 / values.len() as f64
        }
    };
    let start = average(&first);
    let end = average(&last);
    let growth = if start == 0.0 {
        0.0
    } else {
        ((end - start) / start).max(0.0)
    };
    let mut metrics = BTreeMap::new();
    metrics.insert("soak_seconds".into(), seconds as f64);
    metrics.insert("soak_queries".into(), queries as f64);
    metrics.insert("soak_rss_start_kib".into(), start);
    metrics.insert("soak_rss_end_kib".into(), end);
    metrics.insert("soak_growth".into(), growth);
    output.push(dataset_report(
        "soak",
        hash,
        dataset.notes.len(),
        0,
        metrics,
        Vec::new(),
    ));
    Ok(json!({
        "soak_seconds": seconds,
        "soak_queries": queries,
        "soak_rss_start_kib": start,
        "soak_rss_end_kib": end,
        "soak_growth": growth,
    }))
}

fn metadata(mode: VesMode) -> Value {
    let command = |program: &str, args: &[&str]| -> Option<String> {
        Command::new(program)
            .args(args)
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
    };
    let cpu = fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|text| {
            text.lines()
                .find(|line| line.starts_with("model name"))
                .and_then(|line| line.split(':').nth(1))
                .map(|value| value.trim().to_string())
        })
        .unwrap_or_default();
    json!({
        "ves_version": VES_VERSION,
        "mode": mode.name(),
        "git_commit": command("git", &["rev-parse", "HEAD"]),
        // The raw status can name local files, so only the boolean is kept.
        "git_dirty": command("git", &["status", "--porcelain"]).is_some_and(|status| !status.is_empty()),
        "rustc": command("rustc", &["--version"]),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "cpu": cpu,
        "profile": if cfg!(debug_assertions) { "debug" } else { "release" },
        "started_at": format(chrono::Utc::now()),
    })
}

fn gates_for(datasets: &[DatasetMetrics], resources: &Value, mode: VesMode) -> Vec<Gate> {
    let metric = |name: &str| -> Option<f64> {
        datasets
            .iter()
            .find_map(|dataset| dataset.metrics.get(name).copied())
    };
    let mut gates = Vec::new();
    let mut add = |name: &str, value: Option<f64>, threshold: &str, pass: bool, detail: &str| {
        gates.push(Gate {
            name: name.into(),
            value: value.unwrap_or(0.0),
            threshold: threshold.into(),
            passed: value.is_some() && pass,
            detail: detail.into(),
        });
    };
    if mode != VesMode::Stress && mode != VesMode::Soak {
        add(
            "precision_at_5",
            metric("precision_at_5"),
            ">= 0.80",
            metric("precision_at_5").is_some_and(|value| value >= 0.80),
            "dev dataset retrieval",
        );
        add(
            "recall_at_5",
            metric("recall_at_5"),
            ">= 0.80",
            metric("recall_at_5").is_some_and(|value| value >= 0.80),
            "dev dataset retrieval",
        );
        add(
            "mrr_at_10",
            metric("mrr_at_10"),
            ">= 0.75",
            metric("mrr_at_10").is_some_and(|value| value >= 0.75),
            "dev dataset retrieval",
        );
        add(
            "ndcg_at_10",
            metric("ndcg_at_10"),
            ">= 0.75",
            metric("ndcg_at_10").is_some_and(|value| value >= 0.75),
            "dev dataset retrieval",
        );
        add(
            "evidence_coverage",
            metric("evidence_coverage"),
            "= 1.00",
            metric("evidence_coverage").is_some_and(|value| value >= 0.999),
            "retrieved hits carry valid evidence",
        );
        add(
            "temporal_accuracy",
            metric("temporal_accuracy"),
            ">= 0.95",
            metric("temporal_accuracy").is_some_and(|value| value >= 0.95),
            "valid-time and knowledge-time cases",
        );
        add(
            "contradiction_f1",
            metric("contradiction_f1"),
            ">= 0.80",
            metric("contradiction_f1").is_some_and(|value| value >= 0.80),
            "scoped functional contradictions",
        );
        add(
            "false_contradiction_rate",
            metric("false_contradiction_rate"),
            "<= 0.05",
            metric("false_contradiction_rate").is_some_and(|value| value <= 0.05),
            "non-overlapping and multi-valued claims stay compatible",
        );
        add(
            "stale_detection_accuracy",
            metric("stale_detection_accuracy"),
            ">= 0.90",
            metric("stale_detection_accuracy").is_some_and(|value| value >= 0.90),
            "changed source detected, unrelated evidence untouched",
        );
        add(
            "rebuild_equivalence",
            metric("rebuild_equivalence"),
            "= 1.00",
            metric("rebuild_equivalence").is_some_and(|value| value >= 0.999),
            "force rebuild matches incremental state",
        );
        add(
            "ranking_determinism",
            metric("ranking_determinism"),
            "= 1.00",
            metric("ranking_determinism").is_some_and(|value| value >= 0.999),
            "five repeated searches return the same order",
        );
        add(
            "context_budget_compliance",
            metric("context_budget_compliance"),
            "= 1.00",
            metric("context_budget_compliance").is_some_and(|value| value >= 0.999),
            "tokens never exceed the requested budget",
        );
        add(
            "context_evidence_coverage",
            metric("context_evidence_coverage"),
            "= 1.00",
            metric("context_evidence_coverage").is_some_and(|value| value >= 0.999),
            "every selected claim has a citation",
        );
        add(
            "summary_faithfulness",
            metric("summary_faithfulness"),
            "= 1.00",
            metric("summary_faithfulness").is_some_and(|value| value >= 0.999),
            "summary nodes carry text, dependencies and children",
        );
        add(
            "security_pass_rate",
            metric("security_pass_rate"),
            "= 1.00",
            metric("security_pass_rate").is_some_and(|value| value >= 0.999),
            "hostile queries, malformed and oversized inputs, symlinks",
        );
    }
    if mode == VesMode::Stress || mode == VesMode::All {
        let value = |name: &str| -> Option<f64> {
            datasets
                .iter()
                .find(|dataset| dataset.name == "10k")
                .and_then(|dataset| dataset.metrics.get(name).copied())
        };
        if datasets.iter().any(|dataset| dataset.name == "dev") {
            add(
                "engine_rss_200_claims",
                metric("rss_kib"),
                "<= 15360 KiB",
                metric("rss_kib").is_some_and(|value| value <= 15.0 * 1024.0),
                "dev dataset process RSS",
            );
        }
        add(
            "engine_rss_10k",
            value("rss_kib"),
            "<= 25600 KiB",
            value("rss_kib").is_some_and(|value| value <= 25.0 * 1024.0),
            "10k claim process RSS",
        );
        add(
            "engine_rss_50k",
            datasets
                .iter()
                .find(|dataset| dataset.name == "50k")
                .and_then(|dataset| dataset.metrics.get("rss_kib").copied()),
            "<= 65536 KiB",
            datasets
                .iter()
                .find(|dataset| dataset.name == "50k")
                .and_then(|dataset| dataset.metrics.get("rss_kib").copied())
                .is_some_and(|value| value <= 64.0 * 1024.0),
            "50k claim process RSS",
        );
        add(
            "search_p95_10k",
            value("search_p95_ms"),
            "<= 100 ms",
            value("search_p95_ms").is_some_and(|value| value <= 100.0),
            "warm retrieval at 10k claims",
        );
        add(
            "index_10k",
            value("index_ms"),
            "<= 60000 ms",
            value("index_ms").is_some_and(|value| value <= 60_000.0),
            "full index of 10k claims",
        );
        let stress_metric = |dataset: &str, metric_name: &str| -> Option<f64> {
            datasets
                .iter()
                .find(|entry| entry.name == dataset)
                .and_then(|entry| entry.metrics.get(metric_name).copied())
        };
        add(
            "engine_rss_500",
            stress_metric("500", "rss_kib"),
            "<= 15360 KiB",
            stress_metric("500", "rss_kib").is_some_and(|value| value <= 15.0 * 1024.0),
            "500 claim process RSS",
        );
        add(
            "index_100k",
            stress_metric("100k", "index_ms"),
            "<= 300000 ms",
            stress_metric("100k", "index_ms").is_some_and(|value| value <= 300_000.0),
            "full index of 100k claims",
        );
        add(
            "engine_peak_rss_100k",
            stress_metric("100k", "peak_index_rss_kib"),
            "<= 512 MiB",
            stress_metric("100k", "peak_index_rss_kib")
                .is_some_and(|value| value <= 512.0 * 1024.0),
            "100k claim index-phase peak RSS regression bound",
        );
    }
    if mode == VesMode::Soak || mode == VesMode::All {
        let soak = datasets
            .iter()
            .find(|dataset| dataset.name == "soak")
            .and_then(|dataset| dataset.metrics.get("soak_growth").copied());
        add(
            "soak_growth",
            soak,
            "<= 0.05",
            soak.is_some_and(|value| value <= 0.05),
            "RSS growth over the soak window",
        );
    }
    let _ = resources;
    gates
}

fn render_markdown(report: &VesReport) -> String {
    let mut out = String::new();
    out.push_str("# Vaultorium Evaluation Suite\n\n");
    out.push_str(&format!("Mode: `{}`  \n", report.mode));
    out.push_str(&format!("Started: {}  \n", report.started_at));
    out.push_str(&format!("Finished: {}  \n", report.finished_at));
    out.push_str(&format!(
        "Overall: **{}**\n\n",
        if report.passed { "PASS" } else { "FAIL" }
    ));
    out.push_str("## Gates\n\n| Gate | Value | Threshold | Result |\n|---|---:|---:|---|\n");
    for gate in &report.gates {
        out.push_str(&format!(
            "| {} | {:.4} | {} | {} |\n",
            gate.name,
            gate.value,
            gate.threshold,
            if gate.passed { "PASS" } else { "FAIL" }
        ));
    }
    out.push_str("\n## Datasets\n\n");
    for dataset in &report.datasets {
        out.push_str(&format!(
            "### {} ({} notes, {} claims)\n\n",
            dataset.name, dataset.notes, dataset.claims
        ));
        out.push_str("| Metric | Value |\n|---|---:|\n");
        for (name, value) in &dataset.metrics {
            out.push_str(&format!("| {name} | {value:.4} |\n"));
        }
        if !dataset.failures.is_empty() {
            out.push_str("\nFailures:\n");
            for failure in &dataset.failures {
                out.push_str(&format!("- {failure}\n"));
            }
        }
        out.push('\n');
    }
    if !report.regressions.is_empty() {
        out.push_str("## Regressions\n\n");
        for regression in &report.regressions {
            out.push_str(&format!("- {regression}\n"));
        }
    }
    if !report.failures.is_empty() {
        out.push_str("## Failures\n\n");
        for failure in &report.failures {
            out.push_str(&format!("- {failure}\n"));
        }
    }
    out.push_str("\n## Metadata\n\n```json\n");
    out.push_str(&serde_json::to_string_pretty(&report.metadata).unwrap_or_default());
    out.push_str("\n```\n");
    out
}

fn compare_baseline(report: &VesReport, path: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(baseline) = serde_json::from_str::<Value>(&text) else {
        return vec!["baseline: file is not valid JSON".into()];
    };
    let mut regressions = Vec::new();
    if let Some(gates) = baseline["gates"].as_array() {
        for old in gates {
            let name = old["name"].as_str().unwrap_or("");
            let Some(now) = report.gates.iter().find(|gate| gate.name == name) else {
                continue;
            };
            if old["passed"].as_bool() == Some(true) && !now.passed {
                regressions.push(format!(
                    "gate {name}: passed -> failed (value {:.4})",
                    now.value
                ));
            }
        }
    }
    let higher_is_better = [
        "precision_at_5",
        "recall_at_5",
        "mrr_at_10",
        "ndcg_at_10",
        "evidence_coverage",
        "temporal_accuracy",
        "contradiction_f1",
        "contradiction_precision",
        "contradiction_recall",
        "stale_detection_accuracy",
        "rebuild_equivalence",
        "ranking_determinism",
        "context_budget_compliance",
        "context_evidence_coverage",
        "summary_faithfulness",
        "security_pass_rate",
    ];
    let lower_is_better = [
        "false_contradiction_rate",
        "rss_kib",
        "peak_rss_kib",
        "search_p95_ms",
        "index_ms",
        "soak_growth",
    ];
    for old in baseline["datasets"].as_array().cloned().unwrap_or_default() {
        let name = old["name"].as_str().unwrap_or("");
        let Some(now) = report.datasets.iter().find(|dataset| dataset.name == name) else {
            continue;
        };
        let old_hash = old["dataset_hash"].as_str().unwrap_or("");
        if !old_hash.is_empty() && old_hash != now.dataset_hash {
            // The fixture changed, so the recorded metrics describe a different
            // input. Say that instead of reporting phantom metric regressions.
            regressions.push(format!(
                "{name}: fixture changed ({old_hash} -> {}); re-baseline with VES_UPDATE_BASELINE=1",
                now.dataset_hash
            ));
            continue;
        }
        let Some(metrics) = old["metrics"].as_object() else {
            continue;
        };
        for (key, old_value) in metrics {
            let Some(old_value) = old_value.as_f64() else {
                continue;
            };
            let Some(new_value) = now.metrics.get(key).copied() else {
                continue;
            };
            if higher_is_better.contains(&key.as_str()) && new_value + 0.02 < old_value {
                regressions.push(format!("{name}.{key}: {old_value:.4} -> {new_value:.4}"));
            }
            let tolerance = if key == "rss_kib" || key == "peak_rss_kib" {
                1.25
            } else {
                1.10
            };
            if lower_is_better.contains(&key.as_str()) && new_value > old_value * tolerance + 0.0001
            {
                regressions.push(format!("{name}.{key}: {old_value:.4} -> {new_value:.4}"));
            }
        }
    }
    regressions
}

pub fn run(mode: VesMode, output_dir: &Path, soak_seconds: u64) -> Result<VesReport> {
    let started_at = format(chrono::Utc::now());
    let metadata = metadata(mode);
    let mut datasets = Vec::new();
    let mut failures = Vec::new();
    let resources = match mode {
        VesMode::Quick | VesMode::Full | VesMode::All => {
            run_dev(mode, &mut datasets, &mut failures)?
        }
        _ => json!({}),
    };
    let mut stress_resources = json!({});
    if mode == VesMode::Stress || mode == VesMode::All {
        stress_resources = run_stress(&mut datasets, &mut failures)?;
    }
    let mut soak_resources = json!({});
    if mode == VesMode::Soak || mode == VesMode::All {
        soak_resources = run_soak(soak_seconds, &mut datasets)?;
    }
    let gates = gates_for(&datasets, &resources, mode);
    let baseline_path = output_dir
        .parent()
        .map(|parent| parent.join("baselines").join("v1.json"));
    let mut passed = gates.iter().all(|gate| gate.passed);
    let mut regressions = Vec::new();
    if let Some(baseline_path) = &baseline_path
        && baseline_path.is_file()
        && std::env::var("VES_UPDATE_BASELINE").is_err()
    {
        let mut report = VesReport {
            ves_version: VES_VERSION.into(),
            mode: mode.name().into(),
            started_at: started_at.clone(),
            finished_at: format(chrono::Utc::now()),
            metadata: metadata.clone(),
            datasets,
            gates,
            passed,
            resources: json!({
                "dev": resources,
                "stress": stress_resources,
                "soak": soak_resources,
            }),
            failures,
            regressions: Vec::new(),
        };
        regressions = compare_baseline(&report, baseline_path);
        if !regressions.is_empty() {
            passed = false;
            report.failures.extend(regressions.iter().cloned());
        }
        report.regressions = regressions;
        report.passed = passed;
        return finish(report, output_dir, Some(baseline_path));
    }
    let report = VesReport {
        ves_version: VES_VERSION.into(),
        mode: mode.name().into(),
        started_at,
        finished_at: format(chrono::Utc::now()),
        metadata,
        datasets,
        gates,
        passed,
        resources: json!({
            "dev": resources,
            "stress": stress_resources,
            "soak": soak_resources,
        }),
        failures,
        regressions,
    };
    finish(report, output_dir, baseline_path.as_deref())
}

fn finish(
    mut report: VesReport,
    output_dir: &Path,
    baseline_path: Option<&Path>,
) -> Result<VesReport> {
    report.passed = report.passed && report.regressions.is_empty();
    fs::create_dir_all(output_dir)?;
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
    let json_path = output_dir.join(format!("ves-{}-{stamp}.json", report.mode));
    let md_path = output_dir.join(format!("ves-{}-{stamp}.md", report.mode));
    fs::write(&json_path, serde_json::to_string_pretty(&report)?)?;
    fs::write(&md_path, render_markdown(&report))?;
    if let Some(baseline_path) = baseline_path
        && std::env::var("VES_UPDATE_BASELINE").is_ok()
    {
        if let Some(parent) = baseline_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(baseline_path, serde_json::to_string_pretty(&report)?)?;
    }
    Ok(report)
}

pub fn gates_pass(report: &VesReport) -> bool {
    report.gates.iter().all(|gate| gate.passed)
}
