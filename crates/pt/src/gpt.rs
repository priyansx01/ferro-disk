//! GUID Partition Table.
//!
//! Reading checks both copies (header CRC, entry-array CRC, self LBA,
//! usable range, overlaps) and says which copy was used and what was wrong
//! with the other. Writing replaces the backup first and the primary last,
//! flushing between them, so a crash always leaves one valid, consistent
//! copy.

use crate::guid::Guid;
use ferrodisk_core::guard::{SafeWriter, WriteError};
use ferrodisk_core::io::{BlockDevice, BlockWrite, IoError};

pub const SIGNATURE: &[u8; 8] = b"EFI PART";
pub const REVISION_1_0: u32 = 0x0001_0000;
pub const HEADER_SIZE: u32 = 92;
pub const DEFAULT_ENTRIES: u32 = 128;
pub const DEFAULT_ENTRY_SIZE: u32 = 128;

/// GPT entry attribute bits.
pub mod attr {
    pub const REQUIRED: u64 = 1 << 0;
    pub const NO_BLOCK_IO: u64 = 1 << 1;
    pub const LEGACY_BIOS_BOOTABLE: u64 = 1 << 2;
    /// Microsoft basic data: read-only.
    pub const MS_READ_ONLY: u64 = 1 << 60;
    /// Microsoft basic data: shadow copy.
    pub const MS_SHADOW_COPY: u64 = 1 << 61;
    /// Microsoft basic data: hidden.
    pub const MS_HIDDEN: u64 = 1 << 62;
    /// Microsoft basic data: no drive letter.
    pub const MS_NO_DRIVE_LETTER: u64 = 1 << 63;
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GptProblem {
    #[error("no GPT signature")]
    NoSignature,
    #[error("unsupported header size {0}")]
    BadHeaderSize(u32),
    #[error("header checksum is wrong")]
    HeaderCrc,
    #[error("header says it is at LBA {found}, but it was read from LBA {expected}")]
    WrongSelfLba { expected: u64, found: u64 },
    #[error("entry array checksum is wrong")]
    EntriesCrc,
    #[error("entry array is malformed: {0}")]
    BadEntryArray(String),
    #[error("usable range LBA {first}..={last} is invalid for this disk")]
    BadUsableRange { first: u64, last: u64 },
    #[error("partition {slot} (LBA {first}..={last}) is outside the usable range")]
    EntryOutOfRange { slot: u32, first: u64, last: u64 },
    #[error("partition {slot} ends before it starts")]
    EntryReversed { slot: u32 },
    #[error("partitions {a} and {b} overlap")]
    Overlap { a: u32, b: u32 },
    #[error("partitions {a} and {b} have the same unique GUID")]
    DuplicateGuid { a: u32, b: u32 },
    #[error("partition {slot} has a zero unique GUID")]
    ZeroGuid { slot: u32 },
    #[error("the primary and backup copies differ")]
    CopiesDiffer,
    #[error("the backup header is not at the last sector of the disk")]
    BackupNotAtEnd,
    #[error("the protective MBR is missing")]
    NoProtectiveMbr,
}

#[derive(Debug, thiserror::Error)]
pub enum GptError {
    #[error("this disk has no valid GPT (primary: {primary}; backup: {backup})")]
    NoValidCopy { primary: GptProblem, backup: GptProblem },
    #[error("the GPT is inconsistent: {0}")]
    Invalid(GptProblem),
    #[error(transparent)]
    Io(#[from] IoError),
    #[error(transparent)]
    Write(#[from] WriteError),
    #[error("no free partition slot")]
    TableFull,
    #[error("the disk is too small for a GPT")]
    DiskTooSmall,
}

/// One slot of the entry array. An empty slot has a zero type GUID.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GptEntry {
    pub type_guid: Guid,
    pub unique_guid: Guid,
    pub first_lba: u64,
    /// Inclusive.
    pub last_lba: u64,
    pub attributes: u64,
    pub name: String,
}

impl GptEntry {
    pub fn is_empty(&self) -> bool {
        self.type_guid.is_zero()
    }
    pub fn sectors(&self) -> u64 {
        self.last_lba - self.first_lba + 1
    }

    fn parse(b: &[u8]) -> GptEntry {
        let mut t = [0u8; 16];
        t.copy_from_slice(&b[0..16]);
        let mut u = [0u8; 16];
        u.copy_from_slice(&b[16..32]);
        let units: Vec<u16> = b[56..128]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&c| c != 0)
            .collect();
        GptEntry {
            type_guid: Guid(t),
            unique_guid: Guid(u),
            first_lba: le64(b, 32),
            last_lba: le64(b, 40),
            attributes: le64(b, 48),
            name: String::from_utf16_lossy(&units),
        }
    }

    fn serialize(&self, out: &mut [u8]) {
        out.fill(0);
        if self.is_empty() {
            return;
        }
        out[0..16].copy_from_slice(&self.type_guid.0);
        out[16..32].copy_from_slice(&self.unique_guid.0);
        out[32..40].copy_from_slice(&self.first_lba.to_le_bytes());
        out[40..48].copy_from_slice(&self.last_lba.to_le_bytes());
        out[48..56].copy_from_slice(&self.attributes.to_le_bytes());
        for (i, u) in self.name.encode_utf16().take(36).enumerate() {
            out[56 + 2 * i..58 + 2 * i].copy_from_slice(&u.to_le_bytes());
        }
    }
}

/// A whole GPT, independent of which copy it was read from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gpt {
    pub sector: u32,
    /// Total sectors on the disk.
    pub disk_lbas: u64,
    pub disk_guid: Guid,
    pub first_usable: u64,
    pub last_usable: u64,
    pub entry_size: u32,
    /// All slots, including empty ones.
    pub entries: Vec<GptEntry>,
}

/// What [`read`] found.
#[derive(Debug, Clone)]
pub struct GptReport {
    pub gpt: Gpt,
    /// Problem with the primary copy, if any.
    pub primary: Option<GptProblem>,
    /// Problem with the backup copy, if any.
    pub backup: Option<GptProblem>,
    /// Problems that apply to the table as a whole (not a copy).
    pub warnings: Vec<GptProblem>,
}

impl GptReport {
    pub fn is_clean(&self) -> bool {
        self.primary.is_none() && self.backup.is_none() && self.warnings.is_empty()
    }
}

struct RawHeader {
    my_lba: u64,
    alternate_lba: u64,
    first_usable: u64,
    last_usable: u64,
    disk_guid: Guid,
    entries_lba: u64,
    num_entries: u32,
    entry_size: u32,
    entries_crc: u32,
}

fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().expect("slice of 4"))
}
fn le64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().expect("slice of 8"))
}

fn parse_header(sector: &[u8], read_lba: u64) -> Result<RawHeader, GptProblem> {
    if &sector[0..8] != SIGNATURE {
        return Err(GptProblem::NoSignature);
    }
    let size = le32(sector, 12);
    if size < HEADER_SIZE || size as usize > sector.len() {
        return Err(GptProblem::BadHeaderSize(size));
    }
    let stored = le32(sector, 16);
    let mut copy = sector[..size as usize].to_vec();
    copy[16..20].fill(0);
    if crc32fast::hash(&copy) != stored {
        return Err(GptProblem::HeaderCrc);
    }
    let my_lba = le64(sector, 24);
    if my_lba != read_lba {
        return Err(GptProblem::WrongSelfLba {
            expected: read_lba,
            found: my_lba,
        });
    }
    let mut g = [0u8; 16];
    g.copy_from_slice(&sector[56..72]);
    Ok(RawHeader {
        my_lba,
        alternate_lba: le64(sector, 32),
        first_usable: le64(sector, 40),
        last_usable: le64(sector, 48),
        disk_guid: Guid(g),
        entries_lba: le64(sector, 72),
        num_entries: le32(sector, 80),
        entry_size: le32(sector, 84),
        entries_crc: le32(sector, 88),
    })
}

fn read_copy(
    dev: &mut impl BlockDevice,
    lba: u64,
    disk_lbas: u64,
) -> Result<Result<(RawHeader, Vec<GptEntry>), GptProblem>, IoError> {
    let ss = dev.logical_sector_size() as u64;
    let mut sec = vec![0u8; ss as usize];
    dev.read_at(lba * ss, &mut sec)?;
    let h = match parse_header(&sec, lba) {
        Ok(h) => h,
        Err(p) => return Ok(Err(p)),
    };
    if h.entry_size < 128 || h.entry_size % 8 != 0 || !h.entry_size.is_power_of_two() {
        return Ok(Err(GptProblem::BadEntryArray(format!(
            "entry size {}",
            h.entry_size
        ))));
    }
    let bytes = h.num_entries as u64 * h.entry_size as u64;
    if h.num_entries == 0 || bytes > 1 << 20 {
        return Ok(Err(GptProblem::BadEntryArray(format!(
            "{} entries of {} bytes",
            h.num_entries, h.entry_size
        ))));
    }
    let arr_sectors = bytes.div_ceil(ss);
    if h.entries_lba == 0 || h.entries_lba.saturating_add(arr_sectors) > disk_lbas {
        return Ok(Err(GptProblem::BadEntryArray(format!(
            "array at LBA {} is outside the disk",
            h.entries_lba
        ))));
    }
    let mut arr = vec![0u8; (arr_sectors * ss) as usize];
    dev.read_at(h.entries_lba * ss, &mut arr)?;
    if crc32fast::hash(&arr[..bytes as usize]) != h.entries_crc {
        return Ok(Err(GptProblem::EntriesCrc));
    }
    let entries = arr[..bytes as usize]
        .chunks_exact(h.entry_size as usize)
        .map(GptEntry::parse)
        .collect();
    Ok(Ok((h, entries)))
}

/// Reads and validates the GPT on `dev`.
pub fn read(dev: &mut impl BlockDevice) -> Result<GptReport, GptError> {
    let ss = dev.logical_sector_size();
    let disk_lbas = dev.len() / ss as u64;
    if disk_lbas < 68 {
        return Err(GptError::DiskTooSmall);
    }
    let last = disk_lbas - 1;
    let primary = read_copy(dev, 1, disk_lbas)?;
    let backup_lba = match &primary {
        Ok((h, _)) if h.alternate_lba > 1 && h.alternate_lba < disk_lbas => h.alternate_lba,
        _ => last,
    };
    let backup = read_copy(dev, backup_lba, disk_lbas)?;

    let mut warnings = Vec::new();
    let (chosen, p_err, b_err) = match (primary, backup) {
        (Ok(p), Ok(b)) => {
            if p.0.disk_guid != b.0.disk_guid
                || p.1 != b.1
                || p.0.first_usable != b.0.first_usable
                || p.0.last_usable != b.0.last_usable
            {
                warnings.push(GptProblem::CopiesDiffer);
            }
            (p, None, None)
        }
        (Ok(p), Err(e)) => (p, None, Some(e)),
        (Err(e), Ok(b)) => (b, Some(e), None),
        (Err(pe), Err(be)) => {
            return Err(GptError::NoValidCopy {
                primary: pe,
                backup: be,
            });
        }
    };
    if backup_lba != last && b_err.is_none() {
        warnings.push(GptProblem::BackupNotAtEnd);
    }
    let (h, entries) = chosen;
    let _ = h.my_lba;
    let gpt = Gpt {
        sector: ss,
        disk_lbas,
        disk_guid: h.disk_guid,
        first_usable: h.first_usable,
        last_usable: h.last_usable,
        entry_size: h.entry_size,
        entries,
    };
    if let Err(p) = gpt.validate() {
        return Err(GptError::Invalid(p));
    }
    let mut mbr = vec![0u8; ss as usize];
    dev.read_at(0, &mut mbr)?;
    if !crate::mbr::is_protective(&mbr) {
        warnings.push(GptProblem::NoProtectiveMbr);
    }
    Ok(GptReport {
        gpt,
        primary: p_err,
        backup: b_err,
        warnings,
    })
}

impl Gpt {
    /// An empty GPT with 128 entries for a disk of `disk_len` bytes.
    pub fn new(disk_len: u64, sector: u32) -> Result<Gpt, GptError> {
        let disk_lbas = disk_len / sector as u64;
        let arr = Self::array_sectors_for(DEFAULT_ENTRIES, DEFAULT_ENTRY_SIZE, sector);
        if disk_lbas < 2 * (arr + 2) + 2 {
            return Err(GptError::DiskTooSmall);
        }
        Ok(Gpt {
            sector,
            disk_lbas,
            disk_guid: Guid::random(),
            first_usable: 2 + arr,
            last_usable: disk_lbas - 2 - arr,
            entry_size: DEFAULT_ENTRY_SIZE,
            entries: vec![GptEntry::default(); DEFAULT_ENTRIES as usize],
        })
    }

    fn array_sectors_for(n: u32, size: u32, sector: u32) -> u64 {
        (n as u64 * size as u64).div_ceil(sector as u64)
    }

    pub fn array_sectors(&self) -> u64 {
        Self::array_sectors_for(self.entries.len() as u32, self.entry_size, self.sector)
    }

    /// Used partitions with their slot numbers.
    pub fn used(&self) -> impl Iterator<Item = (u32, &GptEntry)> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, e)| !e.is_empty())
            .map(|(i, e)| (i as u32, e))
    }

    /// Checks the table's internal consistency.
    pub fn validate(&self) -> Result<(), GptProblem> {
        let arr = self.array_sectors();
        if self.first_usable < 2 + arr
            || self.last_usable < self.first_usable
            || self.last_usable + arr + 1 >= self.disk_lbas
        {
            return Err(GptProblem::BadUsableRange {
                first: self.first_usable,
                last: self.last_usable,
            });
        }
        let used: Vec<_> = self.used().collect();
        for &(slot, e) in &used {
            if e.last_lba < e.first_lba {
                return Err(GptProblem::EntryReversed { slot });
            }
            if e.first_lba < self.first_usable || e.last_lba > self.last_usable {
                return Err(GptProblem::EntryOutOfRange {
                    slot,
                    first: e.first_lba,
                    last: e.last_lba,
                });
            }
            if e.unique_guid.is_zero() {
                return Err(GptProblem::ZeroGuid { slot });
            }
        }
        let mut sorted = used.clone();
        sorted.sort_by_key(|(_, e)| e.first_lba);
        for w in sorted.windows(2) {
            if w[1].1.first_lba <= w[0].1.last_lba {
                return Err(GptProblem::Overlap { a: w[0].0, b: w[1].0 });
            }
        }
        for (i, &(a, ea)) in used.iter().enumerate() {
            for &(b, eb) in &used[i + 1..] {
                if ea.unique_guid == eb.unique_guid {
                    return Err(GptProblem::DuplicateGuid { a, b });
                }
            }
        }
        Ok(())
    }

    /// Puts `entry` in the first free slot and returns the slot number.
    /// The table must still validate afterwards.
    pub fn add(&mut self, entry: GptEntry) -> Result<u32, GptError> {
        let slot = self
            .entries
            .iter()
            .position(GptEntry::is_empty)
            .ok_or(GptError::TableFull)?;
        let old = std::mem::replace(&mut self.entries[slot], entry);
        if let Err(p) = self.validate() {
            self.entries[slot] = old;
            return Err(GptError::Invalid(p));
        }
        Ok(slot as u32)
    }

    fn entries_bytes(&self) -> Vec<u8> {
        let es = self.entry_size as usize;
        let mut out = vec![0u8; (self.array_sectors() * self.sector as u64) as usize];
        for (i, e) in self.entries.iter().enumerate() {
            e.serialize(&mut out[i * es..i * es + 128]);
        }
        out
    }

    fn header_bytes(&self, my_lba: u64, alt_lba: u64, entries_lba: u64, entries_crc: u32) -> Vec<u8> {
        let mut h = vec![0u8; self.sector as usize];
        h[0..8].copy_from_slice(SIGNATURE);
        h[8..12].copy_from_slice(&REVISION_1_0.to_le_bytes());
        h[12..16].copy_from_slice(&HEADER_SIZE.to_le_bytes());
        h[24..32].copy_from_slice(&my_lba.to_le_bytes());
        h[32..40].copy_from_slice(&alt_lba.to_le_bytes());
        h[40..48].copy_from_slice(&self.first_usable.to_le_bytes());
        h[48..56].copy_from_slice(&self.last_usable.to_le_bytes());
        h[56..72].copy_from_slice(&self.disk_guid.0);
        h[72..80].copy_from_slice(&entries_lba.to_le_bytes());
        h[80..84].copy_from_slice(&(self.entries.len() as u32).to_le_bytes());
        h[84..88].copy_from_slice(&self.entry_size.to_le_bytes());
        h[88..92].copy_from_slice(&entries_crc.to_le_bytes());
        let crc = crc32fast::hash(&h[..HEADER_SIZE as usize]);
        h[16..20].copy_from_slice(&crc.to_le_bytes());
        h
    }

    /// The byte images that make up this table, in the order they must be
    /// written: backup array, backup header, protective MBR, primary array,
    /// primary header.
    pub fn images(&self) -> Vec<(u64, Vec<u8>)> {
        let ss = self.sector as u64;
        let last = self.disk_lbas - 1;
        let arr = self.entries_bytes();
        let crc = crc32fast::hash(&arr[..self.entries.len() * self.entry_size as usize]);
        let backup_arr_lba = last - self.array_sectors();
        vec![
            (backup_arr_lba * ss, arr.clone()),
            (last * ss, self.header_bytes(last, 1, backup_arr_lba, crc)),
            (0, crate::mbr::protective(self.disk_lbas, self.sector)),
            (2 * ss, arr),
            (ss, self.header_bytes(1, last, 2, crc)),
        ]
    }

    /// Byte ranges [`Gpt::write`] touches, for the write token.
    pub fn extents(&self) -> Vec<ferrodisk_core::guard::Extent> {
        self.images()
            .into_iter()
            .map(|(o, b)| ferrodisk_core::guard::Extent::new(o, b.len() as u64))
            .collect()
    }

    /// Writes the table: backup copy first, then the primary, with a flush
    /// after each, so a crash leaves at least one valid copy.
    pub fn write<D: BlockWrite>(&self, w: &mut SafeWriter<D>) -> Result<(), GptError> {
        self.validate().map_err(GptError::Invalid)?;
        let images = self.images();
        for (i, (off, bytes)) in images.iter().enumerate() {
            w.write_at(*off, bytes)?;
            if i == 1 || i == 4 {
                w.flush()?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guid::types;
    use ferrodisk_core::guard::{Guard, Mode};
    use ferrodisk_core::identity::DiskIdentity;
    use ferrodisk_core::io::MemDisk;
    use ferrodisk_core::units::MIB;

    pub(crate) fn write_to(d: MemDisk, gpt: &Gpt) -> MemDisk {
        let mut d = d;
        let id = DiskIdentity::memory(&mut d).unwrap();
        let t = Guard::new(Mode::Normal)
            .authorize(&id, &gpt.extents(), "t")
            .unwrap();
        let mut w = SafeWriter::open(d, t, &id).unwrap();
        gpt.write(&mut w).unwrap();
        w.finish().unwrap()
    }

    fn sample(sector: u32) -> (MemDisk, Gpt) {
        let d = MemDisk::new(64 * MIB, sector);
        let mut g = Gpt::new(64 * MIB, sector).unwrap();
        let spm = MIB / sector as u64;
        g.add(GptEntry {
            type_guid: types::EFI_SYSTEM,
            unique_guid: Guid::random(),
            first_lba: spm,
            last_lba: 17 * spm - 1,
            attributes: 0,
            name: "EFI system partition".into(),
        })
        .unwrap();
        g.add(GptEntry {
            type_guid: types::BASIC_DATA,
            unique_guid: Guid::random(),
            first_lba: 17 * spm,
            last_lba: 40 * spm - 1,
            attributes: attr::MS_NO_DRIVE_LETTER,
            name: "Données".into(),
        })
        .unwrap();
        (d, g)
    }

    #[test]
    fn gpt_write_read_roundtrip_512_and_4k() {
        for ss in [512, 4096] {
            let (d, g) = sample(ss);
            let mut d = write_to(d, &g);
            let r = read(&mut d).unwrap();
            assert!(r.is_clean(), "{:?}", r);
            assert_eq!(r.gpt, g);
            assert_eq!(r.gpt.used().count(), 2);
            assert_eq!(r.gpt.entries[1].name, "Données");
        }
    }

    #[test]
    fn gpt_header_crc_detected_and_backup_used() {
        let (d, g) = sample(512);
        let mut d = write_to(d, &g);
        let mut b = [0u8; 1];
        d.read_at(512 + 40, &mut b).unwrap();
        d.poke(512 + 40, &[b[0] ^ 1]);
        let r = read(&mut d).unwrap();
        assert_eq!(r.primary, Some(GptProblem::HeaderCrc));
        assert!(r.backup.is_none());
        assert_eq!(r.gpt, g);
    }

    #[test]
    fn gpt_entries_crc_detected() {
        let (d, g) = sample(512);
        let mut d = write_to(d, &g);
        d.poke(2 * 512 + 3, &[0x55]);
        let r = read(&mut d).unwrap();
        assert_eq!(r.primary, Some(GptProblem::EntriesCrc));
        assert_eq!(r.gpt, g);
    }

    #[test]
    fn gpt_both_copies_bad_is_error() {
        let (d, g) = sample(512);
        let mut d = write_to(d, &g);
        d.poke(512, b"XXXXXXXX");
        let last = d.len() - 512;
        d.poke(last, b"XXXXXXXX");
        assert!(matches!(read(&mut d), Err(GptError::NoValidCopy { .. })));
    }

    #[test]
    fn gpt_rejects_overlap_and_out_of_range() {
        let (_, mut g) = sample(512);
        let spm = MIB / 512;
        let e = GptEntry {
            type_guid: types::BASIC_DATA,
            unique_guid: Guid::random(),
            first_lba: 39 * spm,
            last_lba: 41 * spm,
            attributes: 0,
            name: String::new(),
        };
        assert!(matches!(
            g.add(e.clone()),
            Err(GptError::Invalid(GptProblem::Overlap { .. }))
        ));
        let mut far = e;
        far.first_lba = 50 * spm;
        far.last_lba = g.last_usable + 1;
        assert!(matches!(
            g.add(far),
            Err(GptError::Invalid(GptProblem::EntryOutOfRange { .. }))
        ));
        assert_eq!(g.used().count(), 2);
    }

    #[test]
    fn gpt_name_is_truncated_to_36_units() {
        let (d, mut g) = sample(512);
        g.entries[0].name = "x".repeat(50);
        let mut d = write_to(d, &g);
        let r = read(&mut d).unwrap();
        assert_eq!(r.gpt.entries[0].name.len(), 36);
    }
}
