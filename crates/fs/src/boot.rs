//! Boot-sector detection.

use ferrodisk_core::io::{BlockDevice, IoError};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum FsKind {
    Ntfs,
    Fat32,
    Fat16,
    Fat12,
    ExFat,
    ReFs,
    /// A BitLocker-encrypted volume (`-FVE-FS-` signature).
    BitLocker,
    /// The first sector is all zeros.
    Empty,
    Unknown,
}

impl FsKind {
    pub fn name(&self) -> &'static str {
        match self {
            FsKind::Ntfs => "NTFS",
            FsKind::Fat32 => "FAT32",
            FsKind::Fat16 => "FAT16",
            FsKind::Fat12 => "FAT12",
            FsKind::ExFat => "exFAT",
            FsKind::ReFs => "ReFS",
            FsKind::BitLocker => "BitLocker",
            FsKind::Empty => "Unformatted",
            FsKind::Unknown => "Unknown",
        }
    }
}

/// What a boot sector says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BootInfo {
    pub kind: FsKind,
    pub bytes_per_sector: Option<u32>,
    pub cluster_size: Option<u32>,
    /// Size of the file system in bytes, as the boot sector states it.
    pub size_bytes: Option<u64>,
    pub serial: Option<u64>,
    /// Volume label stored in the boot sector (FAT only).
    pub label: Option<String>,
}

impl BootInfo {
    fn bare(kind: FsKind) -> Self {
        BootInfo {
            kind,
            bytes_per_sector: None,
            cluster_size: None,
            size_bytes: None,
            serial: None,
            label: None,
        }
    }
}

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().expect("4"))
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().expect("8"))
}

fn valid_bps(v: u16) -> bool {
    matches!(v, 512 | 1024 | 2048 | 4096)
}

fn label(b: &[u8]) -> Option<String> {
    let s = String::from_utf8_lossy(b).trim_end().to_string();
    (!s.is_empty() && s != "NO NAME").then_some(s)
}

/// Recognises the file system from the first sector of a volume.
pub fn probe(s: &[u8]) -> BootInfo {
    if s.len() < 512 {
        return BootInfo::bare(FsKind::Unknown);
    }
    if s[..512].iter().all(|&b| b == 0) {
        return BootInfo::bare(FsKind::Empty);
    }
    let oem = &s[3..11];
    if oem == b"-FVE-FS-" {
        return BootInfo::bare(FsKind::BitLocker);
    }
    if &s[3..7] == b"ReFS" {
        return BootInfo::bare(FsKind::ReFs);
    }
    let sig = s[510] == 0x55 && s[511] == 0xAA;
    if oem == b"EXFAT   " {
        let bps_shift = s[108] as u32;
        let spc_shift = s[109] as u32;
        if (9..=12).contains(&bps_shift) && bps_shift + spc_shift <= 25 {
            let bps = 1u32 << bps_shift;
            return BootInfo {
                kind: FsKind::ExFat,
                bytes_per_sector: Some(bps),
                cluster_size: Some(bps << spc_shift),
                size_bytes: Some(u64_at(s, 72).saturating_mul(bps as u64)),
                serial: Some(u32_at(s, 100) as u64),
                label: None,
            };
        }
        return BootInfo::bare(FsKind::Unknown);
    }
    let bps = u16_at(s, 11);
    if oem == b"NTFS    " && valid_bps(bps) {
        let raw = s[13];
        // Sectors per cluster above 0x80 is stored as 2^(256 - value).
        let spc: u32 = if raw > 0x80 {
            1 << (256 - raw as u32)
        } else {
            raw as u32
        };
        return BootInfo {
            kind: FsKind::Ntfs,
            bytes_per_sector: Some(bps as u32),
            cluster_size: Some(bps as u32 * spc),
            // Total sectors excludes the backup boot sector at the end.
            size_bytes: Some(u64_at(s, 40).saturating_add(1).saturating_mul(bps as u64)),
            serial: Some(u64_at(s, 72)),
            label: None,
        };
    }
    if sig && valid_bps(bps) && s[13] != 0 && s[13].is_power_of_two() {
        let spc = s[13] as u32;
        let total16 = u16_at(s, 19) as u64;
        let total32 = u32_at(s, 32) as u64;
        let total = if total16 != 0 { total16 } else { total32 };
        if &s[82..90] == b"FAT32   " {
            return BootInfo {
                kind: FsKind::Fat32,
                bytes_per_sector: Some(bps as u32),
                cluster_size: Some(bps as u32 * spc),
                size_bytes: Some(total * bps as u64),
                serial: Some(u32_at(s, 67) as u64),
                label: label(&s[71..82]),
            };
        }
        let kind = match &s[54..62] {
            b"FAT12   " => Some(FsKind::Fat12),
            b"FAT16   " | b"FAT     " => Some(FsKind::Fat16),
            _ => None,
        };
        if let Some(kind) = kind {
            return BootInfo {
                kind,
                bytes_per_sector: Some(bps as u32),
                cluster_size: Some(bps as u32 * spc),
                size_bytes: Some(total * bps as u64),
                serial: Some(u32_at(s, 39) as u64),
                label: label(&s[43..54]),
            };
        }
    }
    BootInfo::bare(FsKind::Unknown)
}

/// Reads the first sector at `offset` and probes it.
pub fn probe_device(dev: &mut impl BlockDevice, offset: u64) -> Result<BootInfo, IoError> {
    let n = dev.logical_sector_size().max(512) as usize;
    let mut buf = vec![0u8; n];
    dev.read_at(offset, &mut buf)?;
    Ok(probe(&buf))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitlocker_and_empty_and_garbage() {
        let mut s = vec![0u8; 512];
        assert_eq!(probe(&s).kind, FsKind::Empty);
        s[3..11].copy_from_slice(b"-FVE-FS-");
        assert_eq!(probe(&s).kind, FsKind::BitLocker);
        let g: Vec<u8> = (0..512).map(|i| (i * 7 % 251) as u8).collect();
        assert_eq!(probe(&g).kind, FsKind::Unknown);
        assert_eq!(probe(&[0u8; 100]).kind, FsKind::Unknown);
    }

    #[test]
    fn ntfs_large_cluster_encoding() {
        let mut s = vec![0u8; 512];
        s[3..11].copy_from_slice(b"NTFS    ");
        s[11..13].copy_from_slice(&512u16.to_le_bytes());
        s[13] = 0xF4; // 2^(256-244) = 4096 sectors per cluster = 2 MiB
        s[40..48].copy_from_slice(&999u64.to_le_bytes());
        let i = probe(&s);
        assert_eq!(i.kind, FsKind::Ntfs);
        assert_eq!(i.cluster_size, Some(2 << 20));
        assert_eq!(i.size_bytes, Some(1000 * 512));
    }
}
