# Memory performance

Measurements from one reference Linux host (2 vCPU, 3.8 GiB RAM), release build, run on 2026-12-11 and 2026-12-12. Memory use depends on the vault, allocator, filesystem, and operating system. Treat the figures as a reference point, not a cross-machine guarantee.

## Router

| Metric | Result |
|---|---|
| Startup RSS | 5,096 KiB (4.98 MiB) |
| Idle RSS after 300 seconds | 5,088 KiB (4.97 MiB) |
| Peak RSS during idle | 5,088 KiB (4.97 MiB) |
| Idle worker processes | 0 |
| RSS after one MCP session | 5,668 KiB (5.54 MiB) |
| RSS after 100 MCP tool calls | 7,392 KiB (7.22 MiB) |
| Restart after SIGKILL | 2.1 s (earlier build; independent of tool count) |

All rows are from `evaluation/router_rss.sh target/release/vaultorium 300 100` against the release router that registers all 80 tools, with a small vault and semantic search disabled. The script now opens one MCP session over HTTP and issues 100 `list_vaults` calls, so the session and tool-call rows describe the current surface; only routing is exercised, so no engine worker is spawned. The semantic cache is a separate process and is not included in the router RSS. It exits after `semantic.cache_idle_seconds` (120 seconds by default). The engine worker is started per request and exits afterwards, which is why the idle worker count is zero.

## Memory engine

Measured with `cargo run --release -p vaultorium-memory --bin vaultorium-memory-eval --features eval -- stress` on the reference Linux host. Each fixture is written to a temporary vault, indexed in one pass, and then searched 100 times.

| Fixture | Notes | Claims | Index time | RSS after index | Steady RSS | Peak during index | Peak over the run | Database | Search p95 |
|---|---|---|---|---|---|---|---|---|---|
| `500` | 25 | 500 | 0.47 s | 9.0 MiB | 9.5 MiB | 9.0 MiB | 11.2 MiB | 1.4 MiB | 25.0 ms |
| `10k` | 400 | 10,000 | 10.7 s | 17.7 MiB | 16.6 MiB | 26.7 MiB | 69.7 MiB | 36.0 MiB | 37.7 ms |
| `50k` | 1,000 | 50,000 | 67.1 s | 52.1 MiB | 52.1 MiB | 97.8 MiB | 315 MiB | 179.2 MiB | 61.8 ms |
| `100k` | 2,000 | 100,000 | 143.1 s | 93.1 MiB | 113.6 MiB | 315 MiB | 627 MiB | 360 MiB | 499 ms |
| `dev` (VES full) | 45 | 208 | 0.27 s | n/a | 7.6 MiB | n/a | 10.2 MiB | 1.0 MiB | n/a |

Steady RSS is sampled after ingestion and summary construction; the run peak is the process high-water mark after the fixture snapshot and the search loop, so it includes the evaluation suite's own full-state projection. The index-phase peak is the high-water mark immediately after ingestion and is the number that describes the engine's own indexing path. Resource gates use the post-index and index-phase figures; the run peak is reported because it is the worst case a host must tolerate.

The 100k row is the honest limit of the current design: a full index of 100,000 claims needs about 315 MiB at peak and produces a 360 MiB database. Steady state after indexing is far smaller than the peak, and the engine exits between requests, so a host pays the peak only while indexing.

Soak: 14 notes, 27,670 retrieval requests over 600 seconds. RSS started at 7.07 MiB, ended at 5.50 MiB, and grew by 0.00% across the run. The worker is not running between requests.

The engine runs in the on-demand worker, not in the router. It is a SQLite derived index over Markdown; the Markdown vault remains authoritative. The index uses `synchronous=OFF` because it is rebuildable, so a power loss can leave a corrupt file. The engine discards a corrupt index and rebuilds it from Markdown on the next ingest.

## Context budget matrix

Fixture: 12 notes, 10 claims each (120 claims, 12 topics), one query matching the shared predicate, semantic search disabled. Measured on the reference Linux host with the release build, using `memory_context_plan` plus `memory_context_continue` paging at 25 items per page.

| Budget | Planned tokens | Selected items | Omitted | Pages |
|---|---|---|---|---|
| 1,000 | 980 | 29 | 72 | 1 |
| 2,000 | 2,000 | 59 | 42 | 2 |
| 4,000 | 3,428 | 101 | 0 | 4 |
| 8,000 | 3,428 | 101 | 0 | 4 |
| 16,000 | 3,428 | 101 | 0 | 4 |

The plan never exceeds its budget, paging returns every selected item exactly once, and evidence excerpts are not duplicated across pages. The same run asserts that the legacy `memory_context` tool stays within the same budgets. Above 4,000 tokens the candidate pool is exhausted (101 of 120 claims are selected by the current ranking), so larger budgets return the same selection.

Summary invalidation is selective: editing one note marks only the summaries that depend on the changed claims stale, and re-ingesting it rebuilds only the affected topic (`summaries_rebuilt` in the ingest report). Unchanged topics keep their summary identities and text. A change touching more than 500 claims falls back to a full rebuild.

## Reproduce

```bash
cargo build --release --workspace
cargo run --release -p vaultorium-memory --bin vaultorium-memory-eval --features eval -- full
cargo run --release -p vaultorium-memory --bin vaultorium-memory-eval --features eval -- stress
cargo run --release -p vaultorium-memory --bin vaultorium-memory-eval --features eval -- soak --soak-seconds 600
evaluation/router_rss.sh target/release/vaultorium 300
```

`full` and `stress` write JSON and Markdown reports to `evaluation/reports/`. The directory is generated and not committed. The JSON records the commit, a dirty-worktree boolean, Rust version, OS, CPU model, build profile, and fixture hash; hostnames and raw `git status` output are not recorded.

Measure a live router with the CLI:

```bash
vaultorium status --json
vaultorium benchmark --seconds 10 --interval 1 --json
```

`status` reads the router PID from `/health`, then reads `VmRSS` and `VmHWM` from `/proc/<pid>/status` on Linux. On Windows it calls `GetProcessMemoryInfo` and reports the working set and peak working set. `benchmark` samples the same process over an interval and accepts `--json`.

For lower-level measurements:

```bash
grep -E 'VmRSS|VmSize|VmPeak' "/proc/$(pidof vaultorium)/status"
cat /sys/fs/cgroup/memory.current   # cgroup v2
/usr/bin/time -v timeout 10 target/release/vaultorium --config /path/to/config.toml serve
```
