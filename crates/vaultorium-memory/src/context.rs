use std::collections::BTreeSet;

use crate::error::Result;
use crate::model::{ContextItem, ContextResult, EvidenceRef};
use crate::retrieval::{SearchParams, search};
use crate::storage::Engine;
use crate::text::{normalize, token_estimate, truncate_chars};

fn render(hit: &crate::model::SearchHit) -> String {
    let claim = &hit.claim;
    let polarity = if claim.polarity < 0 { "not " } else { "" };
    let mut line = format!(
        "- [{}] {}{} {} {}",
        claim.claim_id, polarity, claim.subject, claim.predicate, claim.object
    );
    if claim.valid_from.is_some() || claim.valid_until.is_some() {
        line.push_str(&format!(
            " (valid {}..{})",
            claim.valid_from.as_deref().unwrap_or("open"),
            claim.valid_until.as_deref().unwrap_or("open")
        ));
    }
    line.push_str(&format!(
        " | evidence: {}#{}",
        claim.evidence.path, claim.evidence.heading_path
    ));
    line
}

pub fn build(
    engine: &Engine,
    query: &str,
    budget: usize,
    as_of: Option<String>,
) -> Result<ContextResult> {
    let budget = budget.clamp(1, 100_000);
    let outcome = search(
        engine,
        &SearchParams {
            query: query.to_string(),
            limit: 200,
            as_of_valid: as_of,
            ..SearchParams::default()
        },
    )?;
    let stale_summaries: i64 = engine.conn.query_row(
        "SELECT COUNT(*) FROM summaries WHERE status = 'stale'",
        [],
        |row| row.get(0),
    )?;
    let stale_evidence: i64 = engine.conn.query_row(
        "SELECT COUNT(*) FROM evidence WHERE status = 'stale'",
        [],
        |row| row.get(0),
    )?;
    let mut warnings = Vec::new();
    if stale_summaries > 0 {
        warnings.push(format!(
            "{stale_summaries} summary node(s) are stale; run memory_consolidate"
        ));
    }
    if stale_evidence > 0 {
        warnings.push(format!(
            "{stale_evidence} evidence record(s) changed on disk; run memory_rebuild"
        ));
    }
    let mut items = Vec::new();
    let mut omitted = Vec::new();
    let mut tokens = 0usize;
    let mut seen_claims = BTreeSet::new();
    let mut seen_excerpts = BTreeSet::new();

    if !query.trim().is_empty() {
        let term = normalize(query);
        let summary: Option<(String, String)> = engine
            .conn
            .query_row(
                "SELECT id, text FROM summaries
                 WHERE level = 0 AND status = 'active'
                   AND (instr(lower(scope_key), ?1) > 0 OR instr(lower(text), ?1) > 0)
                 ORDER BY id LIMIT 1",
                [&term],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .ok();
        if let Some((id, text)) = summary {
            let cost = token_estimate(&text) + 1;
            if cost <= budget {
                tokens += cost;
                items.push(ContextItem {
                    level: "topic_summary".into(),
                    id,
                    text: truncate_chars(&text, 1200),
                    tokens: cost,
                    evidence: Vec::new(),
                    stale: false,
                });
            } else {
                omitted.push("topic summary exceeded budget".into());
            }
        }
    }

    let mut evidence_refs = 0usize;
    for hit in &outcome.hits {
        if !seen_claims.insert(hit.claim.claim_id.clone()) {
            omitted.push(format!("{}: duplicate claim", hit.claim.claim_id));
            continue;
        }
        let excerpt_key = normalize(&hit.claim.evidence.excerpt);
        if !seen_excerpts.insert(excerpt_key) {
            omitted.push(format!(
                "{}: duplicate evidence excerpt",
                hit.claim.claim_id
            ));
            continue;
        }
        let line = render(hit);
        let cost = token_estimate(&line) + 1;
        if tokens + cost > budget {
            omitted.push(format!(
                "{}: omitted, {} tokens available",
                hit.claim.claim_id,
                budget.saturating_sub(tokens)
            ));
            continue;
        }
        tokens += cost;
        evidence_refs += 1;
        items.push(ContextItem {
            level: "claim".into(),
            id: hit.claim.claim_id.clone(),
            text: line,
            tokens: cost,
            evidence: vec![EvidenceRef {
                document_id: hit.claim.evidence.document_id.clone(),
                path: hit.claim.evidence.path.clone(),
                heading_path: hit.claim.evidence.heading_path.clone(),
                excerpt: hit.claim.evidence.excerpt.clone(),
                excerpt_hash: hit.claim.evidence.excerpt_hash.clone(),
                start_line: hit.claim.evidence.start_line,
                end_line: hit.claim.evidence.end_line,
                status: hit.claim.evidence.status.clone(),
            }],
            stale: hit.claim.assertion_status != "active" || hit.claim.evidence.status != "valid",
        });
    }
    if evidence_refs == 0 {
        warnings.push("no evidence-bearing claims were selected".into());
    }
    Ok(ContextResult {
        query: query.to_string(),
        budget,
        tokens,
        items,
        omitted,
        warnings,
    })
}
