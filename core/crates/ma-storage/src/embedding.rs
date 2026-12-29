//! Deterministic embedding identity and vector record identity (EMB-03).
//!
//! One embedding space is defined by the provider, model, model revision,
//! dimensions, preprocessing version and normalization configuration. The
//! space key is a stable digest of exactly those fields, so a model or
//! preprocessing change produces a different space instead of silently mixing
//! incompatible vectors.
//!
//! Vector records are identified by the memory, revision, canonical content
//! hash and space. Re-embedding the same input in the same space converges on
//! the same record identity.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Domain separator for the space key.
const SPACE_DOMAIN: &str = "ma-embedding-space-v1";
/// Domain separator for one vector record.
const VECTOR_DOMAIN: &str = "ma-embedding-vector-v1";
/// Domain separator for an input digest.
const INPUT_DOMAIN: &str = "ma-embedding-input-v1";
/// Upper bound on one identity field.
pub const MAX_IDENTITY_FIELD: usize = 200;
/// Hard dimension bound for a personal deployment.
pub const MAX_DIMENSIONS: u32 = 4096;

/// How vectors are normalized before storage.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Normalization {
    None,
    /// Unit length, with the epsilon used to avoid division by zero.
    L2 {
        epsilon: f64,
    },
}

impl Normalization {
    fn label(&self) -> String {
        match self {
            Self::None => "none".to_owned(),
            Self::L2 { epsilon } => format!("l2:{epsilon}"),
        }
    }
}

/// One validated embedding space identity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddingIdentity {
    pub provider: String,
    pub model: String,
    pub model_revision: String,
    pub dimensions: u32,
    pub preprocessing_version: String,
    pub normalization: Normalization,
}

/// Typed identity failure. It never carries model output or user text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmbeddingIdentityError {
    EmptyField,
    FieldTooLong,
    InvalidDimensions,
    InvalidNormalization,
}

impl std::fmt::Display for EmbeddingIdentityError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::EmptyField => "an embedding identity field is empty",
            Self::FieldTooLong => "an embedding identity field is too long",
            Self::InvalidDimensions => "embedding dimensions are out of range",
            Self::InvalidNormalization => "the normalization configuration is invalid",
        })
    }
}

impl std::error::Error for EmbeddingIdentityError {}

fn hex(digest: impl AsRef<[u8]>) -> String {
    digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn field(value: &str) -> Result<&str, EmbeddingIdentityError> {
    if value.is_empty() {
        return Err(EmbeddingIdentityError::EmptyField);
    }
    if value.len() > MAX_IDENTITY_FIELD {
        return Err(EmbeddingIdentityError::FieldTooLong);
    }
    Ok(value)
}

impl EmbeddingIdentity {
    /// Validates every field and returns the identity.
    pub fn new(
        provider: impl Into<String>,
        model: impl Into<String>,
        model_revision: impl Into<String>,
        dimensions: u32,
        preprocessing_version: impl Into<String>,
        normalization: Normalization,
    ) -> Result<Self, EmbeddingIdentityError> {
        let identity = Self {
            provider: provider.into(),
            model: model.into(),
            model_revision: model_revision.into(),
            dimensions,
            preprocessing_version: preprocessing_version.into(),
            normalization,
        };
        identity.validate()?;
        Ok(identity)
    }

    /// The frozen local deployment identity (EMB-03): Ollama serving
    /// `nomic-embed-text` under the `local` revision tag, 768 dimensions,
    /// `plain-v1` preprocessing, L2 normalization with epsilon 1e-12.
    /// Single source for the default space every layer schedules under.
    pub fn local_default() -> Self {
        Self::new(
            "ollama",
            "nomic-embed-text",
            "local",
            768,
            "plain-v1",
            Normalization::L2 { epsilon: 1e-12 },
        )
        .expect("static local identity is valid")
    }

    pub fn validate(&self) -> Result<(), EmbeddingIdentityError> {
        field(&self.provider)?;
        field(&self.model)?;
        field(&self.model_revision)?;
        field(&self.preprocessing_version)?;
        if self.dimensions == 0 || self.dimensions > MAX_DIMENSIONS {
            return Err(EmbeddingIdentityError::InvalidDimensions);
        }
        if let Normalization::L2 { epsilon } = self.normalization {
            if !epsilon.is_finite() || epsilon < 0.0 {
                return Err(EmbeddingIdentityError::InvalidNormalization);
            }
        }
        Ok(())
    }

    /// Canonical ordered field list. Order is fixed, so the encoding never
    /// depends on map iteration.
    fn canonical(&self) -> Vec<(&'static str, String)> {
        vec![
            ("provider", self.provider.clone()),
            ("model", self.model.clone()),
            ("modelRevision", self.model_revision.clone()),
            ("dimensions", self.dimensions.to_string()),
            ("preprocessingVersion", self.preprocessing_version.clone()),
            ("normalization", self.normalization.label()),
        ]
    }

    /// Stable digest of the complete identity. Equal identities share a space
    /// and any changed field produces a different one.
    pub fn space_key(&self) -> String {
        let encoded = serde_json::to_string(&self.canonical()).unwrap_or_default();
        let mut digest = Sha256::new();
        digest.update(SPACE_DOMAIN.as_bytes());
        digest.update([0u8]);
        digest.update(encoded.as_bytes());
        hex(digest.finalize())
    }

    /// Digest of one exact input text under this preprocessing version.
    pub fn input_digest(&self, text: &str) -> String {
        let mut digest = Sha256::new();
        digest.update(INPUT_DOMAIN.as_bytes());
        digest.update([0u8]);
        digest.update(self.preprocessing_version.as_bytes());
        digest.update([0u8]);
        digest.update((text.len() as u64).to_le_bytes());
        digest.update(text.as_bytes());
        hex(digest.finalize())
    }

    /// Identity of one stored vector record. Length prefixes keep the parts
    /// unambiguous.
    pub fn vector_id(&self, memory: &str, revision: i64, content_hash: &str) -> String {
        let mut digest = Sha256::new();
        digest.update(VECTOR_DOMAIN.as_bytes());
        for part in [
            self.space_key(),
            memory.to_owned(),
            revision.to_string(),
            content_hash.to_owned(),
        ] {
            digest.update([0u8]);
            digest.update((part.len() as u64).to_le_bytes());
            digest.update(part.as_bytes());
        }
        hex(digest.finalize())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity() -> EmbeddingIdentity {
        EmbeddingIdentity::new(
            "ollama",
            "nomic-embed-text",
            "0a109f42",
            768,
            "plain-v1",
            Normalization::L2 { epsilon: 1e-12 },
        )
        .expect("valid identity")
    }

    #[test]
    fn equal_identities_share_a_space_and_records_are_stable() {
        let first = identity();
        let second = identity();
        assert_eq!(first.space_key(), second.space_key());
        assert_eq!(first.space_key().len(), 64);
        assert_eq!(
            first.vector_id("0190c0e0-0000-7000-8000-000000000001", 3, "abc"),
            second.vector_id("0190c0e0-0000-7000-8000-000000000001", 3, "abc"),
        );
    }

    #[test]
    fn every_identity_field_changes_the_space() {
        let base = identity().space_key();
        let variants = [
            EmbeddingIdentity {
                provider: "other".into(),
                ..identity()
            },
            EmbeddingIdentity {
                model: "other".into(),
                ..identity()
            },
            EmbeddingIdentity {
                model_revision: "other".into(),
                ..identity()
            },
            EmbeddingIdentity {
                dimensions: 384,
                ..identity()
            },
            EmbeddingIdentity {
                preprocessing_version: "plain-v2".into(),
                ..identity()
            },
            EmbeddingIdentity {
                normalization: Normalization::None,
                ..identity()
            },
        ];
        for variant in variants {
            assert_ne!(variant.space_key(), base);
        }
    }

    #[test]
    fn vector_identity_binds_memory_revision_and_content() {
        let identity = identity();
        let base = identity.vector_id("m-1", 1, "hash-a");
        assert_ne!(base, identity.vector_id("m-2", 1, "hash-a"));
        assert_ne!(base, identity.vector_id("m-1", 2, "hash-a"));
        assert_ne!(base, identity.vector_id("m-1", 1, "hash-b"));
        assert_ne!(
            base,
            EmbeddingIdentity {
                dimensions: 384,
                ..identity.clone()
            }
            .vector_id("m-1", 1, "hash-a")
        );
    }

    #[test]
    fn input_digest_is_exact_and_bounded_to_the_version() {
        let identity = identity();
        assert_eq!(identity.input_digest("café"), identity.input_digest("café"));
        assert_ne!(identity.input_digest("café"), identity.input_digest("cafe"));
        assert_ne!(identity.input_digest("a"), identity.input_digest("a "));
        let other = EmbeddingIdentity {
            preprocessing_version: "plain-v2".into(),
            ..identity.clone()
        };
        assert_ne!(identity.input_digest("same"), other.input_digest("same"));
    }

    #[test]
    fn validation_rejects_empty_long_and_out_of_range_values() {
        assert_eq!(
            EmbeddingIdentity::new("", "m", "r", 768, "p", Normalization::None).unwrap_err(),
            EmbeddingIdentityError::EmptyField
        );
        assert_eq!(
            EmbeddingIdentity::new("p", "m", "r", 0, "p", Normalization::None).unwrap_err(),
            EmbeddingIdentityError::InvalidDimensions
        );
        assert_eq!(
            EmbeddingIdentity::new("p", "m", "r", MAX_DIMENSIONS + 1, "p", Normalization::None)
                .unwrap_err(),
            EmbeddingIdentityError::InvalidDimensions
        );
        assert_eq!(
            EmbeddingIdentity::new(
                "p".repeat(MAX_IDENTITY_FIELD + 1),
                "m",
                "r",
                768,
                "p",
                Normalization::None
            )
            .unwrap_err(),
            EmbeddingIdentityError::FieldTooLong
        );
        assert_eq!(
            EmbeddingIdentity::new("p", "m", "r", 768, "p", Normalization::L2 { epsilon: -1.0 })
                .unwrap_err(),
            EmbeddingIdentityError::InvalidNormalization
        );
    }
}
