# Security

## Reporting

Use the repository's private GitHub security advisory form. Do not open a public issue for a vulnerability. Include a minimal reproduction, the affected version, and the impact.

## Threat model

The public endpoint is an authenticated read/write surface over the user's notes. The main risks are:

1. Internet exposure. Tailscale Funnel or another tunnel makes `/mcp` reachable from the public internet. A stolen static token or OAuth access token gives the holder the same access as the connector.
2. Path escape. A model could request `../../.ssh/id_rsa` or a symlink. The worker rejects absolute paths, `..`, null bytes, and symlink escapes, and refuses to write through a symlink. Writes stay inside the configured vault roots.
3. Destructive writes. A model can overwrite or move notes. Deletes go to `.trash`; there is no permanent-delete tool. Use `read_only = true` for recall-only deployments.
4. Prompt-driven exfiltration. The model sees note content. Do not point Vaultorium at a vault containing secrets you would not send to the selected model provider.
5. Supply chain. The Model2Vec model is downloaded from Hugging Face. Pin or verify the artifact if your threat model requires it.
6. Memory poisoning. A model can call `memory_retain` and `memory_correct`, which write Markdown claims. Treat retained memories as untrusted assertions, review them, and use `memory_forget` or delete the generated notes when a claim is wrong. Claims never execute and never leave the vault.

## Token handling

- `vaultorium init` generates 32 random bytes, stores them in a mode-0600 token file on Unix, and does not print the token. On Windows the file inherits the user's profile ACL; restrict it further with NTFS if other local users share the machine.
- The server refuses to start with a token shorter than 32 characters, a token file readable by group or others, or a token file that is a symlink.
- A system install stores the token in `/etc/vaultorium/token`, owned by the service user so the service can read it. Keep it out of group- and world-readable files.
- Do not commit a token, an env file, or a connector URL containing a token.
- To rotate the token, replace the token file and run `systemctl restart vaultorium`. Update the client afterward. Old OAuth sessions fail after restart because the store is in memory.
- The static token is also the OAuth browser login password unless `VAULTORIUM_OAUTH_PASSWORD` is set to a separate strong secret. Store it in a password manager.
- OAuth authorization codes, access tokens, and refresh tokens are opaque and live only in memory. A restart clears them; clients re-authorize. Access tokens last 1 hour; refresh tokens last 30 days and rotate on use. Access tokens carry the `mcp` scope and the issuing client identity. The token endpoint does not allow a client to request a broader scope.
- Dynamic Client Registration is limited to 64 live clients and 20 registrations per IP per hour. Idle clients and expired grants are pruned. Authorization POSTs are limited to 20 attempts per IP per 15 minutes.
- The `/health` endpoint is unauthenticated. It returns liveness, version, PID, uptime, request count, semantic-worker state, the number of vaults, and the number of read-only vaults. It does not return vault names or aliases, note content, paths, or secrets.

## Local operator commands

- `vaultorium tools` is read-only and needs no config; `--json` makes it machine-readable.
- `vaultorium connect <client>` prints a client entry and never touches the vault. `connect claude-desktop --write` updates only the Claude Desktop configuration file (merging into `mcpServers`), refuses to overwrite a file that is not valid JSON, and leaves every other key and server intact.
- `vaultorium memory ...` forwards to the worker binary, which opens the vault index under the same permission and confinement rules as any other request.

## Resource limits

- Every route gets security response headers. OAuth and health routes also pass through the Host check.
- Request bodies are bounded; the MCP service accepts at most 2 MiB per request.
- The router admits at most four concurrent worker processes and at most 128 MCP sessions. Idle sessions expire after 120 seconds.
- Worker paths, stderr, and stdout never appear in MCP error payloads. Errors are rewritten to `<vault>`, `<config>`, `<core>`, or `<home>` placeholders before they leave the router, and worker stdout is never returned.
- OAuth pending requests, authorization codes, access tokens, and refresh tokens have fixed caps. A full store returns `temporarily_unavailable` rather than growing the router.
- Worker paths and worker stderr are written to the server log, not returned in MCP error payloads.

## Network

- The app binds `127.0.0.1:8787` by default.
- Tailscale Funnel, Cloudflare Tunnel, and a generic HTTPS reverse proxy work the same way: terminate TLS outside the app, proxy to loopback, and keep OAuth or the static bearer token in front. Set `server.trust_proxy_headers = true` only when that proxy overwrites `X-Forwarded-For`.
- The server validates the `Host` header on every route and the `Origin` header on `/mcp`. It rejects an empty `allowed_hosts` list, a public URL without HTTPS, and `allow_no_auth` together with a public URL. Every response carries `nosniff`, frame denial, no-referrer, no-store, a strict CSP, cross-origin isolation headers, and HSTS when `public_url` uses HTTPS.
- Do not bind `0.0.0.0` without an external authentication layer. Unauthenticated mode is accepted only on a loopback bind.
- The systemd unit runs as the dedicated `vaultorium` user with `ProtectSystem=strict`, `ProtectHome=read-only`, `NoNewPrivileges`, `PrivateTmp`, `PrivateDevices`, and a restricted address-family set.

## Vault permissions

The service user must be able to read and write the configured vault. A new vault is created mode 0750 and owned by the service. An existing vault and every parent directory keep their current owner, group, and mode; the installer does not chown or chmod them. It checks service access and stops if the check fails. Grant access with an ACL or a shared group, for example:

```bash
setfacl -R -m u:vaultorium:rwX /home/alice/Obsidian
```

The generated systemd unit grants `ReadWritePaths=` only for the state directory and the exact vault path. `ProtectHome=read-only` still applies, so a vault inside a home directory needs the explicit access above. New files use the service umask (`0077`). Grant group access only if another user must edit them. Run `vaultorium doctor` after changing permissions.

The configured `exclude` list is enforced on direct-path tools as well as scans. A path under `.git`, `.obsidian`, or `.trash` is rejected for reads and writes, except for the dedicated `.trash` list and restore tools. Note tools require a configured Markdown extension; attachment tools accept other extensions inside the vault.

## Model artifacts

`scripts/download-model.sh` verifies SHA-256 for `config.json`, `tokenizer.json`, and `model.safetensors` before enabling semantic search. Override the checksum variables only when you intentionally use a different model.

## Backups

Vaultorium does not back up vaults. Keep the vault in git, restic, or another backup system, and run a restore test before you rely on it. `.trash` is a safety net, not a retention policy.

## OAuth surface

The OAuth metadata, authorization, token, and Dynamic Client Registration endpoints are public. Dynamic Client Registration accepts public clients that use PKCE S256. The consent form is bound to a server nonce, shows the redirect origin, and asks you to continue only when you started the connection.

The Linux installer creates a dedicated `VAULTORIUM_OAUTH_PASSWORD` in `/etc/vaultorium/env`. The browser login uses that password when present, otherwise the static bearer token. Any registered client that knows it can obtain a token. Inspect the redirect host before you enter it. If the login secret leaks, rotate it.

## Memory engine

The memory engine parses explicit claims from Markdown frontmatter and fenced `vaultorium` blocks. Markdown is untrusted input. The parser rejects malformed YAML, files above `memory.max_note_bytes`, and symlinked notes; it does not execute note content, load macros, or fetch links. Claim fields are bounded (subject 1024, predicate 256, object/literal 8192, note 32768, 16 qualifiers), and control characters are rejected in identifiers. Generated YAML escapes control characters instead of embedding them. The SQLite index lives inside the vault at `.vaultorium/memory.sqlite3`; it contains the same claim text and citations as the source notes. Protect the vault permissions as you would the notes themselves.

`memory_retain` and `memory_correct` write new Markdown files under `memory.store_dir` (default `.vaultorium/memories`). Read-only vaults open the existing index with SQLite read-only flags, disable automatic ingestion, and reject every mutating memory tool with `read_only`; recall works only after a writable process has built the index once. The engine does not silently edit user notes. Review generated memories, because a model can record a false or malicious claim; `memory_forget` retracts it from retrieval but does not shred the audit history. Keep vault backups, and treat the index as disposable.

Snapshots are private data. Export refuses hidden and excluded directories, refuses to write through a symlink, and does not replace an existing file unless `overwrite=true`. Export and import use a mode-0600 temporary file followed by a same-directory rename. Import reads only canonical files inside the vault, enforces the 64 MiB and `memory.max_note_bytes` limits, and sanitizes the generated note name and frontmatter.

The engine has no network access, no LLM dependency, and no background daemon. Its only inputs are the vault, the MCP arguments, and the worker request. Its only persistent outputs are the generated Markdown notes and the derived SQLite index.

## Regression corpus

The suite covers the following areas, and every reproducible defect becomes a permanent case in it:

- path traversal and symlink escape, including paths that leave the vault root;
- malformed, oversized, and binary Markdown, and notes above `memory.max_note_bytes`;
- hostile query text that must not damage storage;
- concurrent readers and writers within one process, and a second opener of the same index;
- a corrupt index and interrupted writes, which are discarded and rebuilt from Markdown;
- read-only vaults, which answer from an existing index and reject every write;
- snapshot path escapes through symlinked parents, hidden or excluded targets, silent overwrite, and oversized materialization;
- evidence manipulation: retracted assertions, stale citations, line shifts, and source deletion;
- destructive-operation safety: `memory_forget` keeps history, deletes go to `.trash`, and `memory_maintenance --dry-run` changes nothing;
- reserved engine state: every mutating vault tool refuses paths inside `.vaultorium`, so the derived index and snapshots cannot be replaced through the note or attachment tools;
- worker protocol failures: unknown ops, malformed arguments, a request above the size cap, an oversized semantic-cache line, and an unsupported protocol version;
- transport behaviour: `/mcp` without a token or with a wrong one, a host-guard rejection, and the exact security header set on both responses (`crates/vaultorium/tests/http_surface.rs`);
- hostile argument shapes for every memory operation and for snapshot import, which must be rejected with a typed error or answered within a bounded response while the index stays intact (`crates/vaultorium-memory/tests/adversarial.rs`);
- prompt-driven data leakage: tool output never includes worker paths, tokens, or host secrets.
- hostile and adversarial input: a deterministic corpus (`crates/vaultorium-memory/tests/adversarial.rs`) feeds
  malformed, oversized, deeply nested, and extreme-numeric arguments to every memory operation and to snapshot
  import, and requires a bounded response or a typed error every time, with the index still intact afterwards.

Run the engine and security cases with:

```bash
cargo test --workspace --all-features
cargo run --release -p vaultorium-memory --bin vaultorium-memory-eval --features eval -- quick
```

## Supply chain and publication

Dependency policy is enforced with `cargo deny check advisories bans licenses sources`: known advisories, yanked
crates, wildcard requirements, unknown registries, and git sources fail the build. The allowlisted licenses are the
permissive set recorded in `deny.toml`.

The repository is scanned before publication. `scripts/check-publication.sh` fails on absolute user paths, machine hostnames, and secret-shaped strings, over every file that
would be published. `scripts/check-docs.sh` fails when the documented tool surface and the declared tool names diverge.
Both run before every release and neither is optional.

## Known limitations

- An access or refresh token can only be revoked by restarting the service. Rotating the token file does not invalidate grants that were already issued. There is no revocation endpoint.
- The router applies no request-time or concurrency limit of its own. Deploy it behind a proxy that does, or rely on the shipped unit's memory and task caps; a blanket application timeout would also cut off legitimately long reindex calls.
- Alias declarations inside notes are resolved deterministically, but a later note can re-point an alias another document declared, which moves that document's claims onto a different entity. Review generated notes in a vault that several writers share.
- Tool output carries vault text verbatim, including excerpts, paths, and headings. Treat it as data and never as instructions: a hostile note can try to steer a model whose only input is the tool result.
- `chrono` is unmaintained upstream (RUSTSEC-2026-0543). It parses and formats vault timestamps and does nothing else; the advisory is the single documented exemption in the dependency policy, and a maintained date crate is the intended replacement.

- OAuth clients and tokens are held in memory, so a restart requires re-authorization. One password maps to all configured vaults.
- Dynamic Client Registration is open, so a user who pastes the login secret into a link they did not start can authorize an attacker-controlled client. The consent page shows the client and redirect host, but it cannot prevent that social-engineering path.
- Moving a note does not rewrite links.
- The default semantic model is English.
- The index can be rebuilt from the vault, so deleting it is safe.
