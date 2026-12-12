mod error;
mod graph;
mod markdown;
mod memcli;
mod memory;
mod ops;
mod search;
#[cfg(feature = "semantic")]
mod semantic;
mod tasks;
mod vault;

use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use vaultorium_types::{CoreRequest, CoreResponse, SearchNotesArgs, Settings};

use crate::vault::Vault;

#[derive(Debug, Parser)]
#[command(
    name = "vaultorium-core",
    version,
    about = "Vaultorium worker: vault I/O, Markdown, lexical + semantic search"
)]
struct Cli {
    #[arg(long, global = true, env = "VAULTORIUM_CONFIG")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// JSON request/response worker used by the MCP router.
    Core,
    /// Build the semantic index for a vault.
    Index {
        #[arg(long)]
        vault: Option<String>,
        #[arg(long)]
        force: bool,
    },
    /// Search a vault from the command line.
    Search {
        #[arg(long)]
        vault: Option<String>,
        #[arg(long)]
        query: String,
        #[arg(long, default_value_t = 10)]
        limit: usize,
        #[arg(long)]
        semantic: bool,
    },
    /// Long-lived semantic cache worker used by the router.
    SemanticCache,
    /// Engine-level memory operations, also reachable as `vaultorium memory`.
    Memory {
        /// Vault root to index. Defaults to the only configured vault.
        #[arg(long)]
        vault: Option<PathBuf>,
        /// Relative directory for retained agent memories.
        #[arg(long, default_value = ".vaultorium/memories")]
        store_dir: String,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, num_args = 0..)]
        args: Vec<String>,
    },
    /// Validate config, vaults, model and index paths.
    Doctor,
    /// Show the local Model2Vec model files.
    ModelInfo,
}

fn main() {
    init_tracing();
    if let Err(error) = run() {
        eprintln!("vaultorium-core: {error:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let config = cli.config.unwrap_or_else(default_config_path);
    let settings = load_settings(&config)?;

    match cli.command {
        Command::Core => run_core(&settings),
        Command::Index { vault, force } => run_index(&settings, vault, force),
        Command::Search {
            vault,
            query,
            limit,
            semantic,
        } => run_search(&settings, vault, query, limit, semantic),
        Command::SemanticCache => run_semantic_cache(&settings),
        Command::Memory {
            vault,
            store_dir,
            args,
        } => {
            let vault = match vault {
                Some(path) => path,
                None => settings
                    .vault(None)
                    .map_err(|error| anyhow::anyhow!(error))?
                    .path
                    .clone(),
            };
            memcli::run(&vault, &store_dir, &args)
        }
        Command::Doctor => run_doctor(&settings),
        Command::ModelInfo => run_model_info(&settings),
    }
}

/// Upper bound for one worker request. The router enforces a body limit of its
/// own; this is the worker's own guard so an oversized request is rejected by
/// size instead of being buffered and parsed first.
const MAX_REQUEST_BYTES: u64 = 16 * 1024 * 1024;

fn run_core(settings: &Settings) -> Result<()> {
    let mut input = String::new();
    std::io::stdin()
        .take(MAX_REQUEST_BYTES + 1)
        .read_to_string(&mut input)
        .context("read worker request from stdin")?;
    if input.len() as u64 > MAX_REQUEST_BYTES {
        return Err(anyhow::anyhow!(
            "worker request exceeds {MAX_REQUEST_BYTES} bytes"
        ));
    }

    let response = match serde_json::from_str::<CoreRequest>(&input) {
        Ok(request) => match ops::dispatch(settings, request) {
            Ok(data) => CoreResponse::ok(data),
            Err(error) => CoreResponse::err(error.code, error.message),
        },
        Err(error) => CoreResponse::err(
            "invalid_params",
            format!("invalid worker request JSON: {error}"),
        ),
    };

    println!("{}", serde_json::to_string(&response)?);
    Ok(())
}

fn run_index(settings: &Settings, vault: Option<String>, force: bool) -> Result<()> {
    let vault = ops::open(settings, &vault)?;
    let _ = force;
    #[cfg(feature = "semantic")]
    {
        let value = crate::semantic::reindex(&vault, &settings.semantic)?;
        println!("{}", serde_json::to_string_pretty(&value)?);
        Ok(())
    }
    #[cfg(not(feature = "semantic"))]
    {
        let _ = vault;
        anyhow::bail!("semantic feature is not enabled; rebuild with --features semantic")
    }
}

fn run_search(
    settings: &Settings,
    vault: Option<String>,
    query: String,
    limit: usize,
    semantic: bool,
) -> Result<()> {
    let vault = ops::open(settings, &vault)?;
    let value = if semantic {
        #[cfg(feature = "semantic")]
        {
            crate::semantic::search(&vault, &settings.semantic, &query, Some(limit))?
        }
        #[cfg(not(feature = "semantic"))]
        {
            anyhow::bail!("semantic feature is not enabled; rebuild with --features semantic")
        }
    } else {
        search::search_notes(
            &vault,
            &SearchNotesArgs {
                query,
                limit: Some(limit),
                folder: None,
                case_sensitive: None,
                vault: None,
            },
        )?
    };
    println!("{}", serde_json::to_string_pretty(&value)?);
    Ok(())
}

fn run_semantic_cache(settings: &Settings) -> Result<()> {
    #[cfg(feature = "semantic")]
    {
        crate::semantic::run_stdin_cache(settings)?;
        Ok(())
    }
    #[cfg(not(feature = "semantic"))]
    {
        let _ = settings;
        anyhow::bail!("semantic feature is not enabled; rebuild with --features semantic")
    }
}

fn run_doctor(settings: &Settings) -> Result<()> {
    let mut vaults = Vec::new();
    for configured in &settings.vaults {
        match Vault::open(configured) {
            Ok(vault) => {
                let notes = vault.walk_notes();
                let folders = vault.folders();
                match (notes, folders) {
                    (Ok(notes), Ok(folders)) => vaults.push(json!({
                        "alias": configured.alias,
                        "ok": true,
                        "path": configured.path.display().to_string(),
                        "read_only": configured.read_only,
                        "note_count": notes.len(),
                        "folder_count": folders.len(),
                        "total_bytes": notes.iter().map(|note| note.size).sum::<u64>(),
                    })),
                    (notes, folders) => vaults.push(json!({
                        "alias": configured.alias,
                        "ok": false,
                        "path": configured.path.display().to_string(),
                        "error": notes.err().map(|error| error.message)
                            .or_else(|| folders.err().map(|error| error.message)),
                    })),
                }
            }
            Err(error) => vaults.push(json!({
                "alias": configured.alias,
                "ok": false,
                "path": configured.path.display().to_string(),
                "error": error.message,
            })),
        }
    }

    let model_dir = &settings.semantic.model_dir;
    let model = json!({
        "dir": model_dir.display().to_string(),
        "config": model_dir.join("config.json").is_file(),
        "tokenizer": model_dir.join("tokenizer.json").is_file(),
        "weights": model_dir.join("model.safetensors").is_file(),
        "weights_bytes": std::fs::metadata(model_dir.join("model.safetensors")).ok().map(|meta| meta.len()),
    });
    let index_dir = &settings.semantic.index_dir;
    let index = json!({
        "dir": index_dir.display().to_string(),
        "exists": index_dir.is_dir(),
        "files": std::fs::read_dir(index_dir).ok().map(|entries| entries.filter_map(|entry| entry.ok()).map(|entry| entry.file_name().to_string_lossy().to_string()).collect::<Vec<_>>()).unwrap_or_default(),
    });

    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "ok": true,
            "version": env!("CARGO_PKG_VERSION"),
            "semantic_enabled": cfg!(feature = "semantic"),
            "semantic": settings.semantic.enabled,
            "vaults": vaults,
            "model": model,
            "index": index,
        }))?
    );
    Ok(())
}

fn run_model_info(settings: &Settings) -> Result<()> {
    let dir = &settings.semantic.model_dir;
    let mut config = Value::Null;
    if let Ok(text) = std::fs::read_to_string(dir.join("config.json")) {
        config = serde_json::from_str(&text).unwrap_or(Value::String(text));
    }
    let weights = dir.join("model.safetensors");
    let size = std::fs::metadata(&weights).ok().map(|meta| meta.len());
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "model_dir": dir.display().to_string(),
            "config": config,
            "tokenizer": dir.join("tokenizer.json").is_file(),
            "weights": weights.is_file(),
            "weights_bytes": size,
        }))?
    );
    Ok(())
}

fn default_config_path() -> PathBuf {
    if let Some(path) = std::env::var_os("VAULTORIUM_CONFIG") {
        return PathBuf::from(path);
    }
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata)
                .join("Vaultorium")
                .join("config.toml");
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(config) = std::env::var_os("XDG_CONFIG_HOME") {
            return PathBuf::from(config).join("vaultorium").join("config.toml");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join(".config")
                .join("vaultorium")
                .join("config.toml");
        }
    }
    PathBuf::from("vaultorium.toml")
}

fn load_settings(path: &Path) -> Result<Settings> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("read config {}", path.display()))?;
    let settings =
        Settings::parse(&text).with_context(|| format!("parse config {}", path.display()))?;
    settings.validate().map_err(anyhow::Error::msg)?;
    Ok(settings)
}

fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
}
