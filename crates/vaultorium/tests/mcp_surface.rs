//! Every accepted MCP tool is called over the real stdio transport.
//!
//! The tool list is asserted exactly, then each tool is invoked with minimal
//! valid arguments in an order that satisfies its dependencies.

mod common;

use std::fs;

use base64::Engine as _;
use serde_json::{Value, json};
use tempfile::TempDir;

use common::{Mcp, write_config};

fn expected_tools() -> Vec<&'static str> {
    vec![
        "append_daily_note",
        "append_note",
        "create_folder",
        "create_note",
        "delete_attachment",
        "delete_note",
        "get_backlinks",
        "get_daily_note",
        "get_frontmatter",
        "get_graph",
        "get_links",
        "get_outline",
        "get_vault_info",
        "list_attachments",
        "list_folders",
        "list_notes",
        "list_orphan_notes",
        "list_properties",
        "list_recent_notes",
        "list_tags",
        "list_tasks",
        "list_trash",
        "list_unresolved_links",
        "list_vaults",
        "memory_batch_retain",
        "memory_checkpoint",
        "memory_compare",
        "memory_consolidate",
        "memory_context",
        "memory_context_compare",
        "memory_context_continue",
        "memory_context_expand",
        "memory_context_plan",
        "memory_contradictions",
        "memory_correct",
        "memory_diagnostics",
        "memory_entity",
        "memory_evidence",
        "memory_evolution",
        "memory_explain",
        "memory_forget",
        "memory_graph_explore",
        "memory_graph_neighbors",
        "memory_graph_path",
        "memory_impact",
        "memory_inspect",
        "memory_integrity_check",
        "memory_maintenance",
        "memory_rebuild",
        "memory_recall",
        "memory_relations",
        "memory_retain",
        "memory_retention",
        "memory_scopes",
        "memory_search",
        "memory_session_close",
        "memory_session_open",
        "memory_session_resume",
        "memory_snapshot_export",
        "memory_snapshot_import",
        "memory_source_ingest",
        "memory_source_inspect",
        "memory_status",
        "memory_timeline",
        "memory_trace",
        "memory_validate",
        "memory_verify_evidence",
        "move_note",
        "notes_by_tag",
        "open_note",
        "read_attachment",
        "read_note",
        "reindex",
        "restore_trash",
        "search_notes",
        "semantic_search",
        "set_frontmatter",
        "set_task_status",
        "update_note",
        "write_attachment",
    ]
}

#[test]
fn every_tool_is_reachable_over_stdio_mcp() {
    let root = TempDir::new().unwrap();
    let vault = root.path().join("vault");
    fs::create_dir_all(&vault).unwrap();
    fs::write(
        vault.join("Note.md"),
        "---\nvaultorium:\n  claims:\n    - subject: user\n      predicate: uses\n      object: SQLite\n---\n\n# Note\n\nA note about SQLite.\n",
    )
    .unwrap();
    let config = write_config(root.path(), &vault);
    let mut mcp = Mcp::start(&config);
    mcp.initialize();

    let names = mcp.tool_names(2);
    let mut expected = expected_tools();
    expected.sort_unstable();
    let mut actual = names.clone();
    actual.sort();
    assert_eq!(
        actual.len(),
        expected.len(),
        "tool count changed: {actual:?}"
    );
    assert_eq!(actual, expected, "tool list changed");

    let id = std::cell::Cell::new(10u64);
    let call = |mcp: &mut Mcp, name: &str, args: Value| {
        let current = id.get();
        id.set(current + 1);
        mcp.tool(current, name, args)
    };

    // Vault and note tools.
    call(&mut mcp, "list_vaults", json!({}));
    call(&mut mcp, "get_vault_info", json!({}));
    call(&mut mcp, "list_notes", json!({}));
    call(&mut mcp, "list_folders", json!({}));
    call(&mut mcp, "list_attachments", json!({}));
    call(&mut mcp, "create_folder", json!({"path": "folder"}));
    call(
        &mut mcp,
        "create_note",
        json!({"path": "folder/Created.md", "content": "# Created\n\n- [ ] task one\n"}),
    );
    call(
        &mut mcp,
        "append_note",
        json!({"path": "folder/Created.md", "content": "appended line\n"}),
    );
    call(
        &mut mcp,
        "update_note",
        json!({"path": "folder/Created.md", "content": "# Created\n\n- [ ] task one\n\nupdated\n"}),
    );
    call(
        &mut mcp,
        "append_daily_note",
        json!({"content": "daily line"}),
    );
    call(&mut mcp, "get_daily_note", json!({"create": true}));
    call(&mut mcp, "read_note", json!({"path": "Note.md"}));
    call(&mut mcp, "get_frontmatter", json!({"path": "Note.md"}));
    call(&mut mcp, "get_links", json!({"path": "Note.md"}));
    call(&mut mcp, "get_backlinks", json!({"path": "Note.md"}));
    call(&mut mcp, "get_graph", json!({}));
    call(&mut mcp, "get_outline", json!({"path": "Note.md"}));
    call(&mut mcp, "list_tags", json!({}));
    call(&mut mcp, "list_properties", json!({}));
    call(&mut mcp, "list_tasks", json!({}));
    call(&mut mcp, "list_recent_notes", json!({}));
    call(&mut mcp, "list_unresolved_links", json!({}));
    call(&mut mcp, "list_orphan_notes", json!({}));
    call(&mut mcp, "list_trash", json!({}));
    call(&mut mcp, "notes_by_tag", json!({"tag": "note"}));
    call(&mut mcp, "open_note", json!({"path": "Note.md"}));
    call(&mut mcp, "search_notes", json!({"query": "SQLite"}));
    call(
        &mut mcp,
        "set_frontmatter",
        json!({"path": "Note.md", "frontmatter": {"tags": ["note"]}, "merge": true}),
    );
    call(
        &mut mcp,
        "set_task_status",
        json!({"path": "folder/Created.md", "line": 3, "done": true}),
    );
    call(
        &mut mcp,
        "move_note",
        json!({"from": "folder/Created.md", "to": "folder/Moved.md"}),
    );
    call(
        &mut mcp,
        "write_attachment",
        json!({
            "path": "files/a.txt",
            "content_base64": base64::engine::general_purpose::STANDARD.encode("hello"),
        }),
    );
    call(&mut mcp, "read_attachment", json!({"path": "files/a.txt"}));
    call(
        &mut mcp,
        "delete_attachment",
        json!({"path": "files/a.txt"}),
    );
    call(&mut mcp, "delete_note", json!({"path": "folder/Moved.md"}));
    let trash = call(&mut mcp, "list_trash", json!({}));
    let trash_path = trash["entries"]
        .as_array()
        .and_then(|entries| {
            entries.iter().find_map(|entry| {
                entry["path"]
                    .as_str()
                    .filter(|path| path.ends_with("Moved.md"))
            })
        })
        .unwrap_or_else(|| panic!("no trashed note: {trash}"))
        .to_string();
    call(
        &mut mcp,
        "restore_trash",
        json!({"trash_path": trash_path, "to": "folder/Restored.md"}),
    );

    // Semantic tools are optional: when no model is installed they must fail in
    // a structured way; when one is installed they must return structured JSON.
    // Either way, no host path may leak. The failure contract itself is covered
    // by the core model-loading tests.
    for name in ["reindex", "semantic_search"] {
        let current = id.get();
        id.set(current + 1);
        let response = mcp.raw_tool(current, name, json!({"query": "SQLite"}));
        if let Some(error) = response.get("error") {
            // A disabled optional feature surfaces as a JSON-RPC error, not as
            // an in-band tool result.
            let message = error["message"].as_str().unwrap_or_default();
            assert!(
                message.contains("model") || message.contains("semantic"),
                "{name} must report a structured semantic error: {response}"
            );
        } else {
            let failed = response["result"]["isError"].as_bool() == Some(true);
            if failed {
                assert!(
                    response["result"]["content"][0]["text"]
                        .as_str()
                        .is_some_and(|text| text.contains("model") || text.contains("semantic")),
                    "{name} must report a structured semantic error: {response}"
                );
            } else {
                let text = response["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap_or_else(|| panic!("{name} returned no text: {response}"));
                serde_json::from_str::<Value>(text)
                    .unwrap_or_else(|error| panic!("{name} returned non-JSON: {error}: {text}"));
            }
        }
        assert!(
            !response
                .to_string()
                .contains(&root.path().display().to_string()),
            "{name} leaked a host path: {response}"
        );
    }

    // Memory tools.
    call(&mut mcp, "memory_search", json!({"query": "SQLite"}));
    call(&mut mcp, "memory_recall", json!({"query": "SQLite"}));
    call(&mut mcp, "memory_explain", json!({"query": "SQLite"}));
    call(&mut mcp, "memory_status", json!({}));
    call(&mut mcp, "memory_entity", json!({"name": "user"}));
    call(&mut mcp, "memory_relations", json!({"entity": "user"}));
    call(&mut mcp, "memory_contradictions", json!({}));
    call(&mut mcp, "memory_evolution", json!({}));
    call(&mut mcp, "memory_timeline", json!({}));
    let retained = call(
        &mut mcp,
        "memory_retain",
        json!({"subject": "surface", "predicate": "calls", "object": "tools"}),
    );
    assert!(
        retained.get("absolute_path").is_none(),
        "retain must not expose a host path: {retained}"
    );
    assert!(
        !retained
            .to_string()
            .contains(&root.path().display().to_string()),
        "retain must not expose a host path: {retained}"
    );
    let claim = retained["claim_id"].as_str().unwrap().to_string();
    call(&mut mcp, "memory_evidence", json!({"claim_id": claim}));
    call(&mut mcp, "memory_inspect", json!({"claim_id": claim}));
    call(
        &mut mcp,
        "memory_compare",
        json!({"claim_a": claim, "claim_b": claim}),
    );
    call(&mut mcp, "memory_validate", json!({"query": "surface"}));
    call(
        &mut mcp,
        "memory_batch_retain",
        json!({"claims": [{"subject": "surface", "predicate": "batches", "object": "claims"}]}),
    );
    call(
        &mut mcp,
        "memory_graph_neighbors",
        json!({"entity": "surface"}),
    );
    call(
        &mut mcp,
        "memory_graph_path",
        json!({"from": "surface", "to": "tools"}),
    );
    call(
        &mut mcp,
        "memory_graph_explore",
        json!({"entity": "surface"}),
    );
    call(
        &mut mcp,
        "memory_impact",
        json!({"scope": "entity", "id": "surface"}),
    );
    call(&mut mcp, "memory_verify_evidence", json!({}));
    call(&mut mcp, "memory_trace", json!({"claim_id": claim}));
    call(
        &mut mcp,
        "memory_source_inspect",
        json!({"path": "Note.md"}),
    );
    call(&mut mcp, "memory_source_ingest", json!({"path": "Note.md"}));
    call(&mut mcp, "memory_consolidate", json!({}));
    call(
        &mut mcp,
        "memory_context",
        json!({"query": "surface", "budget": 500}),
    );
    let plan = call(
        &mut mcp,
        "memory_context_plan",
        json!({"query": "surface", "budget": 500}),
    );
    let cursor = plan["cursor"].as_str().unwrap().to_string();
    call(
        &mut mcp,
        "memory_context_continue",
        json!({"cursor": cursor}),
    );
    call(
        &mut mcp,
        "memory_context_expand",
        json!({"claim_id": claim, "budget": 500}),
    );
    call(
        &mut mcp,
        "memory_context_compare",
        json!({"query_a": "surface", "budget_a": 200, "budget_b": 800}),
    );
    let session = call(
        &mut mcp,
        "memory_session_open",
        json!({"actor": "surface", "query": "surface"}),
    );
    let session_id = session["session_id"].as_str().unwrap().to_string();
    call(
        &mut mcp,
        "memory_checkpoint",
        json!({"session_id": session_id, "summary": "surface checkpoint"}),
    );
    call(
        &mut mcp,
        "memory_session_resume",
        json!({"session_id": session_id}),
    );
    call(
        &mut mcp,
        "memory_session_close",
        json!({"session_id": session_id}),
    );
    call(&mut mcp, "memory_integrity_check", json!({}));
    call(&mut mcp, "memory_diagnostics", json!({}));
    call(&mut mcp, "memory_maintenance", json!({"dry_run": true}));
    call(&mut mcp, "memory_rebuild", json!({}));
    let exported = call(
        &mut mcp,
        "memory_snapshot_export",
        json!({"name": "surface", "include_history": true}),
    );
    let snapshot_path = exported["path"].as_str().unwrap().to_string();
    call(
        &mut mcp,
        "memory_snapshot_import",
        json!({"path": snapshot_path, "dry_run": true}),
    );
    let scopes = call(&mut mcp, "memory_scopes", json!({}));
    assert!(scopes["scopes"].is_array(), "scopes listing missing");
    let retention = call(
        &mut mcp,
        "memory_retention",
        json!({"expiring_within": 86400}),
    );
    assert!(
        retention["active_claims_with_expiry"].is_number(),
        "retention report missing"
    );

    // The corrected claim is retracted last so earlier tools see active knowledge.
    call(
        &mut mcp,
        "memory_correct",
        json!({"claim_id": claim, "object": "tools-v2"}),
    );
    call(
        &mut mcp,
        "memory_forget",
        json!({"scope": "claim", "id": claim}),
    );
}
