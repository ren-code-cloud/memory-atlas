//! Supervisor thread, registry state and generations (MA-IMP-05A-2C-2A).
//!
//! Exactly one supervisor owns the registry map, reservations, deadlines,
//! notification lists and worker joins. It never performs filesystem or
//! SQLite work and never holds its state across I/O.
//!
//! Corrective revision MA-IMP-05A-2C-2A-R1: every waiter is settled exactly
//! once, absolute deadlines are enforced before every success, worker command
//! channels are handled explicitly, and revalidation completions cannot
//! satisfy callers admitted after the request.

use std::collections::HashMap;
#[cfg(test)]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ma_identity::{DeploymentRoot, VerifiedRepositoryBinding};
use tokio::sync::oneshot;

use super::super::access::map_repository_error;
use super::super::RepositoryAccessError;
use super::worker::{spawn_worker, WorkerCommand, WorkerEvent, WorkerHandle};
use super::{
    AdmissionReservation, Association, RepositoryOpenReceipt, RepositoryRuntimeConfig,
    RepositoryRuntimeError, RepositoryRuntimeSnapshot,
};

/// Process-unique runtime identity.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct RuntimeIdentity(u64);

static NEXT_RUNTIME: AtomicU64 = AtomicU64::new(1);

impl RuntimeIdentity {
    fn generate() -> Self {
        Self(NEXT_RUNTIME.fetch_add(1, Ordering::Relaxed))
    }

    #[cfg(test)]
    pub(super) fn raw(self) -> u64 {
        self.0
    }
}

/// Everything the supervisor can receive.
pub(super) enum RuntimeEvent {
    EnsureOpen {
        binding: VerifiedRepositoryBinding,
        response: oneshot::Sender<Result<RepositoryOpenReceipt, RepositoryRuntimeError>>,
        deadline: Instant,
        /// One checked global admission slot, held until the caller settles.
        reservation: AdmissionReservation,
    },
    /// MVP-03B: dispatch to an already-open entry by repository id. Used by
    /// the server-owned indexing principal, which holds no session and
    /// therefore cannot resolve a fresh binding.
    EnsureOpenExisting {
        repository_id: String,
        response: oneshot::Sender<Result<RepositoryOpenReceipt, RepositoryRuntimeError>>,
        deadline: Instant,
        reservation: AdmissionReservation,
    },
    Snapshot {
        response: oneshot::Sender<RepositoryRuntimeSnapshot>,
    },
    Retire {
        receipt: RepositoryOpenReceipt,
        response: oneshot::Sender<Result<(), RepositoryRuntimeError>>,
    },
    InjectStale {
        receipt: RepositoryOpenReceipt,
        response: oneshot::Sender<Result<(), RepositoryRuntimeError>>,
    },
    Worker(WorkerEvent),
    Wake,
}

/// One caller reservation.
struct Waiter {
    response: oneshot::Sender<Result<RepositoryOpenReceipt, RepositoryRuntimeError>>,
    /// Admission deadline, extended to the execution deadline for the one
    /// inspection waiter once its worker execution starts
    /// (MA-RUNTIME-R1). Other waiters sharing the entry keep their own
    /// admission deadlines.
    deadline: Instant,
    /// Admission sequence for ready-revalidation batching; zero while opening.
    sequence: u64,
    /// True when this waiter's inspection drives the in-flight command.
    execution: bool,
    /// Global admission slot, released exactly once when this waiter drops.
    _reservation: AdmissionReservation,
}

/// Per-entry lifecycle.
enum Phase {
    Opening { waiters: Vec<Waiter> },
    Ready { pending: Vec<Waiter> },
    Draining,
}

/// One managed registry entry.
struct Entry {
    association: Association,
    generation: u64,
    /// Callers currently admitted to this key, including the initiator.
    admitted: usize,
    /// The trusted binding, retained only while opening.
    binding: Option<VerifiedRepositoryBinding>,
    worker: Option<WorkerHandle>,
    /// A command that could not be delivered yet because the worker channel
    /// was full. It is retried; it is never silently dropped.
    pending_command: Option<WorkerCommand>,
    /// One physical opening is charged from dispatch until completion event.
    opening_charged: bool,
    phase: Phase,
    idle_since: Option<Instant>,
    /// Next ready-revalidation admission sequence.
    next_sequence: u64,
    /// Highest sequence covered by the in-flight revalidation request.
    revalidation_in_flight: Option<u64>,
}

impl Entry {
    fn take_waiters(&mut self) -> Vec<Waiter> {
        match &mut self.phase {
            Phase::Opening { waiters } => std::mem::take(waiters),
            Phase::Ready { pending } => std::mem::take(pending),
            Phase::Draining => Vec::new(),
        }
    }
}

/// The owning supervisor state. Only this thread mutates it.
pub(super) struct Supervisor {
    identity: RuntimeIdentity,
    deployment: DeploymentRoot,
    config: RepositoryRuntimeConfig,
    events: SyncSender<RuntimeEvent>,
    entries: HashMap<String, Entry>,
    physical_openings: usize,
    active_workers: usize,
    admitted_total: usize,
    next_generation: u64,
    #[cfg(test)]
    fail_next_spawn: Arc<AtomicBool>,
}

/// Starts the single supervisor thread.
pub(super) fn spawn_supervisor(
    deployment: DeploymentRoot,
    config: RepositoryRuntimeConfig,
    events: SyncSender<RuntimeEvent>,
    receiver: Receiver<RuntimeEvent>,
    lifecycle: Arc<super::Lifecycle>,
    stopped: Sender<()>,
    #[cfg(test)] fail_next_spawn: Arc<AtomicBool>,
) -> Result<JoinHandle<()>, RepositoryRuntimeError> {
    let supervisor = Supervisor {
        identity: RuntimeIdentity::generate(),
        deployment,
        config,
        events,
        entries: HashMap::new(),
        physical_openings: 0,
        active_workers: 0,
        admitted_total: 0,
        next_generation: 1,
        #[cfg(test)]
        fail_next_spawn,
    };
    std::thread::Builder::new()
        .name("ma-repository-supervisor".to_owned())
        .spawn(move || supervisor.run(receiver, lifecycle, stopped))
        .map_err(|_| RepositoryRuntimeError::WorkerUnavailable)
}

/// Settles a batch of waiters exactly once and returns how many were settled.
///
/// An expired caller always receives `AdmissionTimeout`, never a late success.
fn settle_waiters(
    waiters: Vec<Waiter>,
    identity: RuntimeIdentity,
    success: Option<(&str, u64, &Association)>,
    failure: Option<RepositoryRuntimeError>,
) -> usize {
    let now = Instant::now();
    let mut settled = 0;
    for waiter in waiters {
        settled += 1;
        if waiter.response.is_closed() {
            continue;
        }
        if waiter.deadline <= now {
            let _ = waiter
                .response
                .send(Err(RepositoryRuntimeError::AdmissionTimeout));
            continue;
        }
        match (success, failure) {
            (Some((key, generation, association)), _) => {
                let receipt = RepositoryOpenReceipt::new(
                    identity,
                    key.to_owned(),
                    generation,
                    association.clone(),
                );
                let _ = waiter.response.send(Ok(receipt));
            }
            (None, Some(error)) => {
                let _ = waiter.response.send(Err(error));
            }
            (None, None) => {
                let _ = waiter
                    .response
                    .send(Err(RepositoryRuntimeError::RuntimeClosed));
            }
        }
    }
    settled
}

/// Splits waiters into live ones and settles closed or expired ones.
fn filter_live(waiters: Vec<Waiter>) -> (Vec<Waiter>, usize) {
    let now = Instant::now();
    let mut live = Vec::new();
    let mut settled = 0;
    for waiter in waiters {
        if waiter.response.is_closed() {
            settled += 1;
            continue;
        }
        if waiter.deadline <= now {
            settled += 1;
            let _ = waiter
                .response
                .send(Err(RepositoryRuntimeError::AdmissionTimeout));
            continue;
        }
        live.push(waiter);
    }
    (live, settled)
}

impl Supervisor {
    fn run(
        mut self,
        events: Receiver<RuntimeEvent>,
        lifecycle: Arc<super::Lifecycle>,
        stopped: Sender<()>,
    ) {
        loop {
            if self.update_lifecycle(&lifecycle, Instant::now()) {
                self.shutdown(&events, &lifecycle);
                break;
            }
            let received = match self.next_deadline() {
                Some(deadline) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    match events.recv_timeout(remaining) {
                        Ok(event) => Some(event),
                        Err(RecvTimeoutError::Timeout) => None,
                        Err(RecvTimeoutError::Disconnected) => {
                            self.shutdown(&events, &lifecycle);
                            break;
                        }
                    }
                }
                None => match events.recv() {
                    Ok(event) => Some(event),
                    Err(_) => {
                        self.shutdown(&events, &lifecycle);
                        break;
                    }
                },
            };
            match received {
                Some(RuntimeEvent::EnsureOpen {
                    binding,
                    response,
                    deadline,
                    reservation,
                }) => {
                    self.prune_departed();
                    self.ensure_open(binding, response, deadline, reservation)
                }
                Some(RuntimeEvent::EnsureOpenExisting {
                    repository_id,
                    response,
                    deadline,
                    reservation,
                }) => {
                    self.prune_departed();
                    self.ensure_open_existing(repository_id, response, deadline, reservation)
                }
                Some(RuntimeEvent::Snapshot { response }) => {
                    self.prune_departed();
                    let _ = response.send(self.snapshot(&lifecycle));
                }
                Some(RuntimeEvent::Retire { receipt, response }) => {
                    self.prune_departed();
                    let result = self.retire(&receipt);
                    let _ = response.send(result);
                }
                Some(RuntimeEvent::InjectStale { receipt, response }) => {
                    self.prune_departed();
                    self.handle_opened(receipt.key.clone(), receipt.generation, Ok(()));
                    let _ = response.send(Ok(()));
                }
                Some(RuntimeEvent::Worker(event)) => {
                    self.prune_departed();
                    self.handle_worker(event)
                }
                Some(RuntimeEvent::Wake) => self.prune_departed(),
                None => {
                    self.prune_departed();
                    self.expire_waiters()
                }
            }
            self.dispatch_reserved();
            self.service_pending_commands();
        }
        lifecycle.finished.send_replace(true);
        let _ = stopped.send(());
    }

    /// Decide eviction under the admission lock. Actual sends and joins
    /// happen after releasing it. A worker retains its slot until reaped.
    fn update_lifecycle(&mut self, lifecycle: &super::Lifecycle, now: Instant) -> bool {
        let state = lifecycle.lock();
        if state.closing.is_some() && state.active.is_empty() {
            return true;
        }
        for (key, entry) in &mut self.entries {
            if !matches!(&entry.phase,Phase::Ready{pending} if pending.is_empty())
                || entry.admitted != 0
                || entry.revalidation_in_flight.is_some()
                || entry.pending_command.is_some()
                || state.active.contains_key(key)
            {
                entry.idle_since = None;
                continue;
            }
            let since = *entry.idle_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= self.config.idle_timeout {
                entry.idle_since = None;
                entry.phase = Phase::Draining;
                entry.pending_command = Some(WorkerCommand::Retire);
            }
        }
        drop(state);
        self.service_pending_commands();
        false
    }

    /// Reconciles callers that dropped their response receiver without an
    /// event. Runs whenever the supervisor wakes; never blocks.
    fn prune_departed(&mut self) {
        let mut departed_total = 0usize;
        let mut remove = Vec::new();
        for (key, entry) in self.entries.iter_mut() {
            let mut departed = 0usize;
            match &mut entry.phase {
                Phase::Opening { waiters } => {
                    let before = waiters.len();
                    waiters.retain(|waiter| !waiter.response.is_closed());
                    departed = before - waiters.len();
                    if waiters.is_empty() && entry.worker.is_none() {
                        remove.push(key.clone());
                    }
                }
                Phase::Ready { pending } => {
                    let before = pending.len();
                    pending.retain(|waiter| !waiter.response.is_closed());
                    departed = before - pending.len();
                }
                Phase::Draining => {}
            }
            entry.admitted = entry.admitted.saturating_sub(departed);
            departed_total += departed;
        }
        self.admitted_total = self.admitted_total.saturating_sub(departed_total);
        for key in remove {
            self.entries.remove(&key);
        }
    }

    fn next_deadline(&self) -> Option<Instant> {
        let mut earliest: Option<Instant> = None;
        for entry in self.entries.values() {
            if let Some(since) = entry.idle_since {
                let deadline = since + self.config.idle_timeout;
                earliest = Some(earliest.map_or(deadline, |current| current.min(deadline)));
            }
            let waiters = match &entry.phase {
                Phase::Opening { waiters } => waiters.as_slice(),
                Phase::Ready { pending } => pending.as_slice(),
                Phase::Draining => continue,
            };
            for waiter in waiters {
                earliest = Some(match earliest {
                    Some(current) if current <= waiter.deadline => current,
                    _ => waiter.deadline,
                });
            }
        }
        earliest
    }

    fn ensure_open(
        &mut self,
        binding: VerifiedRepositoryBinding,
        response: oneshot::Sender<Result<RepositoryOpenReceipt, RepositoryRuntimeError>>,
        deadline: Instant,
        reservation: AdmissionReservation,
    ) {
        if !binding.is_bound_to_deployment(self.deployment.path()) {
            let _ = response.send(Err(RepositoryRuntimeError::ConfigurationMismatch));
            return;
        }
        if deadline <= Instant::now() {
            let _ = response.send(Err(RepositoryRuntimeError::AdmissionTimeout));
            return;
        }
        let association = Association::capture(&binding);
        let key = binding.repository_id().to_owned();
        let mut waiter = Waiter {
            response,
            deadline,
            sequence: 0,
            execution: false,
            _reservation: reservation,
        };

        let mut revalidate = false;
        let mut inspection = None;
        if let Some(entry) = self.entries.get_mut(&key) {
            if !entry.association.matches(&binding) {
                let _ = waiter
                    .response
                    .send(Err(RepositoryRuntimeError::AssociationMismatch));
                return;
            }
            if entry.admitted >= self.config.max_operations_per_repository {
                let _ = waiter
                    .response
                    .send(Err(RepositoryRuntimeError::CapacityExceeded));
                return;
            }
            // A managed command always needs its own confirmation. Never
            // merge one into an unrelated opening or revalidation batch.
            if waiter._reservation.inspection.is_some()
                && (matches!(entry.phase, Phase::Opening { .. })
                    || entry.revalidation_in_flight.is_some())
            {
                let _ = waiter
                    .response
                    .send(Err(RepositoryRuntimeError::RepositoryBusy));
                return;
            }
            match &mut entry.phase {
                Phase::Opening { waiters } => {
                    // A rejoining caller revives an entry whose earlier callers
                    // left. It is served by the same opening.
                    waiters.push(waiter);
                    entry.admitted += 1;
                    self.admitted_total += 1;
                }
                Phase::Ready { pending } => {
                    entry.idle_since = None;
                    waiter.sequence = entry.next_sequence;
                    entry.next_sequence = entry.next_sequence.saturating_add(1);
                    inspection = waiter._reservation.inspection.take();
                    waiter.execution = inspection.is_some();
                    pending.push(waiter);
                    entry.admitted += 1;
                    self.admitted_total += 1;
                    if entry.revalidation_in_flight.is_none() {
                        // Cover every caller admitted so far with one request.
                        entry.revalidation_in_flight = Some(entry.next_sequence.saturating_sub(1));
                        revalidate = true;
                    }
                }
                Phase::Draining => {
                    let _ = waiter
                        .response
                        .send(Err(RepositoryRuntimeError::RepositoryBusy));
                }
            }
        } else {
            if self.entries.len() >= self.config.max_repositories {
                let _ = waiter
                    .response
                    .send(Err(RepositoryRuntimeError::CapacityExceeded));
                return;
            }
            let generation = match self.next_generation.checked_add(1) {
                Some(next) => {
                    let current = self.next_generation;
                    self.next_generation = next;
                    current
                }
                None => {
                    let _ = waiter
                        .response
                        .send(Err(RepositoryRuntimeError::GenerationExhausted));
                    return;
                }
            };
            self.entries.insert(
                key.clone(),
                Entry {
                    association,
                    generation,
                    admitted: 1,
                    binding: Some(binding),
                    worker: None,
                    pending_command: None,
                    opening_charged: false,
                    idle_since: None,
                    phase: Phase::Opening {
                        waiters: vec![waiter],
                    },
                    next_sequence: 1,
                    revalidation_in_flight: None,
                },
            );
            self.admitted_total += 1;
        }
        if revalidate {
            self.queue_command(&key, WorkerCommand::Revalidate(inspection));
        }
    }

    /// MVP-03B: admits one inspection waiter to an already-Ready entry by
    /// repository id, without a binding value. The worker revalidates the
    /// physical association before the job runs, exactly as for a
    /// binding-backed revalidation. A missing or still-opening entry is
    /// unavailable; an inspection is never merged into an unrelated batch.
    fn ensure_open_existing(
        &mut self,
        repository_id: String,
        response: oneshot::Sender<Result<RepositoryOpenReceipt, RepositoryRuntimeError>>,
        deadline: Instant,
        reservation: AdmissionReservation,
    ) {
        if deadline <= Instant::now() {
            let _ = response.send(Err(RepositoryRuntimeError::AdmissionTimeout));
            return;
        }
        let mut waiter = Waiter {
            response,
            deadline,
            sequence: 0,
            execution: false,
            _reservation: reservation,
        };
        let Some(entry) = self.entries.get_mut(&repository_id) else {
            let _ = waiter
                .response
                .send(Err(RepositoryRuntimeError::RepositoryUnavailable));
            return;
        };
        if entry.admitted >= self.config.max_operations_per_repository {
            let _ = waiter
                .response
                .send(Err(RepositoryRuntimeError::CapacityExceeded));
            return;
        }
        if waiter._reservation.inspection.is_some()
            && (matches!(entry.phase, Phase::Opening { .. })
                || entry.revalidation_in_flight.is_some())
        {
            let _ = waiter
                .response
                .send(Err(RepositoryRuntimeError::RepositoryBusy));
            return;
        }
        let mut inspection = None;
        let mut revalidate = false;
        match &mut entry.phase {
            Phase::Ready { pending } => {
                entry.idle_since = None;
                waiter.sequence = entry.next_sequence;
                entry.next_sequence = entry.next_sequence.saturating_add(1);
                inspection = waiter._reservation.inspection.take();
                waiter.execution = inspection.is_some();
                pending.push(waiter);
                entry.admitted += 1;
                self.admitted_total += 1;
                if entry.revalidation_in_flight.is_none() {
                    entry.revalidation_in_flight = Some(entry.next_sequence.saturating_sub(1));
                    revalidate = true;
                }
            }
            Phase::Opening { .. } | Phase::Draining => {
                let _ = waiter
                    .response
                    .send(Err(RepositoryRuntimeError::RepositoryBusy));
            }
        }
        if revalidate {
            self.queue_command(&repository_id, WorkerCommand::Revalidate(inspection));
        }
    }

    /// Dispatches reserved entries while physical opening capacity remains.
    fn dispatch_reserved(&mut self) {
        while self.physical_openings < self.config.max_concurrent_openings {
            let mut candidates: Vec<(u64, String)> = self
                .entries
                .iter()
                .filter(|(_, entry)| {
                    entry.worker.is_none() && matches!(entry.phase, Phase::Opening { .. })
                })
                .map(|(key, entry)| (entry.generation, key.clone()))
                .collect();
            candidates.sort();
            let Some((_, key)) = candidates.into_iter().next() else {
                break;
            };
            // Enforce monotonic expiry before dispatch.
            if !self.expire_entry(&key) {
                continue;
            }
            self.dispatch(&key);
        }
    }

    /// Expires one entry's waiters. Returns true when a worker is still needed.
    fn expire_entry(&mut self, key: &str) -> bool {
        let Some(entry) = self.entries.get_mut(key) else {
            return false;
        };
        let waiters = entry.take_waiters();
        let (live, settled) = filter_live(waiters);
        entry.admitted = entry.admitted.saturating_sub(settled);
        self.admitted_total = self.admitted_total.saturating_sub(settled);
        let keep = match &mut entry.phase {
            Phase::Opening { waiters } => {
                *waiters = live;
                !waiters.is_empty()
            }
            Phase::Ready { pending } => {
                *pending = live;
                true
            }
            Phase::Draining => false,
        };
        if !keep && entry.worker.is_none() {
            self.entries.remove(key);
            return false;
        }
        keep
    }

    fn dispatch(&mut self, key: &str) {
        let Some(entry) = self.entries.get_mut(key) else {
            return;
        };
        let generation = entry.generation;
        let Some(binding) = entry.binding.take() else {
            return;
        };
        let deployment = self.deployment.clone();
        let events = self.events.clone();
        #[cfg(test)]
        let gate = self.config.worker_gate.clone();
        #[cfg(test)]
        let forced_failure = self.fail_next_spawn.swap(false, Ordering::SeqCst);
        #[cfg(not(test))]
        let forced_failure = false;

        let spawned = if forced_failure {
            Err(std::io::Error::other("test-only spawn failure"))
        } else {
            spawn_worker(
                key.to_owned(),
                generation,
                deployment,
                events,
                #[cfg(test)]
                gate,
            )
        };
        match spawned {
            Ok(handle) => {
                let commands = handle.commands.clone();
                entry.worker = Some(handle);
                entry.opening_charged = true;
                self.physical_openings += 1;
                self.active_workers += 1;
                let inspection = match &mut entry.phase {
                    Phase::Opening { waiters } => waiters.first_mut().and_then(|w| {
                        let taken = w._reservation.inspection.take();
                        w.execution = taken.is_some();
                        taken
                    }),
                    _ => None,
                };
                match commands.try_send(WorkerCommand::Open {
                    binding,
                    inspection,
                }) {
                    Ok(()) => {}
                    Err(TrySendError::Full(command)) => {
                        if let Some(entry) = self.entries.get_mut(key) {
                            entry.pending_command = Some(command);
                        }
                    }
                    Err(TrySendError::Disconnected(_)) => {
                        self.handle_failed(key, generation);
                    }
                }
            }
            Err(_) => {
                let mut entry = self.entries.remove(key).expect("reserved entry");
                let waiters = entry.take_waiters();
                let settled = settle_waiters(
                    waiters,
                    self.identity,
                    None,
                    Some(RepositoryRuntimeError::WorkerUnavailable),
                );
                self.admitted_total = self.admitted_total.saturating_sub(settled);
            }
        }
    }

    fn queue_command(&mut self, key: &str, command: WorkerCommand) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.pending_command = Some(command);
        }
    }

    /// Retries queued worker commands. A disconnected channel is an explicit
    /// worker failure, never a silently lost command.
    fn service_pending_commands(&mut self) {
        let keys: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.pending_command.is_some())
            .map(|(key, _)| key.clone())
            .collect();
        let mut disconnected = Vec::new();
        for key in keys {
            let Some(entry) = self.entries.get_mut(&key) else {
                continue;
            };
            let Some(command) = entry.pending_command.take() else {
                continue;
            };
            let Some(worker) = entry.worker.as_ref() else {
                continue;
            };
            match worker.commands.try_send(command) {
                Ok(()) => {}
                Err(TrySendError::Full(command)) => {
                    entry.pending_command = Some(command);
                }
                Err(TrySendError::Disconnected(_)) => {
                    disconnected.push((key.clone(), entry.generation));
                }
            }
        }
        for (key, generation) in disconnected {
            self.handle_failed(&key, generation);
        }
    }

    fn handle_worker(&mut self, event: WorkerEvent) {
        match event {
            WorkerEvent::Opened {
                key,
                generation,
                result,
            } => self.handle_opened(key, generation, result),
            WorkerEvent::Revalidated {
                key,
                generation,
                result,
            } => self.handle_revalidated(key, generation, result),
            WorkerEvent::Skipped { key, generation } => {
                // Never report a cancelled confirmation as verified. No new
                // service turn can be enqueued until this event was sent.
                if let Some(entry) = self.entries.get_mut(&key) {
                    if entry.generation == generation && matches!(entry.phase, Phase::Ready { .. })
                    {
                        entry.revalidation_in_flight = None;
                        let settled = settle_waiters(
                            entry.take_waiters(),
                            self.identity,
                            None,
                            Some(RepositoryRuntimeError::RepositoryBusy),
                        );
                        entry.admitted = entry.admitted.saturating_sub(settled);
                        self.admitted_total = self.admitted_total.saturating_sub(settled);
                    }
                }
            }
            WorkerEvent::ExecutionStarted {
                key,
                generation,
                execution_deadline,
            } => {
                if let Some(entry) = self.entries.get_mut(&key) {
                    if entry.generation == generation {
                        let waiters = match &mut entry.phase {
                            Phase::Opening { waiters } => waiters.as_mut_slice(),
                            Phase::Ready { pending } => pending.as_mut_slice(),
                            Phase::Draining => &mut [],
                        };
                        for waiter in waiters.iter_mut().filter(|w| w.execution) {
                            if waiter.deadline < execution_deadline {
                                waiter.deadline = execution_deadline;
                            }
                        }
                    }
                }
            }
            WorkerEvent::Retired { key, generation } => self.handle_retired(&key, generation),
            WorkerEvent::Failed { key, generation } => self.handle_failed(&key, generation),
        }
    }

    fn handle_opened(
        &mut self,
        key: String,
        generation: u64,
        result: Result<(), crate::repository::RepositoryError>,
    ) {
        let Some(entry) = self.entries.get(&key) else {
            return;
        };
        if entry.generation != generation {
            return;
        }
        if matches!(entry.phase, Phase::Draining) && entry.opening_charged {
            self.physical_openings = self.physical_openings.saturating_sub(1);
            if let Some(entry) = self.entries.get_mut(&key) {
                entry.opening_charged = false;
            }
            return;
        }
        if entry.opening_charged {
            self.physical_openings = self.physical_openings.saturating_sub(1);
            if let Some(entry) = self.entries.get_mut(&key) {
                entry.opening_charged = false;
            }
        }
        let mut retire = false;
        {
            let Some(entry) = self.entries.get_mut(&key) else {
                return;
            };
            let waiters = entry.take_waiters();
            let (live, settled) = filter_live(waiters);
            entry.admitted = entry.admitted.saturating_sub(settled);
            self.admitted_total = self.admitted_total.saturating_sub(settled);
            match result {
                Ok(()) if !live.is_empty() => {
                    entry.phase = Phase::Ready {
                        pending: Vec::new(),
                    };
                    let association = entry.association.clone();
                    let settled = settle_waiters(
                        live,
                        self.identity,
                        Some((&key, generation, &association)),
                        None,
                    );
                    entry.admitted = entry.admitted.saturating_sub(settled);
                    self.admitted_total = self.admitted_total.saturating_sub(settled);
                }
                Ok(()) => {
                    // Every caller left: retire the unneeded worker.
                    entry.phase = Phase::Draining;
                    retire = true;
                }
                Err(error) => {
                    entry.phase = Phase::Draining;
                    let category = translate_repository_error(error);
                    let settled = settle_waiters(live, self.identity, None, Some(category));
                    entry.admitted = entry.admitted.saturating_sub(settled);
                    self.admitted_total = self.admitted_total.saturating_sub(settled);
                    retire = true;
                }
            }
        }
        if retire {
            self.queue_command(&key, WorkerCommand::Retire);
        }
    }

    fn handle_revalidated(
        &mut self,
        key: String,
        generation: u64,
        result: Result<(), crate::repository::RepositoryError>,
    ) {
        let Some(entry) = self.entries.get(&key) else {
            return;
        };
        if entry.generation != generation {
            return;
        }
        let mut retire = false;
        let mut request_again = false;
        {
            let Some(entry) = self.entries.get_mut(&key) else {
                return;
            };
            let Phase::Ready { pending } = &mut entry.phase else {
                return;
            };
            let covered = entry.revalidation_in_flight.take();
            let mut batch = Vec::new();
            let mut later = Vec::new();
            for waiter in pending.drain(..) {
                match covered {
                    Some(limit) if waiter.sequence <= limit => batch.push(waiter),
                    _ => later.push(waiter),
                }
            }
            let (batch, settled) = filter_live(batch);
            entry.admitted = entry.admitted.saturating_sub(settled);
            self.admitted_total = self.admitted_total.saturating_sub(settled);
            match result {
                Ok(()) => {
                    let association = entry.association.clone();
                    let settled = settle_waiters(
                        batch,
                        self.identity,
                        Some((&key, generation, &association)),
                        None,
                    );
                    entry.admitted = entry.admitted.saturating_sub(settled);
                    self.admitted_total = self.admitted_total.saturating_sub(settled);
                    if !later.is_empty() {
                        if let Phase::Ready { pending } = &mut entry.phase {
                            pending.extend(later);
                        }
                        entry.revalidation_in_flight = Some(entry.next_sequence.saturating_sub(1));
                        request_again = true;
                    }
                }
                Err(error) => {
                    let category = translate_repository_error(error);
                    let settled = settle_waiters(batch, self.identity, None, Some(category));
                    entry.admitted = entry.admitted.saturating_sub(settled);
                    self.admitted_total = self.admitted_total.saturating_sub(settled);
                    // Callers admitted after the request also fail closed.
                    let settled = settle_waiters(later, self.identity, None, Some(category));
                    entry.admitted = entry.admitted.saturating_sub(settled);
                    self.admitted_total = self.admitted_total.saturating_sub(settled);
                    entry.phase = Phase::Draining;
                    retire = true;
                }
            }
        }
        if retire {
            self.queue_command(&key, WorkerCommand::Retire);
        }
        if request_again {
            self.queue_command(&key, WorkerCommand::Revalidate(None));
        }
    }

    fn handle_retired(&mut self, key: &str, generation: u64) {
        let Some(entry) = self.entries.get(key) else {
            return;
        };
        if entry.generation != generation {
            return;
        }
        let mut entry = self.entries.remove(key).expect("retired entry");
        self.active_workers = self.active_workers.saturating_sub(1);
        let waiters = entry.take_waiters();
        let settled = settle_waiters(
            waiters,
            self.identity,
            None,
            Some(RepositoryRuntimeError::WorkerFailed),
        );
        self.admitted_total = self.admitted_total.saturating_sub(settled);
        if let Some(worker) = entry.worker.take() {
            let _ = worker.join.join();
        }
    }

    fn handle_failed(&mut self, key: &str, generation: u64) {
        let Some(entry) = self.entries.get(key) else {
            return;
        };
        if entry.generation != generation {
            return;
        }
        if entry.opening_charged {
            self.physical_openings = self.physical_openings.saturating_sub(1);
        }
        let mut entry = self.entries.remove(key).expect("failed entry");
        self.active_workers = self.active_workers.saturating_sub(1);
        let waiters = entry.take_waiters();
        let settled = settle_waiters(
            waiters,
            self.identity,
            None,
            Some(RepositoryRuntimeError::WorkerFailed),
        );
        self.admitted_total = self.admitted_total.saturating_sub(settled);
        if let Some(worker) = entry.worker.take() {
            let _ = worker.join.join();
        }
    }

    fn expire_waiters(&mut self) {
        let now = Instant::now();
        let mut expired_total = 0usize;
        let mut remove = Vec::new();
        for (key, entry) in self.entries.iter_mut() {
            let mut expired_entry = 0usize;
            match &mut entry.phase {
                Phase::Opening { waiters } => {
                    let mut kept = Vec::new();
                    for waiter in waiters.drain(..) {
                        if waiter.deadline <= now {
                            let _ = waiter
                                .response
                                .send(Err(RepositoryRuntimeError::AdmissionTimeout));
                            expired_entry += 1;
                        } else {
                            kept.push(waiter);
                        }
                    }
                    *waiters = kept;
                }
                Phase::Ready { pending } => {
                    let mut kept = Vec::new();
                    for waiter in pending.drain(..) {
                        if waiter.deadline <= now {
                            let _ = waiter
                                .response
                                .send(Err(RepositoryRuntimeError::AdmissionTimeout));
                            expired_entry += 1;
                        } else {
                            kept.push(waiter);
                        }
                    }
                    *pending = kept;
                }
                Phase::Draining => {}
            }
            entry.admitted = entry.admitted.saturating_sub(expired_entry);
            expired_total += expired_entry;
            let unreserved = match &entry.phase {
                Phase::Opening { waiters } => waiters.is_empty() && entry.worker.is_none(),
                Phase::Ready { pending } => pending.is_empty(),
                Phase::Draining => false,
            };
            if unreserved && entry.worker.is_none() {
                remove.push(key.clone());
            }
        }
        self.admitted_total = self.admitted_total.saturating_sub(expired_total);
        for key in remove {
            self.entries.remove(&key);
        }
    }

    fn retire(&mut self, receipt: &RepositoryOpenReceipt) -> Result<(), RepositoryRuntimeError> {
        if receipt.runtime != self.identity {
            return Err(RepositoryRuntimeError::StaleGeneration);
        }
        let Some(entry) = self.entries.get_mut(&receipt.key) else {
            return Err(RepositoryRuntimeError::StaleGeneration);
        };
        if entry.generation != receipt.generation {
            return Err(RepositoryRuntimeError::StaleGeneration);
        }
        if entry.association != receipt.association {
            return Err(RepositoryRuntimeError::AssociationMismatch);
        }
        let Phase::Ready { .. } = entry.phase else {
            return Err(RepositoryRuntimeError::RepositoryBusy);
        };
        // Callers waiting on a ready entry are settled explicitly; they must
        // never be stranded when the entry is retired.
        let pending = entry.take_waiters();
        let settled = settle_waiters(
            pending,
            self.identity,
            None,
            Some(RepositoryRuntimeError::RepositoryBusy),
        );
        self.admitted_total = self.admitted_total.saturating_sub(settled);
        entry.phase = Phase::Draining;
        entry.pending_command = Some(WorkerCommand::Retire);
        Ok(())
    }

    fn snapshot(&self, lifecycle: &super::Lifecycle) -> RepositoryRuntimeSnapshot {
        let mut opening = 0;
        let mut ready = 0;
        let mut draining = 0;
        for entry in self.entries.values() {
            match entry.phase {
                Phase::Opening { .. } => opening += 1,
                Phase::Ready { .. } => ready += 1,
                Phase::Draining => draining += 1,
            }
        }
        // The supervisor owns the registry throughout this sample. The
        // shared activity map is bounded by the global admission limit.
        let activity = lifecycle.lock();
        RepositoryRuntimeSnapshot {
            admitted_inspections: activity.active.values().sum(),
            closing: activity.closing.is_some(),
            opening,
            ready,
            draining,
            active_workers: self.active_workers,
            admitted_waiters: self.admitted_total,
            available_repository_slots: self.config.max_repositories - self.entries.len(),
            available_opening_slots: self
                .config
                .max_concurrent_openings
                .saturating_sub(self.physical_openings),
            // Service counters are overlaid by PersonalRepositoryService.
            diagnostics: Default::default(),
        }
    }

    /// Rejects callers, retires every entry and drains worker exits.
    ///
    /// It keeps cleanup ownership through actual exit; the bounded wait
    /// belongs to the caller that drops the runtime.
    fn shutdown(&mut self, events: &Receiver<RuntimeEvent>, lifecycle: &super::Lifecycle) {
        let keys: Vec<String> = self.entries.keys().cloned().collect();
        for key in keys {
            let Some(entry) = self.entries.get_mut(&key) else {
                continue;
            };
            let waiters = entry.take_waiters();
            let settled = settle_waiters(
                waiters,
                self.identity,
                None,
                Some(RepositoryRuntimeError::RuntimeStopping),
            );
            self.admitted_total = self.admitted_total.saturating_sub(settled);
            if matches!(entry.phase, Phase::Draining) {
                // Retirement is already queued or in flight.
                continue;
            }
            if entry.worker.is_some() {
                entry.phase = Phase::Draining;
                entry.pending_command = Some(WorkerCommand::Retire);
            } else {
                self.entries.remove(&key);
            }
        }
        while self.active_workers > 0 {
            self.service_pending_commands();
            if self.active_workers == 0 {
                break;
            }
            match events.recv_timeout(Duration::from_millis(50)) {
                Ok(RuntimeEvent::Worker(event)) => self.handle_worker(event),
                Ok(RuntimeEvent::EnsureOpen { response, .. }) => {
                    let _ = response.send(Err(RepositoryRuntimeError::RuntimeClosed));
                }
                Ok(RuntimeEvent::EnsureOpenExisting { response, .. }) => {
                    let _ = response.send(Err(RepositoryRuntimeError::RuntimeClosed));
                }
                Ok(RuntimeEvent::Snapshot { response }) => {
                    let _ = response.send(self.snapshot(lifecycle));
                }
                Ok(RuntimeEvent::Retire { response, .. }) => {
                    let _ = response.send(Err(RepositoryRuntimeError::RuntimeClosed));
                }
                Ok(RuntimeEvent::InjectStale { response, .. }) => {
                    let _ = response.send(Err(RepositoryRuntimeError::RuntimeClosed));
                }
                Ok(RuntimeEvent::Wake) => {}
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    }
}

/// Reuses the accepted 2C-1 error mapping, then translates it to the runtime
/// vocabulary. Exhaustive, no wildcard.
fn translate_repository_error(error: crate::repository::RepositoryError) -> RepositoryRuntimeError {
    match map_repository_error(error) {
        RepositoryAccessError::ConfigurationMismatch => {
            RepositoryRuntimeError::ConfigurationMismatch
        }
        RepositoryAccessError::AuthenticationRequired
        | RepositoryAccessError::AccessDenied
        | RepositoryAccessError::VerificationFailed => RepositoryRuntimeError::VerificationFailed,
        RepositoryAccessError::AuthorityUnavailable
        | RepositoryAccessError::ExecutionUnavailable => RepositoryRuntimeError::WorkerUnavailable,
        RepositoryAccessError::RepositoryBusy => RepositoryRuntimeError::RepositoryBusy,
        RepositoryAccessError::RepositoryUnavailable => {
            RepositoryRuntimeError::RepositoryUnavailable
        }
        RepositoryAccessError::CapacityExceeded => RepositoryRuntimeError::CapacityExceeded,
    }
}
