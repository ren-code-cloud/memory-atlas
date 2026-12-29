//! Isolated managed repository runtime (MA-IMP-05A-2C-2A).
//!
//! Private to `ma-storage`. One supervisor thread owns the registry, one
//! owning worker per managed repository holds its `OpenedRepository`, and
//! bounded channels connect them. Nothing here is wired into a production
//! path. Only aggregate observations cross the service boundary.
//!
//! The design is the owner-approved RT01-RT32, RT2A-01-RT2A-24 and
//! RTO-01-RTO-32 specification. Managed inspections use single-use worker confirmations.
//! Idle retirement and shutdown share a deployment-local admission boundary.

mod supervisor;
mod worker;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::fmt;
#[cfg(test)]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ma_identity::{DeploymentRoot, VerifiedRepositoryBinding};

use supervisor::{spawn_supervisor, RuntimeEvent, RuntimeIdentity};

/// Default managed repository entries.
const MVP_MAX_REPOSITORIES: usize = 8;
/// Default concurrent physical openings.
const MVP_MAX_CONCURRENT_OPENINGS: usize = 2;
/// Default admitted callers per repository.
pub(super) const MVP_MAX_OPERATIONS_PER_REPOSITORY: usize = 8;
/// Default admission deadline: queueing, supervisor open/revalidation and
/// authorization resolves, excluding worker execution (MA-RUNTIME-R1).
/// Sized at roughly 3.6x the worst successful Windows-native round observed
/// in the pre-change browser evidence (see
/// `docs/implementation/ma-runtime-r1-evidence/latency-before.json`).
pub(super) const MVP_ADMISSION_TIMEOUT: Duration = Duration::from_secs(20);
/// Default execution deadline: one worker operation after confirmation,
/// including the publish recovery-proof execution (MA-RUNTIME-R1). The
/// worker is synchronous and cannot be cancelled mid-operation; expiry
/// fails the caller response closed while the operation converges through
/// its existing settlement/idempotency machinery.
pub(super) const MVP_EXECUTION_TIMEOUT: Duration = Duration::from_secs(20);
/// Idle interval before retirement.
const MVP_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
/// Graceful shutdown target.
const MVP_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(15);

/// Hard design cap on global admission: the approved product bound.
pub(super) const GLOBAL_ADMISSION_LIMIT: usize = 64;
/// Hard design cap on one configured duration.
const MAX_DURATION: Duration = Duration::from_secs(3600);

/// Bounded event ingress: global admission plus a reserve for lifecycle
/// events, so worker and shutdown signals cannot be starved by callers.
const EVENT_QUEUE_CAPACITY: usize = GLOBAL_ADMISSION_LIMIT + 16;

/// Validated runtime limits.
///
/// Fixed MVP values stay outside tests; tests may construct smaller limits,
/// but never larger ones than the approved MVP maxima 8/2/8.
pub(crate) struct RepositoryRuntimeConfig {
    max_repositories: usize,
    max_concurrent_openings: usize,
    max_operations_per_repository: usize,
    /// Read by the access service so its deadlines match the validated
    /// runtime configuration exactly (MA-RUNTIME-R1).
    pub(super) admission_timeout: Duration,
    /// Validated execution bound, read by the access service at
    /// construction and by the test-only config seam.
    pub(super) execution_timeout: Duration,
    idle_timeout: Duration,
    shutdown_timeout: Duration,
    /// Test-only deterministic worker gate. Absent in production.
    #[cfg(test)]
    pub(super) worker_gate: Option<Arc<crate::test_support::WorkerGate>>,
}

impl RepositoryRuntimeConfig {
    /// The approved MVP defaults. They are design limits, not measurements.
    pub(crate) fn mvp_defaults() -> Self {
        Self {
            max_repositories: MVP_MAX_REPOSITORIES,
            max_concurrent_openings: MVP_MAX_CONCURRENT_OPENINGS,
            max_operations_per_repository: MVP_MAX_OPERATIONS_PER_REPOSITORY,
            admission_timeout: MVP_ADMISSION_TIMEOUT,
            execution_timeout: MVP_EXECUTION_TIMEOUT,
            idle_timeout: MVP_IDLE_TIMEOUT,
            shutdown_timeout: MVP_SHUTDOWN_TIMEOUT,
            #[cfg(test)]
            worker_gate: None,
        }
    }

    /// Rejects zero, incompatible, overflowing or excessive values.
    fn validate(&self) -> Result<(), RepositoryRuntimeError> {
        let positive = self.max_repositories > 0
            && self.max_concurrent_openings > 0
            && self.max_operations_per_repository > 0
            && !self.admission_timeout.is_zero()
            && !self.execution_timeout.is_zero()
            && !self.idle_timeout.is_zero()
            && !self.shutdown_timeout.is_zero();
        let bounded = self.max_repositories <= MVP_MAX_REPOSITORIES
            && self.max_concurrent_openings <= MVP_MAX_CONCURRENT_OPENINGS
            && self.max_concurrent_openings <= self.max_repositories
            && self.max_operations_per_repository <= MVP_MAX_OPERATIONS_PER_REPOSITORY
            && self.admission_timeout <= MAX_DURATION
            && self.execution_timeout <= MAX_DURATION
            && self.idle_timeout <= MAX_DURATION
            && self.shutdown_timeout <= MAX_DURATION;
        let admitted = matches!(
            self.max_repositories
                .checked_mul(self.max_operations_per_repository),
            Some(product) if product <= GLOBAL_ADMISSION_LIMIT
        );
        if positive && bounded && admitted {
            Ok(())
        } else {
            Err(RepositoryRuntimeError::InvalidConfiguration)
        }
    }

    /// Global admission bound: the checked product of the two limits.
    fn global_admission(&self) -> usize {
        self.max_repositories * self.max_operations_per_repository
    }
}

/// Six trusted association fields compared exactly on joins and reuse.
///
/// No `Debug`: it carries identifiers.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Association {
    repository_id: String,
    owner_user_id: String,
    owner_principal_id: String,
    repository_kind: String,
    root_ref: String,
    database_ref: String,
}

impl Association {
    pub(super) fn capture(binding: &VerifiedRepositoryBinding) -> Self {
        Self {
            repository_id: binding.repository_id().to_owned(),
            owner_user_id: binding.owner_user_id().to_owned(),
            owner_principal_id: binding.owner_principal_id().to_owned(),
            repository_kind: binding.repository_kind().to_owned(),
            root_ref: binding.root_ref().to_owned(),
            database_ref: binding.database_ref().to_owned(),
        }
    }

    pub(super) fn matches(&self, binding: &VerifiedRepositoryBinding) -> bool {
        self.repository_id == binding.repository_id()
            && self.owner_user_id == binding.owner_user_id()
            && self.owner_principal_id == binding.owner_principal_id()
            && self.repository_kind == binding.repository_kind()
            && self.root_ref == binding.root_ref()
            && self.database_ref == binding.database_ref()
    }
}

/// One checked global admission budget shared by ingress and supervisor-held
/// callers.
pub(super) struct AdmissionReservations {
    limit: usize,
    in_flight: AtomicUsize,
}

impl AdmissionReservations {
    pub(super) fn new(limit: usize) -> Arc<Self> {
        Arc::new(Self {
            limit,
            in_flight: AtomicUsize::new(0),
        })
    }

    /// Reserves one admission slot before anything is enqueued.
    pub(super) fn try_reserve(self: &Arc<Self>) -> Option<AdmissionReservation> {
        let mut current = self.in_flight.load(Ordering::SeqCst);
        loop {
            if current >= self.limit {
                return None;
            }
            match self.in_flight.compare_exchange_weak(
                current,
                current + 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => {
                    return Some(AdmissionReservation {
                        budget: Arc::clone(self),
                        inspection: None,
                    })
                }
                Err(observed) => current = observed,
            }
        }
    }

    #[cfg(test)]
    pub(super) fn in_flight(&self) -> usize {
        self.in_flight.load(Ordering::SeqCst)
    }
}

/// One held global admission reservation, released exactly once on drop.
pub(super) struct AdmissionReservation {
    budget: Arc<AdmissionReservations>,
    inspection: Option<Inspection>,
}

/// Command-local grant. Only the service holds the matching receiver.
/// The turn remains charged until synchronous work ends, even on cancellation.
pub(super) struct Inspection {
    pub(super) approval: Option<Box<super::access::ApprovalJob>>,
    /// The service answers on this channel with the execution deadline.
    /// It is computed when the service confirms, so the execution window
    /// starts at confirmation, not at admission (MA-RUNTIME-R1).
    pub(super) grant: Option<tokio::sync::oneshot::Sender<mpsc::SyncSender<Instant>>>,
    /// Admission deadline: queueing, supervisor dispatch and the service's
    /// authorization resolves. Worker execution is bounded separately by
    /// the deadline returned from [`Inspection::wait_confirmation`].
    pub(super) admission_deadline: Instant,
    pub(super) _turn: Arc<super::access::Turn>,
}

impl Inspection {
    /// Waits for the service confirmation within the admission deadline.
    /// Returns the execution deadline carried by the confirmation.
    fn wait_confirmation(&mut self) -> Option<Instant> {
        let (tx, rx) = mpsc::sync_channel(1);
        if Instant::now() >= self.admission_deadline {
            return None;
        }
        if !self
            .grant
            .take()
            .is_some_and(|grant| grant.send(tx).is_ok())
        {
            return None;
        }
        let execution_deadline = rx
            .recv_timeout(
                self.admission_deadline
                    .saturating_duration_since(Instant::now()),
            )
            .ok()?;
        (Instant::now() < self.admission_deadline && execution_deadline > Instant::now())
            .then_some(execution_deadline)
    }
}

impl Drop for AdmissionReservation {
    fn drop(&mut self) {
        self.budget.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Opaque, runtime-bound, generation-bound opening receipt.
///
/// Private fields, no public constructor, no serialization, no raw resource,
/// path, credential or authorization capability. It records opening
/// coordination only; `Ready` in the registry cannot independently authorize
/// an application response.
pub(crate) struct RepositoryOpenReceipt {
    runtime: RuntimeIdentity,
    key: String,
    generation: u64,
    association: Association,
}

impl fmt::Debug for RepositoryOpenReceipt {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("RepositoryOpenReceipt { <opaque> }")
    }
}

impl RepositoryOpenReceipt {
    fn new(
        runtime: RuntimeIdentity,
        key: String,
        generation: u64,
        association: Association,
    ) -> Self {
        Self {
            runtime,
            key,
            generation,
            association,
        }
    }

    /// One independent receipt value for another waiter of the same entry.
    fn duplicate(&self) -> Self {
        Self {
            runtime: self.runtime,
            key: self.key.clone(),
            generation: self.generation,
            association: self.association.clone(),
        }
    }

    /// The same entry in a different runtime, for the private retirement seam.
    #[cfg(test)]
    pub(super) fn runtime_id(&self) -> u64 {
        self.runtime.raw()
    }
}

/// Aggregate timing for one admission stage. Durations only; no
/// repository, session or operation-content labels are ever recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StageTiming {
    /// Completed observations.
    pub count: u64,
    /// Summed observed duration in microseconds.
    pub total_micros: u64,
    /// Longest single observed duration in microseconds.
    pub max_micros: u64,
}

/// Aggregate, identifier-free service diagnostics (MA-RUNTIME-R1).
///
/// Populated by `PersonalRepositoryService` (the supervisor snapshot
/// carries the zero value). Counts and durations only: no memory content,
/// identifiers, secrets or paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AccessDiagnostics {
    /// All identity-authority resolves (before admission, revalidation,
    /// final authorization).
    pub resolve: StageTiming,
    /// Wait for the per-repository serial lock.
    pub serial_queue_wait: StageTiming,
    /// Submit to supervisor/worker confirmation.
    pub supervisor_open_wait: StageTiming,
    /// Confirmation to worker settlement (execution window).
    pub execution_wait: StageTiming,
    /// Live-owner fence check inside the worker.
    pub fence_check: StageTiming,
    /// Publish/resume recovery-proof execution (publish only).
    pub recovery_proof: StageTiming,
    /// Worker operation time for publish/resume, including the fence;
    /// `fence_check` reports the fence portion separately.
    pub worker_publish: StageTiming,
    /// Worker operation time for list (graph pages ride on list).
    pub worker_list: StageTiming,
    /// Worker operation time for read/history.
    pub worker_read: StageTiming,
    /// Worker operation time for search.
    pub worker_search: StageTiming,
    /// Worker operation time for prepare, index maintenance and approval
    /// commands.
    pub worker_other: StageTiming,
    /// Requests admitted and completed (any ready/status outcome).
    pub outcomes_success: u64,
    /// Requests whose admission deadline expired while queueing,
    /// dispatching or revalidating.
    pub outcomes_admission_timeout: u64,
    /// Requests whose execution deadline expired after confirmation.
    /// The operation may still converge idempotently on retry.
    pub outcomes_execution_timeout: u64,
    /// Requests rejected immediately by a full admission bound.
    pub outcomes_capacity: u64,
    /// Requests denied by genuine authorization checks.
    pub outcomes_denied: u64,
    /// Requests rejected for a missing/invalid session.
    pub outcomes_authentication_required: u64,
    /// Requests failed by operational unavailability (authority, store,
    /// worker or execution failures) rather than authorization.
    pub outcomes_unavailable: u64,
}

/// Point-in-time deployment totals. No repository or session labels are
/// collected. A snapshot cannot authorize access or reserve capacity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct RepositoryRuntimeSnapshot {
    /// Entries waiting for or performing a physical open.
    pub opening: usize,
    /// Managed entries available for reuse, including busy ones.
    pub ready: usize,
    /// Entries being retired, still charged against capacity.
    pub draining: usize,
    /// Dedicated workers that have not yet been reaped.
    pub active_workers: usize,
    /// Requests awaiting an opening or revalidation in the supervisor.
    pub admitted_waiters: usize,
    /// Active service turns, including FIFO waits, final authorization and
    /// dispatched work still owned after caller cancellation. This overlaps
    /// admitted_waiters and must not be added to it.
    pub admitted_inspections: usize,
    /// Remaining entry capacity.
    pub available_repository_slots: usize,
    /// Remaining concurrent physical opening capacity.
    pub available_opening_slots: usize,
    /// Admission has closed and cleanup is in progress.
    pub closing: bool,
    /// Aggregate service diagnostics. Zero in supervisor-origin snapshots;
    /// `PersonalRepositoryService::metrics` overlays the live counters.
    pub diagnostics: AccessDiagnostics,
}

/// Payload-free runtime failure.
///
/// Static messages only. No path, identifier, credential, driver error or
/// source chain is exposed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RepositoryRuntimeError {
    /// A configured limit or deadline is unusable.
    InvalidConfiguration,
    /// The deployment does not match the runtime.
    ConfigurationMismatch,
    /// The trusted association does not match the managed entry.
    AssociationMismatch,
    /// Physical or internal verification failed.
    VerificationFailed,
    /// A bound is full.
    CapacityExceeded,
    /// The admission deadline expired.
    AdmissionTimeout,
    /// The repository has an active owner.
    RepositoryBusy,
    /// The repository is missing or unreadable.
    RepositoryUnavailable,
    /// A worker or thread could not be created.
    WorkerUnavailable,
    /// A worker died unexpectedly.
    WorkerFailed,
    /// A completion belongs to an older generation or runtime.
    StaleGeneration,
    /// The runtime is stopping.
    RuntimeStopping,
    /// The runtime is closed.
    RuntimeClosed,
    /// No further generation can be assigned.
    GenerationExhausted,
}

impl fmt::Display for RepositoryRuntimeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidConfiguration => "the repository runtime configuration is invalid",
            Self::ConfigurationMismatch => "the deployment does not match the repository runtime",
            Self::AssociationMismatch => "the repository association does not match",
            Self::VerificationFailed => "repository verification failed",
            Self::CapacityExceeded => "repository runtime capacity is exhausted",
            Self::AdmissionTimeout => "repository admission timed out",
            Self::RepositoryBusy => "the repository is busy",
            Self::RepositoryUnavailable => "the repository is unavailable",
            Self::WorkerUnavailable => "a repository worker is unavailable",
            Self::WorkerFailed => "a repository worker failed",
            Self::StaleGeneration => "the repository event is stale",
            Self::RuntimeStopping => "the repository runtime is stopping",
            Self::RuntimeClosed => "the repository runtime is closed",
            Self::GenerationExhausted => "the repository generation is exhausted",
        })
    }
}

impl std::error::Error for RepositoryRuntimeError {}

/// Only counts and the absolute shutdown deadline cross the registry
/// boundary. Do not hold this lock over I/O, channel sends or awaits.
#[derive(Default)]
struct Activity {
    active: HashMap<String, usize>,
    closing: Option<Instant>,
}

struct Lifecycle {
    state: Mutex<Activity>,
    finished: tokio::sync::watch::Sender<bool>,
}

impl Lifecycle {
    fn lock(&self) -> std::sync::MutexGuard<'_, Activity> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

/// Covers FIFO waiting through final authorization, including the interval
/// when a cancelled caller's worker is still using the connection.
pub(super) struct ActivityGuard {
    key: String,
    lifecycle: Arc<Lifecycle>,
    ingress: SyncSender<RuntimeEvent>,
}

impl Drop for ActivityGuard {
    fn drop(&mut self) {
        let mut state = self.lifecycle.lock();
        let count = state
            .active
            .get_mut(&self.key)
            .expect("registered activity");
        *count -= 1;
        if *count == 0 {
            state.active.remove(&self.key);
            drop(state);
            // A full channel already guarantees a supervisor wakeup.
            let _ = self.ingress.try_send(RuntimeEvent::Wake);
        }
    }
}

/// One managed repository runtime for one trusted deployment.
///
/// Dropping it initiates supervisor termination and closes admission. Cleanup
/// ownership stays with the supervisor even if the bounded teardown wait
/// expires.
pub(crate) struct RepositoryRuntime {
    ingress: SyncSender<RuntimeEvent>,
    lifecycle: Arc<Lifecycle>,
    reservations: Arc<AdmissionReservations>,
    admission_timeout: Duration,
    shutdown_timeout: Duration,
    stopped: Mutex<Option<Receiver<()>>>,
    supervisor: Mutex<Option<JoinHandle<()>>>,
    #[cfg(test)]
    fail_next_spawn: Arc<AtomicBool>,
}

impl RepositoryRuntime {
    /// One runtime per trusted deployment.
    pub(crate) fn new(
        deployment: DeploymentRoot,
        config: RepositoryRuntimeConfig,
    ) -> Result<Self, RepositoryRuntimeError> {
        config.validate()?;
        let (ingress_sender, ingress_receiver) = mpsc::sync_channel(EVENT_QUEUE_CAPACITY);
        let (stopped_sender, stopped_receiver) = mpsc::channel();
        let lifecycle = Arc::new(Lifecycle {
            state: Mutex::new(Activity::default()),
            finished: tokio::sync::watch::channel(false).0,
        });
        let reservations = AdmissionReservations::new(config.global_admission());
        let admission_timeout = config.admission_timeout;
        let shutdown_timeout = config.shutdown_timeout;
        #[cfg(test)]
        let fail_next_spawn = Arc::new(AtomicBool::new(false));
        let supervisor = spawn_supervisor(
            deployment,
            config,
            ingress_sender.clone(),
            ingress_receiver,
            lifecycle.clone(),
            stopped_sender,
            #[cfg(test)]
            fail_next_spawn.clone(),
        )?;
        Ok(Self {
            ingress: ingress_sender,
            lifecycle,
            reservations,
            admission_timeout,
            shutdown_timeout,
            stopped: Mutex::new(Some(stopped_receiver)),
            supervisor: Mutex::new(Some(supervisor)),
            #[cfg(test)]
            fail_next_spawn,
        })
    }

    pub(super) fn is_closing(&self) -> bool {
        self.lifecycle.lock().closing.is_some()
    }

    pub(super) fn admit(&self, key: &str) -> Result<ActivityGuard, RepositoryRuntimeError> {
        let mut state = self.lifecycle.lock();
        if state.closing.is_some() {
            return Err(RepositoryRuntimeError::RuntimeStopping);
        }
        *state.active.entry(key.to_owned()).or_default() += 1;
        Ok(ActivityGuard {
            key: key.to_owned(),
            lifecycle: self.lifecycle.clone(),
            ingress: self.ingress.clone(),
        })
    }

    fn begin_shutdown(&self) -> Instant {
        let deadline = *self
            .lifecycle
            .lock()
            .closing
            .get_or_insert_with(|| Instant::now() + self.shutdown_timeout);
        let _ = self.ingress.try_send(RuntimeEvent::Wake);
        deadline
    }

    pub(super) async fn shutdown(&self) -> bool {
        let deadline = self.begin_shutdown();
        let mut finished = self.lifecycle.finished.subscribe();
        if *finished.borrow() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        let result =
            tokio::time::timeout_at(deadline.into(), finished.wait_for(|done| *done)).await;
        matches!(result, Ok(Ok(_)))
    }

    /// Ensures one managed open entry for the caller's own active repository.
    ///
    /// The receipt proves opening coordination only. Authorization remains
    /// with `PersonalRepositoryService`.
    pub(crate) async fn ensure_open(
        &self,
        binding: VerifiedRepositoryBinding,
    ) -> Result<RepositoryOpenReceipt, RepositoryRuntimeError> {
        let _activity = self.admit(binding.repository_id())?;
        self.submit(binding, None).await
    }

    pub(super) async fn submit(
        &self,
        binding: VerifiedRepositoryBinding,
        inspection: Option<Inspection>,
    ) -> Result<RepositoryOpenReceipt, RepositoryRuntimeError> {
        let deadline = inspection.as_ref().map_or_else(
            || Instant::now() + self.admission_timeout,
            |op| op.admission_deadline,
        );
        // The global budget is reserved before anything enters ingress, so
        // queued and supervisor-held callers share one checked limit.
        let mut reservation = self
            .reservations
            .try_reserve()
            .ok_or(RepositoryRuntimeError::CapacityExceeded)?;
        let (response, receiver) = tokio::sync::oneshot::channel();
        reservation.inspection = inspection;
        let event = RuntimeEvent::EnsureOpen {
            binding,
            response,
            deadline,
            reservation,
        };
        match self.ingress.try_send(event) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Full(_)) => {
                return Err(RepositoryRuntimeError::CapacityExceeded)
            }
            Err(mpsc::TrySendError::Disconnected(_)) => {
                return Err(RepositoryRuntimeError::RuntimeClosed)
            }
        }
        match receiver.await {
            Ok(result) => result,
            Err(_) => Err(RepositoryRuntimeError::RuntimeClosed),
        }
    }

    /// MVP-03B: submits one inspection to an already-open entry by
    /// repository id, for the sessionless indexing principal. The entry
    /// must already be open (an owner session opened it); otherwise this
    /// fails with `RepositoryUnavailable` and the caller retries later.
    pub(super) async fn submit_existing(
        &self,
        repository_id: String,
        inspection: Inspection,
    ) -> Result<RepositoryOpenReceipt, RepositoryRuntimeError> {
        let deadline = inspection.admission_deadline;
        let mut reservation = self
            .reservations
            .try_reserve()
            .ok_or(RepositoryRuntimeError::CapacityExceeded)?;
        let (response, receiver) = tokio::sync::oneshot::channel();
        reservation.inspection = Some(inspection);
        let event = RuntimeEvent::EnsureOpenExisting {
            repository_id,
            response,
            deadline,
            reservation,
        };
        match self.ingress.try_send(event) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Full(_)) => {
                return Err(RepositoryRuntimeError::CapacityExceeded)
            }
            Err(mpsc::TrySendError::Disconnected(_)) => {
                return Err(RepositoryRuntimeError::RuntimeClosed)
            }
        }
        match receiver.await {
            Ok(result) => result,
            Err(_) => Err(RepositoryRuntimeError::RuntimeClosed),
        }
    }

    /// A coherent aggregate snapshot.
    pub(crate) async fn snapshot(
        &self,
    ) -> Result<RepositoryRuntimeSnapshot, RepositoryRuntimeError> {
        let (response, receiver) = tokio::sync::oneshot::channel();
        match self.ingress.try_send(RuntimeEvent::Snapshot { response }) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Full(_)) => {
                return Err(RepositoryRuntimeError::CapacityExceeded)
            }
            Err(mpsc::TrySendError::Disconnected(_)) => {
                return Err(RepositoryRuntimeError::RuntimeClosed)
            }
        }
        match receiver.await {
            Ok(snapshot) => Ok(snapshot),
            Err(_) => Err(RepositoryRuntimeError::RuntimeClosed),
        }
    }

    /// Private deterministic test retirement of one managed entry.
    #[cfg(test)]
    pub(super) async fn retire_entry(
        &self,
        receipt: &RepositoryOpenReceipt,
    ) -> Result<(), RepositoryRuntimeError> {
        let (response, receiver) = tokio::sync::oneshot::channel();
        let event = RuntimeEvent::Retire {
            receipt: receipt.duplicate(),
            response,
        };
        match self.ingress.try_send(event) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Full(_)) => {
                return Err(RepositoryRuntimeError::CapacityExceeded)
            }
            Err(mpsc::TrySendError::Disconnected(_)) => {
                return Err(RepositoryRuntimeError::RuntimeClosed)
            }
        }
        match receiver.await {
            Ok(result) => result,
            Err(_) => Err(RepositoryRuntimeError::RuntimeClosed),
        }
    }

    /// Private test seam: force the next worker spawn to fail once.
    #[cfg(test)]
    pub(super) fn fail_next_spawn(&self) {
        self.fail_next_spawn.store(true, Ordering::SeqCst);
    }

    /// Private test observation: global admission slots currently held.
    #[cfg(test)]
    pub(super) fn in_flight_reservations(&self) -> usize {
        self.reservations.in_flight()
    }

    /// Private test seam: deliver one delayed completion for an old generation.
    #[cfg(test)]
    pub(super) async fn inject_stale_completion(
        &self,
        receipt: &RepositoryOpenReceipt,
    ) -> Result<(), RepositoryRuntimeError> {
        let (response, receiver) = tokio::sync::oneshot::channel();
        let event = RuntimeEvent::InjectStale {
            receipt: receipt.duplicate(),
            response,
        };
        match self.ingress.try_send(event) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Full(_)) => {
                return Err(RepositoryRuntimeError::CapacityExceeded)
            }
            Err(mpsc::TrySendError::Disconnected(_)) => {
                return Err(RepositoryRuntimeError::RuntimeClosed)
            }
        }
        match receiver.await {
            Ok(result) => result,
            Err(_) => Err(RepositoryRuntimeError::RuntimeClosed),
        }
    }
}

impl Drop for RepositoryRuntime {
    fn drop(&mut self) {
        let deadline = self.begin_shutdown();
        let stopped = self
            .stopped
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        let finished = match stopped {
            Some(receiver) => receiver
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .is_ok(),
            None => false,
        };
        if finished {
            let handle = self
                .supervisor
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take();
            if let Some(handle) = handle {
                let _ = handle.join();
            }
        }
        // On timeout the supervisor keeps cleanup ownership; the handle is
        // detached rather than awaited past the bounded deadline.
    }
}

#[cfg(test)]
mod runtime_seams {
    // Seams are declared on the types above so they stay private to the
    // runtime module tree.
}
