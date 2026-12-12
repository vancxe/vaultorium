# MCP tools

Vaultorium exposes 80 Model Context Protocol (MCP) tools. Each call returns one JSON text content block, and errors use the MCP error result. Tools that touch a vault accept an optional `vault` alias; omit it in a single-vault setup. The server returns the tool schemas and `vaultorium-core` performs the work.

## Common arguments

| Field | Type | Meaning |
|---|---|---|
| `vault` | string, optional | Configured vault alias. Required when more than one vault exists and no `default_vault` is set. |

## Tool classes

Every tool is classified before it is exposed. Read-only tools never change the vault or authoritative knowledge; with auto-indexing enabled they may refresh the derived index from changed Markdown. Reversible mutations change state that can be undone from the vault or rebuilt from it. On a read-only vault, read tools work only after a writable process has built the memory index once, and every mutation returns `read_only`. Destructive tools discard something that is not recoverable from the vault alone, and each one states its semantics.

| Class | Tools |
|---|---|
| Read-only | `list_vaults`, `get_vault_info`, `list_notes`, `list_folders`, `list_attachments`, `read_note`, `read_attachment`, `get_frontmatter`, `get_links`, `get_backlinks`, `get_graph`, `get_outline`, `get_daily_note`, `list_tags`, `list_properties`, `list_tasks`, `list_recent_notes`, `list_unresolved_links`, `list_orphan_notes`, `list_trash`, `notes_by_tag`, `open_note`, `search_notes`, `semantic_search`, `memory_search`, `memory_recall`, `memory_explain`, `memory_entity`, `memory_relations`, `memory_evidence`, `memory_contradictions`, `memory_evolution`, `memory_timeline`, `memory_inspect`, `memory_compare`, `memory_validate`, `memory_graph_neighbors`, `memory_graph_path`, `memory_graph_explore`, `memory_impact`, `memory_trace`, `memory_source_inspect`, `memory_context`, `memory_context_plan`, `memory_context_expand`, `memory_context_continue`, `memory_context_compare`, `memory_integrity_check`, `memory_diagnostics`, `memory_scopes`, `memory_retention` |
| Reversible mutation | `create_note`, `append_note`, `update_note`, `append_daily_note`, `create_folder`, `set_frontmatter`, `set_task_status`, `move_note`, `write_attachment`, `reindex`, `memory_retain`, `memory_correct`, `memory_batch_retain`, `memory_consolidate`, `memory_rebuild`, `memory_source_ingest`, `memory_session_open`, `memory_session_resume`, `memory_checkpoint`, `memory_session_close`, `memory_maintenance`, `memory_snapshot_export`, `memory_snapshot_import`, `memory_verify_evidence`, `memory_status` |
| Destructive | `delete_note`, `delete_attachment`, `restore_trash`, `memory_forget`, `memory_maintenance` with `prune_events` |

Destructive semantics:

- `delete_note` and `delete_attachment` move the file into `.trash`; there is no permanent-delete tool, and `restore_trash` puts a trashed file back.
- `memory_forget` retracts assertions: retrieval stops returning them, and the assertions and their evidence stay in the index as history. Use `memory_rebuild --force` to reproduce the state from Markdown.
- `memory_maintenance` is destructive only when `prune_events` is set: it deletes event rows older than `event_retention_days` (default 30). Without that flag the tool is reversible maintenance. `dry_run` reports the plan without changing anything.

Idempotency: `memory_retain`, `memory_correct`, and `memory_batch_retain` converge on the same claim identity for the same subject, predicate, object, polarity, and qualifiers, so repeating a call does not duplicate knowledge. `memory_source_ingest` without `force` is a no-op when the file is unchanged; with `force` it records a new revision. `memory_rebuild`, `memory_consolidate`, and `memory_maintenance` are idempotent in effect: rerunning them on unchanged input produces the same logical state. Read tools that refresh the index (`memory_search`, `memory_recall`, `memory_context*`, `memory_explain`, `memory_inspect`, `memory_trace`, `memory_source_inspect`, `memory_scopes`, `memory_retention`) only re-ingest sources whose hash changed. `memory_status` and `memory_verify_evidence` revalidate source hashes and are therefore classified as reversible mutations.

## Vaults and notes

### `list_vaults`

No arguments. Returns `{ "vaults": [{ "alias", "name", "read_only", "extensions" }] }`.

### `get_vault_info`

`{ "vault"?: string }`. Returns note and folder counts, total bytes, the last modification time, and whether the vault is read-only. Absolute paths are not exposed.

### `list_notes`

`{ "vault"?, "folder"?, "glob"?, "limit"?, "cursor"? }`. Lists Markdown notes. `glob` matches the vault-relative path, for example `Projects/**/*.md`. `cursor` is the last path from the previous page. Returns `{ "notes": [{ "path", "title", "size", "modified" }], "total", "next_cursor" }`.

### `list_folders`

`{ "vault"?, "folder"?, "limit"? }`. Returns vault-relative folder paths.

### `list_recent_notes`

`{ "vault"?, "folder"?, "limit"? }`. Returns recently modified notes, newest first.

### `get_outline`

`{ "vault"?, "path" }`. Returns headings, tags, word count, and a content hash without the full note body.

### `list_tasks`

`{ "vault"?, "folder"?, "status"?, "limit"? }`. Scans Markdown task checkboxes. `status` is `open` (default), `done`, or `all`. Each result includes the path, one-based line number, task text, and nearest heading.

### `set_task_status`

`{ "vault"?, "path", "line", "done", "expected_hash"? }`. Changes a task checkbox at a one-based line. Supply `expected_hash` to reject concurrent edits. The operation is atomic and respects read-only vaults.

### `create_folder`

`{ "vault"?, "path": "Projects/2026" }`. Creates parent folders with the same symlink checks as note writes.

### `read_note`

`{ "vault"?, "path": "Physics/Quantum Entanglement.md", "max_bytes"? }`. Returns the note body and parsed metadata:

```json
{
  "vault": "test",
  "path": "Physics/Quantum Entanglement.md",
  "title": "Quantum Entanglement",
  "content": "# Quantum Entanglement\n...",
  "frontmatter": {"tags": ["physics"]},
  "frontmatter_error": null,
  "tags": ["physics", "quantum"],
  "aliases": ["Entanglement"],
  "headings": [{"level": 1, "text": "Quantum Entanglement", "line": 1}],
  "links": [{"target": "Physics/Quantum Computing", "kind": "wikilink", "embed": false}],
  "hash": "blake3 hex",
  "size": 512,
  "modified": 1790000000,
  "word_count": 84
}
```

### `create_note`

`{ "vault"?, "path", "content", "frontmatter"?, "overwrite"?, "create_dirs"? }`. The `frontmatter` value is a JSON object and is rendered as YAML. `content` is the body; do not include a separate `---` frontmatter block. The call refuses to overwrite unless `overwrite=true`.

### `update_note`

`{ "vault"?, "path", "content", "frontmatter"?, "expected_hash"?, "create_if_missing"? }`. Replaces the body. If `frontmatter` is omitted, existing frontmatter is preserved. If `expected_hash` is supplied, the call fails with a conflict when the note changed after it was read. Set `frontmatter: null` to remove the block.

### `append_note`

`{ "vault"?, "path", "content", "ensure_newline"? }`. Appends atomically and creates the note if it is missing. `ensure_newline` defaults to true.

### `delete_note`

`{ "vault"?, "path" }`. Moves the note to `.trash/<timestamp>/<name>`. There is no permanent delete.

### `move_note`

`{ "vault"?, "from", "to", "overwrite"?, "update_links"? }`. Moves or renames a note. `update_links` is accepted for forward compatibility, but v0.2 returns `links_updated: false`.

## Search and graph

### `search_notes`

`{ "vault"?, "query", "limit"?, "folder"?, "case_sensitive"? }`.

Query syntax supports plain terms joined with AND, `"quoted phrase"`, `tag:project`, `path:Projects`, `file:2026`, and `-excluded`. Results are ranked by title, tag, path, and body matches.

### `semantic_search`

`{ "vault"?, "query", "limit"? }`. Embeds the query with Model2Vec and searches the disk index. Returns the best chunk per note with `path`, `score`, `snippet`, `start_line`, `chunk`, `model`, and `auto_reindexed`.

If the index is missing or stale and the vault is small, the worker rebuilds it. The first call after an idle eviction may wait while the semantic cache loads the model; warm calls avoid that load.

### `get_links`

`{ "vault"?, "path", "include_unresolved"? }`. Returns outgoing wikilinks and Markdown links. `resolved` is a note path or null. `external: true` marks URLs and links outside the vault.

### `get_backlinks`

`{ "vault"?, "path" }`. Returns notes that link to the target.

### `get_graph`

`{ "vault"?, "note"?, "depth"?, "limit"? }`. Without `note`, returns the whole vault graph up to `limit`. With `note`, returns the neighborhood up to `depth` (default 1, maximum 5). Edges are undirected for display; backlinks keep their direction.

### `list_unresolved_links`

`{ "vault"?, "folder"?, "limit"? }`. Returns wikilinks and Markdown links whose target does not resolve to a note.

### `list_orphan_notes`

`{ "vault"?, "folder"?, "limit"? }`. Returns notes with no resolved incoming or outgoing links.

## Frontmatter, tags, and daily notes

### `get_frontmatter`

`{ "vault"?, "path" }`. Returns the parsed YAML object and any parse error.

### `set_frontmatter`

`{ "vault"?, "path", "frontmatter", "merge"? }`. Merges by default; `merge=false` replaces the block. Set `frontmatter: null` to remove it. Body text is preserved.

### `list_tags`

`{ "vault"?, "min_count"?, "limit"? }`. Returns `{tag, count}` sorted by frequency.

### `notes_by_tag`

`{ "vault"?, "tag", "limit"? }`. Tag matching is case-insensitive; a leading `#` is optional.

### `get_daily_note`

`{ "vault"?, "date"?, "create"? }`. Uses `.obsidian/daily-notes.json` for `folder`, `format`, and `template` when present. `date` uses `YYYY-MM-DD` and defaults to today. `create` defaults to false.

### `append_daily_note`

`{ "vault"?, "content", "date"? }`. Creates the daily note from the configured template if it does not exist, then appends. The template supports `{{date}}`, `{{title}}`, and `{{time}}`.

## Attachments and Obsidian links

### `list_attachments`

`{ "vault"?, "folder"?, "limit"? }`. Lists non-Markdown files with size and extension.

### `read_attachment`

`{ "vault"?, "path", "max_bytes"? }`. Returns UTF-8 text for text-like extensions and base64 for binary files. The default cap is 1 MiB; the hard cap is 8 MiB.

### `write_attachment`

`{ "vault"?, "path", "content_base64", "overwrite"?, "create_dirs"? }`. Writes a base64-encoded file. The decoded write limit is 1 MiB. Use the core CLI for larger files. Paths excluded by vault policy are rejected.

### `delete_attachment`

`{ "vault"?, "path" }`. Moves a vault file to `.trash`. The exclusion policy applies.

### `open_note`

`{ "vault"?, "path" }`. Returns an `obsidian://open?vault=...&file=...` URI for a human. The server does not launch a GUI.

## Properties and trash

### `list_properties`

`{ "vault"?, "folder"?, "limit"? }`. Counts frontmatter keys across notes. Returns each key and the number of notes that use it.

### `list_trash`

`{ "vault"?, "limit"? }`. Lists files currently held in `.trash`, with size and modification time.

### `restore_trash`

`{ "vault"?, "trash_path", "to"?, "overwrite"? }`. Restores a file from `.trash` to a vault-relative path. The default destination keeps the trashed file's original name. Refuses paths excluded by vault policy and existing targets unless `overwrite=true`.

## Index maintenance

### `reindex`

`{ "vault"?, "force"? }`. Rebuilds the semantic index. This can take time on a large vault. The worker returns note and chunk counts, dimension, model name, index file, and build time.

## Example calls

```json
{"name": "search_notes", "arguments": {"vault": "test", "query": "tag:physics entanglement", "limit": 5}}
```

```json
{"name": "create_note", "arguments": {
  "vault": "test",
  "path": "Memory/2026-12-10.md",
  "frontmatter": {"tags": ["memory"], "source": "chatgpt"},
  "content": "# Decision\n\nUse Tailscale Funnel for the public MCP endpoint.\n"
}}
```

```json
{"name": "semantic_search", "arguments": {"vault": "test", "query": "why did we choose tailscale funnel", "limit": 5}}
```

## Memory engine

The memory engine indexes explicit claims from Markdown frontmatter or fenced `vaultorium` blocks. Every tool accepts an optional `vault` alias. Results carry document path, heading, excerpt, and content hashes. The engine works without an LLM, embeddings, or network.

### `memory_search`

`{ "vault"?, "query", "limit"?, "as_of"?, "as_of_knowledge"?, "status"?, "entity"?, "predicate"?, "include_stale"?, "explain"?, "scope"?, "include_global"?, "include_expired"? }`.
Returns `{ query, intent, hits, trace }`. `status` is `active` (default), `history`, or `all`. `as_of` filters valid time; `as_of_knowledge` filters what the index knew at that time. Each hit contains the claim, assertion status, method, authority, and one evidence citation. Read tools stat note mtimes and re-ingest changed sources before answering; use `memory_status` or `memory_rebuild` after deleting notes.

`scope` restricts results to claims carrying that exact `scope` qualifier (see [Scoped knowledge](#scoped-knowledge)); `include_global` (default true) additionally admits claims scoped `global`, so global knowledge layers over a partition. Claims with no `scope` qualifier are isolated from a scoped query, and so are other partitions. `include_expired` (default false) decides whether claims past their `expires_at` policy instant are returned; with the default, expired claims are dropped from retrieval but remain in the index and stay reachable through `status: "history"`/`"all"` and `include_expired: true`.

### `memory_recall`

`{ "vault"?, "query", "limit"?, "as_of"?, "scope"?, "include_global"?, "include_expired"? }`. Returns a compact list of claims with citations. Use it before answering from memory. `scope`, `include_global`, and `include_expired` behave as in `memory_search`.

### `memory_retain`

`{ "vault"?, "subject", "predicate", "object" | "literal", "note"?, "valid_from"?, "valid_until"?, "observed_at"?, "qualifiers"?, "authority"? }`.
Writes a Markdown memory note under `memory.store_dir`, indexes it, and returns the claim id, vault-relative note path, and ingest report. The note stays editable in Obsidian. Subject is limited to 1024 characters, predicate to 256, object/literal to 8192, note to 32768, and qualifiers to 16 entries; identifiers reject control characters, and authority must be 0..=100. No absolute host path is returned.

### `memory_correct`

`{ "vault"?, "claim_id", "object" | "literal", "valid_from"?, "valid_until"?, "reason"? }`.
Creates a higher-authority correction note, supersedes the old claim's active assertions, records a belief revision, and recomputes contradictions. History is preserved.

### `memory_forget`

`{ "vault"?, "scope": "claim" | "assertion" | "document", "id", "reason"? }`.
Retracts active or stale assertions, removes them from lexical retrieval, and keeps the audit trail. Returns the retracted assertion count.

### `memory_evolution`

`{ "vault"?, "topic"?, "entity"?, "limit"? }`. Returns assertions in time order with valid bounds, knowledge time, supersession state, and evidence.

### `memory_timeline`

`{ "vault"?, "from"?, "to"?, "entity"?, "limit"? }`. Lists assertions in a window ordered by valid time. Date-only bounds use inclusive day semantics.

### `memory_entity`

`{ "vault"?, "name", "limit"? }`. Resolves a name or alias to one entity and returns its aliases and claims.

### `memory_relations`

`{ "vault"?, "entity", "depth"?, "limit"? }`. Traverses relationship edges derived from active claims. Depth is bounded to 1..3 and edges to 200.

### `memory_evidence`

`{ "vault"?, "claim_id", "include_historical"? }`. Returns every assertion and citation for a claim, including superseded history by default.

### `memory_contradictions`

`{ "vault"?, "status"?, "limit"? }`. `status` is `open`, `uncertain`, `resolved`, or `all`. Each item includes both claims and their evidence. Conflicts respect predicate functionality, qualifier scope, and temporal overlap.

### `memory_consolidate`

`{ "vault"?, "dry_run"? }`. Recomputes contradictions and the derived summary hierarchy. `dry_run` returns counts without changing state.

### `memory_context`

`{ "vault"?, "query", "budget"?, "as_of"? }`. Assembles citation-bearing context within a token budget. Returns selected items, token count, omitted items with reasons, and warnings about stale summaries or evidence. The documented estimator is one token per four Unicode scalar values; the budget is never exceeded.

### `memory_status`

`{ "vault"? }`. Revalidates source hashes, then reports document, claim, and assertion counts, stale evidence and summaries, contradiction counts, database bytes, protocol and schema versions, the last ingest time, and the logical state hash.

### `memory_rebuild`

`{ "vault"?, "force"?, "prune"?, "vacuum"? }`. Rescans the vault. `force` clears the derived index and rebuilds from Markdown. `prune` retracts sources that no longer exist. Returns the ingest report, logical hash, and status.

### `memory_explain`

`{ "vault"?, "query", "limit"?, "as_of"? }`. Returns the full retrieval trace: intent, strategy list, candidates, ranks, fused scores, inclusion, and exclusion reasons.

### `memory_inspect`

`{ "vault"?, "claim_id", "include_history"?, "event_limit"? }`. Returns one claim's full dossier: the canonical claim, every assertion with citations, contradictions that reference it, belief revisions, dependent summaries, and recent events.

### `memory_compare`

`{ "vault"?, "claim_a", "claim_b" }`. Compares two claims on subject, predicate, object, qualifiers, polarity, temporal overlap, and predicate functionality, and reports a verdict: `identical`, `contradiction`, `potential_conflict`, `succession`, `compatible`, or `distinct`, plus any recorded contradiction.

### `memory_validate`

`{ "vault"?, "claim_ids"? | "query"?, "limit"? }`. Checks up to 100 claims (or a search result set of up to 50) for active assertions, valid evidence, fresh summaries, and open contradictions. Returns per-claim issues and an overall `ok`.

### `memory_batch_retain`

`{ "vault"?, "claims": [ { "subject", "predicate", "object" | "literal", "note"?, "valid_from"?, "valid_until"?, "observed_at"?, "qualifiers"?, "authority"? } ] }`.
Stores up to 100 claims in one pass. The whole batch is validated before anything is written, notes are written together, and the index ingests once. An invalid item fails the batch without leaving notes behind.

### `memory_graph_neighbors`

`{ "vault"?, "entity", "direction"?, "limit"? }`. Lists an entity's direct relationships. `direction` is `both` (default), `outgoing`, or `incoming`; each edge carries the predicate, claim, assertion, and evidence citation.

### `memory_graph_path`

`{ "vault"?, "from", "to", "max_depth"?, "limit"? }`. Finds a shortest path between two entities through active, evidence-backed relationships. Depth is capped at 6 hops and the traversal at 500 visited nodes.

### `memory_graph_explore`

`{ "vault"?, "entity", "depth"?, "node_limit"? }`. Explores a bounded subgraph: nodes with their distance from the start and the edges between them. Depth is capped at 3 and nodes at 200.

### `memory_impact`

`{ "vault"?, "scope": "claim" | "entity" | "document", "id", "limit"? }`. Lists the knowledge that depends on a claim, entity, or document: contradictions, belief revisions, dependent summaries, related claims, and edge or evidence counts. Document scope accepts the document id or its path.

### `memory_verify_evidence`

`{ "vault"?, "claim_id"? | "document_id"?, "limit"? }`. Revalidates source hashes, then reports for each evidence record whether the excerpt is still present in the file, whether the stored citation lines still match it, and whether the source hash is unchanged. Counts cover source changes, missing excerpts, and citation mismatches. Verification never rewrites evidence; re-ingest with `memory_source_ingest` or `memory_rebuild` repairs it.

### `memory_trace`

`{ "vault"?, "summary_id" | "claim_id", "max_depth"?, "limit"? }`. With a summary, walks the hierarchy down to its child summaries, claims, and evidence. With a claim, returns its assertions, evidence, and the summaries that depend on it. Depth is capped at 4 and rows at 500.

### `memory_source_inspect`

`{ "vault"?, "path"? | "document_id"?, "history_limit"? }`. Returns one document's identity, content hash, revision, status, byte size, timestamps, path history, revision history, assertion and evidence counts by status, recent events, and whether the file on disk still matches the indexed hash. Historical paths resolve to the current document.

### `memory_source_ingest`

`{ "vault"?, "path", "force"? }`. Indexes or re-indexes one vault file and reports whether it changed, its revision, and its active assertion count. Without `force` it is a no-op when the file is unchanged; with `force` it re-reads and records a new revision. Absolute paths, `..` segments, symlink escapes, directories, and missing files are rejected.

### `memory_context_plan`

`{ "vault"?, "query", "budget"?, "as_of"?, "limit"? }`. Plans context without returning full text: selected items with token costs and previews, omissions with reasons, warnings, expansion suggestions for selected topic summaries, a plan hash, and a continuation cursor. The planned token total never exceeds the budget.

### `memory_context_expand`

`{ "vault"?, "summary_id"? | "claim_id"?, "budget"?, "max_depth"?, "limit"? }`. Expands a summary into its child summaries, claims, and evidence, or a claim into its evidence. Expansion respects the token budget: nodes or claims that do not fit are reported in `omitted`, and every returned evidence record carries its excerpt hash.

### `memory_context_continue`

`{ "vault"?, "cursor", "limit"? }`. Continues a plan from its cursor. Returns the next page of items with full text and evidence references, `next_cursor` (null when exhausted), and `stale_cursor` when the index changed since the cursor was created.

### `memory_context_compare`

`{ "vault"?, "query_a", "budget_a"?, "query_b"?, "budget_b"?, "as_of"? }`. Builds two plans and compares them: item and claim counts, token use, evidence coverage, shared and unique item ids, overlap ratio, and token and item deltas.

### `memory_session_open`

`{ "vault"?, "actor"?, "title"?, "query"?, "budget"?, "metadata"? }`. Opens a work session, refreshing changed sources first, and optionally returns initial context for `query`. Sessions are bookkeeping only: nothing is retained automatically. `actor` defaults to `agent` and is capped at 120 characters; `title` at 200; `metadata` at 20 entries.

### `memory_checkpoint`

`{ "vault"?, "session_id", "summary", "claims"?, "claim_ids"?, "labels"? }`. Writes a Markdown checkpoint note under `memory.store_dir/sessions/<session_id>/` holding the summary, and writes each `claims` entry as a normal memory note. `claim_ids` links existing claims to the checkpoint without rewriting them. Caps: summary 8000 characters, 100 claims, 200 linked ids, 20 labels. A checkpoint on a closed or unknown session fails, and rejected input leaves no notes behind.

### `memory_session_resume`

`{ "vault"?, "session_id", "query"?, "budget"?, "limit"? }`. Returns the session, its checkpoints (newest first), the claims they link with one evidence record each, optional fresh context for `query`, and stale-evidence and stale-summary warnings. Updates the session's last-seen time.

### `memory_session_close`

`{ "vault"?, "session_id", "limit"? }`. Closes the session and proposes candidate knowledge: claims created at or after the session opened, with their evidence status. `retained` is always `0`; candidates must be stored explicitly with `memory_retain` or `memory_batch_retain`. Closing twice conflicts.

### `memory_integrity_check`

`{ "vault"?, "limit"? }`. Runs `PRAGMA integrity_check` and `PRAGMA foreign_key_check`, then logical checks: claims without assertions, evidence without documents, assertions without claims or evidence, evidence and assertion document mismatches, full-text rows and index rows that disagree, summary dependencies without summaries or claims, active summaries without dependencies, checkpoints without sessions, and active documents whose files are missing. Stale evidence and stale summaries are reported but do not fail the check. `ok` is false when the database, a foreign key, a logical check, or a missing file fails.

### `memory_diagnostics`

`{ "vault"? }`. Reports the database path relative to the vault, database and WAL size, page size and counts, journal mode, protocol and schema versions, FTS5 availability, integrity, the logical state hash, last ingest time, per-table row counts, open sessions, and stale counts. Read-only.

### `memory_maintenance`

`{ "vault"?, "dry_run"?, "revalidate"?, "analyze"?, "vacuum"?, "fts_rebuild"?, "prune_events"?, "event_retention_days"? }`.
`revalidate` (default true) re-checks source hashes, `analyze` (default true) runs SQLite `ANALYZE`, `fts_rebuild` rebuilds the full-text index from active assertions, `prune_events` deletes event rows older than the retention window (default 30 days, capped at 3650) and is the only step that discards history, and `vacuum` rewrites the database. Every run ends with a WAL checkpoint. `dry_run` reports what would run and changes nothing. The response lists the steps that ran with counts, the event cutoff, prunable events, before and after sizes, and the duration.

### `memory_snapshot_export`

`{ "vault"?, "path"?, "name"?, "include_history"?, "overwrite"? }`. Writes a portable JSON snapshot of the active claims with their provenance: entities, predicates, and one row per claim carrying subject, predicate, object or literal, polarity, qualifiers, valid and observed bounds, authority, method, source path, heading, excerpt, excerpt hash, and line hints. `include_history` adds a `history` array with every assertion, including superseded and retracted ones. The file lands under `memory.store_dir/snapshots` unless `path` names another vault-relative location, and carries a `payload_hash` over the payload. Exporting is a write: it creates a file inside the vault and never changes knowledge. Hidden and excluded directories are refused, symlinked parents are refused, and an existing file is replaced only with `overwrite=true`; the file is written mode 0600 through a same-directory rename.

### `memory_snapshot_import`

`{ "vault"?, "path", "dry_run"? }`. Validates a snapshot — format marker, version 1, payload hash over the exact payload bytes, referential shape, and a 64 MiB size cap — then materializes its claims as a Markdown note under `memory.store_dir/snapshots/imported/` and ingests it, so Markdown stays authoritative and the imported knowledge is visible and editable in Obsidian. `dry_run` reports the plan without writing. Rejects absolute paths, `..` segments, hidden or excluded directories, symlinks leaving the vault, non-JSON files, tampered payloads, unknown formats, unsupported versions, and materialization above `memory.max_note_bytes`. Importing the same snapshot twice is idempotent: claim identities are deterministic, so a second run adds no duplicates. The response reports claims seen, materialized, skipped duplicates, matched claim ids, and any claim ids that did not materialize.

### `memory_scopes`

`{ "vault"? }`. Lists every `scope` claim qualifier with its claim count, the number of claims with no scope, and the total. Read-only. A scope is a qualifier on a claim, not a separate index; it partitions retrieval only when a caller names it, and `global` is the layer admitted alongside any partition by default.

### `memory_retention`

`{ "vault"?, "expiring_within"? }`. Reports the retention picture without deleting anything: `active_claims_with_expiry`, `expired`, `expiring`, `no_expiry`, `superseded_assertions`, and — when `expiring_within` (seconds) is given — `window_expiring`, up to 100 claims whose expiry falls inside that window. Expired claims are hidden from default retrieval but stay in the vault and the index.

### Scoped knowledge

A claim may carry a `scope` qualifier such as `personal`, `project/vaultorium`, or `global`. Retrieval is unscoped by default, so every claim is a candidate. Passing `scope` switches to strict isolation: only claims carrying that exact qualifier plus claims scoped `global` are admitted; unscoped claims and other partitions are excluded, and `include_global: false` narrows the result to the single partition. `memory_recall` accepts the same triple. Scope adds no separate storage: it is part of the qualifier set hashed into the claim id, and it can be listed with `memory_scopes`.

### Memory policies

Memory policies are expressed through claim qualifiers and reported, never applied destructively:

- `expires_at` marks the instant a claim stops being current. Default retrieval hides an expired claim and reports `claim expired` in an explain trace; `include_expired: true` returns it, and it always stays in the vault and the index. `memory_retention` audits the picture.
- Supersession (`memory_correct`) keeps the older assertion for audit. `memory_retention` counts those assertions; nothing prunes them automatically.
- Event pruning is the only step that discards history, and only through `memory_maintenance` with an explicit `prune_events` and retention window.

Claims without an expiry or scope qualifier are ordinary knowledge and are never removed by policy. Sensitivity labels and approval workflows are not part of this surface; policy is expressed only through claim qualifiers.

### Claim format

```markdown
---
vaultorium:
  aliases:
    BTC: Bitcoin
  predicates:
    primary_exchange:
      functional: true
  claims:
    - subject: user
      predicate: primary_exchange
      object: Binance
      valid_from: 2026-01-01
      valid_until: 2026-06-01
      qualifiers:
        account: spot
---

# Note
```

or a fenced block:

````markdown
```vaultorium
- subject: user
  predicate: builds
  object: Vaultorium
```
````

`valid_until` is exclusive; a date-only value means the end of that day. Omit a bound for an open interval. `literal` replaces `object` for scalar values.
