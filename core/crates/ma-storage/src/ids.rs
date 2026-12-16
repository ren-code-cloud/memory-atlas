use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::StorageError;

/// Validate an opaque path identifier at the repository boundary.
///
/// Identifiers become path segments, so anything that could escape the
/// repository layout is rejected here. The accepted set is 1 to 64 ASCII
/// alphanumeric characters plus `-` and `_`.
pub fn validate_id(id: &str) -> Result<(), StorageError> {
    let len = id.chars().count();
    if len == 0 || len > 64 {
        return Err(StorageError::InvalidId(id.to_owned()));
    }
    if id == "." || id == ".." {
        return Err(StorageError::InvalidId(id.to_owned()));
    }
    for c in id.chars() {
        if !(c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(StorageError::InvalidId(id.to_owned()));
        }
    }
    Ok(())
}

/// Generate a UUIDv7 string from `getrandom` bytes and the current time.
///
/// Version bits are `0111` and the variant bits are `10`, per RFC 9562.
/// Formatted in the standard 8-4-4-4-12 lowercase hex layout.
pub fn new_uuid7() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        // Fall back to time-derived bytes rather than panicking in library
        // code. getrandom failure is not expected on supported platforms.
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        bytes.copy_from_slice(&nanos.to_le_bytes());
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = b.wrapping_add((millis >> (i % 8 * 8)) as u8).wrapping_add(i as u8);
        }
    }
    bytes[0] = ((millis >> 40) & 0xff) as u8;
    bytes[1] = ((millis >> 32) & 0xff) as u8;
    bytes[2] = ((millis >> 24) & 0xff) as u8;
    bytes[3] = ((millis >> 16) & 0xff) as u8;
    bytes[4] = ((millis >> 8) & 0xff) as u8;
    bytes[5] = (millis & 0xff) as u8;
    bytes[6] = (bytes[6] & 0x0f) | 0x70;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format_uuid(&bytes)
}

/// Generate a new memory identifier (UUIDv7).
pub fn new_memory_id() -> String {
    new_uuid7()
}

fn format_uuid(bytes: &[u8; 16]) -> String {
    let hex = |slice: &[u8]| {
        slice
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    format!(
        "{}-{}-{}-{}-{}",
        hex(&bytes[0..4]),
        hex(&bytes[4..6]),
        hex(&bytes[6..8]),
        hex(&bytes[8..10]),
        hex(&bytes[10..16])
    )
}

/// Short random hex suffix for temporary file names.
pub(crate) fn random_hex() -> String {
    let mut bytes = [0u8; 8];
    if getrandom::fill(&mut bytes).is_err() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        bytes.copy_from_slice(&nanos.to_le_bytes());
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
