//! Service-level error taxonomy mirroring the TypeScript application errors
//! (ValidationError, ConflictError). The HTTP boundary maps these at the
//! parity milestone: Validation -> 400 family, Conflict -> 409, Infra -> 500.
//! Error strings are behavioral data for differential testing, not text for
//! end users.

use std::fmt;

pub const DURABLE_STORAGE_UNAVAILABLE: &str = "durable external proposal storage is unavailable";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceError {
    Validation(String),
    Conflict(String),
    Infra(String),
}

impl ServiceError {
    pub fn message(&self) -> &str {
        match self {
            ServiceError::Validation(message)
            | ServiceError::Conflict(message)
            | ServiceError::Infra(message) => message,
        }
    }
}

impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ServiceError::Validation(message) => write!(f, "validation error: {message}"),
            ServiceError::Conflict(message) => write!(f, "conflict error: {message}"),
            ServiceError::Infra(message) => write!(f, "infrastructure error: {message}"),
        }
    }
}

impl std::error::Error for ServiceError {}

pub const EXTERNAL_REF_INVALID: &str = "externalRef is not a valid OpenCode task reference";
pub const CANDIDATE_ID_NOT_HASH: &str = "candidateId must be a SHA-256 proposal identity";
pub const PROPOSAL_PROVENANCE_INVALID: &str =
    "proposal must be active canonical knowledge with matching OpenCode provenance";
pub const CANDIDATE_ID_MISMATCH: &str = "candidateId does not match the immutable proposal content";
pub const CONTEXT_BINDING_INVALID: &str = "proposalContext has an invalid task/question binding";
pub const ARTIFACT_INVALID: &str = "artifact must be a topic artifact reference";
pub const CONTEXT_CONTENT_CONFLICT: &str =
    "proposal identity already exists with different content or task binding";
pub const SESSION_ID_INVALID: &str = "sessionId must be an OpenCode session id";
pub const PENDING_AT_VERSION_CONFLICT: &str =
    "proposal is no longer pending at the requested version";
