//! Durable background embedding job ledger (MVP-03B, IDX-01..IDX-09).
//!
//! Markdown stays canonical; this module never writes canonical documents.
//! The ledger is a disposable SQLite overlay beside `personal_revisions`,
//! following the FTS5 overlay pattern in [`super::search`]: it is invisible
//! to the strict schema classifier, a missing or damaged overlay never
//! blocks repository opening, and reconcile rebuilds it from verified
//! canonical documents.
//!
//! Authority (IDX-01): a server-owned [`IndexingPrincipal`] capability,
//! constructed only inside `PersonalRepositoryService` from a verified
//! repository binding after an owner session inspection. It carries no
//! session secret and no approval rights. Every entry point re-verifies the
//! repository binding, the control row generation and the revoked flag
//! before work, claim, load or completion proceeds.
//!
//! Publication settlement enqueues jobs in the same transaction (IDX-03),
//! so canonical state and durable work intent commit together. Inference
//! itself runs outside every repository lock in `ma-server`; this module
//! only leases work and revalidates completion (IDX-02/04/05).

use ma_identity::VerifiedRepositoryBinding;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

use super::opening::OpenedRepository;
use super::personal::{self, Error as PersonalError};
use crate::{new_uuid7, now_rfc3339, EmbeddingIdentity};

/// Hard bound on attempts before a job is dead-lettered (IDX-05).
pub const MAX_ATTEMPTS: i64 = 5;
/// Hard bound on one claim batch at the service boundary.
pub const MAX_CLAIM_BATCH: usize = 32;
/// Hard bound on heads scanned by one reconcile (IDX-07).
pub const MAX_RECONCILE_SCAN: usize = 500;
/// Default lease length in seconds when a caller asks for zero.
pub const DEFAULT_LEASE_SECONDS: i64 = 120;
/// Maximum lease length in seconds.
pub const MAX_LEASE_SECONDS: i64 = 3600;
/// Maximum embedding input characters handed to inference.
pub const MAX_EMBED_CHARS: usize = 8000;

// -- types ---------------------------------------------------------------------

/// Lifecycle of one indexing job. Terminal states are `Succeeded`,
/// `DeadLetter`, `Superseded` and `Purged`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexJobState {
    Pending,
    Running,
    Succeeded,
    FailedRetryable,
    DeadLetter,
    Superseded,
    Purged,
}

impl IndexJobState {
    fn label(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::FailedRetryable => "failed_retryable",
            Self::DeadLetter => "dead_letter",
            Self::Superseded => "superseded",
            Self::Purged => "purged",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "pending" => Self::Pending,
            "running" => Self::Running,
            "succeeded" => Self::Succeeded,
            "failed_retryable" => Self::FailedRetryable,
            "dead_letter" => Self::DeadLetter,
            "superseded" => Self::Superseded,
            "purged" => Self::Purged,
            _ => return None,
        })
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::DeadLetter | Self::Superseded | Self::Purged
        )
    }
}

/// Whether a job embeds one revision or purges its vectors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexJobKind {
    Embed,
    Purge,
}

impl IndexJobKind {
    fn label(self) -> &'static str {
        match self {
            Self::Embed => "embed",
            Self::Purge => "purge",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "embed" => Self::Embed,
            "purge" => Self::Purge,
            _ => return None,
        })
    }
}

/// One durable indexing job. `job_key` is the deterministic vector identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexJob {
    pub job_key: String,
    pub memory: String,
    pub revision: i64,
    pub content_hash: String,
    pub space_key: String,
    pub kind: IndexJobKind,
    pub state: IndexJobState,
    pub attempts: i64,
    pub lease_id: Option<String>,
    pub lease_expires_at: Option<String>,
    pub next_attempt_at: String,
    pub last_error_code: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Server-owned capability limited to index metadata (IDX-01).
///
/// Constructed only by the repository service from a verified binding.
/// It holds no session secret, cannot approve proposals and cannot be
/// minted from HTTP input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexingPrincipal {
    repository_id: String,
    namespace: String,
    generation: i64,
}

impl IndexingPrincipal {
    /// Crate-internal minting, used only by the repository service after
    /// an owner-session inspection (IDX-01). External crates obtain a
    /// principal only from `PersonalRepositoryService`; fields stay
    /// private so a caller cannot fabricate one.
    pub(crate) fn new(repository_id: String, namespace: String, generation: i64) -> Self {
        Self {
            repository_id,
            namespace,
            generation,
        }
    }

    pub fn repository_id(&self) -> &str {
        &self.repository_id
    }

    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    pub fn generation(&self) -> i64 {
        self.generation
    }
}

/// Sanitized indexing failure. Static messages only; no content, path,
/// identifier beyond a memory id, or driver text crosses this type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexingError {
    /// The principal does not belong to this repository.
    Denied,
    /// The indexing control row is revoked.
    Revoked,
    /// The principal generation no longer matches the control row.
    StaleGeneration,
    /// The job was superseded, its lease lost, or its document changed.
    StaleJob,
    /// The document is not eligible (not active, unverifiable, mismatched).
    Ineligible,
    /// The job does not exist.
    NotFound,
    /// The request is malformed or out of bounds.
    Invalid,
    /// Operational failure: store unavailable or overlay unusable.
    Unavailable,
}

impl std::fmt::Display for IndexingError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Denied => "indexing access is denied",
            Self::Revoked => "indexing is revoked for this repository",
            Self::StaleGeneration => "the indexing principal is stale",
            Self::StaleJob => "the indexing job is no longer current",
            Self::Ineligible => "the document is not eligible for indexing",
            Self::NotFound => "the indexing job was not found",
            Self::Invalid => "the indexing request is invalid",
            Self::Unavailable => "the indexing store is unavailable",
        })
    }
}

impl std::error::Error for IndexingError {}

impl From<rusqlite::Error> for IndexingError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Unavailable
    }
}

impl From<PersonalError> for IndexingError {
    fn from(error: PersonalError) -> Self {
        match error {
            PersonalError::Unavailable => Self::Unavailable,
            PersonalError::Denied => Self::Denied,
            _ => Self::Ineligible,
        }
    }
}

pub type Result<T> = std::result::Result<T, IndexingError>;

/// Counts-only job totals by state, for status surfaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct VectorJobCounts {
    pub pending: usize,
    pub running: usize,
    pub succeeded: usize,
    pub failed_retryable: usize,
    pub dead_letter: usize,
    pub superseded: usize,
    pub purged: usize,
}

/// Counts-only reconcile outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReconcileReport {
    pub scanned: usize,
    pub enqueued: usize,
    pub superseded: usize,
    pub invalid: usize,
    /// Jobs flipped from succeeded back to pending by `RebuildMissing`
    /// (IDX-07). Zero for a plain reconcile.
    pub reset: usize,
}

/// Point-in-time indexing status for one repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexingStatus {
    pub installed: bool,
    pub revoked: bool,
    pub generation: i64,
    pub counts: VectorJobCounts,
}

/// One principal-authorized indexing operation.
#[derive(Debug, Clone, PartialEq)]
pub enum IndexingCommand {
    /// Reads the control row (generation and revoked flag). Used by the
    /// service to mint or refresh a principal. Carries no job data.
    ReadControl,
    /// Claims up to `limit` due jobs in one space under a fresh lease.
    Claim {
        space_key: String,
        limit: usize,
        lease_seconds: i64,
    },
    /// Loads bounded embedding text for a leased embed job after full
    /// canonical revalidation. Eligibility is decided here, before any
    /// inference can happen (IDX-06, EMB-06).
    LoadForEmbed { job_key: String, lease_id: String },
    /// Marks a leased embed job succeeded after revalidation that the
    /// document, revision, hash, space and lease are still current.
    CompleteEmbed {
        job_key: String,
        lease_id: String,
        space_key: String,
    },
    /// Records a sanitized failure for a leased job: retryable with
    /// backoff, or dead-letter at the attempt cap (IDX-05).
    Fail {
        job_key: String,
        lease_id: String,
        error_code: String,
    },
    /// Marks a leased purge job purged after revalidation that the head
    /// is still the archived revision the job was scheduled for.
    CompletePurge {
        job_key: String,
        lease_id: String,
        space_key: String,
    },
    /// Bounded idempotent reconcile from canonical heads (IDX-03/07).
    Reconcile { identity: EmbeddingIdentity },
    /// Flips succeeded embed jobs of one space back to pending so a
    /// dropped LanceDB can be rebuilt (IDX-07). Principal-gated like
    /// every other mutating command. There is no HTTP surface for this
    /// command: an owner rebuild endpoint, if added later, would
    /// dispatch this same command path, and today only the worker's
    /// startup reconciliation triggers it after a vector id mismatch.
    RebuildMissing { identity: EmbeddingIdentity },
    /// Counts-only status.
    Status,
    /// Counts-only semantic readiness for one space (MA-MVP-A-R1):
    /// current active heads, and how many of them hold a succeeded
    /// embed job for their head revision in `space_key`.
    SemanticReadiness { space_key: String },
    /// Vector ids (embed job keys) of the ready active heads in one space.
    /// Startup reconciliation compares them with the stored vectors (R1-03).
    ReadyVectorIds { space_key: String },
    /// Bounded, idempotent background FTS5 recovery (MA-INDEX-R1).
    /// Principal-gated like every other mutating indexing command; reads
    /// canonical Markdown read-only and never modifies canonical files.
    RecoverFts { max_documents: usize },
}

/// Outcome of one indexing operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndexingResponse {
    Control {
        revoked: bool,
        generation: i64,
    },
    Claimed(Vec<IndexJob>),
    Loaded {
        text: String,
    },
    Done,
    Status(IndexingStatus),
    Reconciled(ReconcileReport),
    SemanticReadiness {
        active_heads: usize,
        ready_heads: usize,
    },
    ReadyVectorIds(Vec<String>),
    FtsRecovered(super::search::FtsRecoveryReport),
}

// -- pure policy (IDX-05) -------------------------------------------------------

/// Exponential backoff in seconds for the attempt that just failed.
/// attempts=1 -> 5s, doubling to a 300s cap.
pub fn backoff_seconds(attempts: i64) -> i64 {
    let shift = (attempts.max(1) - 1).min(10);
    (5_i64 << shift).min(300)
}

/// State a failed job takes: retryable below the cap, dead-letter at it.
pub fn retry_state(attempts: i64) -> IndexJobState {
    if attempts >= MAX_ATTEMPTS {
        IndexJobState::DeadLetter
    } else {
        IndexJobState::FailedRetryable
    }
}

/// Adds seconds to a canonical UTC timestamp. `None` when unparseable.
pub fn add_seconds(timestamp: &str, seconds: i64) -> Option<String> {
    let parsed = chrono::NaiveDateTime::parse_from_str(timestamp, "%Y-%m-%dT%H:%M:%SZ").ok()?;
    let shifted = parsed + chrono::Duration::seconds(seconds);
    Some(shifted.format("%Y-%m-%dT%H:%M:%SZ").to_string())
}

/// True when a lease expiry is at or before `now`. Unparseable values
/// fail closed as expired.
pub fn lease_expired(expires: &str, now: &str) -> bool {
    if add_seconds(expires, 0).is_none() || add_seconds(now, 0).is_none() {
        return true;
    }
    expires <= now
}

/// Maps arbitrary worker error text to the sanitized audit allowlist.
pub fn sanitized_error_code(code: &str) -> &'static str {
    match code {
        "unavailable" => "unavailable",
        "timeout" => "timeout",
        "ineligible" => "ineligible",
        "invalid_response" => "invalid_response",
        "dimensions_mismatch" => "dimensions_mismatch",
        "invalid_input" => "invalid_input",
        "invalid_configuration" => "invalid_configuration",
        "index_unavailable" => "index_unavailable",
        "stale" => "stale",
        _ => "internal",
    }
}

// -- overlay ---------------------------------------------------------------------

/// The trusted ledger DDL. Version is carried by the control row.
pub(super) const SCHEMA: &str = "
CREATE TABLE personal_index_control(
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    revoked INTEGER NOT NULL CHECK(revoked IN (0,1)),
    generation INTEGER NOT NULL CHECK(generation>=1),
    updated_at TEXT NOT NULL
) STRICT;
CREATE TABLE personal_index_jobs(
    job_key TEXT PRIMARY KEY,
    memory TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK(revision>0),
    content_hash TEXT NOT NULL,
    space_key TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('embed','purge')),
    state TEXT NOT NULL CHECK(state IN ('pending','running','succeeded','failed_retryable','dead_letter','superseded','purged')),
    attempts INTEGER NOT NULL DEFAULT 0 CHECK(attempts>=0),
    lease_id TEXT,
    lease_expires_at TEXT,
    next_attempt_at TEXT NOT NULL,
    last_error_code TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
) STRICT;
CREATE INDEX personal_index_jobs_claim
    ON personal_index_jobs(state, space_key, next_attempt_at);
CREATE TABLE personal_index_audit(
    audit_id TEXT PRIMARY KEY,
    occurred_at TEXT NOT NULL,
    event TEXT NOT NULL CHECK(event IN ('scheduled','claimed','succeeded','retry','dead_letter','superseded','purged','revoked','reenabled','reconcile_enqueued')),
    memory TEXT,
    job_key TEXT,
    attempts INTEGER,
    detail TEXT
) STRICT;
";

/// Overlay state observed at one instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Overlay {
    Absent,
    Invalid,
    Ready,
}

fn overlay(db: &Connection) -> Overlay {
    let present: i64 = match db.query_row(
        "SELECT COUNT(*) FROM sqlite_master \
         WHERE name IN ('personal_index_control','personal_index_jobs','personal_index_audit')",
        [],
        |row| row.get(0),
    ) {
        Ok(value) => value,
        Err(_) => return Overlay::Invalid,
    };
    if present == 0 {
        return Overlay::Absent;
    }
    if present != 3 {
        return Overlay::Invalid;
    }
    let sane: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM personal_index_control \
             WHERE singleton=1 AND generation>=1 AND revoked IN (0,1))",
            [],
            |row| row.get(0),
        )
        .unwrap_or(false);
    if sane {
        Overlay::Ready
    } else {
        Overlay::Invalid
    }
}

fn install(db: &Connection) -> Result<()> {
    match overlay(db) {
        Overlay::Ready => Ok(()),
        Overlay::Absent => {
            db.execute_batch(SCHEMA)?;
            db.execute(
                "INSERT INTO personal_index_control(singleton,revoked,generation,updated_at) \
                 VALUES(1,0,1,?1)",
                [now_rfc3339()],
            )?;
            Ok(())
        }
        Overlay::Invalid => {
            db.execute_batch(
                "DROP TABLE IF EXISTS personal_index_jobs;
                 DROP TABLE IF EXISTS personal_index_audit;
                 DROP TABLE IF EXISTS personal_index_control;",
            )?;
            install(db)
        }
    }
}

/// Reads the control row. `None` when the overlay is absent or unusable.
fn read_control(db: &Connection) -> Option<(bool, i64)> {
    if overlay(db) != Overlay::Ready {
        return None;
    }
    db.query_row(
        "SELECT revoked, generation FROM personal_index_control WHERE singleton=1",
        [],
        |row| {
            let revoked: i64 = row.get(0)?;
            let generation: i64 = row.get(1)?;
            Ok((revoked != 0, generation))
        },
    )
    .ok()
}

/// Principal gate (IDX-01). An absent overlay reads as generation 1,
/// not revoked. Returns the effective control row.
fn gate(db: &Connection, principal: &IndexingPrincipal) -> Result<(bool, i64)> {
    let (revoked, generation) = read_control(db).unwrap_or((false, 1));
    if revoked {
        return Err(IndexingError::Revoked);
    }
    if generation != principal.generation() {
        return Err(IndexingError::StaleGeneration);
    }
    Ok((revoked, generation))
}

/// Inserts one sanitized audit event. Memory id and counts only; never
/// content, paths or error text beyond the allowlisted detail code.
#[allow(clippy::too_many_arguments)]
fn audit(
    db: &Connection,
    event: &str,
    memory: Option<&str>,
    job_key: Option<&str>,
    attempts: Option<i64>,
    detail: Option<&str>,
) -> Result<()> {
    db.execute(
        "INSERT INTO personal_index_audit(audit_id,occurred_at,event,memory,job_key,attempts,detail) \
         VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![new_uuid7(), now_rfc3339(), event, memory, job_key, attempts, detail],
    )?;
    Ok(())
}

/// Job counts for status surfaces. `None` when the overlay is not ready.
pub(super) fn job_counts(db: &Connection) -> Option<VectorJobCounts> {
    if overlay(db) != Overlay::Ready {
        return None;
    }
    let mut counts = VectorJobCounts::default();
    let mut statement = db
        .prepare("SELECT state, COUNT(*) FROM personal_index_jobs GROUP BY state")
        .ok()?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .ok()?;
    for row in rows.flatten() {
        let n = row.1.max(0) as usize;
        match row.0.as_str() {
            "pending" => counts.pending = n,
            "running" => counts.running = n,
            "succeeded" => counts.succeeded = n,
            "failed_retryable" => counts.failed_retryable = n,
            "dead_letter" => counts.dead_letter = n,
            "superseded" => counts.superseded = n,
            "purged" => counts.purged = n,
            _ => {}
        }
    }
    Some(counts)
}

/// Current-head semantic readiness for one space (MA-MVP-A-R1).
///
/// `active_heads` counts memories whose head revision (MAX(revision)
/// per memory) is active, using the same active predicate the FTS
/// candidate query applies to the indexed head row
/// (`lifecycle = 'active'`, here on the canonical `personal_revisions`
/// row the overlay row is derived from). `ready_heads` counts those
/// active heads whose current job, the `personal_index_jobs` row
/// matching memory, head revision, head content hash, space and the
/// embed kind, is in state `succeeded`. Older-revision succeeded jobs
/// are historical rows and never count, so an edit cycle converges to
/// `ready_heads == active_heads` instead of staying degraded forever,
/// and a failed, dead or not-yet-run current head is not ready.
///
/// Counts only, like `Status`: the `run` principal checks apply and
/// no durable control gate, so owner reads keep working while
/// indexing writes are revoked. A missing personal schema reads as
/// zero heads; a missing job overlay means no head can be ready.
fn semantic_readiness(db: &Connection, space_key: &str) -> Result<IndexingResponse> {
    if !personal_schema(db)? {
        return Ok(IndexingResponse::SemanticReadiness {
            active_heads: 0,
            ready_heads: 0,
        });
    }
    const ACTIVE_HEADS: &str = "SELECT COUNT(*) FROM personal_revisions r \
         WHERE r.lifecycle='active' \
           AND r.revision=(SELECT MAX(m.revision) FROM personal_revisions m \
                            WHERE m.memory=r.memory)";
    if overlay(db) != Overlay::Ready {
        let active: i64 = db.query_row(ACTIVE_HEADS, [], |row| row.get(0))?;
        return Ok(IndexingResponse::SemanticReadiness {
            active_heads: active.max(0) as usize,
            ready_heads: 0,
        });
    }
    let (active, ready): (i64, i64) = db.query_row(
        "SELECT \
         (SELECT COUNT(*) FROM personal_revisions r \
           WHERE r.lifecycle='active' \
             AND r.revision=(SELECT MAX(m.revision) FROM personal_revisions m \
                              WHERE m.memory=r.memory)), \
         (SELECT COUNT(*) FROM personal_revisions r \
           WHERE r.lifecycle='active' \
             AND r.revision=(SELECT MAX(m.revision) FROM personal_revisions m \
                              WHERE m.memory=r.memory) \
             AND EXISTS (SELECT 1 FROM personal_index_jobs j \
                          WHERE j.memory=r.memory AND j.revision=r.revision \
                            AND j.content_hash=r.content_hash \
                            AND j.space_key=?1 AND j.kind='embed' \
                            AND j.state='succeeded'))",
        [space_key],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(IndexingResponse::SemanticReadiness {
        active_heads: active.max(0) as usize,
        ready_heads: ready.max(0) as usize,
    })
}

/// Job keys behind `ready_heads`, under the same active-head predicate.
fn ready_vector_ids(db: &Connection, space_key: &str) -> Result<IndexingResponse> {
    if !personal_schema(db)? || overlay(db) != Overlay::Ready {
        return Ok(IndexingResponse::ReadyVectorIds(Vec::new()));
    }
    let mut statement = db.prepare(
        "SELECT j.job_key FROM personal_revisions r \
         JOIN personal_index_jobs j ON j.memory=r.memory AND j.revision=r.revision \
          AND j.content_hash=r.content_hash \
         WHERE r.lifecycle='active' \
           AND r.revision=(SELECT MAX(m.revision) FROM personal_revisions m \
                            WHERE m.memory=r.memory) \
           AND j.space_key=?1 AND j.kind='embed' AND j.state='succeeded'",
    )?;
    let ids = statement
        .query_map([space_key], |row| row.get(0))?
        .collect::<std::result::Result<Vec<String>, _>>()?;
    Ok(IndexingResponse::ReadyVectorIds(ids))
}

// -- scheduling (IDX-03/06) --------------------------------------------------------

/// Supersedes every non-terminal job of one memory other than `keep_key`.
fn supersede_others(db: &Connection, memory: &str, keep_key: &str, now: &str) -> Result<usize> {
    let mut statement = db.prepare(
        "SELECT job_key, attempts FROM personal_index_jobs \
         WHERE memory=?1 AND job_key<>?2 \
           AND state IN ('pending','running','failed_retryable')",
    )?;
    let stale: Vec<(String, i64)> = statement
        .query_map(params![memory, keep_key], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    drop(statement);
    for (job_key, attempts) in &stale {
        db.execute(
            "UPDATE personal_index_jobs \
             SET state='superseded', lease_id=NULL, lease_expires_at=NULL, updated_at=?1 \
             WHERE job_key=?2",
            params![now, job_key],
        )?;
        audit(
            db,
            "superseded",
            Some(memory),
            Some(job_key),
            Some(*attempts),
            None,
        )?;
    }
    Ok(stale.len())
}

/// Inserts or revives one job. A succeeded or purged row is left as the
/// historical record; dead-letter and superseded rows revive to pending
/// with a fresh attempt budget (reconcile and republication paths).
/// Returns the job key plus whether the row actually changed (inserted
/// or revive-updated), from the statement's rows-affected count. A
/// blocked revive (conflict target excluded by the terminal-state
/// WHERE) changes nothing and reports `false`, so callers must not
/// audit a scheduling event for it (C7).
#[allow(clippy::too_many_arguments)]
fn upsert_job(
    db: &Connection,
    kind: IndexJobKind,
    identity: &EmbeddingIdentity,
    memory: &str,
    revision: i64,
    content_hash: &str,
    now: &str,
) -> Result<(String, bool)> {
    let space_key = identity.space_key();
    let job_key = identity.vector_id(memory, revision, content_hash);
    // A purge of the same revision in the same space would collide with
    // the embed key; archive always publishes a newer revision, and the
    // kind column records which lifecycle scheduled the row. The INSERT
    // below only ever creates the row for its own kind.
    let _ = kind;
    let changed = db.execute(
        "INSERT INTO personal_index_jobs(job_key,memory,revision,content_hash,space_key,kind,state,attempts,lease_id,lease_expires_at,next_attempt_at,last_error_code,created_at,updated_at) \
         VALUES(?1,?2,?3,?4,?5,?6,'pending',0,NULL,NULL,?7,NULL,?7,?7) \
         ON CONFLICT(job_key) DO UPDATE SET \
           memory=excluded.memory, revision=excluded.revision, \
           content_hash=excluded.content_hash, space_key=excluded.space_key, \
           kind=excluded.kind, \
           state='pending', attempts=0, lease_id=NULL, lease_expires_at=NULL, \
           next_attempt_at=excluded.next_attempt_at, last_error_code=NULL, \
           updated_at=excluded.updated_at \
         WHERE personal_index_jobs.state IN ('dead_letter','superseded')",
        params![
            job_key,
            memory,
            revision,
            content_hash,
            space_key,
            kind.label(),
            now
        ],
    )?;
    Ok((job_key, changed > 0))
}

/// Enqueues an embed job inside the caller's transaction (normally the
/// publish settlement transaction). Older non-terminal jobs of the same
/// memory are superseded first, so a late completion of an older revision
/// can never publish over a newer one (IDX-05).
pub(super) fn enqueue_embed(
    db: &Connection,
    identity: &EmbeddingIdentity,
    memory: &str,
    revision: i64,
    content_hash: &str,
) -> Result<()> {
    install(db)?;
    let now = now_rfc3339();
    let job_key = identity.vector_id(memory, revision, content_hash);
    supersede_others(db, memory, &job_key, &now)?;
    let (created, changed) = upsert_job(
        db,
        IndexJobKind::Embed,
        identity,
        memory,
        revision,
        content_hash,
        &now,
    )?;
    if changed {
        audit(db, "scheduled", Some(memory), Some(&created), Some(0), None)?;
    }
    Ok(())
}

/// Enqueues a purge job inside the caller's transaction (archive
/// settlement). The worker deletes the vectors, then completes the purge.
pub(super) fn enqueue_purge(
    db: &Connection,
    identity: &EmbeddingIdentity,
    memory: &str,
    revision: i64,
    content_hash: &str,
) -> Result<()> {
    install(db)?;
    let now = now_rfc3339();
    let job_key = identity.vector_id(memory, revision, content_hash);
    supersede_others(db, memory, &job_key, &now)?;
    let (created, changed) = upsert_job(
        db,
        IndexJobKind::Purge,
        identity,
        memory,
        revision,
        content_hash,
        &now,
    )?;
    if changed {
        audit(
            db,
            "scheduled",
            Some(memory),
            Some(&created),
            Some(0),
            Some("purge"),
        )?;
    }
    Ok(())
}

/// Owner-session revocation (IDX-01). Bumps the generation so every
/// previously minted principal fails closed immediately.
pub(super) fn set_revoked(db: &Connection, revoked: bool) -> Result<(bool, i64)> {
    install(db)?;
    let now = now_rfc3339();
    db.execute(
        "UPDATE personal_index_control \
         SET revoked=?1, generation=generation+1, updated_at=?2 WHERE singleton=1",
        params![i64::from(revoked), now],
    )?;
    let generation: i64 = db.query_row(
        "SELECT generation FROM personal_index_control WHERE singleton=1",
        [],
        |row| row.get(0),
    )?;
    audit(
        db,
        if revoked { "revoked" } else { "reenabled" },
        None,
        None,
        None,
        None,
    )?;
    Ok((revoked, generation))
}

// -- job row access ----------------------------------------------------------------

fn row_to_job(row: &rusqlite::Row<'_>) -> rusqlite::Result<IndexJob> {
    let kind: String = row.get(5)?;
    let state: String = row.get(6)?;
    Ok(IndexJob {
        job_key: row.get(0)?,
        memory: row.get(1)?,
        revision: row.get(2)?,
        content_hash: row.get(3)?,
        space_key: row.get(4)?,
        kind: IndexJobKind::parse(&kind).ok_or(rusqlite::Error::InvalidQuery)?,
        state: IndexJobState::parse(&state).ok_or(rusqlite::Error::InvalidQuery)?,
        attempts: row.get(7)?,
        lease_id: row.get(8)?,
        lease_expires_at: row.get(9)?,
        next_attempt_at: row.get(10)?,
        last_error_code: row.get(11)?,
        created_at: row.get(12)?,
        updated_at: row.get(13)?,
    })
}

const JOB_COLUMNS: &str = "job_key,memory,revision,content_hash,space_key,kind,state,attempts,lease_id,lease_expires_at,next_attempt_at,last_error_code,created_at,updated_at";

fn load_job(db: &Connection, job_key: &str) -> Result<Option<IndexJob>> {
    if overlay(db) != Overlay::Ready {
        return Ok(None);
    }
    Ok(db
        .query_row(
            &format!("SELECT {JOB_COLUMNS} FROM personal_index_jobs WHERE job_key=?1"),
            [job_key],
            row_to_job,
        )
        .optional()?)
}

/// Verifies a leased, unexpired running job. Returns the stored row.
fn leased_job(db: &Connection, job_key: &str, lease_id: &str) -> Result<IndexJob> {
    let job = load_job(db, job_key)?.ok_or(IndexingError::NotFound)?;
    if job.state != IndexJobState::Running || job.lease_id.as_deref() != Some(lease_id) {
        return Err(IndexingError::StaleJob);
    }
    let now = now_rfc3339();
    let expires = job.lease_expires_at.as_deref().unwrap_or("");
    if lease_expired(expires, &now) {
        return Err(IndexingError::StaleJob);
    }
    Ok(job)
}

// -- command execution -------------------------------------------------------------

/// Runs one principal-authorized command on the repository worker.
///
/// The connection is opened read-write for mutating commands and
/// read-only for load and status. Canonical Markdown is only ever read,
/// through the accepted personal document loader.
pub(super) fn run(
    repo: &OpenedRepository,
    binding: &VerifiedRepositoryBinding,
    principal: &IndexingPrincipal,
    command: IndexingCommand,
) -> Result<IndexingResponse> {
    if principal.repository_id() != binding.repository_id() {
        return Err(IndexingError::Denied);
    }
    if principal.generation() < 1
        || principal.namespace().len() != 64
        || !principal
            .namespace
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(IndexingError::Denied);
    }
    let write = matches!(
        command,
        IndexingCommand::Claim { .. }
            | IndexingCommand::LoadForEmbed { .. }
            | IndexingCommand::CompleteEmbed { .. }
            | IndexingCommand::CompletePurge { .. }
            | IndexingCommand::Fail { .. }
            | IndexingCommand::Reconcile { .. }
            | IndexingCommand::RebuildMissing { .. }
            | IndexingCommand::RecoverFts { .. }
    );
    let flags = if write {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let mut db = Connection::open_with_flags(
        repo._lock.database(),
        flags | OpenFlags::SQLITE_OPEN_NOFOLLOW | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.busy_timeout(std::time::Duration::from_millis(250))?;
    db.execute_batch(
        "PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;",
    )?;
    match command {
        IndexingCommand::ReadControl => {
            let (revoked, generation) = read_control(&db).unwrap_or((false, 1));
            Ok(IndexingResponse::Control {
                revoked,
                generation,
            })
        }
        IndexingCommand::Status => {
            let (revoked, generation) = read_control(&db).unwrap_or((false, 1));
            // Status stays available while revoked so an owner can see why
            // work stopped; it exposes counts only.
            Ok(IndexingResponse::Status(IndexingStatus {
                installed: overlay(&db) == Overlay::Ready,
                revoked,
                generation,
                counts: job_counts(&db).unwrap_or_default(),
            }))
        }
        IndexingCommand::Claim {
            space_key,
            limit,
            lease_seconds,
        } => claim(&mut db, principal, &space_key, limit, lease_seconds),
        IndexingCommand::LoadForEmbed { job_key, lease_id } => {
            load_for_embed(repo, binding, &mut db, principal, &job_key, &lease_id)
        }
        IndexingCommand::CompleteEmbed {
            job_key,
            lease_id,
            space_key,
        } => complete(
            repo,
            binding,
            &mut db,
            principal,
            &job_key,
            &lease_id,
            &space_key,
            IndexJobKind::Embed,
        ),
        IndexingCommand::CompletePurge {
            job_key,
            lease_id,
            space_key,
        } => complete(
            repo,
            binding,
            &mut db,
            principal,
            &job_key,
            &lease_id,
            &space_key,
            IndexJobKind::Purge,
        ),
        IndexingCommand::Fail {
            job_key,
            lease_id,
            error_code,
        } => fail(&mut db, principal, &job_key, &lease_id, &error_code),
        IndexingCommand::Reconcile { identity } => {
            reconcile(repo, binding, &mut db, principal, &identity)
        }
        IndexingCommand::RebuildMissing { identity } => {
            rebuild_missing(&mut db, principal, &identity)
        }
        IndexingCommand::SemanticReadiness { space_key } => semantic_readiness(&db, &space_key),
        IndexingCommand::ReadyVectorIds { space_key } => ready_vector_ids(&db, &space_key),
        IndexingCommand::RecoverFts { max_documents } => {
            gate(&db, principal)?;
            let report = super::search::recover_bounded(repo, binding, &mut db, max_documents)
                .map_err(|_| IndexingError::Unavailable)?;
            Ok(IndexingResponse::FtsRecovered(report))
        }
    }
}

fn claim(
    db: &mut Connection,
    principal: &IndexingPrincipal,
    space_key: &str,
    limit: usize,
    lease_seconds: i64,
) -> Result<IndexingResponse> {
    if space_key.is_empty() || space_key.len() > 128 {
        return Err(IndexingError::Invalid);
    }
    let limit = limit.clamp(1, MAX_CLAIM_BATCH);
    let lease_seconds = if lease_seconds == 0 {
        DEFAULT_LEASE_SECONDS
    } else {
        lease_seconds.clamp(1, MAX_LEASE_SECONDS)
    };
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    install(&tx)?;
    gate(&tx, principal)?;
    let now = now_rfc3339();
    let expires = add_seconds(&now, lease_seconds).ok_or(IndexingError::Unavailable)?;
    // Expired leases at the attempt cap dead-letter instead of looping
    // reclaim forever on the crash path (IDX-02); the rest return to
    // pending with their attempts still charged.
    {
        let mut statement = tx.prepare(
            "SELECT job_key, memory, attempts FROM personal_index_jobs \
             WHERE state='running' AND lease_expires_at<=?1 AND attempts>=?2",
        )?;
        let exhausted: Vec<(String, String, i64)> = statement
            .query_map(params![now, MAX_ATTEMPTS], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        drop(statement);
        for (job_key, memory, attempts) in &exhausted {
            tx.execute(
                "UPDATE personal_index_jobs \
                 SET state='dead_letter', lease_id=NULL, lease_expires_at=NULL, updated_at=?1 \
                 WHERE job_key=?2",
                params![now, job_key],
            )?;
            audit(
                &tx,
                "dead_letter",
                Some(memory),
                Some(job_key),
                Some(*attempts),
                None,
            )?;
        }
    }
    tx.execute(
        "UPDATE personal_index_jobs \
         SET state='pending', lease_id=NULL, lease_expires_at=NULL, updated_at=?1 \
         WHERE state='running' AND lease_expires_at<=?1 AND attempts<?2",
        params![now, MAX_ATTEMPTS],
    )?;
    let mut statement = tx.prepare(&format!(
        "SELECT {JOB_COLUMNS} FROM personal_index_jobs \
             WHERE space_key=?1 AND state IN ('pending','failed_retryable') \
               AND next_attempt_at<=?2 \
             ORDER BY created_at ASC, job_key ASC LIMIT ?3"
    ))?;
    let due: Vec<IndexJob> = statement
        .query_map(params![space_key, now, limit as i64], row_to_job)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    drop(statement);
    let mut claimed = Vec::with_capacity(due.len());
    for job in &due {
        if job.attempts >= MAX_ATTEMPTS {
            tx.execute(
                "UPDATE personal_index_jobs \
                 SET state='dead_letter', lease_id=NULL, lease_expires_at=NULL, updated_at=?1 \
                 WHERE job_key=?2",
                params![now, job.job_key],
            )?;
            audit(
                &tx,
                "dead_letter",
                Some(&job.memory),
                Some(&job.job_key),
                Some(job.attempts),
                None,
            )?;
            continue;
        }
        let lease_id = new_uuid7();
        let attempts = job.attempts + 1;
        tx.execute(
            "UPDATE personal_index_jobs \
             SET state='running', attempts=?1, lease_id=?2, lease_expires_at=?3, updated_at=?4 \
             WHERE job_key=?5 AND state IN ('pending','failed_retryable')",
            params![attempts, lease_id, expires, now, job.job_key],
        )?;
        audit(
            &tx,
            "claimed",
            Some(&job.memory),
            Some(&job.job_key),
            Some(attempts),
            None,
        )?;
        claimed.push(IndexJob {
            state: IndexJobState::Running,
            attempts,
            lease_id: Some(lease_id),
            lease_expires_at: Some(expires.clone()),
            ..job.clone()
        });
    }
    tx.commit()?;
    Ok(IndexingResponse::Claimed(claimed))
}

/// Composes the bounded embedding input from a verified document:
/// title, summary and body, truncated at a char boundary.
fn embed_text(document: &personal::Document) -> String {
    let base = &document.metadata.base;
    let mut text = format!("{}\n{}\n{}", base.title, base.summary, document.content);
    if text.chars().count() > MAX_EMBED_CHARS {
        text = text.chars().take(MAX_EMBED_CHARS).collect();
    }
    text
}

/// Returns the current head revision of `memory` in `personal_revisions`,
/// or `None` when the personal schema or memory does not exist.
fn head_revision(db: &Connection, memory: &str) -> Result<Option<i64>> {
    if !personal_schema(db)? {
        return Ok(None);
    }
    Ok(db.query_row(
        "SELECT MAX(revision) FROM personal_revisions WHERE memory=?1",
        params![memory],
        |row| row.get::<_, Option<i64>>(0),
    )?)
}

/// Transitions an active running job to `superseded` and clears its lease
/// so stale work never remains stuck running until lease expiry.
fn supersede_running_job(tx: &Connection, job: &IndexJob, now: &str) -> Result<()> {
    tx.execute(
        "UPDATE personal_index_jobs \
         SET state='superseded', lease_id=NULL, lease_expires_at=NULL, updated_at=?1 \
         WHERE job_key=?2 AND state='running'",
        params![now, job.job_key],
    )?;
    audit(
        tx,
        "superseded",
        Some(&job.memory),
        Some(&job.job_key),
        Some(job.attempts),
        Some("stale"),
    )?;
    Ok(())
}

fn load_for_embed(
    repo: &OpenedRepository,
    binding: &VerifiedRepositoryBinding,
    db: &mut Connection,
    principal: &IndexingPrincipal,
    job_key: &str,
    lease_id: &str,
) -> Result<IndexingResponse> {
    gate(db, principal)?;
    let job = leased_job(db, job_key, lease_id)?;
    if job.kind != IndexJobKind::Embed {
        return Err(IndexingError::Invalid);
    }
    // Verify the job still targets the current head revision before any
    // inference runs. Stale running jobs transition immediately to
    // `superseded` with cleared lease fields instead of lingering running.
    if head_revision(db, &job.memory)? != Some(job.revision) {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        install(&tx)?;
        gate(&tx, principal)?;
        let current = leased_job(&tx, job_key, lease_id)?;
        if head_revision(&tx, &current.memory)? != Some(current.revision) {
            supersede_running_job(&tx, &current, &now_rfc3339())?;
            tx.commit()?;
            return Err(IndexingError::StaleJob);
        }
        tx.commit()?;
    }
    // Canonical revalidation before any inference (IDX-06). The loader
    // rechecks binding, ownership, workspace, lifecycle, committed
    // settlement and exact document integrity; a document that fails
    // never reaches the embedding client.
    let document = personal::load_document(repo, binding, db, &job.memory, Some(job.revision))?;
    let base = &document.metadata.base;
    if base.lifecycle != crate::Lifecycle::Active
        || base.revision != job.revision
        || base.content_hash != job.content_hash
        || document.hash() != job.content_hash
    {
        return Err(IndexingError::Ineligible);
    }
    Ok(IndexingResponse::Loaded {
        text: embed_text(&document),
    })
}

fn complete(
    repo: &OpenedRepository,
    binding: &VerifiedRepositoryBinding,
    db: &mut Connection,
    principal: &IndexingPrincipal,
    job_key: &str,
    lease_id: &str,
    space_key: &str,
    kind: IndexJobKind,
) -> Result<IndexingResponse> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    install(&tx)?;
    gate(&tx, principal)?;
    // Duplicate completion converges ONLY for the completing lease when the
    // job still matches space_key and the current head revision (IDX-04).
    // A late or replayed completion for a superseded historical revision
    // must never return Ok(Done).
    if let Some(existing) = load_job(&tx, job_key)? {
        let terminal = match kind {
            IndexJobKind::Embed => existing.state == IndexJobState::Succeeded,
            IndexJobKind::Purge => existing.state == IndexJobState::Purged,
        };
        if terminal
            && existing.kind == kind
            && existing.space_key == space_key
            && existing.lease_id.as_deref() == Some(lease_id)
            && head_revision(&tx, &existing.memory)? == Some(existing.revision)
        {
            return Ok(IndexingResponse::Done);
        }
    }
    let job = leased_job(&tx, job_key, lease_id)?;
    if job.kind != kind {
        return Err(IndexingError::Invalid);
    }
    if job.space_key != space_key {
        return Err(IndexingError::StaleJob);
    }
    // The job must still address the memory head. A newer revision makes
    // this completion stale even when the older document still loads;
    // transition the running row to `superseded` immediately so it never
    // lingers running until lease expiry.
    if head_revision(&tx, &job.memory)? != Some(job.revision) {
        supersede_running_job(&tx, &job, &now_rfc3339())?;
        tx.commit()?;
        return Err(IndexingError::StaleJob);
    }
    // Revalidate against canonical state inside the completion
    // transaction. A newer revision supersedes this job at enqueue time,
    // so a still-running job here is current unless the document changed
    // underneath it.
    let document = personal::load_document(repo, binding, &tx, &job.memory, Some(job.revision))?;
    let base = &document.metadata.base;
    let expected = match kind {
        IndexJobKind::Embed => crate::Lifecycle::Active,
        IndexJobKind::Purge => crate::Lifecycle::Archived,
    };
    if base.lifecycle != expected
        || base.revision != job.revision
        || base.content_hash != job.content_hash
        || document.hash() != job.content_hash
    {
        return Err(IndexingError::Ineligible);
    }
    let (state, event) = match kind {
        IndexJobKind::Embed => (IndexJobState::Succeeded, "succeeded"),
        IndexJobKind::Purge => (IndexJobState::Purged, "purged"),
    };
    tx.execute(
        "UPDATE personal_index_jobs SET state=?1, updated_at=?2 WHERE job_key=?3",
        params![state.label(), now_rfc3339(), job.job_key],
    )?;
    audit(
        &tx,
        event,
        Some(&job.memory),
        Some(&job.job_key),
        Some(job.attempts),
        None,
    )?;
    tx.commit()?;
    Ok(IndexingResponse::Done)
}

fn fail(
    db: &mut Connection,
    principal: &IndexingPrincipal,
    job_key: &str,
    lease_id: &str,
    error_code: &str,
) -> Result<IndexingResponse> {
    let code = sanitized_error_code(error_code);
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    install(&tx)?;
    gate(&tx, principal)?;
    let job = leased_job(&tx, job_key, lease_id)?;
    let now = now_rfc3339();
    if code == "ineligible" && job.kind == IndexJobKind::Embed {
        // The document cannot be indexed in its current state. Supersede
        // rather than retry; reconcile revives the job if the canonical
        // document becomes eligible again.
        tx.execute(
            "UPDATE personal_index_jobs \
             SET state='superseded', lease_id=NULL, lease_expires_at=NULL, \
                 last_error_code=?1, updated_at=?2 WHERE job_key=?3",
            params![code, now, job.job_key],
        )?;
        audit(
            &tx,
            "superseded",
            Some(&job.memory),
            Some(&job.job_key),
            Some(job.attempts),
            Some(code),
        )?;
        tx.commit()?;
        return Ok(IndexingResponse::Done);
    }
    let next_state = retry_state(job.attempts);
    let next_attempt_at = if next_state == IndexJobState::DeadLetter {
        now.clone()
    } else {
        add_seconds(&now, backoff_seconds(job.attempts)).ok_or(IndexingError::Unavailable)?
    };
    tx.execute(
        "UPDATE personal_index_jobs \
         SET state=?1, lease_id=NULL, lease_expires_at=NULL, next_attempt_at=?2, \
             last_error_code=?3, updated_at=?4 WHERE job_key=?5",
        params![next_state.label(), next_attempt_at, code, now, job.job_key],
    )?;
    let event = if next_state == IndexJobState::DeadLetter {
        "dead_letter"
    } else {
        "retry"
    };
    audit(
        &tx,
        event,
        Some(&job.memory),
        Some(&job.job_key),
        Some(job.attempts),
        Some(code),
    )?;
    tx.commit()?;
    Ok(IndexingResponse::Done)
}

// -- reconcile (IDX-03/07) ---------------------------------------------------------

fn personal_schema(db: &Connection) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='personal_revisions')",
        [],
        |row| row.get(0),
    )?)
}

/// One bounded page of memory heads (memory, head revision), memory ASC.
fn heads_page(db: &Connection, offset: i64, limit: i64) -> Result<Vec<(String, i64)>> {
    if !personal_schema(db)? {
        return Ok(Vec::new());
    }
    let mut statement = db.prepare(
        "SELECT memory, MAX(revision) FROM personal_revisions \
         GROUP BY memory ORDER BY memory LIMIT ?1 OFFSET ?2",
    )?;
    let rows = statement.query_map(params![limit, offset], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let mut page = Vec::new();
    for row in rows {
        page.push(row?);
    }
    Ok(page)
}

fn heads(db: &Connection) -> Result<Vec<(String, i64)>> {
    // Paginate over every memory in bounded pages. A single page cap
    // would make the orphan sweep supersede legitimate jobs whose
    // memories sort past the first page (IDX-07).
    let mut result = Vec::new();
    let mut offset: i64 = 0;
    loop {
        let page = heads_page(db, offset, MAX_RECONCILE_SCAN as i64)?;
        let page_len = page.len();
        result.extend(page);
        if page_len < MAX_RECONCILE_SCAN {
            break;
        }
        offset += page_len as i64;
    }
    Ok(result)
}

/// Owner-session reconcile (explicit rebuild path, IDX-07). The live-owner
/// fence in `personal::run` already authorized this caller, so no
/// principal gate applies; the durable control row still governs the
/// background principal afterwards.
pub(super) fn reconcile_owner(
    repo: &OpenedRepository,
    binding: &VerifiedRepositoryBinding,
    db: &mut Connection,
    identity: &EmbeddingIdentity,
) -> Result<ReconcileReport> {
    match reconcile_inner(repo, binding, db, None, identity)? {
        IndexingResponse::Reconciled(report) => Ok(report),
        _ => Err(IndexingError::Unavailable),
    }
}

fn reconcile(
    repo: &OpenedRepository,
    binding: &VerifiedRepositoryBinding,
    db: &mut Connection,
    principal: &IndexingPrincipal,
    identity: &EmbeddingIdentity,
) -> Result<IndexingResponse> {
    reconcile_inner(repo, binding, db, Some(principal), identity)
}

/// Bounded reconcile (R1-04): heads are scanned, verified and
/// enqueued one page of `MAX_RECONCILE_SCAN` at a time, with one
/// immediate transaction per page, instead of materializing every
/// head and the full wanted set in memory. Wanted job keys accumulate
/// in a connection-local TEMP table for the final orphan sweep.
///
/// Idempotent and cancellation-safe: per-page commits persist
/// progress, a crash leaves only the connection-local TEMP table
/// (it dies with the connection), and a rerun converges because the
/// enqueue-if-needed check reads current job states.
fn reconcile_inner(
    repo: &OpenedRepository,
    binding: &VerifiedRepositoryBinding,
    db: &mut Connection,
    principal: Option<&IndexingPrincipal>,
    identity: &EmbeddingIdentity,
) -> Result<IndexingResponse> {
    // Canonical verification happens before each page's write
    // transaction so transactions stay short and never hold the
    // Markdown read.
    install_on(db, principal)?;
    db.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS ma_reconcile_wanted(job_key TEXT PRIMARY KEY); \
         DELETE FROM ma_reconcile_wanted;",
    )?;
    let mut scanned = 0usize;
    let mut invalid = 0usize;
    let mut enqueued = 0usize;
    let mut offset: i64 = 0;
    loop {
        let page = heads_page(db, offset, MAX_RECONCILE_SCAN as i64)?;
        if page.is_empty() {
            break;
        }
        let page_len = page.len();
        scanned += page_len;
        // Verify this page's documents outside any write transaction.
        let mut wanted_page: Vec<(String, String, i64, String, IndexJobKind)> = Vec::new();
        for (memory, revision) in &page {
            let document = match personal::load_document(repo, binding, db, memory, Some(*revision))
            {
                Ok(document) => document,
                Err(_) => {
                    invalid += 1;
                    continue;
                }
            };
            let base = &document.metadata.base;
            if document.hash() != base.content_hash {
                invalid += 1;
                continue;
            }
            let kind = match base.lifecycle {
                crate::Lifecycle::Active => IndexJobKind::Embed,
                crate::Lifecycle::Archived => IndexJobKind::Purge,
                _ => continue,
            };
            let job_key = identity.vector_id(memory, *revision, &base.content_hash);
            wanted_page.push((
                job_key,
                memory.clone(),
                *revision,
                base.content_hash.clone(),
                kind,
            ));
        }
        // One immediate transaction per page: install+gate, record the
        // page's wanted keys, enqueue whatever the ledger still needs.
        {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            install(&tx)?;
            if let Some(principal) = principal {
                gate(&tx, principal)?;
            }
            for (job_key, memory, revision, hash, kind) in &wanted_page {
                tx.execute(
                    "INSERT OR IGNORE INTO ma_reconcile_wanted(job_key) VALUES(?1)",
                    params![job_key],
                )?;
                let existing = load_job(&tx, job_key)?;
                let needs = match &existing {
                    None => true,
                    Some(job) => !matches!(
                        job.state,
                        IndexJobState::Succeeded
                            | IndexJobState::Purged
                            | IndexJobState::Pending
                            | IndexJobState::Running
                            | IndexJobState::FailedRetryable
                    ),
                };
                if needs {
                    match kind {
                        IndexJobKind::Embed => {
                            enqueue_embed(&tx, identity, memory, *revision, hash)?;
                        }
                        IndexJobKind::Purge => {
                            enqueue_purge(&tx, identity, memory, *revision, hash)?;
                        }
                    }
                    enqueued += 1;
                }
            }
            tx.commit()?;
        }
        if page_len < MAX_RECONCILE_SCAN {
            break;
        }
        offset += page_len as i64;
    }

    // Final transaction: gate, orphan sweep against the TEMP wanted
    // set, audit the total, and drop the TEMP table.
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    install(&tx)?;
    if let Some(principal) = principal {
        gate(&tx, principal)?;
    }
    // Orphan sweep: non-terminal jobs no verified head wants (old spaces,
    // archived memories, vanished documents) are superseded in bounded
    // chunks of `MAX_RECONCILE_SCAN` inside this same transaction, so
    // memory stays O(page + chunk) however many orphans accumulated.
    // Each chunk re-selects against current state, and superseded rows
    // leave the non-terminal set, so every orphan is visited once.
    let mut superseded = 0usize;
    loop {
        let mut statement = tx.prepare(
            "SELECT j.job_key, j.memory, j.attempts FROM personal_index_jobs j \
             WHERE j.state IN ('pending','running','failed_retryable') \
               AND NOT EXISTS (SELECT 1 FROM ma_reconcile_wanted w \
                               WHERE w.job_key = j.job_key) \
             LIMIT ?1",
        )?;
        let open: Vec<(String, String, i64)> = statement
            .query_map(params![MAX_RECONCILE_SCAN as i64], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        drop(statement);
        if open.is_empty() {
            break;
        }
        let now = now_rfc3339();
        for (job_key, memory, attempts) in &open {
            tx.execute(
                "UPDATE personal_index_jobs \
                 SET state='superseded', lease_id=NULL, lease_expires_at=NULL, updated_at=?1 \
                 WHERE job_key=?2",
                params![now, job_key],
            )?;
            audit(
                &tx,
                "superseded",
                Some(memory),
                Some(job_key),
                Some(*attempts),
                None,
            )?;
            superseded += 1;
        }
    }
    if enqueued > 0 {
        audit(
            &tx,
            "reconcile_enqueued",
            None,
            None,
            None,
            Some(&format!("enqueued={enqueued}")),
        )?;
    }
    tx.execute_batch("DROP TABLE IF EXISTS ma_reconcile_wanted;")?;
    tx.commit()?;
    Ok(IndexingResponse::Reconciled(ReconcileReport {
        scanned,
        enqueued,
        superseded,
        invalid,
        reset: 0,
    }))
}

/// Flips succeeded embed jobs of one space back to pending (IDX-07).
/// Reconcile alone treats `Succeeded` as satisfied, so a dropped
/// LanceDB would never be rebuilt; this command is the explicit reset.
/// Idempotent: a second call resets nothing. The reset count is audited
/// in the detail field of a `reconcile_enqueued` event, reusing an
/// existing audit event so older overlays accept it.
fn rebuild_missing(
    db: &mut Connection,
    principal: &IndexingPrincipal,
    identity: &EmbeddingIdentity,
) -> Result<IndexingResponse> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    install(&tx)?;
    gate(&tx, principal)?;
    if !personal_schema(&tx)? {
        tx.commit()?;
        return Ok(IndexingResponse::Reconciled(ReconcileReport::default()));
    }
    let now = now_rfc3339();
    // Reset ONLY active head revisions (MAX(revision) per memory where
    // lifecycle='active'), never reviving superseded historical revisions.
    let reset = tx.execute(
        "UPDATE personal_index_jobs \
         SET state='pending', attempts=0, lease_id=NULL, lease_expires_at=NULL, \
             next_attempt_at=?1, last_error_code=NULL, updated_at=?1 \
         WHERE space_key=?2 AND state='succeeded' AND kind='embed' \
           AND EXISTS ( \
               SELECT 1 FROM personal_revisions r \
               WHERE r.memory = personal_index_jobs.memory \
                 AND r.revision = personal_index_jobs.revision \
                 AND r.content_hash = personal_index_jobs.content_hash \
                 AND r.lifecycle = 'active' \
                 AND r.revision = ( \
                     SELECT MAX(m.revision) FROM personal_revisions m \
                     WHERE m.memory = r.memory \
                 ) \
           )",
        params![now, identity.space_key()],
    )?;
    if reset > 0 {
        audit(
            &tx,
            "reconcile_enqueued",
            None,
            None,
            None,
            Some(&format!("reset={reset}")),
        )?;
    }
    tx.commit()?;
    Ok(IndexingResponse::Reconciled(ReconcileReport {
        scanned: reset,
        enqueued: 0,
        superseded: 0,
        invalid: 0,
        reset,
    }))
}

/// Installs the overlay on a write connection and applies the principal
/// gate when one is present, for callers that verify canonical documents
/// before transacting.
fn install_on(db: &mut Connection, principal: Option<&IndexingPrincipal>) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    install(&tx)?;
    if let Some(principal) = principal {
        gate(&tx, principal)?;
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
#[path = "indexing_tests.rs"]
mod tests;
