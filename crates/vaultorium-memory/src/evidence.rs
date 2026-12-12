use std::fs;
use std::path::Path;

use rusqlite::params;

use crate::error::Result;
use crate::storage::Engine;
use crate::text::hash_bytes;

/// Read a path stored in the index without leaving the canonical vault root.
/// The stored path is data, not a capability: an absolute value or one with
/// `..` components must not become a host read, and a symlink out of the vault
/// is refused.
pub(crate) fn confined_read(root: &Path, rel: &str) -> Option<Vec<u8>> {
    let canonical_root = fs::canonicalize(root).ok()?;
    let path = fs::canonicalize(root.join(rel)).ok()?;
    if !path.starts_with(&canonical_root) {
        return None;
    }
    fs::read(path).ok()
}

/// Mark only summaries that depend on this claim as stale.
pub fn invalidate_summaries(engine: &Engine, claim_id: &str) -> Result<usize> {
    Ok(engine.conn.execute(
        "UPDATE summaries SET status = 'stale'
         WHERE status = 'active'
           AND id IN (SELECT summary_id FROM summary_dependencies WHERE claim_id = ?1)",
        [claim_id],
    )?)
}

/// Compare indexed content hashes with the files currently on disk.
/// A changed source makes its evidence and dependent assertions stale without
/// deleting history; the next ingest replaces them.
pub fn revalidate(engine: &mut Engine) -> Result<usize> {
    let now = engine.now();
    let docs: Vec<(String, String, String)> = {
        let mut stmt = engine
            .conn
            .prepare("SELECT id, path, content_hash FROM documents WHERE status = 'active'")?;
        stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?
    };
    let mut changed = 0;
    for (doc_id, rel_path, stored) in docs {
        let current = confined_read(engine.root(), &rel_path).map(|bytes| hash_bytes(&bytes));
        if current.as_deref() == Some(stored.as_str()) {
            continue;
        }
        changed += 1;
        let tx = engine.conn.transaction()?;
        let claims: Vec<String> = tx
            .prepare(
                "SELECT claim_id FROM assertions WHERE document_id = ?1 AND status = 'active'",
            )?
            .query_map([&doc_id], |row| row.get(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        tx.execute(
            "UPDATE evidence SET status = 'stale'
             WHERE document_id = ?1 AND status = 'valid'",
            [&doc_id],
        )?;
        tx.execute(
            "UPDATE assertions SET status = 'stale'
             WHERE document_id = ?1 AND status = 'active'",
            [&doc_id],
        )?;
        let stale: Vec<String> = tx
            .prepare("SELECT id FROM assertions WHERE document_id = ?1 AND status = 'stale'")?
            .query_map([&doc_id], |row| row.get(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for assertion in stale {
            crate::storage::delete_fts(&tx, &assertion)?;
        }
        tx.execute(
            "INSERT INTO events(at, kind, actor, document_id, detail_json)
             VALUES(?1, 'stale', 'system', ?2, '{\"reason\":\"source changed on disk\"}')",
            params![now, doc_id],
        )?;
        tx.commit()?;
        for claim_id in claims {
            invalidate_summaries(engine, &claim_id)?;
        }
    }
    Ok(changed)
}
