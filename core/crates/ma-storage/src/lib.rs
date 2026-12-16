//! P8 storage foundation for Memory Atlas.
//!
//! This crate provides the single-writer repository lock, the canonical
//! Markdown repository, the SQLite operational store, the cross-media
//! settlement coordinator with crash recovery, and the repository scanner.
//! It sits beside the existing PostgreSQL system and is not wired into any
//! server. There is no multi-instance claim: one process owns one
//! repository through the writer lock.
//!
//! Approval evidence must be minted by the trusted verifier path in
//! `ma-domain`. This crate consumes [`VerifiedDecision`] values only and
//! never mints them.
//!
//! Frontmatter is JSON inside `---` fences. JSON is valid YAML 1.2, and
//! using JSON avoids a second parser while keeping serialization
//! deterministic.

pub mod error;
pub mod ids;
pub mod lock;
pub mod markdown;
pub mod model;
pub mod operational;
pub mod scanner;
pub mod settlement;

pub use error::StorageError;
pub use ids::{new_memory_id, new_uuid7, validate_id};
pub use lock::WriterGuard;
pub use markdown::MarkdownRepository;
pub use model::{
    canonical_content_hash, compute_and_set_hash, computed_hash, now_rfc3339, EmbeddingRef,
    Frontmatter, Lifecycle, MemoryRecord, Provenance, Relationship, Scope,
};
pub use operational::{
    IndexJobRow, NewAudit, NewDecision, NewIntegration, NewProposal, NewSettlementOp, NewUser,
    OperationalStore, ProposalRow, RegistryRow, RegistryUpsert, SettlementOpRow, UserRow,
};
pub use scanner::{scan_and_reconcile, scan_repository, ScanProblem, ScanReport, ScannedMemory};
pub use settlement::{
    Coordinator, FailPoint, IndexSink, NewMemoryFields, SettleApproval, SettleOutcome,
    SettleReject, SettlementOutcome, SettlementState, VerifiedDecision,
};
