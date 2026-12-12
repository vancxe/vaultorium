# Vaultorium Evaluation Suite

The evaluation suite measures whether the memory engine does what the specification says: correct knowledge, faithful citations, deterministic retrieval, bounded context, honest temporal reasoning, and predictable resource use. It is part of the repository, not a private script.

## Run it

```bash
cargo run --release -p vaultorium-memory --bin vaultorium-memory-eval --features eval -- quick
cargo run --release -p vaultorium-memory --bin vaultorium-memory-eval --features eval -- full
cargo run --release -p vaultorium-memory --bin vaultorium-memory-eval --features eval -- stress
cargo run --release -p vaultorium-memory --bin vaultorium-memory-eval --features eval -- soak --soak-seconds 600
```

Reports are written to `evaluation/reports/` as JSON plus Markdown; the directory is generated and not committed. A non-zero exit code means at least one gate failed.

Scale fixtures report RSS in three places: after ingestion, as a steady sample after the search loop, and as the process high-water mark. The high-water mark taken immediately after ingestion is the index-phase peak; the one taken at the end of the run also covers the evaluation suite's own full-state projection, so it is reported separately and never used as an engine gate.

| Mode | What it runs |
|---|---|
| `quick` | The development dataset: retrieval, temporal, contradiction, evidence, security, and context cases |
| `full` | The development dataset plus the held-out dataset, scored separately |
| `stress` | The `500`, `10k`, `50k`, and `100k` claim fixtures, each measured for index time, steady and peak RSS, database size, and search latency |
| `soak` | Repeated search and context calls over a fixed duration, sampling RSS for growth |

`VES_STRESS_SCALE=10k` runs a single scale fixture. `VES_UPDATE_BASELINE=1` refreshes `evaluation/baselines/v1.json` instead of comparing against it.

## What the report contains

Every report records the commit, whether the worktree was dirty (boolean only), Rust version, operating system, CPU model, build profile, the mode, per-dataset fixture hashes and cardinalities, per-metric values, the gate table, and any failures. Hostnames and raw `git status` file lists are never recorded, so a report can be shared without leaking the machine or working-tree filenames. The Markdown report mirrors the JSON so a reviewer can read results without parsing anything.

Datasets are generated deterministically from a seeded fixture writer, so a fixture hash identifies the exact input. Two runs on the same commit and the same machine produce the same fixtures and the same metrics, apart from timing and RSS.

## Gates

| Gate | Threshold |
|---|---|
| `precision_at_5` | ≥ 0.80 |
| `recall_at_5` | ≥ 0.80 |
| `mrr_at_10` | ≥ 0.75 |
| `ndcg_at_10` | ≥ 0.75 |
| `evidence_coverage` | = 1.00 |
| `temporal_accuracy` | ≥ 0.95 |
| `contradiction_f1` | ≥ 0.80 |
| `false_contradiction_rate` | ≤ 0.05 |
| `stale_detection_accuracy` | ≥ 0.90 |
| `rebuild_equivalence` | = 1.00 |
| `ranking_determinism` | = 1.00 |
| `context_budget_compliance` | = 1.00 |
| `context_evidence_coverage` | = 1.00 |
| `summary_faithfulness` | = 1.00 |
| `security_pass_rate` | = 1.00 |
| `engine_rss_200_claims` | ≤ 15,360 KiB |
| `engine_rss_10k` | ≤ 25,600 KiB |
| `engine_rss_50k` | ≤ 65,536 KiB |
| `engine_rss_500` | ≤ 15,360 KiB |
| `search_p95_10k` | ≤ 100 ms |
| `index_10k` | ≤ 60 s |
| `index_100k` | ≤ 300 s |
| `engine_peak_rss_100k` | ≤ 512 MiB |

Gates are never weakened to make a run pass. When a threshold is wrong, the change is a reviewed edit to this document and to `gates_for` in the same commit, with the reason recorded in the changelog.

## Development and held-out splits

The development dataset is what the implementation was tuned against. The held-out dataset uses different topics, phrasings, and temporal shapes and is scored separately; its metrics appear under their own dataset name and are not averaged with the development metrics. Tuning against the held-out set would defeat the split, so cases from it are only added when a defect is discovered and the case becomes a regression test.

## Self-reported, reproduced, and independent results

- Self-reported results are what this repository produces when its own suite runs. They are not independent validation.
- Reproduced results are produced by someone else running the same commit, the same command, and the same fixture hash. The report records everything needed to compare.
- Independent results come from evaluators who did not write the engine, using their own datasets or their own scoring. They are reported separately.

Never present a self-reported run as independent validation, and never merge the three into a single score. A performance improvement that lowers correctness is a regression, not a win.

## Contributing a blind case

1. Write the case as a Markdown fixture plus an expected outcome: the query, the claims that must be retrieved, the temporal answer, the expected contradiction state, or the expected context items under a budget.
2. Keep it out of the development set until it passes or fails on a clean checkout, so the first run is blind.
3. Add it to `evaluation/` with a short note on what it is meant to catch.
4. Run `full` and include the report in the change.

Every defect that is reproducible becomes a permanent case. Cases are never deleted to make a run pass.

## Router resource measurement

```bash
evaluation/router_rss.sh target/release/vaultorium 300
```

The script starts the release router with a temporary vault, waits for `/health`, samples `VmRSS` and `VmHWM` from `/proc`, and reports the idle worker process count. The engine runs in an on-demand worker: at idle there must be no `vaultorium-core` process. The router gate is 5.5 MiB idle RSS.

## Unverified and deferred

- Windows native measurement is not run in this repository. Windows code paths are compiled and unit-tested in CI, but no native Windows RSS or performance numbers are claimed here.
- The stress fixtures measure a synthetic claim distribution. They do not represent every real vault.
- Semantic search is optional and is not part of the default gates; when enabled, it is measured separately.
