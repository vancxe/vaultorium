use std::collections::BTreeMap;

use rusqlite::{OptionalExtension, params};

use crate::error::Result;
use crate::model::{EvidenceRef, EvolutionEntry, TimelineEntry};
use crate::storage::Engine;
use crate::text::normalize;

fn entity_id_for(engine: &Engine, name: &str) -> Result<Option<String>> {
    let normalized = normalize(name);
    let id: Option<String> = engine
        .conn
        .query_row(
            "SELECT entity_id FROM entity_aliases WHERE alias_normalized = ?1",
            [&normalized],
            |row| row.get(0),
        )
        .optional()?;
    Ok(id)
}

pub fn timeline(
    engine: &Engine,
    from: Option<&str>,
    to: Option<&str>,
    entity: Option<&str>,
    limit: usize,
) -> Result<Vec<TimelineEntry>> {
    let entity_id = match entity {
        Some(name) => entity_id_for(engine, name)?,
        None => None,
    };
    let limit = limit.clamp(1, 500) as i64;
    let mut stmt = engine.conn.prepare(
        "SELECT a.valid_from, a.recorded_at, a.status, a.claim_id, a.id,
                se.canonical, c.predicate, COALESCE(oe.canonical, c.object_literal, ''),
                ev.document_id, d.path, ev.heading_path, ev.excerpt, ev.excerpt_hash,
                ev.start_line, ev.end_line, ev.status
         FROM assertions a
         JOIN claims c ON c.id = a.claim_id
         JOIN entities se ON se.id = c.subject_id
         LEFT JOIN entities oe ON oe.id = c.object_entity_id
         JOIN evidence ev ON ev.id = a.evidence_id
         JOIN documents d ON d.id = a.document_id
         WHERE a.status IN ('active','superseded','stale')
           AND (?1 IS NULL OR COALESCE(a.valid_from, a.recorded_at) >= ?1)
           AND (?2 IS NULL OR COALESCE(a.valid_from, a.recorded_at) < ?2)
           AND (?3 IS NULL OR c.subject_id = ?3 OR c.object_entity_id = ?3)
         ORDER BY COALESCE(a.valid_from, a.recorded_at), a.id
         LIMIT ?4",
    )?;
    let mapped = stmt
        .query_map(params![from, to, entity_id, limit], |row| {
            Ok(TimelineEntry {
                at: row.get(0)?,
                knowledge_at: row.get(1)?,
                kind: "assertion".into(),
                claim_id: row.get(3)?,
                assertion_id: row.get(4)?,
                subject: row.get(5)?,
                predicate: row.get(6)?,
                object: row.get(7)?,
                status: row.get(2)?,
                evidence: EvidenceRef {
                    document_id: row.get(8)?,
                    path: row.get(9)?,
                    heading_path: row.get(10)?,
                    excerpt: row.get(11)?,
                    excerpt_hash: row.get(12)?,
                    start_line: row.get(13)?,
                    end_line: row.get(14)?,
                    status: row.get(15)?,
                },
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(mapped)
}

pub fn evolution(
    engine: &Engine,
    topic: Option<&str>,
    entity: Option<&str>,
    limit: usize,
) -> Result<Vec<EvolutionEntry>> {
    let topic = topic.map(normalize);
    let entity_id = match entity {
        Some(name) => entity_id_for(engine, name)?,
        None => None,
    };
    let limit = limit.clamp(1, 500);
    let mut stmt = engine.conn.prepare(
        "SELECT a.valid_from, a.valid_until, a.recorded_at, a.superseded_at, a.claim_id, a.id,
                COALESCE(oe.canonical, c.object_literal, ''), a.status, c.qualifiers_json,
                ev.document_id, d.path, ev.heading_path, ev.excerpt, ev.excerpt_hash,
                ev.start_line, ev.end_line, ev.status
         FROM assertions a
         JOIN claims c ON c.id = a.claim_id
         LEFT JOIN entities oe ON oe.id = c.object_entity_id
         JOIN evidence ev ON ev.id = a.evidence_id
         JOIN documents d ON d.id = a.document_id
         WHERE (?1 IS NULL OR c.subject_id = ?1 OR c.object_entity_id = ?1)
         ORDER BY COALESCE(a.valid_from, a.recorded_at), a.id
         LIMIT 5000",
    )?;
    let rows = stmt
        .query_map(params![entity_id], |row| {
            let entry = EvolutionEntry {
                valid_from: row.get(0)?,
                valid_until: row.get(1)?,
                recorded_at: row.get(2)?,
                superseded_at: row.get(3)?,
                claim_id: row.get(4)?,
                assertion_id: row.get(5)?,
                object: row.get(6)?,
                state: row.get(7)?,
                evidence: EvidenceRef {
                    document_id: row.get(9)?,
                    path: row.get(10)?,
                    heading_path: row.get(11)?,
                    excerpt: row.get(12)?,
                    excerpt_hash: row.get(13)?,
                    start_line: row.get(14)?,
                    end_line: row.get(15)?,
                    status: row.get(16)?,
                },
            };
            let qualifiers: String = row.get(8)?;
            Ok((entry, qualifiers))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut filtered = Vec::new();
    for (entry, qualifiers) in rows {
        if let Some(topic) = &topic {
            let qualifiers: BTreeMap<String, String> =
                serde_json::from_str(&qualifiers).unwrap_or_default();
            let matches = qualifiers.iter().any(|(key, value)| {
                key.eq_ignore_ascii_case("topic") && &normalize(value) == topic
            });
            if !matches {
                continue;
            }
        }
        filtered.push(entry);
        if filtered.len() >= limit {
            break;
        }
    }
    Ok(filtered)
}
