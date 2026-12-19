//! The read-only disk model the app and the command line show.
//!
//! A [`Snapshot`] is everything read in one pass, with a generation number
//! that goes up each time the disks are read again. Plans remember the
//! generation they were made from and are rejected if it changed
//! (FAILURE-MODES L1).

use crate::identity::DiskFlags;
use crate::units::{MIB, align_down, align_up};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub generation: u64,
    pub disks: Vec<DiskInfo>,
    /// Disks that could not be read, with the reason.
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TableStyle {
    Gpt,
    Mbr,
    /// No partition table: an uninitialised disk.
    None,
    /// A table is there but is damaged; see the disk's notes.
    Damaged,
}

impl TableStyle {
    pub fn name(&self) -> &'static str {
        match self {
            TableStyle::Gpt => "GPT",
            TableStyle::Mbr => "MBR",
            TableStyle::None => "Not initialised",
            TableStyle::Damaged => "Damaged table",
        }
    }
}

/// What a partition is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    /// EFI system partition.
    Esp,
    /// Microsoft reserved partition.
    Msr,
    /// Windows recovery.
    Recovery,
    /// Holds the running Windows.
    Windows,
    /// Dynamic disk or Storage Spaces metadata/data.
    Managed,
    Data,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BitLocker {
    None,
    Unlocked,
    Locked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartInfo {
    pub number: u32,
    pub start: u64,
    pub len: u64,
    pub type_name: String,
    /// GPT type GUID or MBR type id as hex, for the properties panel.
    pub type_id: String,
    /// GPT partition name (empty for MBR).
    pub name: String,
    /// GPT unique partition GUID (empty for MBR).
    #[serde(default)]
    pub uid: String,
    /// File system as read from the boot sector, such as "NTFS".
    pub fs: String,
    pub label: String,
    /// Drive letters and folder mount points.
    pub mounts: Vec<String>,
    pub used_bytes: Option<u64>,
    pub fs_bytes: Option<u64>,
    pub role: Role,
    pub hidden: bool,
    pub active: bool,
    pub logical: bool,
    pub bitlocker: BitLocker,
    pub hibernated: bool,
}

impl PartInfo {
    pub fn end(&self) -> u64 {
        self.start + self.len
    }
    /// The first drive letter, such as `C:`.
    pub fn letter(&self) -> Option<String> {
        self.mounts
            .iter()
            .find(|m| m.len() <= 3 && m.as_bytes().get(1) == Some(&b':'))
            .map(|m| m[..2].to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiskInfo {
    pub number: u32,
    pub path: String,
    pub model: String,
    pub serial: String,
    pub bus: String,
    pub removable: bool,
    pub size: u64,
    pub logical_sector: u32,
    pub physical_sector: u32,
    pub style: TableStyle,
    pub partitions: Vec<PartInfo>,
    pub flags: DiskFlags,
    /// Plain-language notes, such as why the disk can't be changed.
    pub notes: Vec<String>,
}

/// A piece of the disk map: a partition or a gap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Segment {
    Partition(usize),
    Free { start: u64, len: u64 },
}

impl DiskInfo {
    /// Partitions and the usable free gaps between them, in disk order.
    /// Gaps smaller than 1 MiB after alignment are left out, because
    /// nothing can be created in them.
    pub fn segments(&self) -> Vec<Segment> {
        let mut idx: Vec<usize> = (0..self.partitions.len()).collect();
        idx.sort_by_key(|&i| self.partitions[i].start);
        let (first, last) = self.usable_range();
        let mut out = Vec::new();
        let mut cursor = first;
        for i in idx {
            let p = &self.partitions[i];
            push_gap(&mut out, cursor, p.start);
            out.push(Segment::Partition(i));
            cursor = cursor.max(p.end());
        }
        push_gap(&mut out, cursor, last);
        out
    }

    /// Byte range a partition may occupy: after the first MiB, and before
    /// the GPT backup area at the end.
    pub fn usable_range(&self) -> (u64, u64) {
        let end = match self.style {
            TableStyle::Gpt => self.size.saturating_sub(33 * self.logical_sector as u64),
            _ => self.size,
        };
        (MIB.min(self.size), end)
    }

    pub fn free_bytes(&self) -> u64 {
        self.segments()
            .iter()
            .map(|s| match s {
                Segment::Free { len, .. } => *len,
                Segment::Partition(_) => 0,
            })
            .sum()
    }
}

fn push_gap(out: &mut Vec<Segment>, from: u64, to: u64) {
    let s = align_up(from, MIB);
    let e = align_down(to, MIB);
    if e > s && e - s >= MIB {
        out.push(Segment::Free { start: s, len: e - s });
    }
}

/// Lays out `sizes` across `total` pixels in proportion, but no segment
/// narrower than `min` (so a 16 MiB partition next to 2 TB still shows).
/// Returns each segment's (x, width). Widths add up to `total`.
pub fn map_layout(sizes: &[u64], total: f32, min: f32) -> Vec<(f32, f32)> {
    let n = sizes.len();
    if n == 0 {
        return Vec::new();
    }
    if min * n as f32 >= total {
        let w = total / n as f32;
        return (0..n).map(|i| (i as f32 * w, w)).collect();
    }
    let mut fixed = vec![false; n];
    let mut widths = vec![0f32; n];
    loop {
        let free_px = total - min * fixed.iter().filter(|f| **f).count() as f32;
        let free_bytes: f64 = sizes
            .iter()
            .zip(&fixed)
            .filter(|(_, f)| !**f)
            .map(|(s, _)| (*s).max(1) as f64)
            .sum();
        let mut changed = false;
        for i in 0..n {
            if fixed[i] {
                widths[i] = min;
                continue;
            }
            let w = (sizes[i].max(1) as f64 / free_bytes * free_px as f64) as f32;
            if w < min {
                fixed[i] = true;
                changed = true;
            }
            widths[i] = w;
        }
        if !changed {
            break;
        }
    }
    let mut x = 0f32;
    widths
        .into_iter()
        .map(|w| {
            let r = (x, w);
            x += w;
            r
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn part(n: u32, start: u64, len: u64) -> PartInfo {
        PartInfo {
            number: n,
            start,
            len,
            type_name: "Basic data".into(),
            type_id: String::new(),
            name: String::new(),
            uid: String::new(),
            fs: "NTFS".into(),
            label: String::new(),
            mounts: vec![],
            used_bytes: None,
            fs_bytes: None,
            role: Role::Data,
            hidden: false,
            active: false,
            logical: false,
            bitlocker: BitLocker::None,
            hibernated: false,
        }
    }

    fn disk(parts: Vec<PartInfo>) -> DiskInfo {
        DiskInfo {
            number: 1,
            path: String::new(),
            model: String::new(),
            serial: String::new(),
            bus: String::new(),
            removable: false,
            size: 100 * MIB,
            logical_sector: 512,
            physical_sector: 4096,
            style: TableStyle::Gpt,
            partitions: parts,
            flags: DiskFlags::default(),
            notes: vec![],
        }
    }

    #[test]
    fn segments_include_aligned_gaps() {
        let d = disk(vec![part(2, 50 * MIB, 10 * MIB), part(1, MIB, 20 * MIB)]);
        let s = d.segments();
        assert_eq!(
            s,
            vec![
                Segment::Partition(1),
                Segment::Free {
                    start: 21 * MIB,
                    len: 29 * MIB
                },
                Segment::Partition(0),
                // Up to the last whole MiB before the GPT backup.
                Segment::Free {
                    start: 60 * MIB,
                    len: 39 * MIB
                },
            ]
        );
        assert_eq!(d.free_bytes(), 68 * MIB);
        let tiny = disk(vec![part(1, MIB, MIB * 99 - 512 * 40)]);
        assert!(tiny.segments().iter().all(|s| matches!(s, Segment::Partition(_))));
    }

    #[test]
    fn disk_map_min_width_and_order() {
        let l = map_layout(&[16 * MIB, 2_000_000 * MIB, 500 * MIB], 1000.0, 24.0);
        assert!(l.iter().all(|(_, w)| *w >= 24.0 - 1e-3));
        assert!((l.iter().map(|(_, w)| w).sum::<f32>() - 1000.0).abs() < 0.01);
        assert!(l[1].1 > 900.0);
        assert!(l[0].0 < l[1].0 && l[1].0 < l[2].0);
        // Too many segments for the minimum: equal widths.
        let l = map_layout(&[1; 50], 1000.0, 24.0);
        assert!(l.iter().all(|(_, w)| (*w - 20.0).abs() < 1e-3));
        assert!(map_layout(&[], 100.0, 10.0).is_empty());
    }

    proptest! {
        #[test]
        fn map_layout_properties(sizes in prop::collection::vec(0u64..1u64 << 44, 1..20), total in 200f32..3000f32) {
            let min = 12.0;
            let l = map_layout(&sizes, total, min);
            prop_assert_eq!(l.len(), sizes.len());
            let sum: f32 = l.iter().map(|(_, w)| w).sum();
            prop_assert!((sum - total).abs() < total * 1e-4);
            let feasible = min * sizes.len() as f32 <= total;
            for (i, (x, w)) in l.iter().enumerate() {
                if feasible { prop_assert!(*w >= min - 1e-3); }
                if i > 0 { prop_assert!(*x >= l[i - 1].0); }
            }
        }
    }
}
