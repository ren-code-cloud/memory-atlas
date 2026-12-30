//! Typed audit events for accounts mutations.
//!
//! Audit detail values are drawn from a closed field set and bounded
//! strings. Arbitrary payloads are not accepted by the typed API.

use rusqlite::{params, Connection};
use serde_json::{Map, Value};

use crate::error::AccountsError;

/// Longest accepted audit detail value.
const MAX_DETAIL_VALUE_LEN: usize = 256;

/// Closed set of detail fields the accounts foundation may record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AuditDetailField {
    /// Acting user or principal identifier.
    Actor,
    /// Machine-readable reason code.
    Reason,
    /// State before a change.
    FromState,
    /// State after a change.
    ToState,
    /// Name of the affected field.
    Field,
}

impl AuditDetailField {
    fn key(self) -> &'static str {
        match self {
            Self::Actor => "actor",
            Self::Reason => "reason",
            Self::FromState => "from_state",
            Self::ToState => "to_state",
            Self::Field => "field",
        }
    }
}

/// Structured details for one audit event.
///
/// Serializes to a JSON object whose values are bounded strings. The
/// database additionally enforces that stored details are a JSON object.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuditDetails {
    entries: Vec<(AuditDetailField, String)>,
}

impl AuditDetails {
    /// No detail fields.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Adds one field. Rejects empty or oversized values, control
    /// characters and duplicate fields.
    pub fn try_with(
        mut self,
        field: AuditDetailField,
        value: impl Into<String>,
    ) -> Result<Self, AccountsError> {
        let value = value.into();
        if value.is_empty() {
            return Err(AccountsError::InvalidInput(
                "audit detail value must not be empty".to_owned(),
            ));
        }
        if value.len() > MAX_DETAIL_VALUE_LEN {
            return Err(AccountsError::InvalidInput(format!(
                "audit detail value exceeds {MAX_DETAIL_VALUE_LEN} bytes"
            )));
        }
        if value.chars().any(char::is_control) {
            return Err(AccountsError::InvalidInput(
                "audit detail value must not contain control characters".to_owned(),
            ));
        }
        if self.entries.iter().any(|(existing, _)| *existing == field) {
            return Err(AccountsError::InvalidInput(format!(
                "audit detail field {:?} is already present",
                field
            )));
        }
        self.entries.push((field, value));
        Ok(self)
    }

    /// Value of one detail field, when present.
    #[cfg(test)]
    pub(crate) fn get(&self, field: AuditDetailField) -> Option<&str> {
        self.entries
            .iter()
            .find(|(existing, _)| *existing == field)
            .map(|(_, value)| value.as_str())
    }

    /// JSON object text stored in `accounts_audit_events.details`.
    pub(crate) fn to_json(&self) -> String {
        let mut map = Map::new();
        for (field, value) in &self.entries {
            map.insert(field.key().to_owned(), Value::String(value.clone()));
        }
        Value::Object(map).to_string()
    }
}

/// Caller-supplied context for one audited accounts mutation.
///
/// The authoritative audit fields (event type, target kind, target identity
/// and result) are not part of this context. The mutation derives them from
/// the operation itself.
///
/// `actor_user_id` and `actor_principal_id` are unverified attribution from
/// the caller. Trusted actor resolution is deferred to `ma-identity`; nothing
/// here presents them as independently authenticated identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditContext {
    pub audit_id: String,
    pub occurred_at: String,
    pub request_id: String,
    pub actor_user_id: Option<String>,
    pub actor_principal_id: Option<String>,
    pub org_id: Option<String>,
    pub team_id: Option<String>,
    pub details: AuditDetails,
}

/// One audit event built by a controlled mutation.
///
/// References are plain text by design so audit history survives removal
/// or deactivation of the referenced rows. This type is crate-private: no
/// public construction or insertion path exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NewAuditEvent {
    pub(crate) audit_id: String,
    pub(crate) occurred_at: String,
    pub(crate) event_type: String,
    pub(crate) request_id: String,
    pub(crate) actor_user_id: Option<String>,
    pub(crate) actor_principal_id: Option<String>,
    pub(crate) org_id: Option<String>,
    pub(crate) team_id: Option<String>,
    pub(crate) target_kind: String,
    pub(crate) target_id: String,
    pub(crate) result: String,
    pub(crate) details: AuditDetails,
}

/// Authoritative audit facts for a successful user creation.
#[cfg(test)]
pub(crate) const USER_CREATED_EVENT: &str = "user.created";
pub(crate) const USER_TARGET_KIND: &str = "user";
pub(crate) const SUCCESS_RESULT: &str = "success";

/// Audit event type for the protected first-account bootstrap (AUTH-08).
pub(crate) const BOOTSTRAP_EVENT: &str = "auth.bootstrap";
/// Audit event type for a password credential parameter upgrade.
pub(crate) const PASSWORD_UPGRADED_EVENT: &str = "auth.password.upgraded";
pub(crate) const ACCOUNT_RECOVERED_EVENT: &str = "auth.account.recovered";
/// Audit event type for a successful session issuance.
pub(crate) const LOGIN_SUCCESS_EVENT: &str = "auth.login.success";
/// Audit event type for a failed authentication attempt.
pub(crate) const LOGIN_FAILURE_EVENT: &str = "auth.login.failure";
/// Audit event type for an atomic session token rotation.
pub(crate) const SESSION_REFRESH_EVENT: &str = "auth.session.refresh";
/// Audit event type for a current-session logout.
pub(crate) const LOGOUT_EVENT: &str = "auth.logout";
/// Audit event type for an explicit or capacity-driven session revocation.
pub(crate) const SESSION_REVOKED_EVENT: &str = "auth.session.revoked";
/// Audit event type for an agent integration credential issuance (MA-MVP-C).
pub(crate) const INTEGRATION_ISSUED_EVENT: &str = "integration.issued";
/// Audit event type for an agent integration credential revocation.
pub(crate) const INTEGRATION_REVOKED_EVENT: &str = "integration.revoked";
/// Audit event type for an agent integration credential rotation.
pub(crate) const INTEGRATION_ROTATED_EVENT: &str = "integration.rotated";

/// Closed reason vocabulary for recorded authentication failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginFailureReason {
    /// The supplied credentials did not authenticate.
    InvalidCredentials,
    /// An applicable authentication rate limit denied the attempt.
    RateLimited,
}

impl LoginFailureReason {
    fn code(self) -> &'static str {
        match self {
            Self::InvalidCredentials => "invalid-credentials",
            Self::RateLimited => "rate-limited",
        }
    }
}

/// Fields supplied to an authentication mutation audit.
///
/// Actor fields are set only from a trusted session resolution. Bootstrap,
/// upgrade and login-failure events carry no actor (AUTH-08-03, AUTH-08-04).
pub(crate) struct AuthenticationAuditContext<'a> {
    pub(crate) audit_id: &'a str,
    pub(crate) occurred_at: &'a str,
    pub(crate) request_id: &'a str,
    pub(crate) target_kind: &'a str,
    pub(crate) target_id: &'a str,
    pub(crate) reason: &'a str,
    pub(crate) actor_user_id: Option<&'a str>,
    pub(crate) actor_principal_id: Option<&'a str>,
}

/// Target kind and actor requirement for one authentication event type.
fn authentication_event_shape(event_type: &str) -> Option<(&'static str, bool)> {
    match event_type {
        BOOTSTRAP_EVENT | ACCOUNT_RECOVERED_EVENT => Some((USER_TARGET_KIND, false)),
        PASSWORD_UPGRADED_EVENT => Some(("credential", false)),
        LOGIN_SUCCESS_EVENT => Some(("session", true)),
        LOGIN_FAILURE_EVENT => Some(("authentication", false)),
        SESSION_REFRESH_EVENT => Some(("session", true)),
        LOGOUT_EVENT => Some(("session", true)),
        SESSION_REVOKED_EVENT => Some(("session", true)),
        INTEGRATION_ISSUED_EVENT | INTEGRATION_REVOKED_EVENT | INTEGRATION_ROTATED_EVENT => {
            Some(("integration", false))
        }
        _ => None,
    }
}

/// Builds one authentication mutation audit event.
///
/// The event type, target kind, result and actor policy are derived here,
/// never from a caller-supplied event object.
pub(crate) fn authentication_event(
    event_type: &str,
    context: AuthenticationAuditContext<'_>,
) -> Result<NewAuditEvent, AccountsError> {
    let (expected_target_kind, actor_required) = authentication_event_shape(event_type)
        .ok_or_else(|| {
            AccountsError::InvalidInput("unsupported authentication audit event".to_owned())
        })?;
    if context.target_kind != expected_target_kind {
        return Err(AccountsError::InvalidInput(
            "audit target kind does not match the authentication event".to_owned(),
        ));
    }
    if actor_required {
        if context.actor_user_id.is_none() || context.actor_principal_id.is_none() {
            return Err(AccountsError::InvalidInput(
                "authenticated session audit requires a resolved actor".to_owned(),
            ));
        }
    } else if context.actor_user_id.is_some() || context.actor_principal_id.is_some() {
        return Err(AccountsError::InvalidInput(
            "this audit event must not attribute an unverified actor".to_owned(),
        ));
    }
    for (name, value) in [
        ("audit_id", context.audit_id),
        ("occurred_at", context.occurred_at),
        ("request_id", context.request_id),
        ("target_id", context.target_id),
        ("reason", context.reason),
    ] {
        if value.is_empty() {
            return Err(AccountsError::InvalidInput(format!(
                "authentication audit {name} must not be empty"
            )));
        }
    }
    let details = AuditDetails::empty().try_with(AuditDetailField::Reason, context.reason)?;
    Ok(NewAuditEvent {
        audit_id: context.audit_id.to_owned(),
        occurred_at: context.occurred_at.to_owned(),
        event_type: event_type.to_owned(),
        request_id: context.request_id.to_owned(),
        actor_user_id: context.actor_user_id.map(str::to_owned),
        actor_principal_id: context.actor_principal_id.map(str::to_owned),
        org_id: None,
        team_id: None,
        target_kind: context.target_kind.to_owned(),
        target_id: context.target_id.to_owned(),
        result: SUCCESS_RESULT.to_owned(),
        details,
    })
}

/// Validates and inserts one authentication mutation audit event.
///
/// Crate-private and called only inside the mutation transaction.
pub(crate) fn insert_authentication_audit(
    connection: &Connection,
    event: &NewAuditEvent,
) -> Result<(), AccountsError> {
    let (expected_target_kind, actor_required) = authentication_event_shape(&event.event_type)
        .ok_or_else(|| {
            AccountsError::InvalidInput("unsupported authentication audit event".to_owned())
        })?;
    if event.target_kind != expected_target_kind {
        return Err(AccountsError::InvalidInput(
            "authentication audit event and target are inconsistent".to_owned(),
        ));
    }
    let has_actor = event.actor_user_id.is_some() && event.actor_principal_id.is_some();
    let partial_actor = event.actor_user_id.is_some() != event.actor_principal_id.is_some();
    if partial_actor || has_actor != actor_required {
        return Err(AccountsError::InvalidInput(
            "authentication audit actor does not match the event policy".to_owned(),
        ));
    }
    if event.result != SUCCESS_RESULT {
        return Err(AccountsError::InvalidInput(
            "authentication audit result must describe a successful mutation".to_owned(),
        ));
    }
    insert_audit(connection, event)
}

/// Verified actor attribution for one committed session mutation.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SessionAuditActor<'a> {
    pub(crate) user_id: &'a str,
    pub(crate) principal_id: &'a str,
}

/// Builds one session mutation audit event.
pub(crate) fn session_event(
    event_type: &str,
    audit_id: &str,
    occurred_at: &str,
    request_id: &str,
    target_id: &str,
    actor: Option<SessionAuditActor<'_>>,
    reason: &str,
) -> Result<NewAuditEvent, AccountsError> {
    let (expected_target_kind, actor_required) = match event_type {
        LOGIN_SUCCESS_EVENT | SESSION_REFRESH_EVENT | LOGOUT_EVENT | SESSION_REVOKED_EVENT => {
            ("session", true)
        }
        LOGIN_FAILURE_EVENT => ("authentication", false),
        _ => {
            return Err(AccountsError::InvalidInput(
                "unsupported session audit event".to_owned(),
            ))
        }
    };
    if actor_required != actor.is_some() {
        return Err(AccountsError::InvalidInput(
            "session audit actor does not match the event".to_owned(),
        ));
    }
    for (name, value) in [
        ("audit_id", audit_id),
        ("occurred_at", occurred_at),
        ("request_id", request_id),
        ("target_id", target_id),
        ("reason", reason),
    ] {
        if value.is_empty() {
            return Err(AccountsError::InvalidInput(format!(
                "session audit {name} must not be empty"
            )));
        }
    }
    let details = AuditDetails::empty().try_with(AuditDetailField::Reason, reason)?;
    Ok(NewAuditEvent {
        audit_id: audit_id.to_owned(),
        occurred_at: occurred_at.to_owned(),
        event_type: event_type.to_owned(),
        request_id: request_id.to_owned(),
        actor_user_id: actor.map(|actor| actor.user_id.to_owned()),
        actor_principal_id: actor.map(|actor| actor.principal_id.to_owned()),
        org_id: None,
        team_id: None,
        target_kind: expected_target_kind.to_owned(),
        target_id: target_id.to_owned(),
        result: SUCCESS_RESULT.to_owned(),
        details,
    })
}

/// Validates and inserts one session mutation audit event.
pub(crate) fn insert_session_audit(
    connection: &Connection,
    event: &NewAuditEvent,
) -> Result<(), AccountsError> {
    let valid = match event.event_type.as_str() {
        LOGIN_SUCCESS_EVENT | SESSION_REFRESH_EVENT | LOGOUT_EVENT | SESSION_REVOKED_EVENT => {
            event.target_kind == "session"
                && event.actor_user_id.is_some()
                && event.actor_principal_id.is_some()
        }
        LOGIN_FAILURE_EVENT => {
            event.target_kind == "authentication"
                && event.actor_user_id.is_none()
                && event.actor_principal_id.is_none()
        }
        _ => false,
    };
    if !valid {
        return Err(AccountsError::InvalidInput(
            "session audit event, target and actor are inconsistent".to_owned(),
        ));
    }
    if event.result != SUCCESS_RESULT {
        return Err(AccountsError::InvalidInput(
            "audit result must describe the recorded outcome".to_owned(),
        ));
    }
    insert_audit(connection, event)
}

/// Inserts one authentication failure record without attributing an account.
pub(crate) fn insert_login_failure(
    connection: &Connection,
    request_id: &str,
    reason: LoginFailureReason,
    occurred_at: &str,
    audit_id: &str,
) -> Result<(), AccountsError> {
    let event = session_event(
        LOGIN_FAILURE_EVENT,
        audit_id,
        occurred_at,
        request_id,
        request_id,
        None,
        reason.code(),
    )?;
    insert_session_audit(connection, &event)
}

/// Builds the audit event for a successful user creation.
///
/// Event type, target kind, target identity and result come from this
/// function, never from the caller.
#[cfg(test)]
pub(crate) fn user_created_event(
    user_id: &str,
    context: &AuditContext,
) -> Result<NewAuditEvent, AccountsError> {
    validate_audit_context(context)?;
    Ok(NewAuditEvent {
        audit_id: context.audit_id.clone(),
        occurred_at: context.occurred_at.clone(),
        event_type: USER_CREATED_EVENT.to_owned(),
        request_id: context.request_id.clone(),
        actor_user_id: context.actor_user_id.clone(),
        actor_principal_id: context.actor_principal_id.clone(),
        org_id: context.org_id.clone(),
        team_id: context.team_id.clone(),
        target_kind: USER_TARGET_KIND.to_owned(),
        target_id: user_id.to_owned(),
        result: SUCCESS_RESULT.to_owned(),
        details: context.details.clone(),
    })
}

#[cfg(test)]
fn validate_audit_context(context: &AuditContext) -> Result<(), AccountsError> {
    for (name, value) in [
        ("audit_id", &context.audit_id),
        ("occurred_at", &context.occurred_at),
        ("request_id", &context.request_id),
    ] {
        if value.is_empty() {
            return Err(AccountsError::InvalidInput(format!(
                "audit context {name} must not be empty"
            )));
        }
    }
    if let Some(actor) = context.details.get(AuditDetailField::Actor) {
        if context.actor_user_id.as_deref() != Some(actor) {
            return Err(AccountsError::InvalidInput(
                "audit detail actor contradicts the supplied actor_user_id".to_owned(),
            ));
        }
    }
    Ok(())
}

/// Rejects an audit event whose semantic fields do not describe the
/// committed user creation.
#[cfg(test)]
pub(crate) fn validate_user_created_event(
    event: &NewAuditEvent,
    user_id: &str,
) -> Result<(), AccountsError> {
    if event.event_type != USER_CREATED_EVENT {
        return Err(AccountsError::InvalidInput(format!(
            "audit event type {:?} does not describe a user creation",
            event.event_type
        )));
    }
    if event.target_kind != USER_TARGET_KIND {
        return Err(AccountsError::InvalidInput(format!(
            "audit target kind {:?} does not describe a user",
            event.target_kind
        )));
    }
    if event.target_id != user_id {
        return Err(AccountsError::InvalidInput(
            "audit target does not match the created user".to_owned(),
        ));
    }
    if event.result != SUCCESS_RESULT {
        return Err(AccountsError::InvalidInput(format!(
            "audit result {:?} does not describe a successful mutation",
            event.result
        )));
    }
    if let Some(actor) = event.details.get(AuditDetailField::Actor) {
        if event.actor_user_id.as_deref() != Some(actor) {
            return Err(AccountsError::InvalidInput(
                "audit detail actor contradicts the authoritative actor".to_owned(),
            ));
        }
    }
    Ok(())
}

/// Validates and inserts the audit event for one user creation.
///
/// Crate-private. It runs inside the same transaction as the user insert.
#[cfg(test)]
pub(crate) fn insert_user_created_audit(
    connection: &Connection,
    event: &NewAuditEvent,
    user_id: &str,
) -> Result<(), AccountsError> {
    validate_user_created_event(event, user_id)?;
    insert_audit(connection, event)
}

/// Inserts one audit event on an open connection or transaction.
///
/// This is crate-private. Only the accounts mutation primitives call it,
/// inside the same transaction as the mutation.
pub(crate) fn insert_audit(
    connection: &Connection,
    event: &NewAuditEvent,
) -> Result<(), AccountsError> {
    connection.execute(
        "INSERT INTO accounts_audit_events(\
             audit_id, occurred_at, event_type, request_id, actor_user_id, \
             actor_principal_id, org_id, team_id, target_kind, target_id, result, details\
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            event.audit_id,
            event.occurred_at,
            event.event_type,
            event.request_id,
            event.actor_user_id,
            event.actor_principal_id,
            event.org_id,
            event.team_id,
            event.target_kind,
            event.target_id,
            event.result,
            event.details.to_json(),
        ],
    )?;
    Ok(())
}
