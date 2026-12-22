//! Authoritative email identifier normalization.
//!
//! One value type serves account creation, account lookup, credential
//! verification, future registration contracts and future rate-limit keys.
//! The policy is deliberately conservative and provider-neutral:
//!
//! - surrounding whitespace is trimmed,
//! - only documented ASCII email identifiers are accepted,
//! - ASCII letters are lowercased consistently,
//! - plus-address tags and provider-specific dots are preserved,
//! - control characters, malformed syntax and ambiguous identifiers are
//!   rejected.
//!
//! No provider-specific alias assumption is made. `first.last@example.test`
//! and `firstlast@example.test` remain different identifiers, as do
//! `user+tag@example.test` and `user@example.test`.

use std::fmt;

/// Maximum accepted identifier length in characters (RFC 5321 path bound).
pub const MAX_EMAIL_CHARS: usize = 254;
/// Maximum accepted local-part length in characters (RFC 5321).
pub const MAX_EMAIL_LOCAL_CHARS: usize = 64;
/// Maximum accepted domain length in characters.
pub const MAX_EMAIL_DOMAIN_CHARS: usize = 253;
/// Maximum accepted domain label length in characters.
pub const MAX_EMAIL_LABEL_CHARS: usize = 63;

/// Reason an email identifier was rejected.
///
/// Messages never contain the rejected input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmailError {
    /// The input was empty after trimming whitespace.
    Empty,
    /// The identifier exceeds the accepted length.
    TooLong,
    /// The identifier contains non-ASCII characters.
    NonAscii,
    /// The identifier contains a control character.
    ControlCharacter,
    /// The identifier is not a documented ASCII email shape.
    InvalidSyntax,
}

impl fmt::Display for EmailError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("email identifier must not be empty"),
            Self::TooLong => formatter.write_str("email identifier exceeds the accepted length"),
            Self::NonAscii => formatter.write_str("email identifier must be documented ASCII only"),
            Self::ControlCharacter => {
                formatter.write_str("email identifier must not contain control characters")
            }
            Self::InvalidSyntax => {
                formatter.write_str("email identifier is malformed or ambiguous")
            }
        }
    }
}

impl std::error::Error for EmailError {}

/// A normalized ASCII email identifier.
///
/// Private field, no unchecked constructor. The stored value is the trimmed
/// and ASCII-lowercased form.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EmailIdentifier(String);

impl EmailIdentifier {
    /// Normalizes and validates one identifier.
    ///
    /// Accepted shape: exactly one `@`; a 1 to 64 character local part made of
    /// ASCII letters, digits and ``!#$%&'*+-/=?^_`{|}~.`` with no leading,
    /// trailing or consecutive dot; a domain of 1 to 253 characters made of
    /// dot-separated 1 to 63 character labels of ASCII letters, digits and
    /// hyphens, with no label starting or ending in a hyphen and no empty
    /// label. Total length is at most 254 characters.
    pub fn parse(input: &str) -> Result<Self, EmailError> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(EmailError::Empty);
        }
        if !trimmed.is_ascii() {
            return Err(EmailError::NonAscii);
        }
        if trimmed.chars().any(char::is_control) {
            return Err(EmailError::ControlCharacter);
        }
        if trimmed.chars().count() > MAX_EMAIL_CHARS {
            return Err(EmailError::TooLong);
        }

        let mut parts = trimmed.split('@');
        let local = parts.next().unwrap_or_default();
        let domain = parts.next().ok_or(EmailError::InvalidSyntax)?;
        if parts.next().is_some() {
            return Err(EmailError::InvalidSyntax);
        }
        validate_local_part(local)?;
        validate_domain(domain)?;

        Ok(Self(trimmed.to_ascii_lowercase()))
    }

    /// The normalized identifier.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for EmailIdentifier {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl AsRef<str> for EmailIdentifier {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

fn validate_local_part(local: &str) -> Result<(), EmailError> {
    if local.is_empty() || local.chars().count() > MAX_EMAIL_LOCAL_CHARS {
        return Err(EmailError::InvalidSyntax);
    }
    if local.starts_with('.') || local.ends_with('.') || local.contains("..") {
        return Err(EmailError::InvalidSyntax);
    }
    let atext = |character: char| {
        character.is_ascii_alphanumeric()
            || "!#$%&'*+-/=?^_`{|}~".contains(character)
            || character == '.'
    };
    if !local.chars().all(atext) {
        return Err(EmailError::InvalidSyntax);
    }
    Ok(())
}

fn validate_domain(domain: &str) -> Result<(), EmailError> {
    if domain.is_empty() || domain.chars().count() > MAX_EMAIL_DOMAIN_CHARS {
        return Err(EmailError::InvalidSyntax);
    }
    if domain.starts_with('.') || domain.ends_with('.') || domain.contains("..") {
        return Err(EmailError::InvalidSyntax);
    }
    for label in domain.split('.') {
        if label.is_empty() || label.chars().count() > MAX_EMAIL_LABEL_CHARS {
            return Err(EmailError::InvalidSyntax);
        }
        if label.starts_with('-') || label.ends_with('-') {
            return Err(EmailError::InvalidSyntax);
        }
        if !label
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '-')
        {
            return Err(EmailError::InvalidSyntax);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{EmailError, EmailIdentifier};

    #[test]
    fn case_and_whitespace_normalize_consistently() {
        for input in [
            "User@Example.Test",
            "  user@example.test  ",
            "\tUSER@EXAMPLE.TEST\n",
        ] {
            let parsed = EmailIdentifier::parse(input).expect("supported identifier");
            assert_eq!(parsed.as_str(), "user@example.test");
        }
    }

    #[test]
    fn plus_tags_and_dots_remain_significant() {
        let plain = EmailIdentifier::parse("user@example.test").expect("plain");
        let plus = EmailIdentifier::parse("user+tag@example.test").expect("plus");
        let dotted = EmailIdentifier::parse("u.ser@example.test").expect("dotted");
        assert_ne!(plain, plus);
        assert_ne!(plain, dotted);
        assert_ne!(plus, dotted);
    }

    #[test]
    fn malformed_and_ambiguous_identifiers_are_rejected() {
        for input in [
            "user",
            "@example.test",
            "user@",
            "user@@example.test",
            "user@example@test",
            ".user@example.test",
            "user.@example.test",
            "us..er@example.test",
            "user@example..test",
            "user@.example.test",
            "user@example.test.",
            "user@-example.test",
            "user@example-.test",
            "user name@example.test",
        ] {
            assert_eq!(
                EmailIdentifier::parse(input),
                Err(EmailError::InvalidSyntax),
                "{input:?} must be rejected"
            );
        }
        assert_eq!(EmailIdentifier::parse(""), Err(EmailError::Empty));
        assert_eq!(EmailIdentifier::parse("   "), Err(EmailError::Empty));
    }

    #[test]
    fn control_characters_are_rejected() {
        assert_eq!(
            EmailIdentifier::parse("user\u{0}@example.test"),
            Err(EmailError::ControlCharacter)
        );
        assert_eq!(
            EmailIdentifier::parse("user@exa\u{7}mple.test"),
            Err(EmailError::ControlCharacter)
        );
    }

    #[test]
    fn non_ascii_is_rejected_consistently() {
        assert_eq!(
            EmailIdentifier::parse("usér@example.test"),
            Err(EmailError::NonAscii)
        );
    }

    #[test]
    fn overlong_identifiers_are_rejected() {
        let long_local = format!("{}@example.test", "a".repeat(65));
        assert_eq!(
            EmailIdentifier::parse(&long_local),
            Err(EmailError::InvalidSyntax)
        );
        let long_domain = format!("user@{}", "a".repeat(254));
        assert_eq!(
            EmailIdentifier::parse(&long_domain),
            Err(EmailError::TooLong)
        );
    }
}
