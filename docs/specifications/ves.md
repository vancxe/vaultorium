# Vaultorium Evaluation Suite

Status: v1. The suite is reproducible and its expectations, measurements, and reports are all in the repository, so any result can be checked against the raw numbers.

## 1. Why it exists

`cargo test` proves contracts on small inputs. It does not prove retrieval quality, temporal correctness, memory stability, or behavior at scale. VES is a separate, versioned evaluation program with gold expectations, raw measurements, and machine-readable reports.

## 2. Two layers

| Layer | What it covers | Ownership |
|---|---|---|
| Established methodology | Rust unit and integration tests, FTS5 retrieval metrics, SQLite durability and integrity checks, hostile-input corpora, process RSS from `/proc`, latency percentiles | Adopted engineering practice |
| VES | Bitemporal cases, evidence invalidation, contradiction semantics, summary faithfulness, context budgets, deterministic rebuild, scale and soak budgets | Vaultorium-specific |

Results are reported separately. A score produced by the project itself is labeled as self-reported, never as independent validation.

## 3. Entry point

```bash
cargo run --release -p vaultorium-memory --bin vaultorium-memory-eval --features eval -- full
```

Modes:

| Mode | Runs |
|---|---|
| `quick` | Development dataset, retrieval, contradictions, summaries, rebuild, determinism, context, security, temporal, stale detection |
| `full` | Quick plus the held-out dataset |
| `stress` | 500, 10,000, 50,000 and 100,000 claim datasets with index time, index-phase peak, steady RSS, database size, and search p95 |
| `soak` | Ten-minute repeated search and context workload with RSS growth |
| `all` | Full, stress, and soak |

Reports are written to `evaluation/reports/ves-<mode>-<timestamp>.json` and `.md`. Set `VES_UPDATE_BASELINE=1` to write the current report as `evaluation/baselines/v1.json`.

## 4. Datasets

The generator is deterministic and versioned by content hash.

| Dataset | Notes | Claims | Purpose |
|---|---:|---:|---|
| `dev` | 45 | 208 | Retrieval, contradictions, aliases, duplicates, summaries, context |
| `heldout` | 47 | 218 | Same pipeline, different names and counts; not used for tuning |
| `500` | 40 | 500 | Smallest resource-budget fixture |
| `10k` | 400 | 10,000 | Scale and resource budget |
| `50k` | 1,000 | 50,000 | Upper scale and resource budget |
| `100k` | 2,000 | 100,000 | Index-phase peak and index-time bound |
| temporal | 3 | 4 | Staged ingestion, valid time, knowledge time, late arrival |
| stale | 2 | 2 | Source changed on disk, unrelated evidence untouched |
| security | 1 per case | 1 | Hostile query, malformed YAML, oversized file, symlink |

Development and held-out sets use different topic vocabularies and sizes. The held-out set is evaluated with the same code and thresholds.

Special cases include: aliases resolving to one entity, the same proposition in two notes, functional conflicts with overlapping intervals, disjoint intervals that must not conflict, multi-valued predicates that must stay compatible, and a literal-free claim model.

## 5. Metrics

Retrieval metrics are computed per query over the top 10 results:

- `precision@5 = relevant in top 5 / min(5, gold count)`
- `recall@5 = relevant in top 5 / gold count`
- `MRR@10 = 1 / rank of first relevant result`
- `nDCG@10` with binary relevance
- `evidence coverage = hits with valid evidence / hits`

The `min(5, gold count)` denominator is explicit: queries with fewer than five gold claims are not penalized for having a short relevant set. Gold sets are larger where the dataset supports them.

Other metrics:

| Metric | Definition |
|---|---|
| `temporal_accuracy` | Fraction of valid-time and knowledge-time cases returning the expected count |
| `contradiction_precision` | Correct scoped pairs / all predicted pairs |
| `contradiction_recall` | Correct scoped pairs / gold pairs |
| `contradiction_f1` | Harmonic mean of the two |
| `false_contradiction_rate` | Predicted pairs absent from gold / predicted pairs |
| `stale_detection_accuracy` | Changed source marked stale, unrelated evidence remains valid |
| `rebuild_equivalence` | Logical hash after force rebuild equals incremental hash |
| `ranking_determinism` | Five identical searches return the same claim order |
| `context_budget_compliance` | Tokens <= requested budget under the documented estimator |
| `context_evidence_coverage` | Selected claims carrying citations |
| `summary_faithfulness` | Summary text, dependency hash, and child references are structurally valid |
| `security_pass_rate` | Hostile query, malformed frontmatter, oversized input, symlink |

## 6. Gates

| Gate | Threshold |
|---|---|
| Retrieval precision@5 | >= 0.80 |
| Retrieval recall@5 | >= 0.80 |
| MRR@10 | >= 0.75 |
| nDCG@10 | >= 0.75 |
| Evidence coverage | = 1.00 |
| Temporal accuracy | >= 0.95 |
| Contradiction F1 | >= 0.80 |
| False contradiction rate | <= 0.05 |
| Stale detection | >= 0.90 |
| Rebuild equivalence | = 1.00 |
| Ranking determinism | = 1.00 |
| Context budget compliance | = 1.00 |
| Context evidence coverage | = 1.00 |
| Summary faithfulness | = 1.00 |
| Security pass rate | = 1.00 |
| Engine RSS, 200 claims | <= 15 MiB |
| Engine RSS, 10k claims | <= 25 MiB |
| Engine RSS, 500 claims | <= 16 MiB |
| Engine RSS, 50k claims | <= 64 MiB |
| Engine RSS after 100k index | <= 512 MiB |
| Index time, 100k claims | <= 300 s |
| Warm search p95, 10k claims | <= 100 ms |
| Index time, 10k claims | <= 60 s |
| Soak growth | <= 5% over ten minutes |
| Router idle RSS | <= 5.5 MiB, measured separately |

A performance change that lowers correctness is a regression. Thresholds are not lowered silently; a change requires a spec update and an explanation.

## 7. Report contents

Each report records:

- VES version and mode;
- git commit and dirty state;
- Rust compiler version;
- OS, architecture, CPU model, build profile; hostnames and raw `git status` output are deliberately not recorded;
- dataset hashes, note counts, claim counts;
- every metric and every failed case;
- gate values, thresholds, and pass/fail;
- raw resource measurements, including peak RSS and database bytes.

The Markdown report is human-readable. The JSON report is the source of truth for automation.

## 8. Reproducibility rules

- Fixtures are generated from versioned code and hashed before ingestion.
- The clock is fixed per staged ingestion so knowledge-time cases are stable.
- Raw values and failures are preserved; they are not rounded into a single
  score.
- The suite never edits gold labels or thresholds to make a build pass.
- External contributors can reproduce a report with one command and compare the
  JSON.
- Platform-specific gaps are reported as `not_run`, not inferred.

## 9. Known limits

- The datasets are project-authored. Independent reproduction is welcome but not claimed.
- Windows native resource measurement is not part of the local Linux run; Windows is compiled and unit-tested on demand, not by a hosted runner. Native RSS is reported as unverified until a Windows run records it.
- FTS5 is lexical. The suite does not present lexical results as semantic understanding.
- The router idle budget is measured by the release process, not inside the VES process, because the router and engine are separate processes on purpose.

## 10. Regression policy

The suite writes `evaluation/baselines/v1.json` when explicitly requested. A later run compares against it and reports regressions. Any reproducible defect becomes a permanent scenario in the suite.
