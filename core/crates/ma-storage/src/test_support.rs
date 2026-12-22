//! Storage-local test fixture directories owned by the test that created them.
//!
//! A fixture directory is created exclusively under one intended temporary
//! base. Creation never removes a pre-existing directory, and a collision is
//! resolved by trying another unique name. Cleanup removes only the directory
//! this value created, and only while it is still a real directory directly
//! under the fixture base.
//!
//! This is non-authoritative test scaffolding. It carries no accounts or
//! identity authority.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Intended temporary base for this crate's fixtures.
pub(crate) fn fixture_base() -> PathBuf {
    std::env::temp_dir().join("ma-storage-unit")
}

/// One uniquely owned fixture directory.
pub(crate) struct TestRoot {
    path: PathBuf,
    base: PathBuf,
}

impl TestRoot {
    /// Creates a unique fixture directory using UUIDv7 randomness.
    pub(crate) fn create(label: &str) -> Self {
        Self::create_with_suffixes(label, crate::ids::new_uuid7)
    }

    /// Creates a unique fixture directory, retrying on name collisions.
    pub(crate) fn create_with_suffixes(label: &str, mut suffix: impl FnMut() -> String) -> Self {
        let base = fixture_base();
        std::fs::create_dir_all(&base).expect("create fixture base");
        for _ in 0..64 {
            let candidate = base.join(format!("{label}-{}-{}", std::process::id(), suffix()));
            match std::fs::create_dir(&candidate) {
                Ok(()) => {
                    return Self {
                        path: candidate,
                        base,
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create fixture directory {}: {error}", candidate.display()),
            }
        }
        panic!("could not create a unique fixture directory for {label}");
    }

    /// The fixture directory path.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for TestRoot {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl Drop for TestRoot {
    fn drop(&mut self) {
        if self.path.parent() != Some(self.base.as_path()) {
            return;
        }
        match std::fs::symlink_metadata(&self.path) {
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
                let _ = std::fs::remove_dir_all(&self.path);
            }
            _ => {}
        }
    }
}

/// Deterministic gate for the repository-inspection blocking worker.
///
/// Test-only. A worker signals entry and waits until the test releases it, so
/// admission, cancellation, panic and revocation can be observed without
/// timing races. Every wait is bounded by a monotonic deadline, so a stranded
/// worker panics instead of hanging, and [`WorkerGateRelease`] unblocks every
/// paused worker even when a test panics or exits early.
pub(crate) struct WorkerGate {
    phase: WorkerPhase,
    state: Mutex<WorkerGateState>,
    changed: Condvar,
}

/// Where a gated worker pauses.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkerPhase {
    /// Before the repository is opened.
    BeforeOpen,
    /// After a successful open, while the opened repository is still alive.
    AfterOpen,
    /// After a revalidation check completed but before its event is delivered.
    AfterRevalidate,
    /// After a command was processed, before the next one is received.
    BeforeCommand,
}

#[derive(Default)]
struct WorkerGateState {
    entered: usize,
    released: bool,
    panic: bool,
    commands: usize,
    silent_exit: bool,
}

/// Upper bound for one gate wait.
const GATE_WAIT_LIMIT: Duration = Duration::from_secs(60);

impl WorkerGate {
    /// A gate that pauses workers before opening.
    pub(crate) fn before_open() -> Arc<Self> {
        Self::new(WorkerPhase::BeforeOpen)
    }

    /// A gate that pauses workers after a successful open.
    pub(crate) fn after_open() -> Arc<Self> {
        Self::new(WorkerPhase::AfterOpen)
    }

    /// A gate that pauses workers after a revalidation check, before its
    /// completion is delivered.
    pub(crate) fn after_revalidate() -> Arc<Self> {
        Self::new(WorkerPhase::AfterRevalidate)
    }

    /// A gate that pauses workers after a command, before receiving the next.
    pub(crate) fn before_command() -> Arc<Self> {
        Self::new(WorkerPhase::BeforeCommand)
    }

    fn new(phase: WorkerPhase) -> Arc<Self> {
        Arc::new(Self {
            phase,
            state: Mutex::new(WorkerGateState::default()),
            changed: Condvar::new(),
        })
    }

    /// Worker side: pause only at this gate's phase, then optionally panic.
    ///
    /// The gate is one-shot: a worker that enters after the gate was released
    /// never pauses and never inherits an earlier panic.
    pub(crate) fn enter(&self, phase: WorkerPhase) {
        if phase != self.phase {
            return;
        }
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.released {
            return;
        }
        state.entered += 1;
        self.changed.notify_all();
        let deadline = Instant::now() + GATE_WAIT_LIMIT;
        while !state.released {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                panic!("a gated repository worker was not released before its deadline");
            }
            let (next, _) = self
                .changed
                .wait_timeout(state, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state = next;
        }
        let panic = state.panic;
        drop(state);
        if panic {
            panic!("controlled repository worker panic");
        }
    }

    /// Test side: how many workers have entered so far.
    pub(crate) fn entered(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entered
    }

    /// Worker side: count one processed command.
    pub(crate) fn note_command(&self) {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .commands += 1;
    }

    /// Test side: commands processed by the worker.
    pub(crate) fn commands_processed(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .commands
    }

    /// Test side: make the next released worker return without an event.
    pub(crate) fn request_silent_exit(&self) {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .silent_exit = true;
    }

    /// Worker side: whether a controlled silent exit was requested.
    pub(crate) fn silent_exit_requested(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .silent_exit
    }

    /// Test side: wait until at least `count` workers have entered, bounded by
    /// a monotonic deadline.
    pub(crate) fn wait_entered(&self, count: usize) {
        let deadline = Instant::now() + GATE_WAIT_LIMIT;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while state.entered < count {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                panic!("timed out waiting for {count} gated repository workers");
            }
            let (next, _) = self
                .changed
                .wait_timeout(state, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state = next;
        }
    }

    /// Failure-safe release handle. Dropping it releases every paused worker
    /// normally, including when the test panics or returns early.
    pub(crate) fn release_guard(self: &Arc<Self>) -> WorkerGateRelease {
        WorkerGateRelease {
            gate: Arc::clone(self),
            armed: true,
        }
    }

    /// Test side: rearm the gate for another cycle. Only call when no worker
    /// is waiting.
    #[cfg(test)]
    pub(crate) fn reset(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *state = WorkerGateState::default();
    }

    /// Test side: releases every waiting worker normally. Idempotent.
    pub(crate) fn release(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.released = true;
        self.changed.notify_all();
    }

    /// Releases every waiting worker by panicking them. Idempotent.
    pub(crate) fn release_with_panic(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.released = true;
        state.panic = true;
        self.changed.notify_all();
    }
}

/// Failure-safe release of one [`WorkerGate`].
pub(crate) struct WorkerGateRelease {
    gate: Arc<WorkerGate>,
    armed: bool,
}

impl WorkerGateRelease {
    /// Releases normally now and disarms the guard.
    pub(crate) fn release(mut self) {
        self.gate.release();
        self.armed = false;
    }

    /// Releases by panicking the workers now and disarms the guard.
    pub(crate) fn release_with_panic(mut self) {
        self.gate.release_with_panic();
        self.armed = false;
    }
}

impl Drop for WorkerGateRelease {
    fn drop(&mut self) {
        if self.armed {
            self.gate.release();
        }
    }
}
