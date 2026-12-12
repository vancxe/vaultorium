//! Context budget matrix and selective summary invalidation.

use std::collections::BTreeSet;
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

fn topic_note(topic: &str, count: usize, object_suffix: &str) -> String {
    let mut body = String::from("---\nvaultorium:\n  claims:\n");
    for index in 0..count {
        body.push_str(&format!(
            "    - subject: subject{index}\n      predicate: tracks\n      object: item{index}{object_suffix}\n      qualifiers:\n        topic: {topic}\n"
        ));
    }
    body.push_str(&format!("---\n\n# {topic}\n"));
    body
}

fn write_topic_note(dir: &Path, name: &str, topic: &str, count: usize) {
    fs::write(dir.join(name), topic_note(topic, count, "")).unwrap();
}

fn topic_summary_id(service: &mut MemoryService, topic: &str) -> String {
    let plan = service
        .dispatch(
            "memory_context_plan",
            json!({"query": topic, "budget": 4000}),
        )
        .unwrap();
    plan["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["level"] == "topic_summary")
        .unwrap_or_else(|| panic!("no topic summary for {topic}: {plan}"))["id"]
        .as_str()
        .unwrap()
        .to_string()
}

fn trace_nodes(service: &mut MemoryService, summary_id: &str) -> Vec<Value> {
    let traced = service
        .dispatch(
            "memory_trace",
            json!({"summary_id": summary_id, "max_depth": 2}),
        )
        .unwrap();
    traced["nodes"].as_array().unwrap().clone()
}

#[test]
fn context_budget_matrix_holds_across_budgets() {
    let dir = TempDir::new().unwrap();
    for note in 0..12 {
        write_topic_note(
            dir.path(),
            &format!("topic{note}.md"),
            &format!("topic{note}"),
            10,
        );
    }
    let mut service = open(dir.path());
    service.ingest(true, false).unwrap();
    service.dispatch("memory_consolidate", json!({})).unwrap();

    for budget in [1000u64, 2000, 4000, 8000, 16000] {
        let plan = service
            .dispatch(
                "memory_context_plan",
                json!({"query": "tracks", "budget": budget, "limit": 10}),
            )
            .unwrap();
        let planned = plan["planned_tokens"].as_u64().unwrap();
        assert!(planned <= budget, "budget {budget}: {plan}");
        let item_count = plan["item_count"].as_u64().unwrap() as usize;
        assert!(item_count > 0, "budget {budget}: {plan}");

        let legacy = service
            .dispatch(
                "memory_context",
                json!({"query": "tracks", "budget": budget}),
            )
            .unwrap();
        assert!(
            legacy["tokens"].as_u64().unwrap() <= budget,
            "budget {budget}: {legacy}"
        );

        let mut ids: Vec<String> = plan["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_str().unwrap().to_string())
            .collect();
        let mut excerpts: Vec<String> = Vec::new();
        let mut next = plan["cursor"].as_str().map(str::to_string);
        let mut pages = 0usize;
        while let Some(cursor) = next {
            let page = service
                .dispatch(
                    "memory_context_continue",
                    json!({"cursor": cursor, "limit": 25}),
                )
                .unwrap();
            assert_eq!(page["stale_cursor"], false, "budget {budget}: {page}");
            for item in page["items"].as_array().unwrap() {
                ids.push(item["id"].as_str().unwrap().to_string());
                for evidence in item["evidence"].as_array().unwrap() {
                    excerpts.push(evidence["excerpt_hash"].as_str().unwrap().to_string());
                }
            }
            pages += 1;
            assert!(pages < 20, "budget {budget}: cursor loop did not terminate");
            next = page["next_cursor"].as_str().map(str::to_string);
        }
        assert_eq!(ids.len(), item_count, "budget {budget}: paging lost items");
        let unique_ids: BTreeSet<&String> = ids.iter().collect();
        assert_eq!(
            unique_ids.len(),
            ids.len(),
            "budget {budget}: duplicate ids"
        );
        let unique_excerpts: BTreeSet<&String> = excerpts.iter().collect();
        assert_eq!(
            unique_excerpts.len(),
            excerpts.len(),
            "budget {budget}: duplicate excerpts"
        );
        let omitted = plan["omitted"].as_array().unwrap().len();
        println!(
            "budget={budget} planned_tokens={planned} items={item_count} returned={} pages={pages} omitted={omitted}",
            plan["items"].as_array().unwrap().len()
        );
    }
}

#[test]
fn source_edit_invalidates_only_affected_summaries() {
    let dir = TempDir::new().unwrap();
    write_topic_note(dir.path(), "alpha.md", "alpha", 3);
    write_topic_note(dir.path(), "beta.md", "beta", 3);
    let mut service = open(dir.path());
    service.ingest(true, false).unwrap();
    let consolidated = service.dispatch("memory_consolidate", json!({})).unwrap();
    let total = consolidated["summaries"].as_i64().unwrap();
    assert!(total >= 8, "{consolidated}");

    let alpha_id = topic_summary_id(&mut service, "alpha");
    let beta_id = topic_summary_id(&mut service, "beta");
    let alpha_summaries = trace_nodes(&mut service, &alpha_id).len() as i64;
    let beta_text = trace_nodes(&mut service, &beta_id)[0]["text"]
        .as_str()
        .unwrap()
        .to_string();

    // An on-disk edit is detected by revalidation, which marks only the summaries
    // that depend on the changed claims stale.
    fs::write(dir.path().join("alpha.md"), topic_note("alpha", 3, "-v2")).unwrap();
    service
        .dispatch("memory_verify_evidence", json!({}))
        .unwrap();

    let alpha_nodes = trace_nodes(&mut service, &alpha_id);
    assert_eq!(alpha_nodes[0]["status"], "stale", "{alpha_nodes:?}");
    let stale_clusters = alpha_nodes
        .iter()
        .filter(|node| node["level"] == 1 && node["status"] == "stale")
        .count();
    assert_eq!(stale_clusters, 3, "{alpha_nodes:?}");

    let beta_nodes = trace_nodes(&mut service, &beta_id);
    assert!(
        beta_nodes.iter().all(|node| node["status"] == "active"),
        "{beta_nodes:?}"
    );
    assert_eq!(
        beta_nodes[0]["text"], beta_text,
        "beta summary must not churn"
    );

    // Ingesting the edited note rebuilds only the affected topic.
    let ingested = service
        .dispatch("memory_source_ingest", json!({"path": "alpha.md"}))
        .unwrap();
    let rebuilt = ingested["report"]["summaries_rebuilt"].as_u64().unwrap() as i64;
    assert_eq!(rebuilt, alpha_summaries, "{ingested}");
    assert!(rebuilt < total, "{ingested}");

    let alpha_nodes = trace_nodes(&mut service, &alpha_id);
    assert_eq!(alpha_nodes[0]["status"], "active", "{alpha_nodes:?}");
    assert!(
        alpha_nodes[0]["text"]
            .as_str()
            .unwrap()
            .contains("item0-v2"),
        "{alpha_nodes:?}"
    );
    let beta_nodes = trace_nodes(&mut service, &beta_id);
    assert_eq!(
        beta_nodes[0]["text"], beta_text,
        "beta summary must stay stable"
    );
}

#[test]
fn added_claim_rebuilds_only_its_topic() {
    let dir = TempDir::new().unwrap();
    write_topic_note(dir.path(), "alpha.md", "alpha", 2);
    write_topic_note(dir.path(), "beta.md", "beta", 2);
    let mut service = open(dir.path());
    service.ingest(true, false).unwrap();
    service.dispatch("memory_consolidate", json!({})).unwrap();

    let beta_id = topic_summary_id(&mut service, "beta");
    let beta_text = trace_nodes(&mut service, &beta_id)[0]["text"]
        .as_str()
        .unwrap()
        .to_string();

    // Add a claim to alpha without touching its existing claims.
    let body = topic_note("alpha", 2, "").replace(
        "---\n\n# alpha\n",
        "    - subject: subject9\n      predicate: tracks\n      object: item9\n      qualifiers:\n        topic: alpha\n---\n\n# alpha\n",
    );
    fs::write(dir.path().join("alpha.md"), body).unwrap();

    let ingested = service
        .dispatch("memory_source_ingest", json!({"path": "alpha.md"}))
        .unwrap();
    assert!(
        ingested["report"]["summaries_rebuilt"].as_u64().unwrap() >= 1,
        "{ingested}"
    );

    let alpha_id = topic_summary_id(&mut service, "alpha");
    let alpha_nodes = trace_nodes(&mut service, &alpha_id);
    assert_eq!(alpha_nodes[0]["status"], "active", "{alpha_nodes:?}");
    assert!(
        alpha_nodes[0]["text"].as_str().unwrap().contains("item9"),
        "the added claim must appear in the topic summary: {alpha_nodes:?}"
    );
    assert_eq!(alpha_nodes.len(), 4, "{alpha_nodes:?}");

    let beta_nodes = trace_nodes(&mut service, &beta_id);
    assert_eq!(
        beta_nodes[0]["text"], beta_text,
        "beta summary must stay stable"
    );
}
