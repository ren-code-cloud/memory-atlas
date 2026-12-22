//! UUIDv7 generation for fixture and record identifiers.
//!
//! This is the same algorithm the repository storage crate uses: version bits
//! `0111`, variant bits `10`, standard 8-4-4-4-12 lowercase hex layout. It is an
//! ordinary identifier utility, not a trusted identity primitive.

use std::time::{SystemTime, UNIX_EPOCH};

/// Generate a UUIDv7 string from `getrandom` bytes and the current time.
pub(crate) fn new_uuid7() -> String {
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
            *b = b
                .wrapping_add((millis >> (i % 8 * 8)) as u8)
                .wrapping_add(i as u8);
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

fn format_uuid(bytes: &[u8; 16]) -> String {
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}
