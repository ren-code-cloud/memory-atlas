//! P8 storage foundation for Memory Atlas.
//!
//! This crate provides the single-writer repository lock, the canonical
//! Markdown repository, the SQLite operational store, the cross-media
//! settlement coordinator with crash recovery, and the repository scanner.
//! It sits beside the existing PostgreSQL system and is not wired into any
//! server. There is no multi-instance claim: one process owns one
//! repository through the writer lock.
//!
//! Approval evidence must be minted by the trusted authority in
//! `ma-identity`. This crate consumes `ma_identity::VerifiedDecision` values
//! through read accessors only and never mints them.
//!
//! Frontmatter is JSON inside `---` fences. JSON is valid YAML 1.2, and
//! using JSON avoids a second parser while keeping serialization
//! deterministic.
//!
//! # Sealed mutation surface
//!
//! Direct operational and canonical mutations are unavailable downstream.
//!
//! ```compile_fail,E0599
//! use ma_storage::{NewDecision, OperationalStore};
//!
//! fn bypass(store: &OperationalStore, decision: &NewDecision) {
//!     store.insert_decision(decision).expect("bypass");
//! }
//! ```
//!
//! ```compile_fail,E0599
//! use ma_storage::markdown::MarkdownRepository;
//! use ma_storage::model::Frontmatter;
//!
//! fn bypass(repo: &MarkdownRepository, frontmatter: &Frontmatter) {
//!     repo.create(frontmatter, "body").expect("bypass");
//! }
//! ```
//!
//! ```compile_fail,E0603
//! fn bypass(path: &std::path::Path) {
//!     ma_storage::markdown::atomic_write_path(path, b"body").expect("bypass");
//! }
//! ```
//!
//! ```compile_fail,E0599
//! use ma_storage::Coordinator;
//!
//! fn bypass(coordinator: &mut Coordinator) {
//!     let _ = coordinator.store_mut();
//! }
//! ```
//!
//! # Repository identity boundary
//!
//! A trusted repository binding cannot be forged downstream.
//!
//! ```compile_fail,E0451
//! use ma_identity::VerifiedRepositoryBinding;
//!
//! fn forge() -> VerifiedRepositoryBinding {
//!     VerifiedRepositoryBinding {
//!         repository_id: String::new(),
//!     }
//! }
//! ```
//!
//! The consistency-proven repository identity cannot be forged either.
//!
//! ```compile_fail,E0451
//! use ma_storage::VerifiedRepositoryIdentity;
//!
//! fn forge() -> VerifiedRepositoryIdentity {
//!     VerifiedRepositoryIdentity {
//!         repository_id: String::new(),
//!     }
//! }
//! ```
//!
//! Validated physical repository paths cannot be forged downstream.
//!
//! ```compile_fail,E0451
//! use ma_storage::ValidatedRepositoryPaths;
//! use std::path::PathBuf;
//!
//! fn forge() -> ValidatedRepositoryPaths {
//!     ValidatedRepositoryPaths {
//!         repository_root: PathBuf::new(),
//!         state_directory: PathBuf::new(),
//!         database: PathBuf::new(),
//!     }
//! }
//! ```
//!
//! The held writer lock cannot be forged downstream either.
//!
//! ```compile_fail,E0451
//! use ma_storage::RepositoryWriterLock;
//!
//! fn forge(paths: ma_storage::ValidatedRepositoryPaths, guard: ma_storage::WriterGuard) -> RepositoryWriterLock {
//!     RepositoryWriterLock {
//!         paths,
//!         _guard: guard,
//!     }
//! }
//! ```
//!
//! The opened repository cannot be forged downstream either.
//!
//! ```compile_fail,E0451
//! use ma_storage::OpenedRepository;
//!
//! fn forge() -> OpenedRepository {
//!     OpenedRepository {
//!         connection: todo!(),
//!         identity: todo!(),
//!         _lock: todo!(),
//!     }
//! }
//! ```
//!
//! Neither the connection nor the held lock can be extracted from it.
//!
//! ```compile_fail,E0599
//! use ma_storage::OpenedRepository;
//!
//! fn extract(opened: &OpenedRepository) {
//!     let _ = opened.connection();
//! }
//! ```
//!
//! ```compile_fail,E0616
//! use ma_storage::OpenedRepository;
//!
//! fn extract(opened: OpenedRepository) {
//!     let _ = opened._lock;
//! }
//! ```
//!
//! The repository access service cannot be constructed downstream either.
//!
//! ```compile_fail,E0451
//! use ma_storage::PersonalRepositoryService;
//!
//! fn forge() -> PersonalRepositoryService {
//!     PersonalRepositoryService {
//!         deployment: todo!(),
//!         authority: todo!(),
//!         admission: todo!(),
//!     }
//! }
//! ```
//!
//! Nor can its authority or admission resources be extracted.
//!
//! ```compile_fail,E0616
//! use ma_storage::PersonalRepositoryService;
//!
//! fn extract(service: PersonalRepositoryService) {
//!     let _ = service.authority;
//! }
//! ```

pub mod error;
pub mod ids;
pub mod lock;
pub mod markdown;
pub mod model;
pub mod operational;
pub mod scanner;
pub mod settlement;

mod embedding;

pub use embedding::{
    EmbeddingIdentity, EmbeddingIdentityError, Normalization, MAX_DIMENSIONS, MAX_IDENTITY_FIELD,
};

// Isolated operational v2 foundation. Not wired into production paths.
#[cfg_attr(not(test), allow(dead_code))]
mod repository;

// Opaque, consistency-proven identity, validated physical paths and the held
// writer lock. Fields and constructors stay private; only the closed
// construction surface is public.
pub use repository::indexing::{
    IndexJob, IndexJobKind, IndexJobState, IndexingCommand, IndexingError, IndexingPrincipal,
    IndexingResponse, IndexingStatus, ReconcileReport, VectorJobCounts,
};
pub use repository::personal;
pub use repository::personal::FtsRecoveryReport;
pub use repository::projects::{
    normalize_workspace_path, ProjectRecord, ProjectUpsert, WorkspaceMappingResolution,
};
pub use repository::{
    OpenedRepository, PersonalRepositoryService, PersonalRepositoryStatus, RepositoryAccessError,
    RepositoryRuntimeSnapshot, RepositoryWriterLock, ValidatedRepositoryPaths,
    VerifiedRepositoryIdentity,
};

#[cfg(test)]
mod legacy_behavior_tests;
#[cfg(test)]
mod test_support;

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
    SettleReject, SettlementOutcome, SettlementState,
};
