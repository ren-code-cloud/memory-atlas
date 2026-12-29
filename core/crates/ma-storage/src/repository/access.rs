//! Isolated authenticated personal repository inspection (MA-IMP-05A-2C-1).
//!
//! One deployment-bound service resolves a presented session through the
//! accepted `ma-identity` authority, inspects only an active verified binding
//! through the accepted 2B opener, and returns a typed point-in-time status.
//! One FIFO per repository serializes admission through final authorization.
//! Session credentials stay in the caller. Only a one-use confirmation
//! crosses the service boundary when the worker is ready to execute.
//!
//! No credential, path, identity or driver error text is exposed. This module
//! is not wired into any production path.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use super::runtime::{
    AccessDiagnostics, Inspection, RepositoryRuntime, RepositoryRuntimeConfig,
    RepositoryRuntimeError as RuntimeError, StageTiming,
};
use ma_identity::{
    AgentPrincipal, DeploymentRoot, PasswordAuthority, PersonalRepositoryResolution,
    RepositoryAuthorizationError, SessionSecret,
};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, Weak};
use std::time::{Duration, Instant};
use tokio::runtime::Handle;
use tokio::sync::Semaphore;
use tokio::sync::{OwnedMutexGuard, OwnedSemaphorePermit};

use super::indexing::{IndexingCommand, IndexingError, IndexingPrincipal, IndexingResponse};
use super::paths::PathValidationError;
use super::RepositoryError;
#[cfg(test)]
use crate::test_support::WorkerGate;
use crate::EmbeddingIdentity;
use sha2::{Digest, Sha256};

struct Queue {
    serial: Arc<tokio::sync::Mutex<()>>,
    capacity: Arc<Semaphore>,
}

/// Aggregate stage counters behind [`AccessDiagnostics`]. Atomics only;
/// no identifiers, content, credentials or paths are ever recorded.
#[derive(Default)]
struct StageCounters {
    count: AtomicU64,
    total_micros: AtomicU64,
    max_micros: AtomicU64,
}

impl StageCounters {
    fn record(&self, duration: Duration) {
        let micros = u64::try_from(duration.as_micros()).unwrap_or(u64::MAX);
        self.count.fetch_add(1, Ordering::Relaxed);
        self.total_micros.fetch_add(micros, Ordering::Relaxed);
        self.max_micros.fetch_max(micros, Ordering::Relaxed);
    }

    fn snapshot(&self) -> StageTiming {
        StageTiming {
            count: self.count.load(Ordering::Relaxed),
            total_micros: self.total_micros.load(Ordering::Relaxed),
            max_micros: self.max_micros.load(Ordering::Relaxed),
        }
    }
}

/// Outcome slot values exchanged between `run_personal` and its wrapper so
/// a post-confirmation execution expiry is not counted as admission.
const OUTCOME_DEFAULT: u8 = 0;
const OUTCOME_EXECUTION_TIMEOUT: u8 = 1;

#[derive(Default)]
pub(super) struct DiagnosticsInner {
    resolve: StageCounters,
    serial_queue_wait: StageCounters,
    supervisor_open_wait: StageCounters,
    execution_wait: StageCounters,
    fence_check: StageCounters,
    recovery_proof: StageCounters,
    worker_publish: StageCounters,
    worker_list: StageCounters,
    worker_read: StageCounters,
    worker_search: StageCounters,
    worker_other: StageCounters,
    outcomes_success: AtomicU64,
    outcomes_admission_timeout: AtomicU64,
    outcomes_execution_timeout: AtomicU64,
    outcomes_capacity: AtomicU64,
    outcomes_denied: AtomicU64,
    outcomes_authentication_required: AtomicU64,
    outcomes_unavailable: AtomicU64,
}

impl DiagnosticsInner {
    fn snapshot(&self) -> AccessDiagnostics {
        let load = |value: &AtomicU64| value.load(Ordering::Relaxed);
        AccessDiagnostics {
            resolve: self.resolve.snapshot(),
            serial_queue_wait: self.serial_queue_wait.snapshot(),
            supervisor_open_wait: self.supervisor_open_wait.snapshot(),
            execution_wait: self.execution_wait.snapshot(),
            fence_check: self.fence_check.snapshot(),
            recovery_proof: self.recovery_proof.snapshot(),
            worker_publish: self.worker_publish.snapshot(),
            worker_list: self.worker_list.snapshot(),
            worker_read: self.worker_read.snapshot(),
            worker_search: self.worker_search.snapshot(),
            worker_other: self.worker_other.snapshot(),
            outcomes_success: load(&self.outcomes_success),
            outcomes_admission_timeout: load(&self.outcomes_admission_timeout),
            outcomes_execution_timeout: load(&self.outcomes_execution_timeout),
            outcomes_capacity: load(&self.outcomes_capacity),
            outcomes_denied: load(&self.outcomes_denied),
            outcomes_authentication_required: load(&self.outcomes_authentication_required),
            outcomes_unavailable: load(&self.outcomes_unavailable),
        }
    }

    fn record_outcome(
        &self,
        result: &Result<PersonalRepositoryStatus, RepositoryAccessError>,
        execution_timed_out: bool,
    ) {
        use RepositoryAccessError as Access;
        if execution_timed_out {
            self.outcomes_execution_timeout
                .fetch_add(1, Ordering::Relaxed);
            return;
        }
        let counter = match result {
            Ok(_) => &self.outcomes_success,
            Err(Access::RepositoryBusy) => &self.outcomes_admission_timeout,
            Err(Access::CapacityExceeded) => &self.outcomes_capacity,
            Err(Access::AccessDenied) => &self.outcomes_denied,
            Err(Access::AuthenticationRequired) => &self.outcomes_authentication_required,
            Err(_) => &self.outcomes_unavailable,
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    fn record_worker_stage(&self, stage: super::personal::WorkerStage, duration: Duration) {
        use super::personal::WorkerStage as Stage;
        match stage {
            Stage::Fence => self.fence_check.record(duration),
            Stage::Proof => self.recovery_proof.record(duration),
            Stage::Publish => self.worker_publish.record(duration),
            Stage::List => self.worker_list.record(duration),
            Stage::Read => self.worker_read.record(duration),
            Stage::Search => self.worker_search.record(duration),
            Stage::Other => self.worker_other.record(duration),
        }
    }
}

/// Held jointly by the caller and the dispatched command.
pub(super) struct Turn {
    _activity: super::runtime::ActivityGuard,
    _queue: Arc<Queue>,
    _global: OwnedSemaphorePermit,
    _local: OwnedSemaphorePermit,
    _exclusive: OwnedMutexGuard<()>,
}

/// Deployment-bound personal repository access service.
///
/// Private fields, no `Clone` of trusted resources, no factory for arbitrary
/// operations and no accessor for the authority, admission permit or any
/// repository resource.
pub struct PersonalRepositoryService {
    deployment: DeploymentRoot,
    authority: Arc<PasswordAuthority>,
    admission: Arc<Semaphore>,
    queues: Mutex<HashMap<String, Weak<Queue>>>,
    runtime: RepositoryRuntime,
    /// Admission deadline budget: resolves, serial queueing and
    /// supervisor dispatch. Excludes worker execution.
    admission_timeout: Duration,
    /// Execution deadline budget: starts at worker confirmation.
    execution_timeout: Duration,
    diagnostics: Arc<DiagnosticsInner>,
    /// Verified bindings observed during owner-session resolutions, keyed
    /// by repository id (MVP-03B). Holds association snapshots only: no
    /// session secret, no capability. A principal is minted from these
    /// snapshots after an owner inspection proves the binding again.
    bindings: Mutex<HashMap<String, CachedBinding>>,
    /// Embedding identity for publish-time scheduling. Defaults to the
    /// frozen local identity so publication always schedules durable
    /// work (IDX-03); the server composition may override it via
    /// `configure_indexing_identity`, including with `None`.
    indexing_identity: Mutex<Option<EmbeddingIdentity>>,
    /// Wakeup signal for bounded background FTS5 recovery (MA-INDEX-R1).
    fts_recovery_wake: Arc<tokio::sync::Notify>,
    /// Monotonic generation bumped on every FTS5 recovery wakeup so the
    /// background loop can distinguish genuine wake events from idle ticks.
    fts_recovery_generation: Arc<AtomicU64>,
    /// Wakeup signal for the background vector indexing worker (MA-DAILY-R1).
    indexing_wake: Arc<tokio::sync::Notify>,
    /// Repositories with bounded background FTS5 recovery actively in progress.
    fts_recovering: Mutex<HashSet<String>>,
}

/// Dispatch target for one indexing job.
enum IndexTarget {
    /// Opens through the normal binding submit path (principal minting).
    Binding(ma_identity::VerifiedRepositoryBinding),
    /// Dispatches by repository id to the already-open worker.
    Existing(String),
}

/// Exhaustive indexing-error mapping onto access errors for minting.
fn map_indexing_error(error: IndexingError) -> RepositoryAccessError {
    match error {
        IndexingError::Denied | IndexingError::Revoked | IndexingError::StaleGeneration => {
            RepositoryAccessError::AccessDenied
        }
        IndexingError::Unavailable | IndexingError::StaleJob => {
            RepositoryAccessError::ExecutionUnavailable
        }
        IndexingError::Ineligible | IndexingError::NotFound | IndexingError::Invalid => {
            RepositoryAccessError::VerificationFailed
        }
    }
}

/// One cached verified-association snapshot for principal minting.
struct CachedBinding {
    association: super::runtime::Association,
    namespace: String,
    generation: i64,
}

/// Typed availability of one personal repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PersonalRepositoryStatus {
    /// The session owner has no personal repository registry row.
    NotProvisioned,
    /// The owner's repository is still being provisioned.
    Provisioning,
    /// The owner's active repository was inspected successfully.
    Ready,
    /// The owner's repository provisioning failed.
    ProvisioningFailed,
}

/// Payload-free application failure of repository access.
///
/// Static messages only. No path, identifier, credential, driver error or
/// source chain is exposed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepositoryAccessError {
    /// The deployment configuration does not match the authority.
    ConfigurationMismatch,
    /// A valid session is required.
    AuthenticationRequired,
    /// The session or context is not authorized.
    AccessDenied,
    /// The accounts authority is unavailable.
    AuthorityUnavailable,
    /// Another writer holds the repository.
    RepositoryBusy,
    /// The repository is missing, unsafe or unreadable.
    RepositoryUnavailable,
    /// The repository failed verification.
    VerificationFailed,
    /// The global or per-repository inspection limit was reached.
    CapacityExceeded,
    /// No runtime, worker panic or runtime shutdown.
    ExecutionUnavailable,
}

impl fmt::Display for RepositoryAccessError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::ConfigurationMismatch => {
                "the deployment configuration does not match the authority"
            }
            Self::AuthenticationRequired => "a valid session is required",
            Self::AccessDenied => "repository access is denied",
            Self::AuthorityUnavailable => "the accounts authority is unavailable",
            Self::RepositoryBusy => "the repository is busy",
            Self::RepositoryUnavailable => "the repository is unavailable",
            Self::VerificationFailed => "repository verification failed",
            Self::CapacityExceeded => "repository inspection capacity is exhausted",
            Self::ExecutionUnavailable => "repository inspection execution is unavailable",
        })
    }
}

impl std::error::Error for RepositoryAccessError {}

impl PersonalRepositoryService {
    /// Constructs one service for exactly this deployment.
    ///
    /// The authority must be configured for the same complete deployment
    /// configuration, path and exact audience. Construction resolves no
    /// session, opens no accounts database and performs no repository I/O.
    pub fn new(
        deployment: DeploymentRoot,
        authority: Arc<PasswordAuthority>,
    ) -> Result<Self, RepositoryAccessError> {
        if !authority.is_configured_for(&deployment) {
            return Err(RepositoryAccessError::ConfigurationMismatch);
        }
        let config = RepositoryRuntimeConfig::mvp_defaults();
        let admission_timeout = config.admission_timeout;
        let execution_timeout = config.execution_timeout;
        let runtime = RepositoryRuntime::new(deployment.clone(), config).map_err(map_runtime)?;
        Ok(Self {
            deployment,
            authority,
            admission: Arc::new(Semaphore::new(super::runtime::GLOBAL_ADMISSION_LIMIT)),
            queues: Mutex::new(HashMap::new()),
            runtime,
            admission_timeout,
            execution_timeout,
            diagnostics: Arc::new(DiagnosticsInner::default()),
            bindings: Mutex::new(HashMap::new()),
            indexing_identity: Mutex::new(Some(EmbeddingIdentity::local_default())),
            fts_recovery_wake: Arc::new(tokio::sync::Notify::new()),
            fts_recovery_generation: Arc::new(AtomicU64::new(0)),
            indexing_wake: Arc::new(tokio::sync::Notify::new()),
            fts_recovering: Mutex::new(HashSet::new()),
        })
    }

    /// Explicit self-service setup. Existing states are inspected without
    /// adoption or repair. Once dispatched, the blocking operation may finish
    /// even if the caller disconnects. A retry can only observe that result.
    pub async fn provision_personal_repository(
        &self,
        session: &SessionSecret,
    ) -> Result<PersonalRepositoryStatus, RepositoryAccessError> {
        Handle::try_current().map_err(|_| RepositoryAccessError::ExecutionUnavailable)?;
        let permit = self
            .admission
            .clone()
            .try_acquire_owned()
            .map_err(|_| RepositoryAccessError::CapacityExceeded)?;
        let activity = self.runtime.admit("provisioning").map_err(map_runtime)?;
        let lifetime = Arc::new((permit, activity));
        if let Some(grant) = self
            .authority
            .reserve_personal_repository(session, lifetime.clone())
            .await
            .map_err(map_authorization_error)?
        {
            let deployment = self.deployment.clone();
            let charge = lifetime.clone();
            let (grant, lock, evidence) = tokio::task::spawn_blocking(move || {
                let _charge = charge;
                let (lock, evidence) = super::provisioning::prepare(&grant, &deployment)
                    .map_err(map_repository_error)?;
                Ok::<_, RepositoryAccessError>((grant, lock, evidence))
            })
            .await
            .map_err(|_| RepositoryAccessError::ExecutionUnavailable)??;
            self.authority
                .activate_personal_repository(session, grant, evidence, (lock, lifetime.clone()))
                .await
                .map_err(map_authorization_error)?;
        }
        drop(lifetime);
        self.inspect_personal_repository(session).await
    }

    /// Read aggregate gauges for this deployment without opening any repository.
    /// Intended for trusted in-process operators. No per-user or per-repository
    /// selection is supported. A full supervisor channel returns CapacityExceeded.
    /// Once shutdown finishes, the runtime returns ExecutionUnavailable.
    pub async fn metrics(&self) -> Result<super::RepositoryRuntimeSnapshot, RepositoryAccessError> {
        let mut snapshot = self.runtime.snapshot().await.map_err(map_runtime)?;
        snapshot.diagnostics = self.diagnostics.snapshot();
        Ok(snapshot)
    }

    /// Aggregate, identifier-free stage timings and outcome counts for
    /// this deployment. Never carries content, credentials or paths and
    /// cannot authorize access or reserve capacity.
    pub fn diagnostics(&self) -> AccessDiagnostics {
        self.diagnostics.snapshot()
    }

    /// Permanently stop admission and drain existing inspections. Returns
    /// true only after all workers have released their resources. False
    /// means cleanup continues beyond the shared 15-second target. Calling
    /// again observes progress without extending that target.
    pub async fn shutdown(&self) -> bool {
        self.notify_indexing();
        self.fts_recovery_wake.notify_one();
        self.runtime.shutdown().await
    }

    /// One authenticated, read-only inspection of the caller's own personal
    /// repository. `Ready` is a point-in-time result, never a capability.
    /// Requires a Tokio runtime with the time driver enabled.
    pub async fn inspect_personal_repository(
        &self,
        presented_session: &SessionSecret,
    ) -> Result<PersonalRepositoryStatus, RepositoryAccessError> {
        self.run_personal(presented_session, None).await
    }

    /// Explicit human decision flow. Reuses the inspection admission, owner
    /// confirmation and worker. A lost response can be retried by request ID.
    pub async fn approval(
        &self,
        session: &SessionSecret,
        command: Command,
    ) -> Result<Outcome, Failure> {
        let (reply, rx) = tokio::sync::oneshot::channel();
        let job = ApprovalJob::Approval {
            authority: self.authority.clone(),
            session: session.clone(),
            command,
            reply,
            diagnostics: self.diagnostics.clone(),
        };
        match self.run_personal(session, Some(Box::new(job))).await {
            Ok(PersonalRepositoryStatus::Ready) => rx.await.map_err(|_| Failure::Unavailable)?,
            Ok(_)
            | Err(
                RepositoryAccessError::AuthenticationRequired | RepositoryAccessError::AccessDenied,
            ) => Err(Failure::Unauthorized),
            Err(_) => Err(Failure::Unavailable),
        }
    }

    async fn run_personal(
        &self,
        presented_session: &SessionSecret,
        approval: Option<Box<ApprovalJob>>,
    ) -> Result<PersonalRepositoryStatus, RepositoryAccessError> {
        let outcome = AtomicU64::new(u64::from(OUTCOME_DEFAULT));
        let result = self
            .run_personal_inner(presented_session, approval, &outcome)
            .await;
        self.diagnostics.record_outcome(
            &result,
            outcome.load(Ordering::Relaxed) == u64::from(OUTCOME_EXECUTION_TIMEOUT),
        );
        result
    }

    async fn run_personal_inner(
        &self,
        presented_session: &SessionSecret,
        approval: Option<Box<ApprovalJob>>,
        outcome: &AtomicU64,
    ) -> Result<PersonalRepositoryStatus, RepositoryAccessError> {
        // A current Tokio runtime is required before any work is admitted.
        Handle::try_current().map_err(|_| RepositoryAccessError::ExecutionUnavailable)?;
        if self.runtime.is_closing() {
            return Err(RepositoryAccessError::ExecutionUnavailable);
        }
        // The admission deadline starts before the first resolve so every
        // queueing stage (resolve, serial lock, supervisor dispatch,
        // revalidation resolves) shares one bounded budget. Worker
        // execution gets its own budget at confirmation below.
        let admission_deadline = Instant::now() + self.admission_timeout;
        let resolve_started = Instant::now();
        let resolution = match tokio::time::timeout_at(
            admission_deadline.into(),
            self.resolve(presented_session),
        )
        .await
        {
            Ok(resolved) => {
                self.diagnostics.resolve.record(resolve_started.elapsed());
                resolved?
            }
            Err(_) => {
                self.diagnostics.resolve.record(resolve_started.elapsed());
                return Err(RepositoryAccessError::RepositoryBusy);
            }
        };
        if self.runtime.is_closing() {
            return Err(RepositoryAccessError::ExecutionUnavailable);
        }
        let binding = match resolution {
            PersonalRepositoryResolution::NotProvisioned => {
                return Ok(PersonalRepositoryStatus::NotProvisioned)
            }
            PersonalRepositoryResolution::Provisioning => {
                return Ok(PersonalRepositoryStatus::Provisioning)
            }
            PersonalRepositoryResolution::Failed => {
                return Ok(PersonalRepositoryStatus::ProvisioningFailed)
            }
            PersonalRepositoryResolution::Active(binding) => binding,
        };
        self.cache_binding(&binding);

        let global = self
            .admission
            .clone()
            .try_acquire_owned()
            .map_err(|_| RepositoryAccessError::CapacityExceeded)?;
        let activity = self
            .runtime
            .admit(binding.repository_id())
            .map_err(map_runtime)?;
        let queue = {
            let mut queues = self
                .queues
                .lock()
                .map_err(|_| RepositoryAccessError::ExecutionUnavailable)?;
            queues.retain(|_, q| q.strong_count() > 0);
            let slot = queues
                .entry(binding.repository_id().to_owned())
                .or_default();
            slot.upgrade().unwrap_or_else(|| {
                let queue = Arc::new(Queue {
                    serial: Arc::new(tokio::sync::Mutex::new(())),
                    capacity: Arc::new(Semaphore::new(
                        super::runtime::MVP_MAX_OPERATIONS_PER_REPOSITORY,
                    )),
                });
                *slot = Arc::downgrade(&queue);
                queue
            })
        };
        let local = queue
            .capacity
            .clone()
            .try_acquire_owned()
            .map_err(|_| RepositoryAccessError::CapacityExceeded)?;
        let queue_started = Instant::now();
        let exclusive = match tokio::time::timeout_at(
            admission_deadline.into(),
            queue.serial.clone().lock_owned(),
        )
        .await
        {
            Ok(guard) => {
                self.diagnostics
                    .serial_queue_wait
                    .record(queue_started.elapsed());
                guard
            }
            Err(_) => {
                self.diagnostics
                    .serial_queue_wait
                    .record(queue_started.elapsed());
                return Err(RepositoryAccessError::RepositoryBusy);
            }
        };
        let turn = Arc::new(Turn {
            _activity: activity,
            _queue: queue,
            _global: global,
            _local: local,
            _exclusive: exclusive,
        });
        let association = super::runtime::Association::capture(&binding);
        let (grant, granted) = tokio::sync::oneshot::channel();
        let submit_started = Instant::now();
        let operation = self.runtime.submit(
            binding,
            Some(Inspection {
                approval,
                grant: Some(grant),
                admission_deadline,
                _turn: turn.clone(),
            }),
        );
        tokio::pin!(operation);
        let confirmation = tokio::select! {
            biased;
            outcome = &mut operation => {
                outcome.map_err(map_runtime)?;
                return Err(RepositoryAccessError::RepositoryBusy);
            }
            grant = granted => match grant {
                Ok(sender) => sender,
                Err(_) => {
                    operation.await.map_err(map_runtime)?;
                    return Err(RepositoryAccessError::RepositoryBusy);
                }
            },
        };
        self.diagnostics
            .supervisor_open_wait
            .record(submit_started.elapsed());
        let resolve_started = Instant::now();
        let current = match tokio::time::timeout_at(
            admission_deadline.into(),
            self.resolve(presented_session),
        )
        .await
        {
            Ok(resolved) => {
                self.diagnostics.resolve.record(resolve_started.elapsed());
                resolved?
            }
            Err(_) => {
                self.diagnostics.resolve.record(resolve_started.elapsed());
                return Err(RepositoryAccessError::RepositoryBusy);
            }
        };
        if !matches!(current, PersonalRepositoryResolution::Active(ref b) if association.matches(b) && b.is_bound_to_deployment(self.deployment.path()))
        {
            return Err(RepositoryAccessError::AccessDenied);
        }
        // Execution starts on the worker when this confirmation lands.
        // Its deadline is the separate execution budget, never the
        // admission deadline that queueing already consumed.
        let execution_deadline = Instant::now() + self.execution_timeout;
        if Instant::now() >= admission_deadline
            || confirmation.try_send(execution_deadline).is_err()
        {
            return Err(RepositoryAccessError::RepositoryBusy);
        }
        let execution_started = Instant::now();
        match tokio::time::timeout_at(execution_deadline.into(), &mut operation).await {
            Ok(Ok(_receipt)) => {
                self.diagnostics
                    .execution_wait
                    .record(execution_started.elapsed());
            }
            Ok(Err(RuntimeError::AdmissionTimeout)) => {
                self.diagnostics
                    .execution_wait
                    .record(execution_started.elapsed());
                outcome.store(u64::from(OUTCOME_EXECUTION_TIMEOUT), Ordering::Relaxed);
                return Err(RepositoryAccessError::RepositoryBusy);
            }
            Ok(Err(error)) => {
                self.diagnostics
                    .execution_wait
                    .record(execution_started.elapsed());
                return Err(map_runtime(error));
            }
            Err(_) => {
                self.diagnostics
                    .execution_wait
                    .record(execution_started.elapsed());
                outcome.store(u64::from(OUTCOME_EXECUTION_TIMEOUT), Ordering::Relaxed);
                return Err(RepositoryAccessError::RepositoryBusy);
            }
        }

        // Final authorization while the worker's permit is still held. A
        // changed association or a transition away from active fails closed.
        // Bounded by a fresh admission budget so a wedged authority can
        // never hang the caller after execution; expiry fails closed.
        let resolve_started = Instant::now();
        let resolved = tokio::time::timeout_at(
            (Instant::now() + self.admission_timeout).into(),
            self.resolve(presented_session),
        )
        .await;
        self.diagnostics.resolve.record(resolve_started.elapsed());
        let result = match resolved {
            Err(_) => Err(RepositoryAccessError::RepositoryBusy),
            Ok(Ok(PersonalRepositoryResolution::Active(current)))
                if association.matches(&current)
                    && current.is_bound_to_deployment(self.deployment.path()) =>
            {
                Ok(PersonalRepositoryStatus::Ready)
            }
            Ok(Ok(_)) => Err(RepositoryAccessError::AccessDenied),
            Ok(Err(error)) => Err(error),
        };
        drop(turn);
        result
    }

    async fn resolve(
        &self,
        presented_session: &SessionSecret,
    ) -> Result<PersonalRepositoryResolution, RepositoryAccessError> {
        self.authority
            .resolve_personal_repository_async(
                presented_session.expose_secret(),
                self.deployment.audience(),
            )
            .await
            .map_err(map_authorization_error)
    }

    // -- MVP-03B indexing principal -------------------------------------------

    /// Derives the opaque LanceDB namespace for one repository from the
    /// deployment audience. Stable across processes for one deployment.
    fn indexing_namespace(&self, repository_id: &str) -> String {
        let mut digest = Sha256::new();
        digest.update(b"ma-index-namespace-v1");
        digest.update([0u8]);
        digest.update(self.deployment.audience().as_bytes());
        digest.update([0u8]);
        digest.update(repository_id.as_bytes());
        digest
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    /// Records one verified association snapshot. Called only with a
    /// binding the authority resolver just produced for a live session.
    fn cache_binding(&self, binding: &ma_identity::VerifiedRepositoryBinding) {
        let namespace = self.indexing_namespace(binding.repository_id());
        let Ok(mut bindings) = self.bindings.lock() else {
            return;
        };
        let is_new = !bindings.contains_key(binding.repository_id());
        let entry = bindings
            .entry(binding.repository_id().to_owned())
            .or_insert_with(|| CachedBinding {
                association: super::runtime::Association::capture(binding),
                namespace: namespace.clone(),
                generation: 1,
            });
        entry.association = super::runtime::Association::capture(binding);
        entry.namespace = namespace;
        drop(bindings);
        if is_new {
            self.notify_fts_recovery();
            self.notify_indexing();
        }
    }

    /// Returns the wakeup handle for the bounded background FTS5 recovery
    /// worker (MA-INDEX-R1).
    pub fn fts_recovery_notifier(&self) -> Arc<tokio::sync::Notify> {
        self.fts_recovery_wake.clone()
    }

    /// Signals the background FTS5 recovery worker to re-check known
    /// repositories promptly (MA-INDEX-R1). Safe and idempotent.
    pub fn notify_fts_recovery(&self) {
        self.fts_recovery_generation.fetch_add(1, Ordering::AcqRel);
        self.fts_recovery_wake.notify_one();
    }

    /// Monotonic wakeup generation for background FTS5 recovery so the
    /// recovery loop can distinguish genuine wake events from idle ticks.
    pub fn fts_recovery_generation(&self) -> u64 {
        self.fts_recovery_generation.load(Ordering::Acquire)
    }

    /// Returns the wakeup handle for the background vector indexing worker
    /// (MA-DAILY-R1).
    pub fn indexing_notifier(&self) -> Arc<tokio::sync::Notify> {
        self.indexing_wake.clone()
    }

    /// Signals the background vector indexing worker that new work may be
    /// claimable (MA-DAILY-R1). Safe and idempotent.
    pub fn notify_indexing(&self) {
        self.indexing_wake.notify_one();
    }

    /// Updates whether bounded background FTS5 recovery is currently active
    /// for one repository (MA-INDEX-R1). Counts/boolean state only.
    pub fn set_fts_recovering(&self, repository_id: &str, active: bool) {
        if let Ok(mut set) = self.fts_recovering.lock() {
            if active {
                set.insert(repository_id.to_owned());
            } else {
                set.remove(repository_id);
            }
        }
    }

    /// Whether any known repository has bounded FTS5 recovery actively in
    /// progress (MA-INDEX-R1).
    pub fn is_fts_recovering(&self) -> bool {
        self.fts_recovering
            .lock()
            .map(|set| !set.is_empty())
            .unwrap_or(false)
    }

    fn cached_principal(&self, repository_id: &str) -> Option<IndexingPrincipal> {
        let bindings = self.bindings.lock().ok()?;
        let entry = bindings.get(repository_id)?;
        Some(IndexingPrincipal::new(
            repository_id.to_owned(),
            entry.namespace.clone(),
            entry.generation,
        ))
    }

    /// Configures the embedding identity used for publish-time scheduling.
    /// Called by the server composition when local inference is configured.
    pub fn configure_indexing_identity(&self, identity: Option<EmbeddingIdentity>) {
        if let Ok(mut slot) = self.indexing_identity.lock() {
            *slot = identity;
        }
    }

    /// The configured embedding identity, if any.
    pub fn indexing_identity(&self) -> Option<EmbeddingIdentity> {
        self.indexing_identity
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
    }

    /// Mints the server-owned indexing principal for the session owner's
    /// repository (IDX-01). Resolves the session server-side, caches the
    /// verified association, then reads the durable control row through
    /// the repository worker. The returned capability carries no session
    /// secret and no approval rights.
    pub async fn indexing_principal(
        &self,
        session: &SessionSecret,
    ) -> Result<IndexingPrincipal, RepositoryAccessError> {
        Handle::try_current().map_err(|_| RepositoryAccessError::ExecutionUnavailable)?;
        let resolution = self.resolve(session).await?;
        let binding = match resolution {
            PersonalRepositoryResolution::Active(binding) => binding,
            _ => return Err(RepositoryAccessError::AccessDenied),
        };
        self.indexing_principal_for_binding(binding).await
    }

    /// Shared principal minting for an already-resolved active binding.
    /// The human session path and the agent owner path converge here.
    async fn indexing_principal_for_binding(
        &self,
        binding: ma_identity::VerifiedRepositoryBinding,
    ) -> Result<IndexingPrincipal, RepositoryAccessError> {
        if !binding.is_bound_to_deployment(self.deployment.path()) {
            return Err(RepositoryAccessError::AccessDenied);
        }
        self.cache_binding(&binding);
        let repository_id = binding.repository_id().to_owned();
        let principal = self
            .cached_principal(&repository_id)
            .ok_or(RepositoryAccessError::ExecutionUnavailable)?;
        self.run_indexing_job(
            IndexTarget::Binding(binding),
            principal.clone(),
            IndexingCommand::ReadControl,
        )
        .await
        .map_err(map_indexing_error)?;
        self.cached_principal(&repository_id)
            .ok_or(RepositoryAccessError::ExecutionUnavailable)
    }

    /// Resolves the opaque LanceDB namespace for the session owner's
    /// repository through the owner-session read path (MVP-03C).
    ///
    /// This deliberately does not consult the durable indexing control
    /// row: revocation stops indexing writes, not owner reads. An owner
    /// who revoked the indexing principal can still search semantically
    /// over whatever vectors legitimately exist; no new vector is written
    /// by this path. The namespace is derived exactly as for indexing.
    pub async fn semantic_namespace(
        &self,
        session: &SessionSecret,
    ) -> Result<String, RepositoryAccessError> {
        Handle::try_current().map_err(|_| RepositoryAccessError::ExecutionUnavailable)?;
        let resolution = self.resolve(session).await?;
        let binding = match resolution {
            PersonalRepositoryResolution::Active(binding) => binding,
            _ => return Err(RepositoryAccessError::AccessDenied),
        };
        if !binding.is_bound_to_deployment(self.deployment.path()) {
            return Err(RepositoryAccessError::AccessDenied);
        }
        self.cache_binding(&binding);
        let repository_id = binding.repository_id().to_owned();
        let namespace = self
            .bindings
            .lock()
            .ok()
            .and_then(|bindings| {
                bindings
                    .get(&repository_id)
                    .map(|entry| entry.namespace.clone())
            })
            .unwrap_or_else(|| self.indexing_namespace(&repository_id));
        Ok(namespace)
    }

    /// Session-resolved namespace plus current-head readiness for one
    /// space, for semantic reads that must tell a legitimately empty
    /// space apart from lost or unfinished indexing work
    /// (MA-MVP-A-R1). Returns `(namespace, active_heads, ready_heads)`
    /// from the `SemanticReadiness` command through the
    /// session-resolved principal; like [`Self::semantic_namespace`]
    /// this never gates owner reads on the indexing control row and
    /// exposes counts only. Heads are current canonical heads, so
    /// succeeded jobs of older revisions never inflate readiness.
    pub async fn semantic_namespace_and_readiness(
        &self,
        session: &SessionSecret,
        space_key: &str,
    ) -> Result<(String, usize, usize), RepositoryAccessError> {
        let principal = self.indexing_principal(session).await?;
        let namespace = principal.namespace().to_owned();
        match self
            .indexing(
                &principal,
                IndexingCommand::SemanticReadiness {
                    space_key: space_key.to_owned(),
                },
            )
            .await
            .map_err(map_indexing_error)?
        {
            IndexingResponse::SemanticReadiness {
                active_heads,
                ready_heads,
            } => Ok((namespace, active_heads, ready_heads)),
            _ => Err(RepositoryAccessError::ExecutionUnavailable),
        }
    }

    /// Principals for every repository whose verified association this
    /// service has observed through an owner session. The background
    /// worker polls this list; it never invents a principal itself.
    pub fn known_indexing_principals(&self) -> Vec<IndexingPrincipal> {
        let Ok(bindings) = self.bindings.lock() else {
            return Vec::new();
        };
        bindings
            .iter()
            .map(|(repository_id, entry)| {
                IndexingPrincipal::new(
                    repository_id.clone(),
                    entry.namespace.clone(),
                    entry.generation,
                )
            })
            .collect()
    }

    /// Re-reads the durable control row for one known principal and
    /// refreshes its generation. Used after revocation or reenablement.
    pub async fn refresh_indexing_principal(
        &self,
        principal: &IndexingPrincipal,
    ) -> Result<IndexingPrincipal, IndexingError> {
        self.run_indexing_job(
            IndexTarget::Existing(principal.repository_id().to_owned()),
            principal.clone(),
            IndexingCommand::ReadControl,
        )
        .await?;
        self.cached_principal(principal.repository_id())
            .ok_or(IndexingError::Denied)
    }

    /// Runs one principal-authorized indexing operation on the repository
    /// worker (IDX-01). The principal must belong to a repository this
    /// service has verified through an owner session; revocation and
    /// generation are re-verified on the worker against the durable
    /// control row before any work proceeds.
    pub async fn indexing(
        &self,
        principal: &IndexingPrincipal,
        command: IndexingCommand,
    ) -> Result<IndexingResponse, IndexingError> {
        Handle::try_current().map_err(|_| IndexingError::Unavailable)?;
        {
            let bindings = self
                .bindings
                .lock()
                .map_err(|_| IndexingError::Unavailable)?;
            let entry = bindings
                .get(principal.repository_id())
                .ok_or(IndexingError::Denied)?;
            if entry.namespace != principal.namespace() {
                return Err(IndexingError::Denied);
            }
        }
        let response = self
            .run_indexing_job(
                IndexTarget::Existing(principal.repository_id().to_owned()),
                principal.clone(),
                command,
            )
            .await;
        if matches!(
            &response,
            Ok(IndexingResponse::Reconciled(report)) if report.enqueued > 0 || report.reset > 0
        ) {
            self.notify_indexing();
        }
        response
    }

    /// Shared admission and dispatch for indexing jobs. `Binding` opens
    /// the entry through the normal submit path (first mint); `Existing`
    /// dispatches by repository id to the already-open worker.
    async fn run_indexing_job(
        &self,
        target: IndexTarget,
        principal: IndexingPrincipal,
        command: IndexingCommand,
    ) -> Result<IndexingResponse, IndexingError> {
        if self.runtime.is_closing() {
            return Err(IndexingError::Unavailable);
        }
        let admission_deadline = Instant::now() + self.admission_timeout;
        let repository_id = principal.repository_id().to_owned();
        let global = self
            .admission
            .clone()
            .try_acquire_owned()
            .map_err(|_| IndexingError::Unavailable)?;
        let activity = self
            .runtime
            .admit(&repository_id)
            .map_err(|_| IndexingError::Unavailable)?;
        let queue = {
            let mut queues = self.queues.lock().map_err(|_| IndexingError::Unavailable)?;
            queues.retain(|_, q| q.strong_count() > 0);
            let slot = queues.entry(repository_id.clone()).or_default();
            slot.upgrade().unwrap_or_else(|| {
                let queue = Arc::new(Queue {
                    serial: Arc::new(tokio::sync::Mutex::new(())),
                    capacity: Arc::new(Semaphore::new(
                        super::runtime::MVP_MAX_OPERATIONS_PER_REPOSITORY,
                    )),
                });
                *slot = Arc::downgrade(&queue);
                queue
            })
        };
        let local = queue
            .capacity
            .clone()
            .try_acquire_owned()
            .map_err(|_| IndexingError::Unavailable)?;
        let exclusive = match tokio::time::timeout_at(
            admission_deadline.into(),
            queue.serial.clone().lock_owned(),
        )
        .await
        {
            Ok(guard) => guard,
            Err(_) => return Err(IndexingError::Unavailable),
        };
        let turn = Arc::new(Turn {
            _activity: activity,
            _queue: queue,
            _global: global,
            _local: local,
            _exclusive: exclusive,
        });
        let (grant, granted) = tokio::sync::oneshot::channel();
        let (reply, rx) = tokio::sync::oneshot::channel();
        let job = Box::new(ApprovalJob::Indexing {
            principal: principal.clone(),
            command,
            reply,
            diagnostics: self.diagnostics.clone(),
        });
        let inspection = Inspection {
            approval: Some(job),
            grant: Some(grant),
            admission_deadline,
            _turn: turn.clone(),
        };
        let mut operation: std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<
                            super::runtime::RepositoryOpenReceipt,
                            super::runtime::RepositoryRuntimeError,
                        >,
                    > + Send,
            >,
        > = match target {
            IndexTarget::Binding(binding) => {
                Box::pin(self.runtime.submit(binding, Some(inspection)))
            }
            IndexTarget::Existing(id) => Box::pin(self.runtime.submit_existing(id, inspection)),
        };
        let confirmation = tokio::select! {
            biased;
            outcome = &mut operation => {
                outcome.map_err(|_| IndexingError::Unavailable)?;
                return Err(IndexingError::Unavailable);
            }
            grant = granted => match grant {
                Ok(sender) => sender,
                Err(_) => {
                    operation.await.map_err(|_| IndexingError::Unavailable)?;
                    return Err(IndexingError::Unavailable);
                }
            },
        };
        let execution_deadline = Instant::now() + self.execution_timeout;
        if Instant::now() >= admission_deadline
            || confirmation.try_send(execution_deadline).is_err()
        {
            return Err(IndexingError::Unavailable);
        }
        match tokio::time::timeout_at(execution_deadline.into(), &mut operation).await {
            Ok(Ok(_receipt)) => {}
            _ => return Err(IndexingError::Unavailable),
        }
        let response = rx.await.map_err(|_| IndexingError::Unavailable)??;
        if let IndexingResponse::Control { generation, .. } = &response {
            if let Ok(mut bindings) = self.bindings.lock() {
                if let Some(entry) = bindings.get_mut(&repository_id) {
                    entry.generation = *generation;
                }
            }
        }
        drop(turn);
        Ok(response)
    }

    /// Test-only: attach a deterministic worker gate.
    #[cfg(test)]
    pub(super) fn with_worker_gate(mut self, gate: Arc<WorkerGate>) -> Self {
        let mut config = RepositoryRuntimeConfig::mvp_defaults();
        config.worker_gate = Some(gate);
        self.runtime =
            RepositoryRuntime::new(self.deployment.clone(), config).expect("test runtime");
        self
    }

    #[cfg(test)]
    pub(super) fn with_runtime_config(mut self, config: RepositoryRuntimeConfig) -> Self {
        self.admission_timeout = config.admission_timeout;
        self.execution_timeout = config.execution_timeout;
        self.runtime =
            RepositoryRuntime::new(self.deployment.clone(), config).expect("test runtime");
        self
    }

    /// Legacy coupled seam: sets both deadlines, preserving the
    /// pre-RUNTIME-R1 single-budget behaviour for older tests.
    #[cfg(test)]
    pub(super) fn with_timeout(mut self, timeout: Duration) -> Self {
        self.admission_timeout = timeout;
        self.execution_timeout = timeout;
        self
    }

    /// Separate admission/execution budgets for deterministic tests.
    #[cfg(test)]
    pub(super) fn with_deadline_pair(mut self, admission: Duration, execution: Duration) -> Self {
        self.admission_timeout = admission;
        self.execution_timeout = execution;
        self
    }

    /// Test-only: observe remaining admission capacity.
    #[cfg(test)]
    pub(super) fn available_permits(&self) -> usize {
        self.admission.available_permits()
    }
}

/// Exhaustive identity-error mapping. No wildcard.
fn map_authorization_error(error: RepositoryAuthorizationError) -> RepositoryAccessError {
    match error {
        RepositoryAuthorizationError::AuthenticationFailed => {
            RepositoryAccessError::AuthenticationRequired
        }
        RepositoryAuthorizationError::UnsupportedActiveContext => {
            RepositoryAccessError::AccessDenied
        }
        RepositoryAuthorizationError::InvalidAudience
        | RepositoryAuthorizationError::UnexpectedAudience => {
            RepositoryAccessError::ConfigurationMismatch
        }
        RepositoryAuthorizationError::AccountsUnavailable
        | RepositoryAuthorizationError::AuthorityUnavailable => {
            RepositoryAccessError::AuthorityUnavailable
        }
        RepositoryAuthorizationError::InvalidRegistry
        | RepositoryAuthorizationError::InvalidBinding => RepositoryAccessError::VerificationFailed,
    }
}

/// Exhaustive storage-error mapping. No wildcard.
///
/// C1-ERR-01 to C1-ERR-06 are recorded individually in the acceptance matrix.
pub(super) fn map_repository_error(error: RepositoryError) -> RepositoryAccessError {
    match error {
        // C1-ERR-01: ExistingDatabase => VerificationFailed
        RepositoryError::ExistingDatabase => RepositoryAccessError::VerificationFailed,
        // C1-ERR-02: LockUnavailable => RepositoryUnavailable
        RepositoryError::LockUnavailable => RepositoryAccessError::RepositoryUnavailable,
        // C1-ERR-03: TruncatedDatabase => VerificationFailed
        RepositoryError::TruncatedDatabase => RepositoryAccessError::VerificationFailed,
        // C1-ERR-04: SafeguardUnavailable => RepositoryUnavailable
        RepositoryError::SafeguardUnavailable => RepositoryAccessError::RepositoryUnavailable,
        // C1-ERR-05: Sqlite(_) => RepositoryUnavailable, fully sanitized
        RepositoryError::Sqlite(_) => RepositoryAccessError::RepositoryUnavailable,
        RepositoryError::InvalidPath(reason) => map_path_error(reason),
        RepositoryError::InvalidIdentity(_)
        | RepositoryError::InvalidTimestamp(_)
        | RepositoryError::InvalidAudit(_)
        | RepositoryError::UnsupportedSchemaVersion(_)
        | RepositoryError::MissingIdentity
        | RepositoryError::MalformedIdentity(_)
        | RepositoryError::BindingMismatch(_)
        | RepositoryError::IncompatibleLayout(_)
        | RepositoryError::InvalidSchema(_)
        | RepositoryError::LockChanged
        | RepositoryError::NotADatabase
        | RepositoryError::UnsupportedDatabaseHeader => RepositoryAccessError::VerificationFailed,
        RepositoryError::WriterBusy => RepositoryAccessError::RepositoryBusy,
        RepositoryError::WalModeRejected
        | RepositoryError::RecoverySidecarPresent
        | RepositoryError::ConnectionUnavailable
        | RepositoryError::DatabaseUnreadable => RepositoryAccessError::RepositoryUnavailable,
    }
}

/// Exhaustive nested path-error mapping. No wildcard.
pub(super) fn map_path_error(error: PathValidationError) -> RepositoryAccessError {
    match error {
        // C1-ERR-06: InvalidDeploymentRoot => ConfigurationMismatch
        PathValidationError::InvalidDeploymentRoot => RepositoryAccessError::ConfigurationMismatch,
        PathValidationError::MalformedReference
        | PathValidationError::RedirectedComponent
        | PathValidationError::ContainmentEscape => RepositoryAccessError::VerificationFailed,
        PathValidationError::MissingComponent
        | PathValidationError::NotADirectory
        | PathValidationError::NotARegularFile
        | PathValidationError::MetadataUnavailable => RepositoryAccessError::RepositoryUnavailable,
    }
}

fn map_runtime(error: RuntimeError) -> RepositoryAccessError {
    use RepositoryAccessError as Access;
    match error {
        RuntimeError::ConfigurationMismatch | RuntimeError::InvalidConfiguration => {
            Access::ConfigurationMismatch
        }
        RuntimeError::AssociationMismatch | RuntimeError::StaleGeneration => Access::AccessDenied,
        RuntimeError::VerificationFailed => Access::VerificationFailed,
        RuntimeError::CapacityExceeded => Access::CapacityExceeded,
        RuntimeError::AdmissionTimeout | RuntimeError::RepositoryBusy => Access::RepositoryBusy,
        RuntimeError::RepositoryUnavailable => Access::RepositoryUnavailable,
        RuntimeError::WorkerUnavailable
        | RuntimeError::WorkerFailed
        | RuntimeError::RuntimeStopping
        | RuntimeError::RuntimeClosed
        | RuntimeError::GenerationExhausted => Access::ExecutionUnavailable,
    }
}

use ma_identity::approval_store::{Command, Failure, Outcome};
pub(super) enum ApprovalJob {
    Memory {
        authority: Arc<PasswordAuthority>,
        session: SessionSecret,
        command: super::personal::Request,
        /// Embedding identity snapshot for publish-time scheduling.
        identity: Option<EmbeddingIdentity>,
        reply: tokio::sync::oneshot::Sender<super::personal::Result<super::personal::Response>>,
        diagnostics: Arc<DiagnosticsInner>,
    },
    Approval {
        authority: Arc<PasswordAuthority>,
        session: SessionSecret,
        command: Command,
        reply: tokio::sync::oneshot::Sender<Result<Outcome, Failure>>,
        diagnostics: Arc<DiagnosticsInner>,
    },
    /// MVP-03B: one principal-authorized indexing operation. Runs on the
    /// repository worker without a live-owner session fence; the indexing
    /// module re-verifies the principal against the binding and the
    /// durable control row instead (IDX-01).
    Indexing {
        principal: IndexingPrincipal,
        command: IndexingCommand,
        reply: tokio::sync::oneshot::Sender<Result<IndexingResponse, IndexingError>>,
        diagnostics: Arc<DiagnosticsInner>,
    },
    /// MA-MVP-C: one agent memory operation under association validation
    /// only (no live human session fence). The captured association must
    /// equal the opened binding or the job is denied without store work.
    AgentMemory {
        authority: Arc<PasswordAuthority>,
        agent: AgentPrincipal,
        association: super::runtime::Association,
        command: super::personal::Request,
        identity: Option<EmbeddingIdentity>,
        reply: tokio::sync::oneshot::Sender<super::personal::Result<super::personal::Response>>,
        diagnostics: Arc<DiagnosticsInner>,
    },
    /// MA-MVP-C: one agent proposal overlay operation, owner-bound.
    AgentProposal {
        command: super::personal::AgentProposalCommand,
        expected_owner_user_id: String,
        association: super::runtime::Association,
        reply: tokio::sync::oneshot::Sender<
            super::personal::Result<super::personal::AgentProposalOutcome>,
        >,
        diagnostics: Arc<DiagnosticsInner>,
    },
    Project {
        command: super::projects::ProjectCommand,
        expected_owner_user_id: String,
        association: super::runtime::Association,
        reply:
            tokio::sync::oneshot::Sender<super::personal::Result<super::projects::ProjectOutcome>>,
        diagnostics: Arc<DiagnosticsInner>,
    },
}
impl ApprovalJob {
    pub(super) fn run(
        self,
        repo: &super::opening::OpenedRepository,
        binding: &ma_identity::VerifiedRepositoryBinding,
    ) {
        match self {
            Self::Approval {
                authority,
                session,
                command,
                reply,
                diagnostics,
            } if !reply.is_closed() => {
                let started = Instant::now();
                let outcome = repo._lock._guard.execute(
                    &authority,
                    &session,
                    binding,
                    repo.identity().workspace_id(),
                    command,
                );
                diagnostics
                    .record_worker_stage(super::personal::WorkerStage::Other, started.elapsed());
                let _ = reply.send(outcome);
            }
            Self::Memory {
                authority,
                session,
                command,
                identity,
                reply,
                diagnostics,
            } if !reply.is_closed() => {
                let record = |stage: super::personal::WorkerStage, duration: Duration| {
                    diagnostics.record_worker_stage(stage, duration);
                };
                let _ = reply.send(super::personal::run(
                    repo,
                    binding,
                    &authority,
                    &session,
                    command,
                    identity.as_ref(),
                    Some(&record),
                ));
            }
            Self::Indexing {
                principal,
                command,
                reply,
                diagnostics,
            } if !reply.is_closed() => {
                let started = Instant::now();
                let outcome = super::indexing::run(repo, binding, &principal, command);
                diagnostics
                    .record_worker_stage(super::personal::WorkerStage::Other, started.elapsed());
                let _ = reply.send(outcome);
            }
            Self::AgentMemory {
                authority,
                agent,
                association,
                command,
                identity,
                reply,
                diagnostics,
            } if !reply.is_closed() => {
                let started = Instant::now();
                let outcome = if !association.matches(binding)
                    || binding.owner_user_id() != agent.owner_user_id()
                {
                    Err(super::personal::Error::Denied)
                } else {
                    let record = |stage: super::personal::WorkerStage, duration: Duration| {
                        diagnostics.record_worker_stage(stage, duration);
                    };
                    super::personal::run_for_agent(
                        repo,
                        binding,
                        &authority,
                        &agent,
                        command,
                        identity.as_ref(),
                        Some(&record),
                    )
                };
                diagnostics
                    .record_worker_stage(super::personal::WorkerStage::Other, started.elapsed());
                let _ = reply.send(outcome);
            }
            Self::AgentProposal {
                command,
                expected_owner_user_id,
                association,
                reply,
                diagnostics,
            } if !reply.is_closed() => {
                let started = Instant::now();
                let outcome = if !association.matches(binding)
                    || binding.owner_user_id() != expected_owner_user_id
                {
                    Err(super::personal::Error::Denied)
                } else {
                    super::personal::run_agent_proposal(repo, binding, command)
                };
                diagnostics
                    .record_worker_stage(super::personal::WorkerStage::Other, started.elapsed());
                let _ = reply.send(outcome);
            }
            Self::Project {
                command,
                expected_owner_user_id,
                association,
                reply,
                diagnostics,
            } if !reply.is_closed() => {
                let started = Instant::now();
                let outcome = if !association.matches(binding)
                    || binding.owner_user_id() != expected_owner_user_id
                {
                    Err(super::personal::Error::Denied)
                } else {
                    super::projects::run_project_command(repo, binding, command)
                };
                diagnostics
                    .record_worker_stage(super::personal::WorkerStage::Other, started.elapsed());
                let _ = reply.send(outcome);
            }
            _ => {}
        }
    }
}
impl PersonalRepositoryService {
    /// Run one authenticated memory operation on the existing owner worker.
    pub async fn memory(
        &self,
        session: &SessionSecret,
        command: super::personal::Request,
    ) -> super::personal::Result<super::personal::Response> {
        use super::personal::Error;
        let wakes_indexing = matches!(
            command,
            super::personal::Request::Publish { .. }
                | super::personal::Request::Resume { .. }
                | super::personal::Request::MaintainIndex(
                    super::search::IndexMaintenance::Reconcile
                        | super::search::IndexMaintenance::Rebuild
                )
                | super::personal::Request::ReenableIndexing
        );
        let (reply, rx) = tokio::sync::oneshot::channel();
        let job = ApprovalJob::Memory {
            authority: self.authority.clone(),
            session: session.clone(),
            command,
            identity: self.indexing_identity(),
            reply,
            diagnostics: self.diagnostics.clone(),
        };
        let result = match self.run_personal(session, Some(Box::new(job))).await {
            Ok(PersonalRepositoryStatus::Ready) => rx.await.map_err(|_| Error::Unavailable)?,
            // Accepted taxonomy: a missing/invalid session is 401, a
            // genuine authorization denial is 403 (MA-RUNTIME-R1). The
            // old mapping collapsed both into Denied.
            Err(RepositoryAccessError::AuthenticationRequired) => Err(Error::Unauthorized),
            Ok(_) | Err(RepositoryAccessError::AccessDenied) => Err(Error::Denied),
            Err(_) => Err(Error::Unavailable),
        };
        if result.is_ok() && wakes_indexing {
            self.notify_indexing();
        }
        result
    }

    // -- Agent dispatch (MA-MVP-C) -------------------------------------------
    //
    // A verified AgentPrincipal resolves its owner's repository through
    // the shared identity resolver. Agent jobs run the same Request
    // handlers on the same worker under association validation only:
    // no live human session is checked, no approval command exists, and
    // approval-adjacent Request variants are rejected here before
    // dispatch (and again on the worker).

    async fn resolve_for_agent(
        &self,
        agent: &AgentPrincipal,
    ) -> Result<ma_identity::VerifiedRepositoryBinding, RepositoryAccessError> {
        Handle::try_current().map_err(|_| RepositoryAccessError::ExecutionUnavailable)?;
        let resolution = self
            .authority
            .resolve_repository_for_owner(agent)
            .await
            .map_err(map_authorization_error)?;
        let binding = match resolution {
            PersonalRepositoryResolution::Active(binding) => binding,
            _ => return Err(RepositoryAccessError::AccessDenied),
        };
        if !binding.is_bound_to_deployment(self.deployment.path()) {
            return Err(RepositoryAccessError::AccessDenied);
        }
        self.cache_binding(&binding);
        Ok(binding)
    }

    /// Admission and dispatch for one agent job on a freshly resolved
    /// binding, mirroring the indexing job path. Returns once the worker
    /// finished the job; the job's own reply channel carries the outcome.
    async fn run_agent_job(
        &self,
        binding: ma_identity::VerifiedRepositoryBinding,
        job: Box<ApprovalJob>,
    ) -> Result<(), RepositoryAccessError> {
        use RepositoryAccessError as Access;
        if self.runtime.is_closing() {
            return Err(Access::ExecutionUnavailable);
        }
        let admission_deadline = Instant::now() + self.admission_timeout;
        let repository_id = binding.repository_id().to_owned();
        let global = self
            .admission
            .clone()
            .try_acquire_owned()
            .map_err(|_| Access::CapacityExceeded)?;
        let activity = self.runtime.admit(&repository_id).map_err(map_runtime)?;
        let queue = {
            let mut queues = self
                .queues
                .lock()
                .map_err(|_| Access::ExecutionUnavailable)?;
            queues.retain(|_, q| q.strong_count() > 0);
            let slot = queues.entry(repository_id.clone()).or_default();
            slot.upgrade().unwrap_or_else(|| {
                let queue = Arc::new(Queue {
                    serial: Arc::new(tokio::sync::Mutex::new(())),
                    capacity: Arc::new(Semaphore::new(
                        super::runtime::MVP_MAX_OPERATIONS_PER_REPOSITORY,
                    )),
                });
                *slot = Arc::downgrade(&queue);
                queue
            })
        };
        let local = queue
            .capacity
            .clone()
            .try_acquire_owned()
            .map_err(|_| Access::CapacityExceeded)?;
        let exclusive = match tokio::time::timeout_at(
            admission_deadline.into(),
            queue.serial.clone().lock_owned(),
        )
        .await
        {
            Ok(guard) => guard,
            Err(_) => return Err(Access::RepositoryBusy),
        };
        let turn = Arc::new(Turn {
            _activity: activity,
            _queue: queue,
            _global: global,
            _local: local,
            _exclusive: exclusive,
        });
        let (grant, granted) = tokio::sync::oneshot::channel();
        let inspection = Inspection {
            approval: Some(job),
            grant: Some(grant),
            admission_deadline,
            _turn: turn.clone(),
        };
        let mut operation: std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<
                            super::runtime::RepositoryOpenReceipt,
                            super::runtime::RepositoryRuntimeError,
                        >,
                    > + Send,
            >,
        > = Box::pin(self.runtime.submit(binding, Some(inspection)));
        let confirmation = tokio::select! {
            biased;
            outcome = &mut operation => {
                outcome.map_err(map_runtime)?;
                return Err(Access::RepositoryBusy);
            }
            grant = granted => match grant {
                Ok(sender) => sender,
                Err(_) => {
                    operation.await.map_err(map_runtime)?;
                    return Err(Access::RepositoryBusy);
                }
            },
        };
        let execution_deadline = Instant::now() + self.execution_timeout;
        if Instant::now() >= admission_deadline
            || confirmation.try_send(execution_deadline).is_err()
        {
            return Err(Access::RepositoryBusy);
        }
        match tokio::time::timeout_at(execution_deadline.into(), &mut operation).await {
            Ok(Ok(_receipt)) => {}
            Ok(Err(RuntimeError::AdmissionTimeout)) => return Err(Access::RepositoryBusy),
            Ok(Err(error)) => return Err(map_runtime(error)),
            Err(_) => return Err(Access::RepositoryBusy),
        }
        drop(turn);
        Ok(())
    }

    fn map_agent_access(error: RepositoryAccessError) -> super::personal::Error {
        use super::personal::Error;
        match error {
            RepositoryAccessError::AuthenticationRequired => Error::Unauthorized,
            RepositoryAccessError::AccessDenied => Error::Denied,
            _ => Error::Unavailable,
        }
    }

    /// Run one read-only memory operation for a verified agent. Approval
    /// and persistence variants are rejected before dispatch.
    ///
    /// Accepted contract (MA-MVP-C): this worker fence does NOT re-verify
    /// token status at execution time. The service/MCP layer resolves the
    /// token per call (`verify_integration_token`, re-verified on every
    /// MCP `tools/call`) before dispatch; the fence here checks only the
    /// captured repository association. The residual window is therefore
    /// queue plus execution between that per-call verification and the
    /// store operation. Accepted under the local stdio trust model: the
    /// peer is the local operator process, and the single owning
    /// repository worker serializes jobs, so no second principal can
    /// interleave work inside the window.
    pub async fn memory_for_agent(
        &self,
        agent: &AgentPrincipal,
        command: super::personal::Request,
    ) -> super::personal::Result<super::personal::Response> {
        use super::personal::Error;
        if !super::personal::agent_request_allowed(&command) {
            return Err(Error::Denied);
        }
        let binding = self
            .resolve_for_agent(agent)
            .await
            .map_err(Self::map_agent_access)?;
        let association = super::runtime::Association::capture(&binding);
        let (reply, rx) = tokio::sync::oneshot::channel();
        let job = Box::new(ApprovalJob::AgentMemory {
            authority: self.authority.clone(),
            agent: agent.clone(),
            association,
            command,
            identity: self.indexing_identity(),
            reply,
            diagnostics: self.diagnostics.clone(),
        });
        self.run_agent_job(binding, job)
            .await
            .map_err(Self::map_agent_access)?;
        rx.await.map_err(|_| Error::Unavailable)?
    }

    /// Point-in-time repository status for a verified agent's owner.
    pub async fn inspect_for_agent(
        &self,
        agent: &AgentPrincipal,
    ) -> Result<PersonalRepositoryStatus, RepositoryAccessError> {
        Handle::try_current().map_err(|_| RepositoryAccessError::ExecutionUnavailable)?;
        let resolution = self
            .authority
            .resolve_repository_for_owner(agent)
            .await
            .map_err(map_authorization_error)?;
        let status = match resolution {
            PersonalRepositoryResolution::Active(binding) => {
                if !binding.is_bound_to_deployment(self.deployment.path()) {
                    return Err(RepositoryAccessError::AccessDenied);
                }
                self.cache_binding(&binding);
                PersonalRepositoryStatus::Ready
            }
            PersonalRepositoryResolution::NotProvisioned => {
                PersonalRepositoryStatus::NotProvisioned
            }
            PersonalRepositoryResolution::Provisioning => PersonalRepositoryStatus::Provisioning,
            PersonalRepositoryResolution::Failed => PersonalRepositoryStatus::ProvisioningFailed,
        };
        Ok(status)
    }

    /// Namespace plus current-head readiness for a verified agent, via
    /// the same sessionless principal path as owner semantic reads.
    pub async fn semantic_namespace_and_readiness_for_agent(
        &self,
        agent: &AgentPrincipal,
        space_key: &str,
    ) -> Result<(String, usize, usize), RepositoryAccessError> {
        let binding = self.resolve_for_agent(agent).await?;
        let principal = self.indexing_principal_for_binding(binding).await?;
        let namespace = principal.namespace().to_owned();
        match self
            .indexing(
                &principal,
                IndexingCommand::SemanticReadiness {
                    space_key: space_key.to_owned(),
                },
            )
            .await
            .map_err(map_indexing_error)?
        {
            IndexingResponse::SemanticReadiness {
                active_heads,
                ready_heads,
            } => Ok((namespace, active_heads, ready_heads)),
            _ => Err(RepositoryAccessError::ExecutionUnavailable),
        }
    }

    async fn run_agent_proposal_job(
        &self,
        binding: ma_identity::VerifiedRepositoryBinding,
        command: super::personal::AgentProposalCommand,
    ) -> super::personal::Result<super::personal::AgentProposalOutcome> {
        use super::personal::Error;
        let expected_owner = binding.owner_user_id().to_owned();
        let association = super::runtime::Association::capture(&binding);
        let (reply, rx) = tokio::sync::oneshot::channel();
        let job = Box::new(ApprovalJob::AgentProposal {
            command,
            expected_owner_user_id: expected_owner,
            association,
            reply,
            diagnostics: self.diagnostics.clone(),
        });
        self.run_agent_job(binding, job)
            .await
            .map_err(Self::map_agent_access)?;
        rx.await.map_err(|_| Error::Unavailable)?
    }

    /// Stores one pending agent draft in the owner's repository and
    /// returns its opaque token. Never creates a human proposal.
    pub async fn prepare_agent_proposal(
        &self,
        agent: &AgentPrincipal,
        project: Option<String>,
        draft: super::personal::Draft,
    ) -> super::personal::Result<String> {
        use super::personal::{AgentProposalCommand, AgentProposalOutcome};
        let binding = self
            .resolve_for_agent(agent)
            .await
            .map_err(Self::map_agent_access)?;
        let outcome = self
            .run_agent_proposal_job(
                binding,
                AgentProposalCommand::Prepare {
                    integration_id: agent.integration_id().to_owned(),
                    project,
                    draft,
                },
            )
            .await?;
        match outcome {
            AgentProposalOutcome::Prepared(token) => Ok(token),
            _ => Err(super::personal::Error::Unavailable),
        }
    }

    /// Pending drafts created by this agent's integration.
    pub async fn list_agent_proposals_for_agent(
        &self,
        agent: &AgentPrincipal,
    ) -> super::personal::Result<Vec<super::personal::StoredAgentProposal>> {
        use super::personal::{AgentProposalCommand, AgentProposalOutcome};
        let binding = self
            .resolve_for_agent(agent)
            .await
            .map_err(Self::map_agent_access)?;
        let outcome = self
            .run_agent_proposal_job(
                binding,
                AgentProposalCommand::ListPending {
                    owner_user_id: agent.owner_user_id().to_owned(),
                    integration_id: Some(agent.integration_id().to_owned()),
                },
            )
            .await?;
        match outcome {
            AgentProposalOutcome::Listed(listed) => Ok(listed),
            _ => Err(super::personal::Error::Unavailable),
        }
    }

    /// Pending drafts for the session owner's repository (owner view).
    pub async fn list_agent_proposals(
        &self,
        session: &SessionSecret,
    ) -> super::personal::Result<Vec<super::personal::StoredAgentProposal>> {
        let binding = self.resolve_owner_binding(session).await?;
        self.list_agent_proposals_on_binding(binding).await
    }

    async fn list_agent_proposals_on_binding(
        &self,
        binding: ma_identity::VerifiedRepositoryBinding,
    ) -> super::personal::Result<Vec<super::personal::StoredAgentProposal>> {
        use super::personal::{AgentProposalCommand, AgentProposalOutcome};
        let owner = binding.owner_user_id().to_owned();
        let outcome = self
            .run_agent_proposal_job(
                binding,
                AgentProposalCommand::ListPending {
                    owner_user_id: owner,
                    integration_id: None,
                },
            )
            .await?;
        match outcome {
            AgentProposalOutcome::Listed(listed) => Ok(listed),
            _ => Err(super::personal::Error::Unavailable),
        }
    }

    async fn resolve_owner_binding(
        &self,
        session: &SessionSecret,
    ) -> super::personal::Result<ma_identity::VerifiedRepositoryBinding> {
        let resolution = self
            .resolve(session)
            .await
            .map_err(Self::map_agent_access)?;
        match resolution {
            PersonalRepositoryResolution::Active(binding) => {
                if !binding.is_bound_to_deployment(self.deployment.path()) {
                    return Err(super::personal::Error::Denied);
                }
                self.cache_binding(&binding);
                Ok(binding)
            }
            _ => Err(super::personal::Error::Denied),
        }
    }

    /// Marks one pending draft adopted by the owner and returns it. The
    /// caller (HTTP layer) then prepares a human review from the draft;
    /// adoption alone publishes nothing.
    pub async fn adopt_agent_proposal(
        &self,
        session: &SessionSecret,
        token: &str,
    ) -> super::personal::Result<super::personal::StoredAgentProposal> {
        use super::personal::{AgentProposalCommand, AgentProposalOutcome};
        let binding = self.resolve_owner_binding(session).await?;
        let owner = binding.owner_user_id().to_owned();
        let outcome = self
            .run_agent_proposal_job(
                binding,
                AgentProposalCommand::Adopt {
                    token: token.to_owned(),
                    owner_user_id: owner,
                },
            )
            .await?;
        match outcome {
            AgentProposalOutcome::Adopted(stored) => Ok(*stored),
            _ => Err(super::personal::Error::Unavailable),
        }
    }

    /// Compensation for the HTTP adopt flow: returns one adopted draft to
    /// pending when preparing the human review fails after marking, so
    /// the draft is not burned. Owner-bound, conditional on the adopted
    /// status in storage.
    pub async fn revert_agent_proposal_adoption(
        &self,
        session: &SessionSecret,
        token: &str,
    ) -> super::personal::Result<()> {
        use super::personal::{AgentProposalCommand, AgentProposalOutcome};
        let binding = self.resolve_owner_binding(session).await?;
        let owner = binding.owner_user_id().to_owned();
        let outcome = self
            .run_agent_proposal_job(
                binding,
                AgentProposalCommand::RevertAdopted {
                    token: token.to_owned(),
                    owner_user_id: owner,
                },
            )
            .await?;
        match outcome {
            AgentProposalOutcome::Reverted(_) => Ok(()),
            _ => Err(super::personal::Error::Unavailable),
        }
    }

    /// Owner discard of one pending draft.
    pub async fn discard_agent_proposal(
        &self,
        session: &SessionSecret,
        token: &str,
    ) -> super::personal::Result<()> {
        use super::personal::{AgentProposalCommand, AgentProposalOutcome};
        let binding = self.resolve_owner_binding(session).await?;
        let owner = binding.owner_user_id().to_owned();
        let outcome = self
            .run_agent_proposal_job(
                binding,
                AgentProposalCommand::Discard {
                    token: token.to_owned(),
                    owner_user_id: owner,
                    integration_id: None,
                },
            )
            .await?;
        match outcome {
            AgentProposalOutcome::Discarded(_) => Ok(()),
            _ => Err(super::personal::Error::Unavailable),
        }
    }

    /// Agent discard of one of its own pending drafts.
    pub async fn discard_agent_proposal_for_agent(
        &self,
        agent: &AgentPrincipal,
        token: &str,
    ) -> super::personal::Result<()> {
        use super::personal::{AgentProposalCommand, AgentProposalOutcome};
        let binding = self
            .resolve_for_agent(agent)
            .await
            .map_err(Self::map_agent_access)?;
        let outcome = self
            .run_agent_proposal_job(
                binding,
                AgentProposalCommand::Discard {
                    token: token.to_owned(),
                    owner_user_id: agent.owner_user_id().to_owned(),
                    integration_id: Some(agent.integration_id().to_owned()),
                },
            )
            .await?;
        match outcome {
            AgentProposalOutcome::Discarded(_) => Ok(()),
            _ => Err(super::personal::Error::Unavailable),
        }
    }

    async fn run_project_job(
        &self,
        binding: ma_identity::VerifiedRepositoryBinding,
        command: super::projects::ProjectCommand,
    ) -> super::personal::Result<super::projects::ProjectOutcome> {
        use super::personal::Error;
        let expected_owner = binding.owner_user_id().to_owned();
        let association = super::runtime::Association::capture(&binding);
        let (reply, rx) = tokio::sync::oneshot::channel();
        let job = Box::new(ApprovalJob::Project {
            command,
            expected_owner_user_id: expected_owner,
            association,
            reply,
            diagnostics: self.diagnostics.clone(),
        });
        self.run_agent_job(binding, job)
            .await
            .map_err(Self::map_agent_access)?;
        rx.await.map_err(|_| Error::Unavailable)?
    }

    /// Lists all registered projects plus historical canonical-memory projects
    /// for the authenticated human owner (MA-DAILY-05).
    pub async fn list_projects(
        &self,
        session: &SessionSecret,
    ) -> super::personal::Result<Vec<super::projects::ProjectRecord>> {
        use super::projects::{ProjectCommand, ProjectOutcome};
        let binding = self.resolve_owner_binding(session).await?;
        match self.run_project_job(binding, ProjectCommand::List).await? {
            ProjectOutcome::Listed(items) => Ok(items),
            _ => Err(super::personal::Error::Unavailable),
        }
    }

    /// Registers a new stable project or updates non-identity metadata.
    /// Owner session required; agents have no project write authority.
    pub async fn upsert_project(
        &self,
        session: &SessionSecret,
        input: super::projects::ProjectUpsert,
    ) -> super::personal::Result<super::projects::ProjectRecord> {
        use super::projects::{ProjectCommand, ProjectOutcome};
        let binding = self.resolve_owner_binding(session).await?;
        match self
            .run_project_job(binding, ProjectCommand::Upsert(input))
            .await?
        {
            ProjectOutcome::One(record) => Ok(*record),
            _ => Err(super::personal::Error::Unavailable),
        }
    }

    /// Binds an explicit workspace path to one registered project.
    /// Returns `Conflict` on exact or nested path collisions with another project.
    pub async fn bind_project_workspace(
        &self,
        session: &SessionSecret,
        project_id: &str,
        workspace_path: &str,
    ) -> super::personal::Result<super::projects::ProjectRecord> {
        use super::projects::{ProjectCommand, ProjectOutcome};
        let binding = self.resolve_owner_binding(session).await?;
        match self
            .run_project_job(
                binding,
                ProjectCommand::BindWorkspace {
                    project_id: project_id.to_owned(),
                    workspace_path: workspace_path.to_owned(),
                },
            )
            .await?
        {
            ProjectOutcome::One(record) => Ok(*record),
            _ => Err(super::personal::Error::Unavailable),
        }
    }

    /// Unbinds an explicit workspace path from one registered project.
    pub async fn unbind_project_workspace(
        &self,
        session: &SessionSecret,
        project_id: &str,
        workspace_path: &str,
    ) -> super::personal::Result<super::projects::ProjectRecord> {
        use super::projects::{ProjectCommand, ProjectOutcome};
        let binding = self.resolve_owner_binding(session).await?;
        match self
            .run_project_job(
                binding,
                ProjectCommand::UnbindWorkspace {
                    project_id: project_id.to_owned(),
                    workspace_path: workspace_path.to_owned(),
                },
            )
            .await?
        {
            ProjectOutcome::One(record) => Ok(*record),
            _ => Err(super::personal::Error::Unavailable),
        }
    }

    /// Resolves a workspace path to one project or fails closed (`Unmapped` / `Ambiguous`).
    pub async fn resolve_workspace_project(
        &self,
        session: &SessionSecret,
        workspace_path: &str,
    ) -> super::personal::Result<super::projects::WorkspaceMappingResolution> {
        use super::projects::{ProjectCommand, ProjectOutcome};
        let binding = self.resolve_owner_binding(session).await?;
        match self
            .run_project_job(
                binding,
                ProjectCommand::ResolveWorkspace {
                    workspace_path: workspace_path.to_owned(),
                },
            )
            .await?
        {
            ProjectOutcome::Resolved(res) => Ok(res),
            _ => Err(super::personal::Error::Unavailable),
        }
    }
}
