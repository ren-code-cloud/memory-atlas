//! Structural validation of stored password credential material.
//!
//! This is a shape guard, not cryptography. It proves that a value is a
//! plausible Argon2id PHC string with the expected components. It does not
//! prove that the hash was produced by Argon2id, that the parameters meet the
//! approved floor, or that any password matches. Full PHC parsing,
//! cryptographic verification and parameter-floor enforcement belong to the
//! future trusted authentication implementation.

use std::collections::BTreeSet;

use crate::error::AccountsError;

const ARGON2ID_PREFIX: &str = "$argon2id$";
const SUPPORTED_VERSION: &str = "v=19";
/// Structural minimum, not an entropy or security claim.
const MIN_SALT_CHARS: usize = 8;
/// Structural minimum, not an entropy or security claim.
const MIN_HASH_CHARS: usize = 16;

fn invalid(message: impl Into<String>) -> AccountsError {
    AccountsError::InvalidInput(message.into())
}

/// Validates the structural shape of Argon2id password credential material.
///
/// Accepted shape:
///
/// ```text
/// $argon2id$v=19$m=<digits>,t=<digits>,p=<digits>$<salt>$<hash>
/// ```
///
/// The salt and hash components are unpadded base64. The parameter keys must
/// appear once each, in any order, with canonical positive decimal values.
///
/// Guarantees:
///
/// - Plain text, empty values and unsupported algorithm identifiers are
///   rejected.
/// - Missing version, parameter, salt or hash components are rejected.
/// - Malformed or duplicate parameters are rejected.
/// - Whitespace and control characters are rejected.
///
/// Non-guarantees: cryptographic validity, parameter security, salt entropy,
/// hash length adequacy and constant-time comparison.
pub fn validate_password_credential_material(material: &str) -> Result<(), AccountsError> {
    if material.is_empty() {
        return Err(invalid("password credential material must not be empty"));
    }
    if material
        .chars()
        .any(|character| character.is_control() || character.is_whitespace())
    {
        return Err(invalid(
            "password credential material must not contain whitespace or control characters",
        ));
    }
    if !material.starts_with(ARGON2ID_PREFIX) {
        return Err(invalid(
            "password credential material is not an Argon2id PHC representation",
        ));
    }

    let segments: Vec<&str> = material.split('$').collect();
    if segments.len() != 6 || !segments[0].is_empty() {
        return Err(invalid(
            "Argon2id PHC representation has a missing or extra component",
        ));
    }
    if segments[1] != "argon2id" {
        return Err(invalid("unsupported password algorithm identifier"));
    }
    if segments[2] != SUPPORTED_VERSION {
        return Err(invalid("unsupported Argon2 version identifier"));
    }
    validate_parameters(segments[3])?;
    validate_base64_component(segments[4], "salt", MIN_SALT_CHARS)?;
    validate_base64_component(segments[5], "hash", MIN_HASH_CHARS)?;
    Ok(())
}

fn validate_parameters(parameters: &str) -> Result<(), AccountsError> {
    let mut seen = BTreeSet::new();
    let mut order = Vec::new();
    for part in parameters.split(',') {
        let (key, value) = part
            .split_once('=')
            .ok_or_else(|| invalid("Argon2id parameter is not a key=value representation"))?;
        if !matches!(key, "m" | "t" | "p") {
            return Err(invalid(format!(
                "unsupported Argon2id parameter key {key:?}"
            )));
        }
        if !seen.insert(key) {
            return Err(invalid(format!("duplicate Argon2id parameter key {key:?}")));
        }
        order.push(key);
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(invalid(format!(
                "Argon2id parameter {key:?} is not a decimal representation"
            )));
        }
        if value.len() > 1 && value.starts_with('0') {
            return Err(invalid(format!(
                "Argon2id parameter {key:?} is not canonical"
            )));
        }
        let parsed: u32 = value
            .parse()
            .map_err(|_| invalid(format!("Argon2id parameter {key:?} is out of range")))?;
        if parsed == 0 {
            return Err(invalid(format!(
                "Argon2id parameter {key:?} must be positive"
            )));
        }
    }
    if order != ["m", "t", "p"] {
        return Err(invalid(
            "Argon2id parameters must appear exactly once in the order m,t,p",
        ));
    }
    Ok(())
}

fn validate_base64_component(value: &str, name: &str, minimum: usize) -> Result<(), AccountsError> {
    if value.len() < minimum {
        return Err(invalid(format!("Argon2id {name} component is too short")));
    }
    if !value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/')
    {
        return Err(invalid(format!(
            "Argon2id {name} component is not unpadded base64"
        )));
    }
    if value.len() % 4 == 1 {
        return Err(invalid(format!(
            "Argon2id {name} component has an impossible base64 length"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::validate_password_credential_material;

    const VALID: &str = "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g";

    #[test]
    fn representative_argon2id_phc_is_accepted() {
        validate_password_credential_material(VALID).expect("valid structural fixture");
    }

    #[test]
    fn invalid_credential_representations_are_rejected() {
        for bad in [
            "",
            "plaintext-password",
            "$argon2id$",
            "$argon2id$v=19$",
            "$argon2id$v=19$m=19456,t=2,p=1$",
            "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA",
            "$argon2id$v=19$m=19456,t=2$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
            "$argon2id$v=19$m=abc,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
            "$argon2id$v=19$m=0,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
            "$argon2id$v=19$m=19456,m=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
            "$argon2id$v=19$m=19456,t=2,p=1,x=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
            "$argon2id$v=19$p=1,t=2,m=19456$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
            "$argon2id$v=16$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
            "$argon2i$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
            "$argon2d$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
            "$scrypt$ln=16,r=8,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
            "$argon2id$v=19$m=19456,t=2,p=1$$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
            "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$",
            "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g==extra",
            "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0 c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
        ] {
            assert!(
                validate_password_credential_material(bad).is_err(),
                "{bad:?} must be rejected"
            );
        }
    }
}
