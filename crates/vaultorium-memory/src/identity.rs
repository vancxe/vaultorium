use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, params};

use crate::error::{MemoryError, Result};
use crate::model::EntityRecord;
use crate::text::{display, normalize, stable_id};

pub fn entity_id(normalized: &str) -> String {
    stable_id("ent_", &[normalized])
}

pub fn claim_key(
    subject_id: &str,
    predicate: &str,
    object: &str,
    polarity: i64,
    qualifiers: &BTreeMap<String, String>,
) -> String {
    let qualifiers = serde_json::to_string(qualifiers).unwrap_or_else(|_| "{}".into());
    stable_id(
        "",
        &[
            subject_id,
            predicate,
            object,
            &polarity.to_string(),
            &qualifiers,
        ],
    )
}

pub fn claim_id(key: &str) -> String {
    format!("claim_{key}")
}

pub fn evidence_id(document_id: &str, excerpt_hash: &str, heading_path: &str) -> String {
    stable_id("ev_", &[document_id, excerpt_hash, heading_path])
}

pub fn assertion_id(
    claim_id: &str,
    document_id: &str,
    excerpt_hash: &str,
    valid_from: Option<&str>,
    valid_until: Option<&str>,
    polarity: i64,
    method: &str,
) -> String {
    stable_id(
        "asrt_",
        &[
            claim_id,
            document_id,
            excerpt_hash,
            valid_from.unwrap_or("-"),
            valid_until.unwrap_or("-"),
            &polarity.to_string(),
            method,
        ],
    )
}

pub fn summary_id(level: i64, scope_kind: &str, scope_key: &str) -> String {
    stable_id("sum_", &[&level.to_string(), scope_kind, scope_key])
}

pub fn contradiction_id(a: &str, b: &str) -> String {
    let (first, second) = if a <= b { (a, b) } else { (b, a) };
    stable_id("cnt_", &[first, second])
}

pub fn object_repr(entity: Option<&str>, literal: Option<&str>) -> String {
    match (entity, literal) {
        (Some(entity), _) => format!("entity:{entity}"),
        (None, Some(literal)) => format!("literal:{}", normalize(literal)),
        (None, None) => "none".to_string(),
    }
}

pub fn resolve_entity(
    conn: &Connection,
    name: &str,
    source_document: Option<&str>,
    now: &str,
) -> Result<EntityRecord> {
    let normalized = normalize(name);
    if normalized.is_empty() {
        return Err(MemoryError::Invalid(
            "entity names must not be empty".into(),
        ));
    }
    if let Some(entity) = conn
        .query_row(
            "SELECT e.id, e.canonical, e.normalized, e.kind
             FROM entity_aliases a JOIN entities e ON e.id = a.entity_id
             WHERE a.alias_normalized = ?1",
            [&normalized],
            |row| {
                Ok(EntityRecord {
                    id: row.get(0)?,
                    canonical: row.get(1)?,
                    normalized: row.get(2)?,
                    kind: row.get(3)?,
                })
            },
        )
        .optional()?
    {
        return Ok(entity);
    }
    let id = entity_id(&normalized);
    let canonical = display(name);
    conn.execute(
        "INSERT OR IGNORE INTO entities(id, canonical, normalized, kind, created_at)
         VALUES(?1, ?2, ?3, NULL, ?4)",
        params![id, canonical, normalized, now],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO entity_aliases(alias_normalized, entity_id, source_document_id, created_at)
         VALUES(?1, ?2, ?3, ?4)",
        params![normalized, id, source_document, now],
    )?;
    Ok(EntityRecord {
        id,
        canonical: display(name),
        normalized,
        kind: None,
    })
}

pub fn upsert_alias(
    conn: &Connection,
    alias: &str,
    canonical_entity: &EntityRecord,
    source_document: Option<&str>,
    now: &str,
) -> Result<()> {
    let alias = normalize(alias);
    if alias.is_empty() || alias == canonical_entity.normalized {
        return Ok(());
    }
    let existing: Option<(String, String)> = conn
        .query_row(
            "SELECT a.entity_id, e.normalized FROM entity_aliases a
             JOIN entities e ON e.id = a.entity_id WHERE a.alias_normalized = ?1",
            [&alias],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    match existing {
        None => {
            conn.execute(
                "INSERT INTO entity_aliases(alias_normalized, entity_id, source_document_id, created_at)
                 VALUES(?1, ?2, ?3, ?4)",
                params![alias, canonical_entity.id, source_document, now],
            )?;
        }
        Some((existing_id, existing_normalized))
            if existing_id != canonical_entity.id
                && canonical_entity.normalized < existing_normalized =>
        {
            conn.execute(
                "UPDATE entity_aliases SET entity_id = ?1, source_document_id = ?2
                 WHERE alias_normalized = ?3",
                params![canonical_entity.id, source_document, alias],
            )?;
        }
        Some(_) => {}
    }
    Ok(())
}

pub fn upsert_predicate(
    conn: &Connection,
    name: &str,
    functional: bool,
    description: Option<&str>,
    now: &str,
) -> Result<()> {
    let name = normalize(name);
    if name.is_empty() {
        return Err(MemoryError::Invalid("predicate must not be empty".into()));
    }
    conn.execute(
        "INSERT INTO predicates(name, functional, description) VALUES(?1, ?2, ?3)
         ON CONFLICT(name) DO UPDATE SET
             functional = excluded.functional,
             description = COALESCE(predicates.description, excluded.description)",
        params![name, functional as i64, description],
    )?;
    let _ = now;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claim_key_is_order_independent_for_qualifiers() {
        let mut a = BTreeMap::new();
        a.insert("scope".into(), "core".into());
        a.insert("domain".into(), "infra".into());
        let mut b = BTreeMap::new();
        b.insert("domain".into(), "infra".into());
        b.insert("scope".into(), "core".into());
        assert_eq!(
            claim_key("ent_x", "uses", "entity:ent_y", 1, &a),
            claim_key("ent_x", "uses", "entity:ent_y", 1, &b)
        );
    }

    #[test]
    fn assertion_identity_is_content_addressed() {
        let one = assertion_id("claim_a", "doc_b", "hash", None, None, 1, "explicit");
        let two = assertion_id("claim_a", "doc_b", "hash", None, None, 1, "explicit");
        assert_eq!(one, two);
        assert_ne!(
            one,
            assertion_id("claim_a", "doc_b", "hash", None, None, 1, "corrected")
        );
    }
}
