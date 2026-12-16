// The ledger port is consumed only by statically-dispatched, in-workspace
// implementors, so the async_fn_in_trait auto-trait caveat does not apply yet.
// Revisit when a dyn (boxed) transport binds this trait.
#![allow(async_fn_in_trait)]

pub mod encoding;
pub mod errors;
pub mod identity;
pub mod memory;
pub mod memory_read;
pub mod port;
pub mod query;
pub mod record;
pub mod retrieval;
pub mod service;

pub use errors::ServiceError;
pub use memory_read::{
    GraphView, MemoryRead, MemoryReadQuery, MemorySourceRead, RelationshipRead, RelationshipsView,
};
pub use port::{
    EmbeddingFailureKind, EmbeddingPort, EmbeddingProviderError, EmbeddingSearchFilter,
    EmbeddingSearchHit, ExternalProposalLedger, LedgerError, LexicalHit, MemoryEmbeddingSearch,
    MemoryLexicalSearch, MemoryQueryStore, ProviderIdentity, QueryError,
};
pub use query::MemoryQueryService;
pub use record::{Actor, Decision, ExternalProposalRecord};
pub use retrieval::{
    HybridSearchOutcome, HybridSearchResult, HybridSearchService, RetrievalError, RetrievalService,
    SearchRequest,
};
pub use service::{ExternalProposalService, ProposalContext, RegisterExternalProposalInput};
