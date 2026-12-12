use std::collections::BTreeMap;

use rusqlite::{OptionalExtension, params};

use crate::error::Result;
use crate::model::{CandidateTrace, ClaimView, EvidenceRef, SearchHit, SearchOutcome, SearchTrace};
use crate::storage::Engine;
use crate::text::{display, normalize};
use crate::time;

#[derive(Debug, Clone)]
pub struct SearchParams {
    pub query: String,
    pub limit: usize,
    pub as_of_valid: Option<String>,
    pub as_of_knowledge: Option<String>,
    pub status: String,
    pub entity: Option<String>,
    pub predicate: Option<String>,
    pub include_stale: bool,
    pub explain: bool,
    /// Exact-match filter on the claim's `scope` qualifier.
    pub scope: Option<String>,
    /// When `scope` is set, also return claims carrying the `global` scope.
    pub include_global: bool,
    /// Include claims whose `expires_at` qualifier is in the past.
    pub include_expired: bool,
}

impl Default for SearchParams {
    fn default() -> Self {
        Self {
            query: String::new(),
            limit: 10,
            as_of_valid: None,
            as_of_knowledge: None,
            status: "active".into(),
            entity: None,
            predicate: None,
            include_stale: false,
            explain: false,
            scope: None,
            include_global: true,
            include_expired: false,
        }
    }
}

#[derive(Debug, Clone)]
struct Candidate {
    claim_id: String,
    assertion_id: String,
    score: f64,
    signals: Vec<String>,
    source_rank: Option<i64>,
    included: bool,
    reason: String,
}

struct Compact {
    status: String,
    valid_from: Option<String>,
    valid_until: Option<String>,
    recorded_at: String,
    superseded_at: Option<String>,
    evidence_status: String,
    subject_id: String,
    object_entity_id: Option<String>,
    predicate: String,
    subject: String,
    object: String,
    excerpt: String,
    scope: Option<String>,
    expires_at: Option<String>,
}

fn intent(query: &str) -> &'static str {
    let lower = query.to_lowercase();
    if lower.contains("contradict")
        || lower.contains("conflict")
        || lower.contains("bertentangan")
        || lower.contains("saling bertolak")
    {
        return "contradiction";
    }
    if lower.contains("evolution")
        || lower.contains("evolve")
        || lower.contains("history")
        || lower.contains("berubah")
        || lower.contains("perubahan")
    {
        return "evolution";
    }
    if lower.contains("why")
        || lower.contains("kenapa")
        || lower.contains("evidence")
        || lower.contains("source")
        || lower.contains("bukti")
        || lower.contains("sumber")
    {
        return "evidence";
    }
    if lower.contains("timeline") || lower.contains("sejak") || lower.contains("as of") {
        return "temporal";
    }
    "general"
}

fn fts_expression(query: &str) -> Option<String> {
    let mut tokens: Vec<String> = query
        .split(|character: char| !character.is_alphanumeric())
        .filter(|token| token.chars().count() >= 2)
        .map(|token| token.to_lowercase())
        .collect();
    tokens.sort();
    tokens.dedup();
    if tokens.is_empty() {
        return None;
    }
    Some(
        tokens
            .iter()
            .take(8)
            .map(|token| format!("\"{}\"*", token.replace('"', "")))
            .collect::<Vec<_>>()
            .join(" OR "),
    )
}

fn resolve_entity(engine: &Engine, name: &str) -> Result<Option<String>> {
    let normalized = normalize(name);
    engine
        .conn
        .query_row(
            "SELECT entity_id FROM entity_aliases WHERE alias_normalized = ?1",
            [&normalized],
            |row| row.get(0),
        )
        .optional()
        .map_err(Into::into)
}

fn compact(engine: &Engine, assertion_id: &str) -> Result<Option<Compact>> {
    let row = engine
        .conn
        .query_row(
            "SELECT a.status, a.valid_from, a.valid_until, a.recorded_at, a.superseded_at,
                    ev.status, c.subject_id, c.object_entity_id, c.predicate,
                    se.canonical, COALESCE(oe.canonical, c.object_literal, ''),
                    ev.excerpt,
                    json_extract(c.qualifiers_json, '$.scope'),
                    json_extract(c.qualifiers_json, '$.expires_at')
             FROM assertions a
             JOIN claims c ON c.id = a.claim_id
             JOIN entities se ON se.id = c.subject_id
             LEFT JOIN entities oe ON oe.id = c.object_entity_id
             JOIN evidence ev ON ev.id = a.evidence_id
             WHERE a.id = ?1",
            [assertion_id],
            |row| {
                Ok(Compact {
                    status: row.get(0)?,
                    valid_from: row.get(1)?,
                    valid_until: row.get(2)?,
                    recorded_at: row.get(3)?,
                    superseded_at: row.get(4)?,
                    evidence_status: row.get(5)?,
                    subject_id: row.get(6)?,
                    object_entity_id: row.get(7)?,
                    predicate: row.get(8)?,
                    subject: row.get(9)?,
                    object: row.get(10)?,
                    excerpt: row.get(11)?,
                    scope: row.get(12)?,
                    expires_at: row.get(13)?,
                })
            },
        )
        .optional()?;
    Ok(row)
}

fn passes(
    row: &Compact,
    params: &SearchParams,
    entity_id: Option<&str>,
    now: &str,
) -> std::result::Result<(), &'static str> {
    match params.status.as_str() {
        "active" if row.status != "active" => return Err("assertion is not active"),
        "history" if row.status == "active" => return Err("assertion is active, not history"),
        _ => {}
    }
    if let Some(as_of) = &params.as_of_knowledge {
        if row.recorded_at.as_str() > as_of.as_str() {
            return Err("recorded after knowledge time");
        }
        if row
            .superseded_at
            .as_deref()
            .is_some_and(|superseded| superseded <= as_of.as_str())
        {
            return Err("superseded by knowledge time");
        }
    }
    if let Some(as_of) = &params.as_of_valid
        && !time::contains(row.valid_from.as_deref(), row.valid_until.as_deref(), as_of)
    {
        return Err("outside valid-time interval");
    }
    if !params.include_stale
        && row.evidence_status != "valid"
        && !(params.status != "active" && row.evidence_status == "historical")
    {
        return Err("evidence is not valid");
    }
    if let Some(entity_id) = entity_id
        && row.subject_id != entity_id
        && row.object_entity_id.as_deref() != Some(entity_id)
    {
        return Err("entity filter");
    }
    if let Some(predicate) = &params.predicate
        && row.predicate != normalize(predicate)
    {
        return Err("predicate filter");
    }
    if let Some(scope) = &params.scope {
        let matches = match row.scope.as_deref().map(str::trim) {
            Some(value) if !value.is_empty() => {
                value == scope.as_str() || (params.include_global && value == "global")
            }
            _ => false,
        };
        if !matches {
            return Err("scope filter");
        }
    }
    if !params.include_expired
        && let Some(expires) = expiry_instant(row.expires_at.as_deref())
        && expires.as_str() < now
    {
        return Err("claim expired");
    }
    Ok(())
}

/// Canonical instant a claim stops being visible. A bare date expires at the
/// start of the following day, matching `valid_until` semantics. Unparseable
/// values are treated as "no expiry" rather than hiding the claim.
pub fn expiry_instant(raw: Option<&str>) -> Option<String> {
    let raw = raw.map(str::trim).filter(|value| !value.is_empty())?;
    time::parse_until(Some(raw)).ok().flatten()
}

pub fn search(engine: &Engine, params: &SearchParams) -> Result<SearchOutcome> {
    let query = display(params.query.trim());
    let limit = params.limit.clamp(1, 100);
    let candidate_limit = (limit * 8).clamp(50, 500) as i64;
    let intent = intent(&query);
    let mut strategy = Vec::new();
    let mut exclusions = Vec::new();
    let mut candidates: BTreeMap<String, Candidate> = BTreeMap::new();
    let entity_name = params.entity.clone().or_else(|| {
        if query.is_empty() {
            None
        } else {
            Some(query.clone())
        }
    });
    let entity_id = match entity_name.as_deref() {
        Some(name) => resolve_entity(engine, name)?,
        None => None,
    };
    if params.entity.is_some() && entity_id.is_none() {
        exclusions.push("entity filter did not resolve to a known entity".into());
    }

    if let Some(expression) = fts_expression(&query) {
        strategy.push("fts5_bm25".into());
        let rows: Vec<(String, String)> = {
            let mut stmt = engine.conn.prepare(
                "SELECT claim_id, assertion_id FROM memory_fts
                 WHERE memory_fts MATCH ?1 ORDER BY bm25(memory_fts) LIMIT ?2",
            )?;
            stmt.query_map(params![expression, candidate_limit], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?
        };
        for (rank, (claim_id, assertion_id)) in rows.into_iter().enumerate() {
            let score = 1.0 / (60.0 + rank as f64 + 1.0);
            let entry = candidates.entry(assertion_id.clone()).or_insert(Candidate {
                claim_id,
                assertion_id,
                score: 0.0,
                signals: Vec::new(),
                source_rank: None,
                included: true,
                reason: String::new(),
            });
            entry.score += score;
            entry.source_rank = Some(rank as i64 + 1);
            entry.signals.push(format!("fts_rank:{}", rank + 1));
        }
    }

    if let Some(entity_id) = &entity_id {
        strategy.push("entity_alias".into());
        let rows: Vec<(String, String)> = {
            let mut stmt = engine.conn.prepare(
                "SELECT a.claim_id, a.id FROM assertions a JOIN claims c ON c.id = a.claim_id
                 WHERE c.subject_id = ?1 OR c.object_entity_id = ?1
                 ORDER BY a.id LIMIT ?2",
            )?;
            stmt.query_map(params![entity_id, candidate_limit], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?
        };
        for (rank, (claim_id, assertion_id)) in rows.into_iter().enumerate() {
            let entry = candidates.entry(assertion_id.clone()).or_insert(Candidate {
                claim_id,
                assertion_id,
                score: 0.0,
                signals: Vec::new(),
                source_rank: None,
                included: true,
                reason: String::new(),
            });
            entry.score += 0.25 + 1.0 / (60.0 + rank as f64 + 1.0);
            entry.signals.push(format!("entity_rank:{}", rank + 1));
        }
    }

    if candidates.is_empty() && query.is_empty() {
        strategy.push("recent".into());
        let rows: Vec<(String, String)> = {
            let mut stmt = engine.conn.prepare(
                "SELECT claim_id, id FROM assertions WHERE status = 'active'
                 ORDER BY recorded_at DESC, id LIMIT ?1",
            )?;
            stmt.query_map([candidate_limit], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<std::result::Result<Vec<_>, _>>()?
        };
        for (rank, (claim_id, assertion_id)) in rows.into_iter().enumerate() {
            candidates.insert(
                assertion_id.clone(),
                Candidate {
                    claim_id,
                    assertion_id,
                    score: 1.0 / (60.0 + rank as f64 + 1.0),
                    signals: vec![format!("recent_rank:{}", rank + 1)],
                    source_rank: Some(rank as i64 + 1),
                    included: true,
                    reason: String::new(),
                },
            );
        }
    } else {
        strategy.push("rrf".into());
    }

    let normalized_query = normalize(&query);
    let now = engine.now();
    let mut passed = Vec::new();
    for (_, mut candidate) in candidates {
        let Some(row) = compact(engine, &candidate.assertion_id)? else {
            candidate.included = false;
            candidate.reason = "assertion no longer exists".into();
            passed.push(candidate);
            continue;
        };
        match passes(&row, params, entity_id.as_deref(), &now) {
            Ok(()) => {
                if !normalized_query.is_empty() {
                    let haystack = normalize(&format!(
                        "{} {} {} {}",
                        row.subject, row.predicate, row.object, row.excerpt
                    ));
                    if haystack.contains(&normalized_query) {
                        candidate.score += 0.05;
                        candidate.signals.push("phrase_match".into());
                    }
                }
                passed.push(candidate);
            }
            Err(reason) => {
                candidate.included = false;
                candidate.reason = reason.to_string();
                exclusions.push(format!("{}: {reason}", candidate.assertion_id));
                passed.push(candidate);
            }
        }
    }

    // Deduplicate by claim: keep the best assertion. Deterministic order.
    passed.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.claim_id.cmp(&b.claim_id))
            .then(a.assertion_id.cmp(&b.assertion_id))
    });
    let mut chosen: BTreeMap<String, Candidate> = BTreeMap::new();
    let mut excluded: Vec<Candidate> = Vec::new();
    for mut candidate in passed {
        if !candidate.included {
            excluded.push(candidate);
            continue;
        }
        match chosen.get(&candidate.claim_id) {
            Some(existing) if existing.score >= candidate.score => {
                candidate.included = false;
                candidate.reason = "duplicate claim, lower-ranked assertion".into();
                excluded.push(candidate);
            }
            Some(_) => {
                chosen.insert(candidate.claim_id.clone(), candidate);
            }
            None => {
                chosen.insert(candidate.claim_id.clone(), candidate);
            }
        }
    }
    let mut selected: Vec<Candidate> = chosen.into_values().collect();
    selected.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.claim_id.cmp(&b.claim_id))
            .then(a.assertion_id.cmp(&b.assertion_id))
    });
    selected.truncate(limit);

    let mut hits = Vec::new();
    for candidate in &selected {
        if let Some(claim) = load_view(engine, &candidate.claim_id, &candidate.assertion_id)? {
            hits.push(SearchHit {
                claim,
                score: candidate.score,
                signals: candidate.signals.clone(),
            });
        }
    }
    let mut trace = SearchTrace {
        intent: intent.into(),
        strategy,
        candidates: excluded
            .iter()
            .chain(selected.iter())
            .map(|candidate| CandidateTrace {
                claim_id: candidate.claim_id.clone(),
                assertion_id: candidate.assertion_id.clone(),
                source: candidate.signals.join(","),
                rank: candidate.source_rank,
                score: candidate.score,
                included: candidate.included,
                reason: candidate.reason.clone(),
            })
            .collect(),
        exclusions,
        selected: selected
            .iter()
            .map(|candidate| candidate.claim_id.clone())
            .collect(),
    };
    if !params.explain {
        trace.candidates.clear();
        trace.exclusions.clear();
    }
    Ok(SearchOutcome {
        query,
        intent: trace.intent.clone(),
        hits,
        trace,
    })
}

pub(crate) fn load_view(
    engine: &Engine,
    claim_id: &str,
    assertion_id: &str,
) -> Result<Option<ClaimView>> {
    let view = engine
        .conn
        .query_row(
            "SELECT c.id, se.canonical, c.predicate, COALESCE(oe.canonical, c.object_literal, ''),
                    c.polarity, c.qualifiers_json,
                    a.valid_from, a.valid_until, a.observed_at, a.recorded_at, a.superseded_at,
                    a.id, a.status, a.method, a.authority, a.source_kind,
                    ev.document_id, d.path, ev.heading_path, ev.excerpt, ev.excerpt_hash,
                    ev.start_line, ev.end_line, ev.status
             FROM claims c
             JOIN entities se ON se.id = c.subject_id
             LEFT JOIN entities oe ON oe.id = c.object_entity_id
             JOIN assertions a ON a.claim_id = c.id
             JOIN evidence ev ON ev.id = a.evidence_id
             JOIN documents d ON d.id = a.document_id
             WHERE c.id = ?1 AND a.id = ?2",
            params![claim_id, assertion_id],
            |row| {
                let qualifiers: String = row.get(5)?;
                Ok(ClaimView {
                    claim_id: row.get(0)?,
                    subject: row.get(1)?,
                    predicate: row.get(2)?,
                    object: row.get(3)?,
                    polarity: row.get(4)?,
                    qualifiers: serde_json::from_str(&qualifiers).unwrap_or_default(),
                    valid_from: row.get(6)?,
                    valid_until: row.get(7)?,
                    observed_at: row.get(8)?,
                    recorded_at: row.get(9)?,
                    superseded_at: row.get(10)?,
                    assertion_id: row.get(11)?,
                    assertion_status: row.get(12)?,
                    method: row.get(13)?,
                    authority: row.get(14)?,
                    source_kind: row.get(15)?,
                    evidence: EvidenceRef {
                        document_id: row.get(16)?,
                        path: row.get(17)?,
                        heading_path: row.get(18)?,
                        excerpt: row.get(19)?,
                        excerpt_hash: row.get(20)?,
                        start_line: row.get(21)?,
                        end_line: row.get(22)?,
                        status: row.get(23)?,
                    },
                })
            },
        )
        .optional()?;
    Ok(view)
}
