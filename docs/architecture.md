# How Vaultorium works

Vaultorium connects MCP clients to an Obsidian vault. It has two Rust binaries: `vaultorium`, which serves MCP and owns authentication, and `vaultorium-core`, which performs vault work and hosts the memory engine CLI that `vaultorium memory` forwards to. This page explains the process model, the request path, and the safety rules behind the tool calls.

MCP means Model Context Protocol. Vaultorium implements Streamable HTTP at `/mcp` for remote clients and stdio for desktop clients such as Claude Desktop.

## Design goals

Vaultorium keeps notes in Markdown and respects the existing vault layout. The public surface is limited to MCP and the OAuth endpoints needed by ChatGPT. The router stays small enough to run continuously on a modest server, while expensive vault and model work happens only during a request.

Vaultorium does not replace Obsidian, host a multi-tenant service, or reproduce every community plugin. The vault remains the source of truth, and the index is disposable.

## Request path

```mermaid
sequenceDiagram
  participant C as MCP client
  participant R as vaultorium router
  participant W as vaultorium-core
  participant V as Obsidian vault
  C->>R: POST /mcp tools/call
  R->>R: validate bearer, host, session
  R->>W: one JSON request on stdin
  W->>V: safe read or write
  W-->>R: one JSON response on stdout, then exit
  R-->>C: MCP content block
```

The router reads the config, validates bearer and OAuth tokens, serves `/health`, `/mcp`, and OAuth discovery and authorization endpoints, and owns MCP sessions. It does not scan a vault, load an embedding model, or keep a vector index.

The worker starts for each non-semantic tool call. The router writes one `CoreRequest` JSON object to its stdin, reads one `CoreResponse` object from stdout, and waits for the process to exit. A timeout kills the child.

Semantic search uses a cache worker. On the first semantic call, the router starts `vaultorium-core semantic-cache`, which loads the model and serves newline-delimited requests on stdin and stdout. The router keeps it warm until `semantic.cache_idle_seconds` expires, then stops it. If the router exits, the pipe closes and the worker exits.

The split keeps the long-running process small. Vault reads, large listings, and model work can use memory or CPU while a call is active, but they do not stay resident. The router trims glibc arenas with `malloc_trim(0)` after a worker response so a large listing does not become permanent idle memory. Tool outputs are bounded by `max_output_bytes`; note and attachment reads have separate byte limits.

The first semantic query after an idle eviction waits for the model to load. Later queries use the warm cache. Without a model, lexical search and the core note tools remain available.

Concurrent worker processes are bounded by an admission semaphore, and the MCP transport has a hard session cap with a 120-second idle limit. The systemd unit adds cgroup task and memory limits. The router rejects a token file that is world-readable, a short bearer token, a non-loopback unauthenticated bind, an empty host allowlist, and a public HTTP origin.

## MCP transports

Vaultorium serves Streamable HTTP at `/mcp` on `127.0.0.1:8787`. A public HTTPS tunnel or reverse proxy forwards to that loopback port. Host validation uses `public_url` and `allowed_hosts`.

The stdio transport runs the same server type and starts the same worker. It is intended for desktop clients that launch the process directly, such as Claude Desktop.

`/health` is unauthenticated and returns status, version, uptime, request count, semantic worker state, vault count, and read-only vault count. `crates/vaultorium/tests/http_surface.rs` starts the router on an ephemeral port and asserts the health payload, the security header set (including HSTS for a public HTTPS origin), the unauthenticated `/mcp` challenge, and host-guard rejections. It does not return vault names or aliases, note content, paths, or secrets.

Every `/mcp` request requires `Authorization: Bearer <token>` or `X-API-Key`. The token is either the static token or an OAuth access token, and comparisons use constant time. Missing or invalid tokens receive `401` with a `WWW-Authenticate` header pointing to the protected-resource metadata.

OAuth 2.1 discovery is available at `/.well-known/oauth-protected-resource` and `/.well-known/oauth-authorization-server`, including path variants under `/mcp`. Dynamic Client Registration is `POST /oauth/register`. The authorization-code flow uses PKCE S256 at `GET/POST /oauth/authorize`, and `POST /oauth/token` issues or refreshes tokens. The browser form asks for the static token or `VAULTORIUM_OAUTH_PASSWORD`. Clients, codes, access tokens, and refresh tokens live in memory and disappear on restart.

MCP sessions use the in-memory `LocalSessionManager`. A restart drops them and clients initialize again. The worker does not share state between calls except the on-disk index.

## Tool contract

The `vaultorium-types` crate defines the shared contract:

- the TOML `Settings` and `VaultSettings` shapes;
- each tool's argument struct, which is serialized into the MCP input schema and parsed by the worker;
- the `CoreRequest` and `CoreResponse` envelopes;
- canonical operation names.

The router exposes tool schemas and the worker implements them. Both read the same definitions, so an argument change does not drift between two copies.

## Vault safety

Vault paths are always relative to the configured root. `safe_rel` rejects absolute paths, `..`, filesystem prefixes, and null bytes before touching the filesystem. `safe_existing` canonicalizes a path and verifies that it stays under the canonical vault root. A symlink to `/etc/passwd` is rejected. Writes and deletes also refuse a symlink as the final component.

Writes use a unique temporary file in the destination directory, then `write_all`, `sync_all`, `rename`, and a directory `sync_all` on Unix. Parent directories are created one component at a time with a symlink check. Vaultorium does not use a blind `create_dir_all` through a symlink.

Deletes move a note to `.trash/<timestamp>/<name>`. There is no permanent-delete tool. Scans exclude `.obsidian`, `.trash`, and `.git` by default. Read-only vaults reject mutations at the worker boundary; memory reads open the existing index with SQLite read-only flags and automatic ingestion disabled.

## Markdown and graph

Direct-path tools enforce the same `exclude` and extension policy as vault scans. Note tools require a configured Markdown extension; attachment tools accept other files but reject excluded directories. The dedicated trash tools can list and restore `.trash` entries.

The parser extracts YAML frontmatter, aliases, frontmatter tags, inline tags, headings, wikilinks, embeds, Markdown links, and block headings. Inline tags inside code fences and inline code are ignored.

Link resolution follows Obsidian's practical rules: exact vault-relative path, filename stem, title, or alias, with a case-insensitive fallback. The graph uses resolved internal links; backlinks are the reverse edges. Duplicate undirected edges collapse in the graph response.

`move_note` does not rewrite links in v0.2. Its response returns `links_updated: false` so a caller does not assume that Obsidian updated the vault.

## Memory engine

The memory engine is a separate library and worker binary. Markdown remains the source of truth. Explicit claims in frontmatter or fenced `vaultorium` blocks are parsed into documents, claims, assertions, evidence, entities, and summaries in a vault-local SQLite database at `.vaultorium/memory.sqlite3`.

The engine opens that database only for the duration of a request. There is no resident memory process: an idle engine uses zero process memory. The router never links SQLite, so the router idle baseline is unchanged. A read-only vault opens the existing database with `SQLITE_OPEN_READ_ONLY` and `query_only`, refuses mutations before dispatch, and disables automatic ingestion; the index must have been built once by a writable process.

SQLite uses WAL, a five-second busy timeout, transactional writes, and FTS5 for lexical retrieval. Derived rows are content-addressed and idempotent. A source edit supersedes assertions instead of deleting them; an unchanged excerpt keeps its identity while line hints are refreshed. Read operations stat note mtimes and sizes and re-ingest changed sources before answering. Missing notes are handled by `memory_status` and `memory_rebuild`, not by the read probe, so a transient mount cannot retract knowledge. `memory_status` revalidates file hashes and marks changed sources stale. `memory_rebuild --force` deletes the derived index and reproduces the same active logical state from Markdown.

The memory engine's data model, time semantics, contradiction rules, retrieval pipeline, and tool contracts are in [Memory engine](specifications/memory-engine.md).

Beyond search and retrieval, the same service exposes knowledge inspection and validation, batch retention with all-or-nothing writes, bounded graph traversal, per-evidence verification against the files on disk, source inspection and single-source re-indexing, and budgeted context planning with cursor paging. `memory_verify_evidence` revalidates source hashes and then reports, per evidence record, whether the excerpt is still present and whether the stored citation lines still match; it never rewrites evidence, so repair stays an explicit re-ingest. `memory_source_ingest` is bounded to one vault-relative file and rejects absolute paths, `..` segments, symlink escapes, directories, and missing files. Context cursors are opaque JSON carrying the query, budget, `as_of`, an offset, and a plan hash over the ordered `(level, id, tokens)` list; a hash mismatch marks the page `stale_cursor` without failing it.

Sessions are explicit-retention bookkeeping. `memory_session_open` records who is working and can return initial context; `memory_checkpoint` writes its summary and any new claims as ordinary Markdown notes under `memory.store_dir`, so the vault stays the source of truth; `memory_session_resume` replays a session's checkpoints with the claims they link; and `memory_session_close` only proposes candidates, reporting `retained: 0`. Schema 3 adds `sessions` and `session_checkpoints` to the derived index, so a full rebuild or a discarded index loses session bookkeeping while the checkpoint notes remain. `memory_integrity_check` combines SQLite integrity and foreign-key checks with logical checks over claims, evidence, full-text rows, summaries, sessions, and source files; `memory_diagnostics` reports storage state and the logical hash; `memory_maintenance` runs revalidation, event pruning, full-text rebuild, `ANALYZE`, `VACUUM`, and a WAL checkpoint, and its `dry_run` changes nothing.

Scopes and policies are claim qualifiers, not new storage. `memory_search` and `memory_recall` take `scope` for strict partition isolation (plus the `global` layer by default, or alone with `include_global: false`) and `include_expired` to reveal claims past their `expires_at`. Expiry hides a claim from default retrieval without retracting it; the index and the vault keep it, and `memory_retention` reports expired, expiring, lifetime, and superseded counts without deleting anything. `memory_scopes` lists the partitions in use. `memory_explain` reports every excluded candidate with the first filter it failed. Portable snapshots close the import/export boundary: `memory_snapshot_export` writes a hashed JSON projection of claims with provenance, and `memory_snapshot_import` validates format, version, payload hash, size, and path safety before materializing a Markdown note and ingesting it, so imported knowledge stays editable and rebuildable. Snapshot writes reject hidden and excluded directories, refuse symlinked parents, replace only with `overwrite=true`, and use a mode-0600 temporary file plus rename. Import sanitizes the note name and frontmatter and enforces both the 64 MiB snapshot cap and `memory.max_note_bytes`.

## Semantic index

The cache worker loads `potion-base-8M` from a local directory. It is a Model2Vec static embedding model with 256 dimensions and a size around 30 MB. It is downloaded during setup and is not committed to git. Only the cache worker loads it, and the worker stops after the idle window.

The worker chunks note bodies by paragraphs and long lines, using `max_chars` (default 1200). Each chunk is embedded as `title + "\n" + chunk`. The index is a little-endian binary file:

```text
8   bytes  magic "VLTIDX01"
4   bytes  version
4   bytes  dimension
4   bytes  entry count
4   bytes  note count
8   bytes  built_at (Unix seconds)
8   bytes  model stamp (size XOR mtime)
... entries ...
```

Each entry stores the vault-relative path, chunk ordinal, start line, a short snippet, a BLAKE3 content hash, and the `f32` vector. Queries use cosine similarity, then sort and keep the best chunk per note.

If the index is missing, stale against note mtimes, or built with a different model stamp, the worker rebuilds it for vaults with at most `auto_reindex_max_notes` notes (default 500). Larger vaults return an error that asks for an explicit `reindex`, which prevents a tool call from spending minutes on a large vault.

The index file is disposable. Deleting it and calling `reindex` is safe.

## Terminal interface

The `vaultorium` binary is both the server and the operator CLI. Both platforms expose the same commands. The visual layer lives in `src/cli/` and runs only for interactive commands: `init`, `doctor`, `status`, and `benchmark`. `serve` and `stdio` do not start a spinner, progress renderer, animation thread, or terminal UI.

The CLI has a static renderer and an event-driven renderer. The static renderer composes headings, status rows, memory gauges, and setup or diagnostic results. The event-driven renderer owns the task spinner and benchmark progress bar, and both exist only while work is running. stdout and stderr capabilities are detected separately: stdout controls layout and color, stderr controls animation. If stderr is redirected, the command emits no cursor or carriage-return animation.

Layout width comes from `COLUMNS`, and Unicode glyphs fall back to ASCII when the locale or console cannot represent them. Output becomes plain when stdout is not a terminal. `--plain`, `--no-color`, and `--quiet` are explicit overrides.

`status` finds the router PID from `/health`, then reads `VmRSS` and `VmHWM` from `/proc/<pid>/status` on Linux or the process working set through native `GetProcessMemoryInfo` on Windows. `benchmark` samples the same process over a controlled interval and accepts `--json` for scripts.

## Deployment

The Linux installer creates a systemd unit for the dedicated service user with `ProtectSystem=strict`, `ProtectHome=read-only`, `NoNewPrivileges`, `PrivateTmp`, `RestrictAddressFamilies`, and explicit `ReadWritePaths=` for the state directory and the exact vault. The app binds loopback only. Any HTTPS tunnel or reverse proxy can terminate TLS and forward to `<bind>/mcp`; [Tunnels](tunnels.md) documents common options.

The model and index live in the configured state directory. The vault is an explicit `[[vaults]]` path, and the binaries live in the configured prefix. The bearer token is a mode-0600 file owned by the service user. `vaultorium init` creates it without printing the secret, and `vaultorium doctor` checks its permissions before the service starts.

## Failure and recovery

- A worker timeout kills the child and returns an MCP error.
- A corrupt index returns `stale_index`; run `reindex`.
- A missing model returns `model_missing` with the expected path and setup instruction.
- A service crash is restarted by systemd after two seconds.
- Token rotation requires replacing the token file and running `systemctl restart vaultorium`.
- A missing optional semantic model leaves the core note tools and lexical search available; `doctor` reports a warning.

## Tests

`cargo test -p vaultorium-core` covers path traversal, symlink escape, atomic CRUD, trash, frontmatter, tags, links, lexical search, graph resolution, daily notes, and attachments. `--features semantic` adds the chunker and, when a local model is present, a real embedding round-trip.
