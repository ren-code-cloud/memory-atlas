//! Agent integration credential store methods (MA-MVP-C).
//!
//! Integrations are deployment-level rows owned by one user. Only the
//! SHA-256 hex digest of a credential token is stored; the plaintext token
//! is returned exactly once from issue/rotate and never persisted. This
//! crate deliberately does not construct an `AgentPrincipal`: trusted
//! verification lives in `ma-identity`.

use rusqlite::{params, OptionalExtension, TransactionBehavior};
use sha2::{Digest, Sha256};

use crate::audit::{
    authentication_event, insert_authentication_audit, AuthenticationAuditContext,
    INTEGRATION_ISSUED_EVENT, INTEGRATION_REVOKED_EVENT, INTEGRATION_ROTATED_EVENT,
};
use crate::clock::{add_seconds, now_timestamp};
use crate::error::AccountsError;
use crate::ids::new_uuid7;
use crate::store::AccountsStore;

/// One persisted integration row, as untrusted persistence data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntegrationRecord {
    pub integration_id: String,
    pub owner_user_id: String,
    pub platform: String,
    pub scopes: String,
    pub status: String,
    pub credential_hash: Option<String>,
    pub previous_credential_hash: Option<String>,
    pub grace_expires_at: Option<String>,
    pub credential_rotated_at: Option<String>,
    pub created_at: String,
    pub revoked_at: Option<String>,
}

const INTEGRATION_COLUMNS: &str = "integration_id, owner_user_id, platform, scopes, status, \
    credential_hash, previous_credential_hash, grace_expires_at, \
    credential_rotated_at, created_at, revoked_at";

fn integration_from_row(row: &rusqlite::Row<'_>) -> Result<IntegrationRecord, rusqlite::Error> {
    Ok(IntegrationRecord {
        integration_id: row.get(0)?,
        owner_user_id: row.get(1)?,
        platform: row.get(2)?,
        scopes: row.get(3)?,
        status: row.get(4)?,
        credential_hash: row.get(5)?,
        previous_credential_hash: row.get(6)?,
        grace_expires_at: row.get(7)?,
        credential_rotated_at: row.get(8)?,
        created_at: row.get(9)?,
        revoked_at: row.get(10)?,
    })
}

/// SHA-256 hex digest of one plaintext integration token.
pub fn integration_token_hash(token: &str) -> String {
    format!("{:x}", Sha256::digest(token.as_bytes()))
}

/// Scopes an integration credential may ever carry (Fix 4). Anything
/// outside this allowlist fails closed at issue time.
pub(crate) const ALLOWED_INTEGRATION_SCOPES: [&str; 2] = ["read", "propose"];

fn random_token() -> Result<String, AccountsError> {
    let mut bytes = [0u8; 32];
    // Fail closed: an entropy-source failure is a store error, never a
    // time-derived fallback token.
    getrandom::fill(&mut bytes).map_err(|_| {
        AccountsError::Io(std::io::Error::other("secure random source unavailable"))
    })?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn valid_hash_shape(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn integration_audit(
    event_type: &str,
    integration_id: &str,
    occurred_at: &str,
    reason: &'static str,
) -> Result<crate::audit::NewAuditEvent, AccountsError> {
    let audit_id = new_uuid7();
    let request_id = format!("integration:{}:{}", reason, new_uuid7());
    authentication_event(
        event_type,
        AuthenticationAuditContext {
            audit_id: &audit_id,
            occurred_at,
            request_id: &request_id,
            target_kind: "integration",
            target_id: integration_id,
            reason,
            actor_user_id: None,
            actor_principal_id: None,
        },
    )
}

impl AccountsStore {
    /// Issues one integration credential for an owner. Returns
    /// `(integration_id, token_plaintext)`; the plaintext is shown to the
    /// operator exactly once and only its SHA-256 hex digest is stored.
    pub fn issue_integration(
        &mut self,
        owner_user_id: &str,
        platform: &str,
        scopes: &[String],
    ) -> Result<(String, String), AccountsError> {
        if owner_user_id.is_empty() || owner_user_id.contains('\0') {
            return Err(AccountsError::InvalidInput(
                "owner user id must be nonempty and NUL-free".to_owned(),
            ));
        }
        if platform.trim().is_empty() || platform.len() > 128 || platform.contains('\0') {
            return Err(AccountsError::InvalidInput(
                "platform must be nonempty and bounded".to_owned(),
            ));
        }
        if scopes.is_empty() {
            return Err(AccountsError::InvalidInput(
                "integration scopes must not be empty".to_owned(),
            ));
        }
        for scope in scopes {
            if scope.is_empty() || scope.len() > 64 || scope.chars().any(char::is_control) {
                return Err(AccountsError::InvalidInput(
                    "integration scope must be nonempty and bounded".to_owned(),
                ));
            }
            if !ALLOWED_INTEGRATION_SCOPES.contains(&scope.as_str()) {
                return Err(AccountsError::InvalidInput(
                    "integration scope is not allowed".to_owned(),
                ));
            }
        }
        let scopes_json = serde_json::to_string(scopes)
            .map_err(|_| AccountsError::InvalidInput("scopes are not serializable".to_owned()))?;
        let token = random_token()?;
        let hash = integration_token_hash(&token);
        let integration_id = new_uuid7();
        let now = now_timestamp();
        let event = integration_audit(INTEGRATION_ISSUED_EVENT, &integration_id, &now, "issue")?;
        let transaction = self
            .connection_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Issue-time hardening: the owner must exist and be active. The
        // status is read inside the same transaction as the insert.
        let owner_status: Option<String> = transaction
            .query_row(
                "SELECT status FROM users WHERE user_id = ?1",
                params![owner_user_id],
                |row| row.get(0),
            )
            .optional()?;
        match owner_status.as_deref() {
            Some("active") => {}
            Some(_) => {
                return Err(AccountsError::InvalidInput(
                    "owner account is not active".to_owned(),
                ));
            }
            None => {
                return Err(AccountsError::InvalidInput(
                    "owner account not found".to_owned(),
                ));
            }
        }
        transaction.execute(
            "INSERT INTO integrations(integration_id, owner_user_id, platform, scopes, status, \
             credential_hash, created_at) VALUES (?1, ?2, ?3, ?4, 'active', ?5, ?6)",
            params![
                integration_id,
                owner_user_id,
                platform,
                scopes_json,
                hash,
                now
            ],
        )?;
        insert_authentication_audit(&transaction, &event)
            .map_err(|_| AccountsError::AuditFailure)?;
        transaction.commit()?;
        Ok((integration_id, token))
    }

    /// Finds the integration row whose current or previous credential hash
    /// matches `hash` (64 lowercase hex chars). Malformed hashes return
    /// `None`. The row is untrusted persistence data; the caller must run
    /// the trusted verifier in `ma-identity` before trusting it.
    pub fn find_integration_by_credential_hash(
        &self,
        hash: &str,
    ) -> Result<Option<IntegrationRecord>, AccountsError> {
        if !valid_hash_shape(hash) {
            return Ok(None);
        }
        let sql_current = format!(
            "SELECT {INTEGRATION_COLUMNS} FROM integrations WHERE credential_hash = ?1 LIMIT 1"
        );
        let mut statement = self.connection().prepare(&sql_current)?;
        let mut rows = statement.query(params![hash])?;
        if let Some(row) = rows.next()? {
            return Ok(Some(integration_from_row(row)?));
        }
        drop(rows);
        drop(statement);
        let sql_previous = format!(
            "SELECT {INTEGRATION_COLUMNS} FROM integrations \
             WHERE previous_credential_hash = ?1 LIMIT 1"
        );
        let mut statement = self.connection().prepare(&sql_previous)?;
        let mut rows = statement.query(params![hash])?;
        match rows.next()? {
            Some(row) => Ok(Some(integration_from_row(row)?)),
            None => Ok(None),
        }
    }

    /// Returns `(integration_id -> platform)` for every integration owned by
    /// `owner_user_id` (including revoked integrations so historical pending
    /// proposals retain accurate source attribution). Never returns tokens or
    /// credential hashes.
    pub fn integration_platforms_for_owner(
        &self,
        owner_user_id: &str,
    ) -> Result<std::collections::HashMap<String, String>, AccountsError> {
        let mut statement = self.connection().prepare(
            "SELECT integration_id, platform FROM integrations WHERE owner_user_id = ?1",
        )?;
        let rows = statement.query_map(params![owner_user_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut map = std::collections::HashMap::new();
        for row in rows {
            let (id, platform) = row?;
            map.insert(id, platform);
        }
        Ok(map)
    }

    /// Revokes one integration: status becomes `revoked`, both credential
    /// hashes and the grace expiry are cleared, and `revoked_at` is set.
    /// Verification fails closed on the status even if a hash survived.
    pub fn revoke_integration(&mut self, integration_id: &str) -> Result<(), AccountsError> {
        if integration_id.is_empty() {
            return Err(AccountsError::InvalidInput(
                "integration id must not be empty".to_owned(),
            ));
        }
        let now = now_timestamp();
        let event = integration_audit(INTEGRATION_REVOKED_EVENT, integration_id, &now, "revoke")?;
        let transaction = self
            .connection_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let updated = transaction.execute(
            "UPDATE integrations SET status = 'revoked', credential_hash = NULL, \
             previous_credential_hash = NULL, grace_expires_at = NULL, revoked_at = ?1 \
             WHERE integration_id = ?2 AND status <> 'revoked'",
            params![now, integration_id],
        )?;
        if updated != 1 {
            return Err(AccountsError::InvalidInput(
                "integration not found or already revoked".to_owned(),
            ));
        }
        insert_authentication_audit(&transaction, &event)
            .map_err(|_| AccountsError::AuditFailure)?;
        transaction.commit()?;
        Ok(())
    }

    /// Rotates one active integration credential. The old current hash
    /// becomes the previous hash with a 24h grace window; returns the new
    /// plaintext token exactly once.
    pub fn rotate_integration(&mut self, integration_id: &str) -> Result<String, AccountsError> {
        if integration_id.is_empty() {
            return Err(AccountsError::InvalidInput(
                "integration id must not be empty".to_owned(),
            ));
        }
        let now = now_timestamp();
        let grace = add_seconds(&now, 24 * 60 * 60)?;
        let token = random_token()?;
        let new_hash = integration_token_hash(&token);
        let event = integration_audit(INTEGRATION_ROTATED_EVENT, integration_id, &now, "rotate")?;
        let transaction = self
            .connection_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let sql =
            format!("SELECT {INTEGRATION_COLUMNS} FROM integrations WHERE integration_id = ?1");
        let mut statement = transaction.prepare(&sql)?;
        let record = statement
            .query_row(params![integration_id], integration_from_row)
            .optional()?;
        drop(statement);
        let record = record
            .ok_or_else(|| AccountsError::InvalidInput("integration not found".to_owned()))?;
        if record.status != "active" {
            return Err(AccountsError::InvalidInput(
                "only an active integration can be rotated".to_owned(),
            ));
        }
        let old_hash = record.credential_hash.clone().ok_or_else(|| {
            AccountsError::InvalidInput("active integration carries no credential hash".to_owned())
        })?;
        if old_hash == new_hash {
            return Err(AccountsError::CredentialChanged);
        }
        let updated = transaction.execute(
            "UPDATE integrations SET credential_hash = ?1, previous_credential_hash = ?2, \
             grace_expires_at = ?3, credential_rotated_at = ?4 \
             WHERE integration_id = ?5 AND status = 'active' AND credential_hash = ?6",
            params![new_hash, old_hash, grace, now, integration_id, old_hash],
        )?;
        if updated != 1 {
            return Err(AccountsError::CredentialChanged);
        }
        insert_authentication_audit(&transaction, &event)
            .map_err(|_| AccountsError::AuditFailure)?;
        transaction.commit()?;
        Ok(token)
    }
}

#[cfg(test)]
mod integration_tests {
    use super::integration_token_hash;
    use crate::store::AccountsStore;
    use crate::test_support::TestRoot;
    use crate::AccountsError;

    fn seeded_store(tag: &str) -> (TestRoot, AccountsStore) {
        let root = TestRoot::create(tag);
        let store = AccountsStore::initialize(root.path()).expect("initialize");
        store
            .connection_for_test()
            .execute(
                "INSERT INTO users(user_id, principal_id, email, full_name, status, created_at, updated_at) \
                 VALUES ('user-1', 'human:user-1', 'user1@example.test', 'User One', 'active', \
                 '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                [],
            )
            .expect("seed user");
        (root, store)
    }

    #[test]
    fn issue_lookup_rotate_grace_and_revoke_roundtrip() {
        let (_root, mut store) = seeded_store("integration-roundtrip");
        let scopes = vec!["read".to_owned(), "propose".to_owned()];
        let (integration_id, token) = store
            .issue_integration("user-1", "opencode", &scopes)
            .expect("issue");
        assert_eq!(token.len(), 64);
        let hash = integration_token_hash(&token);
        let found = store
            .find_integration_by_credential_hash(&hash)
            .expect("lookup")
            .expect("found by current hash");
        assert_eq!(found.integration_id, integration_id);
        assert_eq!(found.owner_user_id, "user-1");
        assert_eq!(found.status, "active");
        assert_eq!(found.credential_hash.as_deref(), Some(hash.as_str()));
        assert!(store
            .find_integration_by_credential_hash("zz")
            .expect("lookup malformed")
            .is_none());

        let new_token = store.rotate_integration(&integration_id).expect("rotate");
        assert_ne!(new_token, token);
        let new_hash = integration_token_hash(&new_token);
        let by_new = store
            .find_integration_by_credential_hash(&new_hash)
            .expect("lookup new")
            .expect("found new");
        assert_eq!(
            by_new.previous_credential_hash.as_deref(),
            Some(hash.as_str())
        );
        assert!(by_new.grace_expires_at.is_some());
        assert!(by_new.credential_rotated_at.is_some());
        // Previous hash still resolves during the grace window (the trusted
        // verifier in ma-identity enforces the expiry itself).
        let by_old = store
            .find_integration_by_credential_hash(&hash)
            .expect("lookup old")
            .expect("found old via previous");
        assert_eq!(by_old.integration_id, integration_id);

        store.revoke_integration(&integration_id).expect("revoke");
        assert!(store
            .find_integration_by_credential_hash(&new_hash)
            .expect("lookup revoked")
            .is_none());
        assert!(store
            .find_integration_by_credential_hash(&hash)
            .expect("lookup revoked old")
            .is_none());
        // Double revoke and rotate-after-revoke fail closed.
        assert!(matches!(
            store.revoke_integration(&integration_id),
            Err(AccountsError::InvalidInput(_))
        ));
        assert!(matches!(
            store.rotate_integration(&integration_id),
            Err(AccountsError::InvalidInput(_))
        ));
    }

    #[test]
    fn issue_rejects_unknown_owner_and_bad_input() {
        let (_root, mut store) = seeded_store("integration-invalid");
        assert!(store
            .issue_integration("missing-user", "opencode", &["read".to_owned()])
            .is_err());
        assert!(matches!(
            store.issue_integration("user-1", "", &["read".to_owned()]),
            Err(AccountsError::InvalidInput(_))
        ));
        assert!(matches!(
            store.issue_integration("user-1", "opencode", &["".to_owned()]),
            Err(AccountsError::InvalidInput(_))
        ));
    }

    #[test]
    fn issue_rejects_non_active_owner_empty_scopes_and_bad_scope() {
        let (_root, mut store) = seeded_store("integration-hardening");
        // Empty scope list fails closed.
        assert!(matches!(
            store.issue_integration("user-1", "opencode", &[]),
            Err(AccountsError::InvalidInput(_))
        ));
        // Any scope outside {read, propose} fails closed.
        for scopes in [
            vec!["write".to_owned()],
            vec!["admin".to_owned()],
            vec!["read".to_owned(), "publish".to_owned()],
        ] {
            assert!(
                matches!(
                    store.issue_integration("user-1", "opencode", &scopes),
                    Err(AccountsError::InvalidInput(_))
                ),
                "{scopes:?}"
            );
        }
        // A non-active owner (users.status is active|disabled) cannot be
        // issued a credential.
        store
            .connection_for_test()
            .execute(
                "INSERT INTO users(user_id, principal_id, email, full_name, status, created_at, updated_at) \
                 VALUES ('user-disabled', 'human:user-disabled', 'disabled@example.test', 'Disabled User', 'disabled', \
                 '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                [],
            )
            .expect("seed disabled user");
        assert!(matches!(
            store.issue_integration(
                "user-disabled",
                "opencode",
                &["read".to_owned(), "propose".to_owned()]
            ),
            Err(AccountsError::InvalidInput(ref message)) if message.contains("not active")
        ));
        // The active owner still issues normally.
        assert!(store
            .issue_integration("user-1", "opencode", &["propose".to_owned()])
            .is_ok());
    }

    #[test]
    fn hash_reuse_triggers_still_enforced_after_issue() {
        let (_root, mut store) = seeded_store("integration-trigger");
        let (_id, token) = store
            .issue_integration("user-1", "opencode", &["read".to_owned()])
            .expect("issue");
        let hash = integration_token_hash(&token);
        let error = store
            .connection_for_test()
            .execute(
                "INSERT INTO integrations(integration_id, owner_user_id, platform, scopes, status, \
                 previous_credential_hash, grace_expires_at, created_at) \
                 VALUES ('int-x', 'user-1', 'opencode', '[]', 'suspended', ?1, \
                 '2026-01-02T00:00:00Z', '2026-01-01T00:00:00Z')",
                [hash.as_str()],
            )
            .expect_err("cross-column hash reuse must abort");
        assert!(format!("{error}").contains("reused"));
    }
}
