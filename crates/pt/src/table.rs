//! One view over GPT and MBR disks.

use crate::gpt::{self, GptError, GptReport};
use crate::guid::Guid;
use crate::mbr::{self, Mbr, MbrError, MbrProblem};
use ferrodisk_core::io::{BlockDevice, IoError};
use serde::Serialize;

#[derive(Debug, thiserror::Error)]
pub enum TableError {
    #[error(transparent)]
    Gpt(#[from] GptError),
    #[error(transparent)]
    Mbr(#[from] MbrError),
    #[error(transparent)]
    Io(#[from] IoError),
}

#[derive(Debug, Clone)]
pub enum PartitionTable {
    Gpt(GptReport),
    Mbr(Mbr),
    /// No partition table (an uninitialised disk).
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum PartitionKind {
    Gpt {
        type_guid: Guid,
        unique_guid: Guid,
        name: String,
        attributes: u64,
    },
    Mbr {
        type_id: u8,
        bootable: bool,
        logical: bool,
    },
}

/// A partition, in bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Partition {
    /// 1-based number as Windows shows it: the GPT slot + 1, or 1-4 for MBR
    /// primaries and 5+ for logicals.
    pub number: u32,
    pub start: u64,
    pub len: u64,
    pub kind: PartitionKind,
}

impl Partition {
    pub fn end(&self) -> u64 {
        self.start + self.len
    }
    pub fn type_name(&self) -> &'static str {
        match &self.kind {
            PartitionKind::Gpt { type_guid, .. } => crate::guid::types::name(type_guid),
            PartitionKind::Mbr { type_id, .. } => mbr::type_name(*type_id),
        }
    }
}

impl PartitionTable {
    pub fn style(&self) -> &'static str {
        match self {
            PartitionTable::Gpt(_) => "GPT",
            PartitionTable::Mbr(_) => "MBR",
            PartitionTable::None => "None",
        }
    }

    /// All data partitions in disk order (the MBR extended container is
    /// left out; its logicals are listed).
    pub fn partitions(&self) -> Vec<Partition> {
        let mut out = match self {
            PartitionTable::None => Vec::new(),
            PartitionTable::Gpt(r) => {
                let ss = r.gpt.sector as u64;
                r.gpt
                    .used()
                    .map(|(slot, e)| Partition {
                        number: slot + 1,
                        start: e.first_lba * ss,
                        len: e.sectors() * ss,
                        kind: PartitionKind::Gpt {
                            type_guid: e.type_guid,
                            unique_guid: e.unique_guid,
                            name: e.name.clone(),
                            attributes: e.attributes,
                        },
                    })
                    .collect()
            }
            PartitionTable::Mbr(m) => {
                let ss = m.sector as u64;
                let mut v: Vec<Partition> = m
                    .primaries
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| !e.is_empty() && !mbr::is_extended(e.type_id))
                    .map(|(i, e)| Partition {
                        number: i as u32 + 1,
                        start: e.start_lba * ss,
                        len: e.sectors * ss,
                        kind: PartitionKind::Mbr {
                            type_id: e.type_id,
                            bootable: e.bootable,
                            logical: false,
                        },
                    })
                    .collect();
                let mut ls = m.logicals.clone();
                ls.sort_by_key(|l| l.ebr_lba);
                v.extend(ls.iter().enumerate().map(|(n, l)| Partition {
                    number: 5 + n as u32,
                    start: l.entry.start_lba * ss,
                    len: l.entry.sectors * ss,
                    kind: PartitionKind::Mbr {
                        type_id: l.entry.type_id,
                        bootable: l.entry.bootable,
                        logical: true,
                    },
                }));
                v
            }
        };
        out.sort_by_key(|p| p.start);
        out
    }
}

/// Detects and reads the partition table on `dev`.
pub fn read_table(dev: &mut impl BlockDevice) -> Result<PartitionTable, TableError> {
    let ss = dev.logical_sector_size() as usize;
    let mut s0 = vec![0u8; ss];
    dev.read_at(0, &mut s0)?;
    if mbr::is_protective(&s0) {
        return Ok(PartitionTable::Gpt(gpt::read(dev)?));
    }
    match Mbr::read(dev) {
        Ok(m) => Ok(PartitionTable::Mbr(m)),
        Err(MbrError::Invalid(MbrProblem::NoSignature)) => {
            // A GPT without a protective MBR still counts, with a warning.
            match gpt::read(dev) {
                Ok(r) => Ok(PartitionTable::Gpt(r)),
                Err(GptError::NoValidCopy { .. }) | Err(GptError::DiskTooSmall) => Ok(PartitionTable::None),
                Err(e) => Err(e.into()),
            }
        }
        Err(e) => Err(e.into()),
    }
}
