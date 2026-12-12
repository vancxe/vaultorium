use std::collections::{BTreeMap, HashMap};

use rusqlite::{OptionalExtension, params};
use serde_json::json;

use crate::error::Result;
use crate::identity;
use crate::storage::Engine;
use crate::text::normalize;
use crate::time::{Overlap, overlap};

const MAX_GROUP: usize = 256;

struct Row {
    assertion: String,
    claim: String,
    subject: String,
    predicate: String,
    qualifiers: String,
    object: String,
    polarity: i64,
    valid_from: Option<String>,
    valid_until: Option<String>,
    method: String,
    authority: i64,
}

fn winner(engine: &Engine, a: &Row, b: &Row) -> Result<Option<String>> {
    let found: Option<String> = engine
        .conn
        .query_row(
            "SELECT winner_claim_id FROM belief_revisions
             WHERE (winner_claim_id = ?1 AND loser_claim_id = ?2)
                OR (winner_claim_id = ?2 AND loser_claim_id = ?1)",
            params![a.claim, b.claim],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.map(|winner| {
        if winner == a.claim {
            a.assertion.clone()
        } else {
            b.assertion.clone()
        }
    }))
}

fn overlap_bounds(a: &Row, b: &Row) -> (Option<String>, Option<String>) {
    let from = match (&a.valid_from, &b.valid_from) {
        (Some(a), Some(b)) => Some(a.max(b).clone()),
        (Some(a), None) => Some(a.clone()),
        (None, Some(b)) => Some(b.clone()),
        (None, None) => None,
    };
    let until = match (&a.valid_until, &b.valid_until) {
        (Some(a), Some(b)) => Some(a.min(b).clone()),
        (Some(a), None) => Some(a.clone()),
        (None, Some(b)) => Some(b.clone()),
        (None, None) => None,
    };
    (from, until)
}

/// Recompute derived contradiction rows from active assertions.
/// Large groups are skipped with an audit event instead of quadratic work.
pub fn recompute(engine: &mut Engine) -> Result<usize> {
    let rows: Vec<Row> = {
        let mut stmt = engine.conn.prepare(
            "SELECT a.id, a.claim_id, c.subject_id, c.predicate, c.qualifiers_json,
                    COALESCE(c.object_entity_id, ''), COALESCE(c.object_literal, ''), c.polarity,
                    a.valid_from, a.valid_until, a.method, a.authority
             FROM assertions a JOIN claims c ON c.id = a.claim_id
             WHERE a.status = 'active'
             ORDER BY a.id",
        )?;
        stmt.query_map([], |row| {
            let entity: String = row.get(5)?;
            let literal: String = row.get(6)?;
            let object = if entity.is_empty() {
                format!("literal:{}", normalize(&literal))
            } else {
                format!("entity:{entity}")
            };
            Ok(Row {
                assertion: row.get(0)?,
                claim: row.get(1)?,
                subject: row.get(2)?,
                predicate: row.get(3)?,
                qualifiers: row.get(4)?,
                object,
                polarity: row.get(7)?,
                valid_from: row.get(8)?,
                valid_until: row.get(9)?,
                method: row.get(10)?,
                authority: row.get(11)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?
    };

    let functional: HashMap<String, bool> = {
        let mut stmt = engine
            .conn
            .prepare("SELECT name, functional FROM predicates")?;
        let mapped = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? != 0))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        mapped.into_iter().collect()
    };

    let mut groups: BTreeMap<(String, String, String), Vec<Row>> = BTreeMap::new();
    for row in rows {
        groups
            .entry((
                row.subject.clone(),
                row.predicate.clone(),
                row.qualifiers.clone(),
            ))
            .or_default()
            .push(row);
    }

    let now = engine.now();
    let mut truncated = Vec::new();
    let mut found = 0;
    engine.conn.execute("DELETE FROM contradictions", [])?;
    for ((subject, predicate, qualifiers), group) in groups {
        if group.len() > MAX_GROUP {
            truncated.push(json!({
                "subject": subject,
                "predicate": predicate,
                "qualifiers": qualifiers,
                "assertions": group.len(),
            }));
            continue;
        }
        let is_functional = functional.get(&predicate).copied().unwrap_or(false);
        for (i, a) in group.iter().enumerate() {
            for b in group.iter().skip(i + 1) {
                if a.claim == b.claim {
                    continue;
                }
                let same_object = a.object == b.object;
                let kind = if !same_object {
                    if !is_functional {
                        continue;
                    }
                    "functional"
                } else if a.polarity != b.polarity {
                    "polarity"
                } else {
                    continue;
                };
                if overlap(
                    a.valid_from.as_deref(),
                    a.valid_until.as_deref(),
                    b.valid_from.as_deref(),
                    b.valid_until.as_deref(),
                ) == Overlap::No
                {
                    continue;
                }
                let (first, second) = if a.assertion <= b.assertion {
                    (a, b)
                } else {
                    (b, a)
                };
                let id = identity::contradiction_id(&first.assertion, &second.assertion);
                let winner = winner(engine, first, second)?;
                let uncertain = winner.is_none()
                    && (first.authority < 30
                        || second.authority < 30
                        || first.method == "inferred"
                        || second.method == "inferred");
                let status = if winner.is_some() {
                    "resolved"
                } else if uncertain {
                    "uncertain"
                } else {
                    "open"
                };
                let (overlap_from, overlap_until) = overlap_bounds(first, second);
                engine.conn.execute(
                    "INSERT INTO contradictions(id, claim_a, assertion_a, claim_b, assertion_b,
                                                kind, status, overlap_from, overlap_until,
                                                detected_at, winner_assertion_id, reason)
                     VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                    params![
                        id,
                        first.claim,
                        first.assertion,
                        second.claim,
                        second.assertion,
                        kind,
                        status,
                        overlap_from,
                        overlap_until,
                        now,
                        winner,
                        format!("{predicate} on {subject}")
                    ],
                )?;
                found += 1;
            }
        }
    }
    let revisions: Vec<(String, String, String, String, Option<String>)> = {
        let mut stmt = engine.conn.prepare(
            "SELECT w.id, l.id, br.winner_claim_id, br.loser_claim_id, w.valid_from
             FROM belief_revisions br
             JOIN assertions w ON w.claim_id = br.winner_claim_id AND w.status = 'active'
             JOIN assertions l ON l.claim_id = br.loser_claim_id
             WHERE l.status = 'superseded'
             GROUP BY br.winner_claim_id, br.loser_claim_id
             ORDER BY br.at",
        )?;
        stmt.query_map([], |row| {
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
    for (winner_assertion, loser_assertion, winner_claim, loser_claim, overlap_from) in revisions {
        let id = identity::contradiction_id(&winner_assertion, &loser_assertion);
        engine.conn.execute(
            "INSERT INTO contradictions(id, claim_a, assertion_a, claim_b, assertion_b, kind,
                                        status, overlap_from, overlap_until, detected_at,
                                        winner_assertion_id, reason)
             VALUES(?1, ?2, ?3, ?4, ?5, 'belief_revision', 'resolved', ?6, NULL, ?7, ?3, 'user correction')
             ON CONFLICT(id) DO NOTHING",
            params![
                id,
                winner_claim,
                winner_assertion,
                loser_claim,
                loser_assertion,
                overlap_from,
                now
            ],
        )?;
        found += 1;
    }
    if !truncated.is_empty() {
        engine.log_event("contradiction_scan_truncated", json!(truncated))?;
    }
    Ok(found)
}
