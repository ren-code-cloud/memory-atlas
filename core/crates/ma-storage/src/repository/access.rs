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
use std::sync::Arc;

use super::runtime::{
    Inspection, RepositoryRuntime, RepositoryRuntimeConfig, RepositoryRuntimeError as RuntimeError,
};
use ma_identity::{
    DeploymentRoot, PasswordAuthority, PersonalRepositoryResolution, RepositoryAuthorizationError,
    SessionSecret,
};
use std::collections::HashMap;
use std::sync::{Mutex, Weak};
use std::time::{Duration, Instant};
use tokio::runtime::Handle;
use tokio::sync::Semaphore;
use tokio::sync::{OwnedMutexGuard, OwnedSemaphorePermit};

use super::paths::PathValidationError;
use super::RepositoryError;
#[cfg(test)]
use crate::test_support::WorkerGate;

struct Queue {
    serial: Arc<tokio::sync::Mutex<()>>,
    capacity: Arc<Semaphore>,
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
    timeout: Duration,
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
        let runtime =
            RepositoryRuntime::new(deployment.clone(), RepositoryRuntimeConfig::mvp_defaults())
                .map_err(map_runtime)?;
        Ok(Self {
            deployment,
            authority,
            admission: Arc::new(Semaphore::new(super::runtime::GLOBAL_ADMISSION_LIMIT)),
            queues: Mutex::new(HashMap::new()),
            runtime,
            timeout: super::runtime::MVP_ADMISSION_TIMEOUT,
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
        self.runtime.snapshot().await.map_err(map_runtime)
    }

    /// Permanently stop admission and drain existing inspections. Returns
    /// true only after all workers have released their resources. False
    /// means cleanup continues beyond the shared 15-second target. Calling
    /// again observes progress without extending that target.
    pub async fn shutdown(&self) -> bool {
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
        // A current Tokio runtime is required before any work is admitted.
        Handle::try_current().map_err(|_| RepositoryAccessError::ExecutionUnavailable)?;
        if self.runtime.is_closing() {
            return Err(RepositoryAccessError::ExecutionUnavailable);
        }
        let resolution = self.resolve(presented_session).await?;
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

        let deadline = Instant::now() + self.timeout;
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
        let exclusive = tokio::time::timeout_at(deadline.into(), queue.serial.clone().lock_owned())
            .await
            .map_err(|_| RepositoryAccessError::RepositoryBusy)?;
        let turn = Arc::new(Turn {
            _activity: activity,
            _queue: queue,
            _global: global,
            _local: local,
            _exclusive: exclusive,
        });
        let association = super::runtime::Association::capture(&binding);
        let (grant, granted) = tokio::sync::oneshot::channel();
        let operation = self.runtime.submit(
            binding,
            Some(Inspection {
                approval,
                grant: Some(grant),
                deadline,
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
        let current = tokio::time::timeout_at(deadline.into(), self.resolve(presented_session))
            .await
            .map_err(|_| RepositoryAccessError::RepositoryBusy)??;
        if !matches!(current, PersonalRepositoryResolution::Active(ref b) if association.matches(b) && b.is_bound_to_deployment(self.deployment.path()))
        {
            return Err(RepositoryAccessError::AccessDenied);
        }
        if Instant::now() >= deadline || confirmation.try_send(()).is_err() {
            return Err(RepositoryAccessError::RepositoryBusy);
        }
        operation.await.map_err(map_runtime)?;

        // Final authorization while the worker's permit is still held. A
        // changed association or a transition away from active fails closed.
        let result = match self.resolve(presented_session).await {
            Ok(PersonalRepositoryResolution::Active(current))
                if association.matches(&current)
                    && current.is_bound_to_deployment(self.deployment.path()) =>
            {
                Ok(PersonalRepositoryStatus::Ready)
            }
            Ok(_) => Err(RepositoryAccessError::AccessDenied),
            Err(error) => Err(error),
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
        self.runtime =
            RepositoryRuntime::new(self.deployment.clone(), config).expect("test runtime");
        self
    }

    #[cfg(test)]
    pub(super) fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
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
        reply: tokio::sync::oneshot::Sender<super::personal::Result<super::personal::Response>>,
    },
    Approval {
        authority: Arc<PasswordAuthority>,
        session: SessionSecret,
        command: Command,
        reply: tokio::sync::oneshot::Sender<Result<Outcome, Failure>>,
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
            } if !reply.is_closed() => {
                let _ = reply.send(repo._lock._guard.execute(
                    &authority,
                    &session,
                    binding,
                    repo.identity().workspace_id(),
                    command,
                ));
            }
            Self::Memory {
                authority,
                session,
                command,
                reply,
            } if !reply.is_closed() => {
                let _ = reply.send(super::personal::run(
                    repo, binding, &authority, &session, command,
                ));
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
        let (reply, rx) = tokio::sync::oneshot::channel();
        let job = ApprovalJob::Memory {
            authority: self.authority.clone(),
            session: session.clone(),
            command,
            reply,
        };
        match self.run_personal(session, Some(Box::new(job))).await {
            Ok(PersonalRepositoryStatus::Ready) => rx.await.map_err(|_| Error::Unavailable)?,
            Ok(_)
            | Err(
                RepositoryAccessError::AuthenticationRequired | RepositoryAccessError::AccessDenied,
            ) => Err(Error::Denied),
            Err(_) => Err(Error::Unavailable),
        }
    }
}
