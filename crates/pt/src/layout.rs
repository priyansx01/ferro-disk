//! Turns a planner [`Layout`] into the partition table to write, keeping
//! everything the planner doesn't model (disk GUID, MBR boot code and
//! signature, GPT attribute bits, slot numbers, EBR positions) from the
//! table that was read.

use crate::gpt::{Gpt, GptEntry, attr};
use crate::guid::Guid;
use crate::mbr::{self, Logical, Mbr, MbrEntry};
use crate::table::PartitionTable;
use ferrodisk_core::guard::Extent;
use ferrodisk_core::plan::{ALIGN, Layout, PartType, Style};

/// The table a layout turns into.
#[derive(Debug, Clone)]
pub enum Table {
    Gpt(Gpt),
    Mbr(Mbr),
    None,
}

#[derive(Debug, thiserror::Error)]
pub enum LayoutError {
    #[error("bad partition type {0}")]
    BadType(String),
    #[error(transparent)]
    Gpt(#[from] crate::gpt::GptError),
    #[error(transparent)]
    Mbr(#[from] crate::mbr::MbrProblem),
}

impl Table {
    /// Byte ranges writing this table touches.
    pub fn extents(&self) -> Vec<Extent> {
        match self {
            Table::Gpt(g) => g.extents(),
            Table::Mbr(m) => m.extents(),
            Table::None => Vec::new(),
        }
    }
}

/// Builds the table for `l`. `old` is the table as read before planning
/// (or `PartitionTable::None` for a fresh disk).
pub fn build(l: &Layout, old: &PartitionTable) -> Result<Table, LayoutError> {
    let ss = l.sector as u64;
    match l.style {
        Style::None => Ok(Table::None),
        Style::Gpt => {
            let mut g = Gpt::new(l.size, l.sector)?;
            let old_gpt = match old {
                PartitionTable::Gpt(r) => Some(&r.gpt),
                _ => None,
            };
            if let Some(o) = old_gpt {
                g.disk_guid = o.disk_guid;
                if o.entries.len() == g.entries.len() && o.entry_size == g.entry_size {
                    g.first_usable = o.first_usable;
                    g.last_usable = o.last_usable;
                }
            }
            // Existing partitions keep their slot (Windows' partition
            // number); new ones take the first free slot.
            let mut pending = Vec::new();
            for p in &l.parts {
                let PartType::Gpt(t) = &p.ptype else {
                    return Err(LayoutError::BadType(format!("{:?}", p.ptype)));
                };
                let type_guid: Guid = t.parse().map_err(|_| LayoutError::BadType(t.clone()))?;
                let uid: Option<Guid> = p.uid.parse().ok();
                // A partition the plan created earlier in the same Apply has
                // no GUID in the layout yet; find it by its place on the
                // disk so it keeps the GUID it was given.
                let old_slot = match uid {
                    Some(u) => old_gpt
                        .and_then(|o| o.entries.iter().position(|e| !e.is_empty() && e.unique_guid == u)),
                    None if p.orig.is_none() => old_gpt.and_then(|o| {
                        o.entries.iter().position(|e| {
                            !e.is_empty() && e.first_lba == p.start / ss && e.last_lba + 1 == p.end() / ss
                        })
                    }),
                    None => None,
                };
                let uid = uid.or_else(|| old_slot.and_then(|s| old_gpt.map(|o| o.entries[s].unique_guid)));
                let old_attrs = old_slot
                    .and_then(|s| old_gpt.map(|o| o.entries[s].attributes))
                    .unwrap_or(0);
                let attributes = if p.hidden {
                    old_attrs | attr::MS_HIDDEN
                } else {
                    old_attrs & !attr::MS_HIDDEN
                };
                let entry = GptEntry {
                    type_guid,
                    unique_guid: uid.unwrap_or_else(Guid::random),
                    first_lba: p.start / ss,
                    last_lba: p.end() / ss - 1,
                    attributes,
                    name: p.name.clone(),
                };
                match old_slot {
                    Some(s) if g.entries[s].is_empty() => g.entries[s] = entry,
                    _ => pending.push(entry),
                }
            }
            for e in pending {
                let slot = g
                    .entries
                    .iter()
                    .position(GptEntry::is_empty)
                    .ok_or(crate::gpt::GptError::TableFull)?;
                g.entries[slot] = e;
            }
            g.validate().map_err(crate::gpt::GptError::Invalid)?;
            Ok(Table::Gpt(g))
        }
        Style::Mbr => {
            let mut m = Mbr::new(l.size, l.sector);
            let old_mbr = match old {
                PartitionTable::Mbr(o) => Some(o),
                _ => None,
            };
            if let Some(o) = old_mbr {
                m.disk_signature = o.disk_signature;
                m.boot_code = o.boot_code.clone();
            }
            let to_entry = |p: &ferrodisk_core::plan::PlanPart| -> Result<MbrEntry, LayoutError> {
                let PartType::Mbr(t) = p.ptype else {
                    return Err(LayoutError::BadType(format!("{:?}", p.ptype)));
                };
                Ok(MbrEntry {
                    bootable: p.active,
                    type_id: if p.hidden { hide(t) } else { unhide(t) },
                    start_lba: p.start / ss,
                    sectors: p.len / ss,
                })
            };
            let mut free_slots: Vec<usize> = (0..4).collect();
            let mut pending = Vec::new();
            for p in l.parts.iter().filter(|p| !p.logical) {
                let e = to_entry(p)?;
                // Found by where it is now (a partition created or moved by
                // an earlier step of the same Apply), else where it was.
                let find = |(s, n): (u64, u64)| {
                    old_mbr.and_then(|o| {
                        o.primaries.iter().position(|q| {
                            !q.is_empty()
                                && !mbr::is_extended(q.type_id)
                                && q.start_lba * ss == s
                                && q.sectors * ss == n
                        })
                    })
                };
                let old_slot = find((p.start, p.len)).or_else(|| p.orig.and_then(find));
                match old_slot {
                    Some(s) if free_slots.contains(&s) => {
                        free_slots.retain(|&x| x != s);
                        m.primaries[s] = e;
                    }
                    _ => pending.push(e),
                }
            }
            // New primaries take the lowest free slots before a new
            // extended entry does, so Windows numbers them from 1.
            let old_ext_slot = old_mbr.and_then(|o| o.extended()).map(|(s, _)| s);
            pending.sort_by_key(|e| e.start_lba);
            let reserved = old_ext_slot.filter(|s| l.extended_span().is_some() && free_slots.contains(s));
            for e in std::mem::take(&mut pending) {
                let pos = free_slots
                    .iter()
                    .position(|&x| Some(x) != reserved)
                    .ok_or(mbr::MbrProblem::OutOfRange { slot: 4 })?;
                let slot = free_slots.remove(pos);
                m.primaries[slot] = e;
            }
            let logicals: Vec<_> = l.parts.iter().filter(|p| p.logical).collect();
            if let Some((es, ee)) = l.extended_span() {
                let old_ext = old_mbr.and_then(|o| o.extended());
                let slot = match old_ext {
                    Some((s, _)) if free_slots.contains(&s) => s,
                    _ => *free_slots
                        .first()
                        .ok_or(mbr::MbrProblem::OutOfRange { slot: 4 })?,
                };
                free_slots.retain(|&x| x != slot);
                m.primaries[slot] = MbrEntry {
                    bootable: false,
                    type_id: mbr::TYPE_EXTENDED_LBA,
                    start_lba: es / ss,
                    sectors: (ee - es) / ss,
                };
                for p in logicals {
                    let e = to_entry(p)?;
                    // Keep an existing logical's EBR where it was.
                    let old_ebr = p.orig.and_then(|(s, n)| {
                        old_mbr.and_then(|o| {
                            o.logicals
                                .iter()
                                .find(|q| q.entry.start_lba * ss == s && q.entry.sectors * ss == n)
                                .map(|q| q.ebr_lba)
                        })
                    });
                    let ebr_lba = match old_ebr {
                        Some(x) if p.orig == Some((p.start, p.len)) && x * ss >= es => x,
                        _ => (p.start - ALIGN) / ss,
                    };
                    m.logicals.push(Logical { ebr_lba, entry: e });
                }
            }
            m.validate()?;
            Ok(Table::Mbr(m))
        }
    }
}

fn hide(t: u8) -> u8 {
    match t {
        0x01 | 0x04 | 0x06 | 0x07 | 0x0B | 0x0C | 0x0E => t | 0x10,
        _ => t,
    }
}

fn unhide(t: u8) -> u8 {
    match t {
        0x11 | 0x14 | 0x16 | 0x17 | 0x1B | 0x1C | 0x1E => t & !0x10,
        _ => t,
    }
}
