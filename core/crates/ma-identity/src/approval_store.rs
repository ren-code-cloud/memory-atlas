//! Durable personal approval evidence. Only the holder of the repository
//! writer lease can run a command. No caller-supplied database or clock.
use crate::{
    DeploymentRoot, PasswordAuthority, ProvisioningGrant, RecoveryProof, RecoveryTransition,
    SessionSecret, VerifiedRepositoryBinding,
};
use ma_domain::{ContentHash, DecisionAction, PrincipalId, ProposalId, ProposalVersion};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io,
    path::PathBuf,
    time::{Duration, Instant},
};

pub enum LeaseSource<'a> {
    Active(&'a VerifiedRepositoryBinding),
    Setup(&'a ProvisioningGrant),
}
/// A held OS lock cannot be constructed downstream from caller data.
/// ```compile_fail
/// fn forge(x:ma_identity::approval_store::WriterLease)->ma_identity::approval_store::WriterLease{
///     ma_identity::approval_store::WriterLease{..x}
/// }
/// ```
pub struct WriterLease {
    file: File,
    database: PathBuf,
    active: bool,
}
impl WriterLease {
    pub fn acquire(source: LeaseSource<'_>, deployment: &DeploymentRoot) -> io::Result<Self> {
        let (root, valid, active) = match source {
            LeaseSource::Active(b) => (
                b.root_ref(),
                b.is_bound_to_deployment(deployment.path()),
                true,
            ),
            LeaseSource::Setup(b) => (
                b.root_ref(),
                b.is_bound_to_deployment(deployment.path()),
                false,
            ),
        };
        if !valid {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let state = deployment.path().join(root).join(".state");
        let path = state.join("locks/writer.lock");
        for part in path.ancestors() {
            let m = part.symlink_metadata()?;
            if m.file_type().is_symlink() || (part == path && !m.is_file()) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        }
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        fs2::FileExt::try_lock_exclusive(&file)?;
        Ok(Self {
            file,
            database: state.join("repository.sqlite3"),
            active,
        })
    }
    pub fn metadata(&self) -> io::Result<std::fs::Metadata> {
        self.file.metadata()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Approve,
    Reject,
}
impl Choice {
    fn name(self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::Reject => "reject",
        }
    }
}
#[derive(Clone, PartialEq, Eq)]
pub struct Candidate {
    pub proposal: ProposalId,
    pub version: ProposalVersion,
    pub memory: String,
    pub bytes: Vec<u8>,
    pub action: Choice,
}
#[derive(Clone, PartialEq, Eq)]
pub struct Prompt {
    pub candidate: Candidate,
    pub presentation: String,
    pub challenge: String,
    pub expires: i64,
}
#[derive(Clone)]
pub enum Command {
    Present(Candidate),
    Decide {
        prompt: Prompt,
        request: String,
    },
    Recover {
        operation: String,
        transition: RecoveryTransition,
    },
}
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct Receipt {
    pub decision: String,
    pub operation: String,
    pub action: Choice,
}
pub enum Outcome {
    Presented(Prompt),
    Committed(Receipt),
    Recovery(RecoveryProof),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Unauthorized,
    Stale,
    Expired,
    Consumed,
    Conflict,
    Inconsistent,
    Unavailable,
}
use Failure::*;
type Result<T> = std::result::Result<T, Failure>;

/// Genuine fence denials (unknown/expired session, wrong principal or
/// owner, disabled account) stay `Unauthorized`. Every other accounts
/// failure (SQLite busy/unavailable, lock contention, I/O, schema) is
/// operational and maps to `Unavailable`, never to a denial
/// (MA-RUNTIME-R1). The accounts error texts are never exposed.
fn map_fence_error(error: ma_accounts::AccountsError) -> Failure {
    match error {
        ma_accounts::AccountsError::AuthenticationFailed
        | ma_accounts::AccountsError::SessionUnavailable
        | ma_accounts::AccountsError::UnsupportedActiveContext
        | ma_accounts::AccountsError::AccountUnavailable => Unauthorized,
        _ => Unavailable,
    }
}

impl From<rusqlite::Error> for Failure {
    fn from(_: rusqlite::Error) -> Self {
        Unavailable
    }
}
fn id() -> Result<String> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|_| Unavailable)?;
    Ok(format!("{:x}", Sha256::digest(b)))
}
fn valid(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.bytes().all(|x| x.is_ascii_graphic())
}
fn hash(c: &Candidate) -> Result<String> {
    if !valid(&c.memory) || c.bytes.is_empty() {
        return Err(Stale);
    }
    Ok(format!("{:x}", Sha256::digest(&c.bytes)))
}
fn now(db: &Connection) -> Result<i64> {
    Ok(db.query_row("SELECT unixepoch()", [], |r| r.get(0))?)
}

struct Context<'a> {
    binding: &'a VerifiedRepositoryBinding,
    workspace: &'a str,
    session: &'a str,
    audience: &'a str,
}
impl WriterLease {
    /// Runs synchronously on the owning worker. Account changes stay fenced
    /// through SQLite commit. The fence itself performs no account writes.
    /// An agent principal cannot substitute for a live human session.
    /// ```compile_fail
    /// fn agent(l:&ma_identity::approval_store::WriterLease,a:&ma_identity::PasswordAuthority,
    /// b:&ma_identity::VerifiedRepositoryBinding,k:&ma_identity::AgentPrincipal,
    /// c:ma_identity::approval_store::Command){
    ///     let _=l.execute(a,k,b,"workspace",c);
    /// }
    /// ```
    pub fn execute(
        &self,
        authority: &PasswordAuthority,
        secret: &SessionSecret,
        b: &VerifiedRepositoryBinding,
        workspace: &str,
        command: Command,
    ) -> Result<Outcome> {
        let root = authority.deployment.path();
        if !self.active
            || !b.is_bound_to_deployment(root)
            || self.database != root.join(b.database_ref())
        {
            return Err(Unauthorized);
        }
        let mut state = crate::password::lock_authority(&authority.state);
        let token = secret.expose_secret();
        let fence = state
            .store
            .decision_fence(
                token,
                b.repository_id(),
                b.owner_user_id(),
                b.owner_principal_id(),
            )
            .map_err(map_fence_error)?;
        // Never copy the accounts session identifier into repository audit.
        let session_binding = format!("{:x}", Sha256::digest(fence.session_id().as_bytes()));
        let ctx = Context {
            binding: b,
            workspace,
            session: &session_binding,
            audience: authority.deployment.audience(),
        };
        let mut db = Connection::open_with_flags(
            &self.database,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_NOFOLLOW
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        db.busy_timeout(std::time::Duration::from_millis(200))?;
        db.execute_batch(
            "PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;",
        )?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !tx.query_row("SELECT EXISTS(SELECT 1 FROM repository_identity i WHERE singleton_id=1 AND repository_id=?1 AND workspace_id=?2 AND owner_id=?3 AND repository_kind='user' AND root_ref=?4 AND database_ref=?5 AND layout_version=2 AND (SELECT user_version FROM pragma_user_version)=2 AND EXISTS(SELECT 1 FROM audit_events WHERE event_type='repository.created' AND target_id=i.repository_id AND actor_user_id=i.owner_id AND json_extract(details,'$.workspace_id')=i.workspace_id))",
        params![b.repository_id(),workspace,b.owner_user_id(),b.root_ref(),b.database_ref()],|r|r.get::<_,bool>(0))? {return Err(Inconsistent)}
        schema(&tx, matches!(command, Command::Present(_)))?;
        let mut deadline = None;
        let out = match command {
            Command::Present(c) => ctx.present(&tx, c)?,
            Command::Decide { prompt, request } => {
                ctx.decide(&tx, prompt, request, &mut deadline)?
            }
            Command::Recover {
                operation,
                transition,
            } => ctx.recover(&tx, &operation, transition)?,
        };
        if !fence.still_live(token) {
            return Err(Unauthorized);
        }
        if let Some((start, end)) = deadline {
            check_time(start, end, now(&tx)?)?
        }
        tx.commit()?;
        Ok(out)
    }
}
fn check_time(start: i64, end: i64, time: i64) -> Result<()> {
    if start.checked_add(600) != Some(end) || time < start {
        return Err(Inconsistent);
    }
    if time >= end {
        return Err(Expired);
    }
    Ok(())
}
fn once(n: usize) -> Result<()> {
    if n == 1 {
        Ok(())
    } else {
        Err(Inconsistent)
    }
}
/// Trusted additive DDL for storage's in-memory schema comparison.
pub fn evidence_ddl() -> Vec<String> {
    let mut ddl=vec![
    "CREATE TABLE approval_views(view_id TEXT PRIMARY KEY,repo TEXT NOT NULL,workspace TEXT NOT NULL,proposal TEXT NOT NULL,version INTEGER NOT NULL,digest TEXT NOT NULL,memory TEXT NOT NULL,principal TEXT NOT NULL,issued INTEGER NOT NULL) STRICT".to_owned(),
    "CREATE TABLE approval_prompts(challenge TEXT PRIMARY KEY,view_id TEXT NOT NULL UNIQUE REFERENCES approval_views,session TEXT NOT NULL,audience TEXT NOT NULL,action TEXT NOT NULL CHECK(action IN ('approve','reject')),expires INTEGER NOT NULL,status TEXT NOT NULL CHECK(status IN ('pending','consumed','superseded','revoked'))) STRICT".to_owned(),
    "CREATE INDEX approval_pending ON approval_prompts(status,view_id)".to_owned(),
    "CREATE INDEX approval_versions ON approval_views(proposal,version)".to_owned(),
    "CREATE TABLE approval_decisions(decision TEXT PRIMARY KEY,request TEXT NOT NULL UNIQUE,operation TEXT NOT NULL UNIQUE,challenge TEXT NOT NULL UNIQUE REFERENCES approval_prompts,proposal TEXT NOT NULL UNIQUE,stamp TEXT NOT NULL) STRICT".to_owned(),
    "CREATE TABLE approval_operations(operation TEXT PRIMARY KEY,decision TEXT NOT NULL UNIQUE REFERENCES approval_decisions,phase TEXT NOT NULL CHECK(phase IN ('committed','published','settled'))) STRICT".to_owned()];
    for table in [
        "approval_views",
        "approval_decisions",
        "approval_prompts",
        "approval_operations",
    ] {
        for event in ["DELETE", "UPDATE"] {
            if event == "UPDATE" && matches!(table, "approval_prompts" | "approval_operations") {
                continue;
            }
            ddl.push(format!("CREATE TRIGGER {table}_{event} BEFORE {event} ON {table} BEGIN SELECT RAISE(ABORT,'immutable evidence'); END"));
        }
    }
    ddl.push("CREATE TRIGGER approval_consume BEFORE UPDATE ON approval_prompts WHEN OLD.status!='pending' OR NEW.status='pending' OR NEW.challenge!=OLD.challenge OR NEW.view_id!=OLD.view_id OR NEW.session!=OLD.session OR NEW.audience!=OLD.audience OR NEW.action!=OLD.action OR NEW.expires!=OLD.expires BEGIN SELECT RAISE(ABORT,'invalid prompt transition'); END".into());
    ddl.push("CREATE TRIGGER approval_phase BEFORE UPDATE ON approval_operations WHEN NEW.operation!=OLD.operation OR NEW.decision!=OLD.decision OR OLD.phase!='committed' OR NEW.phase NOT IN ('published','settled') BEGIN SELECT RAISE(ABORT,'invalid operation transition'); END".into());
    ddl
}
fn schema(db: &Connection, create: bool) -> Result<()> {
    let ddl = evidence_ddl();
    let existing:usize=db.query_row("SELECT count(*) FROM sqlite_schema WHERE name GLOB 'approval_*' OR (type='trigger' AND tbl_name GLOB 'approval_*')",[],|r|r.get(0))?;
    if existing == 0 && create {
        for sql in &ddl {
            db.execute_batch(sql)?
        }
    } else if existing != ddl.len() {
        return Err(Inconsistent);
    }
    for sql in ddl {
        if !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE sql=?1)",
            [sql],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(Inconsistent);
        }
    }
    Ok(())
}

impl Context<'_> {
    fn present(&self, db: &Connection, c: Candidate) -> Result<Outcome> {
        let digest = hash(&c)?;
        let proposal = c.proposal.as_str();
        let version = c.version.get();
        let time = now(db)?;
        if db.query_row("SELECT EXISTS(SELECT 1 FROM approval_decisions WHERE proposal=?1) OR EXISTS(SELECT 1 FROM approval_views WHERE proposal=?1 AND (issued>?2 OR version>?3 OR memory!=?4 OR (version=?3 AND digest!=?5)))",params![proposal,time,version,c.memory,digest],|r|r.get::<_,bool>(0))?{return Err(Stale)}
        db.execute("UPDATE approval_prompts SET status='superseded' WHERE status='pending' AND view_id IN(SELECT view_id FROM approval_views WHERE proposal=?1)",[proposal])?;
        let presentation = id()?;
        let challenge = id()?;
        let expires = time + 600;
        once(db.execute(
            "INSERT INTO approval_views VALUES(?,?,?,?,?,?,?,?,?)",
            params![
                presentation,
                self.binding.repository_id(),
                self.workspace,
                proposal,
                version,
                digest,
                c.memory,
                self.binding.owner_principal_id(),
                time
            ],
        )?)?;
        once(db.execute(
            "INSERT INTO approval_prompts VALUES(?,?,?,?,?,?,'pending')",
            params![
                challenge,
                presentation,
                self.session,
                self.audience,
                c.action.name(),
                expires
            ],
        )?)?;
        Ok(Outcome::Presented(Prompt {
            candidate: c,
            presentation,
            challenge,
            expires,
        }))
    }
    fn decide(
        &self,
        db: &Connection,
        p: Prompt,
        request: String,
        deadline: &mut Option<(i64, i64)>,
    ) -> Result<Outcome> {
        if !valid(&request) {
            return Err(Conflict);
        }
        let c = &p.candidate;
        let digest = hash(c)?;
        let previous: Option<String> = db
            .query_row(
                "SELECT operation FROM approval_decisions WHERE request=?",
                [&request],
                |r| r.get(0),
            )
            .optional()?;
        let mismatch = if previous.is_some() { Conflict } else { Stale };
        let (status,issued):(String,i64)=db.query_row("SELECT status,issued FROM approval_views v JOIN approval_prompts p USING(view_id)
        WHERE challenge=? AND view_id=? AND session=? AND audience=? AND action=? AND expires=? AND repo=? AND workspace=? AND principal=? AND proposal=? AND version=? AND digest=? AND memory=?",
        params![p.challenge,p.presentation,self.session,self.audience,c.action.name(),p.expires,self.binding.repository_id(),self.workspace,self.binding.owner_principal_id(),c.proposal.as_str(),c.version.get(),digest,c.memory],
        |r|Ok((r.get(0)?,r.get(1)?))).optional()?.ok_or(mismatch)?;
        if let Some(op) = previous {
            let record = self.record(db, &op)?;
            if record.challenge != p.challenge {
                return Err(Conflict);
            }
            return Ok(Outcome::Committed(record.receipt));
        }
        match status.as_str() {
            "consumed" => return Err(Consumed),
            "pending" => {}
            _ => return Err(Stale),
        }
        check_time(issued, p.expires, now(db)?)?;
        *deadline = Some((issued, p.expires));
        let decision = id()?;
        let operation = id()?;
        once(db.execute(
            "UPDATE approval_prompts SET status='consumed' WHERE challenge=? AND status='pending'",
            [&p.challenge],
        )?)?;
        once(db.execute("INSERT INTO approval_decisions SELECT ?,?,?,challenge,proposal,json_array(repo,workspace,principal,proposal,version,digest,memory,action,view_id,challenge,session,audience,issued,expires) FROM approval_views JOIN approval_prompts USING(view_id) WHERE challenge=?",params![decision,request,operation,p.challenge])?)?;
        once(db.execute("INSERT INTO audit_events(audit_id,occurred_at,event_type,request_id,operation_id,actor_user_id,actor_principal_id,target_kind,target_id,result,details)
        SELECT ?,strftime('%Y-%m-%dT%H:%M:%SZ','now'),'approval.decided',request,operation,?,?,'decision',decision,'success',json_object('binding',stamp) FROM approval_decisions WHERE operation=?",params![id()?,self.binding.owner_user_id(),self.binding.owner_principal_id(),operation])?)?;
        once(db.execute(
            "INSERT INTO approval_operations VALUES(?,?,'committed')",
            params![operation, decision],
        )?)?;
        Ok(Outcome::Committed(self.record(db, &operation)?.receipt))
    }
    fn record(&self, db: &Connection, op: &str) -> Result<Record> {
        db.query_row("SELECT d.decision,p.action,p.challenge,v.proposal,v.version,v.digest,v.memory,o.phase
    FROM approval_operations o JOIN approval_decisions d USING(operation,decision)
    JOIN approval_prompts p ON p.challenge=d.challenge JOIN approval_views v ON v.view_id=p.view_id
    JOIN audit_events a ON a.operation_id=d.operation
    WHERE d.operation=?1 AND p.status='consumed' AND v.repo=?2 AND v.workspace=?3 AND v.principal=?4 AND p.audience=?5 AND d.proposal=v.proposal
    AND d.stamp=json_array(v.repo,v.workspace,v.principal,v.proposal,v.version,v.digest,v.memory,p.action,v.view_id,p.challenge,p.session,p.audience,v.issued,p.expires)
    AND a.event_type='approval.decided' AND a.target_kind='decision' AND a.target_id=d.decision AND a.request_id=d.request
    AND a.actor_user_id=?6 AND a.actor_principal_id=v.principal AND a.result='success' AND a.integration_id IS NULL
    AND a.details=json_object('binding',d.stamp) AND unixepoch(a.occurred_at)>=v.issued AND unixepoch(a.occurred_at)<p.expires AND p.expires=v.issued+600
    AND (SELECT count(*) FROM audit_events WHERE event_type='approval.decided' AND (operation_id=d.operation OR target_id=d.decision))=1",
    params![op,self.binding.repository_id(),self.workspace,self.binding.owner_principal_id(),self.audience,self.binding.owner_user_id()],|r|Ok(Record{
        receipt:Receipt{decision:r.get(0)?,operation:op.to_owned(),action:if r.get::<_,String>(1)?=="approve"{Choice::Approve}else{Choice::Reject}},
        challenge:r.get(2)?,proposal:r.get(3)?,version:r.get(4)?,digest:r.get(5)?,memory:r.get(6)?,phase:r.get(7)?
    })).map_err(|_|Inconsistent)
    }
    fn recover(
        &self,
        db: &Connection,
        op: &str,
        transition: RecoveryTransition,
    ) -> Result<Outcome> {
        let r = self.record(db, op)?;
        // No verified publication evidence exists until the Markdown milestone.
        if r.phase != "committed"
            || r.receipt.action != Choice::Approve
            || transition != RecoveryTransition::CompleteCommittedPublication
        {
            return Err(Inconsistent);
        }
        Ok(Outcome::Recovery(RecoveryProof {
            repository_identity: self.binding.repository_id().to_owned(),
            operation_id: op.to_owned(),
            decision_id: r.receipt.decision,
            principal: PrincipalId::new(self.binding.owner_principal_id())
                .map_err(|_| Inconsistent)?,
            proposal_id: ProposalId::new(r.proposal).map_err(|_| Inconsistent)?,
            proposal_version: ProposalVersion::new(r.version).map_err(|_| Inconsistent)?,
            content_hash: ContentHash::new(r.digest).map_err(|_| Inconsistent)?,
            action: DecisionAction::Approve,
            memory_id: r.memory,
            transition,
        }))
    }
}
struct Record {
    receipt: Receipt,
    challenge: String,
    proposal: String,
    version: u32,
    digest: String,
    memory: String,
    phase: String,
}

impl Candidate {
    pub fn new(
        proposal: &str,
        version: u32,
        memory: &str,
        bytes: Vec<u8>,
        action: Choice,
    ) -> Result<Self> {
        let candidate = Self {
            proposal: ProposalId::new(proposal).map_err(|_| Stale)?,
            version: ProposalVersion::new(version).map_err(|_| Stale)?,
            memory: memory.into(),
            bytes,
            action,
        };
        hash(&candidate)?;
        Ok(candidate)
    }
}
#[cfg(test)]
pub(crate) fn rollback_probes(binding: &VerifiedRepositoryBinding) {
    let mut db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE audit_events(audit_id,occurred_at,event_type,request_id,operation_id,actor_user_id,actor_principal_id,target_kind,target_id,result,details,integration_id)").unwrap();
    let ctx = Context {
        binding,
        workspace: "fixture",
        session: "s",
        audience: "test",
    };
    schema(&db, true).unwrap();
    let c = Candidate::new("p", 1, "m", vec![1], Choice::Approve).unwrap();
    let Outcome::Presented(p) = ctx.present(&db, c).unwrap() else {
        panic!()
    };
    for step in [
        "UPDATE ON approval_prompts",
        "INSERT ON approval_decisions",
        "INSERT ON audit_events",
        "INSERT ON approval_operations",
    ] {
        db.execute_batch(&format!(
            "CREATE TEMP TRIGGER interrupt AFTER {step} BEGIN SELECT RAISE(ABORT,'fault'); END"
        ))
        .unwrap();
        {
            let tx = db.transaction().unwrap();
            assert!(matches!(
                ctx.decide(&tx, p.clone(), "request".into(), &mut None),
                Err(Unavailable)
            ));
        }
        db.execute_batch("DROP TRIGGER interrupt").unwrap();
        assert!(db.query_row("SELECT status='pending' AND NOT EXISTS(SELECT 1 FROM approval_decisions) AND NOT EXISTS(SELECT 1 FROM audit_events) AND NOT EXISTS(SELECT 1 FROM approval_operations) FROM approval_prompts",[],|r|r.get::<_,bool>(0)).unwrap());
    }
    let tx = db.transaction().unwrap();
    let Outcome::Committed(r) = ctx.decide(&tx, p, "request".into(), &mut None).unwrap() else {
        panic!()
    };
    tx.commit().unwrap();
    db.execute("DELETE FROM audit_events", []).unwrap();
    assert!(matches!(
        ctx.recover(
            &db,
            &r.operation,
            RecoveryTransition::CompleteCommittedPublication
        ),
        Err(Inconsistent)
    ));
}

impl WriterLease {
    /// Keep the live owner check serialized against account changes for
    /// storage's synchronous filesystem work. No credentials or database
    /// handles are passed to the task. This does not authorize a decision.
    pub fn with_live_owner<T>(
        &self,
        authority: &PasswordAuthority,
        secret: &SessionSecret,
        b: &VerifiedRepositoryBinding,
        task: impl FnOnce() -> T,
    ) -> Result<T> {
        self.with_live_owner_timed(authority, secret, b, task, &|_| {})
    }

    /// [`Self::with_live_owner`] plus aggregate fence timing: `on_fence`
    /// receives the decision-fence transaction duration, measured after
    /// the authority lock is acquired (lock queue wait is therefore not
    /// included). No timing value carries identifiers.
    pub fn with_live_owner_timed<T>(
        &self,
        authority: &PasswordAuthority,
        secret: &SessionSecret,
        b: &VerifiedRepositoryBinding,
        task: impl FnOnce() -> T,
        on_fence: &(dyn Fn(Duration) + Sync),
    ) -> Result<T> {
        let root = authority.deployment.path();
        if !self.active
            || !b.is_bound_to_deployment(root)
            || self.database != root.join(b.database_ref())
        {
            return Err(Unauthorized);
        }
        let mut state = crate::password::lock_authority(&authority.state);
        let fence_started = Instant::now();
        let _fence = state
            .store
            .decision_fence(
                secret.expose_secret(),
                b.repository_id(),
                b.owner_user_id(),
                b.owner_principal_id(),
            )
            .map_err(map_fence_error)?;
        on_fence(fence_started.elapsed());
        Ok(task())
    }

    /// Agent fence (MA-MVP-C): validates only the captured writer-lease /
    /// binding association (lease active, binding bound to this deployment,
    /// lease database derives from the binding). No live human session is
    /// checked and no authority lock is taken; callers must separately
    /// resolve the verified binding for the agent's owner immediately
    /// before dispatch. This never authorizes an approval command:
    /// [`Self::execute`] remains human-session-only.
    pub fn with_association_timed<T>(
        &self,
        authority: &PasswordAuthority,
        b: &VerifiedRepositoryBinding,
        task: impl FnOnce() -> T,
        on_fence: &(dyn Fn(Duration) + Sync),
    ) -> Result<T> {
        let root = authority.deployment.path();
        if !self.active
            || !b.is_bound_to_deployment(root)
            || self.database != root.join(b.database_ref())
        {
            return Err(Unauthorized);
        }
        let started = Instant::now();
        let result = task();
        on_fence(started.elapsed());
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// RT1-7 (mapping half): genuine fence denials stay `Unauthorized`;
    /// every operational accounts failure is `Unavailable`, never a
    /// denial (MA-RUNTIME-R1). The service-level simulation lives in
    /// ma-storage access tests.
    #[test]
    fn rt1_fence_error_mapping_separates_denial_from_operational() {
        for genuine in [
            ma_accounts::AccountsError::AuthenticationFailed,
            ma_accounts::AccountsError::SessionUnavailable,
            ma_accounts::AccountsError::UnsupportedActiveContext,
            ma_accounts::AccountsError::AccountUnavailable,
        ] {
            assert_eq!(map_fence_error(genuine), Unauthorized);
        }
        assert_eq!(
            map_fence_error(ma_accounts::AccountsError::LockContention),
            Unavailable
        );
        assert_eq!(
            map_fence_error(ma_accounts::AccountsError::Sqlite(
                rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(5),
                    Some("database is locked".into()),
                )
            )),
            Unavailable
        );
        assert_eq!(
            map_fence_error(ma_accounts::AccountsError::InconsistentSchema(
                "schema".into()
            )),
            Unavailable
        );
    }

    #[test]
    fn evidence_clock_boundary() {
        assert_eq!(check_time(1, 601, 600), Ok(()));
        assert_eq!(check_time(1, 601, 601), Err(Expired));
        assert_eq!(check_time(1, 601, 0), Err(Inconsistent));
        assert_eq!(check_time(1, 602, 2), Err(Inconsistent));
    }
}
