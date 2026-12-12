# Get started with Vaultorium

Vaultorium connects a Model Context Protocol (MCP) client to an [Obsidian](https://obsidian.md) vault. This guide covers prerequisites, installation, the first client connection, and common failures. For the product overview, start with the [README](../README.md).

## What you need

| Item | Details |
|---|---|
| Operating system | Linux (x86_64 or aarch64) or Windows 10 or later (x86_64) |
| Rust | Only for a source build. The installer uses a published release when one exists |
| Vault | An existing Obsidian vault, or an empty directory you want to use as one |
| Client | Claude Desktop, or a ChatGPT account that supports custom connectors |
| Public endpoint | Required for ChatGPT. Not required for Claude Desktop or local clients |

A personal install needs `curl` (or `wget`), `tar`, and `sha256sum` (or `shasum`). A system install on Linux also needs `root`, `systemd`, `runuser`, and standard account tools. On Windows, the installer needs PowerShell 5.1 or later.

## Install on Linux

The shortest path needs no flags. The installer detects Linux and its architecture, picks a personal install for a normal user (a system install for root), finds an existing Obsidian vault (or creates `~/vaultorium-vault`), installs `vaultorium` and `vaultorium-core` into `~/.local/bin`, writes the config under `~/.config/vaultorium` and a mode-0600 token, runs `doctor`, and connects Claude Desktop when it is installed:

```bash
curl -fsSL https://github.com/vancxe/vaultorium/releases/latest/download/install.sh | bash
```

Pass `--vault` to use an existing vault and `--public-url` when ChatGPT needs a public origin:

```bash
curl -fsSL https://github.com/vancxe/vaultorium/releases/latest/download/install.sh \
  | bash -s -- --vault "$HOME/Obsidian" --public-url https://memory.example.com
```

Add `--no-connect` to leave Claude Desktop untouched, `--quiet` for warnings and the summary only, or `--user` to force a personal install. Rerunning the installer upgrades in place and keeps the config, token, and vault.

The installer takes the latest release asset for your platform when one is published and verifies its checksum; without a release, it builds from source with `cargo`. Force either path with `--channel release` or `--channel source` (`VAULTORIUM_CHANNEL`).

### Install as a system service

Run the installer from the repository root as root. Use an absolute path for the vault:

```bash
git clone https://github.com/vancxe/vaultorium.git
cd vaultorium
sudo VAULTORIUM_VAULT=/srv/vaultorium/vaults/notes \
     scripts/install.sh
```

For a tunnel, the installer sets `server.trust_proxy_headers = true` in the generated config. Keep it false when clients connect directly to the loopback listener.

The installer performs these steps:

1. Installs the published release, or builds the router and worker from source.
2. Creates the `vaultorium` service user and state directory.
3. Creates the vault if the path does not exist. Existing vaults keep their owner, group, and mode.
4. Checks that the service user can read and write the vault.
5. Creates `/etc/vaultorium/config.toml` and a mode-0600 token.
6. Runs `vaultorium doctor`.
7. Installs and starts the systemd unit.
8. Checks the local `/health` endpoint.

For an existing vault in your home directory, grant access before running the installer:

```bash
sudo setfacl -R -m u:vaultorium:rwX /home/you/Obsidian
```

The installer stops if the service user cannot read or write the vault. It does not change the ownership or permissions of an existing vault or its parent directory.

### Add a public URL

ChatGPT needs a public HTTPS endpoint. Install with your public origin:

```bash
sudo VAULTORIUM_VAULT=/srv/vaultorium/vaults/notes \
     VAULTORIUM_PUBLIC_URL=https://memory.example.com \
     scripts/install.sh
```

The origin must match the hostname your tunnel or reverse proxy forwards. See [Tunnels](tunnels.md) for Tailscale Funnel, Cloudflare Tunnel, ngrok, and general proxies.

### Install without systemd

For a foreground process, set `VAULTORIUM_SKIP_SYSTEMD=1`:

```bash
sudo VAULTORIUM_VAULT=/srv/vaultorium/vaults/notes \
     VAULTORIUM_SKIP_SYSTEMD=1 \
     scripts/install.sh
```

The installer starts the server for the health check and stops it on exit. Start it again with:

```bash
/usr/local/bin/vaultorium --config /etc/vaultorium/config.toml serve
```

## Install on Windows

Download and run the installer (no clone needed). It detects Windows x86_64, downloads the release when one is published, and builds from source when Rust is installed instead:

```powershell
$installer = "$env:TEMP\vaultorium-install.ps1"
irm https://github.com/vancxe/vaultorium/releases/latest/download/install.ps1 -OutFile $installer
& $installer
```

Pass `-Vault` to use an existing vault, `-NoConnect` to leave Claude Desktop untouched, or `-Quiet` for summary-only output:

```powershell
& $installer -Vault "$HOME\Documents\Obsidian"
```

The installer copies `vaultorium.exe` and `vaultorium-core.exe` to `%LOCALAPPDATA%\Vaultorium\bin`, creates `%APPDATA%\Vaultorium\config.toml`, and prints the client step. Rerunning it upgrades in place and keeps the config and token.

Run the server in the foreground:

```powershell
& "$env:LOCALAPPDATA\Vaultorium\bin\vaultorium.exe" `
  --config "$env:APPDATA\Vaultorium\config.toml" serve
```

To start it at logon, rerun the installer with `-RegisterTask`:

```powershell
& $installer -RegisterTask
```

## Run from source without an installer

Use this path for a local test or a custom deployment:

```bash
cargo build --release -p vaultorium -p vaultorium-core
target/release/vaultorium init --vault "$HOME/Obsidian"
target/release/vaultorium doctor
target/release/vaultorium tools
target/release/vaultorium serve
```

`init` prompts for the vault path when `--vault` is omitted. It writes a private config, a 256-bit token with mode 0600, and the state directories. It does not print the token and does not replace an existing config or token without `--force`.

The default paths are XDG-aware on Linux and use `%APPDATA%` and `%LOCALAPPDATA%` on Windows. Pass `--config` or `--state-dir` to use different locations.

## Check the installation

For a system install, check the service and the health endpoint:

```bash
systemctl status vaultorium
curl -fsS http://127.0.0.1:8787/health
```

Print the MCP surface this build serves:

```bash
vaultorium tools          # grouped list
vaultorium tools --json   # {"count": 80, "tools": [...]}
```

The list is generated from the same names the server registers, and `scripts/check-docs.sh` fails if the two drift.

Run the diagnostic command:

```bash
vaultorium --config /etc/vaultorium/config.toml doctor
```

The token is stored at `/etc/vaultorium/token` for a system install. Read it as root when a client asks for the bearer token:

```bash
sudo cat /etc/vaultorium/token
```

Keep the token private. A leaked token grants the same vault access as the connector.

A vault marked `read_only = true` still answers memory reads after the index has been built once. Run a writable server first, then switch the flag; mutating tools return a `read_only` error. The public `/health` endpoint reports only the vault count and read-only count, not names.

## Connect Claude Desktop

Claude Desktop uses stdio, so it does not need a public URL. Let the CLI write the entry, merging it with any servers already configured:

```bash
vaultorium connect claude-desktop --write
```

Without `--write`, the command prints the entry for another machine or a containerized client:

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

On Windows, `vaultorium connect claude-desktop --write` updates `%APPDATA%\Claude\claude_desktop_config.json`; the printed form uses the installed `vaultorium.exe` path and the config under `%APPDATA%`.

If the client does not start the server, replace environment variables in the JSON with absolute paths.

Restart Claude Desktop after editing the file. Ask it to call `list_vaults`, then `read_note`.

## Connect ChatGPT

ChatGPT connects over Streamable HTTP at `https://memory.example.com/mcp`; replace the example host with yours. Complete these steps:

1. Install Vaultorium with `VAULTORIUM_PUBLIC_URL` set to the public HTTPS origin.
2. Put a tunnel or reverse proxy in front of `127.0.0.1:8787`.
3. Confirm `curl -fsS https://memory.example.com/health` returns a healthy response, using your own host.
4. In ChatGPT, enable developer mode or custom connectors.
5. Add a connector with the public `/mcp` URL.
6. Choose OAuth when ChatGPT asks for authentication.
7. Enter the OAuth password from `/etc/vaultorium/env` (`VAULTORIUM_OAUTH_PASSWORD`). If the install did not create one, use the bearer token from `/etc/vaultorium/token`.
8. Call `list_vaults`, then `search_notes`.

If ChatGPT reports a host validation error, `server.public_url` and `allowed_hosts` do not match the hostname used by the tunnel. Fix the config and restart the service.

## Use the memory engine

The memory engine indexes explicit claims in Markdown. It is optional at the engine level (`memory.enabled`); the tools stay registered and report an unsupported error when it is disabled. It needs no model. After `init`, from the repository root:

```bash
target/release/vaultorium memory status
target/release/vaultorium memory search "Rust"
target/release/vaultorium memory retain \
  --subject user --predicate uses --object Rust \
  --note "Keep the router in Rust."
target/release/vaultorium memory context "router language" --budget 800
```

The knowledge and context tools are available to MCP clients. `memory_inspect` returns one claim's full dossier and `memory_compare` compares two claims; `memory_validate` and `memory_batch_retain` check and store claims; `memory_graph_neighbors`, `memory_graph_path`, `memory_graph_explore`, and `memory_impact` traverse and measure the knowledge graph; `memory_verify_evidence`, `memory_trace`, `memory_source_inspect`, and `memory_source_ingest` verify evidence and inspect or re-index a source; and `memory_context_plan`, `memory_context_expand`, `memory_context_continue`, and `memory_context_compare` plan and page through budgeted context. `memory_context_plan` returns a cursor that `memory_context_continue` accepts to page through the rest of the selection.

Every tool is also reachable from the terminal with the generic passthrough, which takes the tool name and a JSON argument object:

```bash
target/release/vaultorium memory call memory_trace --args '{"claim_id":"claim_..."}'
target/release/vaultorium memory call memory_context_plan --args '{"query":"router","budget":800}'
target/release/vaultorium memory call memory_maintenance --args '{"dry_run":true}'
```

`memory status` builds the index on first use under `.vaultorium/memory.sqlite3`, then reports counts, stale sources, and the logical state hash. Read tools re-index changed notes before answering. `memory rebuild --force` rebuilds from Markdown, and `memory rebuild` after deleting notes prunes them.

A claim lives in frontmatter or a fenced block:

```markdown
---
vaultorium:
  claims:
    - subject: user
      predicate: uses
      object: Rust
      valid_from: 2026-01-01
---

# Decision
```

See [Memory engine](specifications/memory-engine.md) for the full claim schema, time semantics, and tool contracts. The memory index is derived; deleting it is safe.

## Optional semantic search

Semantic search uses Model2Vec and a local model. Install with semantic search enabled:

```bash
sudo VAULTORIUM_VAULT=/srv/vaultorium/vaults/notes \
     VAULTORIUM_SEMANTIC=1 \
     scripts/install.sh
```

The installer downloads the model and enables it in the generated config. To add the model to an existing install:

```bash
sudo scripts/download-model.sh /var/lib/vaultorium/models/potion-base-8M
sudo chown -R vaultorium:vaultorium /var/lib/vaultorium/models /var/lib/vaultorium/index
```

The first semantic query after an idle eviction waits for the model to load. Later queries use the warm cache. Without the model, lexical search and all core note tools continue to work.

On Windows, download `config.json`, `tokenizer.json`, and `model.safetensors` from `https://huggingface.co/minishlab/potion-base-8M` (`raw/main/` for the first two, `resolve/main/` for the weights) into `%LOCALAPPDATA%\Vaultorium\state\models\potion-base-8M`, verify them against the checksums printed by `scripts/download-model.sh`, then set `semantic.enabled = true` and `semantic.model_dir` in the config.

## Upgrade

Run the installer again. It preserves an existing config, token, vault, and index. The service restarts, and clients must authorize again because OAuth state is in memory.

```bash
git pull
sudo VAULTORIUM_VAULT=/srv/vaultorium/vaults/notes scripts/install.sh
```

A release install upgrades with the same command that installed it; the installer replaces the two binaries and leaves the config, token, and index in place. Pass `--version vX.Y.Z` to pin a release other than the latest.

`vaultorium update` prints the installed and latest published version. Interactive commands also print a short notice when a newer release exists. The check is a single background request, cached for a day, and never fails a command; set `VAULTORIUM_NO_UPDATE_CHECK=1` to disable it.

Run `doctor` after the upgrade.

## Troubleshooting

| Symptom | Check |
|---|---|
| `vaultorium: command not found` | Use `/usr/local/bin/vaultorium`, or add the install directory to `PATH`. |
| The service cannot read or write the vault | Grant access to the `vaultorium` user with `setfacl`, or use a vault it owns. The installer does not chown an existing vault. |
| `connection refused` on port 8787 | Start the service and confirm `server.bind` in the config. |
| `401` from `/mcp` | Use the current token from the token file. OAuth tokens expire on restart. |
| ChatGPT reports host validation failure | Set `server.public_url` and `allowed_hosts` to the public hostname, then restart. |
| Semantic search fails with a missing model | Run `scripts/download-model.sh`, fix `semantic.model_dir`, and run `vaultorium doctor`. |
| `doctor` reports a missing semantic model | This is a warning. Core note tools and lexical search work without semantic search. |
| Changes do not appear in the client | Restart the client, then call `list_vaults` again. The router keeps MCP sessions in memory. |

## Next steps

- [Tools](tools.md): tool names, arguments, and response shapes.
- [How it works](architecture.md): process model, vault safety, and the index.
- [Tunnels](tunnels.md): public HTTPS options.
- [Memory performance](benchmarks.md): measurements.
- [Security](../SECURITY.md): threat model and reporting.
