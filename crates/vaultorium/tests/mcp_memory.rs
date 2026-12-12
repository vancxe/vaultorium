mod common;

use std::fs;

use serde_json::json;
use tempfile::TempDir;

use common::{Mcp, core_binary};

#[test]
fn every_memory_tool_works_over_stdio_mcp() {
    let root = TempDir::new().unwrap();
    let vault = root.path().join("vault");
    fs::create_dir_all(&vault).unwrap();
    fs::write(
        vault.join("Note.md"),
        "---\nvaultorium:\n  claims:\n    - subject: user\n      predicate: uses\n      object: SQLite\n---\n\n# Note\n",
    )
    .unwrap();
    let config = root.path().join("config.toml");
    fs::write(
        &config,
        format!(
            "[server]\nallow_no_auth = true\ncore_bin = \"{}\"\nallowed_hosts = [\"127.0.0.1\", \"localhost\"]\n\n[memory]\nstore_dir = \".vaultorium/memories\"\n\n[[vaults]]\nalias = \"test\"\npath = \"{}\"\n",
            core_binary().display().to_string().replace('\\', "\\\\"),
            vault.display().to_string().replace('\\', "\\\\")
        ),
    )
    .unwrap();

    let mut mcp = Mcp::start(&config);
    let init = mcp.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "vaultorium-test", "version": "1" }
        }),
    );
    assert!(init.get("result").is_some(), "initialize: {init}");
    mcp.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

    let listed = mcp.request(2, "tools/list", json!({}));
    let names: Vec<String> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_string))
        .collect();
    for required in [
        "memory_search",
        "memory_recall",
        "memory_retain",
        "memory_correct",
        "memory_forget",
        "memory_evolution",
        "memory_timeline",
        "memory_entity",
        "memory_relations",
        "memory_evidence",
        "memory_contradictions",
        "memory_consolidate",
        "memory_context",
        "memory_status",
        "memory_rebuild",
        "memory_explain",
    ] {
        assert!(
            names.contains(&required.to_string()),
            "missing {required}: {names:?}"
        );
    }

    let status = mcp.tool(10, "memory_status", json!({}));
    assert_eq!(status["claims"], 1, "{status}");

    let search = mcp.tool(11, "memory_search", json!({"query": "SQLite"}));
    assert_eq!(search["hits"].as_array().unwrap().len(), 1, "{search}");
    let sqlite_claim = search["hits"][0]["claim"]["claim_id"]
        .as_str()
        .unwrap()
        .to_string();

    let recall = mcp.tool(12, "memory_recall", json!({"query": "SQLite"}));
    assert_eq!(recall["items"].as_array().unwrap().len(), 1, "{recall}");

    let retained = mcp.tool(
        13,
        "memory_retain",
        json!({
            "subject": "agent",
            "predicate": "decided",
            "object": "Rust",
            "note": "Keep the router in Rust."
        }),
    );
    let retained_claim = retained["claim_id"].as_str().unwrap().to_string();

    let corrected = mcp.tool(
        14,
        "memory_correct",
        json!({"claim_id": retained_claim, "object": "Go", "reason": "test correction"}),
    );
    let corrected_claim = corrected["claim_id"].as_str().unwrap().to_string();

    let evolution = mcp.tool(15, "memory_evolution", json!({"entity": "user"}));
    assert!(
        !evolution["items"].as_array().unwrap().is_empty(),
        "{evolution}"
    );
    let timeline = mcp.tool(16, "memory_timeline", json!({"entity": "user"}));
    assert!(
        !timeline["items"].as_array().unwrap().is_empty(),
        "{timeline}"
    );
    let entity = mcp.tool(17, "memory_entity", json!({"name": "user"}));
    assert_eq!(entity["entity"]["canonical"], "user", "{entity}");
    let relations = mcp.tool(18, "memory_relations", json!({"entity": "user"}));
    assert!(relations["edges"].is_array(), "{relations}");
    let evidence = mcp.tool(19, "memory_evidence", json!({"claim_id": sqlite_claim}));
    assert!(
        !evidence["assertions"].as_array().unwrap().is_empty(),
        "{evidence}"
    );
    let contradictions = mcp.tool(20, "memory_contradictions", json!({"status": "all"}));
    assert!(contradictions["items"].is_array(), "{contradictions}");
    let consolidated = mcp.tool(21, "memory_consolidate", json!({"dry_run": true}));
    assert_eq!(consolidated["dry_run"], true, "{consolidated}");
    let context = mcp.tool(
        22,
        "memory_context",
        json!({"query": "SQLite", "budget": 100}),
    );
    assert!(context["tokens"].as_u64().unwrap() <= 100, "{context}");
    let rebuilt = mcp.tool(23, "memory_rebuild", json!({"prune": false}));
    assert!(rebuilt["report"].is_object(), "{rebuilt}");
    let explain = mcp.tool(24, "memory_explain", json!({"query": "SQLite"}));
    assert!(explain["trace"]["strategy"].is_array(), "{explain}");
    let forgotten = mcp.tool(
        25,
        "memory_forget",
        json!({"scope": "claim", "id": corrected_claim, "reason": "test cleanup"}),
    );
    assert_eq!(forgotten["retracted_assertions"], 1, "{forgotten}");
    let final_status = mcp.tool(26, "memory_status", json!({}));
    assert_eq!(final_status["protocol_version"], 1, "{final_status}");
}

#[test]
fn knowledge_and_graph_tools_work_over_stdio_mcp() {
    let root = TempDir::new().unwrap();
    let vault = root.path().join("vault");
    fs::create_dir_all(&vault).unwrap();
    fs::write(
        vault.join("Note.md"),
        "---\nvaultorium:\n  claims:\n    - subject: user\n      predicate: uses\n      object: SQLite\n    - subject: SQLite\n      predicate: powers\n      object: vaultorium\n---\n\n# Note\n",
    )
    .unwrap();
    let config = root.path().join("config.toml");
    fs::write(
        &config,
        format!(
            "[server]\nallow_no_auth = true\ncore_bin = \"{}\"\nallowed_hosts = [\"127.0.0.1\", \"localhost\"]\n\n[memory]\nstore_dir = \".vaultorium/memories\"\n\n[[vaults]]\nalias = \"test\"\npath = \"{}\"\n",
            core_binary().display().to_string().replace('\\', "\\\\"),
            vault.display().to_string().replace('\\', "\\\\")
        ),
    )
    .unwrap();

    let mut mcp = Mcp::start(&config);
    let init = mcp.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "vaultorium-test", "version": "1" }
        }),
    );
    assert!(init.get("result").is_some(), "initialize: {init}");
    mcp.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

    let listed = mcp.request(2, "tools/list", json!({}));
    let names: Vec<String> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_string))
        .collect();
    for required in [
        "memory_inspect",
        "memory_compare",
        "memory_validate",
        "memory_batch_retain",
        "memory_graph_neighbors",
        "memory_graph_path",
        "memory_graph_explore",
        "memory_impact",
    ] {
        assert!(
            names.contains(&required.to_string()),
            "missing {required}: {names:?}"
        );
    }

    let search = mcp.tool(10, "memory_search", json!({"query": "SQLite"}));
    let claim =
        search["hits"]
            .as_array()
            .unwrap()
            .iter()
            .find(|hit| hit["claim"]["subject"] == "user")
            .unwrap_or_else(|| panic!("user claim missing from search results: {search}"))["claim"]
            ["claim_id"]
            .as_str()
            .unwrap()
            .to_string();

    let inspect = mcp.tool(11, "memory_inspect", json!({"claim_id": claim}));
    assert_eq!(inspect["claim"]["subject"], "user", "{inspect}");
    assert!(
        !inspect["assertions"].as_array().unwrap().is_empty(),
        "{inspect}"
    );

    let compare = mcp.tool(
        12,
        "memory_compare",
        json!({"claim_a": claim, "claim_b": claim}),
    );
    assert_eq!(compare["comparison"]["verdict"], "identical", "{compare}");

    let validate = mcp.tool(13, "memory_validate", json!({"claim_ids": [claim]}));
    assert_eq!(validate["ok"], true, "{validate}");

    let batch = mcp.tool(
        14,
        "memory_batch_retain",
        json!({"claims": [
            {"subject": "agent", "predicate": "prefers", "object": "Rust"},
            {"subject": "agent", "predicate": "avoids", "literal": "vendored blobs"}
        ]}),
    );
    assert_eq!(batch["count"], 2, "{batch}");

    let neighbors = mcp.tool(15, "memory_graph_neighbors", json!({"entity": "user"}));
    assert!(neighbors["count"].as_u64().unwrap() >= 1, "{neighbors}");

    let path = mcp.tool(
        16,
        "memory_graph_path",
        json!({"from": "user", "to": "vaultorium", "max_depth": 3}),
    );
    assert_eq!(path["found"], true, "{path}");

    let explore = mcp.tool(
        17,
        "memory_graph_explore",
        json!({"entity": "SQLite", "depth": 2}),
    );
    assert!(explore["nodes"].as_array().unwrap().len() >= 2, "{explore}");

    let impact = mcp.tool(
        18,
        "memory_impact",
        json!({"scope": "document", "id": "Note.md"}),
    );
    assert!(!impact["claims"].as_array().unwrap().is_empty(), "{impact}");
}

#[test]
fn evidence_and_context_tools_work_over_stdio_mcp() {
    let root = TempDir::new().unwrap();
    let vault = root.path().join("vault");
    fs::create_dir_all(&vault).unwrap();
    fs::write(
        vault.join("Note.md"),
        "---\nvaultorium:\n  claims:\n    - subject: user\n      predicate: uses\n      object: SQLite\n    - subject: SQLite\n      predicate: powers\n      object: vaultorium\n    - subject: vaultorium\n      predicate: stores\n      object: Markdown\n---\n\n# Note\n",
    )
    .unwrap();
    let config = root.path().join("config.toml");
    fs::write(
        &config,
        format!(
            "[server]\nallow_no_auth = true\ncore_bin = \"{}\"\nallowed_hosts = [\"127.0.0.1\", \"localhost\"]\n\n[memory]\nstore_dir = \".vaultorium/memories\"\n\n[[vaults]]\nalias = \"test\"\npath = \"{}\"\n",
            core_binary().display().to_string().replace('\\', "\\\\"),
            vault.display().to_string().replace('\\', "\\\\")
        ),
    )
    .unwrap();

    let mut mcp = Mcp::start(&config);
    let init = mcp.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "vaultorium-test", "version": "1" }
        }),
    );
    assert!(init.get("result").is_some(), "initialize: {init}");
    mcp.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

    let listed = mcp.request(2, "tools/list", json!({}));
    let names: Vec<String> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_string))
        .collect();
    for required in [
        "memory_verify_evidence",
        "memory_trace",
        "memory_source_inspect",
        "memory_source_ingest",
        "memory_context_plan",
        "memory_context_expand",
        "memory_context_continue",
        "memory_context_compare",
    ] {
        assert!(
            names.contains(&required.to_string()),
            "missing {required}: {names:?}"
        );
    }

    let consolidated = mcp.tool(3, "memory_consolidate", json!({}));
    assert!(
        consolidated["summaries"].as_i64().unwrap() >= 1,
        "{consolidated}"
    );

    let search = mcp.tool(4, "memory_search", json!({"query": "SQLite"}));
    let claim =
        search["hits"]
            .as_array()
            .unwrap()
            .iter()
            .find(|hit| hit["claim"]["subject"] == "user")
            .unwrap_or_else(|| panic!("user claim missing from search results: {search}"))["claim"]
            ["claim_id"]
            .as_str()
            .unwrap()
            .to_string();

    let verified = mcp.tool(5, "memory_verify_evidence", json!({"claim_id": claim}));
    assert!(verified["total"].as_i64().unwrap() >= 1, "{verified}");
    assert_eq!(verified["items"][0]["excerpt_found"], true, "{verified}");
    assert_eq!(
        verified["items"][0]["source_hash_matches"], true,
        "{verified}"
    );

    let traced = mcp.tool(6, "memory_trace", json!({"claim_id": claim}));
    assert!(
        !traced["evidence"].as_array().unwrap().is_empty(),
        "{traced}"
    );

    let inspected = mcp.tool(7, "memory_source_inspect", json!({"path": "Note.md"}));
    assert_eq!(inspected["document"]["path"], "Note.md", "{inspected}");

    let ingested = mcp.tool(8, "memory_source_ingest", json!({"path": "Note.md"}));
    assert_eq!(ingested["changed"], false, "{ingested}");
    assert_eq!(ingested["reindexed"], false, "{ingested}");

    let plan = mcp.tool(
        9,
        "memory_context_plan",
        json!({"query": "SQLite", "budget": 4000, "limit": 5}),
    );
    assert!(plan["planned_tokens"].as_u64().unwrap() <= 4000, "{plan}");
    let cursor = plan["cursor"].as_str().unwrap().to_string();
    let page = mcp.tool(
        10,
        "memory_context_continue",
        json!({"cursor": cursor, "limit": 5}),
    );
    assert!(page["items"].is_array(), "{page}");
    assert_eq!(page["stale_cursor"], false, "{page}");

    if let Some(summary_id) = plan["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["level"] == "topic_summary")
        .and_then(|item| item["id"].as_str())
    {
        let expanded = mcp.tool(
            11,
            "memory_context_expand",
            json!({"summary_id": summary_id, "budget": 4000}),
        );
        assert!(
            !expanded["evidence"].as_array().unwrap().is_empty(),
            "{expanded}"
        );
    }

    let compared = mcp.tool(
        12,
        "memory_context_compare",
        json!({"query_a": "SQLite", "budget_a": 50, "query_b": "SQLite", "budget_b": 4000}),
    );
    assert!(
        compared["b"]["items"].as_u64().unwrap() >= compared["a"]["items"].as_u64().unwrap(),
        "{compared}"
    );
    assert_eq!(compared["b"]["evidence_coverage"], 1.0, "{compared}");
}

#[test]
fn sessions_and_engine_ops_work_over_stdio_mcp() {
    let root = TempDir::new().unwrap();
    let vault = root.path().join("vault");
    fs::create_dir_all(&vault).unwrap();
    fs::write(
        vault.join("Note.md"),
        "---\nvaultorium:\n  claims:\n    - subject: user\n      predicate: uses\n      object: SQLite\n---\n\n# Note\n",
    )
    .unwrap();
    let config = root.path().join("config.toml");
    fs::write(
        &config,
        format!(
            "[server]\nallow_no_auth = true\ncore_bin = \"{}\"\nallowed_hosts = [\"127.0.0.1\", \"localhost\"]\n\n[memory]\nstore_dir = \".vaultorium/memories\"\n\n[[vaults]]\nalias = \"test\"\npath = \"{}\"\n",
            core_binary().display().to_string().replace('\\', "\\\\"),
            vault.display().to_string().replace('\\', "\\\\")
        ),
    )
    .unwrap();

    let mut mcp = Mcp::start(&config);
    let init = mcp.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "vaultorium-test", "version": "1" }
        }),
    );
    assert!(init.get("result").is_some(), "initialize: {init}");
    mcp.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

    let listed = mcp.request(2, "tools/list", json!({}));
    let names: Vec<String> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_string))
        .collect();
    for required in [
        "memory_session_open",
        "memory_checkpoint",
        "memory_session_resume",
        "memory_session_close",
        "memory_integrity_check",
        "memory_diagnostics",
        "memory_maintenance",
    ] {
        assert!(
            names.contains(&required.to_string()),
            "missing {required}: {names:?}"
        );
    }

    let opened = mcp.tool(
        3,
        "memory_session_open",
        json!({"actor": "test", "title": "stdio", "query": "SQLite"}),
    );
    let session_id = opened["session_id"].as_str().unwrap().to_string();
    assert_eq!(opened["status"], "open", "{opened}");
    assert!(
        !opened["context"]["items"].as_array().unwrap().is_empty(),
        "{opened}"
    );

    let checkpoint = mcp.tool(
        4,
        "memory_checkpoint",
        json!({
            "session_id": session_id,
            "summary": "Checkpoint over stdio.",
            "claims": [{"subject": "agent", "predicate": "keeps", "object": "notes"}],
        }),
    );
    assert_eq!(
        checkpoint["written_claims"].as_array().unwrap().len(),
        1,
        "{checkpoint}"
    );
    assert!(checkpoint["document_id"].is_string(), "{checkpoint}");

    let resumed = mcp.tool(
        5,
        "memory_session_resume",
        json!({"session_id": session_id}),
    );
    assert_eq!(
        resumed["checkpoints"].as_array().unwrap().len(),
        1,
        "{resumed}"
    );
    assert!(
        !resumed["claims"].as_array().unwrap().is_empty(),
        "{resumed}"
    );

    let closed = mcp.tool(6, "memory_session_close", json!({"session_id": session_id}));
    assert_eq!(closed["status"], "closed", "{closed}");
    assert_eq!(closed["retained"], 0, "{closed}");

    let integrity = mcp.tool(7, "memory_integrity_check", json!({}));
    assert_eq!(integrity["ok"], true, "{integrity}");
    assert_eq!(integrity["missing_files"]["count"], 0, "{integrity}");

    let diagnostics = mcp.tool(8, "memory_diagnostics", json!({}));
    assert!(
        diagnostics["schema_version"].as_i64().unwrap() >= 3,
        "{diagnostics}"
    );
    assert_eq!(diagnostics["sessions_open"], 0, "{diagnostics}");
    assert!(
        diagnostics["database"]
            .as_str()
            .unwrap()
            .ends_with("memory.sqlite3"),
        "{diagnostics}"
    );

    let maintenance = mcp.tool(9, "memory_maintenance", json!({"dry_run": true}));
    assert_eq!(maintenance["dry_run"], true, "{maintenance}");
    assert_eq!(maintenance["ran"][0], "dry_run", "{maintenance}");
}
