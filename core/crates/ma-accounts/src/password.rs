//! Password policy, Argon2id cryptography and PHC parameter validation.
//!
//! This module owns the approved cryptographic baseline (AUTH-02-01 to
//! AUTH-02-07). It is a low-level credential utility: it can hash and verify a
//! password, but it cannot construct a principal, a session or an approval.
//!
//! Every stored PHC value is validated against explicit minimum and maximum
//! bounds before Argon2 allocates memory. The bounds are conservative and
//! documented here. They are not a claim that untrusted PHC values are safe to
//! feed to any other API.

use std::collections::HashSet;
use std::fmt;
use std::sync::OnceLock;

use argon2::password_hash::{phc::PasswordHash, PasswordHasher, PasswordVerifier};
use argon2::{Algorithm, Argon2, Params, Version};
use zeroize::Zeroizing;

/// Approved Argon2id memory cost in KiB (AUTH-02-02).
pub const ARGON2_MEMORY_KIB: u32 = 19_456;
/// Approved Argon2id iteration count.
pub const ARGON2_ITERATIONS: u32 = 2;
/// Approved Argon2id parallelism.
pub const ARGON2_PARALLELISM: u32 = 1;
/// Approved generated salt length in bytes.
pub const ARGON2_SALT_BYTES: usize = 16;
/// Approved generated output length in bytes.
pub const ARGON2_OUTPUT_BYTES: usize = 32;
/// Approved minimum password length in characters.
pub const PASSWORD_MIN_CHARS: usize = 15;
/// Approved maximum accepted password length in characters.
pub const PASSWORD_MAX_CHARS: usize = 128;
/// Explicit encoded input bound: 128 Unicode scalar values at four UTF-8
/// bytes each.
pub const PASSWORD_MAX_BYTES: usize = 512;

/// Maximum memory accepted from stored PHC material (256 MiB).
pub const MAX_ARGON2_MEMORY_KIB: u32 = 262_144;
/// Maximum iterations accepted from stored PHC material.
pub const MAX_ARGON2_ITERATIONS: u32 = 10;
/// Maximum parallelism accepted from stored PHC material.
pub const MAX_ARGON2_PARALLELISM: u32 = 4;
/// Minimum salt accepted from stored PHC material, matching the approved
/// generated length.
pub const MIN_STORED_SALT_BYTES: usize = 16;
/// Maximum salt accepted from stored PHC material (the PHC salt limit).
pub const MAX_STORED_SALT_BYTES: usize = 48;
/// Minimum output accepted from stored PHC material, matching the approved
/// generated length.
pub const MIN_STORED_OUTPUT_BYTES: usize = 32;
/// Maximum output accepted from stored PHC material.
pub const MAX_STORED_OUTPUT_BYTES: usize = 64;
/// Maximum serialized PHC length accepted before parsing.
pub const MAX_PHC_BYTES: usize = 512;

/// Password or credential failure.
///
/// Messages are static and never contain the password, salt, PHC string or
/// hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordError {
    /// Password is shorter than the approved creation minimum.
    TooShort,
    /// Password exceeds the approved accepted maximum.
    TooLong,
    /// Password is a known common choice.
    Blocked,
    /// Stored credential material is malformed or carries unsupported
    /// parameters.
    UnsupportedCredential,
    /// The operating-system random source failed.
    RandomSource,
    /// Argon2 rejected the operation.
    Hashing,
    /// The requested policy is below the approved floor or above the
    /// documented bounds.
    InvalidPolicy,
}

impl fmt::Display for PasswordError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort => formatter.write_str("password is shorter than the approved minimum"),
            Self::TooLong => formatter.write_str("password exceeds the approved maximum"),
            Self::Blocked => formatter.write_str("password is a known common choice"),
            Self::UnsupportedCredential => {
                formatter.write_str("stored credential material is unsupported")
            }
            Self::RandomSource => formatter.write_str("secure random source unavailable"),
            Self::Hashing => formatter.write_str("password hashing failed"),
            Self::InvalidPolicy => formatter.write_str("password policy is out of bounds"),
        }
    }
}

impl std::error::Error for PasswordError {}

/// Outcome of one cryptographic verification.
///
/// It carries an optional non-downgrading upgrade target. The target is only
/// present when every stored parameter is at or below the policy and the
/// combined target raises at least one dimension without lowering another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasswordVerification {
    verified: bool,
    upgrade_target: Option<PasswordPolicy>,
}

impl PasswordVerification {
    /// Whether the supplied password matched.
    pub fn verified(&self) -> bool {
        self.verified
    }

    /// Whether a safe non-downgrading upgrade target exists.
    pub fn needs_upgrade(&self) -> bool {
        self.upgrade_target.is_some()
    }

    /// The non-downgrading target, when one exists.
    pub fn upgrade_target(&self) -> Option<&PasswordPolicy> {
        self.upgrade_target.as_ref()
    }
}

/// Origin of a password credential.
///
/// Encodes the construction invariant so a credential minted for one purpose
/// cannot be persisted as another. No public API exposes or sets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CredentialOrigin {
    /// Produced by the approved creation policy.
    Generated,
    /// Produced by the trusted upgrade rehash of a verified password.
    Upgrade,
    /// Read from the accounts database.
    Stored,
    /// Produced for dummy verification only.
    Dummy,
}

/// Opaque stored password credential.
///
/// The PHC material and its origin are private. A value can be produced by
/// [`PasswordPolicy::hash`], by the accounts store when it reads a row, or
/// internally by the trusted upgrade path. The `Debug` output is redacted.
#[derive(Clone, PartialEq, Eq)]
pub struct PasswordCredential {
    material: String,
    origin: CredentialOrigin,
}

impl PasswordCredential {
    pub(crate) fn from_stored(material: String) -> Self {
        Self {
            material,
            origin: CredentialOrigin::Stored,
        }
    }

    fn generated(material: String) -> Self {
        Self {
            material,
            origin: CredentialOrigin::Generated,
        }
    }

    fn upgraded(material: String) -> Self {
        Self {
            material,
            origin: CredentialOrigin::Upgrade,
        }
    }

    fn dummy(material: String) -> Self {
        Self {
            material,
            origin: CredentialOrigin::Dummy,
        }
    }

    pub(crate) fn as_stored(&self) -> &str {
        &self.material
    }

    pub(crate) fn is_generated(&self) -> bool {
        self.origin == CredentialOrigin::Generated
    }

    pub(crate) fn is_upgrade(&self) -> bool {
        self.origin == CredentialOrigin::Upgrade
    }

    pub(crate) fn is_dummy(&self) -> bool {
        self.origin == CredentialOrigin::Dummy
    }

    /// Verifies a candidate password against this credential under the
    /// supplied policy.
    pub fn verify(
        &self,
        password: &str,
        policy: &PasswordPolicy,
    ) -> Result<PasswordVerification, PasswordError> {
        policy.verify(password, self)
    }
}

impl fmt::Debug for PasswordCredential {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("PasswordCredential(<redacted>)")
    }
}

/// Argon2id policy with a mandatory floor and an upgrade target.
///
/// The floor is fixed at the approved values and cannot be lowered. The target
/// defaults to the floor and may be raised within the documented bounds, which
/// is how a future policy increase is expressed and how upgrade behavior is
/// exercised in tests without weakening the floor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasswordPolicy {
    target_memory_kib: u32,
    target_iterations: u32,
    target_parallelism: u32,
}

impl PasswordPolicy {
    /// The approved policy: target equals the mandatory floor.
    pub const fn approved() -> Self {
        Self {
            target_memory_kib: ARGON2_MEMORY_KIB,
            target_iterations: ARGON2_ITERATIONS,
            target_parallelism: ARGON2_PARALLELISM,
        }
    }

    /// A policy with a raised upgrade target.
    ///
    /// The target must be at or above the approved floor and within the
    /// documented verification bounds. It can never weaken the floor.
    pub fn with_upgrade_target(
        memory_kib: u32,
        iterations: u32,
        parallelism: u32,
    ) -> Result<Self, PasswordError> {
        if !(ARGON2_MEMORY_KIB..=MAX_ARGON2_MEMORY_KIB).contains(&memory_kib)
            || !(ARGON2_ITERATIONS..=MAX_ARGON2_ITERATIONS).contains(&iterations)
            || !(ARGON2_PARALLELISM..=MAX_ARGON2_PARALLELISM).contains(&parallelism)
        {
            return Err(PasswordError::InvalidPolicy);
        }
        Ok(Self {
            target_memory_kib: memory_kib,
            target_iterations: iterations,
            target_parallelism: parallelism,
        })
    }

    /// Target memory cost in KiB.
    pub fn memory_kib(&self) -> u32 {
        self.target_memory_kib
    }

    /// Target iteration count.
    pub fn iterations(&self) -> u32 {
        self.target_iterations
    }

    /// Target parallelism.
    pub fn parallelism(&self) -> u32 {
        self.target_parallelism
    }

    /// Validates a password for creation or change.
    pub fn check_creation(&self, password: &str) -> Result<(), PasswordError> {
        let characters = password.chars().count();
        if characters < PASSWORD_MIN_CHARS {
            return Err(PasswordError::TooShort);
        }
        if characters > PASSWORD_MAX_CHARS || password.len() > PASSWORD_MAX_BYTES {
            return Err(PasswordError::TooLong);
        }
        if common_passwords().contains(&password.to_ascii_lowercase()) {
            return Err(PasswordError::Blocked);
        }
        Ok(())
    }

    /// Validates the bounds of a password offered for verification.
    ///
    /// The creation minimum is deliberately not applied retroactively here
    /// (AUTH-02 policy note). Only the accepted maximum and encoded bound are
    /// enforced.
    pub fn check_verification_input(&self, password: &str) -> Result<(), PasswordError> {
        if password.is_empty() {
            return Err(PasswordError::TooShort);
        }
        if password.chars().count() > PASSWORD_MAX_CHARS || password.len() > PASSWORD_MAX_BYTES {
            return Err(PasswordError::TooLong);
        }
        Ok(())
    }

    /// Hashes a new password with a fresh random salt after the creation policy.
    pub fn hash(&self, password: &str) -> Result<PasswordCredential, PasswordError> {
        self.check_creation(password)?;
        let mut salt = [0u8; ARGON2_SALT_BYTES];
        getrandom::fill(&mut salt).map_err(|_| PasswordError::RandomSource)?;
        Ok(PasswordCredential::generated(
            self.hash_phc(password, &salt)?,
        ))
    }

    /// Explicit-salt hashing for crate-local tests only.
    ///
    /// Not reachable downstream. It still applies the creation policy.
    #[cfg(test)]
    pub(crate) fn hash_with_salt(
        &self,
        password: &str,
        salt: &[u8],
    ) -> Result<PasswordCredential, PasswordError> {
        self.check_creation(password)?;
        Ok(PasswordCredential::generated(
            self.hash_phc(password, salt)?,
        ))
    }

    /// Trusted upgrade rehash of an already verified password.
    ///
    /// Applies the verification input bounds but not the creation minimum or
    /// blocklist, so an older legitimate password is not retroactively
    /// rejected. The returned credential is marked as upgrade-only and cannot
    /// be used for bootstrap.
    pub(crate) fn hash_for_upgrade(
        &self,
        password: &str,
    ) -> Result<PasswordCredential, PasswordError> {
        self.check_verification_input(password)?;
        let mut salt = [0u8; ARGON2_SALT_BYTES];
        getrandom::fill(&mut salt).map_err(|_| PasswordError::RandomSource)?;
        Ok(PasswordCredential::upgraded(
            self.hash_phc(password, &salt)?,
        ))
    }

    fn hash_phc(&self, password: &str, salt: &[u8]) -> Result<String, PasswordError> {
        self.hash_phc_bytes(password.as_bytes(), salt)
    }

    fn hash_phc_bytes(&self, password: &[u8], salt: &[u8]) -> Result<String, PasswordError> {
        if !(MIN_STORED_SALT_BYTES..=MAX_STORED_SALT_BYTES).contains(&salt.len()) {
            return Err(PasswordError::UnsupportedCredential);
        }
        let params = Params::new(
            self.target_memory_kib,
            self.target_iterations,
            self.target_parallelism,
            Some(ARGON2_OUTPUT_BYTES),
        )
        .map_err(|_| PasswordError::InvalidPolicy)?;
        let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
        let password = Zeroizing::new(password.to_vec());
        let hash = argon2
            .hash_password_with_salt(password.as_slice(), salt)
            .map_err(|_| PasswordError::Hashing)?;
        Ok(hash.to_string())
    }

    /// Generates a dummy credential for unknown-account verification.
    ///
    /// The dummy password is 32 random bytes that are never returned or
    /// stored. The resulting credential is marked dummy-only and cannot be
    /// persisted as an account credential.
    pub fn dummy_credential(&self) -> Result<PasswordCredential, PasswordError> {
        let mut secret = Zeroizing::new([0u8; 32]);
        getrandom::fill(secret.as_mut()).map_err(|_| PasswordError::RandomSource)?;
        let mut salt = [0u8; ARGON2_SALT_BYTES];
        getrandom::fill(&mut salt).map_err(|_| PasswordError::RandomSource)?;
        Ok(PasswordCredential::dummy(
            self.hash_phc_bytes(&secret[..], &salt)?,
        ))
    }

    /// Validates that stored credential parameters meet this policy's target
    /// and the documented bounds.
    ///
    /// Only a credential produced by the approved creation policy is
    /// eligible. Stored, dummy and upgrade-only credentials are rejected.
    pub fn check_credential(&self, credential: &PasswordCredential) -> Result<(), PasswordError> {
        if !credential.is_generated() {
            return Err(PasswordError::UnsupportedCredential);
        }
        let validated = ValidatedPhc::parse(credential.as_stored())?;
        if validated.memory_kib < self.target_memory_kib
            || validated.iterations < self.target_iterations
            || validated.parallelism < self.target_parallelism
        {
            return Err(PasswordError::UnsupportedCredential);
        }
        Ok(())
    }

    /// Validates that an upgrade-only credential meets this policy's target
    /// and the documented bounds.
    pub(crate) fn check_upgrade_credential(
        &self,
        credential: &PasswordCredential,
    ) -> Result<(), PasswordError> {
        if !credential.is_upgrade() {
            return Err(PasswordError::UnsupportedCredential);
        }
        let validated = ValidatedPhc::parse(credential.as_stored())?;
        if validated.memory_kib < self.target_memory_kib
            || validated.iterations < self.target_iterations
            || validated.parallelism < self.target_parallelism
        {
            return Err(PasswordError::UnsupportedCredential);
        }
        Ok(())
    }

    /// Verifies a password against stored PHC material.
    ///
    /// The stored value is validated against algorithm, version, parameter
    /// minimums, documented maximums, salt and output constraints before any
    /// Argon2 allocation.
    pub fn verify(
        &self,
        password: &str,
        credential: &PasswordCredential,
    ) -> Result<PasswordVerification, PasswordError> {
        self.check_verification_input(password)?;
        let stored_phc = credential.as_stored();
        let validated = ValidatedPhc::parse(stored_phc)?;
        let params = Params::new(
            validated.memory_kib,
            validated.iterations,
            validated.parallelism,
            Some(validated.output_bytes as usize),
        )
        .map_err(|_| PasswordError::UnsupportedCredential)?;
        let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
        let parsed =
            PasswordHash::new(stored_phc).map_err(|_| PasswordError::UnsupportedCredential)?;
        let password = Zeroizing::new(password.as_bytes().to_vec());
        match argon2.verify_password(password.as_slice(), &parsed) {
            Ok(()) => Ok(PasswordVerification {
                verified: true,
                upgrade_target: validated.non_downgrading_target(self),
            }),
            Err(_) => Ok(PasswordVerification {
                verified: false,
                upgrade_target: None,
            }),
        }
    }

    /// Performs a verification whose result is discarded.
    ///
    /// Used for unknown accounts and hidden-account states so the cost of a
    /// real verification is still paid. Returns the error category only.
    pub fn verify_dummy(
        &self,
        dummy: &PasswordCredential,
        password: &str,
    ) -> Result<(), PasswordError> {
        if !dummy.is_dummy() {
            return Err(PasswordError::UnsupportedCredential);
        }
        let bounded = if self.check_verification_input(password).is_ok() {
            Zeroizing::new(password.to_owned())
        } else {
            Zeroizing::new("dummy-password-value".to_owned())
        };
        match self.verify(&bounded, dummy)? {
            verification if verification.verified() => {
                // A random dummy secret matching is cryptographically
                // negligible; never treat it as authentication.
                Err(PasswordError::UnsupportedCredential)
            }
            _ => Ok(()),
        }
    }
}

/// Validated PHC facts.
#[derive(Debug, Clone, Copy)]
struct ValidatedPhc {
    memory_kib: u32,
    iterations: u32,
    parallelism: u32,
    output_bytes: u32,
}

impl ValidatedPhc {
    fn parse(material: &str) -> Result<Self, PasswordError> {
        if material.is_empty() || material.len() > MAX_PHC_BYTES {
            return Err(PasswordError::UnsupportedCredential);
        }
        if !material.is_ascii()
            || material
                .chars()
                .any(|character| character.is_control() || character.is_whitespace())
        {
            return Err(PasswordError::UnsupportedCredential);
        }
        if !material.starts_with("$argon2id$v=19$") {
            return Err(PasswordError::UnsupportedCredential);
        }
        let segments: Vec<&str> = material.split('$').collect();
        if segments.len() != 6 || !segments[0].is_empty() {
            return Err(PasswordError::UnsupportedCredential);
        }
        if segments[1] != "argon2id" || segments[2] != "v=19" {
            return Err(PasswordError::UnsupportedCredential);
        }

        let (mut memory, mut iterations, mut parallelism) = (None, None, None);
        for part in segments[3].split(',') {
            let (key, value) = part
                .split_once('=')
                .ok_or(PasswordError::UnsupportedCredential)?;
            if value.is_empty()
                || !value.bytes().all(|byte| byte.is_ascii_digit())
                || (value.len() > 1 && value.starts_with('0'))
            {
                return Err(PasswordError::UnsupportedCredential);
            }
            let parsed: u32 = value
                .parse()
                .map_err(|_| PasswordError::UnsupportedCredential)?;
            let slot = match key {
                "m" => &mut memory,
                "t" => &mut iterations,
                "p" => &mut parallelism,
                _ => return Err(PasswordError::UnsupportedCredential),
            };
            if slot.replace(parsed).is_some() {
                return Err(PasswordError::UnsupportedCredential);
            }
        }
        let (memory_kib, iterations, parallelism) = (
            memory.ok_or(PasswordError::UnsupportedCredential)?,
            iterations.ok_or(PasswordError::UnsupportedCredential)?,
            parallelism.ok_or(PasswordError::UnsupportedCredential)?,
        );
        if !(ARGON2_MEMORY_KIB..=MAX_ARGON2_MEMORY_KIB).contains(&memory_kib)
            || !(ARGON2_ITERATIONS..=MAX_ARGON2_ITERATIONS).contains(&iterations)
            || !(ARGON2_PARALLELISM..=MAX_ARGON2_PARALLELISM).contains(&parallelism)
        {
            return Err(PasswordError::UnsupportedCredential);
        }

        let parsed =
            PasswordHash::new(material).map_err(|_| PasswordError::UnsupportedCredential)?;
        let salt = parsed
            .salt
            .as_ref()
            .ok_or(PasswordError::UnsupportedCredential)?;
        let output = parsed
            .hash
            .as_ref()
            .ok_or(PasswordError::UnsupportedCredential)?;
        let salt_len = salt.to_string().len();
        if !(MIN_STORED_SALT_BYTES..=MAX_STORED_SALT_BYTES).contains(&salt_len) {
            return Err(PasswordError::UnsupportedCredential);
        }
        let output_bytes = output.len();
        if !(MIN_STORED_OUTPUT_BYTES..=MAX_STORED_OUTPUT_BYTES).contains(&output_bytes) {
            return Err(PasswordError::UnsupportedCredential);
        }

        Ok(Self {
            memory_kib,
            iterations,
            parallelism,
            output_bytes: output_bytes as u32,
        })
    }

    /// Conservative non-downgrading upgrade target.
    ///
    /// Each dimension is the larger of the stored value and the policy
    /// target, so an upgrade can never lower memory, iterations or
    /// parallelism. Returns `None` when nothing would change, when a combined
    /// target would exceed the documented maximum, or when the stored output
    /// length is above the approved generated length (a stronger output is
    /// preserved by deferring the upgrade).
    fn non_downgrading_target(&self, policy: &PasswordPolicy) -> Option<PasswordPolicy> {
        let memory_kib = self.memory_kib.max(policy.target_memory_kib);
        let iterations = self.iterations.max(policy.target_iterations);
        let parallelism = self.parallelism.max(policy.target_parallelism);
        if (memory_kib, iterations, parallelism)
            == (self.memory_kib, self.iterations, self.parallelism)
        {
            return None;
        }
        if memory_kib > MAX_ARGON2_MEMORY_KIB
            || iterations > MAX_ARGON2_ITERATIONS
            || parallelism > MAX_ARGON2_PARALLELISM
        {
            return None;
        }
        if self.output_bytes != ARGON2_OUTPUT_BYTES as u32 {
            return None;
        }
        PasswordPolicy::with_upgrade_target(memory_kib, iterations, parallelism).ok()
    }
}

fn common_passwords() -> &'static HashSet<String> {
    static PASSWORDS: OnceLock<HashSet<String>> = OnceLock::new();
    PASSWORDS.get_or_init(|| {
        include_str!("common_passwords.txt")
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_ascii_lowercase)
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::{
        PasswordCredential, PasswordError, PasswordPolicy, ARGON2_ITERATIONS, ARGON2_MEMORY_KIB,
        ARGON2_PARALLELISM, PASSWORD_MAX_CHARS,
    };

    // Fast policy used only where the test exercises policy logic. Correctness
    // tests use the approved policy.
    const PASS: &str = "correct horse battery staple";

    #[test]
    fn approved_policy_produces_a_valid_argon2id_phc() {
        let policy = PasswordPolicy::approved();
        let credential = policy.hash(PASS).expect("hash");
        assert!(credential.as_stored().starts_with("$argon2id$v=19$"));
        assert!(credential.as_stored().contains(&format!(
            "m={ARGON2_MEMORY_KIB},t={ARGON2_ITERATIONS},p={ARGON2_PARALLELISM}"
        )));
        let verification = policy.verify(PASS, &credential).expect("verify");
        assert!(verification.verified());
        assert!(!verification.needs_upgrade());
    }

    #[test]
    fn incorrect_password_fails() {
        let policy = PasswordPolicy::approved();
        let credential = policy.hash(PASS).expect("hash");
        let verification = policy
            .verify("wrong password value", &credential)
            .expect("verify");
        assert!(!verification.verified());
    }

    #[test]
    fn identical_passwords_get_independent_salts() {
        let policy = PasswordPolicy::approved();
        let first = policy.hash(PASS).expect("hash");
        let second = policy.hash(PASS).expect("hash");
        assert_ne!(first, second);
    }

    #[test]
    fn malformed_and_unsupported_phc_values_are_rejected() {
        let policy = PasswordPolicy::approved();
        for bad in [
            "",
            "plaintext",
            "$argon2i$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
            "$argon2id$v=16$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
            "$argon2id$v=19$m=1024,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
            "$argon2id$v=19$m=19456,t=1,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
            "$argon2id$v=19$m=19456,t=2,p=0$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
            "$argon2id$v=19$m=19456,t=2$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
            "$argon2id$v=19$m=19456,m=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
            "$argon2id$v=19$m=19456,t=2,p=1,x=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
            "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA",
            "$argon2id$v=19$m=19456,t=2,p=1$$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
        ] {
            assert_eq!(
                policy.verify(
                    PASS,
                    &PasswordCredential::from_stored(bad.to_owned())
                )
                .unwrap_err(),
                PasswordError::UnsupportedCredential,
                "{bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn excessive_parameters_are_rejected_before_allocation() {
        let policy = PasswordPolicy::approved();
        for bad in [
            "$argon2id$v=19$m=4294967295,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
            "$argon2id$v=19$m=19456,t=4294967295,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
            "$argon2id$v=19$m=19456,t=2,p=4294967295$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
        ] {
            assert_eq!(
                policy
                    .verify(PASS, &PasswordCredential::from_stored(bad.to_owned()))
                    .unwrap_err(),
                PasswordError::UnsupportedCredential
            );
        }
    }

    #[test]
    fn password_length_bounds_are_enforced() {
        let policy = PasswordPolicy::approved();
        assert_eq!(
            policy.hash(&"a".repeat(14)).unwrap_err(),
            PasswordError::TooShort
        );
        policy
            .hash(&format!("{} x", "a".repeat(13)))
            .expect("15 characters");
        policy.hash(&"a".repeat(128)).expect("128 characters");
        assert_eq!(
            policy.hash(&"a".repeat(129)).unwrap_err(),
            PasswordError::TooLong
        );
        // Verification does not apply the creation minimum retroactively.
        assert!(policy.check_verification_input("short").is_ok());
        assert_eq!(
            policy.check_verification_input(&"a".repeat(PASSWORD_MAX_CHARS + 1)),
            Err(PasswordError::TooLong)
        );
    }

    #[test]
    fn passphrases_with_spaces_and_significant_whitespace_work() {
        let policy = PasswordPolicy::approved();
        let spaced = "  leading and trailing spaces  ";
        let phc = policy.hash(spaced).expect("hash");
        assert!(policy.verify(spaced, &phc).expect("verify").verified());
        assert!(!policy
            .verify("leading and trailing spaces", &phc)
            .expect("verify")
            .verified());
        assert!(!policy
            .verify("  leading and trailing spaces", &phc)
            .expect("verify")
            .verified());
    }

    #[test]
    fn blocked_common_passwords_are_rejected() {
        let policy = PasswordPolicy::approved();
        // Present in the vendored NCSC-derived list.
        assert_eq!(
            policy.hash("000000000000000").unwrap_err(),
            PasswordError::Blocked
        );
        assert_eq!(
            policy.hash("010203040506070809").unwrap_err(),
            PasswordError::Blocked
        );
    }

    #[test]
    fn unicode_handling_is_consistent_code_point_matching() {
        let policy = PasswordPolicy::approved();
        let composed = "pässwörd-pässwörd";
        let phc = policy.hash(composed).expect("hash");
        assert!(policy.verify(composed, &phc).expect("verify").verified());
        // No Unicode normalization is applied: a decomposed form is a
        // different password.
        let decomposed = "pa\u{308}sswo\u{308}rd-pa\u{308}sswo\u{308}rd";
        assert!(!policy.verify(decomposed, &phc).expect("verify").verified());
    }

    #[test]
    fn raised_target_marks_supported_credential_for_upgrade() {
        let baseline = PasswordPolicy::approved();
        let phc = baseline.hash(PASS).expect("hash");
        let raised =
            PasswordPolicy::with_upgrade_target(ARGON2_MEMORY_KIB * 2, 3, 1).expect("policy");
        let verification = raised.verify(PASS, &phc).expect("verify");
        assert!(verification.verified());
        assert!(verification.needs_upgrade());
        let upgraded = raised.hash(PASS).expect("upgrade hash");
        let recheck = raised.verify(PASS, &upgraded).expect("verify");
        assert!(recheck.verified());
        assert!(!recheck.needs_upgrade());
    }

    #[test]
    fn policy_cannot_be_lowered_below_the_approved_floor() {
        assert_eq!(
            PasswordPolicy::with_upgrade_target(ARGON2_MEMORY_KIB - 1, 2, 1),
            Err(PasswordError::InvalidPolicy)
        );
        assert_eq!(
            PasswordPolicy::with_upgrade_target(ARGON2_MEMORY_KIB, 1, 1),
            Err(PasswordError::InvalidPolicy)
        );
        assert_eq!(
            PasswordPolicy::with_upgrade_target(ARGON2_MEMORY_KIB, 2, 0),
            Err(PasswordError::InvalidPolicy)
        );
    }

    #[test]
    fn dummy_verification_never_reports_success() {
        let policy = PasswordPolicy::approved();
        let dummy = policy.dummy_credential().expect("dummy");
        policy
            .verify_dummy(&dummy, PASS)
            .expect("dummy verification runs");
        policy
            .verify_dummy(&dummy, "another candidate value")
            .expect("dummy verification runs");
    }

    #[test]
    fn error_display_never_contains_credential_material() {
        let policy = PasswordPolicy::approved();
        let credential = policy.hash(PASS).expect("hash");
        let malformed =
            super::PasswordCredential::from_stored(format!("{}$extra", credential.as_stored()));
        let error = policy.verify(PASS, &malformed).expect_err("malformed");
        let rendered = format!("{error:?} {error}");
        assert!(!rendered.contains(PASS));
        assert!(!rendered.contains("argon2id"));
    }

    #[test]
    fn upgrade_target_never_lowers_a_stored_parameter() {
        // Regression scenario: stored memory is above the configured target
        // while stored iterations are below it. The combined target must
        // raise iterations without lowering memory.
        let stored_policy = PasswordPolicy::with_upgrade_target(ARGON2_MEMORY_KIB * 4, 2, 1)
            .expect("stored policy");
        let stored = stored_policy
            .hash_with_salt(PASS, &[7u8; 16])
            .expect("stored hash");
        let raised =
            PasswordPolicy::with_upgrade_target(ARGON2_MEMORY_KIB, 3, 1).expect("raised policy");
        let verification = raised.verify(PASS, &stored).expect("verify");
        assert!(verification.verified());
        assert!(verification.needs_upgrade());
        let target = verification.upgrade_target().expect("target");
        assert_eq!(target.memory_kib(), ARGON2_MEMORY_KIB * 4);
        assert_eq!(target.iterations(), 3);
        assert_eq!(target.parallelism(), 1);
    }

    #[test]
    fn stronger_stored_credential_is_not_downgraded() {
        let strong = PasswordPolicy::with_upgrade_target(ARGON2_MEMORY_KIB * 2, 3, 2)
            .expect("strong policy");
        let credential = strong.hash(PASS).expect("hash");
        let baseline = PasswordPolicy::approved();
        let verification = baseline.verify(PASS, &credential).expect("verify");
        assert!(verification.verified());
        assert!(
            !verification.needs_upgrade(),
            "a stronger credential must not be marked for a lowering upgrade"
        );
    }

    #[test]
    fn mixed_parameter_upgrade_uses_the_maximum_per_dimension() {
        let stored_policy = PasswordPolicy::with_upgrade_target(ARGON2_MEMORY_KIB * 2, 2, 1)
            .expect("stored policy");
        let stored = stored_policy.hash(PASS).expect("hash");
        let raised =
            PasswordPolicy::with_upgrade_target(ARGON2_MEMORY_KIB, 4, 1).expect("raised policy");
        let verification = raised.verify(PASS, &stored).expect("verify");
        let target = verification.upgrade_target().expect("target");
        assert_eq!(target.memory_kib(), ARGON2_MEMORY_KIB * 2);
        assert_eq!(target.iterations(), 4);
        assert_eq!(target.parallelism(), 1);
    }

    #[test]
    fn explicit_salt_hashing_still_applies_the_creation_policy() {
        let policy = PasswordPolicy::approved();
        let salt = [7u8; 16];
        assert_eq!(
            policy.hash_with_salt("short", &salt).unwrap_err(),
            PasswordError::TooShort
        );
        assert_eq!(
            policy.hash_with_salt("000000000000000", &salt).unwrap_err(),
            PasswordError::Blocked
        );
    }

    #[test]
    fn dummy_verification_rejects_non_dummy_credentials() {
        let policy = PasswordPolicy::approved();
        let generated = policy.hash(PASS).expect("hash");
        assert_eq!(
            policy.verify_dummy(&generated, PASS),
            Err(PasswordError::UnsupportedCredential)
        );
    }

    #[test]
    fn credential_debug_is_redacted_in_nested_formatting() {
        let policy = PasswordPolicy::approved();
        let credential = policy.hash(PASS).expect("hash");
        let stored = credential.as_stored().to_owned();
        for rendered in [
            format!("{credential:?}"),
            format!("{credential:#?}"),
            format!("{:?}", vec![&credential]),
            format!("{:#?}", Some(vec![&credential])),
        ] {
            assert!(!rendered.contains(&stored));
            assert!(!rendered.contains("argon2id"));
            assert!(rendered.contains("redacted"));
        }
    }
}
