use std::path::Path;

use rusqlite::{params, Connection};

use crate::error::StorageError;
use crate::ids::validate_id;
use crate::settlement::SettlementState;

#[derive(Debug, Clone, PartialEq)]
pub struct UserRow {
    pub user_id: String,
    pub principal_id: String,
    pub display_name: Option<String>,
    pub status: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewUser {
    pub user_id: String,
    pub principal_id: String,
    pub display_name: Option<String>,
    pub status: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewIntegration {
    pub integration_id: String,
    pub owner_user_id: String,
    pub platform: String,
    pub scopes: String,
    pub status: String,
    pub credential_hash: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProposalRow {
    pub proposal_id: String,
    pub idempotency_key: String,
    pub proposer_integration_id: String,
    pub proposer_principal: String,
    pub workspace_id: String,
    pub project_id: Option<String>,
    pub title: String,
    pub summary: String,
    pub content: String,
    pub content_hash: String,
    pub status: String,
    pub proposal_version: i64,
    pub created_at: String,
    pub decided_at: Option<String>,
    pub decider_principal: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewProposal {
    pub proposal_id: String,
    pub idempotency_key: String,
    pub proposer_integration_id: String,
    pub proposer_principal: String,
    pub workspace_id: String,
    pub project_id: Option<String>,
    pub title: String,
    pub summary: String,
    pub content: String,
    pub content_hash: String,
    pub proposal_version: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RegistryRow {
    pub memory_id: String,
    pub workspace_id: String,
    pub project_id: Option<String>,
    pub scope: String,
    pub lifecycle: String,
    pub content_hash: String,
    pub file_ref: String,
    pub proposal_id: Option<String>,
    pub state: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RegistryUpsert {
    pub memory_id: String,
    pub workspace_id: String,
    pub project_id: Option<String>,
    pub scope: String,
    pub lifecycle: String,
    pub content_hash: String,
    pub file_ref: String,
    pub proposal_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SettlementOpRow {
    pub op_id: String,
    pub idempotency_key: String,
    pub proposal_id: String,
    pub memory_id: String,
    pub state: String,
    pub staging_ref: Option<String>,
    pub canonical_ref: Option<String>,
    pub content_hash: String,
    pub created_at: String,
    pub updated_at: String,
    pub decision_principal_id: Option<String>,
    pub presentation_id: Option<String>,
    pub challenge_id: Option<String>,
    pub audience: Option<String>,
    pub decision_idempotency_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewSettlementOp {
    pub op_id: String,
    pub idempotency_key: String,
    pub proposal_id: String,
    pub memory_id: String,
    pub staging_ref: Option<String>,
    pub canonical_ref: Option<String>,
    pub content_hash: String,
    pub created_at: String,
    pub decision_principal_id: Option<String>,
    pub presentation_id: Option<String>,
    pub challenge_id: Option<String>,
    pub audience: Option<String>,
    pub decision_idempotency_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IndexJobRow {
    pub job_id: String,
    pub memory_id: String,
    pub content_hash: String,
    pub state: String,
    pub attempts: i64,
    pub last_error: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewAudit {
    pub audit_id: String,
    pub occurred_at: String,
    pub event_type: String,
    pub request_id: String,
    pub user_id: String,
    pub integration_id: Option<String>,
    pub workspace_id: String,
    pub proposal_id: Option<String>,
    pub principal_id: Option<String>,
    pub result: String,
    pub details: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewDecision {
    pub decision_id: String,
    pub proposal_id: String,
    pub idempotency_key: String,
    pub action: String,
    pub principal_id: String,
    pub presentation_id: String,
    pub challenge_id: String,
    pub audience: String,
    pub proposal_version: i64,
    pub content_hash: String,
    pub resulting_memory_id: Option<String>,
    pub decided_at: String,
}

/// SQLite operational store. One writer process only; WAL mode with full
/// synchronous commits. Canonical memory content does not live here.
pub struct OperationalStore {
    pub(crate) conn: Connection,
}

/// The trusted legacy v1 DDL. Shared by the operational store, the read-only
/// compatibility classifier and its tests so the baseline is never duplicated.
pub(crate) const SCHEMA_V1: &str = "
CREATE TABLE IF NOT EXISTS memory_registry(
    memory_id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    project_id TEXT,
    scope TEXT NOT NULL,
    lifecycle TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    file_ref TEXT NOT NULL,
    proposal_id TEXT,
    state TEXT NOT NULL CHECK(state IN ('committing','active','tombstoned')),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS proposals(
    proposal_id TEXT PRIMARY KEY,
    idempotency_key TEXT NOT NULL UNIQUE,
    proposer_integration_id TEXT NOT NULL,
    proposer_principal TEXT NOT NULL,
    workspace_id TEXT NOT NULL,
    project_id TEXT,
    title TEXT NOT NULL,
    summary TEXT NOT NULL,
    content TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('pending','approved','rejected','deferred','superseded')),
    proposal_version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    decided_at TEXT,
    decider_principal TEXT
);
CREATE TABLE IF NOT EXISTS decisions(
    decision_id TEXT PRIMARY KEY,
    proposal_id TEXT NOT NULL REFERENCES proposals(proposal_id),
    idempotency_key TEXT NOT NULL UNIQUE,
    action TEXT NOT NULL,
    principal_id TEXT NOT NULL,
    presentation_id TEXT NOT NULL,
    challenge_id TEXT NOT NULL,
    audience TEXT NOT NULL,
    proposal_version INTEGER NOT NULL,
    content_hash TEXT NOT NULL,
    resulting_memory_id TEXT,
    decided_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS audit_events(
    audit_id TEXT PRIMARY KEY,
    occurred_at TEXT NOT NULL,
    event_type TEXT NOT NULL,
    request_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    integration_id TEXT,
    workspace_id TEXT NOT NULL,
    proposal_id TEXT,
    principal_id TEXT,
    result TEXT NOT NULL,
    details TEXT
);
CREATE TABLE IF NOT EXISTS users(
    user_id TEXT PRIMARY KEY,
    principal_id TEXT NOT NULL UNIQUE,
    display_name TEXT,
    status TEXT NOT NULL CHECK(status IN ('active','disabled')),
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS integrations(
    integration_id TEXT PRIMARY KEY,
    owner_user_id TEXT NOT NULL REFERENCES users(user_id),
    platform TEXT NOT NULL,
    scopes TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('active','suspended','revoked')),
    credential_hash TEXT,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS sessions(
    session_id TEXT PRIMARY KEY,
    integration_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    workspace_id TEXT NOT NULL,
    project_id TEXT,
    platform_session_ref TEXT,
    started_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS tasks(
    task_id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    status TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(workspace_id, fingerprint)
);
CREATE TABLE IF NOT EXISTS settlement_ops(
    op_id TEXT PRIMARY KEY,
    idempotency_key TEXT NOT NULL UNIQUE,
    proposal_id TEXT NOT NULL,
    memory_id TEXT NOT NULL,
    state TEXT NOT NULL,
    staging_ref TEXT,
    canonical_ref TEXT,
    content_hash TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    decision_principal_id TEXT,
    presentation_id TEXT,
    challenge_id TEXT,
    audience TEXT,
    decision_idempotency_key TEXT
);
CREATE TABLE IF NOT EXISTS index_jobs(
    job_id TEXT PRIMARY KEY,
    memory_id TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('pending','done','failed')),
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(memory_id, content_hash)
);
";

impl OperationalStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; \
             PRAGMA foreign_keys=ON; \
             PRAGMA synchronous=FULL; \
             PRAGMA busy_timeout=5000;",
        )?;
        Ok(Self { conn })
    }

    /// Apply schema migrations. Idempotent; safe on every open.
    pub fn migrate(&mut self) -> Result<(), StorageError> {
        let version: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version == 0 {
            self.conn.execute_batch(SCHEMA_V1)?;
            self.conn.execute("PRAGMA user_version = 1", [])?;
        } else if version != 1 {
            return Err(StorageError::UnsupportedSchemaVersion(version));
        }
        Ok(())
    }

    pub fn user_version(&self) -> Result<i64, StorageError> {
        Ok(self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))?)
    }

    pub fn journal_mode(&self) -> Result<String, StorageError> {
        Ok(self
            .conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))?)
    }

    // -- users / integrations -------------------------------------------------

    #[cfg(test)]
    pub(crate) fn insert_user(&self, user: &NewUser) -> Result<(), StorageError> {
        validate_id(&user.user_id)?;
        validate_id(&user.principal_id)?;
        self.conn.execute(
            "INSERT INTO users(user_id, principal_id, display_name, status, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                user.user_id,
                user.principal_id,
                user.display_name,
                user.status,
                user.created_at
            ],
        )?;
        Ok(())
    }

    pub fn get_user_by_principal(
        &self,
        principal_id: &str,
    ) -> Result<Option<UserRow>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT user_id, principal_id, display_name, status, created_at \
             FROM users WHERE principal_id = ?1",
        )?;
        let mut rows = stmt.query_map(params![principal_id], |row| {
            Ok(UserRow {
                user_id: row.get(0)?,
                principal_id: row.get(1)?,
                display_name: row.get(2)?,
                status: row.get(3)?,
                created_at: row.get(4)?,
            })
        })?;
        Ok(rows.next().transpose()?)
    }

    // -- proposals ------------------------------------------------------------

    /// Get-or-create a proposal by idempotency key. The same key with the
    /// same content hash returns the existing row; the same key with a
    /// different hash is a [`StorageError::ProposalConflict`].
    #[cfg(test)]
    pub(crate) fn create_proposal(
        &self,
        proposal: &NewProposal,
    ) -> Result<ProposalRow, StorageError> {
        validate_id(&proposal.proposal_id)?;
        validate_id(&proposal.workspace_id)?;
        if let Some(p) = &proposal.project_id {
            validate_id(p)?;
        }
        if let Some(existing) = self.get_proposal_by_idempotency(&proposal.idempotency_key)? {
            if existing.content_hash == proposal.content_hash {
                return Ok(existing);
            }
            return Err(StorageError::ProposalConflict(format!(
                "idempotency key {} already used with a different content hash",
                proposal.idempotency_key
            )));
        }
        self.conn.execute(
            "INSERT INTO proposals(proposal_id, idempotency_key, proposer_integration_id, proposer_principal, workspace_id, project_id, title, summary, content, content_hash, status, proposal_version, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'pending', ?11, ?12)",
            params![
                proposal.proposal_id,
                proposal.idempotency_key,
                proposal.proposer_integration_id,
                proposal.proposer_principal,
                proposal.workspace_id,
                proposal.project_id,
                proposal.title,
                proposal.summary,
                proposal.content,
                proposal.content_hash,
                proposal.proposal_version,
                proposal.created_at
            ],
        )?;
        self.get_proposal(&proposal.proposal_id)?
            .ok_or_else(|| StorageError::NotFound(proposal.proposal_id.clone()))
    }

    pub fn get_proposal(&self, proposal_id: &str) -> Result<Option<ProposalRow>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT proposal_id, idempotency_key, proposer_integration_id, proposer_principal, workspace_id, project_id, title, summary, content, content_hash, status, proposal_version, created_at, decided_at, decider_principal \
             FROM proposals WHERE proposal_id = ?1",
        )?;
        let mut rows = stmt.query_map(params![proposal_id], map_proposal)?;
        Ok(rows.next().transpose()?)
    }

    pub fn get_proposal_by_idempotency(
        &self,
        idempotency_key: &str,
    ) -> Result<Option<ProposalRow>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT proposal_id, idempotency_key, proposer_integration_id, proposer_principal, workspace_id, project_id, title, summary, content, content_hash, status, proposal_version, created_at, decided_at, decider_principal \
             FROM proposals WHERE idempotency_key = ?1",
        )?;
        let mut rows = stmt.query_map(params![idempotency_key], map_proposal)?;
        Ok(rows.next().transpose()?)
    }

    // -- decisions / audit ------------------------------------------------------

    #[cfg(test)]
    pub(crate) fn insert_decision(&self, decision: &NewDecision) -> Result<(), StorageError> {
        insert_decision_conn(&self.conn, decision)
    }

    pub fn count_decisions_for_proposal(&self, proposal_id: &str) -> Result<i64, StorageError> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM decisions WHERE proposal_id = ?1",
            params![proposal_id],
            |row| row.get(0),
        )?)
    }

    pub fn get_decision_by_idempotency(
        &self,
        idempotency_key: &str,
    ) -> Result<Option<NewDecision>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT decision_id, proposal_id, idempotency_key, action, principal_id, presentation_id, challenge_id, audience, proposal_version, content_hash, resulting_memory_id, decided_at \
             FROM decisions WHERE idempotency_key = ?1",
        )?;
        let mut rows = stmt.query_map(params![idempotency_key], |row| {
            Ok(NewDecision {
                decision_id: row.get(0)?,
                proposal_id: row.get(1)?,
                idempotency_key: row.get(2)?,
                action: row.get(3)?,
                principal_id: row.get(4)?,
                presentation_id: row.get(5)?,
                challenge_id: row.get(6)?,
                audience: row.get(7)?,
                proposal_version: row.get(8)?,
                content_hash: row.get(9)?,
                resulting_memory_id: row.get(10)?,
                decided_at: row.get(11)?,
            })
        })?;
        Ok(rows.next().transpose()?)
    }

    pub fn count_audit_for_proposal(
        &self,
        proposal_id: &str,
        event_type: &str,
    ) -> Result<i64, StorageError> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM audit_events WHERE proposal_id = ?1 AND event_type = ?2",
            params![proposal_id, event_type],
            |row| row.get(0),
        )?)
    }

    // -- registry ---------------------------------------------------------------

    #[cfg(test)]
    pub(crate) fn upsert_registry_committing(
        &self,
        row: &RegistryUpsert,
    ) -> Result<(), StorageError> {
        upsert_registry_committing_conn(&self.conn, row)
    }

    #[cfg(test)]
    pub(crate) fn mark_registry_active(
        &self,
        memory_id: &str,
        updated_at: &str,
    ) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE memory_registry SET state = 'active', updated_at = ?2 WHERE memory_id = ?1",
            params![memory_id, updated_at],
        )?;
        Ok(())
    }

    pub fn get_registry(&self, memory_id: &str) -> Result<Option<RegistryRow>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT memory_id, workspace_id, project_id, scope, lifecycle, content_hash, file_ref, proposal_id, state, created_at, updated_at \
             FROM memory_registry WHERE memory_id = ?1",
        )?;
        let mut rows = stmt.query_map(params![memory_id], map_registry)?;
        Ok(rows.next().transpose()?)
    }

    pub fn list_registry(&self) -> Result<Vec<RegistryRow>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT memory_id, workspace_id, project_id, scope, lifecycle, content_hash, file_ref, proposal_id, state, created_at, updated_at \
             FROM memory_registry ORDER BY memory_id",
        )?;
        let rows = stmt.query_map([], map_registry)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    // -- settlement ops -----------------------------------------------------------

    pub(crate) fn insert_op(&self, op: &NewSettlementOp) -> Result<(), StorageError> {
        validate_id(&op.op_id)?;
        validate_id(&op.memory_id)?;
        self.conn.execute(
            "INSERT INTO settlement_ops(op_id, idempotency_key, proposal_id, memory_id, state, staging_ref, canonical_ref, content_hash, created_at, updated_at, decision_principal_id, presentation_id, challenge_id, audience, decision_idempotency_key) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                op.op_id,
                op.idempotency_key,
                op.proposal_id,
                op.memory_id,
                SettlementState::IntentRecorded.as_str(),
                op.staging_ref,
                op.canonical_ref,
                op.content_hash,
                op.created_at,
                op.decision_principal_id,
                op.presentation_id,
                op.challenge_id,
                op.audience,
                op.decision_idempotency_key
            ],
        )?;
        Ok(())
    }

    pub fn get_op_by_idempotency(
        &self,
        idempotency_key: &str,
    ) -> Result<Option<SettlementOpRow>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT op_id, idempotency_key, proposal_id, memory_id, state, staging_ref, canonical_ref, content_hash, created_at, updated_at, decision_principal_id, presentation_id, challenge_id, audience, decision_idempotency_key \
             FROM settlement_ops WHERE idempotency_key = ?1",
        )?;
        let mut rows = stmt.query_map(params![idempotency_key], map_op)?;
        Ok(rows.next().transpose()?)
    }

    /// All settlement operations recorded for one memory, ordered by id.
    ///
    /// A unique operation is expected. Callers must fail closed on more than
    /// one rather than guessing.
    pub(crate) fn list_ops_for_memory(
        &self,
        memory_id: &str,
    ) -> Result<Vec<SettlementOpRow>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT op_id, idempotency_key, proposal_id, memory_id, state, staging_ref, canonical_ref, content_hash, created_at, updated_at, decision_principal_id, presentation_id, challenge_id, audience, decision_idempotency_key \
             FROM settlement_ops WHERE memory_id = ?1 ORDER BY op_id",
        )?;
        let rows = stmt.query_map(params![memory_id], map_op)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn get_op(&self, op_id: &str) -> Result<Option<SettlementOpRow>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT op_id, idempotency_key, proposal_id, memory_id, state, staging_ref, canonical_ref, content_hash, created_at, updated_at, decision_principal_id, presentation_id, challenge_id, audience, decision_idempotency_key \
             FROM settlement_ops WHERE op_id = ?1",
        )?;
        let mut rows = stmt.query_map(params![op_id], map_op)?;
        Ok(rows.next().transpose()?)
    }

    pub(crate) fn update_op_state(
        &self,
        op_id: &str,
        state: SettlementState,
        updated_at: &str,
    ) -> Result<(), StorageError> {
        update_op_state_conn(&self.conn, op_id, state, updated_at)
    }

    pub(crate) fn update_op_decision_fields(
        &self,
        op_id: &str,
        decision: &NewSettlementOp,
        updated_at: &str,
    ) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE settlement_ops SET staging_ref = ?2, canonical_ref = ?3, content_hash = ?4, \
             decision_principal_id = ?5, presentation_id = ?6, challenge_id = ?7, audience = ?8, \
             decision_idempotency_key = ?9, updated_at = ?10 WHERE op_id = ?1",
            params![
                op_id,
                decision.staging_ref,
                decision.canonical_ref,
                decision.content_hash,
                decision.decision_principal_id,
                decision.presentation_id,
                decision.challenge_id,
                decision.audience,
                decision.decision_idempotency_key,
                updated_at
            ],
        )?;
        Ok(())
    }

    pub fn list_open_ops(&self) -> Result<Vec<SettlementOpRow>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT op_id, idempotency_key, proposal_id, memory_id, state, staging_ref, canonical_ref, content_hash, created_at, updated_at, decision_principal_id, presentation_id, challenge_id, audience, decision_idempotency_key \
             FROM settlement_ops WHERE state NOT IN ('settled', 'aborted') ORDER BY created_at, op_id",
        )?;
        let rows = stmt.query_map([], map_op)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    // -- index jobs ---------------------------------------------------------------

    /// Pending and failed index jobs, least-attempted first.
    ///
    /// The attempts ordering bounds starvation. A permanently ineligible job
    /// gains an attempt each pass and sinks below jobs that have not been
    /// attempted as often.
    pub fn pending_index_jobs(&self, limit: usize) -> Result<Vec<IndexJobRow>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT job_id, memory_id, content_hash, state, attempts, last_error, created_at, updated_at \
             FROM index_jobs WHERE state IN ('pending', 'failed') \
             ORDER BY attempts, created_at, job_id LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], map_index_job)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn get_index_job(
        &self,
        memory_id: &str,
        content_hash: &str,
    ) -> Result<Option<IndexJobRow>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT job_id, memory_id, content_hash, state, attempts, last_error, created_at, updated_at \
             FROM index_jobs WHERE memory_id = ?1 AND content_hash = ?2",
        )?;
        let mut rows = stmt.query_map(params![memory_id, content_hash], map_index_job)?;
        Ok(rows.next().transpose()?)
    }

    pub(crate) fn mark_index_done(
        &self,
        job_id: &str,
        updated_at: &str,
    ) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE index_jobs SET state = 'done', last_error = NULL, updated_at = ?2 WHERE job_id = ?1",
            params![job_id, updated_at],
        )?;
        Ok(())
    }

    pub(crate) fn mark_index_failed(
        &self,
        job_id: &str,
        error: &str,
        updated_at: &str,
    ) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE index_jobs SET state = 'failed', attempts = attempts + 1, last_error = ?2, updated_at = ?3 WHERE job_id = ?1",
            params![job_id, error, updated_at],
        )?;
        Ok(())
    }

    // -- settlement transactions ----------------------------------------------------

    /// Commit the approval decision: decision row, audit row, registry row in
    /// `committing`, proposal marked approved, and the settlement op moved to
    /// `DecisionCommitted`, all in one transaction.
    pub(crate) fn commit_approval_decision(
        &mut self,
        decision: &NewDecision,
        audit: &NewAudit,
        registry: &RegistryUpsert,
        op_id: &str,
        updated_at: &str,
    ) -> Result<(), StorageError> {
        let tx = self.conn.transaction()?;
        insert_decision_conn(&tx, decision)?;
        insert_audit_conn(&tx, audit)?;
        upsert_registry_committing_conn(&tx, registry)?;
        let changed = tx.execute(
            "UPDATE proposals SET status = 'approved', decider_principal = ?2, decided_at = ?3 \
             WHERE proposal_id = ?1 AND status = 'pending'",
            params![
                decision.proposal_id,
                decision.principal_id,
                decision.decided_at
            ],
        )?;
        if changed != 1 {
            return Err(StorageError::ProposalConflict(format!(
                "proposal {} is not pending",
                decision.proposal_id
            )));
        }
        update_op_state_conn(&tx, op_id, SettlementState::DecisionCommitted, updated_at)?;
        // The transaction handle drops and rolls back on early return above.
        tx.commit()?;
        Ok(())
    }

    /// Commit the rejection: decision row, audit row, proposal marked
    /// rejected, all in one transaction. No file state is touched.
    pub(crate) fn commit_rejection(
        &mut self,
        decision: &NewDecision,
        audit: &NewAudit,
    ) -> Result<(), StorageError> {
        let tx = self.conn.transaction()?;
        insert_decision_conn(&tx, decision)?;
        insert_audit_conn(&tx, audit)?;
        let changed = tx.execute(
            "UPDATE proposals SET status = 'rejected', decider_principal = ?2, decided_at = ?3 \
             WHERE proposal_id = ?1 AND status = 'pending'",
            params![
                decision.proposal_id,
                decision.principal_id,
                decision.decided_at
            ],
        )?;
        if changed != 1 {
            return Err(StorageError::ProposalConflict(format!(
                "proposal {} is not pending",
                decision.proposal_id
            )));
        }
        tx.commit()?;
        Ok(())
    }

    /// Activate a published memory: registry becomes `active`, the op becomes
    /// settled, and an index job is enqueued, all in one transaction.
    pub(crate) fn activate_settlement(
        &mut self,
        op_id: &str,
        memory_id: &str,
        job_id: &str,
        content_hash: &str,
        updated_at: &str,
    ) -> Result<(), StorageError> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE memory_registry SET state = 'active', updated_at = ?2 WHERE memory_id = ?1",
            params![memory_id, updated_at],
        )?;
        update_op_state_conn(&tx, op_id, SettlementState::Settled, updated_at)?;
        enqueue_index_job_conn(&tx, job_id, memory_id, content_hash, updated_at)?;
        tx.commit()?;
        Ok(())
    }
}

fn map_proposal(row: &rusqlite::Row<'_>) -> rusqlite::Result<ProposalRow> {
    Ok(ProposalRow {
        proposal_id: row.get(0)?,
        idempotency_key: row.get(1)?,
        proposer_integration_id: row.get(2)?,
        proposer_principal: row.get(3)?,
        workspace_id: row.get(4)?,
        project_id: row.get(5)?,
        title: row.get(6)?,
        summary: row.get(7)?,
        content: row.get(8)?,
        content_hash: row.get(9)?,
        status: row.get(10)?,
        proposal_version: row.get(11)?,
        created_at: row.get(12)?,
        decided_at: row.get(13)?,
        decider_principal: row.get(14)?,
    })
}

fn map_registry(row: &rusqlite::Row<'_>) -> rusqlite::Result<RegistryRow> {
    Ok(RegistryRow {
        memory_id: row.get(0)?,
        workspace_id: row.get(1)?,
        project_id: row.get(2)?,
        scope: row.get(3)?,
        lifecycle: row.get(4)?,
        content_hash: row.get(5)?,
        file_ref: row.get(6)?,
        proposal_id: row.get(7)?,
        state: row.get(8)?,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

fn map_op(row: &rusqlite::Row<'_>) -> rusqlite::Result<SettlementOpRow> {
    Ok(SettlementOpRow {
        op_id: row.get(0)?,
        idempotency_key: row.get(1)?,
        proposal_id: row.get(2)?,
        memory_id: row.get(3)?,
        state: row.get(4)?,
        staging_ref: row.get(5)?,
        canonical_ref: row.get(6)?,
        content_hash: row.get(7)?,
        created_at: row.get(8)?,
        updated_at: row.get(9)?,
        decision_principal_id: row.get(10)?,
        presentation_id: row.get(11)?,
        challenge_id: row.get(12)?,
        audience: row.get(13)?,
        decision_idempotency_key: row.get(14)?,
    })
}

fn map_index_job(row: &rusqlite::Row<'_>) -> rusqlite::Result<IndexJobRow> {
    Ok(IndexJobRow {
        job_id: row.get(0)?,
        memory_id: row.get(1)?,
        content_hash: row.get(2)?,
        state: row.get(3)?,
        attempts: row.get(4)?,
        last_error: row.get(5)?,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
    })
}

fn insert_decision_conn(conn: &Connection, d: &NewDecision) -> Result<(), StorageError> {
    conn.execute(
        "INSERT INTO decisions(decision_id, proposal_id, idempotency_key, action, principal_id, presentation_id, challenge_id, audience, proposal_version, content_hash, resulting_memory_id, decided_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            d.decision_id,
            d.proposal_id,
            d.idempotency_key,
            d.action,
            d.principal_id,
            d.presentation_id,
            d.challenge_id,
            d.audience,
            d.proposal_version,
            d.content_hash,
            d.resulting_memory_id,
            d.decided_at
        ],
    )?;
    Ok(())
}

fn insert_audit_conn(conn: &Connection, a: &NewAudit) -> Result<(), StorageError> {
    conn.execute(
        "INSERT INTO audit_events(audit_id, occurred_at, event_type, request_id, user_id, integration_id, workspace_id, proposal_id, principal_id, result, details) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            a.audit_id,
            a.occurred_at,
            a.event_type,
            a.request_id,
            a.user_id,
            a.integration_id,
            a.workspace_id,
            a.proposal_id,
            a.principal_id,
            a.result,
            a.details
        ],
    )?;
    Ok(())
}

fn upsert_registry_committing_conn(
    conn: &Connection,
    r: &RegistryUpsert,
) -> Result<(), StorageError> {
    conn.execute(
        "INSERT INTO memory_registry(memory_id, workspace_id, project_id, scope, lifecycle, content_hash, file_ref, proposal_id, state, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'committing', ?9, ?10) \
         ON CONFLICT(memory_id) DO UPDATE SET workspace_id = excluded.workspace_id, \
           project_id = excluded.project_id, scope = excluded.scope, lifecycle = excluded.lifecycle, \
           content_hash = excluded.content_hash, file_ref = excluded.file_ref, \
           proposal_id = excluded.proposal_id, state = 'committing', updated_at = excluded.updated_at",
        params![
            r.memory_id,
            r.workspace_id,
            r.project_id,
            r.scope,
            r.lifecycle,
            r.content_hash,
            r.file_ref,
            r.proposal_id,
            r.created_at,
            r.updated_at
        ],
    )?;
    Ok(())
}

fn update_op_state_conn(
    conn: &Connection,
    op_id: &str,
    state: SettlementState,
    updated_at: &str,
) -> Result<(), StorageError> {
    conn.execute(
        "UPDATE settlement_ops SET state = ?2, updated_at = ?3 WHERE op_id = ?1",
        params![op_id, state.as_str(), updated_at],
    )?;
    Ok(())
}

fn enqueue_index_job_conn(
    conn: &Connection,
    job_id: &str,
    memory_id: &str,
    content_hash: &str,
    created_at: &str,
) -> Result<(), StorageError> {
    conn.execute(
        "INSERT INTO index_jobs(job_id, memory_id, content_hash, state, attempts, created_at, updated_at) \
         VALUES (?1, ?2, ?3, 'pending', 0, ?4, ?4) \
         ON CONFLICT(memory_id, content_hash) DO NOTHING",
        params![job_id, memory_id, content_hash, created_at],
    )?;
    Ok(())
}
