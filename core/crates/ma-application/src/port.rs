//! Ledger port: async surface over the three durable capabilities plus the
//! replay-support read. Postgres implements it; the in-memory reference
//! emulates its SQL semantics for offline behavior tests.
//!
//! Each future is explicitly `Send`: the transport boundary composes these
//! calls into axum handlers, so the trait pins the auto-trait instead of
//! leaving it to per-impl inference.

use std::future::Future;

use serde::{Deserialize, Serialize};

use crate::memory_read::{MemoryRead, RelationshipRead, RelationshipsView};
use crate::record::ExternalProposalRecord;
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LedgerError {
    /// Conflict-shaped outcomes carry the TS repository's exact message.
    Conflict(String),
    Infra(String),
}

impl LedgerError {
    pub fn message(&self) -> &str {
        match self {
            LedgerError::Conflict(message) | LedgerError::Infra(message) => message,
        }
    }
}

/// Read-side query errors. `NotFound` carries the TS boundary's exact
/// resource label and identifier so the transport can reproduce the
/// incumbent's 404 message byte-for-byte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryError {
    NotFound { resource: &'static str, id: String },
    Infra(String),
}

pub trait ExternalProposalLedger {
    fn register_external_proposal(
        &self,
        record: ExternalProposalRecord,
    ) -> impl Future<Output = Result<ExternalProposalRecord, LedgerError>> + Send;

    fn mark_external_proposal_presented(
        &self,
        external_ref: &str,
        candidate_id: &str,
        proposal_version: i64,
    ) -> impl Future<Output = Result<bool, LedgerError>> + Send;

    fn list_pending_for_external_session(
        &self,
        session_id: &str,
    ) -> impl Future<Output = Result<Vec<ExternalProposalRecord>, LedgerError>> + Send;

    fn list_for_external_ref(
        &self,
        external_ref: &str,
    ) -> impl Future<Output = Result<Vec<ExternalProposalRecord>, LedgerError>> + Send;
}

/// Read-only query port over canonical memory data, mirroring the TypeScript
/// `MemoryAtlasStore` surface that `MemoryQueryService` composes. Postgres
/// implements it with parameterized SQL; the in-memory reference emulates the
/// repository SQL semantics (ordering, filters) for offline behavior tests.
/// Reads only: no method here can mutate canonical data.
pub trait MemoryQueryStore {
    /// Mirrors `projects.list()` (`SELECT * FROM projects ORDER BY created_at`).
    fn list_project_ids(&self) -> impl Future<Output = Result<Vec<String>, QueryError>> + Send;

    /// Mirrors `memories.listByProject` (`ORDER BY created_at`; `None` selects
    /// global-scope memories).
    fn list_memory_ids_by_project(
        &self,
        project_id: Option<&str>,
    ) -> impl Future<Output = Result<Vec<String>, QueryError>> + Send;

    /// Mirrors `memories.listByTag` (exact normalized tag name, `ORDER BY
    /// m.created_at`).
    fn list_memory_ids_by_tag(
        &self,
        normalized_tag: &str,
    ) -> impl Future<Output = Result<Vec<String>, QueryError>> + Send;

    /// Mirrors `memories.getById` (full aggregate hydration).
    fn get_memory(
        &self,
        id: &str,
    ) -> impl Future<Output = Result<Option<MemoryRead>, QueryError>> + Send;

    /// Mirrors `relationships.listForMemory` (stored order; no ORDER BY in the
    /// incumbent's SQL).
    fn relationships_for_memory(
        &self,
        id: &str,
    ) -> impl Future<Output = Result<RelationshipsView, QueryError>> + Send;

    /// Mirrors `relationships.listAll` (`ORDER BY created_at`).
    fn list_all_relationships(
        &self,
    ) -> impl Future<Output = Result<Vec<RelationshipRead>, QueryError>> + Send;

    /// Mirrors `projects.getById` existence check used by retrieval filters
    /// (unknown project → 404 with the incumbent's message).
    fn project_exists(&self, id: &str) -> impl Future<Output = Result<bool, QueryError>> + Send;

    /// Mirrors `memories.getByIds` (batched hydration; unique ids in, input
    /// order preserved for found rows).
    fn get_memories_by_ids(
        &self,
        ids: &[String],
    ) -> impl Future<Output = Result<Vec<MemoryRead>, QueryError>> + Send;
}

/// Retrieval search filter mirroring `EmbeddingSearchFilter` (ports.ts):
/// statuses always present (default `['active']`); `project_id` None =
/// any project, Some(None) = global-only, Some(Some(id)) = one project.
#[derive(Debug, Clone, PartialEq)]
pub struct EmbeddingSearchFilter {
    pub statuses: Vec<String>,
    pub project_id: Option<Option<String>>,
    pub scope: Option<String>,
    pub kind: Option<String>,
    pub tag: Option<String>,
    pub corpus: Option<String>,
}

/// Ranked hit from vector search; `similarity = 1 − cosine distance ∈
/// [−1..1]` — geometric relatedness, not confidence.
#[derive(Debug, Clone, PartialEq)]
pub struct EmbeddingSearchHit {
    pub memory_id: String,
    pub similarity: f64,
    pub provider: String,
    pub model: String,
}

/// Ranked lexical hit mirroring `LexicalSearchHit`: score is the documented
/// tiered text score (exact title 40, title-ILIKE 20, title token ×6,
/// tag token ×4, summary token ×2), NOT a probability.
#[derive(Debug, Clone, PartialEq)]
pub struct LexicalHit {
    pub memory_id: String,
    pub score: f64,
    pub exact_title: bool,
}

/// Provider/model identity carried with every embedding decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderIdentity {
    pub provider: String,
    pub model: String,
}

/// Embedding provider failure taxonomy mirroring `EmbeddingProviderError`
/// (errors.ts): the HTTP layer maps kinds to 429/500/502/504 envelopes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddingProviderError {
    pub kind: EmbeddingFailureKind,
    pub message: String,
    pub provider: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmbeddingFailureKind {
    Timeout,
    Unavailable,
    RateLimit,
    Malformed,
    DimensionMismatch,
}

impl EmbeddingFailureKind {
    /// Incumbent envelope suffix (`embedding_<kind>`).
    pub fn envelope_suffix(self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::Unavailable => "unavailable",
            Self::RateLimit => "rate_limit",
            Self::Malformed => "malformed",
            Self::DimensionMismatch => "dimension_mismatch",
        }
    }
}

/// Embedding generation port. Implementations: the deterministic mock
/// provider for explicitly selected offline runs, and the OpenAI-compatible
/// production adapter.
pub trait EmbeddingPort {
    fn identity(&self) -> ProviderIdentity;

    fn embed(
        &self,
        inputs: &[String],
    ) -> impl Future<Output = Result<Vec<Vec<f64>>, EmbeddingProviderError>> + Send;
}

/// Vector-similarity search port over the embedding store (SQL pushdown:
/// lifecycle/metadata filters BEFORE ordering and limit).
pub trait MemoryEmbeddingSearch {
    fn search_similar(
        &self,
        vector: &[f64],
        filter: &EmbeddingSearchFilter,
        limit: usize,
        identity: &ProviderIdentity,
    ) -> impl Future<Output = Result<Vec<EmbeddingSearchHit>, QueryError>> + Send;

    /// Count of embeddings stored for one (provider, model) representation.
    fn get_stats(
        &self,
        identity: &ProviderIdentity,
    ) -> impl Future<Output = Result<u64, QueryError>> + Send;
}

/// Lexical candidate-generation port mirroring `memories.searchLexical`.
pub trait MemoryLexicalSearch {
    fn search_lexical(
        &self,
        phrase: &str,
        tokens: &[String],
        filter: &EmbeddingSearchFilter,
        limit: usize,
    ) -> impl Future<Output = Result<Vec<LexicalHit>, QueryError>> + Send;
}
