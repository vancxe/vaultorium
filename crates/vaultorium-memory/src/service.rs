use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::{OptionalExtension, params};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use vaultorium_types::{
    BatchClaim, MemoryBatchRetainArgs, MemoryCheckpointArgs, MemoryCompareArgs,
    MemoryConsolidateArgs, MemoryContextArgs, MemoryContextCompareArgs, MemoryContextContinueArgs,
    MemoryContextExpandArgs, MemoryContextPlanArgs, MemoryContradictionsArgs, MemoryCorrectArgs,
    MemoryDiagnosticsArgs, MemoryEntityArgs, MemoryEvidenceArgs, MemoryEvolutionArgs,
    MemoryExplainArgs, MemoryForgetArgs, MemoryGraphExploreArgs, MemoryGraphNeighborsArgs,
    MemoryGraphPathArgs, MemoryImpactArgs, MemoryInspectArgs, MemoryIntegrityCheckArgs,
    MemoryMaintenanceArgs, MemoryRebuildArgs, MemoryRecallArgs, MemoryRelationsArgs,
    MemoryRetainArgs, MemoryRetentionArgs, MemoryScopesArgs, MemorySearchArgs,
    MemorySessionCloseArgs, MemorySessionOpenArgs, MemorySessionResumeArgs,
    MemorySnapshotExportArgs, MemorySnapshotImportArgs, MemorySourceIngestArgs,
    MemorySourceInspectArgs, MemoryTimelineArgs, MemoryTraceArgs, MemoryValidateArgs,
    MemoryVerifyEvidenceArgs, ops,
};

use crate::consolidation;
use crate::context;
use crate::contradiction;
use crate::error::{MemoryError, Result};
use crate::evidence;
use crate::identity;
use crate::ingest::{self, IngestOptions, IngestReport};
use crate::model::StatusReport;
use crate::retrieval::{self, SearchParams};
use crate::storage::{Engine, PROTOCOL_VERSION, SCHEMA_VERSION};
use crate::temporal;
use crate::text::{
    display, hash_bytes, hash_parts, hash_str, normalize, token_estimate, truncate_chars,
};
use crate::time::{self, Clock};

#[derive(Debug, Clone)]
pub struct MemoryConfig {
    pub store_dir: String,
    pub max_note_bytes: usize,
    pub extensions: Vec<String>,
    pub exclude: Vec<String>,
    pub auto_index: bool,
}

impl Default for MemoryConfig {
    fn default() -> Self {
        let ingest = IngestOptions::default();
        Self {
            store_dir: ".vaultorium/memories".into(),
            max_note_bytes: ingest.max_bytes,
            extensions: ingest.extensions,
            exclude: ingest.exclude,
            auto_index: true,
        }
    }
}

pub struct MemoryService {
    engine: Engine,
    config: MemoryConfig,
}

const MAX_SUBJECT_CHARS: usize = 1024;
const MAX_PREDICATE_CHARS: usize = 256;
const MAX_OBJECT_CHARS: usize = 8192;
const MAX_NOTE_CHARS: usize = 32_768;
const MAX_QUALIFIER_KEY_CHARS: usize = 128;
const MAX_QUALIFIER_VALUE_CHARS: usize = 2048;

static SNAPSHOT_TEMP: AtomicU64 = AtomicU64::new(0);

fn parse<T: DeserializeOwned>(args: Value) -> Result<T> {
    serde_json::from_value(args)
        .map_err(|error| MemoryError::Invalid(format!("invalid arguments: {error}")))
}

fn char_count(value: &str) -> usize {
    value.chars().count()
}

fn validate_object_fields(object: &Option<String>, literal: &Option<String>) -> Result<()> {
    for (name, value) in [("object", object), ("literal", literal)] {
        if let Some(value) = value {
            if char_count(value) > MAX_OBJECT_CHARS {
                return Err(MemoryError::Invalid(format!(
                    "{name} must be at most {MAX_OBJECT_CHARS} characters"
                )));
            }
            if value.chars().any(char::is_control) {
                return Err(MemoryError::Invalid(format!(
                    "{name} must not contain control characters"
                )));
            }
        }
    }
    Ok(())
}

/// Claim ids hash qualifiers, and the note parser trims them; trim here too so
/// the id returned to the caller matches the row created by ingest.
fn normalise_qualifiers(input: &BTreeMap<String, String>) -> Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    for (key, value) in input {
        let key = key.trim();
        let value = value.trim();
        if key.is_empty() || value.is_empty() {
            return Err(MemoryError::Invalid(
                "qualifier keys and values must not be empty".into(),
            ));
        }
        if key.chars().any(char::is_control) || value.chars().any(char::is_control) {
            return Err(MemoryError::Invalid(
                "qualifiers must not contain control characters".into(),
            ));
        }
        out.insert(key.to_string(), value.to_string());
    }
    Ok(out)
}

fn validate_claim_input(item: &BatchClaim) -> Result<()> {
    let subject = item.subject.trim();
    if subject.is_empty() {
        return Err(MemoryError::Invalid("subject is required".into()));
    }
    if char_count(&item.subject) > MAX_SUBJECT_CHARS {
        return Err(MemoryError::Invalid(format!(
            "subject must be at most {MAX_SUBJECT_CHARS} characters"
        )));
    }
    if item.subject.chars().any(char::is_control) {
        return Err(MemoryError::Invalid(
            "subject must not contain control characters".into(),
        ));
    }
    if item.predicate.trim().is_empty() {
        return Err(MemoryError::Invalid("predicate is required".into()));
    }
    if char_count(&item.predicate) > MAX_PREDICATE_CHARS {
        return Err(MemoryError::Invalid(format!(
            "predicate must be at most {MAX_PREDICATE_CHARS} characters"
        )));
    }
    if item.predicate.chars().any(char::is_control) {
        return Err(MemoryError::Invalid(
            "predicate must not contain control characters".into(),
        ));
    }
    validate_object_fields(&item.object, &item.literal)?;
    if let Some(note) = &item.note
        && char_count(note) > MAX_NOTE_CHARS
    {
        return Err(MemoryError::Invalid(format!(
            "note must be at most {MAX_NOTE_CHARS} characters"
        )));
    }
    if let Some(qualifiers) = &item.qualifiers {
        if qualifiers.len() > 16 {
            return Err(MemoryError::Invalid(
                "at most 16 qualifiers are allowed".into(),
            ));
        }
        for (key, value) in qualifiers {
            if key.trim().is_empty() || char_count(key) > MAX_QUALIFIER_KEY_CHARS {
                return Err(MemoryError::Invalid(format!(
                    "qualifier keys must be 1..={MAX_QUALIFIER_KEY_CHARS} characters"
                )));
            }
            if key.chars().any(char::is_control) {
                return Err(MemoryError::Invalid(
                    "qualifier keys must not contain control characters".into(),
                ));
            }
            if char_count(value) > MAX_QUALIFIER_VALUE_CHARS {
                return Err(MemoryError::Invalid(format!(
                    "qualifier values must be at most {MAX_QUALIFIER_VALUE_CHARS} characters"
                )));
            }
        }
    }
    if item.authority.is_some_and(|authority| authority > 100) {
        return Err(MemoryError::Invalid("authority must be 0..=100".into()));
    }
    Ok(())
}

fn point(value: Option<&str>) -> Result<Option<String>> {
    value
        .map(|value| time::parse_point(value).map(time::format))
        .transpose()
}

fn to_value<T: serde::Serialize>(value: &T) -> Result<Value> {
    Ok(serde_json::to_value(value)?)
}

impl MemoryService {
    pub fn open(
        root: impl AsRef<Path>,
        clock: Arc<dyn Clock>,
        config: MemoryConfig,
    ) -> Result<Self> {
        let engine = Engine::open(root, None, clock)?;
        Ok(Self { engine, config })
    }

    /// Open an existing index read-only. The caller must reject mutating
    /// operations; `auto_index` is disabled by the caller for these sessions.
    pub fn open_read_only(
        root: impl AsRef<Path>,
        clock: Arc<dyn Clock>,
        config: MemoryConfig,
    ) -> Result<Self> {
        let engine = Engine::open_read_only(root, None, clock)?;
        Ok(Self { engine, config })
    }

    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// Active, rebuild-comparable projection for evaluation and diagnostics.
    pub fn snapshot(&self) -> Result<Value> {
        self.engine.logical_snapshot()
    }

    pub fn ingest(&mut self, prune: bool, force: bool) -> Result<IngestReport> {
        let options = IngestOptions {
            prune,
            force,
            extensions: self.config.extensions.clone(),
            exclude: self.config.exclude.clone(),
            max_bytes: self.config.max_note_bytes,
        };
        let report = ingest::ingest(&mut self.engine, &options, &self.config.store_dir)?;
        self.engine.conn.execute(
            "INSERT INTO meta(key, value) VALUES('last_ingest_at', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [self.engine.now()],
        )?;
        Ok(report)
    }

    fn ensure_index(&mut self) -> Result<()> {
        if !self.config.auto_index {
            return Ok(());
        }
        let ingested: Option<String> = self
            .engine
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'last_ingest_at'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if ingested.is_none() {
            self.ingest(false, false)?;
        }
        Ok(())
    }

    fn ensure_fresh(&mut self) -> Result<()> {
        if !self.config.auto_index {
            return Ok(());
        }
        self.ensure_index()?;
        let options = IngestOptions {
            prune: false,
            force: false,
            extensions: self.config.extensions.clone(),
            exclude: self.config.exclude.clone(),
            max_bytes: self.config.max_note_bytes,
        };
        if ingest::needs_refresh(&self.engine, &options, &self.config.store_dir)? {
            self.ingest(false, false)?;
        }
        Ok(())
    }

    pub fn dispatch(&mut self, op: &str, args: Value) -> Result<Value> {
        match op {
            ops::MEMORY_SEARCH => {
                self.ensure_fresh()?;
                let args: MemorySearchArgs = parse(args)?;
                let outcome = retrieval::search(&self.engine, &search_params(&args)?)?;
                to_value(&outcome)
            }
            ops::MEMORY_RECALL => {
                self.ensure_fresh()?;
                let args: MemoryRecallArgs = parse(args)?;
                let params = SearchParams {
                    query: args.query.clone(),
                    limit: args.limit.unwrap_or(20) as usize,
                    as_of_valid: point(args.as_of.as_deref())?,
                    scope: args
                        .scope
                        .as_deref()
                        .map(str::trim)
                        .filter(|scope| !scope.is_empty())
                        .map(str::to_string),
                    include_global: args.include_global.unwrap_or(true),
                    include_expired: args.include_expired.unwrap_or(false),
                    ..SearchParams::default()
                };
                let outcome = retrieval::search(&self.engine, &params)?;
                Ok(json!({
                    "query": args.query,
                    "intent": outcome.intent,
                    "items": outcome.hits,
                }))
            }
            ops::MEMORY_RETAIN => self.retain(parse(args)?),
            ops::MEMORY_CORRECT => self.correct(parse(args)?),
            ops::MEMORY_FORGET => self.forget(parse(args)?),
            ops::MEMORY_INSPECT => {
                self.ensure_fresh()?;
                self.inspect(parse(args)?)
            }
            ops::MEMORY_COMPARE => {
                self.ensure_fresh()?;
                self.compare(parse(args)?)
            }
            ops::MEMORY_VALIDATE => {
                self.ensure_fresh()?;
                self.validate_claims(parse(args)?)
            }
            ops::MEMORY_BATCH_RETAIN => self.batch_retain(parse(args)?),
            ops::MEMORY_GRAPH_NEIGHBORS => {
                self.ensure_fresh()?;
                self.graph_neighbors(parse(args)?)
            }
            ops::MEMORY_GRAPH_PATH => {
                self.ensure_fresh()?;
                self.graph_path(parse(args)?)
            }
            ops::MEMORY_GRAPH_EXPLORE => {
                self.ensure_fresh()?;
                self.graph_explore(parse(args)?)
            }
            ops::MEMORY_IMPACT => {
                self.ensure_fresh()?;
                self.impact(parse(args)?)
            }
            ops::MEMORY_VERIFY_EVIDENCE => {
                self.ensure_fresh()?;
                self.verify_evidence(parse(args)?)
            }
            ops::MEMORY_TRACE => {
                self.ensure_fresh()?;
                self.trace(parse(args)?)
            }
            ops::MEMORY_SOURCE_INSPECT => {
                self.ensure_fresh()?;
                self.source_inspect(parse(args)?)
            }
            ops::MEMORY_SOURCE_INGEST => self.source_ingest(parse(args)?),
            ops::MEMORY_CONTEXT_PLAN => {
                self.ensure_fresh()?;
                self.context_plan(parse(args)?)
            }
            ops::MEMORY_CONTEXT_EXPAND => {
                self.ensure_fresh()?;
                self.context_expand(parse(args)?)
            }
            ops::MEMORY_CONTEXT_CONTINUE => {
                self.ensure_fresh()?;
                self.context_continue(parse(args)?)
            }
            ops::MEMORY_CONTEXT_COMPARE => {
                self.ensure_fresh()?;
                self.context_compare(parse(args)?)
            }
            ops::MEMORY_SESSION_OPEN => {
                self.ensure_fresh()?;
                self.session_open(parse(args)?)
            }
            ops::MEMORY_CHECKPOINT => self.checkpoint(parse(args)?),
            ops::MEMORY_SESSION_RESUME => {
                self.ensure_fresh()?;
                self.session_resume(parse(args)?)
            }
            ops::MEMORY_SESSION_CLOSE => {
                self.ensure_fresh()?;
                self.session_close(parse(args)?)
            }
            ops::MEMORY_INTEGRITY_CHECK => {
                self.ensure_fresh()?;
                self.integrity_check(parse(args)?)
            }
            ops::MEMORY_DIAGNOSTICS => {
                self.ensure_fresh()?;
                self.diagnostics(parse(args)?)
            }
            ops::MEMORY_MAINTENANCE => {
                self.ensure_fresh()?;
                self.maintenance(parse(args)?)
            }
            ops::MEMORY_SNAPSHOT_EXPORT => {
                self.ensure_fresh()?;
                self.snapshot_export(parse(args)?)
            }
            ops::MEMORY_SNAPSHOT_IMPORT => self.snapshot_import(parse(args)?),
            ops::MEMORY_SCOPES => {
                self.ensure_fresh()?;
                let _args: MemoryScopesArgs = parse(args)?;
                self.scopes()
            }
            ops::MEMORY_RETENTION => {
                self.ensure_fresh()?;
                self.retention(parse(args)?)
            }
            ops::MEMORY_EVOLUTION => {
                self.ensure_fresh()?;
                let args: MemoryEvolutionArgs = parse(args)?;
                let items = temporal::evolution(
                    &self.engine,
                    args.topic.as_deref(),
                    args.entity.as_deref(),
                    args.limit.unwrap_or(100) as usize,
                )?;
                Ok(json!({ "items": items, "count": items.len() }))
            }
            ops::MEMORY_TIMELINE => {
                self.ensure_fresh()?;
                let args: MemoryTimelineArgs = parse(args)?;
                let from = time::parse_from(args.from.as_deref())?;
                let to = time::parse_until(args.to.as_deref())?;
                let items = temporal::timeline(
                    &self.engine,
                    from.as_deref(),
                    to.as_deref(),
                    args.entity.as_deref(),
                    args.limit.unwrap_or(100) as usize,
                )?;
                Ok(json!({ "items": items, "count": items.len() }))
            }
            ops::MEMORY_ENTITY => {
                self.ensure_fresh()?;
                self.entity(parse(args)?)
            }
            ops::MEMORY_RELATIONS => {
                self.ensure_fresh()?;
                self.relations(parse(args)?)
            }
            ops::MEMORY_EVIDENCE => {
                self.ensure_fresh()?;
                self.evidence(parse(args)?)
            }
            ops::MEMORY_CONTRADICTIONS => {
                self.ensure_fresh()?;
                self.contradictions(parse(args)?)
            }
            ops::MEMORY_CONSOLIDATE => {
                self.ensure_fresh()?;
                let args: MemoryConsolidateArgs = parse(args)?;
                consolidation::consolidate(&mut self.engine, args.dry_run.unwrap_or(false))
            }
            ops::MEMORY_CONTEXT => {
                self.ensure_fresh()?;
                let args: MemoryContextArgs = parse(args)?;
                let result = context::build(
                    &self.engine,
                    &args.query,
                    args.budget.unwrap_or(2000) as usize,
                    point(args.as_of.as_deref())?,
                )?;
                to_value(&result)
            }
            ops::MEMORY_STATUS => {
                self.ensure_fresh()?;
                evidence::revalidate(&mut self.engine)?;
                self.status()
            }
            ops::MEMORY_REBUILD => {
                let args: MemoryRebuildArgs = parse(args)?;
                let report =
                    self.ingest(args.prune.unwrap_or(true), args.force.unwrap_or(false))?;
                if args.vacuum.unwrap_or(false) {
                    self.engine.conn.execute_batch("VACUUM")?;
                }
                Ok(json!({
                    "report": report,
                    "logical_hash": self.engine.logical_hash()?,
                    "status": self.status_value()?,
                }))
            }
            ops::MEMORY_EXPLAIN => {
                self.ensure_fresh()?;
                let args: MemoryExplainArgs = parse(args)?;
                let params = SearchParams {
                    query: args.query.clone(),
                    limit: args.limit.unwrap_or(10) as usize,
                    as_of_valid: point(args.as_of.as_deref())?,
                    explain: true,
                    ..SearchParams::default()
                };
                let outcome = retrieval::search(&self.engine, &params)?;
                to_value(&outcome)
            }
            other => Err(MemoryError::Invalid(format!("unknown memory op: {other}"))),
        }
    }

    fn retain(&mut self, args: MemoryRetainArgs) -> Result<Value> {
        let item = BatchClaim {
            subject: args.subject,
            predicate: args.predicate,
            object: args.object,
            literal: args.literal,
            note: args.note,
            valid_from: args.valid_from,
            valid_until: args.valid_until,
            observed_at: args.observed_at,
            qualifiers: args.qualifiers,
            authority: args.authority,
        };
        let (claim_id, _path, rel) = self.claim_note(&item)?;
        let report = self.ingest(false, false)?;
        Ok(json!({
            "claim_id": claim_id,
            "note": rel,
            "ingest": report,
        }))
    }

    /// Write one claim as a memory note and return (claim id, absolute path, relative path).
    /// No ingest happens here; callers batch writes and ingest once.
    fn claim_note(&self, item: &BatchClaim) -> Result<(String, PathBuf, String)> {
        validate_claim_input(item)?;
        let now = self.engine.now();
        let subject = display(&item.subject);
        let predicate = normalize(&item.predicate);
        let (entity, literal) = object_args(&item.object, &item.literal)?;
        let qualifiers = item
            .qualifiers
            .as_ref()
            .map(normalise_qualifiers)
            .transpose()?
            .unwrap_or_default();
        let authority = item.authority.unwrap_or(80);
        let object_repr = if let Some(literal) = &literal {
            identity::object_repr(None, Some(literal))
        } else {
            let name = entity.as_deref().expect("entity object");
            let resolved = identity::resolve_entity(&self.engine.conn, name, None, &now)?;
            object_repr_owned(&resolved.id)
        };
        let subject_entity = identity::resolve_entity(&self.engine.conn, &subject, None, &now)?;
        let key = identity::claim_key(&subject_entity.id, &predicate, &object_repr, 1, &qualifiers);
        let claim_id = identity::claim_id(&key);
        let mut claim = Map::new();
        claim.insert("subject".into(), json!(subject));
        claim.insert("predicate".into(), json!(predicate));
        claim.insert(
            "valid_from".into(),
            json!(
                time::parse_from(Some(item.valid_from.as_deref().unwrap_or(&now)))?
                    .unwrap_or(now.clone())
            ),
        );
        if let Some(until) = time::parse_until(item.valid_until.as_deref())? {
            claim.insert("valid_until".into(), json!(until));
        }
        claim.insert(
            "observed_at".into(),
            json!(time::normalize_optional(item.observed_at.as_deref())?.unwrap_or(now.clone())),
        );
        claim.insert("authority".into(), json!(authority));
        claim.insert("method".into(), json!("explicit"));
        claim.insert("polarity".into(), json!("positive"));
        if let Some(literal) = literal {
            claim.insert("literal".into(), json!(literal));
        } else if let Some(name) = entity {
            claim.insert("object".into(), json!(name));
        }
        if !qualifiers.is_empty() {
            claim.insert("qualifiers".into(), json!(qualifiers));
        }
        let body = neutralise_prose(
            &item
                .note
                .clone()
                .unwrap_or_else(|| format!("{subject} {predicate}")),
        );
        let (path, rel) = self.write_note(Value::Object(claim), &body)?;
        Ok((claim_id, path, rel))
    }

    fn batch_retain(&mut self, args: MemoryBatchRetainArgs) -> Result<Value> {
        if args.claims.is_empty() {
            return Err(MemoryError::Invalid("claims must not be empty".into()));
        }
        if args.claims.len() > 100 {
            return Err(MemoryError::Invalid("at most 100 claims per batch".into()));
        }
        // Validate the whole batch before writing anything.
        for (index, item) in args.claims.iter().enumerate() {
            if item.subject.trim().is_empty() || item.predicate.trim().is_empty() {
                return Err(MemoryError::Invalid(format!(
                    "claims[{index}]: subject and predicate are required"
                )));
            }
            match (&item.object, &item.literal) {
                (Some(_), Some(_)) => {
                    return Err(MemoryError::Invalid(format!(
                        "claims[{index}]: use object or literal, not both"
                    )));
                }
                (None, None) => {
                    return Err(MemoryError::Invalid(format!(
                        "claims[{index}]: object or literal is required"
                    )));
                }
                _ => {}
            }
            if item.qualifiers.as_ref().is_some_and(|map| map.len() > 16) {
                return Err(MemoryError::Invalid(format!(
                    "claims[{index}]: at most 16 qualifiers"
                )));
            }
            if item.authority.is_some_and(|authority| authority > 100) {
                return Err(MemoryError::Invalid(format!(
                    "claims[{index}]: authority must be 0..=100"
                )));
            }
            validate_claim_input(item)
                .map_err(|error| MemoryError::Invalid(format!("claims[{index}]: {error}")))?;
        }
        let mut written: Vec<PathBuf> = Vec::new();
        let mut items = Vec::new();
        for (index, item) in args.claims.iter().enumerate() {
            match self.claim_note(item) {
                Ok((claim_id, path, rel)) => {
                    written.push(path);
                    items.push(json!({"index": index, "claim_id": claim_id, "note": rel}));
                }
                Err(error) => {
                    for path in &written {
                        let _ = fs::remove_file(path);
                    }
                    return Err(error);
                }
            }
        }
        let report = self.ingest(false, false)?;
        Ok(json!({"items": items, "count": items.len(), "ingest": report}))
    }

    fn correct(&mut self, args: MemoryCorrectArgs) -> Result<Value> {
        let now = self.engine.now();
        let old: Option<(String, String, String, String, i64, String)> = self
            .engine
            .conn
            .query_row(
                "SELECT c.subject_id, se.canonical, c.predicate, c.qualifiers_json, c.polarity,
                        COALESCE(oe.canonical, c.object_literal, '')
                 FROM claims c JOIN entities se ON se.id = c.subject_id
                 LEFT JOIN entities oe ON oe.id = c.object_entity_id
                 WHERE c.id = ?1",
                [&args.claim_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .optional()?;
        let Some((subject_id, subject, predicate, qualifiers_json, polarity, old_object)) = old
        else {
            return Err(MemoryError::NotFound(format!(
                "claim {} does not exist",
                args.claim_id
            )));
        };
        validate_object_fields(&args.object, &args.literal)?;
        let (entity, literal) = object_args(&args.object, &args.literal)?;
        let new_object = entity.as_deref().or(literal.as_deref()).unwrap_or("");
        if normalize(new_object) == normalize(&old_object) {
            return Err(MemoryError::Invalid(
                "correction must change the claim object".into(),
            ));
        }
        let object_repr = if let Some(literal) = &literal {
            identity::object_repr(None, Some(literal))
        } else {
            let name = entity.as_deref().expect("entity object");
            let resolved = identity::resolve_entity(&self.engine.conn, name, None, &now)?;
            object_repr_owned(&resolved.id)
        };
        let qualifiers: BTreeMap<String, String> =
            serde_json::from_str(&qualifiers_json).unwrap_or_default();
        let qualifiers = normalise_qualifiers(&qualifiers)?;
        let key = identity::claim_key(&subject_id, &predicate, &object_repr, polarity, &qualifiers);
        let claim_id = identity::claim_id(&key);
        let mut claim = Map::new();
        claim.insert("subject".into(), json!(subject));
        claim.insert("predicate".into(), json!(predicate));
        claim.insert(
            "valid_from".into(),
            json!(
                time::parse_from(Some(args.valid_from.as_deref().unwrap_or(&now)))?
                    .unwrap_or(now.clone())
            ),
        );
        if let Some(until) = time::parse_until(args.valid_until.as_deref())? {
            claim.insert("valid_until".into(), json!(until));
        }
        claim.insert("observed_at".into(), json!(now));
        claim.insert("authority".into(), json!(100));
        claim.insert("method".into(), json!("corrected"));
        claim.insert(
            "polarity".into(),
            json!(if polarity < 0 { "negative" } else { "positive" }),
        );
        if let Some(literal) = literal {
            claim.insert("literal".into(), json!(literal));
        } else if let Some(name) = entity {
            claim.insert("object".into(), json!(name));
        }
        if !qualifiers.is_empty() {
            claim.insert("qualifiers".into(), json!(qualifiers));
        }
        let reason = args.reason.unwrap_or_else(|| "user correction".into());
        if char_count(&reason) > MAX_NOTE_CHARS {
            return Err(MemoryError::Invalid(format!(
                "reason must be at most {MAX_NOTE_CHARS} characters"
            )));
        }
        let (_path, rel) = self.write_note(Value::Object(claim), &neutralise_prose(&reason))?;
        let report = self.ingest(false, false)?;
        self.engine.conn.execute(
            "INSERT OR REPLACE INTO belief_revisions(winner_claim_id, loser_claim_id, at, reason)
             VALUES(?1, ?2, ?3, ?4)",
            params![claim_id, args.claim_id, now, reason],
        )?;
        let old_assertions: Vec<String> = self
            .engine
            .conn
            .prepare(
                "SELECT id FROM assertions WHERE claim_id = ?1 AND status IN ('active','stale')",
            )?
            .query_map([&args.claim_id], |row| row.get(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for assertion in &old_assertions {
            crate::storage::delete_fts(&self.engine.conn, assertion)?;
        }
        self.engine.conn.execute(
            "UPDATE assertions SET status = 'superseded', superseded_at = ?1
             WHERE claim_id = ?2 AND status IN ('active','stale')",
            params![now, args.claim_id],
        )?;
        evidence::invalidate_summaries(&self.engine, &args.claim_id)?;
        contradiction::recompute(&mut self.engine)?;
        consolidation::rebuild_summaries(&mut self.engine)?;
        self.engine.log_event(
            "correct",
            json!({
                "winner": claim_id,
                "loser": args.claim_id,
                "reason": reason,
            }),
        )?;
        Ok(json!({
            "claim_id": claim_id,
            "superseded_claim": args.claim_id,
            "superseded_assertions": old_assertions.len(),
            "note": rel,
            "ingest": report,
        }))
    }

    fn forget(&mut self, args: MemoryForgetArgs) -> Result<Value> {
        let now = self.engine.now();
        let reason = args.reason.unwrap_or_else(|| "user request".into());
        let scope = args.scope.trim().to_ascii_lowercase();
        let mut affected_claims = BTreeSet::new();
        let affected: usize;
        match scope.as_str() {
            "claim" => {
                let exists: Option<i64> = self
                    .engine
                    .conn
                    .query_row("SELECT 1 FROM claims WHERE id = ?1", [&args.id], |row| {
                        row.get(0)
                    })
                    .optional()?;
                if exists.is_none() {
                    return Err(MemoryError::NotFound(format!(
                        "claim {} does not exist",
                        args.id
                    )));
                }
                let ids: Vec<String> = self
                    .engine
                    .conn
                    .prepare("SELECT id FROM assertions WHERE claim_id = ?1 AND status IN ('active','stale')")?
                    .query_map([&args.id], |row| row.get(0))?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                for assertion in &ids {
                    crate::storage::delete_fts(&self.engine.conn, assertion)?;
                }
                affected = self.engine.conn.execute(
                    "UPDATE assertions SET status = 'retracted', superseded_at = ?1
                     WHERE claim_id = ?2 AND status IN ('active','stale')",
                    params![now, args.id],
                )?;
                affected_claims.insert(args.id.clone());
            }
            "assertion" => {
                let claim: Option<String> = self
                    .engine
                    .conn
                    .query_row(
                        "SELECT claim_id FROM assertions WHERE id = ?1",
                        [&args.id],
                        |row| row.get(0),
                    )
                    .optional()?;
                let Some(claim) = claim else {
                    return Err(MemoryError::NotFound(format!(
                        "assertion {} does not exist",
                        args.id
                    )));
                };
                crate::storage::delete_fts(&self.engine.conn, &args.id)?;
                affected = self.engine.conn.execute(
                    "UPDATE assertions SET status = 'retracted', superseded_at = ?1
                     WHERE id = ?2 AND status IN ('active','stale')",
                    params![now, args.id],
                )?;
                affected_claims.insert(claim);
            }
            "document" => {
                let exists: Option<i64> = self
                    .engine
                    .conn
                    .query_row("SELECT 1 FROM documents WHERE id = ?1", [&args.id], |row| {
                        row.get(0)
                    })
                    .optional()?;
                if exists.is_none() {
                    return Err(MemoryError::NotFound(format!(
                        "document {} does not exist",
                        args.id
                    )));
                }
                let claims: Vec<String> = self
                    .engine
                    .conn
                    .prepare("SELECT claim_id FROM assertions WHERE document_id = ?1 AND status IN ('active','stale')")?
                    .query_map([&args.id], |row| row.get(0))?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                for claim in &claims {
                    affected_claims.insert(claim.clone());
                }
                affected = self.engine.conn.execute(
                    "UPDATE assertions SET status = 'retracted', superseded_at = ?1
                     WHERE document_id = ?2 AND status IN ('active','stale')",
                    params![now, args.id],
                )?;
                let assertion_ids: Vec<String> = self
                    .engine
                    .conn
                    .prepare("SELECT id FROM assertions WHERE document_id = ?1")?
                    .query_map([&args.id], |row| row.get(0))?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                for assertion in assertion_ids {
                    crate::storage::delete_fts(&self.engine.conn, &assertion)?;
                }
                self.engine.conn.execute(
                    "UPDATE evidence SET status = 'historical'
                     WHERE document_id = ?1 AND status = 'valid'",
                    [&args.id],
                )?;
                self.engine.conn.execute(
                    "UPDATE documents SET status = 'deleted', deleted_at = ?1 WHERE id = ?2",
                    params![now, args.id],
                )?;
                self.engine.conn.execute(
                    "UPDATE document_paths SET to_at = ?1 WHERE document_id = ?2 AND to_at IS NULL",
                    params![now, args.id],
                )?;
            }
            other => {
                return Err(MemoryError::Invalid(format!(
                    "scope must be claim, assertion or document, got {other:?}"
                )));
            }
        }
        for claim in &affected_claims {
            evidence::invalidate_summaries(&self.engine, claim)?;
        }
        contradiction::recompute(&mut self.engine)?;
        consolidation::rebuild_summaries(&mut self.engine)?;
        self.engine.log_event(
            "forget",
            json!({"scope": scope, "id": args.id, "reason": reason, "retracted": affected}),
        )?;
        Ok(json!({
            "scope": scope,
            "id": args.id,
            "retracted_assertions": affected,
            "affected_claims": affected_claims.len(),
        }))
    }

    fn entity(&self, args: MemoryEntityArgs) -> Result<Value> {
        let normalized = normalize(&args.name);
        let entity: Option<(String, String, String, Option<String>)> = self
            .engine
            .conn
            .query_row(
                "SELECT e.id, e.canonical, e.normalized, e.kind FROM entity_aliases a
                 JOIN entities e ON e.id = a.entity_id WHERE a.alias_normalized = ?1",
                [&normalized],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let Some((id, canonical, normalized, kind)) = entity else {
            return Err(MemoryError::NotFound(format!(
                "entity {:?} does not exist in the index",
                args.name
            )));
        };
        let aliases: Vec<String> = self
            .engine
            .conn
            .prepare("SELECT alias_normalized FROM entity_aliases WHERE entity_id = ?1 ORDER BY alias_normalized")?
            .query_map([&id], |row| row.get(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let outcome = retrieval::search(
            &self.engine,
            &SearchParams {
                query: String::new(),
                limit: args.limit.unwrap_or(50) as usize,
                entity: Some(canonical.clone()),
                ..SearchParams::default()
            },
        )?;
        Ok(json!({
            "entity": { "id": id, "canonical": canonical, "normalized": normalized, "kind": kind },
            "aliases": aliases,
            "claims": outcome.hits,
            "total": outcome.hits.len(),
        }))
    }

    fn relations(&self, args: MemoryRelationsArgs) -> Result<Value> {
        let start = self.entity_id(&args.entity)?;
        let Some(start) = start else {
            return Err(MemoryError::NotFound(format!(
                "entity {:?} does not exist in the index",
                args.entity
            )));
        };
        let depth = args.depth.unwrap_or(1).clamp(1, 3) as usize;
        let limit = args.limit.unwrap_or(50).clamp(1, 200) as usize;
        let mut visited = HashSet::new();
        visited.insert(start.clone());
        let mut frontier = vec![start.clone()];
        let mut edges: Vec<Value> = Vec::new();
        'outer: for _ in 0..depth {
            let mut next = Vec::new();
            for entity in &frontier {
                for direction in ["outgoing", "incoming"] {
                    let rows = self.edge_rows(entity, direction, limit)?;
                    for (other_id, other_name, value) in rows {
                        if edges.len() >= limit {
                            break 'outer;
                        }
                        if visited.insert(other_id.clone()) {
                            next.push(other_id.clone());
                        }
                        edges.push(json!({
                            "direction": direction,
                            "entity_id": other_id,
                            "entity": other_name,
                            "edge": value,
                        }));
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        Ok(json!({
            "entity": args.entity,
            "depth": depth,
            "edges": edges,
            "truncated": edges.len() >= limit,
        }))
    }

    fn entity_id(&self, name: &str) -> Result<Option<String>> {
        let normalized = normalize(name);
        Ok(self
            .engine
            .conn
            .query_row(
                "SELECT entity_id FROM entity_aliases WHERE alias_normalized = ?1",
                [&normalized],
                |row| row.get(0),
            )
            .optional()?)
    }

    fn edge_rows(
        &self,
        entity_id: &str,
        direction: &str,
        limit: usize,
    ) -> Result<Vec<(String, String, Value)>> {
        let sql = if direction == "outgoing" {
            "SELECT oe.id, oe.canonical, c.predicate, c.id, a.id,
                    ev.document_id, d.path, ev.heading_path, ev.excerpt, ev.excerpt_hash,
                    ev.start_line, ev.end_line, ev.status
             FROM claims c
             JOIN entities oe ON oe.id = c.object_entity_id
             JOIN assertions a ON a.claim_id = c.id AND a.status = 'active'
             JOIN evidence ev ON ev.id = a.evidence_id AND ev.status = 'valid'
             JOIN documents d ON d.id = a.document_id
             WHERE c.subject_id = ?1 ORDER BY c.id, a.id LIMIT ?2"
        } else {
            "SELECT se.id, se.canonical, c.predicate, c.id, a.id,
                    ev.document_id, d.path, ev.heading_path, ev.excerpt, ev.excerpt_hash,
                    ev.start_line, ev.end_line, ev.status
             FROM claims c
             JOIN entities se ON se.id = c.subject_id
             JOIN assertions a ON a.claim_id = c.id AND a.status = 'active'
             JOIN evidence ev ON ev.id = a.evidence_id AND ev.status = 'valid'
             JOIN documents d ON d.id = a.document_id
             WHERE c.object_entity_id = ?1 ORDER BY c.id, a.id LIMIT ?2"
        };
        let mut stmt = self.engine.conn.prepare(sql)?;
        let rows = stmt
            .query_map(params![entity_id, limit as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    json!({
                        "predicate": row.get::<_, String>(2)?,
                        "claim_id": row.get::<_, String>(3)?,
                        "assertion_id": row.get::<_, String>(4)?,
                        "evidence": {
                            "document_id": row.get::<_, String>(5)?,
                            "path": row.get::<_, String>(6)?,
                            "heading_path": row.get::<_, String>(7)?,
                            "excerpt": row.get::<_, String>(8)?,
                            "excerpt_hash": row.get::<_, String>(9)?,
                            "start_line": row.get::<_, i64>(10)?,
                            "end_line": row.get::<_, i64>(11)?,
                            "status": row.get::<_, String>(12)?,
                        }
                    }),
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    fn evidence(&self, args: MemoryEvidenceArgs) -> Result<Value> {
        let claim: Option<(String, String, String, i64, String)> = self
            .engine
            .conn
            .query_row(
                "SELECT se.canonical, c.predicate, COALESCE(oe.canonical, c.object_literal, ''),
                        c.polarity, c.qualifiers_json
                 FROM claims c JOIN entities se ON se.id = c.subject_id
                 LEFT JOIN entities oe ON oe.id = c.object_entity_id
                 WHERE c.id = ?1",
                [&args.claim_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()?;
        let Some((subject, predicate, object, polarity, qualifiers)) = claim else {
            return Err(MemoryError::NotFound(format!(
                "claim {} does not exist",
                args.claim_id
            )));
        };
        let include_history = args.include_historical.unwrap_or(true);
        let assertions = self.assertions_for_claim(&args.claim_id, include_history)?;
        Ok(json!({
            "claim": {
                "claim_id": args.claim_id,
                "subject": subject,
                "predicate": predicate,
                "object": object,
                "polarity": polarity,
                "qualifiers": serde_json::from_str::<BTreeMap<String,String>>(&qualifiers).unwrap_or_default(),
            },
            "assertions": assertions,
        }))
    }

    fn contradictions(&self, args: MemoryContradictionsArgs) -> Result<Value> {
        let status = args.status.unwrap_or_else(|| "open".into());
        let limit = args.limit.unwrap_or(100).clamp(1, 500) as i64;
        let (sql, param) = if status == "all" {
            (
                "SELECT id, claim_a, assertion_a, claim_b, assertion_b, kind, status, reason, winner_assertion_id FROM contradictions ORDER BY id LIMIT ?1",
                None,
            )
        } else {
            (
                "SELECT id, claim_a, assertion_a, claim_b, assertion_b, kind, status, reason, winner_assertion_id FROM contradictions WHERE status = ?1 ORDER BY id LIMIT ?2",
                Some(status.clone()),
            )
        };
        let mut stmt = self.engine.conn.prepare(sql)?;
        let rows = if let Some(status) = param {
            stmt.query_map(params![status, limit], contradiction_row)?
                .collect::<std::result::Result<Vec<_>, _>>()?
        } else {
            stmt.query_map([limit], contradiction_row)?
                .collect::<std::result::Result<Vec<_>, _>>()?
        };
        let mut items = Vec::new();
        for row in rows {
            let a = retrieval::load_view(
                &self.engine,
                row["claim_a"].as_str().unwrap_or(""),
                row["assertion_a"].as_str().unwrap_or(""),
            )?;
            let b = retrieval::load_view(
                &self.engine,
                row["claim_b"].as_str().unwrap_or(""),
                row["assertion_b"].as_str().unwrap_or(""),
            )?;
            items.push(json!({"contradiction": row, "a": a, "b": b}));
        }
        Ok(json!({"items": items, "count": items.len(), "status": status}))
    }

    fn status(&self) -> Result<Value> {
        self.status_value()
    }

    fn status_value(&self) -> Result<Value> {
        let count = |sql: &str| -> Result<i64> {
            Ok(self.engine.conn.query_row(sql, [], |row| row.get(0))?)
        };
        let last_ingest_at: Option<String> = self
            .engine
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'last_ingest_at'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let report = StatusReport {
            protocol_version: PROTOCOL_VERSION,
            schema_version: SCHEMA_VERSION,
            fts5: self.engine.fts5_available(),
            documents: count("SELECT COUNT(*) FROM documents WHERE status = 'active'")?,
            claims: count("SELECT COUNT(*) FROM claims")?,
            active_assertions: count("SELECT COUNT(*) FROM assertions WHERE status = 'active'")?,
            superseded_assertions: count(
                "SELECT COUNT(*) FROM assertions WHERE status = 'superseded'",
            )?,
            stale_evidence: count("SELECT COUNT(*) FROM evidence WHERE status = 'stale'")?,
            stale_summaries: count("SELECT COUNT(*) FROM summaries WHERE status = 'stale'")?,
            open_contradictions: count(
                "SELECT COUNT(*) FROM contradictions WHERE status = 'open'",
            )?,
            unresolved_contradictions: count(
                "SELECT COUNT(*) FROM contradictions WHERE status IN ('open','uncertain')",
            )?,
            database_bytes: self.engine.db_bytes(),
            last_ingest_at,
            logical_hash: self.engine.logical_hash()?,
        };
        Ok(serde_json::to_value(report)?)
    }

    fn assertions_for_claim(&self, claim_id: &str, include_history: bool) -> Result<Vec<Value>> {
        let sql = if include_history {
            "SELECT a.id, a.status, a.method, a.authority, a.valid_from, a.valid_until,
                    a.observed_at, a.recorded_at, a.superseded_at, a.source_kind,
                    ev.document_id, d.path, ev.heading_path, ev.excerpt, ev.excerpt_hash,
                    ev.start_line, ev.end_line, ev.status
             FROM assertions a
             JOIN evidence ev ON ev.id = a.evidence_id
             JOIN documents d ON d.id = a.document_id
             WHERE a.claim_id = ?1 ORDER BY a.recorded_at, a.id LIMIT 1000"
        } else {
            "SELECT a.id, a.status, a.method, a.authority, a.valid_from, a.valid_until,
                    a.observed_at, a.recorded_at, a.superseded_at, a.source_kind,
                    ev.document_id, d.path, ev.heading_path, ev.excerpt, ev.excerpt_hash,
                    ev.start_line, ev.end_line, ev.status
             FROM assertions a
             JOIN evidence ev ON ev.id = a.evidence_id
             JOIN documents d ON d.id = a.document_id
             WHERE a.claim_id = ?1 AND a.status = 'active' ORDER BY a.recorded_at, a.id LIMIT 1000"
        };
        let mut stmt = self.engine.conn.prepare(sql)?;
        let rows = stmt
            .query_map([claim_id], |row| {
                Ok(json!({
                    "assertion_id": row.get::<_, String>(0)?,
                    "status": row.get::<_, String>(1)?,
                    "method": row.get::<_, String>(2)?,
                    "authority": row.get::<_, i64>(3)?,
                    "valid_from": row.get::<_, Option<String>>(4)?,
                    "valid_until": row.get::<_, Option<String>>(5)?,
                    "observed_at": row.get::<_, Option<String>>(6)?,
                    "recorded_at": row.get::<_, String>(7)?,
                    "superseded_at": row.get::<_, Option<String>>(8)?,
                    "source_kind": row.get::<_, String>(9)?,
                    "evidence": {
                        "document_id": row.get::<_, String>(10)?,
                        "path": row.get::<_, String>(11)?,
                        "heading_path": row.get::<_, String>(12)?,
                        "excerpt": row.get::<_, String>(13)?,
                        "excerpt_hash": row.get::<_, String>(14)?,
                        "start_line": row.get::<_, i64>(15)?,
                        "end_line": row.get::<_, i64>(16)?,
                        "status": row.get::<_, String>(17)?,
                    }
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    fn inspect(&self, args: MemoryInspectArgs) -> Result<Value> {
        let row: Option<(String, String, String, String, i64, String, String)> = self
            .engine
            .conn
            .query_row(
                "SELECT se.canonical, c.predicate, COALESCE(oe.canonical, c.object_literal, ''),
                        c.qualifiers_json, c.polarity, c.created_at, c.claim_key
                 FROM claims c JOIN entities se ON se.id = c.subject_id
                 LEFT JOIN entities oe ON oe.id = c.object_entity_id
                 WHERE c.id = ?1",
                [&args.claim_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                    ))
                },
            )
            .optional()?;
        let Some((subject, predicate, object, qualifiers, polarity, created_at, claim_key)) = row
        else {
            return Err(MemoryError::NotFound(format!(
                "claim {} does not exist",
                args.claim_id
            )));
        };
        let assertions =
            self.assertions_for_claim(&args.claim_id, args.include_history.unwrap_or(true))?;
        let events = self.events_for_claim(
            &args.claim_id,
            args.event_limit.unwrap_or(20).clamp(1, 100) as i64,
        )?;
        Ok(json!({
            "claim": {
                "claim_id": args.claim_id,
                "claim_key": claim_key,
                "subject": subject,
                "predicate": predicate,
                "object": object,
                "polarity": polarity,
                "qualifiers": serde_json::from_str::<BTreeMap<String, String>>(&qualifiers).unwrap_or_default(),
                "created_at": created_at,
            },
            "assertions": assertions,
            "contradictions": self.contradictions_for_claim(&args.claim_id)?,
            "revisions": self.revisions_for_claim(&args.claim_id)?,
            "summaries": self.summaries_for_claim(&args.claim_id)?,
            "events": events,
        }))
    }

    fn compare(&self, args: MemoryCompareArgs) -> Result<Value> {
        let a = self.claim_row(&args.claim_a)?;
        let b = self.claim_row(&args.claim_b)?;
        let same_subject = normalize(&a.subject) == normalize(&b.subject);
        let same_predicate = a.predicate == b.predicate;
        let same_object = normalize(&a.object) == normalize(&b.object);
        let same_qualifiers = a.qualifiers == b.qualifiers;
        let same_polarity = a.polarity == b.polarity;
        let identical = args.claim_a == args.claim_b
            || (same_subject && same_predicate && same_object && same_qualifiers && same_polarity);
        let temporal_overlap = self.temporal_overlap_between(&args.claim_a, &args.claim_b)?;
        let contradiction = self.claim_contradiction(&args.claim_a, &args.claim_b)?;
        let functional = self.predicate_is_functional(&a.predicate)?;
        let verdict = if identical {
            "identical"
        } else if contradiction.is_some() {
            "contradiction"
        } else if same_subject && same_predicate && same_polarity && functional && temporal_overlap
        {
            "potential_conflict"
        } else if same_subject && same_predicate && same_polarity && !temporal_overlap {
            "succession"
        } else if same_subject && same_predicate {
            "compatible"
        } else {
            "distinct"
        };
        let a_counts = self.assertion_counts(&args.claim_a)?;
        let b_counts = self.assertion_counts(&args.claim_b)?;
        Ok(json!({
            "a": {
                "claim_id": args.claim_a,
                "subject": a.subject,
                "predicate": a.predicate,
                "object": a.object,
                "polarity": a.polarity,
                "qualifiers": a.qualifiers,
                "active_assertions": a_counts.0,
                "assertions": a_counts.1,
            },
            "b": {
                "claim_id": args.claim_b,
                "subject": b.subject,
                "predicate": b.predicate,
                "object": b.object,
                "polarity": b.polarity,
                "qualifiers": b.qualifiers,
                "active_assertions": b_counts.0,
                "assertions": b_counts.1,
            },
            "comparison": {
                "same_subject": same_subject,
                "same_predicate": same_predicate,
                "same_object": same_object,
                "same_qualifiers": same_qualifiers,
                "same_polarity": same_polarity,
                "temporal_overlap": temporal_overlap,
                "predicate_functional": functional,
                "verdict": verdict,
            },
            "contradiction": contradiction,
        }))
    }

    fn validate_claims(&self, args: MemoryValidateArgs) -> Result<Value> {
        let mut ids: Vec<String> = args.claim_ids.clone().unwrap_or_default();
        if ids.len() > 100 {
            return Err(MemoryError::Invalid("at most 100 claim ids".into()));
        }
        if let Some(query) = args
            .query
            .as_deref()
            .map(str::trim)
            .filter(|query| !query.is_empty())
        {
            let outcome = retrieval::search(
                &self.engine,
                &SearchParams {
                    query: query.to_string(),
                    limit: args.limit.unwrap_or(50).clamp(1, 50) as usize,
                    ..SearchParams::default()
                },
            )?;
            for hit in outcome.hits {
                ids.push(hit.claim.claim_id);
            }
        }
        ids.sort();
        ids.dedup();
        if ids.is_empty() {
            return Err(MemoryError::Invalid(
                "claim_ids or query is required".into(),
            ));
        }
        let mut items = Vec::new();
        let mut failing = 0usize;
        for id in &ids {
            let item = self.validate_claim(id)?;
            if !item["ok"].as_bool().unwrap_or(false) {
                failing += 1;
            }
            items.push(item);
        }
        Ok(json!({
            "items": items,
            "count": ids.len(),
            "failing": failing,
            "ok": failing == 0,
        }))
    }

    fn validate_claim(&self, claim_id: &str) -> Result<Value> {
        let exists: Option<i64> = self
            .engine
            .conn
            .query_row("SELECT 1 FROM claims WHERE id = ?1", [claim_id], |row| {
                row.get(0)
            })
            .optional()?;
        if exists.is_none() {
            return Ok(json!({"claim_id": claim_id, "ok": false, "issues": ["unknown claim"]}));
        }
        let (active, total, with_valid_evidence, without_valid_evidence, stale_summaries, open_conflicts) =
            self.engine.conn.query_row(
                "SELECT
                   (SELECT COUNT(*) FROM assertions WHERE claim_id = ?1 AND status = 'active'),
                   (SELECT COUNT(*) FROM assertions WHERE claim_id = ?1),
                   (SELECT COUNT(*) FROM assertions a JOIN evidence e ON e.id = a.evidence_id
                     WHERE a.claim_id = ?1 AND a.status = 'active' AND e.status = 'valid'),
                   (SELECT COUNT(*) FROM assertions a JOIN evidence e ON e.id = a.evidence_id
                     WHERE a.claim_id = ?1 AND a.status = 'active' AND e.status != 'valid'),
                   (SELECT COUNT(*) FROM summaries s JOIN summary_dependencies d ON d.summary_id = s.id
                     WHERE d.claim_id = ?1 AND s.status = 'stale'),
                   (SELECT COUNT(*) FROM contradictions
                     WHERE (claim_a = ?1 OR claim_b = ?1) AND status IN ('open','uncertain'))",
                [claim_id],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, i64>(4)?,
                        row.get::<_, i64>(5)?,
                    ))
                },
            )?;
        let mut issues = Vec::new();
        if active == 0 {
            issues.push("no active assertion".to_string());
        }
        if without_valid_evidence > 0 {
            issues.push(format!(
                "{without_valid_evidence} active assertion(s) lack valid evidence"
            ));
        }
        if stale_summaries > 0 {
            issues.push(format!(
                "{stale_summaries} dependent summary(ies) are stale"
            ));
        }
        if open_conflicts > 0 {
            issues.push(format!("{open_conflicts} open contradiction(s)"));
        }
        Ok(json!({
            "claim_id": claim_id,
            "ok": issues.is_empty(),
            "active_assertions": active,
            "assertions": total,
            "active_with_valid_evidence": with_valid_evidence,
            "stale_summaries": stale_summaries,
            "open_contradictions": open_conflicts,
            "issues": issues,
        }))
    }

    fn graph_neighbors(&self, args: MemoryGraphNeighborsArgs) -> Result<Value> {
        let Some(entity_id) = self.entity_id(&args.entity)? else {
            return Err(MemoryError::NotFound(format!(
                "entity {:?} does not exist in the index",
                args.entity
            )));
        };
        let direction = args.direction.unwrap_or_else(|| "both".into());
        if !matches!(direction.as_str(), "both" | "outgoing" | "incoming") {
            return Err(MemoryError::Invalid(
                "direction must be both, outgoing or incoming".into(),
            ));
        }
        let limit = args.limit.unwrap_or(50).clamp(1, 200) as usize;
        let directions: &[&str] = match direction.as_str() {
            "outgoing" => &["outgoing"],
            "incoming" => &["incoming"],
            _ => &["outgoing", "incoming"],
        };
        let mut edges = Vec::new();
        let mut truncated = false;
        'outer: for dir in directions {
            for (other_id, other_name, value) in self.edge_rows(&entity_id, dir, limit)? {
                if edges.len() >= limit {
                    truncated = true;
                    break 'outer;
                }
                edges.push(json!({
                    "direction": dir,
                    "entity_id": other_id,
                    "entity": other_name,
                    "edge": value,
                }));
            }
        }
        Ok(json!({
            "entity": args.entity,
            "entity_id": entity_id,
            "direction": direction,
            "edges": edges,
            "count": edges.len(),
            "truncated": truncated,
        }))
    }

    fn graph_path(&self, args: MemoryGraphPathArgs) -> Result<Value> {
        let Some(start) = self.entity_id(&args.from)? else {
            return Err(MemoryError::NotFound(format!(
                "entity {:?} does not exist in the index",
                args.from
            )));
        };
        let Some(goal) = self.entity_id(&args.to)? else {
            return Err(MemoryError::NotFound(format!(
                "entity {:?} does not exist in the index",
                args.to
            )));
        };
        let max_depth = args.max_depth.unwrap_or(3).clamp(1, 6) as usize;
        let limit = args.limit.unwrap_or(200).clamp(1, 500) as usize;
        if start == goal {
            return Ok(json!({
                "from": args.from,
                "to": args.to,
                "found": true,
                "hops": 0,
                "path": [],
                "visited": 1,
                "truncated": false,
            }));
        }
        let mut visited: HashSet<String> = HashSet::new();
        visited.insert(start.clone());
        let mut parents: BTreeMap<String, (String, Value)> = BTreeMap::new();
        let mut frontier = vec![start.clone()];
        let mut found = false;
        let mut truncated = false;
        'outer: for _ in 0..max_depth {
            let mut next = Vec::new();
            for node in &frontier {
                let mut rows = self.edge_rows(node, "outgoing", limit)?;
                rows.extend(self.edge_rows(node, "incoming", limit)?);
                for (other_id, other_name, edge) in rows {
                    if !visited.insert(other_id.clone()) {
                        continue;
                    }
                    parents.insert(
                        other_id.clone(),
                        (node.clone(), json!({"entity": other_name, "edge": edge})),
                    );
                    if other_id == goal {
                        found = true;
                        break 'outer;
                    }
                    if visited.len() >= limit {
                        truncated = true;
                        break 'outer;
                    }
                    next.push(other_id);
                }
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        let mut steps = Vec::new();
        if found {
            let mut current = goal.clone();
            while let Some((parent, edge)) = parents.get(&current) {
                steps.push(json!({"from": parent, "to": current, "edge": edge}));
                current = parent.clone();
                if current == start {
                    break;
                }
            }
            steps.reverse();
        }
        Ok(json!({
            "from": args.from,
            "to": args.to,
            "found": found,
            "hops": steps.len(),
            "path": steps,
            "visited": visited.len(),
            "truncated": truncated,
        }))
    }

    fn graph_explore(&self, args: MemoryGraphExploreArgs) -> Result<Value> {
        let Some(start) = self.entity_id(&args.entity)? else {
            return Err(MemoryError::NotFound(format!(
                "entity {:?} does not exist in the index",
                args.entity
            )));
        };
        let depth = args.depth.unwrap_or(2).clamp(1, 3) as usize;
        let node_limit = args.node_limit.unwrap_or(50).clamp(1, 200) as usize;
        let edge_limit = node_limit.saturating_mul(8);
        let mut visited: BTreeMap<String, (String, usize)> = BTreeMap::new();
        visited.insert(start.clone(), (args.entity.clone(), 0));
        let mut edges = Vec::new();
        let mut frontier = vec![start.clone()];
        let mut truncated = false;
        'outer: for level in 1..=depth {
            let mut next = Vec::new();
            for node in &frontier {
                let mut rows = self.edge_rows(node, "outgoing", node_limit)?;
                rows.extend(self.edge_rows(node, "incoming", node_limit)?);
                for (other_id, other_name, edge) in rows {
                    if edges.len() >= edge_limit {
                        truncated = true;
                        break 'outer;
                    }
                    edges.push(json!({
                        "from": node,
                        "to": other_id,
                        "entity": other_name,
                        "depth": level,
                        "edge": edge,
                    }));
                    if !visited.contains_key(&other_id) {
                        if visited.len() >= node_limit {
                            truncated = true;
                            break 'outer;
                        }
                        visited.insert(other_id.clone(), (other_name, level));
                        next.push(other_id);
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        let nodes: Vec<Value> = visited
            .iter()
            .map(|(id, (name, distance))| {
                json!({"entity_id": id, "entity": name, "distance": distance})
            })
            .collect();
        Ok(json!({
            "entity": args.entity,
            "depth": depth,
            "nodes": nodes,
            "edges": edges,
            "truncated": truncated,
        }))
    }

    fn impact(&self, args: MemoryImpactArgs) -> Result<Value> {
        let scope = args.scope.trim().to_ascii_lowercase();
        let limit = args.limit.unwrap_or(50).clamp(1, 200) as i64;
        match scope.as_str() {
            "claim" => {
                let exists: Option<i64> = self
                    .engine
                    .conn
                    .query_row("SELECT 1 FROM claims WHERE id = ?1", [&args.id], |row| {
                        row.get(0)
                    })
                    .optional()?;
                if exists.is_none() {
                    return Err(MemoryError::NotFound(format!(
                        "claim {} does not exist",
                        args.id
                    )));
                }
                let related: Vec<String> = self
                    .engine
                    .conn
                    .prepare(
                        "SELECT DISTINCT c.id FROM claims c
                         WHERE c.id != ?1
                           AND (c.subject_id = (SELECT subject_id FROM claims WHERE id = ?1)
                                OR c.object_entity_id = (SELECT object_entity_id FROM claims WHERE id = ?1))
                         ORDER BY c.id LIMIT ?2",
                    )?
                    .query_map(params![args.id, limit], |row| row.get(0))?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                let contradictions = self.contradictions_for_claim(&args.id)?;
                let revisions = self.revisions_for_claim(&args.id)?;
                let summaries = self.summaries_for_claim(&args.id)?;
                let counts = json!({
                    "contradictions": contradictions.len(),
                    "revisions": revisions.len(),
                    "summaries": summaries.len(),
                    "related_claims": related.len(),
                });
                Ok(json!({
                    "scope": "claim",
                    "id": args.id,
                    "contradictions": contradictions,
                    "revisions": revisions,
                    "summaries": summaries,
                    "related_claims": related,
                    "counts": counts,
                }))
            }
            "entity" => {
                let Some(entity_id) = self.entity_id(&args.id)? else {
                    return Err(MemoryError::NotFound(format!(
                        "entity {:?} does not exist in the index",
                        args.id
                    )));
                };
                let claims: Vec<String> = self
                    .engine
                    .conn
                    .prepare(
                        "SELECT DISTINCT c.id FROM claims c
                         WHERE c.subject_id = ?1 OR c.object_entity_id = ?1
                         ORDER BY c.id LIMIT ?2",
                    )?
                    .query_map(params![&entity_id, limit], |row| row.get(0))?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                let mut edges = self.edge_rows(&entity_id, "outgoing", limit as usize)?;
                edges.extend(self.edge_rows(&entity_id, "incoming", limit as usize)?);
                let edge_values: Vec<Value> = edges
                    .into_iter()
                    .map(|(other_id, other_name, value)| {
                        json!({"entity_id": other_id, "entity": other_name, "edge": value})
                    })
                    .collect();
                let counts = json!({"claims": claims.len(), "edges": edge_values.len()});
                Ok(json!({
                    "scope": "entity",
                    "id": args.id,
                    "entity_id": entity_id,
                    "claims": claims,
                    "edges": edge_values,
                    "counts": counts,
                }))
            }
            "document" => {
                let document: Option<String> = self
                    .engine
                    .conn
                    .query_row(
                        "SELECT id FROM documents WHERE id = ?1 OR path = ?1",
                        [&args.id],
                        |row| row.get(0),
                    )
                    .optional()?;
                let Some(document_id) = document else {
                    return Err(MemoryError::NotFound(format!(
                        "document {} does not exist",
                        args.id
                    )));
                };
                let claims: Vec<String> = self
                    .engine
                    .conn
                    .prepare(
                        "SELECT DISTINCT claim_id FROM assertions WHERE document_id = ?1
                         ORDER BY claim_id LIMIT ?2",
                    )?
                    .query_map(params![&document_id, limit], |row| row.get(0))?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                let summaries: Vec<Value> = self
                    .engine
                    .conn
                    .prepare(
                        "SELECT DISTINCT s.id, s.level, s.scope_kind, s.status
                         FROM summaries s JOIN summary_dependencies d ON d.summary_id = s.id
                         WHERE d.claim_id IN (SELECT claim_id FROM assertions WHERE document_id = ?1)
                         ORDER BY s.id LIMIT ?2",
                    )?
                    .query_map(params![&document_id, limit], |row| {
                        Ok(json!({
                            "summary_id": row.get::<_, String>(0)?,
                            "level": row.get::<_, i64>(1)?,
                            "scope_kind": row.get::<_, String>(2)?,
                            "status": row.get::<_, String>(3)?,
                        }))
                    })?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                let (assertions, evidence_count, stale_evidence): (i64, i64, i64) = self
                    .engine
                    .conn
                    .query_row(
                        "SELECT
                           (SELECT COUNT(*) FROM assertions WHERE document_id = ?1),
                           (SELECT COUNT(*) FROM evidence WHERE document_id = ?1),
                           (SELECT COUNT(*) FROM evidence WHERE document_id = ?1 AND status = 'stale')",
                        [&document_id],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )?;
                let counts = json!({
                    "claims": claims.len(),
                    "summaries": summaries.len(),
                    "assertions": assertions,
                    "evidence": evidence_count,
                    "stale_evidence": stale_evidence,
                });
                Ok(json!({
                    "scope": "document",
                    "id": args.id,
                    "document_id": document_id,
                    "claims": claims,
                    "summaries": summaries,
                    "counts": counts,
                }))
            }
            other => Err(MemoryError::Invalid(format!(
                "scope must be claim, entity or document, got {other:?}"
            ))),
        }
    }

    fn claim_row(&self, claim_id: &str) -> Result<ClaimRow> {
        let row: Option<(String, String, String, String, i64)> = self
            .engine
            .conn
            .query_row(
                "SELECT se.canonical, c.predicate, COALESCE(oe.canonical, c.object_literal, ''),
                        c.qualifiers_json, c.polarity
                 FROM claims c JOIN entities se ON se.id = c.subject_id
                 LEFT JOIN entities oe ON oe.id = c.object_entity_id
                 WHERE c.id = ?1",
                [claim_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()?;
        let Some((subject, predicate, object, qualifiers, polarity)) = row else {
            return Err(MemoryError::NotFound(format!(
                "claim {claim_id} does not exist"
            )));
        };
        Ok(ClaimRow {
            subject,
            predicate,
            object,
            qualifiers: serde_json::from_str(&qualifiers).unwrap_or_default(),
            polarity,
        })
    }

    fn assertion_counts(&self, claim_id: &str) -> Result<(i64, i64)> {
        Ok(self.engine.conn.query_row(
            "SELECT
               (SELECT COUNT(*) FROM assertions WHERE claim_id = ?1 AND status = 'active'),
               (SELECT COUNT(*) FROM assertions WHERE claim_id = ?1)",
            [claim_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    }

    fn claim_contradiction(&self, a: &str, b: &str) -> Result<Option<Value>> {
        Ok(self
            .engine
            .conn
            .query_row(
                "SELECT id, claim_a, assertion_a, claim_b, assertion_b, kind, status, reason,
                        winner_assertion_id
                 FROM contradictions
                 WHERE (claim_a = ?1 AND claim_b = ?2) OR (claim_a = ?2 AND claim_b = ?1)
                 ORDER BY id LIMIT 1",
                [a, b],
                contradiction_row,
            )
            .optional()?)
    }

    fn temporal_overlap_between(&self, a: &str, b: &str) -> Result<bool> {
        let intervals = |claim_id: &str| -> Result<Vec<(Option<String>, Option<String>)>> {
            let mut stmt = self.engine.conn.prepare(
                "SELECT valid_from, valid_until FROM assertions
                 WHERE claim_id = ?1 AND status IN ('active','stale')",
            )?;
            let rows = stmt
                .query_map([claim_id], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        };
        let a_rows = intervals(a)?;
        let b_rows = intervals(b)?;
        Ok(a_rows.iter().any(|(a_from, a_until)| {
            b_rows.iter().any(|(b_from, b_until)| {
                time::overlap(
                    a_from.as_deref(),
                    a_until.as_deref(),
                    b_from.as_deref(),
                    b_until.as_deref(),
                ) == time::Overlap::Yes
            })
        }))
    }

    fn predicate_is_functional(&self, predicate: &str) -> Result<bool> {
        let functional: Option<i64> = self
            .engine
            .conn
            .query_row(
                "SELECT functional FROM predicates WHERE name = ?1",
                [predicate],
                |row| row.get(0),
            )
            .optional()?;
        Ok(functional.unwrap_or(0) != 0)
    }

    fn contradictions_for_claim(&self, claim_id: &str) -> Result<Vec<Value>> {
        let mut stmt = self.engine.conn.prepare(
            "SELECT id, claim_a, assertion_a, claim_b, assertion_b, kind, status, reason,
                    winner_assertion_id
             FROM contradictions
             WHERE claim_a = ?1 OR claim_b = ?1
             ORDER BY id LIMIT 50",
        )?;
        let rows = stmt
            .query_map([claim_id], contradiction_row)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    fn revisions_for_claim(&self, claim_id: &str) -> Result<Vec<Value>> {
        let mut stmt = self.engine.conn.prepare(
            "SELECT winner_claim_id, loser_claim_id, at, reason FROM belief_revisions
             WHERE winner_claim_id = ?1 OR loser_claim_id = ?1
             ORDER BY at, winner_claim_id, loser_claim_id LIMIT 50",
        )?;
        let rows = stmt
            .query_map([claim_id], |row| {
                let winner: String = row.get(0)?;
                let loser: String = row.get(1)?;
                Ok(json!({
                    "winner_claim_id": winner,
                    "loser_claim_id": loser,
                    "role": if winner == claim_id { "winner" } else { "loser" },
                    "at": row.get::<_, String>(2)?,
                    "reason": row.get::<_, String>(3)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    fn summaries_for_claim(&self, claim_id: &str) -> Result<Vec<Value>> {
        let mut stmt = self.engine.conn.prepare(
            "SELECT s.id, s.level, s.scope_kind, s.scope_key, s.status, s.token_estimate, s.text
             FROM summary_dependencies d JOIN summaries s ON s.id = d.summary_id
             WHERE d.claim_id = ?1 ORDER BY s.id LIMIT 50",
        )?;
        let rows = stmt
            .query_map([claim_id], |row| {
                Ok(json!({
                    "summary_id": row.get::<_, String>(0)?,
                    "level": row.get::<_, i64>(1)?,
                    "scope_kind": row.get::<_, String>(2)?,
                    "scope_key": row.get::<_, String>(3)?,
                    "status": row.get::<_, String>(4)?,
                    "token_estimate": row.get::<_, i64>(5)?,
                    "text": row.get::<_, String>(6)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    fn events_for_claim(&self, claim_id: &str, limit: i64) -> Result<Vec<Value>> {
        let mut stmt = self.engine.conn.prepare(
            "SELECT seq, at, kind, actor, detail_json FROM events
             WHERE claim_id = ?1 ORDER BY seq DESC LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![claim_id, limit], |row| {
                Ok(json!({
                    "seq": row.get::<_, i64>(0)?,
                    "at": row.get::<_, String>(1)?,
                    "kind": row.get::<_, String>(2)?,
                    "actor": row.get::<_, String>(3)?,
                    "detail": serde_json::from_str::<Value>(&row.get::<_, String>(4)?).unwrap_or(Value::Null),
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    fn write_note(&self, claim: Value, body: &str) -> Result<(PathBuf, String)> {
        let dir = self.engine.root().join(&self.config.store_dir);
        fs::create_dir_all(&dir)?;
        let now = self.engine.now();
        let stamp: String = now
            .chars()
            .filter(|character| character.is_ascii_alphanumeric())
            .collect();
        let yaml = serde_yaml::to_string(&json!({ "vaultorium": { "claims": [claim] } }))?;
        let content = format!("---\n{yaml}---\n\n{}\n", body.trim());
        let base = format!("memory-{stamp}-{}", &hash_str(&content)[..12]);
        for counter in 0..100u32 {
            let name = if counter == 0 {
                format!("{base}.md")
            } else {
                format!("{base}-{counter}.md")
            };
            let path = dir.join(&name);
            if path.exists() {
                continue;
            }
            // Written through a temp file, fsynced, then renamed: the note is
            // authoritative Markdown, so a crash must not leave a short note
            // under its final name.
            match atomic_write_private(&path, content.as_bytes()) {
                Ok(()) => {
                    let rel = path
                        .strip_prefix(self.engine.root())
                        .unwrap_or(&path)
                        .to_string_lossy()
                        .replace('\\', "/");
                    return Ok((path, rel));
                }
                Err(error) => return Err(error),
            }
        }
        Err(MemoryError::Conflict(
            "could not create a unique memory note".into(),
        ))
    }

    fn verify_evidence(&mut self, args: MemoryVerifyEvidenceArgs) -> Result<Value> {
        let limit = args.limit.unwrap_or(200).clamp(1, 1000) as usize;
        let revalidated = evidence::revalidate(&mut self.engine)?;
        let mut conditions: Vec<&str> = Vec::new();
        let mut bindings: Vec<String> = Vec::new();
        if let Some(claim_id) = args.claim_id.as_deref() {
            conditions.push("ev.id IN (SELECT evidence_id FROM assertions WHERE claim_id = ?)");
            bindings.push(claim_id.to_string());
        }
        if let Some(document_id) = args.document_id.as_deref() {
            conditions.push("ev.document_id = ?");
            bindings.push(document_id.to_string());
        }
        let filter = if conditions.is_empty() {
            "1 = 1".to_string()
        } else {
            conditions.join(" AND ")
        };
        let total: i64 = self.engine.conn.query_row(
            &format!("SELECT COUNT(*) FROM evidence ev WHERE {filter}"),
            rusqlite::params_from_iter(bindings.iter()),
            |row| row.get(0),
        )?;
        #[allow(clippy::type_complexity)]
        let rows: Vec<(
            String,
            String,
            String,
            String,
            String,
            String,
            i64,
            i64,
            String,
            String,
        )> = {
            let mut stmt = self.engine.conn.prepare(&format!(
                "SELECT ev.id, ev.document_id, d.path, ev.heading_path, ev.excerpt, ev.excerpt_hash,
                        ev.start_line, ev.end_line, ev.status, d.content_hash
                 FROM evidence ev JOIN documents d ON d.id = ev.document_id
                 WHERE {filter}
                 ORDER BY ev.document_id, ev.start_line, ev.id
                 LIMIT {limit}"
            ))?;
            stmt.query_map(rusqlite::params_from_iter(bindings.iter()), |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                    row.get(9)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?
        };
        let mut files: BTreeMap<String, Option<(String, String, String)>> = BTreeMap::new();
        let mut status_counts: BTreeMap<String, i64> = BTreeMap::new();
        let mut items = Vec::new();
        let mut source_changed = 0i64;
        let mut excerpt_missing = 0i64;
        let mut citation_mismatch = 0i64;
        for (
            id,
            document_id,
            path,
            heading_path,
            excerpt,
            excerpt_hash,
            start_line,
            end_line,
            status,
            content_hash,
        ) in rows
        {
            *status_counts.entry(status.clone()).or_insert(0) += 1;
            let file = files.entry(document_id.clone()).or_insert_with(|| {
                crate::evidence::confined_read(self.engine.root(), &path).map(|bytes| {
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    let normalized = normalize(&text);
                    (hash_bytes(&bytes), text, normalized)
                })
            });
            let source_hash_matches = file
                .as_ref()
                .map(|(hash, _, _)| hash == &content_hash)
                .unwrap_or(false);
            let (excerpt_found, citation_lines_match) = match file.as_ref() {
                Some((_, text, normalized)) => {
                    let lines: Vec<&str> = text.lines().collect();
                    let start = (start_line.max(1) as usize).saturating_sub(1);
                    let end = (end_line.max(1) as usize).min(lines.len());
                    let joined = if start < end {
                        display(&lines[start..end].join("\n"))
                    } else {
                        String::new()
                    };
                    let wanted = display(&excerpt);
                    (
                        normalized.contains(&normalize(&excerpt)),
                        !joined.is_empty() && (joined == wanted || joined.starts_with(&wanted)),
                    )
                }
                None => (false, false),
            };
            if !source_hash_matches {
                source_changed += 1;
            }
            if !excerpt_found {
                excerpt_missing += 1;
            }
            if !citation_lines_match {
                citation_mismatch += 1;
            }
            items.push(json!({
                "evidence_id": id,
                "document_id": document_id,
                "path": path,
                "heading_path": heading_path,
                "status": status,
                "start_line": start_line,
                "end_line": end_line,
                "excerpt_hash": excerpt_hash,
                "excerpt_found": excerpt_found,
                "citation_lines_match": citation_lines_match,
                "source_hash_matches": source_hash_matches,
            }));
        }
        Ok(json!({
            "revalidated_documents": revalidated,
            "total": total,
            "returned": items.len(),
            "truncated": total as usize > items.len(),
            "status_counts": status_counts,
            "source_changed": source_changed,
            "excerpt_missing": excerpt_missing,
            "citation_mismatch": citation_mismatch,
            "items": items,
        }))
    }

    fn trace(&self, args: MemoryTraceArgs) -> Result<Value> {
        let limit = args.limit.unwrap_or(100).clamp(1, 500) as usize;
        let max_depth = args.max_depth.unwrap_or(2).clamp(1, 4) as usize;
        match (args.summary_id.as_deref(), args.claim_id.as_deref()) {
            (Some(summary_id), None) => self.trace_summary(summary_id, max_depth, limit),
            (None, Some(claim_id)) => self.trace_claim(claim_id, limit),
            _ => Err(MemoryError::Invalid(
                "provide summary_id or claim_id".into(),
            )),
        }
    }

    fn trace_summary(&self, summary_id: &str, max_depth: usize, limit: usize) -> Result<Value> {
        let Some((
            id,
            level,
            scope_kind,
            scope_key,
            parent_id,
            text,
            tokens,
            children_json,
            status,
        )) = self.summary_row(summary_id)?
        else {
            return Err(MemoryError::Invalid(format!(
                "unknown summary {summary_id}"
            )));
        };
        let mut nodes = vec![json!({
            "kind": "summary",
            "id": id,
            "level": level,
            "scope_kind": scope_kind,
            "scope_key": scope_key,
            "parent_id": parent_id,
            "status": status,
            "tokens": tokens,
            "text": truncate_chars(&text, 1200),
        })];
        let mut visited: BTreeSet<String> = BTreeSet::new();
        visited.insert(id.clone());
        let mut queue: Vec<(String, usize, String)> =
            serde_json::from_str::<Vec<String>>(&children_json)
                .unwrap_or_default()
                .into_iter()
                .map(|child| (child, 1usize, id.clone()))
                .collect();
        let mut truncated = false;
        while let Some((child_id, depth, parent)) = queue.pop() {
            if !visited.insert(child_id.clone()) {
                continue;
            }
            if nodes.len() >= limit {
                truncated = true;
                break;
            }
            let Some((cid, clevel, ckind, ckey, cparent, ctext, ctokens, cchildren, cstatus)) =
                self.summary_row(&child_id)?
            else {
                continue;
            };
            let cparent = cparent.unwrap_or(parent);
            nodes.push(json!({
                "kind": "summary",
                "id": cid,
                "level": clevel,
                "scope_kind": ckind,
                "scope_key": ckey,
                "parent_id": cparent,
                "status": cstatus,
                "tokens": ctokens,
                "text": truncate_chars(&ctext, 1200),
            }));
            if depth < max_depth {
                for grand in serde_json::from_str::<Vec<String>>(&cchildren).unwrap_or_default() {
                    queue.push((grand, depth + 1, cid.clone()));
                }
            }
        }
        let summary_ids: Vec<String> = visited.iter().cloned().collect();
        let claim_ids = self.dependent_claim_ids(&summary_ids, limit)?;
        let claims = self.claims_brief(&claim_ids)?;
        let evidence = self.evidence_for_claims(&claim_ids, 3)?;
        let counts = json!({
            "summaries": nodes.len(),
            "claims": claims.len(),
            "evidence": evidence.len(),
        });
        Ok(json!({
            "root": {"kind": "summary", "id": summary_id, "level": level},
            "nodes": nodes,
            "claims": claims,
            "evidence": evidence,
            "counts": counts,
            "truncated": truncated,
        }))
    }

    fn trace_claim(&self, claim_id: &str, limit: usize) -> Result<Value> {
        let claim: Option<(String, String, String, String, i64, String)> = self
            .engine
            .conn
            .query_row(
                "SELECT c.id, se.canonical, c.predicate, COALESCE(oe.canonical, c.object_literal, ''),
                        c.polarity, c.qualifiers_json
                 FROM claims c
                 JOIN entities se ON se.id = c.subject_id
                 LEFT JOIN entities oe ON oe.id = c.object_entity_id
                 WHERE c.id = ?1",
                [claim_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .optional()?;
        let Some((id, subject, predicate, object, polarity, qualifiers)) = claim else {
            return Err(MemoryError::Invalid(format!("unknown claim {claim_id}")));
        };
        let assertions = self.assertions_for_claim(claim_id, true)?;
        let evidence: Vec<Value> = assertions
            .iter()
            .filter_map(|assertion| assertion.get("evidence").cloned())
            .collect();
        let dependents: Vec<Value> = {
            let mut stmt = self.engine.conn.prepare(
                "SELECT s.id, s.level, s.scope_kind, s.scope_key, s.status
                 FROM summary_dependencies sd JOIN summaries s ON s.id = sd.summary_id
                 WHERE sd.claim_id = ?1 ORDER BY s.level, s.id LIMIT ?2",
            )?;
            stmt.query_map(params![claim_id, limit as i64], |row| {
                Ok(json!({
                    "id": row.get::<_, String>(0)?,
                    "level": row.get::<_, i64>(1)?,
                    "scope_kind": row.get::<_, String>(2)?,
                    "scope_key": row.get::<_, String>(3)?,
                    "status": row.get::<_, String>(4)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?
        };
        let counts = json!({
            "assertions": assertions.len(),
            "summaries": dependents.len(),
            "evidence": evidence.len(),
        });
        Ok(json!({
            "root": {
                "kind": "claim",
                "claim_id": id,
                "subject": subject,
                "predicate": predicate,
                "object": object,
                "polarity": polarity,
                "qualifiers": serde_json::from_str::<Value>(&qualifiers).unwrap_or(Value::Null),
            },
            "assertions": assertions,
            "dependents": dependents,
            "evidence": evidence,
            "counts": counts,
        }))
    }

    fn source_inspect(&self, args: MemorySourceInspectArgs) -> Result<Value> {
        let history_limit = args.history_limit.unwrap_or(20).clamp(1, 200) as usize;
        let key = match (args.document_id.as_deref(), args.path.as_deref()) {
            (Some(id), _) => id.to_string(),
            (None, Some(path)) => path.to_string(),
            (None, None) => {
                return Err(MemoryError::Invalid("provide path or document_id".into()));
            }
        };
        let mut document = self.document_row(&key)?;
        if document.is_none() {
            let by_path: Option<String> = self
                .engine
                .conn
                .query_row(
                    "SELECT document_id FROM document_paths WHERE path = ?1
                     ORDER BY from_at DESC LIMIT 1",
                    [&key],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(document_id) = by_path {
                document = self.document_row(&document_id)?;
            }
        }
        let Some((
            id,
            path,
            title,
            content_hash,
            revision,
            status,
            bytes,
            mtime_ns,
            first_seen_at,
            last_indexed_at,
            deleted_at,
        )) = document
        else {
            return Err(MemoryError::Invalid(format!("unknown document {key}")));
        };
        // The stored path is data, not a capability. Reads stay inside the
        // canonical vault root even if the index was tampered with.
        let current = crate::evidence::confined_read(self.engine.root(), &path);
        let current_hash = current.as_ref().map(|bytes| hash_bytes(bytes));
        let current_bytes = current.as_ref().map(|bytes| bytes.len() as i64);
        let hash_matches = current_hash.as_deref() == Some(content_hash.as_str());
        let path_history: Vec<Value> = {
            let mut stmt = self.engine.conn.prepare(
                "SELECT path, content_hash, from_at, to_at FROM document_paths
                 WHERE document_id = ?1 ORDER BY from_at DESC LIMIT ?2",
            )?;
            stmt.query_map(params![id.as_str(), history_limit as i64], |row| {
                Ok(json!({
                    "path": row.get::<_, String>(0)?,
                    "content_hash": row.get::<_, String>(1)?,
                    "from_at": row.get::<_, String>(2)?,
                    "to_at": row.get::<_, Option<String>>(3)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?
        };
        let revisions: Vec<Value> = {
            let mut stmt = self.engine.conn.prepare(
                "SELECT id, content_hash, indexed_at FROM document_revisions
                 WHERE document_id = ?1 ORDER BY indexed_at DESC, id DESC LIMIT ?2",
            )?;
            stmt.query_map(params![id.as_str(), history_limit as i64], |row| {
                Ok(json!({
                    "revision_id": row.get::<_, String>(0)?,
                    "content_hash": row.get::<_, String>(1)?,
                    "indexed_at": row.get::<_, String>(2)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?
        };
        let assertion_counts: BTreeMap<String, i64> = {
            let mut stmt = self.engine.conn.prepare(
                "SELECT status, COUNT(*) FROM assertions WHERE document_id = ?1
                 GROUP BY status ORDER BY status",
            )?;
            stmt.query_map([id.as_str()], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?
            .collect::<std::result::Result<BTreeMap<_, _>, _>>()?
        };
        let evidence_counts: BTreeMap<String, i64> = {
            let mut stmt = self.engine.conn.prepare(
                "SELECT status, COUNT(*) FROM evidence WHERE document_id = ?1
                 GROUP BY status ORDER BY status",
            )?;
            stmt.query_map([id.as_str()], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?
            .collect::<std::result::Result<BTreeMap<_, _>, _>>()?
        };
        let events: Vec<Value> = {
            let mut stmt = self.engine.conn.prepare(
                "SELECT seq, at, kind, actor FROM events WHERE document_id = ?1
                 ORDER BY seq DESC LIMIT 5",
            )?;
            stmt.query_map([id.as_str()], |row| {
                Ok(json!({
                    "seq": row.get::<_, i64>(0)?,
                    "at": row.get::<_, String>(1)?,
                    "kind": row.get::<_, String>(2)?,
                    "actor": row.get::<_, String>(3)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?
        };
        Ok(json!({
            "document": {
                "document_id": id,
                "path": path,
                "title": title,
                "content_hash": content_hash,
                "revision": revision,
                "status": status,
                "bytes": bytes,
                "mtime_ns": mtime_ns,
                "first_seen_at": first_seen_at,
                "last_indexed_at": last_indexed_at,
                "deleted_at": deleted_at,
            },
            "source": {
                "present": current.is_some(),
                "content_hash": current_hash,
                "bytes": current_bytes,
                "hash_matches": hash_matches,
            },
            "path_history": path_history,
            "revisions": revisions,
            "assertion_counts": assertion_counts,
            "evidence_counts": evidence_counts,
            "events": events,
        }))
    }

    fn source_ingest(&mut self, args: MemorySourceIngestArgs) -> Result<Value> {
        let path = self.validate_relative(&args.path)?;
        let root = self.engine.root().to_path_buf();
        let canonical = fs::canonicalize(root.join(&path))
            .map_err(|_| MemoryError::Invalid(format!("source not found: {path}")))?;
        let canonical_root = fs::canonicalize(&root)?;
        if !canonical.starts_with(&canonical_root) {
            return Err(MemoryError::Invalid("path escapes the vault root".into()));
        }
        if !canonical.is_file() {
            return Err(MemoryError::Invalid(format!(
                "source is not a file: {path}"
            )));
        }
        let force = args.force.unwrap_or(false);
        #[allow(clippy::type_complexity)]
        let before: Option<(String, String, i64, String)> = self
            .engine
            .conn
            .query_row(
                "SELECT id, content_hash, revision, status FROM documents WHERE path = ?1",
                [&path],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        if force {
            self.engine.conn.execute(
                "UPDATE documents SET content_hash = '' WHERE path = ?1",
                [&path],
            )?;
        }
        let report = self.ingest(false, false)?;
        #[allow(clippy::type_complexity)]
        let after: Option<(String, String, i64, String)> = self
            .engine
            .conn
            .query_row(
                "SELECT id, content_hash, revision, status FROM documents WHERE path = ?1",
                [&path],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let Some((document_id, content_hash, revision, status)) = after else {
            return Err(MemoryError::Invalid(format!(
                "source was not indexed: {path}"
            )));
        };
        let changed = before
            .as_ref()
            .map(|(_, hash, before_revision, _)| {
                hash != &content_hash || *before_revision != revision
            })
            .unwrap_or(true);
        let active_assertions: i64 = self.engine.conn.query_row(
            "SELECT COUNT(*) FROM assertions WHERE document_id = ?1 AND status = 'active'",
            [&document_id],
            |row| row.get(0),
        )?;
        Ok(json!({
            "path": path,
            "document_id": document_id,
            "content_hash": content_hash,
            "revision": revision,
            "status": status,
            "active_assertions": active_assertions,
            "changed": changed,
            "reindexed": changed,
            "forced": force,
            "report": to_value(&report)?,
        }))
    }

    fn context_plan(&self, args: MemoryContextPlanArgs) -> Result<Value> {
        let budget = args.budget.unwrap_or(2000).clamp(1, 100_000) as usize;
        let limit = args.limit.unwrap_or(50).clamp(1, 200) as usize;
        let as_of = point(args.as_of.as_deref())?;
        let result = context::build(&self.engine, &args.query, budget, as_of.clone())?;
        let hash = plan_hash(&args.query, budget, as_of.as_deref(), &result.items);
        let mut items = Vec::new();
        let mut truncated = false;
        for item in &result.items {
            if items.len() >= limit {
                truncated = true;
                break;
            }
            items.push(json!({
                "level": item.level,
                "id": item.id,
                "tokens": item.tokens,
                "stale": item.stale,
                "preview": truncate_chars(&item.text, 160),
                "evidence": item.evidence.len(),
            }));
        }
        let mut expansions = Vec::new();
        for item in result
            .items
            .iter()
            .filter(|item| item.level == "topic_summary")
            .take(5)
        {
            let children: Option<String> = self
                .engine
                .conn
                .query_row(
                    "SELECT children_json FROM summaries WHERE id = ?1",
                    [&item.id],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(children) = children {
                expansions.push(json!({
                    "summary_id": item.id,
                    "children": serde_json::from_str::<Value>(&children).unwrap_or(Value::Null),
                }));
            }
        }
        let returned = items.len();
        Ok(json!({
            "query": args.query,
            "budget": budget,
            "planned_tokens": result.tokens,
            "remaining_tokens": budget.saturating_sub(result.tokens),
            "item_count": result.items.len(),
            "returned": returned,
            "truncated": truncated,
            "items": items,
            "omitted": result.omitted,
            "warnings": result.warnings,
            "plan_hash": hash,
            "cursor": cursor_encode(&args.query, budget, as_of.as_deref(), returned, &hash)?,
            "suggested_expansions": expansions,
        }))
    }

    fn context_expand(&self, args: MemoryContextExpandArgs) -> Result<Value> {
        let budget = args.budget.unwrap_or(4000).clamp(1, 100_000) as usize;
        let max_depth = args.max_depth.unwrap_or(2).clamp(1, 4) as usize;
        let limit = args.limit.unwrap_or(100).clamp(1, 500) as usize;
        match (args.summary_id.as_deref(), args.claim_id.as_deref()) {
            (Some(summary_id), None) => self.expand_summary(summary_id, max_depth, limit, budget),
            (None, Some(claim_id)) => self.expand_claim(claim_id, limit, budget),
            _ => Err(MemoryError::Invalid(
                "provide summary_id or claim_id".into(),
            )),
        }
    }

    fn expand_summary(
        &self,
        summary_id: &str,
        max_depth: usize,
        limit: usize,
        budget: usize,
    ) -> Result<Value> {
        let mut nodes = Vec::new();
        let mut claims = Vec::new();
        let mut omitted = Vec::new();
        let mut accepted: Vec<String> = Vec::new();
        let mut tokens = 0usize;
        let mut truncated = false;
        let mut visited: BTreeSet<String> = BTreeSet::new();
        let mut queue: Vec<(String, usize)> = vec![(summary_id.to_string(), 0)];
        while let Some((id, depth)) = queue.pop() {
            if !visited.insert(id.clone()) {
                continue;
            }
            if nodes.len() >= limit {
                truncated = true;
                break;
            }
            let Some((level, scope_kind, scope_key, text, children_json, status)) =
                self.summary_brief(&id)?
            else {
                omitted.push(format!("{id}: unknown summary"));
                continue;
            };
            let text = truncate_chars(&text, 1200);
            let cost = token_estimate(&text) + 1;
            if tokens + cost > budget {
                omitted.push(format!(
                    "{id}: omitted, {} tokens available",
                    budget.saturating_sub(tokens)
                ));
                continue;
            }
            tokens += cost;
            nodes.push(json!({
                "kind": if level == 0 { "topic" } else { "cluster" },
                "id": id,
                "level": level,
                "scope_kind": scope_kind,
                "scope_key": scope_key,
                "status": status,
                "tokens": cost,
                "text": text,
            }));
            if level == 0 && depth < max_depth {
                for child in serde_json::from_str::<Vec<String>>(&children_json).unwrap_or_default()
                {
                    queue.push((child, depth + 1));
                }
            }
            if level == 1 {
                #[allow(clippy::type_complexity)]
                let rows: Vec<(String, String, String, String, String)> = {
                    let mut stmt = self.engine.conn.prepare(
                        "SELECT c.id, se.canonical, c.predicate,
                                COALESCE(oe.canonical, c.object_literal, ''), c.qualifiers_json
                         FROM summary_dependencies sd
                         JOIN claims c ON c.id = sd.claim_id
                         JOIN entities se ON se.id = c.subject_id
                         LEFT JOIN entities oe ON oe.id = c.object_entity_id
                         WHERE sd.summary_id = ?1
                         ORDER BY c.id LIMIT ?2",
                    )?;
                    stmt.query_map(params![id.as_str(), limit as i64], |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                        ))
                    })?
                    .collect::<std::result::Result<Vec<_>, _>>()?
                };
                for (claim_id, subject, predicate, object, qualifiers) in rows {
                    let line = format!("{subject} {predicate} {object}");
                    let cost = token_estimate(&line) + 1;
                    if tokens + cost > budget {
                        omitted.push(format!(
                            "{claim_id}: omitted, {} tokens available",
                            budget.saturating_sub(tokens)
                        ));
                        continue;
                    }
                    tokens += cost;
                    accepted.push(claim_id.clone());
                    claims.push(json!({
                        "claim_id": claim_id,
                        "text": line,
                        "tokens": cost,
                        "subject": subject,
                        "predicate": predicate,
                        "object": object,
                        "qualifiers": serde_json::from_str::<Value>(&qualifiers)
                            .unwrap_or(Value::Null),
                    }));
                }
            }
        }
        let evidence = self.evidence_for_claims(&accepted, 3)?;
        let counts = json!({
            "nodes": nodes.len(),
            "claims": claims.len(),
            "evidence": evidence.len(),
        });
        Ok(json!({
            "root": {"kind": "summary", "id": summary_id},
            "nodes": nodes,
            "claims": claims,
            "evidence": evidence,
            "tokens": tokens,
            "budget": budget,
            "omitted": omitted,
            "truncated": truncated,
            "counts": counts,
        }))
    }

    fn expand_claim(&self, claim_id: &str, limit: usize, budget: usize) -> Result<Value> {
        let claim: Option<(String, String, String, String, i64, String)> = self
            .engine
            .conn
            .query_row(
                "SELECT c.id, se.canonical, c.predicate, COALESCE(oe.canonical, c.object_literal, ''),
                        c.polarity, c.qualifiers_json
                 FROM claims c
                 JOIN entities se ON se.id = c.subject_id
                 LEFT JOIN entities oe ON oe.id = c.object_entity_id
                 WHERE c.id = ?1",
                [claim_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .optional()?;
        let Some((id, subject, predicate, object, polarity, qualifiers)) = claim else {
            return Err(MemoryError::Invalid(format!("unknown claim {claim_id}")));
        };
        let line = format!("{subject} {predicate} {object}");
        let cost = token_estimate(&line) + 1;
        let mut nodes = Vec::new();
        let mut omitted = Vec::new();
        let mut tokens = 0usize;
        if cost <= budget {
            tokens += cost;
            nodes.push(json!({
                "kind": "claim",
                "id": id,
                "text": line,
                "tokens": cost,
                "polarity": polarity,
                "qualifiers": serde_json::from_str::<Value>(&qualifiers).unwrap_or(Value::Null),
            }));
        } else {
            omitted.push(format!("{id}: {} tokens available", budget));
        }
        let evidence = self.evidence_for_claims(std::slice::from_ref(&id), limit)?;
        let evidence_count = evidence.len();
        Ok(json!({
            "root": {"kind": "claim", "id": id},
            "nodes": nodes,
            "claims": [],
            "evidence": evidence,
            "tokens": tokens,
            "budget": budget,
            "omitted": omitted,
            "truncated": false,
            "counts": {"nodes": nodes.len(), "claims": 0, "evidence": evidence_count},
        }))
    }

    fn context_continue(&self, args: MemoryContextContinueArgs) -> Result<Value> {
        let cursor = cursor_decode(&args.cursor)?;
        let limit = args.limit.unwrap_or(20).clamp(1, 200) as usize;
        let result = context::build(
            &self.engine,
            &cursor.query,
            cursor.budget,
            cursor.as_of.clone(),
        )?;
        let hash = plan_hash(
            &cursor.query,
            cursor.budget,
            cursor.as_of.as_deref(),
            &result.items,
        );
        let stale = !cursor.plan_hash.is_empty() && cursor.plan_hash != hash;
        let mut items = Vec::new();
        for item in result.items.iter().skip(cursor.offset).take(limit) {
            items.push(json!({
                "level": item.level,
                "id": item.id,
                "tokens": item.tokens,
                "stale": item.stale,
                "text": item.text,
                "evidence": item.evidence,
            }));
        }
        let returned = items.len();
        let next_offset = cursor.offset + returned;
        let exhausted = next_offset >= result.items.len();
        let mut warnings = result.warnings.clone();
        if stale {
            warnings.push(
                "cursor was created before the index changed; item positions may have shifted"
                    .into(),
            );
        }
        let next_cursor = if exhausted {
            Value::Null
        } else {
            json!(cursor_encode(
                &cursor.query,
                cursor.budget,
                cursor.as_of.as_deref(),
                next_offset,
                &hash
            )?)
        };
        Ok(json!({
            "query": cursor.query,
            "budget": cursor.budget,
            "total_items": result.items.len(),
            "offset": cursor.offset,
            "returned": returned,
            "exhausted": exhausted,
            "stale_cursor": stale,
            "items": items,
            "next_cursor": next_cursor,
            "warnings": warnings,
        }))
    }

    fn context_compare(&self, args: MemoryContextCompareArgs) -> Result<Value> {
        let as_of = point(args.as_of.as_deref())?;
        let budget_a = args.budget_a.unwrap_or(2000).clamp(1, 100_000) as usize;
        let budget_b = args.budget_b.unwrap_or(8000).clamp(1, 100_000) as usize;
        let query_b = args.query_b.clone().unwrap_or_else(|| args.query_a.clone());
        let a = context::build(&self.engine, &args.query_a, budget_a, as_of.clone())?;
        let b = context::build(&self.engine, &query_b, budget_b, as_of)?;
        let ids = |result: &crate::model::ContextResult| {
            result
                .items
                .iter()
                .map(|item| item.id.clone())
                .collect::<BTreeSet<String>>()
        };
        let claims = |result: &crate::model::ContextResult| {
            result
                .items
                .iter()
                .filter(|item| item.level == "claim")
                .count()
        };
        let coverage = |result: &crate::model::ContextResult| -> f64 {
            let total = claims(result);
            if total == 0 {
                return 1.0;
            }
            let backed = result
                .items
                .iter()
                .filter(|item| {
                    item.level == "claim"
                        && !item.evidence.is_empty()
                        && item
                            .evidence
                            .iter()
                            .all(|evidence| evidence.status == "valid")
                })
                .count();
            backed as f64 / total as f64
        };
        let set_a = ids(&a);
        let set_b = ids(&b);
        let shared: Vec<&String> = set_a.intersection(&set_b).collect();
        let only_a: Vec<&String> = set_a.difference(&set_b).collect();
        let only_b: Vec<&String> = set_b.difference(&set_a).collect();
        let overlap_ratio = if set_a.is_empty() && set_b.is_empty() {
            1.0
        } else {
            shared.len() as f64 / set_a.len().max(set_b.len()) as f64
        };
        Ok(json!({
            "a": {
                "query": args.query_a,
                "budget": budget_a,
                "tokens": a.tokens,
                "items": a.items.len(),
                "claims": claims(&a),
                "evidence_coverage": coverage(&a),
                "omitted": a.omitted.len(),
                "warnings": a.warnings,
            },
            "b": {
                "query": query_b,
                "budget": budget_b,
                "tokens": b.tokens,
                "items": b.items.len(),
                "claims": claims(&b),
                "evidence_coverage": coverage(&b),
                "omitted": b.omitted.len(),
                "warnings": b.warnings,
            },
            "shared": shared,
            "only_a": only_a,
            "only_b": only_b,
            "overlap_ratio": overlap_ratio,
            "token_delta": b.tokens as i64 - a.tokens as i64,
            "item_delta": b.items.len() as i64 - a.items.len() as i64,
        }))
    }

    #[allow(clippy::type_complexity)]
    fn summary_row(
        &self,
        summary_id: &str,
    ) -> Result<
        Option<(
            String,
            i64,
            String,
            String,
            Option<String>,
            String,
            i64,
            String,
            String,
        )>,
    > {
        Ok(self
            .engine
            .conn
            .query_row(
                "SELECT id, level, scope_kind, scope_key, parent_id, text, token_estimate,
                        children_json, status
                 FROM summaries WHERE id = ?1",
                [summary_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                        row.get(7)?,
                        row.get(8)?,
                    ))
                },
            )
            .optional()?)
    }

    #[allow(clippy::type_complexity)]
    fn summary_brief(
        &self,
        summary_id: &str,
    ) -> Result<Option<(i64, String, String, String, String, String)>> {
        Ok(self
            .engine
            .conn
            .query_row(
                "SELECT level, scope_kind, scope_key, text, children_json, status
                 FROM summaries WHERE id = ?1",
                [summary_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .optional()?)
    }

    fn dependent_claim_ids(&self, summary_ids: &[String], limit: usize) -> Result<Vec<String>> {
        if summary_ids.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = vec!["?"; summary_ids.len()].join(",");
        let mut stmt = self.engine.conn.prepare(&format!(
            "SELECT DISTINCT claim_id FROM summary_dependencies
             WHERE summary_id IN ({placeholders}) ORDER BY claim_id LIMIT {limit}"
        ))?;
        Ok(stmt
            .query_map(rusqlite::params_from_iter(summary_ids.iter()), |row| {
                row.get(0)
            })?
            .collect::<std::result::Result<Vec<String>, _>>()?)
    }

    fn claims_brief(&self, claim_ids: &[String]) -> Result<Vec<Value>> {
        if claim_ids.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = vec!["?"; claim_ids.len()].join(",");
        let mut stmt = self.engine.conn.prepare(&format!(
            "SELECT c.id, se.canonical, c.predicate, COALESCE(oe.canonical, c.object_literal, ''),
                    c.polarity, c.qualifiers_json
             FROM claims c
             JOIN entities se ON se.id = c.subject_id
             LEFT JOIN entities oe ON oe.id = c.object_entity_id
             WHERE c.id IN ({placeholders}) ORDER BY c.id"
        ))?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(claim_ids.iter()), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, String>(5)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows
            .into_iter()
            .map(|(id, subject, predicate, object, polarity, qualifiers)| {
                json!({
                    "claim_id": id,
                    "subject": subject,
                    "predicate": predicate,
                    "object": object,
                    "polarity": polarity,
                    "qualifiers": serde_json::from_str::<Value>(&qualifiers)
                        .unwrap_or(Value::Null),
                })
            })
            .collect())
    }

    fn evidence_for_claims(&self, claim_ids: &[String], per_claim: usize) -> Result<Vec<Value>> {
        if claim_ids.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = vec!["?"; claim_ids.len()].join(",");
        let mut stmt = self.engine.conn.prepare(&format!(
            "SELECT a.claim_id, d.path, ev.heading_path, ev.excerpt, ev.excerpt_hash,
                    ev.start_line, ev.end_line, ev.status, a.status
             FROM assertions a
             JOIN evidence ev ON ev.id = a.evidence_id
             JOIN documents d ON d.id = a.document_id
             WHERE a.claim_id IN ({placeholders})
             ORDER BY a.claim_id, ev.start_line, ev.id"
        ))?;
        #[allow(clippy::type_complexity)]
        let rows: Vec<(
            String,
            String,
            String,
            String,
            String,
            i64,
            i64,
            String,
            String,
        )> = stmt
            .query_map(rusqlite::params_from_iter(claim_ids.iter()), |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut evidence = Vec::new();
        for (
            claim_id,
            path,
            heading_path,
            excerpt,
            excerpt_hash,
            start_line,
            end_line,
            evidence_status,
            assertion_status,
        ) in rows
        {
            let seen = counts.entry(claim_id.clone()).or_insert(0);
            if *seen >= per_claim {
                continue;
            }
            *seen += 1;
            evidence.push(json!({
                "claim_id": claim_id,
                "path": path,
                "heading_path": heading_path,
                "excerpt": truncate_chars(&excerpt, 400),
                "excerpt_hash": excerpt_hash,
                "start_line": start_line,
                "end_line": end_line,
                "evidence_status": evidence_status,
                "assertion_status": assertion_status,
            }));
        }
        Ok(evidence)
    }

    #[allow(clippy::type_complexity)]
    fn document_row(
        &self,
        key: &str,
    ) -> Result<
        Option<(
            String,
            String,
            String,
            String,
            i64,
            String,
            i64,
            i64,
            String,
            String,
            Option<String>,
        )>,
    > {
        Ok(self
            .engine
            .conn
            .query_row(
                "SELECT id, path, title, content_hash, revision, status, bytes, mtime_ns,
                        first_seen_at, last_indexed_at, deleted_at
                 FROM documents WHERE id = ?1 OR path = ?1",
                [key],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                        row.get(7)?,
                        row.get(8)?,
                        row.get(9)?,
                        row.get(10)?,
                    ))
                },
            )
            .optional()?)
    }

    fn session_open(&mut self, args: MemorySessionOpenArgs) -> Result<Value> {
        let budget = args.budget.unwrap_or(2000).clamp(1, 100_000) as usize;
        let now = self.engine.now();
        let actor = args
            .actor
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("agent")
            .to_string();
        if actor.chars().count() > 120 {
            return Err(MemoryError::Invalid(
                "actor must be at most 120 characters".into(),
            ));
        }
        let title = args.title.clone().filter(|value| !value.trim().is_empty());
        if title
            .as_ref()
            .is_some_and(|value| value.chars().count() > 200)
        {
            return Err(MemoryError::Invalid(
                "title must be at most 200 characters".into(),
            ));
        }
        let metadata = match args.metadata.clone() {
            Some(map) => {
                if map.len() > 20 {
                    return Err(MemoryError::Invalid("at most 20 metadata entries".into()));
                }
                serde_json::to_value(map)?
            }
            None => json!({}),
        };
        let seq: i64 = self.engine.conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM events",
            [],
            |row| row.get(0),
        )?;
        let session_id = crate::text::stable_id(
            "ses_",
            &[
                &actor,
                title.as_deref().unwrap_or(""),
                &now,
                &seq.to_string(),
            ],
        );
        self.engine.conn.execute(
            "INSERT INTO sessions(id, actor, title, status, opened_at, last_seen_at, context_budget,
                                  metadata_json)
             VALUES(?1, ?2, ?3, 'open', ?4, ?4, ?5, ?6)",
            params![
                session_id,
                actor,
                title,
                now,
                budget as i64,
                metadata.to_string()
            ],
        )?;
        self.engine.log_event(
            "session_open",
            json!({"session_id": session_id, "actor": actor}),
        )?;
        let context = match args
            .query
            .as_deref()
            .map(str::trim)
            .filter(|query| !query.is_empty())
        {
            Some(query) => Some(to_value(&context::build(
                &self.engine,
                query,
                budget,
                None,
            )?)?),
            None => None,
        };
        Ok(json!({
            "session_id": session_id,
            "actor": actor,
            "title": title,
            "status": "open",
            "opened_at": now,
            "context_budget": budget,
            "context": context,
            "retention": "nothing is retained automatically; write knowledge with memory_checkpoint",
        }))
    }

    fn checkpoint(&mut self, args: MemoryCheckpointArgs) -> Result<Value> {
        let summary = args.summary.trim().to_string();
        if summary.is_empty() {
            return Err(MemoryError::Invalid("summary is required".into()));
        }
        if summary.chars().count() > 8000 {
            return Err(MemoryError::Invalid(
                "summary must be at most 8000 characters".into(),
            ));
        }
        let session: Option<(String, String)> = self
            .engine
            .conn
            .query_row(
                "SELECT id, status FROM sessions WHERE id = ?1",
                [&args.session_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((session_id, status)) = session else {
            return Err(MemoryError::Invalid(format!(
                "unknown session {}",
                args.session_id
            )));
        };
        if status == "closed" {
            return Err(MemoryError::Conflict("session is closed".into()));
        }
        let claims = args.claims.unwrap_or_default();
        if claims.len() > 100 {
            return Err(MemoryError::Invalid(
                "at most 100 claims per checkpoint".into(),
            ));
        }
        for (index, item) in claims.iter().enumerate() {
            if item.subject.trim().is_empty() || item.predicate.trim().is_empty() {
                return Err(MemoryError::Invalid(format!(
                    "claims[{index}]: subject and predicate are required"
                )));
            }
            match (&item.object, &item.literal) {
                (Some(_), Some(_)) => {
                    return Err(MemoryError::Invalid(format!(
                        "claims[{index}]: use object or literal, not both"
                    )));
                }
                (None, None) => {
                    return Err(MemoryError::Invalid(format!(
                        "claims[{index}]: object or literal is required"
                    )));
                }
                _ => {}
            }
            if item.qualifiers.as_ref().is_some_and(|map| map.len() > 16) {
                return Err(MemoryError::Invalid(format!(
                    "claims[{index}]: at most 16 qualifiers"
                )));
            }
            if item.authority.is_some_and(|authority| authority > 100) {
                return Err(MemoryError::Invalid(format!(
                    "claims[{index}]: authority must be 0..=100"
                )));
            }
            validate_claim_input(item)
                .map_err(|error| MemoryError::Invalid(format!("claims[{index}]: {error}")))?;
        }
        let linked = args.claim_ids.unwrap_or_default();
        if linked.len() > 200 {
            return Err(MemoryError::Invalid("at most 200 linked claim ids".into()));
        }
        for id in &linked {
            let exists: Option<String> = self
                .engine
                .conn
                .query_row("SELECT id FROM claims WHERE id = ?1", [id], |row| {
                    row.get(0)
                })
                .optional()?;
            if exists.is_none() {
                return Err(MemoryError::Invalid(format!("unknown claim {id}")));
            }
        }
        let labels = args.labels.unwrap_or_default();
        if labels.len() > 20 {
            return Err(MemoryError::Invalid("at most 20 labels".into()));
        }
        for (index, label) in labels.iter().enumerate() {
            if label.chars().count() > 64 {
                return Err(MemoryError::Invalid(format!(
                    "labels[{index}] must be at most 64 characters"
                )));
            }
            if label.chars().any(char::is_control) {
                return Err(MemoryError::Invalid(format!(
                    "labels[{index}] must not contain control characters"
                )));
            }
        }
        let now = self.engine.now();
        let mut written_paths: Vec<PathBuf> = Vec::new();
        let mut written_claims: Vec<String> = Vec::new();
        for item in &claims {
            match self.claim_note(item) {
                Ok((claim_id, path, _rel)) => {
                    written_paths.push(path);
                    written_claims.push(claim_id);
                }
                Err(error) => {
                    for path in &written_paths {
                        let _ = fs::remove_file(path);
                    }
                    return Err(error);
                }
            }
        }
        let stamp = now.replace(':', "-");
        // Two checkpoints in one second must not share a note (or a primary
        // key), so the file name carries a sub-second suffix.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.subsec_nanos())
            .unwrap_or(0);
        let note_relative = format!(
            "{}/sessions/{}/{}-{nanos:09}.md",
            self.config.store_dir.trim_end_matches('/'),
            session_id,
            stamp
        );
        let note_path = self.engine.root().join(&note_relative);
        if let Some(parent) = note_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut front = Map::new();
        front.insert("title".into(), json!(format!("Checkpoint {stamp}")));
        front.insert("session".into(), json!(session_id));
        if !labels.is_empty() {
            front.insert("labels".into(), json!(labels));
        }
        let front = serde_yaml::to_string(&Value::Object(front))?;
        let body = format!(
            "---\n{front}---\n\n# Checkpoint {stamp}\n\n{}\n",
            neutralise_prose(&summary)
        );
        if let Err(error) = atomic_write_private(&note_path, body.as_bytes()) {
            for path in &written_paths {
                let _ = fs::remove_file(path);
            }
            return Err(error);
        }
        let report = self.ingest(false, false)?;
        let document_id: Option<String> = self
            .engine
            .conn
            .query_row(
                "SELECT id FROM documents WHERE path = ?1",
                [&note_relative],
                |row| row.get(0),
            )
            .optional()?;
        let mut all_claims = written_claims.clone();
        all_claims.extend(linked.iter().cloned());
        let checkpoint_id = crate::text::stable_id("ckpt_", &[&session_id, &now, &note_relative]);
        self.engine.conn.execute(
            "INSERT INTO session_checkpoints(id, session_id, at, note_path, document_id, summary,
                                             claim_ids_json, labels_json)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                checkpoint_id,
                session_id,
                now,
                note_relative,
                document_id,
                summary,
                serde_json::to_string(&all_claims)?,
                serde_json::to_string(&labels)?
            ],
        )?;
        self.engine.conn.execute(
            "UPDATE sessions SET last_seen_at = ?1 WHERE id = ?2",
            params![now, session_id],
        )?;
        self.engine.log_event(
            "session_checkpoint",
            json!({
                "session_id": session_id,
                "checkpoint_id": checkpoint_id,
                "claims": all_claims.len(),
            }),
        )?;
        Ok(json!({
            "checkpoint_id": checkpoint_id,
            "session_id": session_id,
            "at": now,
            "note_path": note_relative,
            "document_id": document_id,
            "written_claims": written_claims,
            "linked_claims": linked,
            "labels": labels,
            "ingest": report,
        }))
    }

    fn session_resume(&mut self, args: MemorySessionResumeArgs) -> Result<Value> {
        let limit = args.limit.unwrap_or(20).clamp(1, 200) as usize;
        #[allow(clippy::type_complexity)]
        let session: Option<(
            String,
            String,
            Option<String>,
            String,
            String,
            String,
            i64,
            Option<String>,
        )> = self
            .engine
            .conn
            .query_row(
                "SELECT id, actor, title, status, opened_at, last_seen_at, context_budget, closed_at
                 FROM sessions WHERE id = ?1",
                [&args.session_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                        row.get(7)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            session_id,
            actor,
            title,
            status,
            opened_at,
            last_seen_at,
            session_budget,
            closed_at,
        )) = session
        else {
            return Err(MemoryError::Invalid(format!(
                "unknown session {}",
                args.session_id
            )));
        };
        let budget = args
            .budget
            .map(|value| value.clamp(1, 100_000) as usize)
            .unwrap_or(session_budget.max(1) as usize);
        let checkpoints: Vec<Value> = {
            let mut stmt = self.engine.conn.prepare(
                "SELECT id, at, note_path, summary, claim_ids_json, labels_json
                 FROM session_checkpoints WHERE session_id = ?1
                 ORDER BY at DESC, id DESC LIMIT ?2",
            )?;
            stmt.query_map(params![session_id.as_str(), limit as i64], |row| {
                Ok(json!({
                    "checkpoint_id": row.get::<_, String>(0)?,
                    "at": row.get::<_, String>(1)?,
                    "note_path": row.get::<_, String>(2)?,
                    "summary": row.get::<_, String>(3)?,
                    "claim_ids": serde_json::from_str::<Value>(&row.get::<_, String>(4)?)
                        .unwrap_or(Value::Null),
                    "labels": serde_json::from_str::<Value>(&row.get::<_, String>(5)?)
                        .unwrap_or(Value::Null),
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?
        };
        let mut claim_ids: Vec<String> = Vec::new();
        for checkpoint in &checkpoints {
            let Some(ids) = checkpoint["claim_ids"].as_array() else {
                continue;
            };
            for id in ids {
                let Some(id) = id.as_str() else { continue };
                if !claim_ids.iter().any(|existing| existing == id) {
                    claim_ids.push(id.to_string());
                }
            }
        }
        claim_ids.truncate(limit * 5);
        let claims = self.claims_brief(&claim_ids)?;
        let evidence = self.evidence_for_claims(&claim_ids, 1)?;
        let stale_evidence: i64 = self.engine.conn.query_row(
            "SELECT COUNT(*) FROM evidence WHERE status = 'stale'",
            [],
            |row| row.get(0),
        )?;
        let stale_summaries: i64 = self.engine.conn.query_row(
            "SELECT COUNT(*) FROM summaries WHERE status = 'stale'",
            [],
            |row| row.get(0),
        )?;
        let context = match args
            .query
            .as_deref()
            .map(str::trim)
            .filter(|query| !query.is_empty())
        {
            Some(query) => Some(to_value(&context::build(
                &self.engine,
                query,
                budget,
                None,
            )?)?),
            None => None,
        };
        let now = self.engine.now();
        self.engine.conn.execute(
            "UPDATE sessions SET last_seen_at = ?1 WHERE id = ?2",
            params![now, session_id],
        )?;
        self.engine.log_event(
            "session_resume",
            json!({"session_id": session_id, "checkpoints": checkpoints.len()}),
        )?;
        Ok(json!({
            "session": {
                "session_id": session_id,
                "actor": actor,
                "title": title,
                "status": status,
                "opened_at": opened_at,
                "last_seen_at": last_seen_at,
                "context_budget": budget,
                "closed_at": closed_at,
            },
            "checkpoints": checkpoints,
            "claims": claims,
            "evidence": evidence,
            "context": context,
            "warnings": {
                "stale_evidence": stale_evidence,
                "stale_summaries": stale_summaries,
            },
        }))
    }

    fn session_close(&mut self, args: MemorySessionCloseArgs) -> Result<Value> {
        let limit = args.limit.unwrap_or(50).clamp(1, 200) as usize;
        let session: Option<(String, String, String)> = self
            .engine
            .conn
            .query_row(
                "SELECT id, status, opened_at FROM sessions WHERE id = ?1",
                [&args.session_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((session_id, status, opened_at)) = session else {
            return Err(MemoryError::Invalid(format!(
                "unknown session {}",
                args.session_id
            )));
        };
        if status == "closed" {
            return Err(MemoryError::Conflict("session is already closed".into()));
        }
        let candidates: Vec<(String, String, String, String, String)> = {
            let mut stmt = self.engine.conn.prepare(
                "SELECT c.id, se.canonical, c.predicate, COALESCE(oe.canonical, c.object_literal, ''),
                        c.created_at
                 FROM claims c
                 JOIN entities se ON se.id = c.subject_id
                 LEFT JOIN entities oe ON oe.id = c.object_entity_id
                 WHERE c.created_at >= ?1
                 ORDER BY c.created_at DESC, c.id LIMIT ?2",
            )?;
            stmt.query_map(params![opened_at.as_str(), limit as i64], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?
        };
        let candidate_ids: Vec<String> = candidates.iter().map(|row| row.0.clone()).collect();
        let evidence = self.evidence_for_claims(&candidate_ids, 1)?;
        let mut status_by_claim: BTreeMap<String, String> = BTreeMap::new();
        for item in &evidence {
            if let (Some(claim_id), Some(item_status)) =
                (item["claim_id"].as_str(), item["evidence_status"].as_str())
            {
                status_by_claim.insert(claim_id.to_string(), item_status.to_string());
            }
        }
        let items: Vec<Value> = candidates
            .into_iter()
            .map(|(id, subject, predicate, object, created_at)| {
                json!({
                    "claim_id": id,
                    "subject": subject,
                    "predicate": predicate,
                    "object": object,
                    "created_at": created_at,
                    "evidence_status": status_by_claim
                        .get(&id)
                        .cloned()
                        .unwrap_or_else(|| "none".into()),
                })
            })
            .collect();
        let checkpoints: i64 = self.engine.conn.query_row(
            "SELECT COUNT(*) FROM session_checkpoints WHERE session_id = ?1",
            [&session_id],
            |row| row.get(0),
        )?;
        let now = self.engine.now();
        self.engine.conn.execute(
            "UPDATE sessions SET status = 'closed', closed_at = ?1, last_seen_at = ?1 WHERE id = ?2",
            params![now, session_id],
        )?;
        self.engine.log_event(
            "session_close",
            json!({"session_id": session_id, "candidates": items.len()}),
        )?;
        let candidate_count = items.len();
        Ok(json!({
            "session_id": session_id,
            "status": "closed",
            "opened_at": opened_at,
            "closed_at": now,
            "checkpoints": checkpoints,
            "candidates": items,
            "candidate_count": candidate_count,
            "retained": 0,
            "retention": "close proposes candidates only; retain explicitly with memory_retain or memory_batch_retain",
        }))
    }

    fn integrity_check(&self, args: MemoryIntegrityCheckArgs) -> Result<Value> {
        let limit = args.limit.unwrap_or(50).clamp(1, 500) as usize;
        let integrity: String = self
            .engine
            .conn
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap_or_else(|_| "unavailable".to_string());
        let foreign_keys: Vec<Value> = {
            let mut stmt = self.engine.conn.prepare("PRAGMA foreign_key_check")?;
            stmt.query_map([], |row| {
                Ok(json!({
                    "table": row.get::<_, String>(0)?,
                    "rowid": row.get::<_, Option<i64>>(1)?,
                    "parent": row.get::<_, String>(2)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?
        };
        let count = |sql: &str| -> Result<i64> {
            Ok(self.engine.conn.query_row(sql, [], |row| row.get(0))?)
        };
        let checks = json!({
            "claims_without_assertions": count(
                "SELECT COUNT(*) FROM claims c
                 WHERE NOT EXISTS (SELECT 1 FROM assertions a WHERE a.claim_id = c.id)"
            )?,
            "evidence_without_document": count(
                "SELECT COUNT(*) FROM evidence ev
                 WHERE NOT EXISTS (SELECT 1 FROM documents d WHERE d.id = ev.document_id)"
            )?,
            "assertions_without_claim": count(
                "SELECT COUNT(*) FROM assertions a
                 WHERE NOT EXISTS (SELECT 1 FROM claims c WHERE c.id = a.claim_id)"
            )?,
            "assertions_without_evidence": count(
                "SELECT COUNT(*) FROM assertions a
                 WHERE NOT EXISTS (SELECT 1 FROM evidence ev WHERE ev.id = a.evidence_id)"
            )?,
            "evidence_document_mismatch": count(
                "SELECT COUNT(*) FROM assertions a JOIN evidence ev ON ev.id = a.evidence_id
                 WHERE ev.document_id <> a.document_id"
            )?,
            "fts_rows_without_index": count(
                "SELECT COUNT(*) FROM memory_fts m
                 WHERE NOT EXISTS (SELECT 1 FROM fts_index f WHERE f.rowid = m.rowid)"
            )?,
            "fts_index_without_rows": count(
                "SELECT COUNT(*) FROM fts_index f
                 WHERE NOT EXISTS (SELECT 1 FROM memory_fts m WHERE m.rowid = f.rowid)"
            )?,
            "dependencies_without_summary": count(
                "SELECT COUNT(*) FROM summary_dependencies sd
                 WHERE NOT EXISTS (SELECT 1 FROM summaries s WHERE s.id = sd.summary_id)"
            )?,
            "dependencies_without_claim": count(
                "SELECT COUNT(*) FROM summary_dependencies sd
                 WHERE NOT EXISTS (SELECT 1 FROM claims c WHERE c.id = sd.claim_id)"
            )?,
            "active_summaries_without_dependencies": count(
                "SELECT COUNT(*) FROM summaries s WHERE s.status = 'active'
                 AND NOT EXISTS (SELECT 1 FROM summary_dependencies sd WHERE sd.summary_id = s.id)"
            )?,
            "checkpoints_without_session": count(
                "SELECT COUNT(*) FROM session_checkpoints ck
                 WHERE NOT EXISTS (SELECT 1 FROM sessions s WHERE s.id = ck.session_id)"
            )?,
            "stale_evidence": count("SELECT COUNT(*) FROM evidence WHERE status = 'stale'")?,
            "stale_summaries": count("SELECT COUNT(*) FROM summaries WHERE status = 'stale'")?,
        });
        let documents: Vec<(String, String)> = {
            let mut stmt = self
                .engine
                .conn
                .prepare("SELECT id, path FROM documents WHERE status = 'active' ORDER BY path")?;
            stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<std::result::Result<Vec<_>, _>>()?
        };
        let mut missing_total = 0i64;
        let mut missing: Vec<Value> = Vec::new();
        for (id, path) in documents {
            if !self.engine.root().join(&path).is_file() {
                missing_total += 1;
                if missing.len() < limit {
                    missing.push(json!({"document_id": id, "path": path}));
                }
            }
        }
        let informational = checks["stale_evidence"].as_i64().unwrap_or(0)
            + checks["stale_summaries"].as_i64().unwrap_or(0);
        let violations = checks
            .as_object()
            .map(|map| map.values().filter_map(Value::as_i64).sum::<i64>())
            .unwrap_or(0)
            - informational;
        let ok =
            integrity == "ok" && foreign_keys.is_empty() && violations == 0 && missing_total == 0;
        Ok(json!({
            "ok": ok,
            "integrity_check": integrity,
            "foreign_key_violations": foreign_keys,
            "checks": checks,
            "missing_files": {"count": missing_total, "items": missing},
        }))
    }

    fn diagnostics(&self, _args: MemoryDiagnosticsArgs) -> Result<Value> {
        let pragma = |name: &str| -> Result<i64> {
            Ok(self
                .engine
                .conn
                .query_row(&format!("PRAGMA {name}"), [], |row| row.get::<_, i64>(0))?)
        };
        let journal_mode: String =
            self.engine
                .conn
                .query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
        let table = |name: &str| -> Result<i64> {
            Ok(self
                .engine
                .conn
                .query_row(&format!("SELECT COUNT(*) FROM {name}"), [], |row| {
                    row.get(0)
                })?)
        };
        let database = self
            .engine
            .db_path()
            .strip_prefix(self.engine.root())
            .map(|path| path.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| {
                self.engine
                    .db_path()
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
        let last_ingest: Option<String> = self
            .engine
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'last_ingest_at'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let sessions_open: i64 = self.engine.conn.query_row(
            "SELECT COUNT(*) FROM sessions WHERE status = 'open'",
            [],
            |row| row.get(0),
        )?;
        let stale_evidence: i64 = self.engine.conn.query_row(
            "SELECT COUNT(*) FROM evidence WHERE status = 'stale'",
            [],
            |row| row.get(0),
        )?;
        let stale_summaries: i64 = self.engine.conn.query_row(
            "SELECT COUNT(*) FROM summaries WHERE status = 'stale'",
            [],
            |row| row.get(0),
        )?;
        let tables = json!({
            "documents": table("documents")?,
            "claims": table("claims")?,
            "assertions": table("assertions")?,
            "evidence": table("evidence")?,
            "entities": table("entities")?,
            "predicates": table("predicates")?,
            "summaries": table("summaries")?,
            "summary_dependencies": table("summary_dependencies")?,
            "contradictions": table("contradictions")?,
            "belief_revisions": table("belief_revisions")?,
            "events": table("events")?,
            "sessions": table("sessions")?,
            "session_checkpoints": table("session_checkpoints")?,
        });
        Ok(json!({
            "database": database,
            "database_bytes": self.engine.db_bytes(),
            "wal_bytes": wal_bytes(self.engine.db_path()),
            "page_size": pragma("page_size")?,
            "page_count": pragma("page_count")?,
            "freelist_count": pragma("freelist_count")?,
            "journal_mode": journal_mode,
            "protocol_version": PROTOCOL_VERSION,
            "schema_version": SCHEMA_VERSION,
            "fts5": self.engine.fts5_available(),
            "integrity_ok": self.engine.integrity_ok(),
            "logical_hash": self.engine.logical_hash()?,
            "last_ingest_at": last_ingest,
            "tables": tables,
            "sessions_open": sessions_open,
            "stale_evidence": stale_evidence,
            "stale_summaries": stale_summaries,
        }))
    }

    fn maintenance(&mut self, args: MemoryMaintenanceArgs) -> Result<Value> {
        let dry_run = args.dry_run.unwrap_or(false);
        let revalidate = args.revalidate.unwrap_or(true);
        let analyze = args.analyze.unwrap_or(true);
        let vacuum = args.vacuum.unwrap_or(false);
        let fts_rebuild = args.fts_rebuild.unwrap_or(false);
        let prune_events = args.prune_events.unwrap_or(false);
        let retention_days = args.event_retention_days.unwrap_or(30).clamp(1, 3650) as i64;
        let before_bytes = self.engine.db_bytes();
        let before_wal = wal_bytes(self.engine.db_path());
        let before_events: i64 =
            self.engine
                .conn
                .query_row("SELECT COUNT(*) FROM events", [], |row| row.get(0))?;
        let started = std::time::Instant::now();
        let cutoff = {
            let now = time::parse_point(&self.engine.now())?;
            time::format(now - chrono::Duration::days(retention_days))
        };
        let prunable: i64 = self.engine.conn.query_row(
            "SELECT COUNT(*) FROM events WHERE at < ?1",
            [&cutoff],
            |row| row.get(0),
        )?;
        let mut ran: Vec<String> = Vec::new();
        let mut revalidated = 0i64;
        if dry_run {
            ran.push("dry_run".into());
        } else {
            if revalidate {
                revalidated = evidence::revalidate(&mut self.engine)? as i64;
                ran.push("revalidate".into());
            }
            if prune_events {
                let deleted = self
                    .engine
                    .conn
                    .execute("DELETE FROM events WHERE at < ?1", [&cutoff])?
                    as i64;
                ran.push(format!("prune_events({deleted})"));
            }
            if fts_rebuild {
                let rows = self.rebuild_fts()?;
                ran.push(format!("fts_rebuild({rows})"));
            }
            if analyze {
                self.engine.conn.execute_batch("ANALYZE")?;
                ran.push("analyze".into());
            }
            if vacuum {
                self.engine.conn.execute_batch("VACUUM")?;
                ran.push("vacuum".into());
            }
            self.engine
                .conn
                .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
            ran.push("wal_checkpoint".into());
            self.engine
                .log_event("maintenance", json!({"ran": ran, "dry_run": dry_run}))?;
        }
        let after_events: i64 =
            self.engine
                .conn
                .query_row("SELECT COUNT(*) FROM events", [], |row| row.get(0))?;
        Ok(json!({
            "dry_run": dry_run,
            "ran": ran,
            "revalidated_documents": revalidated,
            "event_cutoff": cutoff,
            "prunable_events": prunable,
            "events": {"before": before_events, "after": after_events},
            "database_bytes": {"before": before_bytes, "after": self.engine.db_bytes()},
            "wal_bytes": {"before": before_wal, "after": wal_bytes(self.engine.db_path())},
            "duration_ms": started.elapsed().as_millis() as u64,
        }))
    }

    fn rebuild_fts(&self) -> Result<i64> {
        self.engine.conn.execute_batch(
            "DELETE FROM fts_index;
             DELETE FROM memory_fts;
             INSERT INTO memory_fts(claim_id, assertion_id, subject, predicate, object, qualifiers,
                                    excerpt)
             SELECT c.id, a.id, se.canonical, c.predicate,
                    COALESCE(oe.canonical, c.object_literal, ''), c.qualifiers_json, ev.excerpt
             FROM assertions a
             JOIN claims c ON c.id = a.claim_id
             JOIN entities se ON se.id = c.subject_id
             LEFT JOIN entities oe ON oe.id = c.object_entity_id
             JOIN evidence ev ON ev.id = a.evidence_id
             WHERE a.status = 'active' AND ev.status = 'valid'
             ORDER BY a.id;
             INSERT INTO fts_index(assertion_id, rowid)
             SELECT assertion_id, rowid FROM memory_fts;",
        )?;
        Ok(self
            .engine
            .conn
            .query_row("SELECT COUNT(*) FROM fts_index", [], |row| row.get(0))?)
    }

    fn snapshot_export(&self, args: MemorySnapshotExportArgs) -> Result<Value> {
        let include_history = args.include_history.unwrap_or(false);
        let overwrite = args.overwrite.unwrap_or(false);
        let (relative, absolute) =
            self.snapshot_target(args.path.as_deref(), args.name.as_deref())?;
        if fs::symlink_metadata(&absolute).is_ok() && !overwrite {
            return Err(MemoryError::Conflict(format!(
                "snapshot already exists: {relative}; pass overwrite=true to replace it"
            )));
        }
        let entities: Vec<Value> = {
            let mut stmt = self
                .engine
                .conn
                .prepare("SELECT id, canonical, normalized, kind FROM entities ORDER BY id")?;
            stmt.query_map([], |row| {
                Ok(json!({
                    "id": row.get::<_, String>(0)?,
                    "canonical": row.get::<_, String>(1)?,
                    "normalized": row.get::<_, String>(2)?,
                    "kind": row.get::<_, Option<String>>(3)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?
        };
        let predicates: Vec<Value> = {
            let mut stmt = self
                .engine
                .conn
                .prepare("SELECT name, functional, description FROM predicates ORDER BY name")?;
            stmt.query_map([], |row| {
                Ok(json!({
                    "name": row.get::<_, String>(0)?,
                    "functional": row.get::<_, i64>(1)?,
                    "description": row.get::<_, Option<String>>(2)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?
        };
        #[allow(clippy::type_complexity)]
        let rows: Vec<(
            String,
            String,
            String,
            String,
            Option<String>,
            i64,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            i64,
            String,
            String,
            String,
            String,
            String,
            String,
            i64,
            i64,
        )> = {
            let mut stmt = self.engine.conn.prepare(
                "SELECT c.id, se.canonical, c.predicate, COALESCE(oe.canonical, ''),
                        c.object_literal, c.polarity, c.qualifiers_json, MIN(a.valid_from),
                        MIN(a.valid_until), MIN(a.observed_at), MAX(a.authority), MIN(a.method),
                        MIN(a.source_kind), MIN(d.path), MIN(ev.heading_path), MIN(ev.excerpt),
                        MIN(ev.excerpt_hash), MIN(ev.start_line), MIN(ev.end_line)
                 FROM claims c
                 JOIN entities se ON se.id = c.subject_id
                 LEFT JOIN entities oe ON oe.id = c.object_entity_id
                 JOIN assertions a ON a.claim_id = c.id AND a.status = 'active'
                 JOIN documents d ON d.id = a.document_id AND d.status = 'active'
                 JOIN evidence ev ON ev.id = a.evidence_id AND ev.status = 'valid'
                 GROUP BY c.id
                 ORDER BY c.id",
            )?;
            stmt.query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                    row.get(9)?,
                    row.get(10)?,
                    row.get(11)?,
                    row.get(12)?,
                    row.get(13)?,
                    row.get(14)?,
                    row.get(15)?,
                    row.get(16)?,
                    row.get(17)?,
                    row.get(18)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?
        };
        let mut claim_rows = Vec::new();
        for (
            id,
            subject,
            predicate,
            object,
            literal,
            polarity,
            qualifiers,
            valid_from,
            valid_until,
            observed_at,
            authority,
            method,
            source_kind,
            source_path,
            heading_path,
            excerpt,
            excerpt_hash,
            start_line,
            end_line,
        ) in rows
        {
            claim_rows.push(json!({
                "claim_id": id,
                "subject": subject,
                "predicate": predicate,
                "object": if object.is_empty() { Value::Null } else { json!(object) },
                "literal": literal,
                "polarity": polarity,
                "qualifiers": serde_json::from_str::<Value>(&qualifiers).unwrap_or(json!({})),
                "valid_from": valid_from,
                "valid_until": valid_until,
                "observed_at": observed_at,
                "authority": authority,
                "method": method,
                "source_kind": source_kind,
                "source_path": source_path,
                "heading_path": heading_path,
                "excerpt": excerpt,
                "excerpt_hash": excerpt_hash,
                "start_line": start_line,
                "end_line": end_line,
            }));
        }
        let history: Vec<Value> = if include_history {
            let mut stmt = self.engine.conn.prepare(
                "SELECT a.id, a.claim_id, a.status, a.method, a.authority, a.valid_from,
                        a.valid_until, a.observed_at, a.recorded_at, a.superseded_at, d.path
                 FROM assertions a JOIN documents d ON d.id = a.document_id
                 ORDER BY a.recorded_at, a.id",
            )?;
            stmt.query_map([], |row| {
                Ok(json!({
                    "assertion_id": row.get::<_, String>(0)?,
                    "claim_id": row.get::<_, String>(1)?,
                    "status": row.get::<_, String>(2)?,
                    "method": row.get::<_, String>(3)?,
                    "authority": row.get::<_, i64>(4)?,
                    "valid_from": row.get::<_, Option<String>>(5)?,
                    "valid_until": row.get::<_, Option<String>>(6)?,
                    "observed_at": row.get::<_, Option<String>>(7)?,
                    "recorded_at": row.get::<_, String>(8)?,
                    "superseded_at": row.get::<_, Option<String>>(9)?,
                    "source_path": row.get::<_, String>(10)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?
        } else {
            Vec::new()
        };
        let mut payload = Map::new();
        payload.insert("format".into(), json!("vaultorium-snapshot"));
        payload.insert("version".into(), json!(1));
        payload.insert("protocol_version".into(), json!(PROTOCOL_VERSION));
        payload.insert("schema_version".into(), json!(SCHEMA_VERSION));
        payload.insert("exported_at".into(), json!(self.engine.now()));
        payload.insert(
            "counts".into(),
            json!({
                "entities": entities.len(),
                "predicates": predicates.len(),
                "claims": claim_rows.len(),
                "history": history.len(),
            }),
        );
        payload.insert("entities".into(), Value::Array(entities));
        payload.insert("predicates".into(), Value::Array(predicates));
        payload.insert("claims".into(), Value::Array(claim_rows));
        if include_history {
            payload.insert("history".into(), Value::Array(history));
        }
        let payload = Value::Object(payload);
        let payload_hash = hash_str(&serde_json::to_string(&payload)?);
        let document = json!({"payload": payload, "payload_hash": payload_hash});
        let text = serde_json::to_string_pretty(&document)?;
        atomic_write_private(&absolute, text.as_bytes())?;
        let counts = document["payload"]["counts"].clone();
        self.engine.log_event(
            "snapshot_export",
            json!({"path": relative, "claims": counts["claims"], "history": counts["history"]}),
        )?;
        Ok(json!({
            "path": relative,
            "bytes": text.len(),
            "format": "vaultorium-snapshot",
            "version": 1,
            "payload_hash": payload_hash,
            "include_history": include_history,
            "counts": counts,
        }))
    }

    fn snapshot_import(&mut self, args: MemorySnapshotImportArgs) -> Result<Value> {
        let dry_run = args.dry_run.unwrap_or(false);
        let relative = self.validate_snapshot_path(&args.path)?;
        if !relative.ends_with(".json") {
            return Err(MemoryError::Invalid(
                "snapshot path must end with .json".into(),
            ));
        }
        let absolute = self.engine.root().join(&relative);
        let canonical_root = fs::canonicalize(self.engine.root())?;
        let canonical = fs::canonicalize(&absolute)
            .map_err(|_| MemoryError::Invalid(format!("snapshot not found: {relative}")))?;
        if !canonical.starts_with(&canonical_root) {
            return Err(MemoryError::Invalid(
                "snapshot path escapes the vault root".into(),
            ));
        }
        let metadata = fs::metadata(&canonical)?;
        if metadata.len() > 64 * 1024 * 1024 {
            return Err(MemoryError::Invalid(
                "snapshot is larger than 64 MiB".into(),
            ));
        }
        let text = fs::read_to_string(&canonical)?;
        let document: Value = serde_json::from_str(&text).map_err(|error| {
            MemoryError::Invalid(format!("snapshot is not valid JSON: {error}"))
        })?;
        let payload = document
            .get("payload")
            .cloned()
            .ok_or_else(|| MemoryError::Invalid("snapshot has no payload".into()))?;
        let expected_hash = document
            .get("payload_hash")
            .and_then(Value::as_str)
            .ok_or_else(|| MemoryError::Invalid("snapshot has no payload hash".into()))?;
        let actual_hash = hash_str(&serde_json::to_string(&payload)?);
        if actual_hash != expected_hash {
            return Err(MemoryError::Invalid(
                "snapshot payload hash does not match its contents".into(),
            ));
        }
        if payload.get("format").and_then(Value::as_str) != Some("vaultorium-snapshot") {
            return Err(MemoryError::Invalid("unsupported snapshot format".into()));
        }
        if payload.get("version").and_then(Value::as_i64) != Some(1) {
            return Err(MemoryError::Invalid(
                "unsupported snapshot version; this build reads version 1".into(),
            ));
        }
        let claims = payload
            .get("claims")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if claims.len() > 50_000 {
            return Err(MemoryError::Invalid(
                "snapshot holds more than 50000 claims".into(),
            ));
        }
        let mut block = String::from("```vaultorium\n");
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut written = 0usize;
        let mut skipped = 0usize;
        for claim in &claims {
            let subject = claim.get("subject").and_then(Value::as_str).unwrap_or("");
            let predicate = claim.get("predicate").and_then(Value::as_str).unwrap_or("");
            let object = claim.get("object").and_then(Value::as_str);
            let literal = claim.get("literal").and_then(Value::as_str);
            if subject.trim().is_empty() || predicate.trim().is_empty() {
                skipped += 1;
                continue;
            }
            if object.is_none() && literal.is_none() {
                skipped += 1;
                continue;
            }
            let identity = format!(
                "{subject}\u{1f}{predicate}\u{1f}{}\u{1f}{}",
                object.unwrap_or(""),
                literal.unwrap_or("")
            );
            if !seen.insert(identity) {
                skipped += 1;
                continue;
            }
            block.push_str(&format!("- subject: {}\n", yaml_scalar(subject)));
            block.push_str(&format!("  predicate: {}\n", yaml_scalar(predicate)));
            if let Some(literal) = literal {
                block.push_str(&format!("  literal: {}\n", yaml_scalar(literal)));
            } else if let Some(object) = object {
                block.push_str(&format!("  object: {}\n", yaml_scalar(object)));
            }
            if claim.get("polarity").and_then(Value::as_i64).unwrap_or(1) < 0 {
                block.push_str("  polarity: negative\n");
            }
            for field in ["valid_from", "valid_until", "observed_at"] {
                if let Some(value) = claim.get(field).and_then(Value::as_str) {
                    block.push_str(&format!("  {field}: {}\n", yaml_scalar(value)));
                }
            }
            if let Some(authority) = claim.get("authority").and_then(Value::as_i64) {
                block.push_str(&format!("  authority: {}\n", authority.clamp(0, 100)));
            }
            if let Some(qualifiers) = claim.get("qualifiers").and_then(Value::as_object)
                && !qualifiers.is_empty()
            {
                block.push_str("  qualifiers:\n");
                for (key, value) in qualifiers {
                    let value = value
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| serde_json::to_string(value).unwrap_or_default());
                    block.push_str(&format!(
                        "    {}: {}\n",
                        yaml_scalar(key),
                        yaml_scalar(&value)
                    ));
                }
            }
            written += 1;
        }
        block.push_str("```\n");
        let stem: String = Path::new(&relative)
            .file_stem()
            .map(|stem| {
                stem.to_string_lossy()
                    .chars()
                    .map(|character| {
                        if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
                        {
                            character
                        } else {
                            '-'
                        }
                    })
                    .collect()
            })
            .filter(|stem: &String| !stem.is_empty() && stem != "." && stem != "..")
            .unwrap_or_else(|| "snapshot".into());
        let short = &actual_hash[..12];
        let note_relative = format!(
            "{}/snapshots/imported/{}-{}.md",
            self.config.store_dir.trim_end_matches('/'),
            stem,
            short
        );
        if block.len() > self.config.max_note_bytes {
            return Err(MemoryError::Invalid(format!(
                "materialized snapshot is {} bytes; memory.max_note_bytes is {}",
                block.len(),
                self.config.max_note_bytes
            )));
        }
        if dry_run {
            return Ok(json!({
                "dry_run": true,
                "path": relative,
                "payload_hash": actual_hash,
                "claims": claims.len(),
                "writable": written,
                "skipped": skipped,
                "note_path": note_relative,
                "counts": payload.get("counts").cloned().unwrap_or(Value::Null),
            }));
        }
        if written == 0 {
            return Ok(json!({
                "dry_run": false,
                "path": relative,
                "note_path": note_relative,
                "payload_hash": actual_hash,
                "claims": claims.len(),
                "materialized": 0,
                "skipped": skipped,
            }));
        }
        let note_path = self.prepare_write_target(&note_relative)?;
        let note = format!(
            "---\ntitle: {}\nsource: {}\n---\n\n# Snapshot import\n\nMaterialized from `{}` ({}).\n\n{}",
            yaml_scalar(&format!("Snapshot import {stem}")),
            yaml_scalar(&relative),
            relative.replace('`', "'"),
            actual_hash,
            block
        );
        if note.len() > self.config.max_note_bytes {
            return Err(MemoryError::Invalid(format!(
                "materialized snapshot note is {} bytes; memory.max_note_bytes is {}",
                note.len(),
                self.config.max_note_bytes
            )));
        }
        atomic_write_private(&note_path, note.as_bytes())?;
        let report = self.ingest(false, false)?;
        let mut present = 0usize;
        let mut missing: Vec<String> = Vec::new();
        for claim in &claims {
            let claim_id = claim.get("claim_id").and_then(Value::as_str).unwrap_or("");
            if claim_id.is_empty() {
                continue;
            }
            let exists: Option<String> = self
                .engine
                .conn
                .query_row("SELECT id FROM claims WHERE id = ?1", [claim_id], |row| {
                    row.get(0)
                })
                .optional()?;
            if exists.is_some() {
                present += 1;
            } else if missing.len() < 20 {
                missing.push(claim_id.to_string());
            }
        }
        self.engine.log_event(
            "snapshot_import",
            json!({
                "path": relative,
                "claims": claims.len(),
                "materialized": written,
                "matched": present,
            }),
        )?;
        Ok(json!({
            "dry_run": false,
            "path": relative,
            "note_path": note_relative,
            "payload_hash": actual_hash,
            "claims": claims.len(),
            "materialized": written,
            "skipped": skipped,
            "matched_claim_ids": present,
            "missing_claim_ids": missing,
            "ingest": report,
        }))
    }

    /// Distinct scope qualifiers across active claims, with claim counts.
    /// Scopes are an advisory partition; nothing is hidden from retrieval
    /// unless a caller filters (see memory_search `scope`).
    fn scopes(&self) -> Result<Value> {
        let mut stmt = self.engine.conn.prepare(
            "SELECT json_extract(c.qualifiers_json, '$.scope'), COUNT(DISTINCT c.id)
             FROM claims c
             WHERE EXISTS (SELECT 1 FROM assertions a
                           WHERE a.claim_id = c.id AND a.status = 'active')
             GROUP BY json_extract(c.qualifiers_json, '$.scope')
             ORDER BY 2 DESC, 1",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, Option<String>>(0)?, row.get::<_, i64>(1)?))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let total: i64 = rows.iter().map(|(_, count)| count).sum();
        let mut scopes = Vec::new();
        let mut unscoped = 0i64;
        for (scope, count) in rows {
            match scope.filter(|scope| !scope.trim().is_empty()) {
                Some(scope) => scopes.push(json!({ "scope": scope, "claims": count })),
                None => unscoped = count,
            }
        }
        Ok(json!({
            "scopes": scopes,
            "unscoped": unscoped,
            "total_claims": total,
            "semantics": "scopes partition knowledge by the `scope` claim qualifier; retrieval defaults include every scope",
        }))
    }

    /// Retention report from policy qualifiers: expiry status of active claims
    /// and superseded assertions awaiting pruning. This never deletes.
    fn retention(&self, args: MemoryRetentionArgs) -> Result<Value> {
        let now = self.engine.now();
        let horizon = args
            .expiring_within
            .map(|secs| -> Result<String> {
                let secs = i64::try_from(secs)
                    .map_err(|_| MemoryError::Invalid("expiring_within out of range".into()))?;
                let delta = chrono::Duration::try_seconds(secs)
                    .ok_or_else(|| MemoryError::Invalid("expiring_within out of range".into()))?;
                let moment = time::parse_point(&now)? + delta;
                Ok(time::format(moment))
            })
            .transpose()?;
        let mut stmt = self
            .engine
            .conn
            .prepare("SELECT c.id, json_extract(c.qualifiers_json, '$.expires_at')
                 FROM claims c
                 WHERE EXISTS (SELECT 1 FROM assertions a WHERE a.claim_id = c.id AND a.status = 'active')")?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let mut expiring = Vec::new();
        let mut expired_count = 0usize;
        let mut expiring_count = 0usize;
        let mut lifetime_claims = 0usize;
        let mut scheduled_claims = 0usize;
        for (claim_id, expires) in rows {
            match expires.filter(|value| !value.trim().is_empty()) {
                None => lifetime_claims += 1,
                Some(raw) => {
                    scheduled_claims += 1;
                    let expires =
                        retrieval::expiry_instant(Some(raw.as_str())).unwrap_or(raw.clone());
                    if expires.as_str() <= now.as_str() {
                        expired_count += 1;
                    } else {
                        expiring_count += 1;
                        if let Some(horizon) = &horizon
                            && expires.as_str() <= horizon.as_str()
                            && expiring.len() < 100
                        {
                            expiring.push(json!({ "claim_id": claim_id, "expires_at": expires }));
                        }
                    }
                }
            }
        }
        let superseded: i64 = self.engine.conn.query_row(
            "SELECT COUNT(*) FROM assertions WHERE status = 'superseded'",
            [],
            |row| row.get(0),
        )?;
        Ok(json!({
            "active_claims_with_expiry": scheduled_claims,
            "expired": expired_count,
            "expiring": expiring_count,
            "no_expiry": lifetime_claims,
            "superseded_assertions": superseded,
            "window_expiring": expiring,
            "note": "expiry hides claims from default retrieval; superseded assertions are kept for audit, never pruned automatically",
        }))
    }

    fn validate_relative(&self, path: &str) -> Result<String> {
        let path = path.trim().replace('\\', "/");
        if path.is_empty() {
            return Err(MemoryError::Invalid("path is required".into()));
        }
        if path.contains('\0') || path.chars().any(char::is_control) {
            return Err(MemoryError::Invalid(
                "path must not contain control characters".into(),
            ));
        }
        if Path::new(&path).is_absolute() || path.starts_with('/') {
            return Err(MemoryError::Invalid(
                "path must be relative to the vault root".into(),
            ));
        }
        if path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
        {
            return Err(MemoryError::Invalid(
                "path must not contain empty, '.' or '..' segments".into(),
            ));
        }
        Ok(path)
    }

    /// Snapshot data is private knowledge. Keep it under the configured store
    /// directory, or at least out of hidden vault metadata and excluded trees.
    fn validate_snapshot_path(&self, path: &str) -> Result<String> {
        let relative = self.validate_relative(path)?;
        let store = self.config.store_dir.trim_matches('/');
        let in_store = relative == store || relative.starts_with(&format!("{store}/"));
        if !in_store {
            for part in relative.split('/') {
                if part.starts_with('.') {
                    return Err(MemoryError::Invalid(
                        "snapshot paths must not use hidden directories".into(),
                    ));
                }
                if self
                    .config
                    .exclude
                    .iter()
                    .any(|exclude| part == exclude.trim_matches('/'))
                {
                    return Err(MemoryError::Invalid(format!(
                        "snapshot path is excluded by vault policy: {part}"
                    )));
                }
            }
        }
        Ok(relative)
    }

    /// Create the parent directory one component at a time, refusing symlinks,
    /// and return a canonical target inside the vault root.
    fn prepare_write_target(&self, relative: &str) -> Result<PathBuf> {
        let relative = Path::new(relative);
        let file_name = relative
            .file_name()
            .ok_or_else(|| MemoryError::Invalid("target path has no file name".into()))?;
        let mut current = self.engine.root().to_path_buf();
        if let Some(parent) = relative.parent() {
            for component in parent.components() {
                let Component::Normal(part) = component else {
                    return Err(MemoryError::Invalid(
                        "target path must be vault-relative".into(),
                    ));
                };
                current.push(part);
                match fs::symlink_metadata(&current) {
                    Ok(metadata) => {
                        if metadata.file_type().is_symlink() {
                            return Err(MemoryError::Invalid(
                                "refusing to write through a symlink".into(),
                            ));
                        }
                        if !metadata.is_dir() {
                            return Err(MemoryError::Invalid(
                                "target parent is not a directory".into(),
                            ));
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        fs::create_dir(&current)?;
                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::PermissionsExt;
                            fs::set_permissions(&current, fs::Permissions::from_mode(0o700))?;
                        }
                    }
                    Err(error) => return Err(error.into()),
                }
            }
        }
        let parent = fs::canonicalize(&current)?;
        let canonical_root = fs::canonicalize(self.engine.root())?;
        if !parent.starts_with(&canonical_root) {
            return Err(MemoryError::Invalid(
                "snapshot path escapes the vault root".into(),
            ));
        }
        let target = parent.join(file_name);
        if let Ok(metadata) = fs::symlink_metadata(&target) {
            if metadata.file_type().is_symlink() {
                return Err(MemoryError::Invalid(
                    "refusing to write through a symlink".into(),
                ));
            }
            if metadata.is_dir() {
                return Err(MemoryError::Invalid(
                    "snapshot target is a directory".into(),
                ));
            }
        }
        Ok(target)
    }

    fn snapshot_target(&self, path: Option<&str>, name: Option<&str>) -> Result<(String, PathBuf)> {
        let relative = match path {
            Some(path) => {
                let relative = self.validate_snapshot_path(path)?;
                if relative.ends_with(".json") {
                    relative
                } else {
                    format!("{relative}.json")
                }
            }
            None => {
                let name = name
                    .map(|name| name.trim().to_string())
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| format!("snapshot-{}", self.engine.now().replace(':', "-")));
                let name = self.validate_relative(&name)?;
                let name = name.trim_end_matches(".json").to_string();
                format!(
                    "{}/snapshots/{name}.json",
                    self.config.store_dir.trim_end_matches('/')
                )
            }
        };
        let relative = self.validate_snapshot_path(&relative)?;
        let absolute = self.prepare_write_target(&relative)?;
        Ok((relative, absolute))
    }
}

struct ClaimRow {
    subject: String,
    predicate: String,
    object: String,
    qualifiers: BTreeMap<String, String>,
    polarity: i64,
}

fn object_args(
    object: &Option<String>,
    literal: &Option<String>,
) -> Result<(Option<String>, Option<String>)> {
    match (object, literal) {
        (Some(_), Some(_)) => Err(MemoryError::Invalid(
            "use object or literal, not both".into(),
        )),
        (None, None) => Err(MemoryError::Invalid("object or literal is required".into())),
        (Some(object), None) => Ok((Some(object.clone()), None)),
        (None, Some(literal)) => Ok((None, Some(literal.clone()))),
    }
}

fn object_repr_owned(entity_id: &str) -> String {
    format!("entity:{entity_id}")
}

fn search_params(args: &MemorySearchArgs) -> Result<SearchParams> {
    let status = args.status.clone().unwrap_or_else(|| "active".into());
    if !matches!(status.as_str(), "active" | "history" | "all") {
        return Err(MemoryError::Invalid(
            "status must be active, history or all".into(),
        ));
    }
    Ok(SearchParams {
        query: args.query.clone(),
        limit: args.limit.unwrap_or(10) as usize,
        as_of_valid: point(args.as_of.as_deref())?,
        as_of_knowledge: point(args.as_of_knowledge.as_deref())?,
        status,
        entity: args.entity.clone(),
        predicate: args.predicate.clone(),
        include_stale: args.include_stale.unwrap_or(false),
        explain: args.explain.unwrap_or(false),
        scope: args
            .scope
            .as_deref()
            .map(str::trim)
            .filter(|scope| !scope.is_empty())
            .map(str::to_string),
        include_global: args.include_global.unwrap_or(true),
        include_expired: args.include_expired.unwrap_or(false),
    })
}

fn wal_bytes(db_path: &Path) -> u64 {
    let mut path = db_path.as_os_str().to_os_string();
    path.push("-wal");
    fs::metadata(PathBuf::from(path))
        .map(|meta| meta.len())
        .unwrap_or(0)
}

/// Free-text arguments (`note`, `reason`, `summary`) are prose, not structured
/// input. Their content is written into a Markdown note that the ingest pass
/// scans for fenced claim blocks, so a quoted block would silently mint claims
/// with caller-chosen authority and method. Escaping a leading fence keeps the
/// text readable and inert.
fn neutralise_prose(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (index, line) in text.lines().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            out.push('\\');
        }
        out.push_str(line);
    }
    out
}

/// YAML resolves these bare words to a non-string value.
fn yaml_reserved_word(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "null"
            | "~"
            | "true"
            | "false"
            | "yes"
            | "no"
            | "on"
            | "off"
            | "y"
            | "n"
            | ".nan"
            | ".inf"
            | "-.inf"
            | "+.inf"
    )
}

/// A bare scalar that starts like a number can be re-typed by YAML
/// (`null`, `007`, `1_000`, `0x1f`, `1e3`).
fn yaml_numeric_like(value: &str) -> bool {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) if first.is_ascii_digit() => true,
        Some('+' | '-') => chars
            .next()
            .is_some_and(|next| next.is_ascii_digit() || next == '.'),
        Some('.') => value.len() > 1 && value.as_bytes()[1].is_ascii_digit(),
        _ => false,
    }
}

/// Quote a YAML scalar when a plain value could be misread.
fn yaml_scalar(value: &str) -> String {
    let plain = !value.is_empty()
        && !value.starts_with(' ')
        && !value.ends_with(' ')
        && !value.starts_with('-')
        && !value.starts_with('?')
        && !value.starts_with(':')
        && !value.contains(": ")
        && !value.contains(" #")
        && !yaml_reserved_word(value)
        && !yaml_numeric_like(value)
        && value.chars().all(|character| {
            character.is_alphanumeric()
                || matches!(
                    character,
                    ' ' | '_'
                        | '-'
                        | '.'
                        | '/'
                        | ':'
                        | '#'
                        | '@'
                        | '+'
                        | '('
                        | ')'
                        | ','
                        | '\''
                        | '&'
                        | '%'
                        | '!'
                        | '?'
                        | '*'
                        | '='
                        | '['
                        | ']'
                )
        });
    if plain {
        value.to_string()
    } else {
        let mut escaped = String::with_capacity(value.len() + 2);
        escaped.push('"');
        for character in value.chars() {
            match character {
                '\\' => escaped.push_str("\\\\"),
                '"' => escaped.push_str("\\\""),
                '\n' => escaped.push_str("\\n"),
                '\r' => escaped.push_str("\\r"),
                '\t' => escaped.push_str("\\t"),
                character if character.is_control() => {
                    use std::fmt::Write as _;
                    let _ = write!(escaped, "\\u{:04x}", character as u32);
                }
                character => escaped.push(character),
            }
        }
        escaped.push('"');
        escaped
    }
}

fn atomic_write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| MemoryError::Invalid("target path has no parent".into()))?;
    let temp = parent.join(format!(
        ".vaultorium-tmp-{}-{}",
        std::process::id(),
        SNAPSHOT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let parent_id = fs::canonicalize(parent)?;
    let result = (|| -> Result<()> {
        let mut file = options.open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        if fs::canonicalize(parent)? != parent_id {
            return Err(MemoryError::Invalid(
                "write target changed during the write".into(),
            ));
        }
        fs::rename(&temp, path)?;
        #[cfg(unix)]
        if let Ok(directory) = std::fs::File::open(parent) {
            let _ = directory.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

struct Cursor {
    query: String,
    budget: usize,
    as_of: Option<String>,
    offset: usize,
    plan_hash: String,
}

fn cursor_encode(
    query: &str,
    budget: usize,
    as_of: Option<&str>,
    offset: usize,
    plan_hash: &str,
) -> Result<String> {
    Ok(serde_json::to_string(&json!({
        "v": 1,
        "query": query,
        "budget": budget,
        "as_of": as_of,
        "offset": offset,
        "plan_hash": plan_hash,
    }))?)
}

fn cursor_decode(cursor: &str) -> Result<Cursor> {
    let invalid = || MemoryError::Invalid("invalid cursor".into());
    let value: Value = serde_json::from_str(cursor).map_err(|_| invalid())?;
    if value.get("v").and_then(Value::as_u64) != Some(1) {
        return Err(invalid());
    }
    Ok(Cursor {
        query: value
            .get("query")
            .and_then(Value::as_str)
            .ok_or_else(invalid)?
            .to_string(),
        budget: value
            .get("budget")
            .and_then(Value::as_u64)
            .ok_or_else(invalid)? as usize,
        as_of: value
            .get("as_of")
            .and_then(Value::as_str)
            .map(str::to_string),
        offset: value
            .get("offset")
            .and_then(Value::as_u64)
            .ok_or_else(invalid)? as usize,
        plan_hash: value
            .get("plan_hash")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    })
}

fn plan_hash(
    query: &str,
    budget: usize,
    as_of: Option<&str>,
    items: &[crate::model::ContextItem],
) -> String {
    let ids = items
        .iter()
        .map(|item| format!("{}:{}:{}", item.level, item.id, item.tokens))
        .collect::<Vec<_>>()
        .join(",");
    hash_parts(&[query, &budget.to_string(), as_of.unwrap_or(""), &ids])
}

fn contradiction_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": row.get::<_, String>(0)?,
        "claim_a": row.get::<_, String>(1)?,
        "assertion_a": row.get::<_, String>(2)?,
        "claim_b": row.get::<_, String>(3)?,
        "assertion_b": row.get::<_, String>(4)?,
        "kind": row.get::<_, String>(5)?,
        "status": row.get::<_, String>(6)?,
        "reason": row.get::<_, String>(7)?,
        "winner_assertion_id": row.get::<_, Option<String>>(8)?,
    }))
}
