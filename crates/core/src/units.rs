//! Byte sizes and alignment.

use std::fmt;

pub const KIB: u64 = 1024;
pub const MIB: u64 = 1024 * KIB;
pub const GIB: u64 = 1024 * MIB;
pub const TIB: u64 = 1024 * GIB;

/// Every partition start and size Ferrodisk plans is a multiple of this
/// (FAILURE-MODES L18).
pub const ALIGNMENT: u64 = MIB;

/// Rounds `v` up to a multiple of `align`. `align` must be non-zero.
pub fn align_up(v: u64, align: u64) -> u64 {
    assert!(align > 0, "alignment must be non-zero");
    v.div_ceil(align) * align
}

/// Rounds `v` down to a multiple of `align`. `align` must be non-zero.
pub fn align_down(v: u64, align: u64) -> u64 {
    assert!(align > 0, "alignment must be non-zero");
    v - v % align
}

pub fn is_aligned(v: u64, align: u64) -> bool {
    align != 0 && v.is_multiple_of(align)
}

/// A byte count that formats itself in binary units (`1.5 GiB`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Bytes(pub u64);

impl fmt::Display for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const UNITS: [(&str, u64); 4] = [("TiB", TIB), ("GiB", GIB), ("MiB", MIB), ("KiB", KIB)];
        for (name, size) in UNITS {
            if self.0 >= size {
                let whole = self.0 / size;
                let tenths = (self.0 % size) * 10 / size;
                return if tenths == 0 {
                    write!(f, "{whole} {name}")
                } else {
                    write!(f, "{whole}.{tenths} {name}")
                };
            }
        }
        write!(f, "{} B", self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseSizeError {
    #[error("'{0}' is not a size; use a number with a unit, like 500GiB or 20MB")]
    Invalid(String),
    #[error("'{0}' is too large")]
    Overflow(String),
}

/// Parses `500GiB`, `20 MB`, `4096`, `1.5TiB`. Binary (KiB) and decimal (KB)
/// units are both accepted; a bare number is bytes.
pub fn parse_size(input: &str) -> Result<u64, ParseSizeError> {
    let s = input.trim();
    let split = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    let (num, unit) = s.split_at(split);
    let unit = unit.trim().to_ascii_lowercase();
    let mult: u64 = match unit.as_str() {
        "" | "b" => 1,
        "k" | "kib" => KIB,
        "kb" => 1_000,
        "m" | "mib" => MIB,
        "mb" => 1_000_000,
        "g" | "gib" => GIB,
        "gb" => 1_000_000_000,
        "t" | "tib" => TIB,
        "tb" => 1_000_000_000_000,
        _ => return Err(ParseSizeError::Invalid(input.to_string())),
    };
    if num.is_empty() {
        return Err(ParseSizeError::Invalid(input.to_string()));
    }
    let (int_part, frac_part) = match num.split_once('.') {
        Some((i, f)) => (i, f),
        None => (num, ""),
    };
    if frac_part.contains('.') || (int_part.is_empty() && frac_part.is_empty()) {
        return Err(ParseSizeError::Invalid(input.to_string()));
    }
    let int: u64 = if int_part.is_empty() {
        0
    } else {
        int_part
            .parse()
            .map_err(|_| ParseSizeError::Invalid(input.to_string()))?
    };
    let mut total = int
        .checked_mul(mult)
        .ok_or_else(|| ParseSizeError::Overflow(input.to_string()))?;
    if !frac_part.is_empty() {
        let digits = frac_part.len().min(9) as u32;
        let frac: u64 = frac_part[..digits as usize]
            .parse()
            .map_err(|_| ParseSizeError::Invalid(input.to_string()))?;
        let scale = 10u64.pow(digits);
        let add = (frac as u128 * mult as u128 / scale as u128) as u64;
        total = total
            .checked_add(add)
            .ok_or_else(|| ParseSizeError::Overflow(input.to_string()))?;
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_sizes() {
        assert_eq!(parse_size("500GiB").unwrap(), 500 * GIB);
        assert_eq!(parse_size("20 MB").unwrap(), 20_000_000);
        assert_eq!(parse_size("4096").unwrap(), 4096);
        assert_eq!(parse_size("1.5TiB").unwrap(), TIB + TIB / 2);
        assert_eq!(parse_size("1m").unwrap(), MIB);
        assert!(parse_size("GiB").is_err());
        assert!(parse_size("12 parsecs").is_err());
        assert!(parse_size("99999999999TiB").is_err());
    }

    #[test]
    fn formats_bytes() {
        assert_eq!(Bytes(512).to_string(), "512 B");
        assert_eq!(Bytes(MIB).to_string(), "1 MiB");
        assert_eq!(Bytes(GIB + GIB / 2).to_string(), "1.5 GiB");
    }

    #[test]
    fn alignment_math() {
        assert_eq!(align_up(1, MIB), MIB);
        assert_eq!(align_up(MIB, MIB), MIB);
        assert_eq!(align_down(MIB + 5, MIB), MIB);
        assert!(is_aligned(2 * MIB, MIB));
        assert!(!is_aligned(MIB + 512, MIB));
    }
}
