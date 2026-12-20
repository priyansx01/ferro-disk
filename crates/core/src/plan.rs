//! The planner's disk layout and the simulator.
//!
//! Every operation is applied to a [`Layout`] in memory first. The result
//! must pass [`validate`]: partitions inside the usable area, 1 MiB aligned
//! (L18), no overlaps, within the table's limits. Anything the simulator
//! refuses comes back as a [`PlanError`] whose text says why in plain words,
//! including where a size limit comes from (L2).

use crate::model::{BitLocker, DiskInfo, Role, TableStyle};
use crate::units::{Bytes, GIB, MIB, TIB, align_down, align_up, is_aligned};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Stable id of a partition inside one plan, kept across operations.
pub type PartId = u32;

/// Every start and size the planner produces is a multiple of this.
pub const ALIGN: u64 = MIB;
/// MBR can't address past 2 TiB with 512-byte sectors.
pub const MBR_LIMIT_512: u64 = 2 * TIB;
pub const GPT_MAX_ENTRIES: usize = 128;
pub const MBR_MAX_PRIMARY: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Style {
    Gpt,
    Mbr,
    None,
}

/// Partition type: GPT type GUID (lower-case text) or MBR type id.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PartType {
    Gpt(String),
    Mbr(u8),
}

impl PartType {
    pub const GPT_BASIC_DATA: &'static str = "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7";
    pub const GPT_ESP: &'static str = "c12a7328-f81f-11d2-ba4b-00a0c93ec93b";
    pub const GPT_MSR: &'static str = "e3c9e316-0b5c-4db8-817d-f92df00215ae";
    pub const GPT_RECOVERY: &'static str = "de94bba4-06d1-4d40-a16a-bfd50179d6ac";
    pub const MBR_EXTENDED: u8 = 0x0F;
    /// Type Ferrodisk gives a partition while its data is being moved, so
    /// Windows doesn't mount a half-moved volume after a crash.
    pub const GPT_MOVING: &'static str = "8f3a1b6e-46f2-4c5a-9d1e-6f7272666d76";
    /// MBR type 0x7F ("reserved for local use"), for the same purpose.
    pub const MBR_MOVING: u8 = 0x7F;

    /// The "move in progress" type for a style.
    pub fn moving(style: Style) -> PartType {
        match style {
            Style::Mbr => PartType::Mbr(Self::MBR_MOVING),
            _ => PartType::Gpt(Self::GPT_MOVING.into()),
        }
    }

    /// The usual data type for a style.
    pub fn data(style: Style, fs: FsType) -> PartType {
        match style {
            Style::Mbr => PartType::Mbr(match fs {
                FsType::Fat32 => 0x0C,
                _ => 0x07,
            }),
            _ => PartType::Gpt(Self::GPT_BASIC_DATA.into()),
        }
    }

    fn fits(&self, style: Style) -> bool {
        matches!(
            (self, style),
            (PartType::Gpt(_), Style::Gpt) | (PartType::Mbr(_), Style::Mbr)
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FsType {
    Ntfs,
    Fat32,
    ExFat,
    /// No file system (unformatted).
    Raw,
    /// Something Ferrodisk doesn't create or resize; left as it is.
    Other,
}

impl FsType {
    pub fn name(&self) -> &'static str {
        match self {
            FsType::Ntfs => "NTFS",
            FsType::Fat32 => "FAT32",
            FsType::ExFat => "exFAT",
            FsType::Raw => "unformatted",
            FsType::Other => "other",
        }
    }
    fn max_label(&self) -> usize {
        match self {
            FsType::Ntfs => 32,
            FsType::Fat32 | FsType::ExFat => 11,
            _ => 0,
        }
    }
    fn parse(s: &str) -> FsType {
        match s.split_whitespace().next().unwrap_or("") {
            "NTFS" => FsType::Ntfs,
            "FAT32" => FsType::Fat32,
            "exFAT" => FsType::ExFat,
            "Unformatted" => FsType::Raw,
            _ => FsType::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WipeMethod {
    Zero,
    Random,
    /// DoD 5220.22-M: zeros, ones, random.
    Dod3,
}

impl WipeMethod {
    pub fn passes(&self) -> u32 {
        match self {
            WipeMethod::Zero | WipeMethod::Random => 1,
            WipeMethod::Dod3 => 3,
        }
    }
}

/// One partition in a plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanPart {
    pub id: PartId,
    pub start: u64,
    pub len: u64,
    pub ptype: PartType,
    /// GPT unique GUID text, kept for existing partitions; empty for new.
    pub uid: String,
    pub name: String,
    pub fs: FsType,
    pub label: String,
    pub letter: Option<char>,
    pub hidden: bool,
    pub active: bool,
    pub logical: bool,
    /// Bytes in use, when known (lower bound for shrinking).
    pub used: Option<u64>,
    /// Why this partition can't be changed at all, if it can't.
    pub protected: Option<String>,
    /// Why its file system can't be changed in place (resize, label), if
    /// it can't, while delete and format are still allowed.
    pub fs_locked: Option<String>,
    /// Start and size when planning started; `None` for partitions the plan
    /// creates. Partitions whose geometry is unchanged are accepted as they
    /// are, even if an older tool left them unaligned.
    pub orig: Option<(u64, u64)>,
}

impl PlanPart {
    pub fn end(&self) -> u64 {
        self.start + self.len
    }
    /// Whether the plan moved or resized it (or created it).
    pub fn geometry_changed(&self) -> bool {
        self.orig != Some((self.start, self.len))
    }
    fn describe(&self) -> String {
        match self.letter {
            Some(l) => format!("{l}:"),
            None if !self.label.is_empty() => format!("\"{}\"", self.label),
            None => format!("partition {}", self.id),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layout {
    pub disk_number: u32,
    pub size: u64,
    pub sector: u32,
    pub style: Style,
    pub parts: Vec<PlanPart>,
    pub next_id: PartId,
    /// Letters used by other disks.
    pub letters_elsewhere: Vec<char>,
    /// Why the whole disk can't be changed, if it can't.
    pub protected: Option<String>,
}

/// Where a size limit comes from (L2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Limit {
    /// Another partition starts right after.
    NextPartition {
        what: String,
        type_name: String,
    },
    EndOfDisk,
    /// MBR can't address beyond 2 TiB.
    Mbr2TiB,
    /// The file system can't grow beyond this.
    FileSystem {
        fs: &'static str,
    },
}

impl fmt::Display for Limit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Limit::NextPartition { what, type_name } => write!(
                f,
                "{what} ({type_name}) starts right after it. Move or delete that partition to make room."
            ),
            Limit::EndOfDisk => write!(f, "it reaches the end of the disk"),
            Limit::Mbr2TiB => write!(
                f,
                "an MBR disk can't use space beyond 2 TiB. Convert the disk to GPT to use it"
            ),
            Limit::FileSystem { fs } => write!(f, "{fs} can't be made larger than this"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlanError {
    #[error("There's no such partition in the plan.")]
    NoSuchPartition,
    #[error("{0}")]
    Protected(String),
    #[error("The disk already has partitions. Delete them before initialising it.")]
    DiskNotEmpty,
    #[error("The disk has no partition table. Initialise it first.")]
    NotInitialised,
    #[error("Partitions start and end on 1 MiB boundaries; {what} isn't on one.")]
    NotAligned { what: &'static str },
    #[error("That space isn't free: it overlaps {with}.")]
    Overlap { with: String },
    #[error("That goes outside the usable part of the disk ({start} to {end}).")]
    OutOfRange { start: Bytes, end: Bytes },
    #[error("A partition must be at least 1 MiB.")]
    Empty,
    #[error("A GPT disk holds at most 128 partitions.")]
    GptFull,
    #[error(
        "An MBR disk holds at most 4 primary partitions (or 3 and an extended one). Convert the disk to GPT, or create a logical partition."
    )]
    MbrPrimaryLimit,
    #[error("Logical partitions must sit inside the extended partition, and only MBR disks have them.")]
    BadLogical,
    #[error("An MBR disk can't use space beyond 2 TiB. Convert the disk to GPT to use all of it.")]
    Mbr2TiB,
    #[error("That partition type is for {wanted} disks; this disk is {style:?}.")]
    WrongStyle { wanted: &'static str, style: Style },
    #[error("The largest size is {max}, because {limit}")]
    TooBig { max: Bytes, limit: Limit },
    #[error("The smallest size is {min}, because {why}.")]
    TooSmall { min: Bytes, why: String },
    #[error("{fs} can't be resized in place yet. Only NTFS can.")]
    CannotResize { fs: &'static str },
    #[error("Letter {0}: is already in use.")]
    LetterInUse(char),
    #[error("{0}: isn't a drive letter Ferrodisk can assign (use D to Z).")]
    BadLetter(char),
    #[error("That label is too long; {fs} allows {max} characters.")]
    LabelTooLong { fs: &'static str, max: usize },
    #[error("FAT32 partitions can't be larger than 2 TiB.")]
    Fat32TooBig,
    #[error("Only MBR disks have an active partition.")]
    ActiveNeedsMbr,
    #[error("That doesn't change anything.")]
    NoChange,
    #[error("The disk can't be converted: {0}")]
    CannotConvert(String),
    #[error("An active (boot) partition can't be logical. Clear the active flag first.")]
    ActiveLogical,
    #[error(
        "The disk changed since this plan was made, so it was not applied. Ferrodisk read the disk again; review the plan and apply it again."
    )]
    Stale,
}

fn mbr_limit(l: &Layout) -> u64 {
    // 32-bit LBAs: 2^32 sectors.
    (1u64 << 32) * l.sector as u64
}

impl Layout {
    /// The planner's view of a disk read just now. Partitions that must not
    /// be touched carry the reason.
    pub fn from_disk(d: &DiskInfo, letters_elsewhere: Vec<char>) -> Layout {
        let style = match d.style {
            TableStyle::Gpt => Style::Gpt,
            TableStyle::Mbr => Style::Mbr,
            TableStyle::None | TableStyle::Damaged => Style::None,
        };
        let f = &d.flags;
        let disk_reason = if d.style == TableStyle::Damaged {
            Some("The partition table on this disk is damaged.".to_string())
        } else if f.dynamic {
            Some(crate::text::NOTE_DYNAMIC.to_string())
        } else if f.storage_spaces {
            Some(crate::text::NOTE_STORAGE_SPACES.to_string())
        } else if f.raid_or_vmd {
            Some(crate::text::NOTE_RAID.to_string())
        } else if f.read_only {
            Some(crate::text::NOTE_READ_ONLY.to_string())
        } else if f.offline {
            Some(crate::text::NOTE_OFFLINE.to_string())
        } else {
            None
        };
        let parts = d
            .partitions
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let ptype = if p.type_id.starts_with("0x") {
                    PartType::Mbr(u8::from_str_radix(&p.type_id[2..], 16).unwrap_or(0))
                } else {
                    PartType::Gpt(p.type_id.to_ascii_lowercase())
                };
                let what = match p.letter() {
                    Some(l) => format!("Volume {l}"),
                    None => format!("Partition {}", p.number),
                };
                let protected = if p.bitlocker == BitLocker::Locked {
                    Some(crate::text::note_bitlocker_locked(&what))
                } else if p.hibernated {
                    Some(crate::text::note_hibernated(&what))
                } else if p.role == Role::Windows {
                    Some(crate::text::NOTE_SYSTEM_DISK.to_string())
                } else if p.role == Role::Managed {
                    Some(crate::text::NOTE_DYNAMIC.to_string())
                } else {
                    None
                };
                let fs = FsType::parse(&p.fs);
                // P1-9: an NTFS volume with no mount path can't be checked
                // for hibernation, so its file system isn't changed in place.
                let fs_locked = (fs == FsType::Ntfs && p.mounts.is_empty())
                    .then(|| crate::text::note_hibernation_unknown(&what));
                PlanPart {
                    id: i as PartId + 1,
                    start: p.start,
                    len: p.len,
                    ptype,
                    uid: if p.type_id.starts_with("0x") {
                        String::new()
                    } else {
                        p.uid.clone()
                    },
                    name: p.name.clone(),
                    fs,
                    label: p.label.clone(),
                    letter: p.letter().and_then(|l| l.chars().next()),
                    hidden: p.hidden,
                    active: p.active,
                    logical: p.logical,
                    used: p.used_bytes,
                    protected,
                    fs_locked,
                    orig: Some((p.start, p.len)),
                }
            })
            .collect::<Vec<_>>();
        Layout {
            disk_number: d.number,
            size: d.size,
            sector: d.logical_sector,
            style,
            next_id: parts.len() as PartId + 1,
            parts,
            letters_elsewhere,
            protected: disk_reason,
        }
    }

    /// The same layout as the PreOS agent sees it: Windows isn't running
    /// there, so the partition holding it may be changed. Every other
    /// protection (BitLocker, hibernation, dynamic disks) stays.
    pub fn for_preos(mut self) -> Layout {
        for p in &mut self.parts {
            if p.protected.as_deref() == Some(crate::text::NOTE_SYSTEM_DISK) {
                p.protected = None;
            }
        }
        self
    }

    /// Bytes partitions may use: after the first MiB, before the GPT
    /// backup area (rounded down to a MiB).
    pub fn usable(&self) -> (u64, u64) {
        let end = match self.style {
            Style::Gpt => self.size.saturating_sub(33 * self.sector as u64),
            Style::Mbr => self.size.min(mbr_limit(self)),
            Style::None => self.size,
        };
        (ALIGN, align_down(end, ALIGN))
    }

    pub fn part(&self, id: PartId) -> Result<&PlanPart, PlanError> {
        self.parts
            .iter()
            .find(|p| p.id == id)
            .ok_or(PlanError::NoSuchPartition)
    }

    fn part_mut(&mut self, id: PartId) -> Result<&mut PlanPart, PlanError> {
        self.parts
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or(PlanError::NoSuchPartition)
    }

    fn sorted(&self) -> Vec<&PlanPart> {
        let mut v: Vec<_> = self.parts.iter().collect();
        v.sort_by_key(|p| p.start);
        v
    }

    /// The extended partition's span, on MBR disks with logicals.
    pub fn extended_span(&self) -> Option<(u64, u64)> {
        let ls: Vec<_> = self.parts.iter().filter(|p| p.logical).collect();
        if ls.is_empty() {
            return None;
        }
        // Each logical has an EBR in the MiB before it.
        let start = ls.iter().map(|p| p.start).min()? - ALIGN;
        let end = ls.iter().map(|p| p.end()).max()?;
        Some((start, end))
    }

    /// Smallest and largest size a partition can be resized to in place,
    /// and what sets the maximum (L2).
    pub fn resize_limits(&self, id: PartId) -> Result<(u64, u64, Limit), PlanError> {
        let p = self.part(id)?;
        let (_, usable_end) = self.usable();
        let next = self
            .sorted()
            .into_iter()
            .find(|q| q.start >= p.end() && q.id != id);
        let (max_end, limit) = match next {
            Some(q) => {
                // A logical partition's EBR sits in the MiB before it.
                let gap = if q.logical && !p.logical { ALIGN } else { 0 };
                let ebr = if q.logical { ALIGN } else { 0 };
                (
                    q.start - ebr.max(gap).min(q.start - p.end()),
                    Limit::NextPartition {
                        what: q.describe(),
                        type_name: type_name(&q.ptype).to_string(),
                    },
                )
            }
            None if self.style == Style::Mbr && self.size > mbr_limit(self) => (usable_end, Limit::Mbr2TiB),
            None => (usable_end, Limit::EndOfDisk),
        };
        let mut max = align_down(max_end, ALIGN)
            .saturating_sub(p.start)
            .max(p.len.min(max_end - p.start));
        let mut limit = limit;
        if p.fs == FsType::Fat32 && max > 2 * TIB {
            max = 2 * TIB;
            limit = Limit::FileSystem { fs: "FAT32" };
        }
        let min = match p.used {
            // Leave headroom over the used space for the file system's own
            // metadata and moves: 10%, and at least 64 MiB (a quarter of
            // the partition for small ones).
            Some(u) => align_up(u + (u / 10).max((64 * MIB).min(p.len / 4)), ALIGN).min(p.len),
            None => p.len,
        };
        Ok((min.max(ALIGN), max, limit))
    }
}

fn type_name(t: &PartType) -> &'static str {
    match t {
        PartType::Gpt(g) => match g.as_str() {
            PartType::GPT_BASIC_DATA => "Basic data",
            PartType::GPT_ESP => "EFI system",
            PartType::GPT_MSR => "Microsoft reserved",
            PartType::GPT_RECOVERY => "Windows recovery",
            _ => "other type",
        },
        PartType::Mbr(0x07) => "NTFS / exFAT",
        PartType::Mbr(0x0C) => "FAT32",
        PartType::Mbr(0x27) => "Windows recovery",
        PartType::Mbr(_) => "other type",
    }
}

/// Checks the invariants every plan must keep.
pub fn validate(l: &Layout) -> Result<(), PlanError> {
    let (first, last) = l.usable();
    if l.style == Style::None && !l.parts.is_empty() {
        return Err(PlanError::NotInitialised);
    }
    for p in &l.parts {
        if p.len < ALIGN.min(p.orig.map_or(ALIGN, |o| o.1)) || p.len == 0 {
            return Err(PlanError::Empty);
        }
        if p.geometry_changed() {
            // Only what the plan changed has to be aligned: moving an old,
            // unaligned partition to a 1 MiB boundary keeps its size.
            if p.orig.is_none_or(|o| o.0 != p.start) && !is_aligned(p.start, ALIGN) {
                return Err(PlanError::NotAligned { what: "the start" });
            }
            if p.orig.is_none_or(|o| o.1 != p.len) && !is_aligned(p.len, ALIGN) {
                return Err(PlanError::NotAligned { what: "the size" });
            }
            if p.start < first || p.end() > last {
                return Err(PlanError::OutOfRange {
                    start: Bytes(first),
                    end: Bytes(last),
                });
            }
        } else if p.end() > l.size {
            return Err(PlanError::OutOfRange {
                start: Bytes(first),
                end: Bytes(last),
            });
        }
        if !p.ptype.fits(l.style) {
            return Err(PlanError::WrongStyle {
                wanted: if matches!(p.ptype, PartType::Gpt(_)) {
                    "GPT"
                } else {
                    "MBR"
                },
                style: l.style,
            });
        }
        if l.style == Style::Mbr && p.end() > mbr_limit(l) {
            return Err(PlanError::Mbr2TiB);
        }
        if p.fs == FsType::Fat32 && p.len > 2 * TIB {
            return Err(PlanError::Fat32TooBig);
        }
        if p.logical && (l.style != Style::Mbr || p.start < first + ALIGN) {
            return Err(PlanError::BadLogical);
        }
    }
    let s = l.sorted();
    for w in s.windows(2) {
        // A logical partition also needs the MiB before it for its EBR.
        let needed = if w[1].logical { ALIGN } else { 0 };
        if w[1].start < w[0].end() + needed {
            return Err(PlanError::Overlap {
                with: w[0].describe(),
            });
        }
    }
    match l.style {
        Style::Gpt if l.parts.len() > GPT_MAX_ENTRIES => return Err(PlanError::GptFull),
        Style::Mbr => {
            let primaries = l.parts.iter().filter(|p| !p.logical).count();
            let ext = usize::from(l.parts.iter().any(|p| p.logical));
            if primaries + ext > MBR_MAX_PRIMARY {
                return Err(PlanError::MbrPrimaryLimit);
            }
            if let Some((es, ee)) = l.extended_span() {
                // No primary may sit inside the extended partition's span.
                if l.parts.iter().any(|p| !p.logical && p.start < ee && p.end() > es) {
                    return Err(PlanError::BadLogical);
                }
            }
            if l.parts.iter().filter(|p| p.active).count() > 1 {
                return Err(PlanError::ActiveNeedsMbr);
            }
        }
        _ => {}
    }
    let mut letters: Vec<char> = l.parts.iter().filter_map(|p| p.letter).collect();
    letters.sort();
    if letters.windows(2).any(|w| w[0] == w[1]) {
        return Err(PlanError::LetterInUse(
            letters.windows(2).find(|w| w[0] == w[1]).unwrap()[0],
        ));
    }
    Ok(())
}

/// One change the user asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Op {
    Initialize {
        style: Style,
    },
    Create {
        start: u64,
        len: u64,
        fs: FsType,
        label: String,
        letter: Option<char>,
        logical: bool,
    },
    Delete {
        id: PartId,
    },
    Format {
        id: PartId,
        fs: FsType,
        label: String,
    },
    SetLabel {
        id: PartId,
        label: String,
    },
    SetLetter {
        id: PartId,
        letter: Option<char>,
    },
    /// Shrink or extend in place; the start stays put.
    Resize {
        id: PartId,
        new_len: u64,
    },
    /// Wipe one partition, or the whole disk with `id: None`.
    Wipe {
        id: Option<PartId>,
        method: WipeMethod,
    },
    SetHidden {
        id: PartId,
        hidden: bool,
    },
    SetActive {
        id: PartId,
    },
    SetType {
        id: PartId,
        ptype: PartType,
    },
    /// Move the partition's data to a new start; the size stays.
    Move {
        id: PartId,
        new_start: u64,
    },
    /// Turn a primary partition into a logical one, or back (MBR only;
    /// the data stays where it is).
    SetLogical {
        id: PartId,
        logical: bool,
    },
    /// Convert the partition table between MBR and GPT, keeping every
    /// partition and its data where it is.
    ConvertStyle {
        to: Style,
    },
    /// Put back a partition table entry for a lost partition the recovery
    /// scan found, at exactly its old place (which may be unaligned). Its
    /// data is left as it is.
    Restore {
        start: u64,
        len: u64,
        fs: FsType,
    },
}

impl Op {
    /// A short description for the pending queue.
    pub fn describe(&self) -> String {
        match self {
            Op::Initialize { style } => format!("Initialise the disk as {style:?}"),
            Op::Create { len, fs, logical, .. } => format!(
                "Create a {} {}{} partition",
                Bytes(*len),
                fs.name(),
                if *logical { " logical" } else { "" }
            ),
            Op::Delete { id } => format!("Delete partition {id}"),
            Op::Format { id, fs, .. } => format!("Format partition {id} as {}", fs.name()),
            Op::SetLabel { id, label } => format!("Label partition {id} \"{label}\""),
            Op::SetLetter { id, letter: Some(c) } => format!("Give partition {id} the letter {c}:"),
            Op::SetLetter { id, letter: None } => format!("Remove partition {id}'s drive letter"),
            Op::Resize { id, new_len } => format!("Resize partition {id} to {}", Bytes(*new_len)),
            Op::Wipe { id: Some(id), method } => format!("Wipe partition {id} ({method:?})"),
            Op::Wipe { id: None, method } => format!("Wipe the whole disk ({method:?})"),
            Op::SetHidden { id, hidden: true } => format!("Hide partition {id}"),
            Op::SetHidden { id, hidden: false } => format!("Unhide partition {id}"),
            Op::SetActive { id } => format!("Mark partition {id} active"),
            Op::SetType { id, .. } => format!("Change partition {id}'s type"),
            Op::Move { id, new_start } => format!("Move partition {id} to start at {}", Bytes(*new_start)),
            Op::SetLogical { id, logical: true } => format!("Make partition {id} logical"),
            Op::SetLogical { id, logical: false } => format!("Make partition {id} primary"),
            Op::ConvertStyle { to } => format!("Convert the disk to {to:?}"),
            Op::Restore { start, len, fs } => format!(
                "Restore a lost {} {} partition at {}",
                Bytes(*len),
                fs.name(),
                Bytes(*start)
            ),
        }
    }

    /// Whether the operation destroys the data in what it touches.
    pub fn destroys_data(&self) -> bool {
        matches!(
            self,
            Op::Initialize { .. } | Op::Delete { .. } | Op::Format { .. } | Op::Wipe { .. }
        )
    }
}

fn check_letter(l: &Layout, id: PartId, c: char) -> Result<(), PlanError> {
    if !('D'..='Z').contains(&c) {
        return Err(PlanError::BadLetter(c));
    }
    if l.letters_elsewhere.contains(&c) || l.parts.iter().any(|p| p.id != id && p.letter == Some(c)) {
        return Err(PlanError::LetterInUse(c));
    }
    Ok(())
}

fn check_label(fs: FsType, label: &str) -> Result<(), PlanError> {
    let max = fs.max_label();
    if label.chars().count() > max && !(label.is_empty() && max == 0) {
        return Err(PlanError::LabelTooLong { fs: fs.name(), max });
    }
    Ok(())
}

fn not_protected(p: &PlanPart) -> Result<(), PlanError> {
    match &p.protected {
        Some(r) => Err(PlanError::Protected(r.clone())),
        None => Ok(()),
    }
}

/// Applies `op` to a copy of `l`.
pub fn simulate(l: &Layout, op: &Op) -> Result<Layout, PlanError> {
    if let Some(r) = &l.protected {
        return Err(PlanError::Protected(r.clone()));
    }
    let mut n = l.clone();
    match op {
        Op::Initialize { style } => {
            if !l.parts.is_empty() {
                return Err(PlanError::DiskNotEmpty);
            }
            n.style = *style;
            if *style == Style::Mbr && l.size > mbr_limit(l) {
                // Allowed, but the planner never uses the space past 2 TiB.
            }
        }
        Op::Create {
            start,
            len,
            fs,
            label,
            letter,
            logical,
        } => {
            if l.style == Style::None {
                return Err(PlanError::NotInitialised);
            }
            if !is_aligned(*start, ALIGN) {
                return Err(PlanError::NotAligned { what: "the start" });
            }
            if !is_aligned(*len, ALIGN) {
                return Err(PlanError::NotAligned { what: "the size" });
            }
            if *len == 0 {
                return Err(PlanError::Empty);
            }
            if *logical && l.style != Style::Mbr {
                return Err(PlanError::BadLogical);
            }
            check_label(*fs, label)?;
            if let Some(c) = letter {
                check_letter(l, 0, *c)?;
            }
            let (first, last) = l.usable();
            // A logical partition's EBR goes in the MiB before it, which
            // must itself be usable space.
            let lowest = if *logical { first + ALIGN } else { first };
            if *start < lowest || start.saturating_add(*len) > last {
                if l.style == Style::Mbr && start.saturating_add(*len) > mbr_limit(l) {
                    return Err(PlanError::Mbr2TiB);
                }
                return Err(PlanError::OutOfRange {
                    start: Bytes(first),
                    end: Bytes(last),
                });
            }
            for p in &l.parts {
                let lo = if *logical {
                    start.saturating_sub(ALIGN)
                } else {
                    *start
                };
                let p_lo = if p.logical { p.start - ALIGN } else { p.start };
                if lo < p.end() && start + len > p_lo {
                    return Err(PlanError::Overlap { with: p.describe() });
                }
            }
            if l.style == Style::Gpt && l.parts.len() >= GPT_MAX_ENTRIES {
                return Err(PlanError::GptFull);
            }
            let id = n.next_id;
            n.next_id += 1;
            n.parts.push(PlanPart {
                id,
                start: *start,
                len: *len,
                ptype: PartType::data(l.style, *fs),
                uid: String::new(),
                name: if l.style == Style::Gpt {
                    "Basic data partition".into()
                } else {
                    String::new()
                },
                fs: *fs,
                label: label.clone(),
                letter: *letter,
                hidden: false,
                active: false,
                logical: *logical,
                used: Some(0),
                protected: None,
                fs_locked: None,
                orig: None,
            });
        }
        Op::Delete { id } => {
            not_protected(l.part(*id)?)?;
            n.parts.retain(|p| p.id != *id);
        }
        Op::Format { id, fs, label } => {
            let p = l.part(*id)?;
            not_protected(p)?;
            check_label(*fs, label)?;
            if *fs == FsType::Fat32 && p.len > 2 * TIB {
                return Err(PlanError::Fat32TooBig);
            }
            if matches!(fs, FsType::Raw | FsType::Other) {
                return Err(PlanError::CannotResize { fs: fs.name() });
            }
            let q = n.part_mut(*id)?;
            q.fs = *fs;
            q.label = label.clone();
            q.used = Some(0);
            q.fs_locked = None;
            if let PartType::Mbr(t) = &mut q.ptype
                && matches!(*t, 0x07 | 0x0C | 0x0B | 0x0E | 0x06)
            {
                *t = if *fs == FsType::Fat32 { 0x0C } else { 0x07 };
            }
        }
        Op::SetLabel { id, label } => {
            let p = l.part(*id)?;
            not_protected(p)?;
            if let Some(r) = &p.fs_locked {
                return Err(PlanError::Protected(r.clone()));
            }
            check_label(p.fs, label)?;
            n.part_mut(*id)?.label = label.clone();
        }
        Op::SetLetter { id, letter } => {
            not_protected(l.part(*id)?)?;
            if let Some(c) = letter {
                check_letter(l, *id, *c)?;
            }
            n.part_mut(*id)?.letter = *letter;
        }
        Op::Resize { id, new_len } => {
            let p = l.part(*id)?;
            not_protected(p)?;
            if let Some(r) = &p.fs_locked {
                return Err(PlanError::Protected(r.clone()));
            }
            if !matches!(p.fs, FsType::Ntfs | FsType::Raw) {
                return Err(PlanError::CannotResize { fs: p.fs.name() });
            }
            if !is_aligned(*new_len, ALIGN) {
                return Err(PlanError::NotAligned { what: "the size" });
            }
            let (min, max, limit) = l.resize_limits(*id)?;
            if *new_len > max {
                return Err(PlanError::TooBig {
                    max: Bytes(max),
                    limit,
                });
            }
            if *new_len < min {
                return Err(PlanError::TooSmall {
                    min: Bytes(min),
                    why: match p.used {
                        Some(u) => format!("{} is in use, plus room for the file system to work", Bytes(u)),
                        None => "Ferrodisk doesn't know how much of it is in use".into(),
                    },
                });
            }
            n.part_mut(*id)?.len = *new_len;
        }
        Op::Wipe { id: None, .. } => {
            if let Some(p) = l.parts.iter().find(|p| p.protected.is_some()) {
                return Err(PlanError::Protected(p.protected.clone().unwrap_or_default()));
            }
            n.parts.clear();
            n.style = Style::None;
        }
        Op::Wipe { id: Some(id), .. } => {
            not_protected(l.part(*id)?)?;
            let q = n.part_mut(*id)?;
            q.fs = FsType::Raw;
            q.label.clear();
            q.used = Some(0);
            q.fs_locked = None;
        }
        Op::SetHidden { id, hidden } => {
            not_protected(l.part(*id)?)?;
            n.part_mut(*id)?.hidden = *hidden;
        }
        Op::SetActive { id } => {
            not_protected(l.part(*id)?)?;
            if l.style != Style::Mbr {
                return Err(PlanError::ActiveNeedsMbr);
            }
            if l.part(*id)?.logical {
                return Err(PlanError::BadLogical);
            }
            for p in &mut n.parts {
                p.active = p.id == *id;
            }
        }
        Op::SetType { id, ptype } => {
            not_protected(l.part(*id)?)?;
            if !ptype.fits(l.style) {
                return Err(PlanError::WrongStyle {
                    wanted: if matches!(ptype, PartType::Gpt(_)) {
                        "GPT"
                    } else {
                        "MBR"
                    },
                    style: l.style,
                });
            }
            if let PartType::Mbr(t) = ptype
                && *t == PartType::MBR_EXTENDED
            {
                return Err(PlanError::BadLogical);
            }
            n.part_mut(*id)?.ptype = ptype.clone();
        }
        Op::Move { id, new_start } => {
            let p = l.part(*id)?;
            not_protected(p)?;
            if let Some(r) = &p.fs_locked {
                return Err(PlanError::Protected(r.clone()));
            }
            if *new_start == p.start {
                return Err(PlanError::NoChange);
            }
            if !is_aligned(*new_start, ALIGN) {
                return Err(PlanError::NotAligned { what: "the start" });
            }
            n.part_mut(*id)?.start = *new_start;
        }
        Op::SetLogical { id, logical } => {
            let p = l.part(*id)?;
            not_protected(p)?;
            if l.style != Style::Mbr {
                return Err(PlanError::BadLogical);
            }
            if p.logical == *logical {
                return Err(PlanError::NoChange);
            }
            if *logical && p.active {
                return Err(PlanError::ActiveLogical);
            }
            n.part_mut(*id)?.logical = *logical;
        }
        Op::ConvertStyle { to } => convert_style(l, &mut n, *to)?,
        Op::Restore { start, len, fs } => {
            if l.style == Style::None {
                return Err(PlanError::NotInitialised);
            }
            let sector = l.sector as u64;
            if !start.is_multiple_of(sector) || !len.is_multiple_of(sector) || *len == 0 {
                return Err(PlanError::NotAligned { what: "the start" });
            }
            let (first, last) = l.usable();
            let limit = if l.style == Style::Gpt {
                last.max(l.size - 33 * sector)
            } else {
                l.size
            };
            if *start < first.min(34 * sector) || start + len > limit {
                return Err(PlanError::OutOfRange {
                    start: Bytes(first),
                    end: Bytes(last),
                });
            }
            let id = n.next_id;
            n.next_id += 1;
            n.parts.push(PlanPart {
                id,
                start: *start,
                len: *len,
                ptype: PartType::data(l.style, *fs),
                uid: String::new(),
                name: if l.style == Style::Gpt {
                    "Basic data partition".into()
                } else {
                    String::new()
                },
                fs: *fs,
                label: String::new(),
                letter: None,
                hidden: false,
                active: false,
                logical: false,
                used: None,
                protected: None,
                fs_locked: None,
                // Accepted where it is, aligned or not.
                orig: Some((*start, *len)),
            });
        }
    }
    validate(&n)?;
    Ok(n)
}

/// What a partition's type becomes on the other style, if it has a
/// counterpart. `Ok(None)` means the partition is dropped (an empty
/// Microsoft reserved partition has no MBR counterpart and holds no data).
fn convert_type(p: &PlanPart, to: Style) -> Result<Option<PartType>, String> {
    let what = || p.describe();
    match (&p.ptype, to) {
        (PartType::Mbr(t), Style::Gpt) => match *t & !0x10 {
            0x07 | 0x0B | 0x0C | 0x0E | 0x06 | 0x04 | 0x01 => {
                Ok(Some(PartType::Gpt(PartType::GPT_BASIC_DATA.into())))
            }
            0x27 => Ok(Some(PartType::Gpt(PartType::GPT_RECOVERY.into()))),
            0xEF => Ok(Some(PartType::Gpt(PartType::GPT_ESP.into()))),
            _ => Err(format!(
                "{} has MBR type {t:#04x}, which has no GPT counterpart Ferrodisk knows.",
                what()
            )),
        },
        (PartType::Gpt(g), Style::Mbr) => match g.as_str() {
            PartType::GPT_BASIC_DATA => Ok(Some(PartType::data(Style::Mbr, p.fs))),
            PartType::GPT_RECOVERY => Ok(Some(PartType::Mbr(0x27))),
            PartType::GPT_ESP => Ok(Some(PartType::Mbr(0xEF))),
            PartType::GPT_MSR => Ok(None),
            _ => Err(format!(
                "{} has a GPT type with no MBR counterpart Ferrodisk knows.",
                what()
            )),
        },
        _ => Err(format!("{} already has a type for that style.", what())),
    }
}

fn convert_style(l: &Layout, n: &mut Layout, to: Style) -> Result<(), PlanError> {
    let bad = |s: String| Err(PlanError::CannotConvert(s));
    if l.style == Style::None || to == Style::None {
        return Err(PlanError::NotInitialised);
    }
    if l.style == to {
        return Err(PlanError::NoChange);
    }
    if let Some(p) = l.parts.iter().find(|p| p.protected.is_some()) {
        return Err(PlanError::Protected(p.protected.clone().unwrap_or_default()));
    }
    let ss = l.sector as u64;
    let mut parts = Vec::new();
    for p in &l.parts {
        let Some(t) = convert_type(p, to).map_err(PlanError::CannotConvert)? else {
            continue;
        };
        let mut q = p.clone();
        q.ptype = t;
        q.logical = false;
        q.active = false;
        q.uid = String::new();
        q.name = if to == Style::Gpt {
            "Basic data partition".into()
        } else {
            String::new()
        };
        if to == Style::Gpt && (q.start < 34 * ss || q.end() > l.size.saturating_sub(33 * ss)) {
            return bad(format!(
                "{} sits where the GPT table has to go (the first and last 17 KiB of the disk).",
                p.describe()
            ));
        }
        parts.push(q);
    }
    if to == Style::Mbr && parts.len() > MBR_MAX_PRIMARY {
        return bad(format!(
            "it has {} partitions and an MBR disk holds 4 primary ones. Ferrodisk doesn't turn extra partitions into logical ones during a conversion yet.",
            parts.len()
        ));
    }
    if to == Style::Mbr && parts.iter().any(|p| p.end() > mbr_limit(l)) {
        return Err(PlanError::Mbr2TiB);
    }
    n.style = to;
    n.parts = parts;
    Ok(())
}

/// The largest free gap on the layout, for "create in the biggest space".
pub fn largest_free(l: &Layout) -> Option<(u64, u64)> {
    let (first, last) = l.usable();
    let mut cursor = first;
    let mut best: Option<(u64, u64)> = None;
    let consider = |s: u64, e: u64, best: &mut Option<(u64, u64)>| {
        let s = align_up(s, ALIGN);
        let e = align_down(e, ALIGN);
        if e > s && best.is_none_or(|(_, bl)| e - s > bl) {
            *best = Some((s, e - s));
        }
    };
    for p in l.sorted() {
        let lo = if p.logical { p.start - ALIGN } else { p.start };
        consider(cursor, lo, &mut best);
        cursor = cursor.max(p.end());
    }
    consider(cursor, last, &mut best);
    best
}

#[allow(dead_code)]
const _GIB: u64 = GIB;
