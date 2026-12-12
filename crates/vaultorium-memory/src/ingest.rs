use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::time::Instant;

use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use walkdir::WalkDir;

use crate::error::{MemoryError, Result};
use crate::identity;
use crate::parse::{ObjectValue, ParsedClaim, ParsedNote, parse_note};
use crate::storage::Engine;
use crate::text::{display, hash_bytes, hash_str, normalize, stable_id};

#[derive(Debug, Clone, Serialize)]
pub struct IngestOptions {
    pub prune: bool,
    pub force: bool,
    pub extensions: Vec<String>,
    pub exclude: Vec<String>,
    pub max_bytes: usize,
}

impl Default for IngestOptions {
    fn default() -> Self {
        Self {
            prune: true,
            force: false,
            extensions: vec![".md".into(), ".markdown".into()],
            exclude: vec![
                ".obsidian".into(),
                ".trash".into(),
                ".git".into(),
                ".vaultorium".into(),
            ],
            max_bytes: 8 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct IngestReport {
    pub documents_seen: usize,
    pub indexed: usize,
    pub unchanged: usize,
    pub renamed: usize,
    pub removed: usize,
    pub claims: usize,
    pub assertions: usize,
    pub superseded: usize,
    pub summaries_rebuilt: usize,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone)]
struct ScannedFile {
    rel_path: String,
    content_hash: String,
    bytes: usize,
    mtime_ns: i64,
    note: Option<ParsedNote>,
}

#[derive(Debug, Clone)]
struct DocRow {
    id: String,
    path: String,
    content_hash: String,
    status: String,
    mtime_ns: i64,
}

fn modified_ns(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| {
            (duration.as_secs() as i64)
                .saturating_mul(1_000_000_000)
                .saturating_add(duration.subsec_nanos() as i64)
        })
        .unwrap_or(0)
}

fn is_memory_store(rel_path: &str, store_prefix: &str) -> bool {
    rel_path == store_prefix || rel_path.starts_with(&format!("{store_prefix}/"))
}

fn source_kind(rel_path: &str, store_prefix: &str) -> &'static str {
    if is_memory_store(rel_path, store_prefix) {
        "agent_event"
    } else {
        "vault_note"
    }
}

fn keep_note(rel: &str, options: &IngestOptions, store_prefix: &str) -> bool {
    let excluded = options
        .exclude
        .iter()
        .any(|exclude| rel == *exclude || rel.starts_with(&format!("{exclude}/")))
        && !is_memory_store(rel, store_prefix);
    !excluded
        && options
            .extensions
            .iter()
            .any(|extension| rel.ends_with(extension))
}

fn scan_vault(
    root: &Path,
    options: &IngestOptions,
    store_prefix: &str,
) -> (Vec<ScannedFile>, Vec<String>) {
    let mut files = Vec::new();
    let mut errors = Vec::new();
    let mut entries: Vec<_> = WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_map(std::result::Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .collect();
    entries.sort_by_key(|entry| entry.path().to_path_buf());
    for entry in entries {
        let path = entry.path();
        let rel = match path.strip_prefix(root) {
            Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
            Err(_) => continue,
        };
        if !keep_note(&rel, options, store_prefix) {
            continue;
        }
        match entry.metadata() {
            Ok(metadata) if metadata.len() as usize > options.max_bytes => {
                errors.push(format!(
                    "{rel}: file is {} bytes, above the {} byte limit",
                    metadata.len(),
                    options.max_bytes
                ));
                continue;
            }
            Ok(_) => {}
            Err(error) => {
                errors.push(format!("{rel}: {error}"));
                continue;
            }
        }
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) => {
                errors.push(format!("{rel}: {error}"));
                continue;
            }
        };
        if bytes.len() > options.max_bytes {
            errors.push(format!(
                "{rel}: file is {} bytes, above the {} byte limit",
                bytes.len(),
                options.max_bytes
            ));
            continue;
        }
        let content_hash = hash_bytes(&bytes);
        let text = match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(_) => {
                errors.push(format!("{rel}: file is not valid UTF-8"));
                continue;
            }
        };
        let (note, error) = match parse_note(&rel, &text) {
            Ok(note) => (Some(note), None),
            Err(error) => (None, Some(error.to_string())),
        };
        if let Some(error) = &error {
            errors.push(error.clone());
        }
        files.push(ScannedFile {
            rel_path: rel,
            content_hash,
            bytes: text.len(),
            mtime_ns: modified_ns(path),
            note,
        });
    }
    (files, errors)
}

/// Cheap metadata probe used before read operations. Missing files are left to
/// `memory_status` and `memory_rebuild` so a transient mount cannot retract data.
pub fn needs_refresh(engine: &Engine, options: &IngestOptions, store_prefix: &str) -> Result<bool> {
    let mut stmt = engine
        .conn
        .prepare("SELECT path, mtime_ns, bytes, status FROM documents")?;
    let docs: HashMap<String, (i64, i64, String)> = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                (
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                ),
            ))
        })?
        .collect::<std::result::Result<HashMap<_, _>, _>>()?;
    for entry in WalkDir::new(&engine.root).follow_links(false) {
        let Ok(entry) = entry else {
            continue;
        };
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let rel = path
            .strip_prefix(&engine.root)
            .map(|rel| rel.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if !keep_note(&rel, options, store_prefix) {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.len() as usize > options.max_bytes {
            continue;
        }
        let mtime = modified_ns(path);
        match docs.get(&rel) {
            Some((stored_mtime, stored_bytes, status))
                if (status == "active" || status == "rejected")
                    && *stored_mtime == mtime
                    && *stored_bytes == metadata.len() as i64 => {}
            _ => return Ok(true),
        }
    }
    Ok(false)
}

fn load_docs(engine: &Engine) -> Result<Vec<DocRow>> {
    let mut stmt = engine
        .conn
        .prepare("SELECT id, path, content_hash, status, mtime_ns FROM documents ORDER BY path")?;
    let rows = stmt
        .query_map([], |row| {
            Ok(DocRow {
                id: row.get(0)?,
                path: row.get(1)?,
                content_hash: row.get(2)?,
                status: row.get(3)?,
                mtime_ns: row.get(4)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn update_path(
    engine: &mut Engine,
    doc_id: &str,
    rel_path: &str,
    content_hash: &str,
    mtime_ns: i64,
    now: &str,
) -> Result<()> {
    let tx = engine.conn.transaction()?;
    tx.execute(
        "UPDATE documents SET path = ?1, content_hash = ?2, mtime_ns = ?3,
                              status = 'active', deleted_at = NULL
         WHERE id = ?4",
        params![rel_path, content_hash, mtime_ns, doc_id],
    )?;
    tx.execute(
        "UPDATE document_paths SET to_at = ?1
         WHERE document_id = ?2 AND to_at IS NULL AND path <> ?3",
        params![now, doc_id, rel_path],
    )?;
    let open: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM document_paths WHERE document_id = ?1 AND path = ?2 AND to_at IS NULL",
            params![doc_id, rel_path],
            |row| row.get(0),
        )
        .optional()?;
    if open.is_none() {
        tx.execute(
            "INSERT OR IGNORE INTO document_paths(document_id, path, content_hash, from_at, to_at)
             VALUES(?1, ?2, ?3, ?4, NULL)",
            params![doc_id, rel_path, content_hash, now],
        )?;
    }
    tx.commit()?;
    Ok(())
}

struct IndexStats {
    claims: usize,
    assertions: usize,
    superseded: usize,
    affected_claims: Vec<String>,
}

fn index_note(
    engine: &mut Engine,
    doc_id: &str,
    file: &ScannedFile,
    note: &ParsedNote,
    store_prefix: &str,
    now: &str,
) -> Result<IndexStats> {
    let tx = engine.conn.transaction()?;
    tx.execute(
        "INSERT INTO documents(id, path, title, content_hash, revision, status, bytes, mtime_ns, first_seen_at, last_indexed_at)
         VALUES(?1, ?2, ?3, ?4, 1, 'active', ?5, ?6, ?7, ?7)
         ON CONFLICT(id) DO UPDATE SET
             path = excluded.path,
             title = excluded.title,
             content_hash = excluded.content_hash,
             revision = documents.revision + 1,
             status = 'active',
             bytes = excluded.bytes,
             mtime_ns = excluded.mtime_ns,
             last_indexed_at = excluded.last_indexed_at,
             deleted_at = NULL",
        params![
            doc_id,
            file.rel_path,
            note.title,
            file.content_hash,
            file.bytes as i64,
            file.mtime_ns,
            now
        ],
    )?;
    tx.execute(
        "UPDATE document_paths SET to_at = ?1
         WHERE document_id = ?2 AND to_at IS NULL AND path <> ?3",
        params![now, doc_id, file.rel_path],
    )?;
    let open: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM document_paths WHERE document_id = ?1 AND path = ?2 AND to_at IS NULL",
            params![doc_id, file.rel_path],
            |row| row.get(0),
        )
        .optional()?;
    if open.is_none() {
        tx.execute(
            "INSERT OR IGNORE INTO document_paths(document_id, path, content_hash, from_at, to_at)
             VALUES(?1, ?2, ?3, ?4, NULL)",
            params![doc_id, file.rel_path, file.content_hash, now],
        )?;
    }
    let revision_id = stable_id("rev_", &[doc_id, &file.content_hash]);
    tx.execute(
        "INSERT OR IGNORE INTO document_revisions(id, document_id, content_hash, indexed_at)
         VALUES(?1, ?2, ?3, ?4)",
        params![revision_id, doc_id, file.content_hash, now],
    )?;

    for predicate in &note.predicates {
        identity::upsert_predicate(
            &tx,
            &predicate.name,
            predicate.functional,
            predicate.description.as_deref(),
            now,
        )?;
    }

    for (alias, canonical) in &note.aliases {
        let entity = identity::resolve_entity(&tx, canonical, Some(doc_id), now)?;
        identity::upsert_alias(&tx, alias, &entity, Some(doc_id), now)?;
    }

    let mut desired: BTreeMap<String, String> = BTreeMap::new();
    let mut desired_evidence: HashSet<String> = HashSet::new();
    for claim in &note.claims {
        let (assertion, claim_id, evidence_id) = index_claim(
            &tx,
            doc_id,
            &revision_id,
            claim,
            &file.rel_path,
            store_prefix,
            now,
        )?;
        desired_evidence.insert(evidence_id);
        desired.insert(assertion, claim_id);
    }

    let mut superseded = 0;
    let mut stale: Vec<String> = Vec::new();
    let existing: Vec<(String, String)> = tx
        .prepare("SELECT id, claim_id FROM assertions WHERE document_id = ?1 AND status IN ('active','stale')")?
        .query_map([doc_id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    for (assertion, claim_id) in existing {
        if !desired.contains_key(&assertion) {
            tx.execute(
                "UPDATE assertions SET status = 'superseded', superseded_at = ?1 WHERE id = ?2",
                params![now, assertion],
            )?;
            crate::storage::delete_fts(&tx, &assertion)?;
            superseded += 1;
            stale.push(claim_id);
        }
    }
    let existing_evidence: Vec<String> = tx
        .prepare("SELECT id FROM evidence WHERE document_id = ?1 AND status = 'valid'")?
        .query_map([doc_id], |row| row.get(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    for evidence_id in existing_evidence {
        if !desired_evidence.contains(&evidence_id) {
            tx.execute(
                "UPDATE evidence SET status = 'historical' WHERE id = ?1",
                [&evidence_id],
            )?;
        }
    }
    tx.execute(
        "INSERT INTO events(at, kind, actor, document_id, detail_json)
         VALUES(?1, 'ingest', 'system', ?2, ?3)",
        params![
            now,
            doc_id,
            serde_json::json!({
                "path": file.rel_path,
                "claims": note.claims.len(),
                "assertions": desired.len(),
                "superseded": superseded,
            })
            .to_string()
        ],
    )?;
    tx.commit()?;
    for claim_id in &stale {
        crate::evidence::invalidate_summaries(engine, claim_id)?;
    }
    let mut affected: HashSet<String> = desired.values().cloned().collect();
    affected.extend(stale);
    Ok(IndexStats {
        claims: note.claims.len(),
        assertions: desired.len(),
        superseded,
        affected_claims: affected.into_iter().collect(),
    })
}

fn index_claim(
    tx: &rusqlite::Transaction<'_>,
    doc_id: &str,
    revision_id: &str,
    claim: &ParsedClaim,
    rel_path: &str,
    store_prefix: &str,
    now: &str,
) -> Result<(String, String, String)> {
    let subject = identity::resolve_entity(tx, &claim.subject, Some(doc_id), now)?;
    let predicate = normalize(&claim.predicate);
    if predicate.is_empty() {
        return Err(MemoryError::Invalid("predicate must not be empty".into()));
    }
    let (object_entity, object_literal) = match &claim.object {
        ObjectValue::Entity(name) => {
            let entity = identity::resolve_entity(tx, name, Some(doc_id), now)?;
            (Some(entity), None)
        }
        ObjectValue::Literal(value) => (None, Some(display(value))),
    };
    let object_repr = identity::object_repr(
        object_entity.as_ref().map(|entity| entity.id.as_str()),
        object_literal.as_deref(),
    );
    let key = identity::claim_key(
        &subject.id,
        &predicate,
        &object_repr,
        claim.polarity,
        &claim.qualifiers,
    );
    let claim_id = identity::claim_id(&key);
    let qualifiers_json = serde_json::to_string(&claim.qualifiers)?;
    tx.execute(
        "INSERT INTO claims(id, subject_id, predicate, object_entity_id, object_literal,
                            polarity, qualifiers_json, claim_key, created_at)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(id) DO NOTHING",
        params![
            claim_id,
            subject.id,
            predicate,
            object_entity.as_ref().map(|entity| entity.id.as_str()),
            object_literal,
            claim.polarity,
            qualifiers_json,
            key,
            now
        ],
    )?;
    let excerpt_hash = hash_str(&display(&claim.excerpt));
    let evidence_id = identity::evidence_id(doc_id, &excerpt_hash, &claim.heading_path);
    tx.execute(
        "INSERT INTO evidence(id, document_id, revision_id, heading_path, excerpt, excerpt_hash,
                              start_line, end_line, verified_at, status)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'valid')
         ON CONFLICT(id) DO UPDATE SET
             revision_id = excluded.revision_id,
             start_line = excluded.start_line,
             end_line = excluded.end_line,
             verified_at = excluded.verified_at,
             status = 'valid'",
        params![
            evidence_id,
            doc_id,
            revision_id,
            claim.heading_path,
            claim.excerpt,
            excerpt_hash,
            claim.start_line,
            claim.end_line,
            now
        ],
    )?;
    let assertion = identity::assertion_id(
        &claim_id,
        doc_id,
        &excerpt_hash,
        claim.valid_from.as_deref(),
        claim.valid_until.as_deref(),
        claim.polarity,
        &claim.method,
    );
    tx.execute(
        "INSERT INTO assertions(id, claim_id, document_id, evidence_id, source_kind, method,
                                authority, valid_from, valid_until, observed_at, recorded_at,
                                superseded_at, status)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, NULL, 'active')
         ON CONFLICT(id) DO UPDATE SET
             evidence_id = excluded.evidence_id,
             authority = excluded.authority,
             status = 'active',
             superseded_at = NULL",
        params![
            assertion,
            claim_id,
            doc_id,
            evidence_id,
            source_kind(rel_path, store_prefix),
            claim.method,
            claim.authority,
            claim.valid_from,
            claim.valid_until,
            claim.observed_at,
            now
        ],
    )?;
    crate::storage::delete_fts(tx, &assertion)?;
    tx.execute(
        "INSERT INTO memory_fts(claim_id, assertion_id, subject, predicate, object, qualifiers, excerpt)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            claim_id,
            assertion,
            subject.canonical,
            predicate,
            object_entity
                .as_ref()
                .map(|entity| entity.canonical.clone())
                .or_else(|| object_literal.clone())
                .unwrap_or_default(),
            serde_json::to_string(&claim.qualifiers)?,
            claim.excerpt
        ],
    )?;
    let rowid = tx.last_insert_rowid();
    tx.execute(
        "INSERT INTO fts_index(assertion_id, rowid) VALUES(?1, ?2)
         ON CONFLICT(assertion_id) DO UPDATE SET rowid = excluded.rowid",
        params![assertion, rowid],
    )?;
    Ok((assertion, claim_id, evidence_id))
}

fn delete_missing(engine: &mut Engine, doc_id: &str, now: &str) -> Result<(usize, Vec<String>)> {
    let tx = engine.conn.transaction()?;
    let mut stale_claims = Vec::new();
    let assertions: Vec<(String, String)> = tx
        .prepare("SELECT id, claim_id FROM assertions WHERE document_id = ?1 AND status IN ('active','stale')")?
        .query_map([doc_id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    for (assertion, claim_id) in &assertions {
        tx.execute(
            "UPDATE assertions SET status = 'retracted', superseded_at = ?1 WHERE id = ?2",
            params![now, assertion],
        )?;
        crate::storage::delete_fts(&tx, assertion)?;
        stale_claims.push(claim_id.clone());
    }
    tx.execute(
        "UPDATE evidence SET status = 'historical' WHERE document_id = ?1 AND status = 'valid'",
        [doc_id],
    )?;
    tx.execute(
        "UPDATE documents SET status = 'deleted', deleted_at = ?1 WHERE id = ?2",
        params![now, doc_id],
    )?;
    tx.execute(
        "UPDATE document_paths SET to_at = ?1 WHERE document_id = ?2 AND to_at IS NULL",
        params![now, doc_id],
    )?;
    tx.execute(
        "INSERT INTO events(at, kind, actor, document_id, detail_json)
         VALUES(?1, 'forget', 'system', ?2, '{\"reason\":\"source deleted\"}')",
        params![now, doc_id],
    )?;
    tx.commit()?;
    for claim_id in &stale_claims {
        crate::evidence::invalidate_summaries(engine, claim_id)?;
    }
    Ok((assertions.len(), stale_claims))
}

/// Scan the vault, reconcile identity, and update the derived index.
pub fn ingest(
    engine: &mut Engine,
    options: &IngestOptions,
    store_dir: &str,
) -> Result<IngestReport> {
    if options.force {
        engine.reset_content()?;
    }
    let trace = std::env::var("VAULTORIUM_INGEST_TRACE").is_ok();
    let total_started = Instant::now();
    let now = engine.now();
    let (files, scan_errors) = scan_vault(&engine.root, options, store_dir);
    if trace {
        eprintln!("[ingest] scan {} ms", total_started.elapsed().as_millis());
    }
    let mut report = IngestReport {
        documents_seen: files.len(),
        errors: scan_errors,
        ..IngestReport::default()
    };
    let mut affected_claims: Vec<String> = Vec::new();
    let docs = load_docs(engine)?;
    let by_path: HashMap<String, DocRow> = docs
        .iter()
        .map(|doc| (doc.path.clone(), doc.clone()))
        .collect();
    let by_id: HashMap<String, DocRow> = docs
        .iter()
        .map(|doc| (doc.id.clone(), doc.clone()))
        .collect();
    let scanned_paths: HashSet<&str> = files.iter().map(|file| file.rel_path.as_str()).collect();
    let mut missing: HashMap<String, DocRow> = docs
        .iter()
        .filter(|doc| doc.status == "active" && !scanned_paths.contains(doc.path.as_str()))
        .map(|doc| (doc.id.clone(), doc.clone()))
        .collect();

    #[derive(Clone)]
    struct Assigned {
        file: usize,
        doc_id: String,
        existing: Option<DocRow>,
    }

    let mut assigned: Vec<Option<Assigned>> = vec![None; files.len()];
    let mut pending: Vec<usize> = Vec::new();
    let mut frontmatter_ids: HashMap<String, String> = HashMap::new();
    for (index, file) in files.iter().enumerate() {
        if file.note.is_none() {
            continue;
        }
        if let Some(existing) = by_path.get(&file.rel_path) {
            assigned[index] = Some(Assigned {
                file: index,
                doc_id: existing.id.clone(),
                existing: Some(existing.clone()),
            });
            missing.remove(&existing.id);
            continue;
        }
        if let Some(fm_id) = file.note.as_ref().and_then(|note| note.id.clone()) {
            let doc_id = format!("docid_{fm_id}");
            if let Some(other) = frontmatter_ids.get(&doc_id) {
                report.errors.push(format!(
                    "{}: vaultorium.id {fm_id:?} is already used by {other}",
                    file.rel_path
                ));
                continue;
            }
            frontmatter_ids.insert(doc_id.clone(), file.rel_path.clone());
            if let Some(existing) = by_id.get(&doc_id) {
                assigned[index] = Some(Assigned {
                    file: index,
                    doc_id,
                    existing: Some(existing.clone()),
                });
                missing.remove(&existing.id);
            } else {
                assigned[index] = Some(Assigned {
                    file: index,
                    doc_id,
                    existing: None,
                });
            }
            continue;
        }
        pending.push(index);
    }

    // Rename reconciliation: only unambiguous content matches.
    let mut missing_by_hash: HashMap<String, Vec<DocRow>> = HashMap::new();
    for doc in missing.values() {
        missing_by_hash
            .entry(doc.content_hash.clone())
            .or_default()
            .push(doc.clone());
    }
    let mut pending_by_hash: HashMap<String, Vec<usize>> = HashMap::new();
    for &index in &pending {
        pending_by_hash
            .entry(files[index].content_hash.clone())
            .or_default()
            .push(index);
    }
    for (hash, new_files) in &pending_by_hash {
        if new_files.len() == 1
            && let Some(old_docs) = missing_by_hash.get(hash)
            && old_docs.len() == 1
        {
            let index = new_files[0];
            let doc = &old_docs[0];
            assigned[index] = Some(Assigned {
                file: index,
                doc_id: doc.id.clone(),
                existing: Some(doc.clone()),
            });
            missing.remove(&doc.id);
        }
    }

    let mut used_ids: HashSet<String> = by_id.keys().cloned().collect();
    for &index in &pending {
        if assigned[index].is_some() {
            continue;
        }
        let file = &files[index];
        let mut doc_id = format!("doc_{}", hash_str(&file.rel_path));
        if used_ids.contains(&doc_id) {
            doc_id = format!(
                "doc_{}",
                stable_id("", &[&file.rel_path, &file.content_hash])
            );
        }
        used_ids.insert(doc_id.clone());
        assigned[index] = Some(Assigned {
            file: index,
            doc_id,
            existing: None,
        });
    }

    // Files the parser rejected still get a row: without one, `needs_refresh`
    // sees them as new on every call and re-ingests the whole vault.
    for file in &files {
        if file.note.is_some() {
            continue;
        }
        let doc_id = by_path
            .get(&file.rel_path)
            .map(|doc| doc.id.clone())
            .unwrap_or_else(|| format!("doc_rej_{}", hash_str(&file.rel_path)));
        engine.conn.execute(
            "INSERT INTO documents(id, path, title, content_hash, revision, status, bytes, mtime_ns,
                                   first_seen_at, last_indexed_at)
             VALUES(?1, ?2, ?3, ?4, 1, 'rejected', ?5, ?6, ?7, ?7)
             ON CONFLICT(id) DO UPDATE SET
                 path = excluded.path,
                 content_hash = excluded.content_hash,
                 status = 'rejected',
                 bytes = excluded.bytes,
                 mtime_ns = excluded.mtime_ns,
                 last_indexed_at = excluded.last_indexed_at,
                 deleted_at = NULL",
            params![
                doc_id,
                file.rel_path,
                file.rel_path,
                file.content_hash,
                file.bytes as i64,
                file.mtime_ns,
                now
            ],
        )?;
    }

    for slot in assigned.into_iter().flatten() {
        let file = &files[slot.file];
        let Some(note) = &file.note else {
            continue;
        };
        let stored = slot.existing.as_ref();
        if let Some(existing) = stored {
            if existing.status == "active"
                && existing.path == file.rel_path
                && existing.content_hash == file.content_hash
            {
                if existing.mtime_ns != file.mtime_ns {
                    engine.conn.execute(
                        "UPDATE documents SET mtime_ns = ?1 WHERE id = ?2",
                        params![file.mtime_ns, slot.doc_id],
                    )?;
                }
                report.unchanged += 1;
                continue;
            }
            if existing.content_hash == file.content_hash {
                update_path(
                    engine,
                    &slot.doc_id,
                    &file.rel_path,
                    &file.content_hash,
                    file.mtime_ns,
                    &now,
                )?;
                report.renamed += 1;
                continue;
            }
        }
        match index_note(engine, &slot.doc_id, file, note, store_dir, &now) {
            Ok(stats) => {
                report.indexed += 1;
                report.claims += stats.claims;
                report.assertions += stats.assertions;
                report.superseded += stats.superseded;
                affected_claims.extend(stats.affected_claims);
            }
            Err(error) => report.errors.push(format!("{}: {error}", file.rel_path)),
        }
    }

    if options.prune {
        let mut removed = Vec::new();
        for doc in missing.values() {
            removed.push(doc.id.clone());
        }
        removed.sort();
        for doc_id in removed {
            match delete_missing(engine, &doc_id, &now) {
                Ok((count, claims)) => {
                    report.removed += count;
                    affected_claims.extend(claims);
                }
                Err(error) => report.errors.push(format!("{doc_id}: {error}")),
            }
        }
    }

    if trace {
        eprintln!(
            "[ingest] documents {} ms",
            total_started.elapsed().as_millis()
        );
    }
    crate::contradiction::recompute(engine)?;
    if trace {
        eprintln!(
            "[ingest] contradictions {} ms",
            total_started.elapsed().as_millis()
        );
    }
    report.summaries_rebuilt =
        crate::consolidation::rebuild_summaries_for_claims(engine, &affected_claims)?;
    if trace {
        eprintln!(
            "[ingest] summaries {} ms",
            total_started.elapsed().as_millis()
        );
    }
    engine.log_event(
        "ingest_complete",
        serde_json::json!({
            "documents_seen": report.documents_seen,
            "indexed": report.indexed,
            "removed": report.removed,
            "errors": report.errors.len(),
        }),
    )?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tempfile::tempdir;

    use super::*;
    use crate::time::{Clock, FixedClock};

    fn clock() -> Arc<dyn Clock> {
        let at = "2026-12-01T00:00:00Z".parse().unwrap();
        Arc::new(FixedClock(at))
    }

    #[test]
    fn rejected_note_does_not_force_constant_reingest() {
        let dir = tempdir().unwrap();
        std::fs::write(
            dir.path().join("bad.md"),
            "---\ntags: [unterminated\n---\nbody\n",
        )
        .unwrap();
        let mut engine = Engine::open(dir.path(), None, clock()).unwrap();
        let options = IngestOptions::default();
        let store = ".vaultorium";
        let report = ingest(&mut engine, &options, store).unwrap();
        assert!(!report.errors.is_empty(), "the note must be rejected");
        assert!(
            !needs_refresh(&engine, &options, store).unwrap(),
            "a rejected note must not keep the index permanently dirty"
        );

        // Fixing the note makes the next scan pick it up again.
        std::fs::write(dir.path().join("bad.md"), "---\ntags: [ok]\n---\nbody\n").unwrap();
        assert!(needs_refresh(&engine, &options, store).unwrap());
    }
}
