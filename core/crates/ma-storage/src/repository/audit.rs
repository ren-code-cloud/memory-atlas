use rusqlite::{params, Connection};
use serde_json::json;

use super::identity::RepositoryIdentityRecord;
use super::{text_problem, validate_utc_timestamp, validate_utc_timestamp_rust, RepositoryError};

/// Allowlisted audit payloads.
///
/// Details JSON is generated here and is never caller-supplied, so credentials,
/// tokens, raw memory content and sensitive diagnostics cannot be persisted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AuditPayload {
    RepositoryCreated {
        repository_id: String,
        workspace_id: String,
        layout_version: i64,
    },
}

impl AuditPayload {
    fn event_type(&self) -> &'static str {
        match self {
            Self::RepositoryCreated { .. } => "repository.created",
        }
    }

    fn target_kind(&self) -> &'static str {
        match self {
            Self::RepositoryCreated { .. } => "repository",
        }
    }

    fn target_id(&self) -> &str {
        match self {
            Self::RepositoryCreated { repository_id, .. } => repository_id,
        }
    }

    fn details_json(&self) -> String {
        match self {
            Self::RepositoryCreated {
                repository_id,
                workspace_id,
                layout_version,
            } => json!({
                "repository_id": repository_id,
                "workspace_id": workspace_id,
                "layout_version": layout_version,
            })
            .to_string(),
        }
    }
}

/// The audited outcome of one operation.
///
/// `Denied` and `Failed` are part of the v2 audit vocabulary. The schema CHECK
/// already accepts them; no current payload produces them.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AuditResult {
    Success,
    Denied,
    Failed,
}

impl AuditResult {
    fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Denied => "denied",
            Self::Failed => "failed",
        }
    }
}

/// One validated audit row. Construction is the typed boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AuditEvent {
    audit_id: String,
    occurred_at: String,
    request_id: String,
    operation_id: Option<String>,
    actor_user_id: Option<String>,
    actor_principal_id: Option<String>,
    integration_id: Option<String>,
    result: AuditResult,
    payload: AuditPayload,
}

impl AuditEvent {
    /// The mandatory creation audit for a freshly initialized repository.
    ///
    /// The actor is the accounts owner. Request and audit identifiers are
    /// generated, never caller-controlled.
    pub(crate) fn repository_created(
        record: &RepositoryIdentityRecord,
        occurred_at: &str,
    ) -> Result<Self, RepositoryError> {
        Self::new(
            &crate::ids::new_uuid7(),
            occurred_at,
            &crate::ids::new_uuid7(),
            None,
            Some(record.owner_id()),
            None,
            None,
            AuditResult::Success,
            AuditPayload::RepositoryCreated {
                repository_id: record.repository_id().to_owned(),
                workspace_id: record.workspace_id().to_owned(),
                layout_version: 2,
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn new(
        audit_id: &str,
        occurred_at: &str,
        request_id: &str,
        operation_id: Option<&str>,
        actor_user_id: Option<&str>,
        actor_principal_id: Option<&str>,
        integration_id: Option<&str>,
        result: AuditResult,
        payload: AuditPayload,
    ) -> Result<Self, RepositoryError> {
        let invalid = |field: &str, problem: &str| {
            RepositoryError::InvalidAudit(format!("{field} {problem}"))
        };
        if let Some(problem) = text_problem(audit_id) {
            return Err(invalid("audit_id", problem));
        }
        if let Some(problem) = text_problem(request_id) {
            return Err(invalid("request_id", problem));
        }
        for (field, value) in [
            ("operation_id", operation_id),
            ("actor_user_id", actor_user_id),
            ("actor_principal_id", actor_principal_id),
            ("integration_id", integration_id),
        ] {
            if let Some(value) = value {
                if let Some(problem) = text_problem(value) {
                    return Err(invalid(field, problem));
                }
            }
        }
        validate_utc_timestamp_rust(occurred_at, "occurred_at")?;
        Ok(Self {
            audit_id: audit_id.to_owned(),
            occurred_at: occurred_at.to_owned(),
            request_id: request_id.to_owned(),
            operation_id: operation_id.map(str::to_owned),
            actor_user_id: actor_user_id.map(str::to_owned),
            actor_principal_id: actor_principal_id.map(str::to_owned),
            integration_id: integration_id.map(str::to_owned),
            result,
            payload,
        })
    }

    pub(crate) fn occurred_at(&self) -> &str {
        &self.occurred_at
    }

    /// Inserts this event. The caller owns the transaction.
    pub(super) fn insert(&self, conn: &Connection) -> Result<(), RepositoryError> {
        validate_utc_timestamp(conn, &self.occurred_at, "occurred_at")?;
        conn.execute(
            "INSERT INTO audit_events(
                 audit_id, occurred_at, event_type, request_id, operation_id,
                 actor_user_id, actor_principal_id, integration_id,
                 target_kind, target_id, result, details
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                self.audit_id,
                self.occurred_at,
                self.payload.event_type(),
                self.request_id,
                self.operation_id,
                self.actor_user_id,
                self.actor_principal_id,
                self.integration_id,
                self.payload.target_kind(),
                self.payload.target_id(),
                self.result.as_str(),
                self.payload.details_json(),
            ],
        )?;
        Ok(())
    }
}

/// Appends one validated audit event to an existing v2 database.
pub(crate) fn append_audit(conn: &Connection, event: &AuditEvent) -> Result<(), RepositoryError> {
    event.insert(conn)
}
