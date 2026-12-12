use std::collections::{BTreeMap, BTreeSet};

use rusqlite::params;
use serde_json::{Value, json};

use crate::error::Result;
use crate::storage::Engine;
use crate::text::{hash_parts, normalize, token_estimate, truncate_chars};

struct ClaimLine {
    claim_id: String,
    text: String,
    evidence_hash: String,
}

fn topic_of(qualifiers: &str, path: &str) -> (String, String) {
    let map: BTreeMap<String, String> = serde_json::from_str(qualifiers).unwrap_or_default();
    if let Some(topic) = map
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("topic"))
        .map(|(_, value)| value.trim())
        .filter(|value| !value.is_empty())
    {
        return (normalize(topic), topic.to_string());
    }
    let first = path.split('/').next().unwrap_or("").trim();
    if first.is_empty() {
        ("general".into(), "General".into())
    } else {
        (normalize(first), first.to_string())
    }
}

fn dependency_hash(lines: &[&ClaimLine]) -> String {
    let mut parts: Vec<&str> = Vec::with_capacity(lines.len() * 2);
    for line in lines {
        parts.push(&line.claim_id);
        parts.push(&line.evidence_hash);
    }
    hash_parts(&parts)
}

/// Delete and rebuild the derived summary hierarchy. Source claims are untouched.
pub fn rebuild_summaries(engine: &mut Engine) -> Result<usize> {
    rebuild(engine, None)
}

/// Rebuild only the topics affected by these claims, plus any topic already stale.
///
/// Unaffected topics keep their rows, identities, and timestamps, so editing one
/// note does not rewrite the whole summary hierarchy.
pub fn rebuild_summaries_for_claims(engine: &mut Engine, claim_ids: &[String]) -> Result<usize> {
    // A bulk change (first ingest, forced rebuild, or a large batch) rebuilds the
    // whole hierarchy; targeted rebuilds stay bounded to one placeholder per claim.
    if claim_ids.len() > 500 {
        return rebuild(engine, None);
    }
    let existing: i64 = engine
        .conn
        .query_row("SELECT COUNT(*) FROM summaries", [], |row| row.get(0))?;
    if existing == 0 {
        return rebuild(engine, None);
    }
    let mut topics: BTreeSet<String> = BTreeSet::new();
    {
        let mut stmt = engine
            .conn
            .prepare("SELECT scope_key FROM summaries WHERE level = 0 AND status = 'stale'")?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        topics.extend(rows);
    }
    if !claim_ids.is_empty() {
        let placeholders = vec!["?"; claim_ids.len()].join(",");
        let mut stmt = engine.conn.prepare(&format!(
            "SELECT c.qualifiers_json, MIN(d.path)
             FROM claims c
             JOIN assertions a ON a.claim_id = c.id AND a.status = 'active'
             JOIN documents d ON d.id = a.document_id AND d.status = 'active'
             WHERE c.id IN ({placeholders})
             GROUP BY c.id"
        ))?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(claim_ids.iter()), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for (qualifiers, path) in rows {
            topics.insert(topic_of(&qualifiers, &path).0);
        }
    }
    if topics.is_empty() {
        return Ok(0);
    }
    rebuild(engine, Some(topics.into_iter().collect()))
}

fn rebuild(engine: &mut Engine, only_topics: Option<Vec<String>>) -> Result<usize> {
    let filter: Option<BTreeSet<String>> = only_topics.map(|topics| topics.into_iter().collect());
    let rows: Vec<(String, String, String, String, String, String, String)> = {
        let mut stmt = engine.conn.prepare(
            "SELECT c.id, se.canonical, c.predicate, COALESCE(oe.canonical, c.object_literal, ''),
                    c.qualifiers_json, MIN(d.path), MIN(ev.excerpt_hash)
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
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?
    };

    let mut topics: BTreeMap<String, (String, BTreeMap<String, Vec<ClaimLine>>)> = BTreeMap::new();
    for (claim_id, subject, predicate, object, qualifiers, path, evidence_hash) in rows {
        let (topic_key, topic_display) = topic_of(&qualifiers, &path);
        let text = format!("{subject} {predicate} {object}");
        topics
            .entry(topic_key)
            .or_insert_with(|| (topic_display, BTreeMap::new()))
            .1
            .entry(subject.clone())
            .or_default()
            .push(ClaimLine {
                claim_id,
                text,
                evidence_hash,
            });
    }

    let now = engine.now();
    let tx = engine.conn.transaction()?;
    if filter.is_none() {
        tx.execute("DELETE FROM summary_dependencies", [])?;
        tx.execute("DELETE FROM summaries", [])?;
    }
    let mut count = 0;
    for (topic_key, (topic_display, subjects)) in &mut topics {
        let topic_id = crate::identity::summary_id(0, "topic", topic_key);
        if let Some(filter) = &filter {
            if !filter.contains(topic_key) {
                continue;
            }
            tx.execute(
                "DELETE FROM summary_dependencies
                 WHERE summary_id = ?1
                    OR summary_id IN (SELECT id FROM summaries WHERE parent_id = ?1)",
                [&topic_id],
            )?;
            tx.execute(
                "DELETE FROM summaries WHERE id = ?1 OR parent_id = ?1",
                [&topic_id],
            )?;
        }

        let subject_count = subjects.len();
        let mut topic_claims: Vec<&ClaimLine> = Vec::new();
        let mut children = Vec::new();
        for (subject, lines) in &mut *subjects {
            lines.sort_by(|a, b| a.claim_id.cmp(&b.claim_id));
            let cluster_id =
                crate::identity::summary_id(1, "cluster", &format!("{topic_key}/{subject}"));
            children.push(cluster_id.clone());
            let refs: Vec<&ClaimLine> = lines.iter().collect();
            topic_claims.extend(refs.iter().copied());
            let mut text = format!(
                "{topic_display} / {subject}: {} claim{}.",
                lines.len(),
                if lines.len() == 1 { "" } else { "s" }
            );
            let joined = lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>()
                .join("; ");
            if !joined.is_empty() {
                text.push(' ');
                text.push_str(&truncate_chars(&joined, 700));
            }
            let hash = dependency_hash(&lines.iter().collect::<Vec<_>>());
            tx.execute(
                "INSERT INTO summaries(id, level, scope_kind, scope_key, parent_id, text,
                                       token_estimate, children_json, dependency_hash, status, created_at)
                 VALUES(?1, 1, 'cluster', ?2, ?3, ?4, ?5, '[]', ?6, 'active', ?7)",
                params![
                    cluster_id,
                    format!("{topic_key}/{subject}"),
                    topic_id,
                    text,
                    token_estimate(&text) as i64,
                    hash,
                    now
                ],
            )?;
            for line in lines.iter() {
                tx.execute(
                    "INSERT INTO summary_dependencies(summary_id, claim_id, dependency_hash)
                     VALUES(?1, ?2, ?3)",
                    params![
                        cluster_id,
                        line.claim_id,
                        hash_parts(&[&line.claim_id, &line.evidence_hash])
                    ],
                )?;
            }
            count += 1;
        }
        topic_claims.sort_by(|a, b| a.claim_id.cmp(&b.claim_id));
        let mut text = format!(
            "{topic_display}: {} claim{} across {} subject{}.",
            topic_claims.len(),
            if topic_claims.len() == 1 { "" } else { "s" },
            subject_count,
            if subject_count == 1 { "" } else { "s" }
        );
        let gist = topic_claims
            .iter()
            .take(3)
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("; ");
        if !gist.is_empty() {
            text.push(' ');
            text.push_str(&truncate_chars(&gist, 400));
        }
        let hash = dependency_hash(&topic_claims);
        tx.execute(
            "INSERT INTO summaries(id, level, scope_kind, scope_key, parent_id, text,
                                   token_estimate, children_json, dependency_hash, status, created_at)
             VALUES(?1, 0, 'topic', ?2, NULL, ?3, ?4, ?5, ?6, 'active', ?7)",
            params![
                topic_id,
                topic_key,
                text,
                token_estimate(&text) as i64,
                serde_json::to_string(&children)?,
                hash,
                now
            ],
        )?;
        for line in &topic_claims {
            tx.execute(
                "INSERT INTO summary_dependencies(summary_id, claim_id, dependency_hash)
                 VALUES(?1, ?2, ?3)",
                params![
                    topic_id,
                    line.claim_id,
                    hash_parts(&[&line.claim_id, &line.evidence_hash])
                ],
            )?;
        }
        count += 1;
    }
    tx.execute(
        "INSERT INTO events(at, kind, actor, detail_json) VALUES(?1, 'consolidate', 'system', ?2)",
        params![now, json!({"summaries": count}).to_string()],
    )?;
    tx.commit()?;
    Ok(count)
}

pub fn consolidate(engine: &mut Engine, dry_run: bool) -> Result<Value> {
    let claims: i64 = engine
        .conn
        .query_row("SELECT COUNT(*) FROM claims", [], |row| row.get(0))?;
    let assertions: i64 = engine.conn.query_row(
        "SELECT COUNT(*) FROM assertions WHERE status = 'active'",
        [],
        |row| row.get(0),
    )?;
    let summaries: i64 = engine
        .conn
        .query_row("SELECT COUNT(*) FROM summaries", [], |row| row.get(0))?;
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "claims": claims,
            "active_assertions": assertions,
            "summaries": summaries,
        }));
    }
    let contradictions = crate::contradiction::recompute(engine)?;
    let rebuilt = rebuild_summaries(engine)?;
    Ok(json!({
        "dry_run": false,
        "claims": claims,
        "active_assertions": assertions,
        "contradictions": contradictions,
        "summaries": rebuilt,
    }))
}
