//! Master Boot Record, with extended partitions (EBR chains).

use ferrodisk_core::guard::{Extent, SafeWriter, WriteError};
use ferrodisk_core::io::{BlockDevice, BlockWrite, IoError};

pub const BOOT_SIGNATURE: [u8; 2] = [0x55, 0xAA];
pub const TYPE_EMPTY: u8 = 0x00;
pub const TYPE_EXTENDED_CHS: u8 = 0x05;
pub const TYPE_NTFS: u8 = 0x07;
pub const TYPE_FAT32_LBA: u8 = 0x0C;
pub const TYPE_EXTENDED_LBA: u8 = 0x0F;
pub const TYPE_HIDDEN_NTFS: u8 = 0x17;
pub const TYPE_HIDDEN_FAT32_LBA: u8 = 0x1C;
pub const TYPE_WINRE: u8 = 0x27;
pub const TYPE_LDM: u8 = 0x42;
pub const TYPE_LINUX_EXTENDED: u8 = 0x85;
pub const TYPE_GPT_PROTECTIVE: u8 = 0xEE;
pub const TYPE_EFI_SYSTEM: u8 = 0xEF;

/// Most EBRs Ferrodisk follows before calling the chain broken.
pub const MAX_LOGICAL: usize = 128;

pub fn is_extended(t: u8) -> bool {
    matches!(t, TYPE_EXTENDED_CHS | TYPE_EXTENDED_LBA | TYPE_LINUX_EXTENDED)
}

/// Short human name for an MBR type id.
pub fn type_name(t: u8) -> &'static str {
    match t {
        TYPE_EMPTY => "Empty",
        0x01 | 0x04 | 0x06 | 0x0E => "FAT",
        TYPE_NTFS => "NTFS / exFAT",
        0x0B | TYPE_FAT32_LBA => "FAT32",
        TYPE_EXTENDED_CHS | TYPE_EXTENDED_LBA | TYPE_LINUX_EXTENDED => "Extended",
        0x11 | 0x14 | 0x16 | 0x1B | TYPE_HIDDEN_FAT32_LBA | 0x1E => "Hidden FAT",
        TYPE_HIDDEN_NTFS => "Hidden NTFS",
        TYPE_WINRE => "Windows recovery",
        TYPE_LDM => "Dynamic disk",
        0x82 => "Linux swap",
        0x83 => "Linux",
        TYPE_GPT_PROTECTIVE => "GPT protective",
        TYPE_EFI_SYSTEM => "EFI system",
        _ => "Unknown",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MbrProblem {
    #[error("no boot signature (55 AA) at the end of the sector")]
    NoSignature,
    #[error("partition entry {slot} is outside the disk")]
    OutOfRange { slot: usize },
    #[error("partition entries {a} and {b} overlap")]
    Overlap { a: String, b: String },
    #[error("more than one extended partition")]
    TwoExtended,
    #[error("the logical partition chain is broken at LBA {lba}: {why}")]
    BrokenChain { lba: u64, why: &'static str },
    #[error("the logical partition chain loops back on itself")]
    ChainLoop,
    #[error("more than one partition is marked active")]
    TwoActive,
    #[error("this is a protective MBR; the disk uses GPT")]
    Protective,
}

#[derive(Debug, thiserror::Error)]
pub enum MbrError {
    #[error(transparent)]
    Invalid(#[from] MbrProblem),
    #[error(transparent)]
    Io(#[from] IoError),
    #[error(transparent)]
    Write(#[from] WriteError),
}

/// One partition, with an absolute start LBA.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MbrEntry {
    pub bootable: bool,
    pub type_id: u8,
    pub start_lba: u64,
    pub sectors: u64,
}

impl MbrEntry {
    pub fn is_empty(&self) -> bool {
        self.type_id == TYPE_EMPTY || self.sectors == 0
    }
    pub fn end_lba(&self) -> u64 {
        self.start_lba + self.sectors
    }

    fn parse(b: &[u8], base: u64) -> MbrEntry {
        MbrEntry {
            bootable: b[0] == 0x80,
            type_id: b[4],
            start_lba: base + u32::from_le_bytes(b[8..12].try_into().expect("4")) as u64,
            sectors: u32::from_le_bytes(b[12..16].try_into().expect("4")) as u64,
        }
    }

    fn serialize(&self, out: &mut [u8], base: u64) {
        out.fill(0);
        if self.is_empty() {
            return;
        }
        out[0] = if self.bootable { 0x80 } else { 0 };
        // CHS fields are set to "use LBA" (1023/254/63), as modern tools do.
        out[1..4].copy_from_slice(&[0xFE, 0xFF, 0xFF]);
        out[4] = self.type_id;
        out[5..8].copy_from_slice(&[0xFE, 0xFF, 0xFF]);
        let rel = (self.start_lba - base) as u32;
        out[8..12].copy_from_slice(&rel.to_le_bytes());
        out[12..16].copy_from_slice(&(self.sectors as u32).to_le_bytes());
    }
}

/// A logical partition and the EBR that describes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Logical {
    pub ebr_lba: u64,
    pub entry: MbrEntry,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mbr {
    pub sector: u32,
    pub disk_lbas: u64,
    pub disk_signature: u32,
    /// The first 440 bytes of sector 0, kept as is.
    pub boot_code: Vec<u8>,
    pub primaries: [MbrEntry; 4],
    pub logicals: Vec<Logical>,
}

/// Whether `sector0` is a GPT protective MBR.
pub fn is_protective(sector0: &[u8]) -> bool {
    sector0.len() >= 512
        && sector0[510..512] == BOOT_SIGNATURE
        && (0..4).any(|i| sector0[446 + 16 * i + 4] == TYPE_GPT_PROTECTIVE)
}

/// A protective MBR for a GPT disk of `disk_lbas` sectors.
pub fn protective(disk_lbas: u64, sector: u32) -> Vec<u8> {
    let mut s = vec![0u8; sector as usize];
    let e = &mut s[446..462];
    e[1..4].copy_from_slice(&[0x00, 0x02, 0x00]);
    e[4] = TYPE_GPT_PROTECTIVE;
    e[5..8].copy_from_slice(&[0xFF, 0xFF, 0xFF]);
    e[8..12].copy_from_slice(&1u32.to_le_bytes());
    let size = (disk_lbas - 1).min(u32::MAX as u64) as u32;
    e[12..16].copy_from_slice(&size.to_le_bytes());
    s[510..512].copy_from_slice(&BOOT_SIGNATURE);
    s
}

impl Mbr {
    /// An empty MBR with a random disk signature.
    pub fn new(disk_len: u64, sector: u32) -> Mbr {
        let mut sig = [0u8; 4];
        getrandom::fill(&mut sig).expect("the OS random source failed");
        Mbr {
            sector,
            disk_lbas: disk_len / sector as u64,
            disk_signature: u32::from_le_bytes(sig).max(1),
            boot_code: vec![0; 440],
            primaries: [MbrEntry::default(); 4],
            logicals: Vec::new(),
        }
    }

    pub fn extended(&self) -> Option<(usize, MbrEntry)> {
        self.primaries
            .iter()
            .enumerate()
            .find(|(_, e)| !e.is_empty() && is_extended(e.type_id))
            .map(|(i, e)| (i, *e))
    }

    /// Reads sector 0 and follows the EBR chain.
    pub fn read(dev: &mut impl BlockDevice) -> Result<Mbr, MbrError> {
        let ss = dev.logical_sector_size() as u64;
        let disk_lbas = dev.len() / ss;
        let mut s0 = vec![0u8; ss as usize];
        dev.read_at(0, &mut s0)?;
        if s0[510..512] != BOOT_SIGNATURE {
            return Err(MbrProblem::NoSignature.into());
        }
        if is_protective(&s0) {
            return Err(MbrProblem::Protective.into());
        }
        let mut primaries = [MbrEntry::default(); 4];
        for (i, p) in primaries.iter_mut().enumerate() {
            *p = MbrEntry::parse(&s0[446 + 16 * i..462 + 16 * i], 0);
        }
        let mut mbr = Mbr {
            sector: ss as u32,
            disk_lbas,
            disk_signature: u32::from_le_bytes(s0[440..444].try_into().expect("4")),
            boot_code: s0[..440].to_vec(),
            primaries,
            logicals: Vec::new(),
        };
        if mbr
            .primaries
            .iter()
            .filter(|e| !e.is_empty() && is_extended(e.type_id))
            .count()
            > 1
        {
            return Err(MbrProblem::TwoExtended.into());
        }
        if let Some((_, ext)) = mbr.extended() {
            if ext.end_lba() > disk_lbas {
                return Err(MbrProblem::OutOfRange { slot: 0 }.into());
            }
            mbr.logicals = read_chain(dev, ext)?;
        }
        mbr.validate()?;
        Ok(mbr)
    }

    /// Checks ranges and overlaps of every entry.
    pub fn validate(&self) -> Result<(), MbrProblem> {
        let mut prim: Vec<(String, MbrEntry)> = Vec::new();
        for (i, e) in self.primaries.iter().enumerate() {
            if e.is_empty() {
                continue;
            }
            if e.start_lba == 0 || e.end_lba() > self.disk_lbas || e.end_lba() > 1 << 32 {
                return Err(MbrProblem::OutOfRange { slot: i });
            }
            prim.push((format!("primary {}", i + 1), *e));
        }
        if self.primaries.iter().filter(|e| e.bootable).count() > 1 {
            return Err(MbrProblem::TwoActive);
        }
        // Primaries, the extended partition included, must not overlap.
        check_overlaps(&mut prim)?;
        let ext = self.extended();
        let mut logical: Vec<(String, MbrEntry)> = Vec::new();
        for (n, l) in self.logicals.iter().enumerate() {
            let Some((_, x)) = ext else {
                return Err(MbrProblem::BrokenChain {
                    lba: l.ebr_lba,
                    why: "logical partitions without an extended partition",
                });
            };
            let inside =
                l.ebr_lba >= x.start_lba && l.entry.start_lba > l.ebr_lba && l.entry.end_lba() <= x.end_lba();
            if !inside {
                return Err(MbrProblem::BrokenChain {
                    lba: l.ebr_lba,
                    why: "logical partition outside the extended partition",
                });
            }
            // The EBR sector belongs to its logical partition's span.
            logical.push((
                format!("logical {}", n + 5),
                MbrEntry {
                    start_lba: l.ebr_lba,
                    sectors: l.entry.end_lba() - l.ebr_lba,
                    ..l.entry
                },
            ));
        }
        check_overlaps(&mut logical)?;
        Ok(())
    }

    /// The sectors to write: EBRs from last to first, then sector 0, so the
    /// chain is complete before the MBR points at it.
    pub fn images(&self) -> Vec<(u64, Vec<u8>)> {
        let ss = self.sector as u64;
        let mut out = Vec::new();
        if let Some((_, ext)) = self.extended() {
            let mut ls = self.logicals.clone();
            ls.sort_by_key(|l| l.ebr_lba);
            for (i, l) in ls.iter().enumerate().rev() {
                let mut s = vec![0u8; ss as usize];
                l.entry.serialize(&mut s[446..462], l.ebr_lba);
                if let Some(next) = ls.get(i + 1) {
                    // Link entry: relative to the extended partition start,
                    // covering the next EBR up to the end of its logical.
                    let link = MbrEntry {
                        bootable: false,
                        type_id: TYPE_EXTENDED_CHS,
                        start_lba: next.ebr_lba,
                        sectors: next.entry.end_lba() - next.ebr_lba,
                    };
                    link.serialize(&mut s[462..478], ext.start_lba);
                }
                s[510..512].copy_from_slice(&BOOT_SIGNATURE);
                out.push((l.ebr_lba * ss, s));
            }
            if ls.is_empty() {
                // An empty extended partition still needs an empty EBR.
                let mut s = vec![0u8; ss as usize];
                s[510..512].copy_from_slice(&BOOT_SIGNATURE);
                out.push((ext.start_lba * ss, s));
            }
        }
        let mut s0 = vec![0u8; ss as usize];
        s0[..440].copy_from_slice(&self.boot_code[..440]);
        s0[440..444].copy_from_slice(&self.disk_signature.to_le_bytes());
        for (i, e) in self.primaries.iter().enumerate() {
            e.serialize(&mut s0[446 + 16 * i..462 + 16 * i], 0);
        }
        s0[510..512].copy_from_slice(&BOOT_SIGNATURE);
        out.push((0, s0));
        out
    }

    pub fn extents(&self) -> Vec<Extent> {
        self.images()
            .into_iter()
            .map(|(o, b)| Extent::new(o, b.len() as u64))
            .collect()
    }

    /// Writes the EBR chain and then sector 0, flushing at the end.
    pub fn write<D: BlockWrite>(&self, w: &mut SafeWriter<D>) -> Result<(), MbrError> {
        self.validate()?;
        let images = self.images();
        let n = images.len();
        for (i, (off, bytes)) in images.into_iter().enumerate() {
            if i == n - 1 {
                // Chain is in place before sector 0 points at it.
                w.flush()?;
            }
            w.write_at(off, &bytes)?;
        }
        w.flush()?;
        Ok(())
    }
}

fn check_overlaps(v: &mut [(String, MbrEntry)]) -> Result<(), MbrProblem> {
    v.sort_by_key(|(_, e)| e.start_lba);
    for w in v.windows(2) {
        if w[1].1.start_lba < w[0].1.end_lba() {
            return Err(MbrProblem::Overlap {
                a: w[0].0.clone(),
                b: w[1].0.clone(),
            });
        }
    }
    Ok(())
}

fn read_chain(dev: &mut impl BlockDevice, ext: MbrEntry) -> Result<Vec<Logical>, MbrError> {
    let ss = dev.logical_sector_size() as u64;
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut ebr = ext.start_lba;
    let mut buf = vec![0u8; ss as usize];
    loop {
        if !seen.insert(ebr) || out.len() >= MAX_LOGICAL {
            return Err(MbrProblem::ChainLoop.into());
        }
        if ebr < ext.start_lba || ebr >= ext.end_lba() {
            return Err(MbrProblem::BrokenChain {
                lba: ebr,
                why: "EBR outside the extended partition",
            }
            .into());
        }
        dev.read_at(ebr * ss, &mut buf)?;
        if buf[510..512] != BOOT_SIGNATURE {
            return Err(MbrProblem::BrokenChain {
                lba: ebr,
                why: "EBR has no boot signature",
            }
            .into());
        }
        let data = MbrEntry::parse(&buf[446..462], ebr);
        let link = MbrEntry::parse(&buf[462..478], ext.start_lba);
        if !data.is_empty() {
            out.push(Logical {
                ebr_lba: ebr,
                entry: data,
            });
        }
        if link.is_empty() {
            break;
        }
        if !is_extended(link.type_id) {
            return Err(MbrProblem::BrokenChain {
                lba: ebr,
                why: "second EBR entry is not a link",
            }
            .into());
        }
        ebr = link.start_lba;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrodisk_core::guard::{Guard, Mode};
    use ferrodisk_core::identity::DiskIdentity;
    use ferrodisk_core::io::MemDisk;
    use ferrodisk_core::units::MIB;

    pub(crate) fn write_to(mut d: MemDisk, mbr: &Mbr) -> MemDisk {
        let id = DiskIdentity::memory(&mut d).unwrap();
        let t = Guard::new(Mode::Normal)
            .authorize(&id, &mbr.extents(), "t")
            .unwrap();
        let mut w = SafeWriter::open(d, t, &id).unwrap();
        mbr.write(&mut w).unwrap();
        w.finish().unwrap()
    }

    fn sample() -> (MemDisk, Mbr) {
        let spm = MIB / 512;
        let d = MemDisk::new(128 * MIB, 512);
        let mut m = Mbr::new(128 * MIB, 512);
        m.primaries[0] = MbrEntry {
            bootable: true,
            type_id: TYPE_NTFS,
            start_lba: spm,
            sectors: 31 * spm,
        };
        m.primaries[1] = MbrEntry {
            bootable: false,
            type_id: TYPE_EXTENDED_LBA,
            start_lba: 32 * spm,
            sectors: 64 * spm,
        };
        for k in 0..3u64 {
            let ebr = (32 + 20 * k) * spm;
            m.logicals.push(Logical {
                ebr_lba: ebr,
                entry: MbrEntry {
                    bootable: false,
                    type_id: TYPE_FAT32_LBA,
                    start_lba: ebr + spm,
                    sectors: 18 * spm,
                },
            });
        }
        (d, m)
    }

    #[test]
    fn mbr_ebr_chain_roundtrip() {
        let (d, m) = sample();
        let mut d = write_to(d, &m);
        let back = Mbr::read(&mut d).unwrap();
        assert_eq!(back, m);
        assert_eq!(back.logicals.len(), 3);
    }

    #[test]
    fn mbr_ebr_loop_detected() {
        let (d, m) = sample();
        let mut d = write_to(d, &m);
        // Point the last EBR's link back at the first.
        let spm = MIB / 512;
        let last_ebr = (32 + 40) * spm * 512;
        let mut s = [0u8; 512];
        d.read_at(last_ebr, &mut s).unwrap();
        let link = MbrEntry {
            bootable: false,
            type_id: TYPE_EXTENDED_CHS,
            start_lba: 32 * spm,
            sectors: 20 * spm,
        };
        link.serialize(&mut s[462..478], 32 * spm);
        d.poke(last_ebr, &s);
        assert!(matches!(
            Mbr::read(&mut d),
            Err(MbrError::Invalid(MbrProblem::ChainLoop))
        ));
    }

    #[test]
    fn mbr_overlap_and_signature_checked() {
        let (_, mut m) = sample();
        m.primaries[2] = MbrEntry {
            bootable: false,
            type_id: TYPE_NTFS,
            start_lba: 10 * (MIB / 512),
            sectors: MIB / 512,
        };
        assert!(matches!(m.validate(), Err(MbrProblem::Overlap { .. })));
        let mut d = MemDisk::new(MIB, 512);
        assert!(matches!(
            Mbr::read(&mut d),
            Err(MbrError::Invalid(MbrProblem::NoSignature))
        ));
    }

    #[test]
    fn protective_mbr_is_recognised() {
        let p = protective(1 << 40, 512);
        assert!(is_protective(&p));
        let mut d = MemDisk::new(MIB, 512);
        d.poke(0, &protective(2048, 512));
        assert!(matches!(
            Mbr::read(&mut d),
            Err(MbrError::Invalid(MbrProblem::Protective))
        ));
    }

    #[test]
    fn two_active_rejected() {
        let (_, mut m) = sample();
        m.primaries[1].bootable = true;
        assert_eq!(m.validate(), Err(MbrProblem::TwoActive));
    }
}
