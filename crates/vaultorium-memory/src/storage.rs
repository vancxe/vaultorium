use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::{Value, json};

use crate::error::{MemoryError, Result};
use crate::text::hash_str;
use crate::time::{self, Clock};

pub const PROTOCOL_VERSION: i64 = 1;
pub const SCHEMA_VERSION: i64 = 3;

/// Delete an assertion's FTS row by its internal rowid. A plain
/// `DELETE ... WHERE assertion_id = ?` scans the whole FTS table.
pub(crate) fn delete_fts(conn: &rusqlite::Connection, assertion_id: &str) -> Result<()> {
    let rowid: Option<i64> = conn
        .query_row(
            "SELECT rowid FROM fts_index WHERE assertion_id = ?1",
            [assertion_id],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(rowid) = rowid {
        conn.execute("DELETE FROM memory_fts WHERE rowid = ?1", [rowid])?;
        conn.execute(
            "DELETE FROM fts_index WHERE assertion_id = ?1",
            [assertion_id],
        )?;
    }
    Ok(())
}

pub struct Engine {
    pub(crate) conn: Connection,
    pub(crate) root: PathBuf,
    pub(crate) db_path: PathBuf,
    pub(crate) clock: Arc<dyn Clock>,
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS documents (
    id TEXT PRIMARY KEY,
    path TEXT NOT NULL UNIQUE,
    title TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1,
    status TEXT NOT NULL DEFAULT 'active',
    bytes INTEGER NOT NULL DEFAULT 0,
    mtime_ns INTEGER NOT NULL DEFAULT 0,
    first_seen_at TEXT NOT NULL,
    last_indexed_at TEXT NOT NULL,
    deleted_at TEXT
);
CREATE TABLE IF NOT EXISTS document_paths (
    document_id TEXT NOT NULL REFERENCES documents(id),
    path TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    from_at TEXT NOT NULL,
    to_at TEXT,
    PRIMARY KEY (document_id, path, from_at)
);
CREATE TABLE IF NOT EXISTS document_revisions (
    id TEXT PRIMARY KEY,
    document_id TEXT NOT NULL REFERENCES documents(id),
    content_hash TEXT NOT NULL,
    indexed_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS entities (
    id TEXT PRIMARY KEY,
    canonical TEXT NOT NULL,
    normalized TEXT NOT NULL UNIQUE,
    kind TEXT,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS entity_aliases (
    alias_normalized TEXT PRIMARY KEY,
    entity_id TEXT NOT NULL REFERENCES entities(id),
    source_document_id TEXT,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS predicates (
    name TEXT PRIMARY KEY,
    functional INTEGER NOT NULL DEFAULT 0,
    description TEXT
);
CREATE TABLE IF NOT EXISTS claims (
    id TEXT PRIMARY KEY,
    subject_id TEXT NOT NULL REFERENCES entities(id),
    predicate TEXT NOT NULL,
    object_entity_id TEXT REFERENCES entities(id),
    object_literal TEXT,
    polarity INTEGER NOT NULL DEFAULT 1,
    qualifiers_json TEXT NOT NULL DEFAULT '{}',
    claim_key TEXT NOT NULL UNIQUE,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS evidence (
    id TEXT PRIMARY KEY,
    document_id TEXT NOT NULL REFERENCES documents(id),
    revision_id TEXT NOT NULL,
    heading_path TEXT NOT NULL,
    excerpt TEXT NOT NULL,
    excerpt_hash TEXT NOT NULL,
    start_line INTEGER NOT NULL,
    end_line INTEGER NOT NULL,
    verified_at TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'valid'
);
CREATE TABLE IF NOT EXISTS assertions (
    id TEXT PRIMARY KEY,
    claim_id TEXT NOT NULL REFERENCES claims(id),
    document_id TEXT NOT NULL REFERENCES documents(id),
    evidence_id TEXT NOT NULL REFERENCES evidence(id),
    source_kind TEXT NOT NULL,
    method TEXT NOT NULL,
    authority INTEGER NOT NULL,
    valid_from TEXT,
    valid_until TEXT,
    observed_at TEXT,
    recorded_at TEXT NOT NULL,
    superseded_at TEXT,
    status TEXT NOT NULL DEFAULT 'active'
);
CREATE VIRTUAL TABLE IF NOT EXISTS memory_fts USING fts5(
    claim_id UNINDEXED,
    assertion_id UNINDEXED,
    subject,
    predicate,
    object,
    qualifiers,
    excerpt,
    tokenize = 'unicode61 remove_diacritics 2'
);
CREATE TABLE IF NOT EXISTS fts_index (
    assertion_id TEXT PRIMARY KEY,
    rowid INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS contradictions (
    id TEXT PRIMARY KEY,
    claim_a TEXT NOT NULL,
    assertion_a TEXT NOT NULL,
    claim_b TEXT NOT NULL,
    assertion_b TEXT NOT NULL,
    kind TEXT NOT NULL,
    status TEXT NOT NULL,
    overlap_from TEXT,
    overlap_until TEXT,
    detected_at TEXT NOT NULL,
    winner_assertion_id TEXT,
    reason TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS belief_revisions (
    winner_claim_id TEXT NOT NULL,
    loser_claim_id TEXT NOT NULL,
    at TEXT NOT NULL,
    reason TEXT NOT NULL,
    PRIMARY KEY (winner_claim_id, loser_claim_id)
);
CREATE TABLE IF NOT EXISTS summaries (
    id TEXT PRIMARY KEY,
    level INTEGER NOT NULL,
    scope_kind TEXT NOT NULL,
    scope_key TEXT NOT NULL,
    parent_id TEXT,
    text TEXT NOT NULL,
    token_estimate INTEGER NOT NULL,
    children_json TEXT NOT NULL,
    dependency_hash TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'active',
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS summary_dependencies (
    summary_id TEXT NOT NULL REFERENCES summaries(id),
    claim_id TEXT NOT NULL,
    dependency_hash TEXT NOT NULL,
    PRIMARY KEY (summary_id, claim_id)
);
CREATE TABLE IF NOT EXISTS events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    at TEXT NOT NULL,
    kind TEXT NOT NULL,
    actor TEXT NOT NULL,
    document_id TEXT,
    claim_id TEXT,
    assertion_id TEXT,
    detail_json TEXT NOT NULL DEFAULT '{}'
);
CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY,
    actor TEXT NOT NULL,
    title TEXT,
    status TEXT NOT NULL DEFAULT 'open',
    opened_at TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    closed_at TEXT,
    context_budget INTEGER NOT NULL DEFAULT 2000,
    metadata_json TEXT NOT NULL DEFAULT '{}'
);
CREATE TABLE IF NOT EXISTS session_checkpoints (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id),
    at TEXT NOT NULL,
    note_path TEXT NOT NULL,
    document_id TEXT,
    summary TEXT NOT NULL,
    claim_ids_json TEXT NOT NULL DEFAULT '[]',
    labels_json TEXT NOT NULL DEFAULT '[]'
);
CREATE INDEX IF NOT EXISTS idx_assertions_claim ON assertions(claim_id);
CREATE INDEX IF NOT EXISTS idx_assertions_document ON assertions(document_id);
CREATE INDEX IF NOT EXISTS idx_assertions_status ON assertions(status);
CREATE INDEX IF NOT EXISTS idx_assertions_valid ON assertions(valid_from, valid_until);
CREATE INDEX IF NOT EXISTS idx_assertions_recorded ON assertions(recorded_at, superseded_at);
CREATE INDEX IF NOT EXISTS idx_evidence_document ON evidence(document_id);
CREATE INDEX IF NOT EXISTS idx_summary_deps_claim ON summary_dependencies(claim_id);
CREATE INDEX IF NOT EXISTS idx_contradictions_status ON contradictions(status);
CREATE INDEX IF NOT EXISTS idx_checkpoints_session ON session_checkpoints(session_id, at);
CREATE INDEX IF NOT EXISTS idx_sessions_status ON sessions(status, opened_at);
"#;

/// True when a SQLite error means the database file itself is unusable, as
/// opposed to a transient condition that must surface to the caller. Only the
/// first class may discard and rebuild the derived index.
fn is_unusable_database(error: &rusqlite::Error) -> bool {
    matches!(
        error,
        rusqlite::Error::SqliteFailure(code, _)
            if matches!(
                code.code,
                rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase
            )
    )
}

impl Engine {
    pub fn open(
        root: impl AsRef<Path>,
        index_path: Option<PathBuf>,
        clock: Arc<dyn Clock>,
    ) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        let db_path = index_path.unwrap_or_else(|| root.join(".vaultorium").join("memory.sqlite3"));
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        match Self::open_once(root.clone(), db_path.clone(), clock.clone()) {
            Ok(engine) => Ok(engine),
            Err(MemoryError::Db(error)) if is_unusable_database(&error) => {
                // The index is derived. A corrupt or non-database file is
                // discarded and rebuilt from Markdown on the next ingest.
                // Transient failures (busy, locked, permission, read-only) are
                // returned instead: deleting a healthy index under contention
                // would silently destroy knowledge.
                let _ = std::fs::remove_file(&db_path);
                let _ = std::fs::remove_file(format!("{}-wal", db_path.display()));
                let _ = std::fs::remove_file(format!("{}-shm", db_path.display()));
                Self::open_once(root, db_path, clock)
            }
            Err(error) => Err(error),
        }
    }

    /// Open an existing index without write access. Used for read-only vaults
    /// and recall-only deployments; the caller must reject mutating operations
    /// before dispatch.
    pub fn open_read_only(
        root: impl AsRef<Path>,
        index_path: Option<PathBuf>,
        clock: Arc<dyn Clock>,
    ) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        let db_path = index_path.unwrap_or_else(|| root.join(".vaultorium").join("memory.sqlite3"));
        if !db_path.is_file() {
            return Err(MemoryError::Conflict(
                "memory index is not initialized; run a writable Vaultorium process once to build it"
                    .into(),
            ));
        }
        let conn = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "query_only", true)?;
        let engine = Self {
            conn,
            root,
            db_path,
            clock,
        };
        let version: i64 = engine
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version != SCHEMA_VERSION {
            return Err(MemoryError::Conflict(format!(
                "memory index schema {version} is not readable; expected {SCHEMA_VERSION}; run a writable Vaultorium process to rebuild it"
            )));
        }
        Ok(engine)
    }

    fn open_once(root: PathBuf, db_path: PathBuf, clock: Arc<dyn Clock>) -> Result<Self> {
        let engine = Self {
            conn: Self::connect(&db_path)?,
            root,
            db_path,
            clock,
        };
        engine.init_schema()?;
        Ok(engine)
    }

    fn connect(db_path: &Path) -> Result<Connection> {
        let conn = Connection::open_with_flags(
            db_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        )?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        // The index is derived from Markdown and rebuildable. Skipping fsync
        // keeps bulk ingestion fast; a corrupt file is discarded above.
        conn.pragma_update(None, "synchronous", 0)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        Ok(conn)
    }

    fn init_schema(&self) -> Result<()> {
        self.conn.execute_batch(SCHEMA)?;
        let has_mtime = self
            .conn
            .prepare("PRAGMA table_info(documents)")?
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<std::result::Result<Vec<_>, _>>()?
            .iter()
            .any(|column| column == "mtime_ns");
        if !has_mtime {
            self.conn.execute(
                "ALTER TABLE documents ADD COLUMN mtime_ns INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        self.conn.execute(
            "INSERT OR IGNORE INTO fts_index(assertion_id, rowid)
             SELECT assertion_id, rowid FROM memory_fts",
            [],
        )?;
        let version: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap_or(0);
        if version > SCHEMA_VERSION {
            return Err(MemoryError::Conflict(format!(
                "database schema {version} is newer than supported {SCHEMA_VERSION}"
            )));
        }
        self.conn
            .pragma_update(None, "user_version", SCHEMA_VERSION)?;
        self.conn.execute(
            "INSERT INTO meta(key, value) VALUES('schema_version', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [SCHEMA_VERSION.to_string()],
        )?;
        Ok(())
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn now(&self) -> String {
        time::now(self.clock.as_ref())
    }

    pub fn db_bytes(&self) -> u64 {
        std::fs::metadata(&self.db_path)
            .map(|meta| meta.len())
            .unwrap_or(0)
    }

    pub fn fts5_available(&self) -> bool {
        self.conn
            .query_row(
                "SELECT name FROM sqlite_master WHERE name = 'memory_fts'",
                [],
                |row| row.get::<_, String>(0),
            )
            .is_ok()
    }

    pub fn integrity_ok(&self) -> bool {
        self.conn
            .query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))
            .map(|value| value == "ok")
            .unwrap_or(false)
    }

    pub fn reset_content(&mut self) -> Result<()> {
        let tx = self.conn.transaction()?;
        // Sessions and checkpoints are recorded state, not derivable from the
        // Markdown, so a content reset leaves them alone.
        for table in [
            "summary_dependencies",
            "summaries",
            "contradictions",
            "belief_revisions",
            "fts_index",
            "memory_fts",
            "assertions",
            "evidence",
            "claims",
            "entity_aliases",
            "predicates",
            "entities",
            "document_revisions",
            "document_paths",
            "documents",
        ] {
            tx.execute(&format!("DELETE FROM {table}"), [])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn log_event(&self, kind: &str, detail: Value) -> Result<()> {
        self.conn.execute(
            "INSERT INTO events(at, kind, actor, detail_json) VALUES(?1, ?2, 'system', ?3)",
            rusqlite::params![self.now(), kind, serde_json::to_string(&detail)?],
        )?;
        Ok(())
    }

    /// Active, rebuild-comparable projection. History timestamps are excluded.
    pub fn logical_hash(&self) -> Result<String> {
        let mut snapshot = serde_json::Map::new();
        snapshot.insert("protocol_version".into(), json!(PROTOCOL_VERSION));
        snapshot.insert("schema_version".into(), json!(SCHEMA_VERSION));
        snapshot.insert("documents".into(), self.rows_documents()?);
        snapshot.insert("entities".into(), self.rows_entities()?);
        snapshot.insert("claims".into(), self.rows_claims()?);
        snapshot.insert("evidence".into(), self.rows_evidence()?);
        snapshot.insert("assertions".into(), self.rows_assertions()?);
        snapshot.insert("contradictions".into(), self.rows_contradictions()?);
        snapshot.insert("summaries".into(), self.rows_summaries()?);
        let text = serde_json::to_string(&Value::Object(snapshot))?;
        Ok(hash_str(&text))
    }

    pub fn logical_snapshot(&self) -> Result<Value> {
        Ok(json!({
            "documents": self.rows_documents()?,
            "entities": self.rows_entities()?,
            "claims": self.rows_claims()?,
            "evidence": self.rows_evidence()?,
            "assertions": self.rows_assertions()?,
            "contradictions": self.rows_contradictions()?,
            "summaries": self.rows_summaries()?,
        }))
    }

    fn rows_documents(&self) -> Result<Value> {
        let mut stmt = self.conn.prepare(
            "SELECT id, path, title, content_hash, status FROM documents WHERE status='active' ORDER BY id",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok(json!({
                    "id": row.get::<_, String>(0)?,
                    "path": row.get::<_, String>(1)?,
                    "title": row.get::<_, String>(2)?,
                    "content_hash": row.get::<_, String>(3)?,
                    "status": row.get::<_, String>(4)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(Value::Array(rows))
    }

    fn rows_entities(&self) -> Result<Value> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, canonical, normalized FROM entities ORDER BY id")?;
        let rows = stmt
            .query_map([], |row| {
                Ok(json!({
                    "id": row.get::<_, String>(0)?,
                    "canonical": row.get::<_, String>(1)?,
                    "normalized": row.get::<_, String>(2)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(Value::Array(rows))
    }

    fn rows_claims(&self) -> Result<Value> {
        let mut stmt = self.conn.prepare(
            "SELECT id, subject_id, predicate, object_entity_id, object_literal, polarity,
                    qualifiers_json, claim_key
             FROM claims ORDER BY id",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok(json!({
                    "id": row.get::<_, String>(0)?,
                    "subject_id": row.get::<_, String>(1)?,
                    "predicate": row.get::<_, String>(2)?,
                    "object_entity_id": row.get::<_, Option<String>>(3)?,
                    "object_literal": row.get::<_, Option<String>>(4)?,
                    "polarity": row.get::<_, i64>(5)?,
                    "qualifiers": row.get::<_, String>(6)?,
                    "claim_key": row.get::<_, String>(7)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(Value::Array(rows))
    }

    fn rows_evidence(&self) -> Result<Value> {
        let mut stmt = self.conn.prepare(
            "SELECT id, document_id, heading_path, excerpt_hash, start_line, end_line, status
             FROM evidence WHERE status IN ('valid','historical') ORDER BY id",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok(json!({
                    "id": row.get::<_, String>(0)?,
                    "document_id": row.get::<_, String>(1)?,
                    "heading_path": row.get::<_, String>(2)?,
                    "excerpt_hash": row.get::<_, String>(3)?,
                    "start_line": row.get::<_, i64>(4)?,
                    "end_line": row.get::<_, i64>(5)?,
                    "status": row.get::<_, String>(6)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(Value::Array(rows))
    }

    fn rows_assertions(&self) -> Result<Value> {
        let mut stmt = self.conn.prepare(
            "SELECT id, claim_id, document_id, evidence_id, source_kind, method, authority,
                    valid_from, valid_until, observed_at, status
             FROM assertions WHERE status='active' ORDER BY id",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok(json!({
                    "id": row.get::<_, String>(0)?,
                    "claim_id": row.get::<_, String>(1)?,
                    "document_id": row.get::<_, String>(2)?,
                    "evidence_id": row.get::<_, String>(3)?,
                    "source_kind": row.get::<_, String>(4)?,
                    "method": row.get::<_, String>(5)?,
                    "authority": row.get::<_, i64>(6)?,
                    "valid_from": row.get::<_, Option<String>>(7)?,
                    "valid_until": row.get::<_, Option<String>>(8)?,
                    "observed_at": row.get::<_, Option<String>>(9)?,
                    "status": row.get::<_, String>(10)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(Value::Array(rows))
    }

    fn rows_contradictions(&self) -> Result<Value> {
        let mut stmt = self.conn.prepare(
            "SELECT id, claim_a, assertion_a, claim_b, assertion_b, kind, status,
                    winner_assertion_id, reason
             FROM contradictions ORDER BY id",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok(json!({
                    "id": row.get::<_, String>(0)?,
                    "claim_a": row.get::<_, String>(1)?,
                    "assertion_a": row.get::<_, String>(2)?,
                    "claim_b": row.get::<_, String>(3)?,
                    "assertion_b": row.get::<_, String>(4)?,
                    "kind": row.get::<_, String>(5)?,
                    "status": row.get::<_, String>(6)?,
                    "winner_assertion_id": row.get::<_, Option<String>>(7)?,
                    "reason": row.get::<_, String>(8)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(Value::Array(rows))
    }

    fn rows_summaries(&self) -> Result<Value> {
        let mut stmt = self.conn.prepare(
            "SELECT id, level, scope_kind, scope_key, text, token_estimate,
                    dependency_hash, status, children_json
             FROM summaries WHERE status='active' ORDER BY id",
        )?;
        let rows = stmt
            .query_map([], |row| {
                let children: String = row.get(8)?;
                Ok(json!({
                    "id": row.get::<_, String>(0)?,
                    "level": row.get::<_, i64>(1)?,
                    "scope_kind": row.get::<_, String>(2)?,
                    "scope_key": row.get::<_, String>(3)?,
                    "text": row.get::<_, String>(4)?,
                    "tokens": row.get::<_, i64>(5)?,
                    "dependency_hash": row.get::<_, String>(6)?,
                    "status": row.get::<_, String>(7)?,
                    "children": serde_json::from_str::<Value>(&children).unwrap_or(Value::Array(Vec::new())),
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(Value::Array(rows))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::SystemClock;

    #[test]
    fn corrupt_index_is_replaced_and_reopened() {
        let dir = std::env::temp_dir().join(format!(
            "vaultorium-corrupt-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let clock = Arc::new(SystemClock);
        {
            let engine = Engine::open(&dir, None, clock.clone()).unwrap();
            drop(engine);
        }
        std::fs::write(dir.join(".vaultorium/memory.sqlite3"), b"not a database").unwrap();
        let engine = Engine::open(&dir, None, clock).unwrap();
        let documents: i64 = engine
            .conn
            .query_row("SELECT count(*) FROM documents", [], |row| row.get(0))
            .unwrap();
        assert_eq!(documents, 0);
        drop(engine);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn transient_errors_never_discard_the_index() {
        use rusqlite::ffi;

        let failure = |code: std::os::raw::c_int| {
            rusqlite::Error::SqliteFailure(ffi::Error::new(code), Some("test".into()))
        };
        assert!(!is_unusable_database(&failure(ffi::SQLITE_BUSY)));
        assert!(!is_unusable_database(&failure(ffi::SQLITE_LOCKED)));
        assert!(!is_unusable_database(&failure(ffi::SQLITE_READONLY)));
        assert!(!is_unusable_database(&failure(ffi::SQLITE_PERM)));
        assert!(is_unusable_database(&failure(ffi::SQLITE_CORRUPT)));
        assert!(is_unusable_database(&failure(ffi::SQLITE_NOTADB)));
    }
}
