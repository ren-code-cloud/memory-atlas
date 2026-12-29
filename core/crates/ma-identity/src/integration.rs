//! Trusted agent integration credential verification (MA-MVP-C).
//!
//! This module is the only production path that constructs an
//! [`AgentPrincipal`] from a presented credential. The record is untrusted
//! persistence data read from the accounts store; the presented value is
//! the SHA-256 hex digest of the operator-issued token. Verification
//! fails closed (one undifferentiated [`IdentityError::InvalidCredentials`])
//! for unknown, suspended, revoked, malformed or expired credentials.

use crate::error::IdentityError;
use crate::password::{lock_authority, PasswordAuthority};
use crate::principal::AgentPrincipal;

/// Untrusted persistence view of one `integrations` row, as read by the
/// accounts store. Carries digests only, never a plaintext token.
///
/// Crate-private on purpose: the only public minting path is
/// [`PasswordAuthority::verify_integration_token`], which reads the live
/// store. A public record plus verifier would let any downstream crate
/// forge an [`AgentPrincipal`] for an arbitrary owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IntegrationCredentialRecord {
    pub(crate) integration_id: String,
    pub(crate) owner_user_id: String,
    pub(crate) scopes: String,
    pub(crate) status: String,
    pub(crate) credential_hash: Option<String>,
    pub(crate) previous_credential_hash: Option<String>,
    pub(crate) grace_expires_at: Option<String>,
}

/// Verifies one presented credential digest against one integration record.
///
/// Rules: the integration must be `active`; the presented digest must equal
/// the current credential hash, or the previous hash while its grace expiry
/// is strictly in the future relative to `now` (canonical
/// `YYYY-MM-DDTHH:MM:SSZ`); scopes are parsed from a JSON string array and
/// malformed scopes deny. Plain `==` on hex digests is used (hashes of a
/// high-entropy token, not a secret-bearing comparison oracle).
pub(crate) fn verify_integration_credential(
    record: &IntegrationCredentialRecord,
    presented_hash_hex: &str,
    now: &str,
) -> Result<(AgentPrincipal, Vec<String>), IdentityError> {
    if record.status != "active"
        || record.integration_id.is_empty()
        || record.owner_user_id.is_empty()
        || !is_sha256_hex(presented_hash_hex)
        || !is_canonical_timestamp(now)
    {
        return Err(IdentityError::InvalidCredentials);
    }
    let scopes: Vec<String> =
        serde_json::from_str(&record.scopes).map_err(|_| IdentityError::InvalidCredentials)?;
    if scopes.iter().any(|scope| scope.is_empty()) {
        return Err(IdentityError::InvalidCredentials);
    }
    let current = record.credential_hash.as_deref() == Some(presented_hash_hex);
    let previous = record.previous_credential_hash.as_deref() == Some(presented_hash_hex)
        && record
            .grace_expires_at
            .as_deref()
            .is_some_and(|grace| is_canonical_timestamp(grace) && grace > now);
    if !current && !previous {
        return Err(IdentityError::InvalidCredentials);
    }
    let agent = AgentPrincipal::verified_agent(&record.integration_id, &record.owner_user_id)?;
    Ok((agent, scopes))
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn is_canonical_timestamp(value: &str) -> bool {
    matches!(ma_accounts::canonical_timestamp(value), Ok(canonical) if canonical == value)
}

impl PasswordAuthority {
    /// Re-verifies one presented plaintext integration token against the
    /// live accounts store and returns the verified agent principal plus
    /// its scopes. Runs as one bounded worker job, mirroring personal
    /// repository resolution, so revocation takes effect on the very next
    /// call. The token plaintext is hashed inside the job and never
    /// logged or rendered.
    pub async fn verify_integration_token(
        &self,
        presented_token: &str,
    ) -> Result<(AgentPrincipal, Vec<String>), IdentityError> {
        let presented_hash = ma_accounts::integration_token_hash(presented_token);
        let state = std::sync::Arc::clone(&self.state);
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.executor
            .submit_completing(
                move || {
                    let now = ma_accounts::now_timestamp();
                    let result = {
                        let guard = lock_authority(&state);
                        match guard
                            .store
                            .find_integration_by_credential_hash(&presented_hash)
                        {
                            Ok(Some(row)) => {
                                let record = IntegrationCredentialRecord {
                                    integration_id: row.integration_id,
                                    owner_user_id: row.owner_user_id,
                                    scopes: row.scopes,
                                    status: row.status,
                                    credential_hash: row.credential_hash,
                                    previous_credential_hash: row.previous_credential_hash,
                                    grace_expires_at: row.grace_expires_at,
                                };
                                verify_integration_credential(&record, &presented_hash, &now)
                            }
                            Ok(None) => Err(IdentityError::InvalidCredentials),
                            Err(_) => Err(IdentityError::AccountsUnavailable),
                        }
                    };
                    result
                },
                move |result| {
                    let _ = sender.send(result);
                },
            )
            .map_err(|_| IdentityError::AccountsUnavailable)?;
        receiver
            .await
            .map_err(|_| IdentityError::AccountsUnavailable)?
    }

    /// Resolves the live owner session and returns `(integration_id -> platform)`
    /// for all integrations belonging to that owner (used for human-readable
    /// source attribution in the proposal inbox).
    pub async fn integration_platforms_for_session(
        &self,
        presented_session: &str,
    ) -> Result<std::collections::HashMap<String, String>, IdentityError> {
        let presented = presented_session.to_owned();
        let state = std::sync::Arc::clone(&self.state);
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.executor
            .submit_completing(
                move || {
                    let mut guard = lock_authority(&state);
                    let row = match guard.store.resolve_presented_session(&presented) {
                        Ok(ma_accounts::SessionResolution::Resolved(row)) => row,
                        Ok(_) => return Err(IdentityError::InvalidCredentials),
                        Err(_) => return Err(IdentityError::AccountsUnavailable),
                    };
                    guard
                        .store
                        .integration_platforms_for_owner(&row.user_id)
                        .map_err(|_| IdentityError::AccountsUnavailable)
                },
                move |result| {
                    let _ = sender.send(result);
                },
            )
            .map_err(|_| IdentityError::AccountsUnavailable)?;
        receiver
            .await
            .map_err(|_| IdentityError::AccountsUnavailable)?
    }
}

#[cfg(test)]
mod integration_tests {
    use super::{verify_integration_credential, IntegrationCredentialRecord};
    use crate::IdentityError;

    const NOW: &str = "2026-12-27T12:00:00Z";
    const HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const PREV: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const OTHER: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

    fn record() -> IntegrationCredentialRecord {
        IntegrationCredentialRecord {
            integration_id: "int-1".to_owned(),
            owner_user_id: "user-1".to_owned(),
            scopes: "[\"read\",\"propose\"]".to_owned(),
            status: "active".to_owned(),
            credential_hash: Some(HASH.to_owned()),
            previous_credential_hash: None,
            grace_expires_at: None,
        }
    }

    #[test]
    fn active_current_hash_verifies_and_derives_principal() {
        let (agent, scopes) = verify_integration_credential(&record(), HASH, NOW).expect("verify");
        assert_eq!(agent.principal_id().as_str(), "agent:int-1");
        assert_eq!(agent.integration_id(), "int-1");
        assert_eq!(agent.owner_user_id(), "user-1");
        assert_eq!(scopes, vec!["read".to_owned(), "propose".to_owned()]);
    }

    #[test]
    fn suspended_revoked_and_unknown_statuses_deny() {
        for status in ["suspended", "revoked", "disabled", ""] {
            let mut rec = record();
            rec.status = status.to_owned();
            assert_eq!(
                verify_integration_credential(&rec, HASH, NOW),
                Err(IdentityError::InvalidCredentials),
                "{status}"
            );
        }
    }

    #[test]
    fn wrong_hash_and_malformed_presented_deny() {
        assert_eq!(
            verify_integration_credential(&record(), OTHER, NOW),
            Err(IdentityError::InvalidCredentials)
        );
        assert_eq!(
            verify_integration_credential(&record(), "not-hex", NOW),
            Err(IdentityError::InvalidCredentials)
        );
        assert_eq!(
            verify_integration_credential(&record(), &HASH.to_uppercase(), NOW),
            Err(IdentityError::InvalidCredentials)
        );
    }

    #[test]
    fn previous_hash_requires_future_grace() {
        let mut rec = record();
        rec.previous_credential_hash = Some(PREV.to_owned());
        rec.grace_expires_at = Some("2026-12-28T12:00:00Z".to_owned());
        // Within grace: accepted.
        assert!(verify_integration_credential(&rec, PREV, NOW).is_ok());
        // At the expiry instant: no longer in the future.
        assert_eq!(
            verify_integration_credential(&rec, PREV, "2026-12-28T12:00:00Z"),
            Err(IdentityError::InvalidCredentials)
        );
        // Past grace: denied.
        assert_eq!(
            verify_integration_credential(&rec, PREV, "2026-12-29T12:00:00Z"),
            Err(IdentityError::InvalidCredentials)
        );
        // Previous hash without a grace expiry: denied.
        let mut rec = record();
        rec.previous_credential_hash = Some(PREV.to_owned());
        assert_eq!(
            verify_integration_credential(&rec, PREV, NOW),
            Err(IdentityError::InvalidCredentials)
        );
        // Current hash still verifies alongside a live previous hash.
        assert!(verify_integration_credential(&rec, HASH, NOW).is_ok());
    }

    #[test]
    fn malformed_scopes_deny() {
        for scopes in ["not-json", "{\"read\":true}", "[1]", "[\"\"]", ""] {
            let mut rec = record();
            rec.scopes = scopes.to_owned();
            assert_eq!(
                verify_integration_credential(&rec, HASH, NOW),
                Err(IdentityError::InvalidCredentials),
                "{scopes}"
            );
        }
    }

    #[test]
    fn empty_identity_fields_deny() {
        let mut rec = record();
        rec.integration_id = String::new();
        assert_eq!(
            verify_integration_credential(&rec, HASH, NOW),
            Err(IdentityError::InvalidCredentials)
        );
        let mut rec = record();
        rec.owner_user_id = String::new();
        assert_eq!(
            verify_integration_credential(&rec, HASH, NOW),
            Err(IdentityError::InvalidCredentials)
        );
    }
}
