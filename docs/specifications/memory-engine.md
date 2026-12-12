# Memory Engine

Status: v1, deterministic core with the complete 80-tool surface. Last updated: 2026-12-12.

The memory engine turns an Obsidian vault into an evidence-grounded knowledge index. Markdown is authoritative. SQLite is a derived index that can be deleted and rebuilt. The engine does not require an LLM, embeddings, a network connection, PostgreSQL, Docker, or a background daemon.

## 1. Scope

In scope:

- Stable document identity, claims, assertions, evidence, entities, relations,
  contradictions, and derived summaries.
- Distinct valid time and knowledge time.
- Deterministic ingestion, retrieval, consolidation, and explanation.
- On-demand execution through the existing worker process.
- One service API behind 80 MCP tools (16 core tools plus 64 additive ones).
- Reproducible evaluation through the Vaultorium Evaluation Suite.

Out of scope for v1:

- Embedding-based semantic search.
- LLM-based extraction from arbitrary prose.
- Multi-user tenancy or hosted storage.
- Write-back of derived insights into user notes without an explicit request.

Free-form prose is not silently converted into claims. Claims come from explicit Markdown structures. The engine never reports understanding it cannot cite.

## 2. Vault format

Claims are declared in YAML frontmatter under `vaultorium.claims`, or in fenced `vaultorium` blocks. Every claim names a subject, a predicate, and either an entity object or a literal.

```markdown
---
vaultorium:
  id: crypto-strategy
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
      authority: 80
      method: explicit
---

# Crypto strategy
```

A fenced block uses the same claim schema:

````markdown
# Decisions

```vaultorium
- subject: user
  predicate: builds
  object: Vaultorium
  valid_from: 2026-12-01
```
````

Fields:

| Field | Meaning |
|---|---|
| `subject` | Entity name. Normalized and alias-resolved. |
| `predicate` | Lowercase relation name. |
| `object` | Entity name. |
| `literal` | Scalar value instead of `object`. |
| `polarity` | `positive` (default) or `negative`. |
| `qualifiers` | Scalar string map. Part of claim and contradiction scope. |
| `valid_from`, `valid_until` | Valid time. Start inclusive, end exclusive. |
| `observed_at` | When the information was observed. Optional. |
| `authority` | 0..100. Defaults: explicit 80, extracted 50, corrected 100, inferred 30. |
| `method` | `explicit`, `extracted`, `corrected`, or `inferred`. |

A date-only `valid_until` is inclusive at day granularity and stored as the next midnight, exclusive. Unknown bounds are `NULL` (open-ended).

`vaultorium.id` provides a stable document identity across renames and moves. It may contain letters, digits, `:`, `_`, `-`, and `.`. Without it, identity is derived from the path, with an unambiguous content-hash rename fallback.

`vaultorium.aliases` maps alternative names to a canonical entity. `vaultorium.predicates` declares predicate semantics; functional predicates conflict on different objects within the same scope and overlapping time.

## 3. Architecture

```mermaid
flowchart LR
  Vault[Markdown vault] --> Parser[Ingest and parser]
  Parser --> Core[Memory engine]
  Core --> DB[(SQLite + FTS5)]
  Core --> Summaries[Derived hierarchy]
  Core --> API[Service API]
  API --> MCP[80 MCP tools]
  API --> CLI[CLI]
  DB --> API
```

One crate, `vaultorium-memory`, with explicit modules. The router never loads the engine. The core worker opens the vault-local database at `.vaultorium/memory.sqlite3` for one request, performs the operation, and exits. No engine process is resident while idle. The router's idle memory baseline is therefore unchanged.

SQLite settings: WAL, `synchronous=OFF`, foreign keys on, five-second busy timeout, prepared statements, and transactional writes. Every write is idempotent under content-addressed identifiers. The index is derived, so skipping fsync is a deliberate durability trade: a power loss can leave a corrupt file, which the engine discards and rebuilds from Markdown. Process crashes are recovered by SQLite WAL.

## 4. Data model

| Table | Responsibility |
|---|---|
| `documents` | Current path, title, content hash, revision, status, timestamps. |
| `document_paths` | Append-only path history with first and last seen times. |
| `document_revisions` | Content hashes that entered the index. |
| `entities` | Canonical name, normalized key, kind. |
| `entity_aliases` | Alias to entity mapping with deterministic conflict handling. |
| `predicates` | Predicate name and functional flag. |
| `claims` | Canonical proposition: subject, predicate, object or literal, polarity, qualifiers. |
| `evidence` | Document, revision, heading path, excerpt, hashes, line hints, validity. |
| `assertions` | One source's statement of a claim, with valid and knowledge times. |
| `memory_fts` | FTS5 projection of claims and evidence excerpts. |
| `contradictions` | Derived, scoped conflicts and resolutions. |
| `belief_revisions` | Explicit corrections from one claim to another. |
| `summaries` | Derived topic and cluster nodes. |
| `summary_dependencies` | Claim dependencies for precise invalidation. |
| `events` | Append-only audit log for ingest, stale, forget, correct, consolidate. |
| `meta` | Schema version, protocol version, last ingestion. |

Identity rules:

- `document id` is the explicit frontmatter id with a `docid_` prefix, or a content-addressed path id. A rename is reconciled by explicit id first, then by a unique content-hash pair. Two identical documents are never merged.
- `entity id` is a hash of the NFKC-normalized, case-folded name.
- `claim id` is a hash of canonical subject id, predicate, object representation, polarity, and sorted qualifiers. It does not depend on path, line number, or raw wording.
- `evidence id` is a hash of document id, normalized excerpt hash, and heading path.
- `assertion id` is a hash of claim id, document id, excerpt hash, both valid bounds, polarity, and method.

One claim may have many assertions. A newer assertion supersedes an older one in knowledge state; it never deletes it.

## 5. Time

| Field | Meaning |
|---|---|
| `valid_from`, `valid_until` | When the proposition is true in the world. |
| `observed_at` | When the engine or source observed it. Optional. |
| `recorded_at` | When the row entered the index. |
| `superseded_at` | Knowledge time when the assertion stopped being current. |

Queries:

- Valid time: `memory_search` with `as_of` returns assertions whose interval contains the point.
- Knowledge time: `as_of_knowledge` returns assertions recorded at or before the point and not superseded at or before it.
- `status=active|history|all` selects current, superseded, or both.

A late-arriving note is indexed with a new `recorded_at` even when its valid time is in the past. A retroactive correction creates a new assertion and supersedes the old one at the correction time. `valid_until` and `superseded_at` are never interchanged.

Rebuild equivalence compares the active logical projection. Wall-clock columns (`recorded_at`, `first_seen_at`, `created_at`, `verified_at`, `detected_at`) are excluded; they are provenance, not knowledge state.

## 6. Evidence and invalidation

Every assertion points to an evidence row containing:

- document id and path,
- content hash and revision,
- heading path,
- excerpt and excerpt hash,
- line range as a navigational hint.

On re-ingest:

- An unchanged excerpt keeps its evidence identity and assertion identity; line hints are refreshed.
- A removed or changed assertion is superseded and its FTS row is removed.
- Evidence from an older revision becomes `historical` when no active assertion references it.
- Summaries depending on affected claims are marked stale before a rebuild.

`memory_status` revalidates source hashes. A file changed on disk marks its evidence and active assertions `stale` without deleting them. The next ingest replaces them. Deleting a source retracts its assertions; other sources are untouched.

Read operations probe file modification times and sizes before answering. A changed or new note is re-ingested automatically. Missing notes are not retracted by that probe, so a transient unmount cannot delete knowledge; `memory_status` marks missing sources stale and `memory_rebuild` prunes them.

## 7. Contradictions

Conflicts are evaluated on subject, predicate, qualifiers, object, polarity, predicate functionality, and temporal overlap.

| Situation | Result |
|---|---|
| Different objects on a multi-valued predicate | Compatible. |
| Different objects on a functional predicate, overlapping time | Contradiction. |
| Same object, opposite polarity, overlapping time | Contradiction. |
| Functional predicate, disjoint time intervals | Succession, not a contradiction. |
| Different qualifier scope | Not compared. |
| Low-authority or inferred evidence | `uncertain`, not a hard contradiction. |
| Explicit correction | `resolved`, with the winner recorded. |

Conflicting assertions are preserved. Resolution never deletes the losing side. `memory_correct` writes a Markdown correction note, supersedes the old claim's active assertions, records a belief revision, and recomputes derived conflicts.

## 8. Retrieval

Pipeline:

1. Intent rules: general, evidence, temporal, evolution, contradiction.
2. Candidate generation: FTS5 BM25 with prefix tokens; entity/alias lookup; bounded recent fallback for empty queries.
3. Filters: valid time, knowledge time, status, entity, predicate, evidence validity.
4. Deterministic rank fusion with reciprocal rank fusion.
5. Deduplication by claim, keeping the best assertion.
6. Evidence loading.
7. Optional context assembly.

Tie-breaking is score descending, claim id ascending, assertion id ascending. `memory_explain` returns the intent, strategy, candidates, ranks, scores, inclusion, and exclusion reasons. `memory_search` returns hits without the trace.

The engine does not claim embedding-based semantic retrieval. FTS5 is lexical. Prefix matching is explicitly documented and tested.

## 9. Summaries and context

The derived hierarchy is:

1. topic summary,
2. entity cluster summary,
3. individual claim,
4. evidence.

Every summary has a stable id, child references, claim dependencies, a dependency hash, and a token estimate. Summaries are rebuilt from active claims and evidence; they are never authoritative. A changed dependency marks only the affiliated summary stale.

Rebuilds are selective. Ingest collects the claim ids it inserted or superseded, resolves their topics, and rebuilds only those topics plus any topic already marked stale; untouched topics keep their rows, identities, and text. A change touching more than 500 claims falls back to a full rebuild. `memory_consolidate` always rebuilds the whole hierarchy. The ingest report returns `summaries_rebuilt` so callers can see the scope of a change.

`memory_context` selects claims by relevance, expands from topic summary to claims, attaches citations, suppresses duplicates, and never exceeds the requested token budget. The estimator is one token per four Unicode scalar values, documented and conservative. Omissions are reported with reasons. `memory_context_plan` returns the same selection as a plan with token costs, omissions, expansion suggestions, a plan hash, and a cursor; `memory_context_continue` pages through it and reports when the index changed underneath the cursor.

## 9.5 Worker protocol and reserved state

The router sends one JSON request per worker process:

```json
{ "version": 1, "op": "memory_search", "args": { "query": "..." } }
```

`version` defaults to 1 when absent. A worker refuses any other value with the `unsupported_protocol` code, and refuses a request larger than 16 MiB by size instead of buffering it first. The semantic cache worker applies the same version check to every request line and bounds each line at 16 MiB.

`.vaultorium` inside the vault is reserved for engine state: the derived index, snapshots, and generated memories. Every mutating vault tool refuses a path whose first component is `.vaultorium`, so the index cannot be replaced through the note or attachment tools. The engine writes its own notes through a temp file, `fsync`, and rename, so a crash never leaves a short note under its final name.

Free-text arguments (`note`, `reason`, and a checkpoint `summary`) are prose, never structured input: a leading claim fence inside them is escaped so quoted text cannot mint claims. Frontmatter and claim fences refuse YAML anchors and aliases before parsing, which removes the alias-expansion path.

## 10. MCP surface

All tools accept an optional `vault` alias and are thin adapters over the same service.

| Tool | Input | Output |
|---|---|---|
| `memory_search` | query, limit, as_of, as_of_knowledge, status, entity, predicate, include_stale, explain, scope, include_global, include_expired | ranked claims with evidence |
| `memory_recall` | query, limit, as_of, scope, include_global, include_expired | compact claims with citations |
| `memory_retain` | subject, predicate, object or literal, note, valid bounds, observed_at, qualifiers, authority | claim id, note path, ingest report |
| `memory_correct` | claim_id, object or literal, valid bounds, reason | new claim id, superseded claim, note path |
| `memory_forget` | scope claim/assertion/document, id, reason | retracted count |
| `memory_evolution` | topic or entity, limit | ordered state changes with evidence |
| `memory_timeline` | from, to, entity, limit | assertions ordered by valid time |
| `memory_entity` | name, limit | entity, aliases, claims |
| `memory_relations` | entity, depth 1..3, limit | directed edges with evidence |
| `memory_evidence` | claim_id, include_historical | every assertion and citation |
| `memory_contradictions` | status open/uncertain/resolved/all, limit | conflicts with both sides |
| `memory_consolidate` | dry_run | recomputed counts |
| `memory_context` | query, budget, as_of | selected context, omissions, warnings |
| `memory_status` | none | counts, stale state, size, logical hash |
| `memory_rebuild` | force, prune, vacuum | ingest report, logical hash, status |
| `memory_explain` | query, limit, as_of | full retrieval trace |
| `memory_inspect` | claim_id, include_history, event_limit | claim, assertions, contradictions, revisions, summaries, events |
| `memory_compare` | claim_a, claim_b | verdict, temporal overlap, qualifiers, recorded contradiction |
| `memory_validate` | claim_ids (≤100) or query (≤50), limit | per-claim issues, overall ok |
| `memory_batch_retain` | claims[] (≤100) | claim ids, note paths, ingest report |
| `memory_graph_neighbors` | entity, direction both/outgoing/incoming, limit | edges with predicate, claim, and evidence |
| `memory_graph_path` | from, to, max_depth 1..6, limit | path, hops, edges |
| `memory_graph_explore` | entity, depth 1..3, node_limit ≤200 | nodes by distance, edges between them |
| `memory_impact` | scope claim/entity/document, id, limit | contradictions, revisions, summaries, related claims |
| `memory_verify_evidence` | claim_id or document_id, limit ≤1000 | per-evidence excerpt, citation-line, and source-hash state |
| `memory_trace` | summary_id or claim_id, max_depth 1..4, limit ≤500 | hierarchy, claims, evidence, dependents |
| `memory_source_inspect` | path or document_id, history_limit ≤200 | identity, path history, revisions, counts, events |
| `memory_source_ingest` | path, force | change report, revision, active assertions |
| `memory_context_plan` | query, budget ≤100000, as_of, limit ≤200 | plan items, omissions, warnings, plan hash, cursor |
| `memory_context_expand` | summary_id or claim_id, budget, max_depth 1..4, limit | nodes, claims, evidence, omissions |
| `memory_context_continue` | cursor, limit ≤200 | next page, next cursor, stale flag |
| `memory_context_compare` | query_a, budget_a, query_b, budget_b, as_of | shared and unique items, coverage, deltas |
| `memory_session_open` | actor, title, query, budget, metadata | session id, initial context, retention note |
| `memory_checkpoint` | session_id, summary, claims (≤100), claim_ids (≤200), labels (≤20) | checkpoint id, note path, written and linked claims |
| `memory_session_resume` | session_id, query, budget, limit | session, checkpoints, claims, evidence, context, warnings |
| `memory_session_close` | session_id, limit | closed session, candidate claims, retained 0 |
| `memory_integrity_check` | limit ≤500 | integrity and foreign-key results, logical checks, missing files |
| `memory_diagnostics` | none | database and WAL size, pages, versions, table counts, logical hash |
| `memory_maintenance` | dry_run, revalidate, analyze, vacuum, fts_rebuild, prune_events, event_retention_days | steps run with counts, cutoff, before and after sizes |
| `memory_snapshot_export` | path, name, include_history, overwrite | snapshot path, bytes, payload hash, counts |
| `memory_snapshot_import` | path, dry_run | materialized and skipped counts, matched and missing claim ids |
| `memory_scopes` | none | scope qualifiers with counts, unscoped total, total claims |
| `memory_retention` | expiring_within | expiry and supersession counts, window of upcoming expiries |

Scopes are claim qualifiers, not storage partitions. An unscoped search admits every claim; a `scope` filter admits only that exact qualifier plus `global` claims, and `include_global: false` narrows it to the partition alone. Claims without a scope stay isolated from scoped queries. Policies are qualifier-driven and non-destructive: `expires_at` hides a claim from default retrieval without deleting it, superseded assertions stay for audit, and `memory_retention` reports the picture. Sensitivity labels and approval workflows are out of scope for v1. `memory_explain` lists excluded candidates with their first failing filter (`scope filter`, `claim expired`, and so on).

Sessions are bookkeeping, not knowledge: a session row records who opened it and when, `memory_checkpoint` writes its summary and any new claims as Markdown notes under `memory.store_dir`, and `memory_session_close` only proposes candidates. Nothing is retained without an explicit call, and losing the index loses session bookkeeping while the checkpoint notes remain in the vault. Schema 3 adds the `sessions` and `session_checkpoints` tables; existing databases pick them up through `CREATE TABLE IF NOT EXISTS` on open.

Continuation cursors are opaque to the caller: JSON carrying the query, budget, `as_of`, an offset, and a plan hash over the ordered `(level, id, tokens)` list. Re-running a plan is deterministic, so a cursor reproduces the same order; when the index changed since the cursor was created, the response sets `stale_cursor` and continues from the recorded offset instead of failing.

Errors use stable codes: `invalid_params`, `not_found`, `conflict`, `unsupported`, `read_only`, `internal`.

A read-only vault opens the existing index with `SQLITE_OPEN_READ_ONLY` and `query_only`, disables automatic ingestion, and rejects every mutating memory operation with `read_only`. Read operations therefore require an index built once by a writable process. Claim inputs are bounded before writing: subject 1024 characters, predicate 256, object/literal 8192, note and correction reason 32768, up to 16 qualifiers, and authority 0..=100. Identifiers reject control characters, and generated YAML escapes them.

Snapshot export refuses hidden and excluded directories, refuses symlinked parents, replaces an existing file only with `overwrite=true`, and writes mode 0600 through a same-directory rename. Import validates the canonical source path, the payload hash, the 64 MiB snapshot cap, and `memory.max_note_bytes`, sanitizes the generated note name, and escapes the generated frontmatter.

## 11. Acceptance vectors

The Rust test suite covers:

- frontmatter and fenced claim parsing; malformed frontmatter rejection;
- date-only validity boundaries and open intervals;
- incremental versus forced rebuild equality;
- cross-vault rebuild determinism;
- valid-time versus knowledge-time behavior, including late-arriving facts;
- rename preserving document identity;
- summary dependency isolation across topics;
- functional versus multi-valued contradiction semantics, temporal overlap,
  and non-overlap;
- correction supersession and resolved records;
- evidence revalidation after line shifts;
- claim retraction through `memory_forget`;
- retained Markdown memories being searchable;
- context budget compliance and citation coverage;
- context plan paging: unique items per page, exhaustion, invalid cursors, and stale-cursor detection after an index change;
- context expansion reaching claims and evidence within budget, with omissions when it does not fit;
- evidence verification catching a missing excerpt, a source-hash change, and a citation line shift, then reporting the repaired citation after re-ingest;
- graph neighbours, shortest path, bounded exploration, and dependency impact;
- batch retention all-or-nothing behaviour and single-source ingest bounds;
- session lifecycle: open with initial context, checkpoint writing only explicit knowledge, resume after reopening the engine, close proposing candidates with `retained` 0, and conflicts on double close or a closed-session checkpoint;
- rejected checkpoints leaving no notes and no rows behind;
- integrity checks passing on a healthy index, tolerating stale evidence, and failing on a missing source file;
- maintenance dry runs changing nothing, and a full-text rebuild keeping search and integrity intact;
- malformed, oversized, and symlinked sources;
- hostile query text not damaging storage.

The VES suite adds retrieval quality, MRR, nDCG, contradiction F1, stale detection, ranking determinism, summary faithfulness, security pass rate, index time, and RSS at 200, 10,000, and 50,000 claims. See [ves.md](ves.md).

## 12. Resource budgets

| Metric | Target |
|---|---|
| Router idle RSS | <= 5.5 MiB, unchanged from the existing baseline |
| Idle engine processes | 0 |
| Engine active RSS, 200 claims | <= 15 MiB |
| Engine active RSS, 10k claims | <= 25 MiB |
| Engine active RSS, 50k claims | <= 64 MiB |
| Warm retrieval p95, 10k claims | <= 100 ms |
| Full index, 10k claims | <= 60 s |
| 10-minute soak growth | <= 5% |

Budgets are measured by VES and recorded in `docs/benchmarks.md`. They are not marketing claims; a failed budget is reported with the actual number.
