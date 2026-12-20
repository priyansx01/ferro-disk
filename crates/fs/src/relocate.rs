//! After a volume's data moves, the boot sector still records the old
//! start of the partition ("hidden sectors" in NTFS and FAT, the partition
//! offset in exFAT). Windows doesn't need it to mount a data volume, but
//! boot code and chkdsk do, so it is set to the new start, in the backup
//! boot sector too. exFAT protects its boot region with a checksum, which
//! is recomputed.

use ferrodisk_core::guard::{SafeWriter, WriteError};
use ferrodisk_core::io::{BlockWrite, IoError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Patched {
    Ntfs {
        backup: bool,
    },
    Fat {
        backup: bool,
    },
    ExFat,
    /// Nothing to patch (unformatted, unknown, or the value doesn't fit).
    Nothing(&'static str),
}

#[derive(Debug, thiserror::Error)]
pub enum PatchError {
    #[error(transparent)]
    Write(#[from] WriteError),
    #[error(transparent)]
    Io(#[from] IoError),
}

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().expect("8 bytes"))
}

/// The exFAT boot checksum over the first 11 sectors of a boot region,
/// skipping VolumeFlags and PercentInUse (bytes 106, 107 and 112).
pub fn exfat_checksum(region: &[u8]) -> u32 {
    let mut c: u32 = 0;
    for (i, &b) in region.iter().enumerate() {
        if matches!(i, 106 | 107 | 112) {
            continue;
        }
        c = (c.rotate_right(1)).wrapping_add(b as u32);
    }
    c
}

/// Sets the start recorded in the boot sectors of the volume that now
/// starts at byte `start` and is `len` bytes long.
pub fn patch_start<D: BlockWrite>(
    w: &mut SafeWriter<D>,
    start: u64,
    len: u64,
) -> Result<Patched, PatchError> {
    let ss = w.device().logical_sector_size() as u64;
    let mut first = vec![0u8; 4096.max(ss as usize)];
    w.read_at(start, &mut first)?;
    let oem = &first[3..11];
    if oem == b"EXFAT   " {
        let shift = first[108] as u32;
        if !(9..=12).contains(&shift) {
            return Ok(Patched::Nothing("exFAT sector size out of range"));
        }
        let bps = 1u64 << shift;
        let region_len = 12 * bps;
        if 2 * region_len > len || !bps.is_multiple_of(ss) {
            return Ok(Patched::Nothing("volume too small for an exFAT boot region"));
        }
        let mut region = vec![0u8; region_len as usize];
        w.read_at(start, &mut region)?;
        let lba = start / bps;
        region[64..72].copy_from_slice(&lba.to_le_bytes());
        let sum = exfat_checksum(&region[..(11 * bps) as usize]);
        for c in region[(11 * bps) as usize..].as_chunks_mut::<4>().0 {
            *c = sum.to_le_bytes();
        }
        // Backup region first, then the main one, so a crash between them
        // leaves at least one region whose checksum matches.
        w.write_at(start + region_len, &region)?;
        w.flush()?;
        w.write_at(start, &region)?;
        w.flush()?;
        return Ok(Patched::ExFat);
    }
    let bps = u16_at(&first, 11) as u64;
    if !matches!(bps, 512 | 1024 | 2048 | 4096) || !bps.is_multiple_of(ss) && !ss.is_multiple_of(bps) {
        return Ok(Patched::Nothing("not a recognised boot sector"));
    }
    let Ok(hidden) = u32::try_from(start / bps) else {
        return Ok(Patched::Nothing("the new start is past what the field can hold"));
    };
    let is_ntfs = oem == b"NTFS    ";
    let is_fat = !is_ntfs && first[510] == 0x55 && first[511] == 0xAA && first[13] != 0 && {
        let t32 = &first[82..90];
        let t16 = &first[54..62];
        t32 == b"FAT32   " || t16 == b"FAT16   " || t16 == b"FAT12   " || t16 == b"FAT     "
    };
    if !is_ntfs && !is_fat {
        return Ok(Patched::Nothing("not NTFS or FAT"));
    }
    // The backup boot sector: NTFS keeps it just past the volume's last
    // sector; FAT32 at the sector BPB_BkBootSec names.
    let backup_off = if is_ntfs {
        Some(u64_at(&first, 40).saturating_mul(bps))
    } else if &first[82..90] == b"FAT32   " {
        let s = u16_at(&first, 50) as u64;
        (s != 0 && s != 0xFFFF).then_some(s * bps)
    } else {
        None
    };
    let write_sector = |w: &mut SafeWriter<D>, at: u64| -> Result<bool, PatchError> {
        // Whole device sectors around the boot sector.
        let unit = bps.max(ss);
        let base = at / ss * ss;
        let mut buf = vec![0u8; unit as usize];
        w.read_at(base, &mut buf)?;
        let o = (at - base) as usize;
        let same_kind = if is_ntfs {
            &buf[o + 3..o + 11] == b"NTFS    "
        } else {
            buf[o + 510] == 0x55 && buf[o + 511] == 0xAA && buf[o + 11..o + 13] == first[11..13]
        };
        if !same_kind {
            return Ok(false);
        }
        buf[o + 28..o + 32].copy_from_slice(&hidden.to_le_bytes());
        w.write_at(base, &buf)?;
        w.flush()?;
        Ok(true)
    };
    let backup = match backup_off {
        Some(b) if b + bps <= len => write_sector(w, start + b)?,
        _ => false,
    };
    write_sector(w, start)?;
    Ok(if is_ntfs {
        Patched::Ntfs { backup }
    } else {
        Patched::Fat { backup }
    })
}
