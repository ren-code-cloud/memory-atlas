//! Trusted password authentication authority.
//!
//! This module composes the authoritative accounts store with the approved
//! Argon2id policy and a bounded blocking executor. It is the only place that
//! turns a verified password into a [`HumanPrincipal`].
//!
//! Boundaries:
//!
//! - The authority is bound to a [`DeploymentRoot`]. Ordinary downstream
//!   consumers cannot pass an arbitrary filesystem path; the public resolver
//!   reads the process deployment configuration.
//! - Every authentication and bootstrap operation runs as one job on a
//!   dedicated bounded worker thread. Async callers await a completion
//!   channel; they never block a runtime thread on a mutex, a database call or
//!   a password hash.
//! - The accounts store is guarded by a short-lived internal mutex that is
//!   only taken inside the worker job, never on an async runtime thread.
//! - Verification re-reads live account and credential state after the
//!   expensive hash before returning a result.
//! - A verified password is authentication evidence only. It is not an
//!   approval, an authorization, a session or a recovery proof.
//! - Unknown accounts, disabled accounts, missing or revoked credentials and
//!   malformed stored credentials all pay one dummy Argon2id verification and
//!   return the same generic failure.

use std::collections::VecDeque;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use ma_accounts::{
    AccountsError, AccountsStore, EmailIdentifier, NewBootstrapAccount, PasswordCredential,
    PasswordCredentialRecord, PasswordError, PasswordPolicy, ACCOUNTS_DB_FILENAME,
    ACCOUNTS_LOCK_RELATIVE_PATH,
};
use ma_domain::PrincipalId;
use zeroize::Zeroizing;

use crate::error::IdentityError;
use crate::principal::HumanPrincipal;

/// Environment variable naming the deployment data root.
///
/// This is the trusted startup configuration. The composition root owns the
/// process environment. A caller that can rewrite the environment or link
/// arbitrary code already controls the process.
pub const DEPLOYMENT_ROOT_ENV: &str = "MEMORY_ATLAS_DATA_ROOT";

/// Environment variable naming the deployment audience.
///
/// Sessions and request context are bound to this audience, and personal
/// repository resolution accepts only this exact value.
pub const DEPLOYMENT_AUDIENCE_ENV: &str = "MEMORY_ATLAS_AUDIENCE";

/// Audience used when the deployment configuration does not name one.
pub const DEFAULT_DEPLOYMENT_AUDIENCE: &str = "memory-atlas";

/// Upper bound on an audience value in bytes.
const MAX_AUDIENCE_BYTES: usize = 128;

/// Default concurrent password jobs for a local personal deployment.
///
/// Each job holds roughly one Argon2 memory arena (19,456 KiB at the approved
/// policy), so two jobs bound peak hashing memory near 39 MiB.
pub const DEFAULT_PASSWORD_WORKERS: usize = 2;
/// Hard upper bound on configured executor capacity.
pub const MAX_PASSWORD_WORKERS: usize = 8;

/// Deployment data root the authority is bound to.
///
/// Private field. The only public constructor reads the process deployment
/// configuration. Isolated tests inside this crate use a crate-private
/// constructor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeploymentRoot {
    path: PathBuf,
    audience: String,
}

impl DeploymentRoot {
    /// Resolves the deployment root and audience from the process
    /// environment.
    ///
    /// The path must be absolute and nonempty. The audience falls back to
    /// [`DEFAULT_DEPLOYMENT_AUDIENCE`] when unset and must pass
    /// [`validate_audience_value`] either way.
    pub fn from_environment() -> Result<Self, IdentityError> {
        Self::from_lookup(|key| std::env::var(key))
    }

    fn from_lookup<F>(lookup: F) -> Result<Self, IdentityError>
    where
        F: Fn(&str) -> Result<String, std::env::VarError>,
    {
        let value =
            lookup(DEPLOYMENT_ROOT_ENV).map_err(|_| IdentityError::DeploymentRootUnavailable)?;
        // A present but non-Unicode audience is invalid configuration, never a
        // reason to fall back to the default. The environment contents are
        // never included in the error.
        let audience = match lookup(DEPLOYMENT_AUDIENCE_ENV) {
            Ok(value) => value,
            Err(std::env::VarError::NotPresent) => DEFAULT_DEPLOYMENT_AUDIENCE.to_owned(),
            Err(std::env::VarError::NotUnicode(_)) => return Err(IdentityError::InvalidAudience),
        };
        Self::from_configured(PathBuf::from(value), audience)
    }

    fn from_configured(path: PathBuf, audience: String) -> Result<Self, IdentityError> {
        if path.as_os_str().is_empty() || !path.is_absolute() {
            return Err(IdentityError::DeploymentRootInvalid);
        }
        validate_audience_value(&audience)?;
        Ok(Self { path, audience })
    }

    /// The configured deployment path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The configured deployment audience.
    pub fn audience(&self) -> &str {
        &self.audience
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test(path: impl Into<PathBuf>) -> Self {
        Self::for_test_with_audience(path, DEFAULT_DEPLOYMENT_AUDIENCE)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test_with_audience(path: impl Into<PathBuf>, audience: impl Into<String>) -> Self {
        let path = path.into();
        let audience = audience.into();
        Self::from_configured(path, audience).expect(
            "DeploymentRoot::for_test_with_audience requires an absolute path and valid audience",
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn from_lookup_for_test<F>(lookup: F) -> Result<Self, IdentityError>
    where
        F: Fn(&str) -> Result<String, std::env::VarError>,
    {
        Self::from_lookup(lookup)
    }
}

/// Validates one configured or requested audience value exactly as written.
///
/// The value is never trimmed, normalized or substituted. Rejected values are
/// empty, longer than 128 bytes, non-ASCII, carrying any ASCII control byte
/// (NUL, TAB, LF, CR, VT, FF, DEL and the rest), or surrounded by whitespace,
/// which also rejects a whitespace-only value.
pub(crate) fn validate_audience_value(value: &str) -> Result<(), IdentityError> {
    let trimmed = value.trim();
    if value.is_empty()
        || value.len() > MAX_AUDIENCE_BYTES
        || !value.is_ascii()
        || value.bytes().any(|byte| byte.is_ascii_control())
        || trimmed != value
        || trimmed.is_empty()
    {
        return Err(IdentityError::InvalidAudience);
    }
    Ok(())
}

/// Request for the protected first-account bootstrap.
///
/// The password is held in a zeroizing buffer and is never rendered by the
/// `Debug` implementation.
#[derive(Clone)]
pub struct BootstrapRequest {
    full_name: String,
    email: String,
    password: Zeroizing<String>,
    display_name: Option<String>,
}

impl BootstrapRequest {
    pub fn new(
        full_name: impl Into<String>,
        email: impl Into<String>,
        password: &str,
        display_name: Option<String>,
    ) -> Self {
        Self {
            full_name: full_name.into(),
            email: email.into(),
            password: Zeroizing::new(password.to_owned()),
            display_name,
        }
    }
}

impl fmt::Debug for BootstrapRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BootstrapRequest")
            .field("full_name", &self.full_name)
            .field("email", &self.email)
            .field("password", &"<redacted>")
            .field("display_name", &self.display_name)
            .finish()
    }
}

/// Sanitized bootstrap outcome.
///
/// No credential material and no trusted principal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootstrapOutcome {
    user_id: String,
}

impl BootstrapOutcome {
    pub fn user_id(&self) -> &str {
        &self.user_id
    }
}

/// Result of a successful human password authentication.
///
/// Private fields, no public constructor. It exposes a verified
/// [`HumanPrincipal`] and the owning user identifier only. It carries no
/// session, approval decision, authorization evidence or recovery proof, and
/// it has no method that produces one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthenticatedHuman {
    principal: HumanPrincipal,
    user_id: String,
}

impl AuthenticatedHuman {
    pub fn principal(&self) -> &HumanPrincipal {
        &self.principal
    }

    pub fn user_id(&self) -> &str {
        &self.user_id
    }
}

/// Shared state guarded by a short-lived mutex.
pub(crate) struct AuthorityState {
    pub(crate) store: AccountsStore,
    pub(crate) policy: PasswordPolicy,
    pub(crate) dummy_credential: PasswordCredential,
    pub(crate) reservations: Arc<crate::reservations::AuthenticationReservations>,
}

/// Locks the authority state, recovering from a poisoned mutex.
pub(crate) fn lock_authority(state: &Mutex<AuthorityState>) -> MutexGuard<'_, AuthorityState> {
    state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Trusted password authentication authority bound to one deployment.
pub struct PasswordAuthority {
    pub(crate) deployment: DeploymentRoot,
    pub(crate) state: Arc<Mutex<AuthorityState>>,
    pub(crate) executor: Arc<PasswordExecutor>,
}

impl fmt::Debug for PasswordAuthority {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PasswordAuthority")
            .field("data_root", &self.deployment.path())
            .field("executor", &self.executor.capacity())
            .finish_non_exhaustive()
    }
}

impl PasswordAuthority {
    /// Creates a new deployment accounts store and trusted authority.
    ///
    /// Refuses when the data root already carries a deployment accounts
    /// database or unrelated deployment state.
    pub fn initialize(deployment: &DeploymentRoot) -> Result<Self, IdentityError> {
        ensure_initialization_root_is_safe(deployment.path())?;
        let store = AccountsStore::initialize(deployment.path()).map_err(map_accounts)?;
        Self::from_store(
            deployment.clone(),
            store,
            PasswordPolicy::approved(),
            DEFAULT_PASSWORD_WORKERS,
        )
    }

    /// Opens the existing deployment accounts store and trusted authority.
    ///
    /// Never creates a database. A missing or invalid store fails closed.
    pub fn open(deployment: &DeploymentRoot) -> Result<Self, IdentityError> {
        let store = AccountsStore::open(deployment.path()).map_err(map_accounts)?;
        Self::from_store(
            deployment.clone(),
            store,
            PasswordPolicy::approved(),
            DEFAULT_PASSWORD_WORKERS,
        )
    }

    fn from_store(
        deployment: DeploymentRoot,
        store: AccountsStore,
        policy: PasswordPolicy,
        workers: usize,
    ) -> Result<Self, IdentityError> {
        let dummy_credential = policy.dummy_credential().map_err(map_password)?;
        Ok(Self {
            deployment,
            state: Arc::new(Mutex::new(AuthorityState {
                store,
                policy,
                dummy_credential,
                reservations: Arc::new(crate::reservations::AuthenticationReservations::new()),
            })),
            executor: Arc::new(PasswordExecutor::new(workers)?),
        })
    }

    /// Deployment data root this authority is bound to.
    pub fn data_root(&self) -> &Path {
        self.deployment.path()
    }

    /// Whether this authority is configured for exactly this deployment.
    ///
    /// Compares the complete trusted deployment configuration: the configured
    /// path and the exact audience. It reads no accounts state, resolves no
    /// session and exposes no authority internals.
    pub fn is_configured_for(&self, deployment: &DeploymentRoot) -> bool {
        self.deployment == *deployment
    }

    #[cfg(test)]
    fn lock_state(&self) -> MutexGuard<'_, AuthorityState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Creates the first protected personal account, blocking the caller.
    ///
    /// The whole operation runs on one bounded worker thread.
    pub fn bootstrap_first_account(
        &self,
        request: &BootstrapRequest,
    ) -> Result<BootstrapOutcome, IdentityError> {
        let request = request.clone();
        let state = Arc::clone(&self.state);
        self.executor
            .run(move || bootstrap_in_worker(&state, request))?
    }

    /// Async-safe first-account bootstrap.
    ///
    /// The future completes when the worker finishes. Dropping the future does
    /// not release worker capacity early and does not stop the job.
    pub async fn bootstrap_first_account_async(
        &self,
        request: BootstrapRequest,
    ) -> Result<BootstrapOutcome, IdentityError> {
        let state = Arc::clone(&self.state);
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.executor.submit_completing(
            move || bootstrap_in_worker(&state, request),
            move |result| {
                let _ = sender.send(result);
            },
        )?;
        receiver
            .await
            .map_err(|_| IdentityError::PasswordExecutionFailed)?
    }

    /// Verifies an untrusted email and password pair, blocking the caller.
    ///
    /// The whole operation runs on one bounded worker thread.
    pub fn authenticate(
        &self,
        email: &str,
        password: &str,
    ) -> Result<AuthenticatedHuman, IdentityError> {
        let state = Arc::clone(&self.state);
        let email = email.to_owned();
        let password = Zeroizing::new(password.to_owned());
        self.executor
            .run(move || authenticate_in_worker(&state, &email, &password))?
    }

    /// Async-safe human password authentication.
    ///
    /// This is the interface MA-IMP-03C should consume. It covers the complete
    /// operation, including blocking accounts database access and Argon2id
    /// work, on a bounded worker thread. It never blocks the runtime thread on
    /// a mutex, a database call or a hash result.
    ///
    /// Returns a narrowly scoped verified human result or a generic
    /// [`IdentityError::InvalidCredentials`]. It never issues a session.
    pub async fn authenticate_async(
        &self,
        email: &str,
        password: &str,
    ) -> Result<AuthenticatedHuman, IdentityError> {
        let state = Arc::clone(&self.state);
        let email = email.to_owned();
        let password = Zeroizing::new(password.to_owned());
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.executor.submit_completing(
            move || authenticate_in_worker(&state, &email, &password),
            move |result| {
                let _ = sender.send(result);
            },
        )?;
        receiver
            .await
            .map_err(|_| IdentityError::PasswordExecutionFailed)?
    }

    /// Test-only constructor with explicit policy and worker capacity.
    #[cfg(test)]
    pub(crate) fn open_with(
        data_root: impl AsRef<Path>,
        policy: PasswordPolicy,
        workers: usize,
    ) -> Result<Self, IdentityError> {
        let deployment = DeploymentRoot::for_test(data_root.as_ref().to_path_buf());
        let store = AccountsStore::open(&deployment.path).map_err(map_accounts)?;
        Self::from_store(deployment, store, policy, workers)
    }

    /// Test-only outstanding job counter.
    #[cfg(test)]
    pub(crate) fn test_outstanding(&self) -> usize {
        self.executor.outstanding()
    }

    /// Test-only executor access.
    #[cfg(test)]
    pub(crate) fn test_executor(&self) -> &PasswordExecutor {
        &self.executor
    }

    /// Test-only user read.
    #[cfg(test)]
    pub(crate) fn test_user(&self, user_id: &str) -> Result<ma_accounts::UserRow, IdentityError> {
        self.lock_state()
            .store
            .user(user_id)
            .map_err(map_accounts)?
            .ok_or(IdentityError::InvalidCredentials)
    }

    /// Test-only active credential read.
    #[cfg(test)]
    pub(crate) fn test_active_credential(
        &self,
        user_id: &str,
    ) -> Result<Option<PasswordCredentialRecord>, IdentityError> {
        self.lock_state()
            .store
            .active_password_credential(user_id)
            .map_err(map_accounts)
    }

    /// Test-only entry to the post-verification boundary.
    #[cfg(test)]
    pub(crate) fn test_finish_verification(
        &self,
        user: ma_accounts::UserRow,
        credential: PasswordCredentialRecord,
        verified: ma_accounts::VerifiedPassword,
    ) -> Result<AuthenticatedHuman, IdentityError> {
        finish_verification(&self.state, user, credential, verified)
    }
}

/// One complete authentication operation on a worker thread.
fn authenticate_in_worker(
    state: &Mutex<AuthorityState>,
    email: &str,
    password: &str,
) -> Result<AuthenticatedHuman, IdentityError> {
    let (policy, dummy) = {
        let guard = state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (guard.policy, guard.dummy_credential.clone())
    };

    let mut candidate = None;
    if let Ok(identifier) = EmailIdentifier::parse(email) {
        let guard = state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match guard.store.find_user_by_normalized_email(&identifier) {
            Ok(Some(user)) if user.status == "active" => {
                match guard.store.active_password_credential(&user.user_id) {
                    Ok(Some(credential)) => candidate = Some((user, credential)),
                    Ok(None) => {}
                    Err(AccountsError::InconsistentSchema(_)) => {}
                    Err(error) => return Err(map_accounts(error)),
                }
            }
            // Disabled, unknown and ambiguous normalized matches all take the
            // same dummy path. An ambiguity is never resolved by preference.
            Ok(Some(_)) | Ok(None) | Err(AccountsError::EmailCollision) => {}
            Err(error) => return Err(map_accounts(error)),
        }
    }

    match candidate {
        Some((user, record)) => match record.verify_and_prepare_upgrade(password, &policy) {
            Ok(Some(verified)) => finish_verification(state, user, record, verified),
            Ok(None) => Err(IdentityError::InvalidCredentials),
            // Unsupported or malformed stored material pays the dummy cost
            // instead of a cheap rejection.
            Err(_) => {
                verify_dummy(&policy, &dummy, password)?;
                Err(IdentityError::InvalidCredentials)
            }
        },
        None => {
            verify_dummy(&policy, &dummy, password)?;
            Err(IdentityError::InvalidCredentials)
        }
    }
}

fn verify_dummy(
    policy: &PasswordPolicy,
    dummy: &PasswordCredential,
    password: &str,
) -> Result<(), IdentityError> {
    let bounded = if policy.check_verification_input(password).is_ok() {
        Zeroizing::new(password.to_owned())
    } else {
        Zeroizing::new(String::new())
    };
    policy.verify_dummy(dummy, &bounded).map_err(map_password)
}

/// Revalidates live state and applies a prepared upgrade inside one lock.
fn finish_verification(
    state: &Mutex<AuthorityState>,
    user: ma_accounts::UserRow,
    record: PasswordCredentialRecord,
    verified: ma_accounts::VerifiedPassword,
) -> Result<AuthenticatedHuman, IdentityError> {
    let mut guard = state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let live_user = guard
        .store
        .user(&user.user_id)
        .map_err(map_accounts)?
        .ok_or(IdentityError::InvalidCredentials)?;
    let live_credential = guard
        .store
        .password_credential(record.credential_id())
        .map_err(map_accounts)?
        .ok_or(IdentityError::InvalidCredentials)?;
    if live_user.status != "active"
        || live_credential.is_revoked()
        || !live_credential.matches(&record)
    {
        return Err(IdentityError::InvalidCredentials);
    }
    if verified.needs_upgrade() {
        guard
            .store
            .apply_verified_password_upgrade(&verified)
            .map_err(map_upgrade)?;
    }
    let principal_id =
        PrincipalId::new(live_user.principal_id).map_err(|_| IdentityError::InvalidCredentials)?;
    Ok(AuthenticatedHuman {
        principal: HumanPrincipal::verified(principal_id),
        user_id: live_user.user_id,
    })
}

/// One complete bootstrap operation on a worker thread.
fn bootstrap_in_worker(
    state: &Mutex<AuthorityState>,
    request: BootstrapRequest,
) -> Result<BootstrapOutcome, IdentityError> {
    if request.full_name.trim().is_empty() {
        return Err(IdentityError::InvalidAccountInput);
    }
    let email =
        EmailIdentifier::parse(&request.email).map_err(|_| IdentityError::InvalidAccountInput)?;

    let policy = {
        let guard = state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !guard.store.bootstrap_permitted().map_err(map_accounts)? {
            return Err(IdentityError::BootstrapAlreadyCompleted);
        }
        guard
            .policy
            .check_creation(&request.password)
            .map_err(map_password_policy)?;
        guard.policy
    };

    // Hashing runs without the state lock.
    let credential = policy.hash(&request.password).map_err(map_password)?;

    let mut guard = state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let record = guard
        .store
        .bootstrap_first_account(&NewBootstrapAccount::new(
            email,
            request.full_name.trim(),
            request.display_name.clone(),
            credential,
        ))
        .map_err(map_bootstrap)?;
    Ok(BootstrapOutcome {
        user_id: record.user_id,
    })
}

/// Bounded blocking executor for password work.
///
/// A fixed set of worker threads drains a queue. Outstanding jobs, running or
/// queued, can never exceed the configured capacity. A caller that cannot
/// submit receives a controlled overload error. A submitted job keeps its
/// capacity until it finishes, even if the caller drops the result handle or
/// the job panics, and its slot is returned before its result is published.
pub struct PasswordExecutor {
    inner: Arc<ExecutorInner>,
    threads: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

struct ExecutorInner {
    state: Mutex<ExecutorState>,
    ready: Condvar,
    capacity: usize,
}

struct ExecutorState {
    jobs: VecDeque<Box<dyn FnOnce() + Send + 'static>>,
    outstanding: usize,
    closed: bool,
}

impl ExecutorInner {
    fn lock_state(&self) -> MutexGuard<'_, ExecutorState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Returns one admission slot. Called exactly once per submitted job, by
    /// that job's wrapper, before the job's result is published.
    fn release_one(&self) {
        let mut state = self.lock_state();
        state.outstanding = state
            .outstanding
            .checked_sub(1)
            .expect("executor admission is released exactly once");
        drop(state);
        self.ready.notify_all();
    }
}

impl PasswordExecutor {
    pub fn new(capacity: usize) -> Result<Self, IdentityError> {
        if capacity == 0 || capacity > MAX_PASSWORD_WORKERS {
            return Err(IdentityError::InvalidWorkerCapacity);
        }
        let inner = Arc::new(ExecutorInner {
            state: Mutex::new(ExecutorState {
                jobs: VecDeque::new(),
                outstanding: 0,
                closed: false,
            }),
            ready: Condvar::new(),
            capacity,
        });
        let mut threads = Vec::with_capacity(capacity);
        for index in 0..capacity {
            let worker_inner = Arc::clone(&inner);
            let handle = std::thread::Builder::new()
                .name(format!("ma-password-{index}"))
                .spawn(move || worker_loop(worker_inner))
                .map_err(|_| IdentityError::PasswordExecutionUnavailable)?;
            threads.push(handle);
        }
        Ok(Self {
            inner,
            threads: Mutex::new(threads),
        })
    }

    pub fn capacity(&self) -> usize {
        self.inner.capacity
    }

    /// Outstanding jobs, running or queued.
    pub fn outstanding(&self) -> usize {
        self.lock_state().outstanding
    }

    /// Free capacity.
    pub fn available(&self) -> usize {
        let state = self.lock_state();
        self.inner.capacity - state.outstanding
    }

    /// Submits one job and waits for its result.
    pub fn run<F, T>(&self, job: F) -> Result<T, IdentityError>
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        self.submit(job)?.wait()
    }

    /// Submits one job whose result is published through a caller-supplied
    /// completion callback.
    ///
    /// The callback runs on the worker after this job's admission slot has been
    /// returned. An async caller waiting on a nested channel therefore never
    /// observes completion while the job still consumes capacity.
    pub(crate) fn submit_completing<F, T, C>(
        &self,
        job: F,
        complete: C,
    ) -> Result<(), IdentityError>
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
        C: FnOnce(T) + Send + 'static,
    {
        {
            let mut state = self.lock_state();
            if state.closed {
                return Err(IdentityError::PasswordExecutionUnavailable);
            }
            if state.outstanding >= self.inner.capacity {
                return Err(IdentityError::WorkerCapacityUnavailable);
            }
            state.outstanding += 1;
            let inner = Arc::clone(&self.inner);
            state.jobs.push_back(Box::new(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                // Return this job's admission slot before its completion becomes
                // observable, so a caller that receives the result can submit
                // again. Exactly one release per submitted job, on every path.
                inner.release_one();
                if let Ok(value) = outcome {
                    complete(value);
                }
            }));
        }
        self.inner.ready.notify_one();
        Ok(())
    }

    /// Submits one job without waiting.
    pub fn submit<F, T>(&self, job: F) -> Result<PasswordJob<T>, IdentityError>
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        let (sender, receiver) = mpsc::channel();
        self.submit_completing(job, move |value| {
            let _ = sender.send(value);
        })?;
        Ok(PasswordJob { receiver })
    }

    fn lock_state(&self) -> MutexGuard<'_, ExecutorState> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Drop for PasswordExecutor {
    fn drop(&mut self) {
        {
            let mut state = self.lock_state();
            state.closed = true;
        }
        self.inner.ready.notify_all();
        let threads = std::mem::take(
            &mut *self
                .threads
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        for thread in threads {
            let _ = thread.join();
        }
    }
}

impl fmt::Debug for PasswordExecutor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PasswordExecutor")
            .field("capacity", &self.inner.capacity)
            .field("outstanding", &self.outstanding())
            .finish()
    }
}

fn worker_loop(inner: Arc<ExecutorInner>) {
    loop {
        let job = {
            let mut state = inner
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            loop {
                if let Some(job) = state.jobs.pop_front() {
                    break job;
                }
                if state.closed {
                    return;
                }
                state = inner
                    .ready
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        };
        // The job wrapper returns its admission slot before publishing the
        // result; the worker only runs jobs.
        job();
    }
}

/// Handle to one submitted password job.
///
/// Dropping the handle does not cancel the job and does not release capacity.
pub struct PasswordJob<T> {
    receiver: Receiver<T>,
}

impl<T> PasswordJob<T> {
    /// Waits for the job result.
    pub fn wait(self) -> Result<T, IdentityError> {
        self.receiver
            .recv()
            .map_err(|_| IdentityError::PasswordExecutionFailed)
    }

    /// Waits at most `timeout` for the job result.
    pub fn wait_timeout(self, timeout: Duration) -> Result<T, IdentityError> {
        match self.receiver.recv_timeout(timeout) {
            Ok(value) => Ok(value),
            Err(RecvTimeoutError::Timeout) => Err(IdentityError::PasswordExecutionTimedOut),
            Err(RecvTimeoutError::Disconnected) => Err(IdentityError::PasswordExecutionFailed),
        }
    }
}

impl<T> fmt::Debug for PasswordJob<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("PasswordJob(<pending>)")
    }
}

/// Refuses to initialize over anything but an empty root or a leftover lock.
fn ensure_initialization_root_is_safe(data_root: &Path) -> Result<(), IdentityError> {
    // Walk every component with non-following metadata. Path components drop
    // trailing separators, so `link/` is validated as `link` instead of being
    // followed by the operating system. Intermediate links are rejected too.
    // Other metadata errors fail closed. Residual assumption: the check and
    // the later canonicalize/create are separate syscalls, so a hostile local
    // filesystem could still race the path. The deployment filesystem is
    // trusted; no O_NOFOLLOW abstraction exists in this crate.
    let mut current = std::path::PathBuf::new();
    for component in data_root.components() {
        current.push(component);
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(IdentityError::InitializationRootUnsafe)
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err(IdentityError::InitializationRootUnsafe),
        }
    }
    if !data_root.is_dir() {
        return Err(IdentityError::InitializationRootUnsafe);
    }
    if data_root.join(ACCOUNTS_DB_FILENAME).exists() {
        return Err(IdentityError::BootstrapAlreadyCompleted);
    }
    let lock_path = Path::new(ACCOUNTS_LOCK_RELATIVE_PATH);
    let state_dir_name = lock_path
        .parent()
        .and_then(Path::file_name)
        .ok_or(IdentityError::InitializationRootUnsafe)?;
    let lock_file_name = lock_path
        .file_name()
        .ok_or(IdentityError::InitializationRootUnsafe)?;

    let entries = std::fs::read_dir(data_root).map_err(|_| IdentityError::AccountsUnavailable)?;
    for entry in entries {
        let entry = entry.map_err(|_| IdentityError::AccountsUnavailable)?;
        if entry.file_name() != state_dir_name {
            return Err(IdentityError::InitializationRootUnsafe);
        }
        let state_entries =
            std::fs::read_dir(entry.path()).map_err(|_| IdentityError::AccountsUnavailable)?;
        for state_entry in state_entries {
            let state_entry = state_entry.map_err(|_| IdentityError::AccountsUnavailable)?;
            if state_entry.file_name() != lock_file_name {
                return Err(IdentityError::InitializationRootUnsafe);
            }
        }
    }
    Ok(())
}

fn map_accounts(error: AccountsError) -> IdentityError {
    match error {
        AccountsError::BootstrapAlreadyCompleted => IdentityError::BootstrapAlreadyCompleted,
        AccountsError::EmailCollision => IdentityError::BootstrapConflict,
        AccountsError::AuditFailure => IdentityError::AuditFailure,
        _ => IdentityError::AccountsUnavailable,
    }
}

fn map_bootstrap(error: AccountsError) -> IdentityError {
    match error {
        AccountsError::BootstrapAlreadyCompleted => IdentityError::BootstrapAlreadyCompleted,
        AccountsError::EmailCollision | AccountsError::ConstraintViolation(_) => {
            IdentityError::BootstrapConflict
        }
        AccountsError::AuditFailure => IdentityError::AuditFailure,
        AccountsError::InvalidInput(_) => IdentityError::InvalidAccountInput,
        _ => IdentityError::AccountsUnavailable,
    }
}

fn map_upgrade(error: AccountsError) -> IdentityError {
    match error {
        AccountsError::CredentialChanged | AccountsError::AccountUnavailable => {
            IdentityError::InvalidCredentials
        }
        AccountsError::AuditFailure => IdentityError::AuditFailure,
        _ => IdentityError::AccountsUnavailable,
    }
}

fn map_password(error: PasswordError) -> IdentityError {
    match error {
        PasswordError::RandomSource | PasswordError::Hashing | PasswordError::InvalidPolicy => {
            IdentityError::PasswordSubsystemUnavailable
        }
        PasswordError::TooShort | PasswordError::TooLong => IdentityError::InvalidCredentials,
        PasswordError::Blocked => IdentityError::PasswordPolicyRejected,
        PasswordError::UnsupportedCredential => IdentityError::InvalidCredentials,
    }
}

fn map_password_policy(error: PasswordError) -> IdentityError {
    match error {
        PasswordError::TooShort => IdentityError::PasswordTooShort,
        PasswordError::TooLong => IdentityError::PasswordTooLong,
        PasswordError::Blocked => IdentityError::PasswordBlocked,
        _ => IdentityError::PasswordSubsystemUnavailable,
    }
}
