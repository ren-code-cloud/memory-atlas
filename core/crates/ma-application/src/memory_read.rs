//! Read-side models for the read-only memory retrieval slice, mirroring the
//! TypeScript response shapes exactly (field order, camelCase names, and the
//! incumbent's absent-versus-null behavior: optional Memory fields like
//! `corpus` and `knowledgeEffectiveAt` are OMITTED from JSON when null, while
//! `projectId` is always present — null for global memories). These types are
//! behavioral data for differential testing, exactly like
//! `record::ExternalProposalRecord`; they are never canonical-memory writes.

use serde::{Deserialize, Serialize};

/// Full Memory aggregate as returned by GET /api/memories,
/// GET /api/memories/{memoryId}, and the graph snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryRead {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub scope: String,
    pub project_id: Option<String>,
    pub feature_ids: Vec<String>,
    pub title: String,
    pub content: String,
    pub summary: String,
    pub tags: Vec<String>,
    pub importance: String,
    pub confidence: serde_json::Number,
    pub status: String,
    pub origin: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub corpus: Option<String>,
    pub sources: Vec<MemorySourceRead>,
    #[serde(rename = "createdAt")]
    pub created_at: String,
    #[serde(rename = "updatedAt")]
    pub updated_at: String,
    #[serde(
        rename = "knowledgeEffectiveAt",
        skip_serializing_if = "Option::is_none"
    )]
    pub knowledge_effective_at: Option<String>,
}

/// Provenance link from Memory to supporting evidence. Optional fields are
/// omitted from JSON (the incumbent maps row nulls to `undefined`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemorySourceRead {
    pub id: String,
    pub kind: String,
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Typed relationship with assertion provenance (stored shape; symmetric
/// types are stored in canonical id order by the write path, not re-shuffled
/// on read).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelationshipRead {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub source_memory_id: String,
    pub target_memory_id: String,
    pub origin: String,
    pub confidence: serde_json::Number,
    #[serde(rename = "createdAt")]
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// GET /api/memories/{memoryId}/relationships envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RelationshipsView {
    pub outgoing: Vec<RelationshipRead>,
    pub incoming: Vec<RelationshipRead>,
}

/// GET /api/graph envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphView {
    pub memories: Vec<MemoryRead>,
    pub relationships: Vec<RelationshipRead>,
}

/// Read-side filters mirroring `parseMemoryQuery` (requestValidation.ts).
/// `project_id` is double-optioned: outer None = no filter, Some(None) =
/// global-only (`projectId=null`), Some(Some(id)) = one project. `corpus`
/// stays optional here; the transport applies the incumbent's handler-level
/// `?? 'canonical'` default before building a list query, while the graph
/// query passes its fixed default explicitly.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MemoryReadQuery {
    pub project_id: Option<Option<String>>,
    pub scope: Option<String>,
    pub status: Option<String>,
    pub kind: Option<String>,
    pub tag: Option<String>,
    pub corpus: Option<String>,
}
