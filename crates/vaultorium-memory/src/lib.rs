//! Deterministic, evidence-grounded memory engine.
//!
//! Markdown is authoritative. Everything in SQLite is a rebuildable
//! projection. No LLM, network, or background daemon is required.

mod consolidation;
mod context;
mod contradiction;
mod error;
mod evidence;
mod identity;
mod ingest;
mod model;
mod parse;
mod retrieval;
mod service;
mod storage;
mod temporal;
mod text;
mod time;

/// Deterministic quality and resource evaluation. Development only: build with
/// `--features eval` to reach it.
#[cfg(feature = "eval")]
pub mod ves;

pub use error::{MemoryError, Result};
pub use ingest::{IngestOptions, IngestReport};
pub use model::*;
pub use service::{MemoryConfig, MemoryService};
pub use storage::Engine;
pub use text::hash_str;
pub use time::{Clock, FixedClock, SystemClock};
