//! Finds partitions that are no longer in the partition table.
//!
//! A quick scan looks at every MiB boundary (where modern tools start
//! partitions) and at sector 63 (where older ones did); a deep scan looks
//! at every 4 KiB. At each place it reads a boot sector: NTFS, FAT32 and
//! exFAT say how big their volume is, and NTFS keeps a copy of its boot
//! sector at the volume's end, so a volume whose first sector was wiped can
//! still be found from its last one. NTFS finds are checked by opening the
//! MFT. The scan stops at its time limit with what it found (L15).

use ferrodisk_clone::reader::RangeReader;
use ferrodisk_core::io::BlockDevice;
use ferrodisk_core::plan::FsType;
use ferrodisk_fs::boot::{FsKind, probe};
use serde::Serialize;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Found {
    pub start: u64,
    pub len: u64,
    pub fs: FsType,
    /// How it was found, for the user.
    pub how: &'static str,
    /// The NTFS MFT opened (a strong sign the data is intact).
    pub verified: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScanReport {
    pub found: Vec<Found>,
    pub scanned: u64,
    pub partial: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Depth {
    Quick,
    Deep,
}

fn fs_of(k: FsKind) -> Option<FsType> {
    match k {
        FsKind::Ntfs => Some(FsType::Ntfs),
        FsKind::Fat32 => Some(FsType::Fat32),
        FsKind::ExFat => Some(FsType::ExFat),
        _ => None,
    }
}

/// A device with one sector replaced, to open a volume through its backup
/// boot sector when the first one is damaged.
struct Overlay<'a, D: BlockDevice + ?Sized> {
    dev: &'a mut D,
    at: u64,
    sector: &'a [u8],
}

impl<D: BlockDevice + ?Sized> BlockDevice for Overlay<'_, D> {
    fn len(&self) -> u64 {
        self.dev.len()
    }
    fn logical_sector_size(&self) -> u32 {
        self.dev.logical_sector_size()
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), ferrodisk_core::io::IoError> {
        self.dev.read_at(offset, buf)?;
        let n = self.sector.len() as u64;
        let end = offset + buf.len() as u64;
        if self.at < end && self.at + n > offset {
            let lo = self.at.max(offset);
            let hi = (self.at + n).min(end);
            buf[(lo - offset) as usize..(hi - offset) as usize]
                .copy_from_slice(&self.sector[(lo - self.at) as usize..(hi - self.at) as usize]);
        }
        Ok(())
    }
}

fn ntfs_opens<D: BlockDevice + ?Sized>(dev: &mut D, start: u64, len: u64) -> bool {
    let mut rd = RangeReader::new(dev, start, len);
    ntfs::Ntfs::new(&mut rd)
        .and_then(|fs| fs.file(&mut rd, 0).map(|_| ()))
        .is_ok()
}

/// Scans `dev`, skipping ranges in `known` (partitions already in the
/// table).
pub fn scan<D: BlockDevice + ?Sized>(
    dev: &mut D,
    depth: Depth,
    known: &[(u64, u64)],
    budget: Duration,
) -> ScanReport {
    let ss = dev.logical_sector_size() as u64;
    let len = dev.len();
    let started = Instant::now();
    let mut found: Vec<Found> = Vec::new();
    let mut sector = vec![0u8; 4096.max(ss as usize)];
    let inside = |o: u64, found: &[Found]| {
        known.iter().any(|&(s, n)| o >= s && o < s + n)
            || found.iter().any(|f| o >= f.start && o < f.start + f.len)
    };
    // Quick: MiB boundaries and sector 63. Deep: every sector, found by
    // reading big chunks and looking at each sector in memory.
    let mut places: Vec<u64> = Vec::new();
    match depth {
        Depth::Quick => {
            places.push(63 * ss);
            let mut o = 0;
            while o < len {
                places.push(o);
                o += 1 << 20;
            }
        }
        Depth::Deep => {
            let chunk = 4u64 << 20;
            let mut buf = vec![0u8; chunk as usize];
            let mut o = 0;
            while o < len {
                if started.elapsed() > budget {
                    break;
                }
                let n = (len - o).min(chunk);
                if dev.read_at(o, &mut buf[..n as usize]).is_ok() {
                    for s in (0..n as usize).step_by(ss as usize) {
                        let b = &buf[s..];
                        // A boot sector: jump instruction and an OEM name
                        // or FAT signature (checked fully below).
                        if b.len() >= 512 && matches!(b[0], 0xEB | 0xE9) {
                            places.push(o + s as u64);
                        }
                    }
                }
                o += n;
            }
        }
    }
    for (i, &at) in places.iter().enumerate() {
        if started.elapsed() > budget {
            return ScanReport {
                found,
                scanned: at,
                partial: i < places.len(),
            };
        }
        if at + sector.len() as u64 > len || inside(at, &found) {
            continue;
        }
        if dev.read_at(at, &mut sector).is_err() {
            continue;
        }
        let b = probe(&sector);
        let Some(fs) = fs_of(b.kind) else {
            continue;
        };
        let Some(size) = b.size_bytes.filter(|&s| s > 0 && at + s <= len) else {
            continue;
        };
        let as_start = Found {
            start: at,
            len: size,
            fs,
            how: "boot sector",
            verified: fs == FsType::Ntfs && ntfs_opens(dev, at, size),
        };
        // A primary NTFS boot sector whose MFT doesn't open may really be
        // a backup boot sector at the end of a volume whose start was
        // wiped: then the volume starts `size - sector` earlier.
        if fs == FsType::Ntfs && !as_start.verified && at + ss >= size {
            let start = at + ss - size;
            let backup = sector[..ss as usize].to_vec();
            let mut o = Overlay {
                dev,
                at: start,
                sector: &backup,
            };
            if !inside(start, &found) && ntfs_opens(&mut o, start, size) {
                found.push(Found {
                    start,
                    len: size,
                    fs,
                    how: "backup boot sector at its end (its first sector is damaged)",
                    verified: true,
                });
                continue;
            }
        }
        if known.iter().any(|&(s, _)| s == at) {
            continue;
        }
        found.push(as_start);
    }
    ScanReport {
        found,
        scanned: len,
        partial: false,
    }
}
