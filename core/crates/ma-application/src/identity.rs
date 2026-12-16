//! Identifier generation and timestamp formatting with TypeScript parity.
//!
//! uuid v7 layout follows server/src/infrastructure/uuid7.ts byte-for-byte;
//! ISO timestamps use the millisecond precision of `Date.prototype.toISOString`.

use chrono::{DateTime, SecondsFormat, Utc};

pub const UUID_V7_INVALID_RANDOMNESS: &str = "uuid randomness source unavailable";

pub type IsoTimestamp = String;

/// RFC 9562 UUIDv7 identical to the TypeScript generator: millisecond
/// timestamp in the first 48 bits big-endian, then random bytes with the
/// version/variant bits forced.
pub fn generate_uuid7(now_ms: i64, mut random: [u8; 16]) -> String {
    let shifted = now_ms.unsigned_abs();
    random[0] = (shifted >> 40) as u8;
    random[1] = (shifted >> 32) as u8;
    random[2] = (shifted >> 24) as u8;
    random[3] = (shifted >> 16) as u8;
    random[4] = (shifted >> 8) as u8;
    random[5] = (shifted & 0xff) as u8;

    random[6] = (random[6] & 0x0f) | 0x70;
    random[8] = (random[8] & 0x3f) | 0x80;

    let hex = random
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32],
    )
}

pub fn new_uuid7() -> Result<String, &'static str> {
    use getrandom::fill;
    let mut bytes = [0u8; 16];
    fill(&mut bytes).map_err(|_| UUID_V7_INVALID_RANDOMNESS)?;
    Ok(generate_uuid7(Utc::now().timestamp_millis(), bytes))
}

pub fn iso_millis(timestamp: DateTime<Utc>) -> IsoTimestamp {
    timestamp.to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid7_has_version_and_variant_bits() {
        let id = generate_uuid7(1_792_880_000_000, [7u8; 16]);
        let hex = id.replace('-', "");
        assert_eq!(hex.len(), 32);
        let version = u8::from_str_radix(&hex[12..13], 16).unwrap();
        assert_eq!(version, 7);
        let variant = u8::from_str_radix(&hex[16..18], 16).unwrap();
        assert_eq!(variant & 0xc0, 0x80);
        assert_eq!(hex[..12], {
            let ms: u64 = 1_792_880_000_000;
            format!("{ms:012x}")
        });
    }

    #[test]
    fn uuid7_matches_ts_bit_math() {
        // TS: bytes[i] = (ts / 2**(40 - 8*i)) & 0xff for i in 0..6.
        let ts_ms = 1_792_880_000_129i64;
        let id = generate_uuid7(ts_ms, [255u8; 16]);
        let hex = id.replace('-', "");
        let ts_part = &hex[..12];
        assert_eq!(u64::from_str_radix(ts_part, 16).unwrap(), 1_792_880_000_129);
        assert_eq!(&hex[12..13], "7");
        assert_eq!(&hex[16..17], "b");
    }

    #[test]
    fn iso_format_matches_to_iso_string_shape() {
        let parsed = DateTime::parse_from_rfc3339("2026-10-21T03:04:05.123456789Z").unwrap();
        let formatted = iso_millis(parsed.with_timezone(&Utc));
        assert_eq!(formatted, "2026-10-21T03:04:05.123Z");
    }
}
