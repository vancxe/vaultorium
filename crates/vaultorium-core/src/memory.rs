use std::sync::Arc;

use serde_json::Value;
use vaultorium_memory::{MemoryConfig, MemoryError, MemoryService, SystemClock};
use vaultorium_types::{Settings, ops};

use crate::error::{CoreError, Result};
use crate::ops::open;

pub fn dispatch(settings: &Settings, op: &str, args: Value) -> Result<Value> {
    if !settings.memory.enabled {
        return Err(CoreError::unsupported(
            "the memory engine is disabled in config (memory.enabled = false)",
        ));
    }
    let alias = args
        .get("vault")
        .and_then(Value::as_str)
        .map(str::to_string);
    let vault = open(settings, &alias)?;
    let read_only = vault.settings.read_only;
    if read_only && mutates(op) {
        return Err(CoreError::read_only(
            "vault is read-only; memory writes and index maintenance are disabled",
        ));
    }
    let config = MemoryConfig {
        store_dir: settings.memory.store_dir.clone(),
        max_note_bytes: settings.memory.max_note_bytes,
        extensions: vault.settings.extensions.clone(),
        exclude: vault.settings.exclude.clone(),
        auto_index: !read_only,
    };
    let mut service = if read_only {
        MemoryService::open_read_only(vault.root(), Arc::new(SystemClock), config)
    } else {
        vault.ensure_writable()?;
        MemoryService::open(vault.root(), Arc::new(SystemClock), config)
    }
    .map_err(to_core)?;
    service.dispatch(op, args).map_err(to_core)
}

fn mutates(op: &str) -> bool {
    matches!(
        op,
        ops::MEMORY_RETAIN
            | ops::MEMORY_CORRECT
            | ops::MEMORY_FORGET
            | ops::MEMORY_BATCH_RETAIN
            | ops::MEMORY_CONSOLIDATE
            | ops::MEMORY_REBUILD
            | ops::MEMORY_VERIFY_EVIDENCE
            | ops::MEMORY_SOURCE_INGEST
            | ops::MEMORY_SESSION_OPEN
            | ops::MEMORY_CHECKPOINT
            | ops::MEMORY_SESSION_RESUME
            | ops::MEMORY_SESSION_CLOSE
            | ops::MEMORY_MAINTENANCE
            | ops::MEMORY_SNAPSHOT_EXPORT
            | ops::MEMORY_SNAPSHOT_IMPORT
            | ops::MEMORY_STATUS
    )
}

fn to_core(error: MemoryError) -> CoreError {
    CoreError::new(error.code(), error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn read_only_vault_reads_existing_index_and_rejects_writes() {
        let dir = TempDir::new().unwrap();
        let vault = dir.path().join("vault");
        fs::create_dir_all(&vault).unwrap();
        fs::write(
            vault.join("decision.md"),
            "---\nvaultorium:\n  claims:\n    - subject: user\n      predicate: chose\n      object: Rust\n---\n\n# Decision\n",
        )
        .unwrap();
        let toml = format!(
            "[memory]\nenabled = true\n\n[[vaults]]\nalias = \"notes\"\npath = \"{}\"\n",
            vault.display().to_string().replace('\\', "\\\\")
        );
        let mut settings = Settings::parse(&toml).unwrap();

        let rebuilt = dispatch(&settings, ops::MEMORY_REBUILD, json!({})).unwrap();
        assert_eq!(rebuilt["status"]["documents"], 1, "{rebuilt}");

        settings.vaults[0].read_only = true;
        let found = dispatch(
            &settings,
            ops::MEMORY_SEARCH,
            json!({"query": "Rust", "limit": 5}),
        )
        .unwrap();
        assert_eq!(found["hits"].as_array().unwrap().len(), 1, "{found}");

        let error = dispatch(
            &settings,
            ops::MEMORY_RETAIN,
            json!({"subject": "user", "predicate": "chose", "object": "Python"}),
        )
        .unwrap_err();
        assert_eq!(error.code, "read_only", "{error:?}");

        let error = dispatch(&settings, ops::MEMORY_STATUS, json!({})).unwrap_err();
        assert_eq!(error.code, "read_only", "{error:?}");
    }
}
