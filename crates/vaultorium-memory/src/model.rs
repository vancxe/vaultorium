use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentRecord {
    pub id: String,
    pub path: String,
    pub title: String,
    pub content_hash: String,
    pub revision: i64,
    pub status: String,
    pub bytes: i64,
    pub first_seen_at: String,
    pub last_indexed_at: String,
    pub deleted_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntityRecord {
    pub id: String,
    pub canonical: String,
    pub normalized: String,
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaimRecord {
    pub id: String,
    pub subject_id: String,
    pub predicate: String,
    pub object_entity_id: Option<String>,
    pub object_literal: Option<String>,
    pub polarity: i64,
    pub qualifiers: BTreeMap<String, String>,
    pub claim_key: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssertionRecord {
    pub id: String,
    pub claim_id: String,
    pub document_id: String,
    pub evidence_id: String,
    pub source_kind: String,
    pub method: String,
    pub authority: i64,
    pub valid_from: Option<String>,
    pub valid_until: Option<String>,
    pub observed_at: Option<String>,
    pub recorded_at: String,
    pub superseded_at: Option<String>,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvidenceRecord {
    pub id: String,
    pub document_id: String,
    pub revision_id: String,
    pub heading_path: String,
    pub excerpt: String,
    pub excerpt_hash: String,
    pub start_line: i64,
    pub end_line: i64,
    pub verified_at: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PredicateRecord {
    pub name: String,
    pub functional: bool,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContradictionRecord {
    pub id: String,
    pub claim_a: String,
    pub assertion_a: String,
    pub claim_b: String,
    pub assertion_b: String,
    pub kind: String,
    pub status: String,
    pub overlap_from: Option<String>,
    pub overlap_until: Option<String>,
    pub detected_at: String,
    pub winner_assertion_id: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SummaryRecord {
    pub id: String,
    pub level: i64,
    pub scope_kind: String,
    pub scope_key: String,
    pub parent_id: Option<String>,
    pub text: String,
    pub token_estimate: i64,
    pub children: Vec<String>,
    pub dependency_hash: String,
    pub status: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvidenceRef {
    pub document_id: String,
    pub path: String,
    pub heading_path: String,
    pub excerpt: String,
    pub excerpt_hash: String,
    pub start_line: i64,
    pub end_line: i64,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaimView {
    pub claim_id: String,
    pub subject: String,
    pub predicate: String,
    pub object: String,
    pub polarity: i64,
    pub qualifiers: BTreeMap<String, String>,
    pub valid_from: Option<String>,
    pub valid_until: Option<String>,
    pub observed_at: Option<String>,
    pub recorded_at: String,
    pub superseded_at: Option<String>,
    pub assertion_id: String,
    pub assertion_status: String,
    pub method: String,
    pub authority: i64,
    pub source_kind: String,
    pub evidence: EvidenceRef,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHit {
    pub claim: ClaimView,
    pub score: f64,
    pub signals: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CandidateTrace {
    pub claim_id: String,
    pub assertion_id: String,
    pub source: String,
    pub rank: Option<i64>,
    pub score: f64,
    pub included: bool,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchTrace {
    pub intent: String,
    pub strategy: Vec<String>,
    pub candidates: Vec<CandidateTrace>,
    pub exclusions: Vec<String>,
    pub selected: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchOutcome {
    pub query: String,
    pub intent: String,
    pub hits: Vec<SearchHit>,
    pub trace: SearchTrace,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineEntry {
    pub at: Option<String>,
    pub knowledge_at: String,
    pub kind: String,
    pub claim_id: String,
    pub assertion_id: String,
    pub subject: String,
    pub predicate: String,
    pub object: String,
    pub status: String,
    pub evidence: EvidenceRef,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvolutionEntry {
    pub valid_from: Option<String>,
    pub valid_until: Option<String>,
    pub recorded_at: String,
    pub superseded_at: Option<String>,
    pub claim_id: String,
    pub assertion_id: String,
    pub object: String,
    pub state: String,
    pub evidence: EvidenceRef,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationEdge {
    pub predicate: String,
    pub direction: String,
    pub entity: String,
    pub entity_id: String,
    pub claim_id: String,
    pub assertion_id: String,
    pub evidence: EvidenceRef,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextItem {
    pub level: String,
    pub id: String,
    pub text: String,
    pub tokens: usize,
    pub evidence: Vec<EvidenceRef>,
    pub stale: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextResult {
    pub query: String,
    pub budget: usize,
    pub tokens: usize,
    pub items: Vec<ContextItem>,
    pub omitted: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusReport {
    pub protocol_version: i64,
    pub schema_version: i64,
    pub fts5: bool,
    pub documents: i64,
    pub claims: i64,
    pub active_assertions: i64,
    pub superseded_assertions: i64,
    pub stale_evidence: i64,
    pub stale_summaries: i64,
    pub open_contradictions: i64,
    pub unresolved_contradictions: i64,
    pub database_bytes: u64,
    pub last_ingest_at: Option<String>,
    pub logical_hash: String,
}
