use ma_domain::DomainError;

/// Failure of the trusted approval boundary.
///
/// Messages never carry credential material or database contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalError {
    VerificationFailed,
    EvidenceUnavailable,
    PresentationMissing,
    ChallengeMissing,
    Expired,
    BindingMismatch,
    WrongPrincipal,
    WrongAction,
    WrongAudience,
    Replayed,
    Revoked,
    Superseded,
    Domain(DomainError),
}

impl std::fmt::Display for ApprovalError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::VerificationFailed => formatter.write_str("credential verification failed"),
            Self::EvidenceUnavailable => formatter.write_str("durable evidence is unavailable"),
            Self::PresentationMissing => formatter.write_str("presentation record is missing"),
            Self::ChallengeMissing => formatter.write_str("challenge record is missing"),
            Self::Expired => formatter.write_str("challenge has expired"),
            Self::BindingMismatch => formatter.write_str("approval binding does not match"),
            Self::WrongPrincipal => {
                formatter.write_str("challenge was issued to another principal")
            }
            Self::WrongAction => formatter.write_str("challenge action does not match the request"),
            Self::WrongAudience => formatter.write_str("approval audience does not match"),
            Self::Replayed => formatter.write_str("challenge was already consumed"),
            Self::Revoked => formatter.write_str("challenge was revoked"),
            Self::Superseded => formatter.write_str("challenge was superseded"),
            Self::Domain(error) => write!(formatter, "domain rejected the plan: {error}"),
        }
    }
}

impl std::error::Error for ApprovalError {}

/// Failure of a trusted identity or authorization operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentityError {
    /// No production credential verifier is wired in this build.
    VerifierUnavailable,
    /// No durable evidence source is wired in this build.
    EvidenceUnavailable,
    /// The trusted approval kernel rejected the attempt.
    Kernel(ApprovalError),
    /// The supplied credentials are wrong, unknown, disabled or malformed.
    /// Deliberately indistinguishable from the outside.
    InvalidCredentials,
    /// Every bounded password worker is busy.
    WorkerCapacityUnavailable,
    /// The requested worker capacity is outside the supported range.
    InvalidWorkerCapacity,
    /// The deployment root is not configured.
    DeploymentRootUnavailable,
    /// The deployment root is empty or not absolute.
    DeploymentRootInvalid,
    /// The password executor is shut down.
    PasswordExecutionUnavailable,
    /// A password job panicked or its worker disappeared.
    PasswordExecutionFailed,
    /// A password job exceeded its wait timeout.
    PasswordExecutionTimedOut,
    /// The accounts authority could not be opened or read.
    AccountsUnavailable,
    /// First-account bootstrap was already completed.
    BootstrapAlreadyCompleted,
    /// The first-account bootstrap conflicted with existing state.
    BootstrapConflict,
    /// Account input was malformed.
    InvalidAccountInput,
    /// The initialization data root carries unrelated deployment state.
    InitializationRootUnsafe,
    /// The supplied password is below the creation minimum.
    PasswordTooShort,
    /// The supplied password is above the accepted maximum.
    PasswordTooLong,
    /// The supplied password is a known common choice.
    PasswordBlocked,
    /// The supplied password was rejected by policy.
    PasswordPolicyRejected,
    /// The password subsystem could not complete the operation.
    PasswordSubsystemUnavailable,
    /// A mandatory authentication audit failed and the mutation rolled back.
    AuditFailure,
    /// Authentication is rate limited.
    AuthenticationRateLimited {
        /// Seconds until another attempt is permitted.
        retry_after_seconds: u64,
    },
    /// A session names organization or team context this deployment cannot
    /// verify.
    UnsupportedActiveContext,
    /// The requested context audience is empty, oversized or non-ASCII.
    InvalidAudience,
    /// A supplied client address is not an IP literal.
    InvalidClientAddress,
}

impl From<ApprovalError> for IdentityError {
    fn from(error: ApprovalError) -> Self {
        Self::Kernel(error)
    }
}

impl std::fmt::Display for IdentityError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::VerifierUnavailable => {
                formatter.write_str("no trusted credential verifier is available")
            }
            Self::EvidenceUnavailable => {
                formatter.write_str("no durable approval evidence source is available")
            }
            Self::Kernel(error) => write!(formatter, "approval kernel rejected: {error}"),
            Self::InvalidCredentials => formatter.write_str("invalid credentials"),
            Self::WorkerCapacityUnavailable => {
                formatter.write_str("password worker capacity is unavailable")
            }
            Self::InvalidWorkerCapacity => {
                formatter.write_str("password worker capacity is out of range")
            }
            Self::DeploymentRootUnavailable => {
                formatter.write_str("deployment root is not configured")
            }
            Self::DeploymentRootInvalid => {
                formatter.write_str("deployment root must be a nonempty absolute path")
            }
            Self::PasswordExecutionUnavailable => {
                formatter.write_str("password execution is unavailable")
            }
            Self::PasswordExecutionFailed => formatter.write_str("password execution failed"),
            Self::PasswordExecutionTimedOut => formatter.write_str("password execution timed out"),
            Self::AccountsUnavailable => formatter.write_str("accounts authority is unavailable"),
            Self::BootstrapAlreadyCompleted => {
                formatter.write_str("first-account bootstrap was already completed")
            }
            Self::BootstrapConflict => {
                formatter.write_str("first-account bootstrap conflicted with existing state")
            }
            Self::InvalidAccountInput => formatter.write_str("account input is invalid"),
            Self::InitializationRootUnsafe => {
                formatter.write_str("initialization root carries unrelated deployment state")
            }
            Self::PasswordTooShort => {
                formatter.write_str("password is shorter than the approved minimum")
            }
            Self::PasswordTooLong => formatter.write_str("password exceeds the approved maximum"),
            Self::PasswordBlocked => formatter.write_str("password is a known common choice"),
            Self::PasswordPolicyRejected => formatter.write_str("password was rejected by policy"),
            Self::PasswordSubsystemUnavailable => {
                formatter.write_str("password subsystem is unavailable")
            }
            Self::AuditFailure => formatter
                .write_str("mandatory authentication audit failed; the mutation rolled back"),
            Self::AuthenticationRateLimited {
                retry_after_seconds,
            } => write!(
                formatter,
                "authentication is rate limited; retry after {retry_after_seconds} seconds"
            ),
            Self::UnsupportedActiveContext => {
                formatter.write_str("active organization or team context is not supported")
            }
            Self::InvalidAudience => formatter.write_str("context audience is invalid"),
            Self::InvalidClientAddress => {
                formatter.write_str("client address must be an IP literal")
            }
        }
    }
}

impl std::error::Error for IdentityError {}
