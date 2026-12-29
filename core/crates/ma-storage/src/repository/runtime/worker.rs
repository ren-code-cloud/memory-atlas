//! Owning repository worker (MA-IMP-05A-2C-2A).
//!
//! One dedicated standard-library thread per managed repository. It owns the
//! `OpenedRepository` for its whole life, calls only the accepted 2B opener and
//! the narrow retained-association revalidation, and never runs on an async
//! executor. A panic is caught so the supervisor always learns about it, and
//! the payload is discarded.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{Receiver, SyncSender};
use std::thread::JoinHandle;
use std::time::Instant;

use ma_identity::{DeploymentRoot, VerifiedRepositoryBinding};

use super::super::opening::{open_existing_repository, OpenedRepository};
use super::super::RepositoryError;
use super::supervisor::RuntimeEvent;
#[cfg(test)]
use crate::test_support::{WorkerGate, WorkerPhase};

/// Commands to one owning worker.
pub(super) enum WorkerCommand {
    Open {
        binding: VerifiedRepositoryBinding,
        inspection: Option<super::Inspection>,
    },
    Revalidate(Option<super::Inspection>),
    Retire,
}

/// Completion events from workers.
pub(super) enum WorkerEvent {
    Opened {
        key: String,
        generation: u64,
        result: Result<(), RepositoryError>,
    },
    Skipped {
        key: String,
        generation: u64,
    },
    Revalidated {
        key: String,
        generation: u64,
        result: Result<(), RepositoryError>,
    },
    /// The confirmed inspection is about to execute on the worker
    /// (MA-RUNTIME-R1). Sent before the job runs and before the
    /// opened/revalidated completion, so the supervisor extends that
    /// waiter's deadline to the execution deadline in channel order.
    ExecutionStarted {
        key: String,
        generation: u64,
        execution_deadline: std::time::Instant,
    },
    Retired {
        key: String,
        generation: u64,
    },
    Failed {
        key: String,
        generation: u64,
    },
}

/// One spawned worker's control surface, owned by the supervisor.
pub(super) struct WorkerHandle {
    pub(super) commands: SyncSender<WorkerCommand>,
    pub(super) join: JoinHandle<()>,
}

/// Spawns one owning worker.
pub(super) fn spawn_worker(
    key: String,
    generation: u64,
    deployment: DeploymentRoot,
    events: SyncSender<RuntimeEvent>,
    #[cfg(test)] gate: Option<std::sync::Arc<WorkerGate>>,
) -> std::io::Result<WorkerHandle> {
    let (commands_sender, commands_receiver) = std::sync::mpsc::sync_channel(1);
    let join = std::thread::Builder::new()
        .name("ma-repository-worker".to_owned())
        .spawn(move || {
            worker_main(
                key,
                generation,
                deployment,
                events,
                commands_receiver,
                #[cfg(test)]
                gate,
            )
        })?;
    Ok(WorkerHandle {
        commands: commands_sender,
        join,
    })
}

fn worker_main(
    key: String,
    generation: u64,
    deployment: DeploymentRoot,
    events: SyncSender<RuntimeEvent>,
    commands: Receiver<WorkerCommand>,
    #[cfg(test)] gate: Option<std::sync::Arc<WorkerGate>>,
) {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        worker_loop(
            &key,
            generation,
            &deployment,
            &events,
            &commands,
            #[cfg(test)]
            gate.as_ref(),
        );
    }));
    if outcome.is_err() {
        // The payload is never inspected or reported.
        let _ = events.send(RuntimeEvent::Worker(WorkerEvent::Failed {
            key,
            generation,
        }));
    }
}

fn worker_loop(
    key: &str,
    generation: u64,
    deployment: &DeploymentRoot,
    events: &SyncSender<RuntimeEvent>,
    commands: &Receiver<WorkerCommand>,
    #[cfg(test)] gate: Option<&std::sync::Arc<WorkerGate>>,
) {
    let mut opened: Option<OpenedRepository> = None;
    let mut association_binding: Option<VerifiedRepositoryBinding> = None;
    while let Ok(command) = commands.recv() {
        #[cfg(test)]
        if let Some(gate) = gate {
            gate.note_command();
        }
        match command {
            WorkerCommand::Open {
                binding,
                mut inspection,
            } => {
                let mut execution_deadline: Option<Instant> = None;
                if let Some(op) = inspection.as_mut() {
                    match op.wait_confirmation() {
                        Some(deadline) => execution_deadline = Some(deadline),
                        None => {
                            let _ = events.send(RuntimeEvent::Worker(WorkerEvent::Opened {
                                key: key.to_owned(),
                                generation,
                                result: Err(RepositoryError::LockUnavailable),
                            }));
                            continue;
                        }
                    }
                }
                #[cfg(test)]
                if let Some(gate) = gate {
                    gate.enter(WorkerPhase::BeforeOpen);
                }
                match open_existing_repository(&binding, deployment) {
                    Ok(repository) => {
                        // Test-only pause after a successful open, while the
                        // opened repository still owns its resources.
                        #[cfg(test)]
                        if let Some(gate) = gate {
                            gate.enter(WorkerPhase::AfterOpen);
                        }
                        // An execution window that closed during the open
                        // never runs the job: fail closed, mutate nothing.
                        let expired = execution_deadline.is_some_and(|d| d <= Instant::now());
                        if !expired {
                            if let Some(deadline) = execution_deadline {
                                let _ = events.send(RuntimeEvent::Worker(
                                    WorkerEvent::ExecutionStarted {
                                        key: key.to_owned(),
                                        generation,
                                        execution_deadline: deadline,
                                    },
                                ));
                            }
                            if let Some(job) = inspection.and_then(|i| i.approval) {
                                job.run(&repository, &binding);
                            }
                        }
                        opened = Some(repository);
                        association_binding = Some(binding);
                        let _ = events.send(RuntimeEvent::Worker(WorkerEvent::Opened {
                            key: key.to_owned(),
                            generation,
                            result: Ok(()),
                        }));
                    }
                    Err(error) => {
                        let _ = events.send(RuntimeEvent::Worker(WorkerEvent::Opened {
                            key: key.to_owned(),
                            generation,
                            result: Err(error),
                        }));
                    }
                }
            }
            WorkerCommand::Revalidate(mut inspection) => {
                let mut execution_deadline: Option<Instant> = None;
                if let Some(op) = inspection.as_mut() {
                    match op.wait_confirmation() {
                        Some(deadline) => execution_deadline = Some(deadline),
                        None => {
                            // Caller has departed. Preserve the valid handle and clear
                            // the supervisor's in-flight marker without doing I/O.
                            let _ = events.send(RuntimeEvent::Worker(WorkerEvent::Skipped {
                                key: key.to_owned(),
                                generation,
                            }));
                            continue;
                        }
                    }
                }
                // `None` signals an execution window that closed before the
                // job could start: skip fail-closed, mutate nothing.
                let result: Option<Result<(), RepositoryError>> =
                    match (opened.as_mut(), association_binding.as_ref()) {
                        (Some(repository), Some(binding)) => {
                            match repository.inspect_reused(binding, deployment) {
                                Ok(()) => {
                                    if execution_deadline.is_some_and(|d| d <= Instant::now()) {
                                        None
                                    } else {
                                        if let Some(deadline) = execution_deadline {
                                            let _ = events.send(RuntimeEvent::Worker(
                                                WorkerEvent::ExecutionStarted {
                                                    key: key.to_owned(),
                                                    generation,
                                                    execution_deadline: deadline,
                                                },
                                            ));
                                        }
                                        if let Some(job) = inspection.and_then(|i| i.approval) {
                                            job.run(repository, binding);
                                        }
                                        Some(Ok(()))
                                    }
                                }
                                Err(error) => Some(Err(error)),
                            }
                        }
                        _ => Some(Err(RepositoryError::LockUnavailable)),
                    };
                let Some(result) = result else {
                    let _ = events.send(RuntimeEvent::Worker(WorkerEvent::Skipped {
                        key: key.to_owned(),
                        generation,
                    }));
                    continue;
                };
                #[cfg(test)]
                if let Some(gate) = gate {
                    gate.enter(WorkerPhase::AfterRevalidate);
                }
                let _ = events.send(RuntimeEvent::Worker(WorkerEvent::Revalidated {
                    key: key.to_owned(),
                    generation,
                    result,
                }));
            }
            WorkerCommand::Retire => {
                drop(opened.take());
                drop(association_binding.take());
                let _ = events.send(RuntimeEvent::Worker(WorkerEvent::Retired {
                    key: key.to_owned(),
                    generation,
                }));
                return;
            }
        }
        // Test-only pause before receiving the next command, with a controlled
        // silent exit that simulates a dead worker without an event.
        #[cfg(test)]
        if let Some(gate) = gate {
            gate.enter(WorkerPhase::BeforeCommand);
            if gate.silent_exit_requested() {
                return;
            }
        }
    }
    drop(opened);
}
