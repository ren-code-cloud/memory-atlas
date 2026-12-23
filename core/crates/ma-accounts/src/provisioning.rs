//! Store-local personal repository transitions. No path or owner is supplied
//! by the caller. Both transitions audit in the same immediate transaction.
use crate::audit::{insert_audit, AuditDetails, NewAuditEvent};
use crate::clock::now_timestamp;
use crate::ids::new_uuid7;
use crate::session::{live_session, normalized_presented_secret, subject_digest};
use crate::{AccountsError, AccountsStore, SessionRow};
use rusqlite::{params, Connection, TransactionBehavior};

/// Single-use token for a row inserted by this store. No session secret,
/// digest, public constructor, cloning or serialization.
pub struct RepositoryReservation {
    id: String,
    root: String,
    database: String,
    owner: String,
    principal: String,
    session: String,
    created: String,
}

impl RepositoryReservation {
    pub fn repository_id(&self) -> &str {
        &self.id
    }
    pub fn root_ref(&self) -> &str {
        &self.root
    }
    pub fn database_ref(&self) -> &str {
        &self.database
    }
    pub fn owner_user_id(&self) -> &str {
        &self.owner
    }
    pub fn owner_principal_id(&self) -> &str {
        &self.principal
    }

    fn audit(&self, tx: &Connection, now: &str, event_type: &str) -> Result<(), AccountsError> {
        insert_audit(
            tx,
            &NewAuditEvent {
                audit_id: new_uuid7(),
                occurred_at: now.into(),
                event_type: event_type.into(),
                request_id: new_uuid7(),
                actor_user_id: Some(self.owner.clone()),
                actor_principal_id: Some(self.principal.clone()),
                org_id: None,
                team_id: None,
                target_kind: "repository".into(),
                target_id: self.id.clone(),
                result: "success".into(),
                details: AuditDetails::empty(),
            },
        )
        .map_err(|_| AccountsError::AuditFailure)
    }
}

fn current(tx: &Connection, presented: &str, now: &str) -> Result<SessionRow, AccountsError> {
    let hash = subject_digest(&normalized_presented_secret(presented)?);
    live_session(tx, &hash, now)?.ok_or(AccountsError::AuthenticationFailed)
}

/// Evidence from the already-open, read-only repository connection.
/// No public fields or constructors. The accounts transaction does not open
/// another database or rely on a caller-supplied "verified" flag.
pub struct ActivationEvidence {
    database: std::path::PathBuf,
    id: String,
    owner: String,
    root_ref: String,
    database_ref: String,
}

impl TryFrom<&Connection> for ActivationEvidence {
    type Error = AccountsError;

    fn try_from(db: &Connection) -> Result<Self, AccountsError> {
        let invalid =
            || AccountsError::InconsistentSchema("missing repository creation evidence".into());
        if !db.is_readonly(rusqlite::DatabaseName::Main)? || !db.is_autocommit() {
            return Err(invalid());
        }
        let database = std::path::PathBuf::from(db.path().ok_or_else(invalid)?);
        if !database.is_absolute()
            || db.query_row("PRAGMA main.user_version", [], |r| r.get::<_, i64>(0))? != 2
        {
            return Err(invalid());
        }
        db.query_row(
            "SELECT i.repository_id,i.owner_id,i.root_ref,i.database_ref
            FROM main.repository_identity i JOIN main.audit_events a ON a.target_id=i.repository_id
            WHERE i.singleton_id=1 AND i.repository_kind='user' AND i.layout_version=2
            AND a.event_type='repository.created' AND a.target_kind='repository'
            AND a.result='success' AND a.actor_user_id=i.owner_id
            AND json_extract(a.details,'$.workspace_id')=i.workspace_id
            AND json_extract(a.details,'$.repository_id')=i.repository_id
            AND json_extract(a.details,'$.layout_version')=2
            AND (SELECT count(*) FROM main.repository_identity)=1
            AND (SELECT count(*) FROM main.audit_events)=1",
            [],
            |row| {
                Ok(Self {
                    database,
                    id: row.get(0)?,
                    owner: row.get(1)?,
                    root_ref: row.get(2)?,
                    database_ref: row.get(3)?,
                })
            },
        )
        .map_err(|_| invalid())
    }
}

impl AccountsStore {
    /// None means another request already reserved the owner's only slot.
    pub fn reserve_personal_repository(
        &mut self,
        presented: &str,
    ) -> Result<Option<RepositoryReservation>, AccountsError> {
        let tx = self
            .connection_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = now_timestamp();
        let user = current(&tx, presented, &now)?;
        let id = new_uuid7();
        let root = format!("repositories/{id}");
        let database = format!("{root}/.state/repository.sqlite3");
        let inserted = tx.execute(
            "INSERT INTO repositories
            (repository_id,kind,owner_id,root_ref,database_ref,provisioning_state,created_at)
            VALUES (?1,'user',?2,?3,?4,'provisioning',?5)
            ON CONFLICT(kind,owner_id) DO NOTHING",
            params![id, user.user_id, root, database, now],
        )?;
        if inserted == 0 {
            return Ok(None);
        }
        let reservation = RepositoryReservation {
            id,
            root,
            database,
            owner: user.user_id,
            principal: user.principal_id,
            session: user.session_id,
            created: now.clone(),
        };
        reservation.audit(&tx, &now, "repository.provisioning")?;
        tx.commit()?;
        Ok(Some(reservation))
    }

    /// Compare and consume the exact reservation under fresh session policy.
    pub fn activate_personal_repository(
        &mut self,
        presented: &str,
        r: RepositoryReservation,
        evidence: ActivationEvidence,
    ) -> Result<(), AccountsError> {
        if evidence.id != r.id
            || evidence.owner != r.owner
            || evidence.root_ref != r.root
            || evidence.database_ref != r.database
            || evidence.database != self.data_root().join(&r.database)
        {
            return Err(AccountsError::InconsistentSchema(
                "repository evidence mismatch".into(),
            ));
        }
        let tx = self
            .connection_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = now_timestamp();
        let user = current(&tx, presented, &now)?;
        if user.session_id != r.session
            || user.user_id != r.owner
            || user.principal_id != r.principal
        {
            return Err(AccountsError::AuthenticationFailed);
        }
        let updated=tx.execute("UPDATE repositories SET provisioning_state='active',activated_at=?1
            WHERE repository_id=?2 AND owner_id=?3 AND kind='user' AND root_ref=?4 AND database_ref=?5
            AND provisioning_state='provisioning' AND activated_at IS NULL AND created_at=?6",
            params![now,r.id,r.owner,r.root,r.database,r.created])?;
        if updated != 1 {
            return Err(AccountsError::InconsistentSchema(
                "repository reservation changed".into(),
            ));
        }
        r.audit(&tx, &now, "repository.activated")?;
        tx.commit()?;
        Ok(())
    }
}

/// Keeps account changes serialized until the repository transaction finishes.
/// No SQL handle or session credential crosses this boundary.
pub struct DecisionFence<'a> {
    tx: rusqlite::Transaction<'a>,
    session: String,
}
impl DecisionFence<'_> {
    pub fn session_id(&self) -> &str {
        &self.session
    }
    pub fn still_live(&self, secret: &str) -> bool {
        current(&self.tx, secret, &now_timestamp()).is_ok_and(|s| s.session_id == self.session)
    }
}
impl AccountsStore {
    pub fn decision_fence(
        &mut self,
        secret: &str,
        repository: &str,
        owner: &str,
        principal: &str,
    ) -> Result<DecisionFence<'_>, AccountsError> {
        let tx = self
            .connection_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let user = current(&tx, secret, &now_timestamp())?;
        let root = format!("repositories/{repository}");
        if user.user_id!=owner || user.principal_id!=principal || !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM repositories WHERE repository_id=?1 AND owner_id=?2 AND kind='user' AND provisioning_state='active' AND activated_at IS NOT NULL AND root_ref=?3 AND database_ref=?4)",
            params![repository,owner,root,format!("{root}/.state/repository.sqlite3")],|r|r.get::<_,bool>(0))? {
            return Err(AccountsError::AuthenticationFailed)
        }
        Ok(DecisionFence {
            tx,
            session: user.session_id,
        })
    }
}
