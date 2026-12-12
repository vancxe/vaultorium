<p align="center">
  <img src="assets/banner.jpg" alt="Vaultorium — local-first, evidence-grounded memory for Obsidian over MCP" width="100%">
</p>

<p align="center">
  <a href="https://github.com/vancxe/vaultorium/stargazers">
    <img src="https://img.shields.io/github/stars/vancxe/vaultorium?style=for-the-badge&logo=github&logoColor=white&label=Stars&labelColor=131620&color=8B5CF6" alt="GitHub stars" />
  </a>
  <a href="https://github.com/vancxe/vaultorium/releases">
    <img src="https://img.shields.io/github/v/release/vancxe/vaultorium?style=for-the-badge&logo=semanticrelease&logoColor=A78BFA&label=Release&labelColor=131620&color=2E1065" alt="Latest release" />
  </a>
  <a href="LICENSE">
    <img src="https://img.shields.io/badge/License-MIT-8B5CF6?style=for-the-badge&logo=opensourceinitiative&logoColor=white&labelColor=131620" alt="License: MIT" />
  </a>
  <a href="https://www.rust-lang.org/">
    <img src="https://img.shields.io/badge/Rust-1.89%2B-A78BFA?style=for-the-badge&logo=rust&logoColor=white&labelColor=131620" alt="Rust 1.89 or newer" />
  </a>
  <img src="https://img.shields.io/badge/Platform-Linux%20%7C%20Windows-6D28D9?style=for-the-badge&logo=linux&logoColor=white&labelColor=131620" alt="Linux and Windows" />
  <img src="https://img.shields.io/badge/Protocol-MCP-8B5CF6?style=for-the-badge&logo=anthropic&logoColor=white&labelColor=131620" alt="Model Context Protocol" />
</p>

<p align="center">
  <a href="https://x.com/vncroot">
    <img src="https://img.shields.io/badge/Follow-%40vncroot-1E1B4B?style=for-the-badge&logo=x&logoColor=A78BFA&labelColor=131620" alt="Follow on X" />
  </a>
  <a href="https://github.com/vancxe">
    <img src="https://img.shields.io/github/followers/vancxe?style=for-the-badge&logo=github&logoColor=white&label=Follow%20%40vancxe&labelColor=131620&color=4C1D95" alt="GitHub followers" />
  </a>
</p>

Vaultorium connects Claude, ChatGPT, and other Model Context Protocol (MCP) clients to your [Obsidian](https://obsidian.md) vault. Your notes stay as Markdown files in the folders you already use. Vaultorium gives the client a controlled way to read, search, and edit them, and an evidence-grounded memory engine that understands claims, time, contradictions, and provenance.

The server runs on your own machine or server. You keep the config, token, vault paths, and index. Vaultorium does not require a hosted account or database; the client still sends tool results to its model provider.

## Why Vaultorium

Most AI chat tools forget the context you gave them yesterday. Vaultorium lets an MCP client use your existing notes as durable memory, while you keep the vault readable in Obsidian and portable to any other editor.

It also keeps the trusted surface small. The router handles MCP, authentication, and process control; vault work and memory queries run in a separate short-lived worker. Semantic search is optional and runs in its own cache process. The router used 4.98 MiB at startup and 4.97 MiB after five idle minutes on the reference host, so it can stay on a small server. The memory worker indexes 10,000 claims in 10.7 seconds and holds 17.7 MiB after ingestion (16.6 MiB steady). See [Memory performance](docs/benchmarks.md) for the measurements.

<p align="center">
  <img src="assets/benchmark-reference.jpg" alt="Reference measurements: 4.97 MiB idle RSS after 300 seconds, 10,000 claims indexed in 10.7 s, 100,000 claims at a 315 MiB peak, 37.7 ms p95 search latency, and 80 registered tools" width="100%">
</p>

The memory engine turns explicit Markdown claims into a rebuildable SQLite index. It keeps valid time and knowledge time separate, tracks citations by content hash, detects scoped contradictions, supersedes assertions instead of deleting them, and assembles context under a token budget. It needs no LLM, embeddings, PostgreSQL, Docker, or network. See [Memory engine](docs/specifications/memory-engine.md).

## What you can do

- Read and list notes, folders, attachments, and vault metadata.
- Search with Obsidian filters, tags, paths, and optional semantic search.
- Create, update, append, move, and trash notes.
- Work with wikilinks, backlinks, tags, frontmatter, daily notes, tasks, and the vault graph.
- List recent notes, find unresolved links or orphan notes, and restore files from `.trash`.
- Read and write attachments, and inspect frontmatter property usage.
- Connect once with OAuth for ChatGPT or use stdio with Claude Desktop.
- Keep separate vaults under aliases and mark any vault read-only; read-only vaults answer memory queries from an existing index and reject every write.
- Search, retain, correct, and forget evidence-grounded claims; query valid time and knowledge time; inspect contradictions, timelines, entity relations, and source evidence.
- Inspect a claim's full dossier, compare claims, validate them against their evidence, and store batches of claims in one pass.
- Traverse the knowledge graph: direct neighbours, shortest paths between entities, bounded subgraphs, and the impact of a claim, entity, or document.
- Verify evidence against the files on disk: excerpt presence, citation-line drift, and source hash agreement; inspect a source's path history, revisions, and counts; re-index one source explicitly.
- Plan, expand, page, and compare context under a token budget, with omissions, warnings, evidence coverage, and continuation cursors.
- Open a work session, write explicit checkpoints as Markdown, resume from them, and close with candidate knowledge that is never retained automatically.
- Partition knowledge by `scope`, layer `global` knowledge over any partition, audit expiring and superseded knowledge without deleting it, and export or import portable snapshots.
- Check engine integrity and diagnostics, and run bounded maintenance: revalidate sources, prune old events, rebuild the full-text index, ANALYZE, VACUUM, and checkpoint the WAL.

The server exposes 80 MCP tools. The complete list and argument reference are in [docs/tools.md](docs/tools.md); `vaultorium tools` prints the list this build actually serves (`--json` for scripts).

## How it works

```mermaid
flowchart LR
  Client[MCP client] -->|HTTPS or stdio| Router[Vaultorium router]
  Router -->|one request| Worker[vaultorium-core worker]
  Worker -->|read and write| Vault[(Obsidian vault)]
  Worker -->|claims and retrieval| Memory[memory engine]
  Memory -->|derived index| Index[(SQLite + FTS5)]
  Index --> Memory
  Router -->|optional| Cache[semantic cache]
  Cache --> Vault
```

The router stays resident. It validates requests and starts a `vaultorium-core` worker for vault work. The semantic cache starts when you use semantic search and exits after its idle window. See [Architecture](docs/architecture.md) for the process model, safety rules, and index format.

## Sixty-second demonstration

From a clean checkout:

```bash
cargo build --release -p vaultorium -p vaultorium-core
mkdir -p /tmp/vaultorium-demo/notes
cat > /tmp/vaultorium-demo/notes/Decisions.md <<'EOF'
---
vaultorium:
  claims:
    - subject: user
      predicate: chose
      object: Rust
      valid_from: 2026-01-01
---

# Decisions
EOF
target/release/vaultorium init \
  --config /tmp/vaultorium-demo/config.toml \
  --vault /tmp/vaultorium-demo/notes \
  --alias demo \
  --core-bin target/release/vaultorium-core
target/release/vaultorium doctor --config /tmp/vaultorium-demo/config.toml
target/release/vaultorium memory --config /tmp/vaultorium-demo/config.toml search "Rust"
target/release/vaultorium memory --config /tmp/vaultorium-demo/config.toml context "Rust" --budget 400
```

`init` writes a config, a 256-bit token, and a vault binding, and refuses to overwrite an existing config without `--force`. `doctor` checks the config, token permissions, vault access, the core binary, and the bind address. `memory search` and `memory context` answer from the claims in the vault. Point an MCP client at the same config with `vaultorium serve` for HTTP or `vaultorium stdio` for a pipe.

## Get started

Vaultorium runs on Linux and Windows. The installer downloads the latest release when one is published and builds from source otherwise, creates a private config and token, and prints the exact client step. Nothing else is required to get a working server.

### Linux

No root or toolchain needed. The installer detects the platform, picks a personal install for a normal user, finds an existing Obsidian vault (or creates `~/vaultorium-vault`), installs into `~/.local/bin`, writes a private config and token, runs `doctor`, and connects Claude Desktop when it is installed:

```bash
curl -fsSL https://github.com/vancxe/vaultorium/releases/latest/download/install.sh | bash
```

Point it at your own vault, and at your public origin if you want ChatGPT:

```bash
curl -fsSL https://github.com/vancxe/vaultorium/releases/latest/download/install.sh \
  | bash -s -- --vault "$HOME/Obsidian"
```

Add `--no-connect` to leave Claude Desktop alone, or `--quiet` for summary-only output. The installer is idempotent: rerunning it upgrades the binaries and keeps the existing config, token, and vault.

For a system service, run the same installer as root. It creates the `vaultorium` service user and a systemd unit:

```bash
git clone https://github.com/vancxe/vaultorium.git
cd vaultorium
sudo VAULTORIUM_VAULT=/srv/vaultorium/vaults/notes \
     scripts/install.sh
```

For a public ChatGPT connector, add your HTTPS origin:

```bash
sudo VAULTORIUM_VAULT=/srv/vaultorium/vaults/notes \
     VAULTORIUM_PUBLIC_URL=https://memory.example.com \
     scripts/install.sh
```

The installer stops if the service user cannot read and write the vault. It does not change the ownership or permissions of an existing vault. For a vault in your home directory, grant access first:

```bash
sudo setfacl -R -m u:vaultorium:rwX /home/you/Obsidian
```

Check the service and health endpoint:

```bash
systemctl status vaultorium
curl -fsS http://127.0.0.1:8787/health
```

### Windows

PowerShell 5.1 or later. The installer detects the platform, downloads the release when one is published, and builds from source when Rust is installed instead:

```powershell
$installer = "$env:TEMP\vaultorium-install.ps1"
irm https://github.com/vancxe/vaultorium/releases/latest/download/install.ps1 -OutFile $installer
& $installer
```

Pass `-Vault` to use your own vault, `-NoConnect` to leave Claude Desktop alone, `-Quiet` for summary-only output, and `-RegisterTask` to start the server at logon:

```powershell
& $installer -Vault "$HOME\Documents\Obsidian" -RegisterTask
```

The installer copies `vaultorium.exe` and `vaultorium-core.exe` to `%LOCALAPPDATA%\Vaultorium\bin`, creates a config under `%APPDATA%\Vaultorium`, and prints the client step. Rerunning it upgrades in place and keeps the config and token. To run it in the foreground:

```powershell
& "$env:LOCALAPPDATA\Vaultorium\bin\vaultorium.exe" `
  --config "$env:APPDATA\Vaultorium\config.toml" serve
```

### Upgrade

Rerun the installer from the same mode; it replaces the binaries and keeps the config, token, and vault. The service restarts by itself on a Linux system install.

```bash
vaultorium update
```

prints the installed and latest published version. Interactive commands also print a short notice when a newer release exists. The check is a single background request, cached for a day, and never fails a command; set `VAULTORIUM_NO_UPDATE_CHECK=1` to disable it.

### Run from source

For a local test without an installer:

```bash
cargo build --release -p vaultorium -p vaultorium-core
target/release/vaultorium init --vault "$HOME/Obsidian"
target/release/vaultorium doctor
target/release/vaultorium connect claude-desktop --write
target/release/vaultorium memory status
target/release/vaultorium serve
```

`init` prompts for a vault path when `--vault` is omitted. It writes a private config and a mode-0600 token, and does not overwrite an existing installation. The default paths are XDG-aware on Linux and use `%APPDATA%` and `%LOCALAPPDATA%` on Windows.

The detailed walkthrough, requirements, and troubleshooting are in [Get started](docs/getting-started.md).

## Connect a client

### Claude Desktop

Use the stdio transport. Let the CLI write the entry into your Claude Desktop configuration; it merges with any servers you already have and leaves the rest of the file alone:

```bash
vaultorium connect claude-desktop --write
```

Run it without `--write` to print the JSON instead, which is useful on another machine or when the client lives in a container:

```json
{
  "mcpServers": {
    "vaultorium": {
      "command": "/usr/local/bin/vaultorium",
      "args": ["--config", "/etc/vaultorium/config.toml", "stdio"]
    }
  }
}
```

`vaultorium connect chatgpt` prints the public `/mcp` URL and the OAuth requirement; `vaultorium connect generic` prints both. On Windows, the same command writes to the Claude Desktop configuration under `%APPDATA%`. Restart the client after changing the file. Ask it to call `list_vaults`, then `read_note`.

### ChatGPT

ChatGPT needs a public HTTPS endpoint. Put a tunnel or reverse proxy in front of `127.0.0.1:8787`, then add the public host to `server.public_url` and `allowed_hosts`. See [Tunnels](docs/tunnels.md) for Tailscale Funnel, Cloudflare Tunnel, ngrok, Caddy, and Nginx.

In ChatGPT, enable developer mode or custom connectors, connect to `https://your-public-host/mcp`, and choose OAuth. A system install creates a separate OAuth password in `/etc/vaultorium/env`; use the `VAULTORIUM_OAUTH_PASSWORD` value there. Manual installs can set that variable directly. After authorization, call `list_vaults` and `search_notes`.

The token grants access to the vault. Rotate it if it leaks. See [Security](SECURITY.md) for the threat model.

## Configuration

Create the config with `vaultorium init`; do not edit the token by hand. The generated file has three sections:

- `[server]`: bind address, public URL, allowed hosts, token file, timeouts, core binary, and the trusted-proxy flag.
- `[semantic]`: optional model directory, index directory, top-k, chunk size, and cache idle window.
- `[memory]`: enable the engine, choose the Markdown folder for retained agent memories, and cap note size.
- `[[vaults]]`: alias, path, display name, read-only flag, extensions, and excludes.

The example in [config/vaultorium.toml](config/vaultorium.toml) documents every field. Set `server.trust_proxy_headers = true` only when a trusted tunnel or reverse proxy overwrites `X-Forwarded-For`. Run `vaultorium doctor` after changing permissions or paths.

## Security

Vaultorium exposes an authenticated read and write surface. Keep the bind on `127.0.0.1`, put HTTPS in front, and use a 256-bit bearer token or OAuth. Writes stay inside the configured vault roots; symlink escapes and absolute paths are rejected, snapshot writes refuse hidden and symlinked targets, and memory errors are redacted of host paths. Deletes go to `.trash`, and there is no permanent-delete tool. See [SECURITY.md](SECURITY.md) for token handling, permissions, backups, and reporting.

## Limitations

- OAuth clients and tokens live in memory. A restart requires re-authorization.
- `move_note` does not rewrite wikilinks.
- Link resolution does not reproduce plugin-specific behavior.
- The default semantic model is English.
- The router keeps MCP sessions in memory; restarts drop them.
- Semantic search is optional and the core tools work without it.
- The memory engine indexes explicit claims in frontmatter or fenced `vaultorium` blocks. It does not guess claims from arbitrary prose, and v1 retrieval is lexical, not embedding-based.
- The memory index lives inside the vault at `.vaultorium/memory.sqlite3` and can be rebuilt from Markdown at any time. A corrupt index is discarded and rebuilt automatically; the Markdown vault is always the source of truth. A read-only vault needs an index that was built once by a writable process.

## Performance

<p align="center">
  <img src="assets/benchmark-scale.jpg" alt="Index time, peak memory while indexing, and database size from 500 to 100,000 claims: 0.47 s to 143.1 s, 9 to 315 MiB peak, and 1.4 to 360 MiB on disk" width="100%">
</p>

Indexing is one pass, and no engine process stays resident between calls. The 100,000-claim fixture is the honest limit of the current design: about 315 MiB at peak and a 360 MiB database, paid only while indexing. Figures come from one reference machine; treat them as a reference point, not a guarantee. Host, method, and every table are in [Memory performance](docs/benchmarks.md).

## Documentation

- [Get started](docs/getting-started.md): install, first connection, and troubleshooting.
- [Tools](docs/tools.md): every MCP tool and its arguments.
- [How it works](docs/architecture.md): process model, safety, and index format.
- [Tunnels](docs/tunnels.md): public HTTPS options for ChatGPT.
- [Memory engine](docs/specifications/memory-engine.md): data model, temporal semantics, evidence, retrieval, and MCP contracts.
- [Evaluation suite](docs/specifications/ves.md): datasets, metrics, gates, and reports.
- [Memory performance](docs/benchmarks.md): measurements and how to read them.
- [Contributing](CONTRIBUTING.md): build, test, and the verification gates.
- [Security](SECURITY.md): threat model and operational guidance.
- [Changelog](CHANGELOG.md): release history.

## License

MIT. See [LICENSE](LICENSE).
