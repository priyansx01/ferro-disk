//! GUIDs in the mixed-endian on-disk layout GPT uses.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize)]
pub struct Guid(pub [u8; 16]);

impl Guid {
    pub const ZERO: Guid = Guid([0; 16]);

    /// Parses at compile time; panics on a malformed literal.
    pub const fn from_str_const(s: &str) -> Guid {
        let b = s.as_bytes();
        assert!(b.len() == 36, "GUID literal must be 36 chars");
        // Text order of the 16 bytes, then the mixed-endian swap.
        let mut text = [0u8; 16];
        let mut i = 0;
        let mut j = 0;
        while i < 36 {
            if b[i] == b'-' {
                i += 1;
                continue;
            }
            text[j] = (hex(b[i]) << 4) | hex(b[i + 1]);
            j += 1;
            i += 2;
        }
        assert!(j == 16, "GUID literal must have 32 hex digits");
        Guid([
            text[3], text[2], text[1], text[0], text[5], text[4], text[7], text[6], text[8], text[9],
            text[10], text[11], text[12], text[13], text[14], text[15],
        ])
    }

    pub fn is_zero(&self) -> bool {
        self.0 == [0; 16]
    }

    /// A new random version-4 GUID.
    pub fn random() -> Guid {
        let mut b = [0u8; 16];
        getrandom::fill(&mut b).expect("the OS random source failed");
        // Version 4 and RFC 4122 variant, in on-disk (mixed-endian) order.
        b[7] = (b[7] & 0x0F) | 0x40;
        b[8] = (b[8] & 0x3F) | 0x80;
        Guid(b)
    }
}

const fn hex(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        b'A'..=b'F' => c - b'A' + 10,
        _ => panic!("bad hex digit in GUID"),
    }
}

impl fmt::Display for Guid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let b = &self.0;
        write!(
            f,
            "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            b[3],
            b[2],
            b[1],
            b[0],
            b[5],
            b[4],
            b[7],
            b[6],
            b[8],
            b[9],
            b[10],
            b[11],
            b[12],
            b[13],
            b[14],
            b[15]
        )
    }
}

impl fmt::Debug for Guid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Guid({self})")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("'{0}' is not a GUID")]
pub struct GuidParseError(String);

impl FromStr for Guid {
    type Err = GuidParseError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let t = s.trim().trim_start_matches('{').trim_end_matches('}');
        let ok = t.len() == 36
            && t.char_indices().all(|(i, c)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    c == '-'
                } else {
                    c.is_ascii_hexdigit()
                }
            });
        if !ok {
            return Err(GuidParseError(s.to_string()));
        }
        Ok(Guid::from_str_const(t))
    }
}

/// Well-known GPT partition type GUIDs.
pub mod types {
    use super::Guid;
    pub const EFI_SYSTEM: Guid = Guid::from_str_const("c12a7328-f81f-11d2-ba4b-00a0c93ec93b");
    pub const MICROSOFT_RESERVED: Guid = Guid::from_str_const("e3c9e316-0b5c-4db8-817d-f92df00215ae");
    pub const BASIC_DATA: Guid = Guid::from_str_const("ebd0a0a2-b9e5-4433-87c0-68b6b72699c7");
    pub const WINDOWS_RECOVERY: Guid = Guid::from_str_const("de94bba4-06d1-4d40-a16a-bfd50179d6ac");
    pub const LDM_METADATA: Guid = Guid::from_str_const("5808c8aa-7e8f-42e0-85d2-e1e90434cfb3");
    pub const LDM_DATA: Guid = Guid::from_str_const("af9b60a0-1431-4f62-bc68-3311714a69ad");
    pub const STORAGE_SPACES: Guid = Guid::from_str_const("e75caf8f-f680-4cee-afa3-b001e56efc2d");
    pub const STORAGE_REPLICA: Guid = Guid::from_str_const("558d43c5-a1ac-43c0-aac8-d1472b2923d1");
    pub const LINUX_FILESYSTEM: Guid = Guid::from_str_const("0fc63daf-8483-4772-8e79-3d69d8477de4");
    pub const LINUX_SWAP: Guid = Guid::from_str_const("0657fd6d-a4ab-43c4-84e5-0933c84b4f4f");

    /// A short human name for a type GUID.
    pub fn name(g: &Guid) -> &'static str {
        match *g {
            EFI_SYSTEM => "EFI system",
            MICROSOFT_RESERVED => "Microsoft reserved",
            BASIC_DATA => "Basic data",
            WINDOWS_RECOVERY => "Windows recovery",
            LDM_METADATA => "Dynamic disk metadata",
            LDM_DATA => "Dynamic disk data",
            STORAGE_SPACES => "Storage Spaces",
            STORAGE_REPLICA => "Storage Replica",
            LINUX_FILESYSTEM => "Linux file system",
            LINUX_SWAP => "Linux swap",
            _ => "Unknown",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_text() {
        let s = "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7";
        let g: Guid = s.parse().unwrap();
        assert_eq!(g.to_string(), s);
        // On-disk bytes of Basic data, as found in real tables.
        assert_eq!(
            g.0,
            [
                0xa2, 0xa0, 0xd0, 0xeb, 0xe5, 0xb9, 0x33, 0x44, 0x87, 0xc0, 0x68, 0xb6, 0xb7, 0x26, 0x99,
                0xc7
            ]
        );
        assert_eq!(
            "{EBD0A0A2-B9E5-4433-87C0-68B6B72699C7}".parse::<Guid>().unwrap(),
            g
        );
        assert!("not-a-guid".parse::<Guid>().is_err());
    }

    #[test]
    fn random_guids_differ_and_are_v4() {
        let a = Guid::random();
        let b = Guid::random();
        assert_ne!(a, b);
        assert_eq!(a.to_string().as_bytes()[14], b'4');
    }
}
