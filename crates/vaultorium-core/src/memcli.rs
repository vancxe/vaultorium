//! Engine-level memory CLI, served by the worker for `vaultorium memory ...`.
//!
//! The router never links the memory engine: it spawns this worker so the
//! resident process stays small. Arguments arrive verbatim from the router and
//! are parsed here, which keeps one CLI definition for the whole product.

use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;

use anyhow::Result;
use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use vaultorium_memory::{MemoryConfig, MemoryError, MemoryService, SystemClock};

#[derive(Debug, Parser)]
#[command(
    name = "vaultorium memory",
    version,
    about = "Evidence-grounded memory engine",
    disable_help_subcommand = true
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Index the vault and report what changed.
    Ingest {
        #[arg(long)]
        force: bool,
        #[arg(long)]
        no_prune: bool,
    },
    Search {
        query: String,
        #[arg(long, default_value_t = 10)]
        limit: u32,
        #[arg(long)]
        as_of: Option<String>,
        #[arg(long)]
        status: Option<String>,
    },
    Recall {
        query: String,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    Context {
        query: String,
        #[arg(long, default_value_t = 2000)]
        budget: u32,
    },
    Explain {
        query: String,
        #[arg(long, default_value_t = 10)]
        limit: u32,
    },
    Status,
    Entity {
        name: String,
    },
    Relations {
        entity: String,
        #[arg(long, default_value_t = 1)]
        depth: u32,
    },
    Evidence {
        claim_id: String,
    },
    Timeline {
        #[arg(long)]
        from: Option<String>,
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        entity: Option<String>,
    },
    Evolution {
        #[arg(long)]
        topic: Option<String>,
        #[arg(long)]
        entity: Option<String>,
    },
    Contradictions {
        #[arg(long, default_value = "open")]
        status: String,
    },
    Consolidate {
        #[arg(long)]
        dry_run: bool,
    },
    Rebuild {
        #[arg(long)]
        force: bool,
        #[arg(long)]
        no_prune: bool,
    },
    Retain {
        #[arg(long)]
        subject: String,
        #[arg(long)]
        predicate: String,
        #[arg(long)]
        object: Option<String>,
        #[arg(long)]
        literal: Option<String>,
        #[arg(long)]
        note: Option<String>,
        #[arg(long)]
        valid_from: Option<String>,
        #[arg(long)]
        valid_until: Option<String>,
    },
    Correct {
        claim_id: String,
        #[arg(long)]
        object: Option<String>,
        #[arg(long)]
        literal: Option<String>,
        #[arg(long)]
        reason: Option<String>,
    },
    Forget {
        #[arg(long, default_value = "claim")]
        scope: String,
        #[arg(long)]
        id: String,
        #[arg(long)]
        reason: Option<String>,
    },
    /// Call any memory tool by name with raw JSON arguments.
    ///
    /// Example: `vaultorium memory call memory_trace --args '{"claim_id":"claim_..."}'`
    Call {
        /// Tool name, for example memory_search or memory_maintenance.
        tool: String,
        /// JSON object with the tool arguments. Defaults to {}.
        #[arg(long, default_value = "{}")]
        args: String,
    },
}

/// Parse and run one `vaultorium memory` command against `vault`.
pub fn run(vault: &Path, store_dir: &str, args: &[String]) -> Result<()> {
    let cli = match Cli::try_parse_from(
        std::iter::once(OsString::from("vaultorium memory")).chain(args.iter().map(OsString::from)),
    ) {
        Ok(cli) => cli,
        // Help and version are a successful request, not a failure.
        Err(error)
            if matches!(
                error.kind(),
                clap::error::ErrorKind::DisplayHelp
                    | clap::error::ErrorKind::DisplayVersion
                    | clap::error::ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
            ) =>
        {
            error.print()?;
            std::process::exit(0);
        }
        Err(error) => return Err(error.into()),
    };
    let config = MemoryConfig {
        store_dir: store_dir.to_owned(),
        ..MemoryConfig::default()
    };
    let mut service = MemoryService::open(vault, Arc::new(SystemClock), config)?;
    let (op, args): (String, Value) = match cli.command {
        Command::Call { tool, args } => {
            let parsed: Value = serde_json::from_str(&args).map_err(|error| {
                MemoryError::Invalid(format!("--args must be a JSON object: {error}"))
            })?;
            if !parsed.is_object() {
                return Err(MemoryError::Invalid("--args must be a JSON object".into()).into());
            }
            (tool, parsed)
        }
        other => {
            let (op, args) = route(other);
            (op.to_string(), args)
        }
    };
    let value = service.dispatch(&op, args)?;
    println!("{}", serde_json::to_string_pretty(&value)?);
    Ok(())
}

fn route(command: Command) -> (&'static str, Value) {
    match command {
        Command::Ingest { force, no_prune } => (
            "memory_rebuild",
            json!({"force": force, "prune": !no_prune}),
        ),
        Command::Search {
            query,
            limit,
            as_of,
            status,
        } => (
            "memory_search",
            json!({"query": query, "limit": limit, "as_of": as_of, "status": status}),
        ),
        Command::Recall { query, limit } => {
            ("memory_recall", json!({"query": query, "limit": limit}))
        }
        Command::Context { query, budget } => {
            ("memory_context", json!({"query": query, "budget": budget}))
        }
        Command::Explain { query, limit } => {
            ("memory_explain", json!({"query": query, "limit": limit}))
        }
        Command::Status => ("memory_status", json!({})),
        Command::Entity { name } => ("memory_entity", json!({"name": name})),
        Command::Relations { entity, depth } => (
            "memory_relations",
            json!({"entity": entity, "depth": depth}),
        ),
        Command::Evidence { claim_id } => ("memory_evidence", json!({"claim_id": claim_id})),
        Command::Timeline { from, to, entity } => (
            "memory_timeline",
            json!({"from": from, "to": to, "entity": entity}),
        ),
        Command::Evolution { topic, entity } => (
            "memory_evolution",
            json!({"topic": topic, "entity": entity}),
        ),
        Command::Contradictions { status } => ("memory_contradictions", json!({"status": status})),
        Command::Consolidate { dry_run } => ("memory_consolidate", json!({"dry_run": dry_run})),
        Command::Rebuild { force, no_prune } => (
            "memory_rebuild",
            json!({"force": force, "prune": !no_prune}),
        ),
        Command::Retain {
            subject,
            predicate,
            object,
            literal,
            note,
            valid_from,
            valid_until,
        } => (
            "memory_retain",
            json!({
                "subject": subject,
                "predicate": predicate,
                "object": object,
                "literal": literal,
                "note": note,
                "valid_from": valid_from,
                "valid_until": valid_until,
            }),
        ),
        Command::Correct {
            claim_id,
            object,
            literal,
            reason,
        } => (
            "memory_correct",
            json!({"claim_id": claim_id, "object": object, "literal": literal, "reason": reason}),
        ),
        Command::Forget { scope, id, reason } => (
            "memory_forget",
            json!({"scope": scope, "id": id, "reason": reason}),
        ),
        Command::Call { .. } => unreachable!("call is dispatched before routing"),
    }
}
