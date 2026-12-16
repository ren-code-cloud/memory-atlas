use std::num::NonZeroU32;

use crate::{DomainError, IdentifierKind};

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProposalId(String);

impl ProposalId {
    /// Builds an opaque proposal-lineage identifier. Existing candidate IDs
    /// can be represented, but mapping legacy candidate IDs to this identity
    /// remains an API/persistence compatibility decision.
    pub fn new(value: impl Into<String>) -> Result<Self, DomainError> {
        let value = value.into();
        if !is_opaque_identifier(&value) {
            return Err(DomainError::InvalidIdentifier(IdentifierKind::ProposalId));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ContentHash(String);

impl ContentHash {
    /// Accepts a SHA-256-shaped digest; calculation and canonical serialization
    /// intentionally remain at a future trusted boundary.
    pub fn new(value: impl Into<String>) -> Result<Self, DomainError> {
        let value = value.into();
        if !is_sha256_hex(&value) {
            return Err(DomainError::InvalidIdentifier(IdentifierKind::ContentHash));
        }
        Ok(Self(value.to_ascii_lowercase()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

macro_rules! opaque_id {
    ($name:ident, $kind:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(String);

        impl $name {
            pub fn new(value: impl Into<String>) -> Result<Self, DomainError> {
                let value = value.into();
                let valid = !value.is_empty()
                    && value.len() <= 128
                    && value.bytes().all(|byte| byte.is_ascii_graphic());
                if !valid {
                    return Err(DomainError::InvalidIdentifier(IdentifierKind::$kind));
                }
                Ok(Self(value))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
    };
}

opaque_id!(IdempotencyKey, IdempotencyKey);
opaque_id!(PrincipalId, PrincipalId);
opaque_id!(PresentationId, PresentationId);
opaque_id!(ChallengeId, ChallengeId);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProposalVersion(NonZeroU32);

impl ProposalVersion {
    pub fn new(value: u32) -> Result<Self, DomainError> {
        NonZeroU32::new(value)
            .map(Self)
            .ok_or(DomainError::InvalidVersion)
    }

    pub fn get(self) -> u32 {
        self.0.get()
    }

    pub(crate) fn next(self) -> Result<Self, DomainError> {
        self.get()
            .checked_add(1)
            .ok_or(DomainError::VersionExhausted)
            .and_then(Self::new)
    }
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn is_opaque_identifier(value: &str) -> bool {
    !value.is_empty() && value.len() <= 128 && value.bytes().all(|byte| byte.is_ascii_graphic())
}
