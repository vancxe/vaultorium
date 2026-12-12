//! Microbenchmarks for the engine's hot paths.
//!
//! VES measures end-to-end behaviour at scale; these benchmarks
//! track the same paths with statistical sampling on a small fixture.

use std::fs;
use std::sync::Arc;

use criterion::{Criterion, criterion_group, criterion_main};
use serde_json::json;
use tempfile::TempDir;
use vaultorium_memory::{MemoryConfig, MemoryService, SystemClock};

fn vault(notes: usize, claims_per_note: usize) -> TempDir {
    let dir = TempDir::new().unwrap();
    for note in 0..notes {
        let mut body = String::from("---\nvaultorium:\n  claims:\n");
        for claim in 0..claims_per_note {
            body.push_str(&format!(
                "    - subject: topic{note}\n      predicate: uses\n      object: tool{claim}\n"
            ));
        }
        body.push_str("---\n\n# Note\n");
        fs::write(dir.path().join(format!("note{note}.md")), body).unwrap();
    }
    dir
}

fn service(dir: &TempDir) -> MemoryService {
    MemoryService::open(
        dir.path(),
        Arc::new(SystemClock),
        MemoryConfig {
            auto_index: false,
            ..MemoryConfig::default()
        },
    )
    .unwrap()
}

fn bench(c: &mut Criterion) {
    let dir = vault(100, 5);
    let mut memory = service(&dir);
    memory.ingest(true, false).unwrap();

    c.bench_function("search_500_claims", |b| {
        let args = json!({"query": "topic7 uses tool3", "limit": 10});
        b.iter(|| memory.dispatch("memory_search", args.clone()).unwrap())
    });

    c.bench_function("context_500_claims", |b| {
        let args = json!({"query": "topic7", "budget": 2000});
        b.iter(|| memory.dispatch("memory_context", args.clone()).unwrap())
    });

    let mut index = c.benchmark_group("index");
    index.sample_size(10);
    index.bench_function("reindex_500_claims", |b| {
        b.iter(|| memory.ingest(true, true).unwrap())
    });
    index.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
