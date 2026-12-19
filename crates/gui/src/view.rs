//! What the window shows, worked out without any UI code so it can be
//! tested on any OS. `app.rs` only draws it.

use ferrodisk_core::model::{BitLocker, DiskInfo, Role, Segment, Snapshot, map_layout};
use ferrodisk_core::units::Bytes;

/// Narrowest a partition is drawn, as a share of the map's width.
pub const MIN_SEGMENT_SHARE: f32 = 0.035;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selection {
    None,
    Disk(usize),
    Partition { disk: usize, part: usize },
    Free { disk: usize, seg: usize },
}

/// One block of a disk map, positioned as shares (0..1) of the bar.
#[derive(Debug, Clone, PartialEq)]
pub struct MapBlock {
    pub segment: Segment,
    pub seg_index: usize,
    pub x: f32,
    pub w: f32,
    pub color: u32,
    /// Share of the block's width that is used space.
    pub used: Option<f32>,
    pub title: String,
    pub subtitle: String,
}

/// Colour for a file system (RGB).
pub fn fs_color(fs: &str, role: Role, bitlocker: BitLocker) -> u32 {
    if bitlocker != BitLocker::None {
        return 0xC98A1E;
    }
    match role {
        Role::Esp => return 0x7A5CC2,
        Role::Msr => return 0x5A5F6B,
        Role::Recovery => return 0xB0506A,
        Role::Managed => return 0x8C6D3F,
        _ => {}
    }
    match fs.split_whitespace().next().unwrap_or("") {
        "NTFS" => 0x2F6FD6,
        "FAT32" | "FAT16" | "FAT12" => 0x3C9A5F,
        "exFAT" => 0x2A9C9C,
        "ReFS" => 0x5C7FA8,
        _ => 0x6B7280,
    }
}

pub const FREE_COLOR: u32 = 0x3A3F4A;

/// The map blocks for one disk.
pub fn disk_map(d: &DiskInfo) -> Vec<MapBlock> {
    let segs = d.segments();
    let sizes: Vec<u64> = segs
        .iter()
        .map(|s| match s {
            Segment::Partition(i) => d.partitions[*i].len,
            Segment::Free { len, .. } => *len,
        })
        .collect();
    let layout = map_layout(&sizes, 1.0, MIN_SEGMENT_SHARE);
    segs.into_iter()
        .zip(layout)
        .enumerate()
        .map(|(seg_index, (segment, (x, w)))| match segment {
            Segment::Partition(i) => {
                let p = &d.partitions[i];
                let title = p.letter().unwrap_or_else(|| {
                    if p.label.is_empty() {
                        format!("#{}", p.number)
                    } else {
                        p.label.clone()
                    }
                });
                let used = match (p.used_bytes, p.fs_bytes) {
                    (Some(u), Some(t)) if t > 0 => Some((u as f64 / t as f64).clamp(0.0, 1.0) as f32),
                    _ => None,
                };
                MapBlock {
                    segment,
                    seg_index,
                    x,
                    w,
                    color: fs_color(&p.fs, p.role, p.bitlocker),
                    used,
                    title,
                    subtitle: format!("{} {}", Bytes(p.len), p.fs),
                }
            }
            Segment::Free { len, .. } => MapBlock {
                segment,
                seg_index,
                x,
                w,
                color: FREE_COLOR,
                used: None,
                title: crate::strings::UNALLOCATED.into(),
                subtitle: Bytes(len).to_string(),
            },
        })
        .collect()
}

/// Rows for the properties panel.
pub fn properties(s: &Snapshot, sel: Selection) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    let mut push = |k: &str, v: String| {
        if !v.is_empty() {
            rows.push((k.to_string(), v));
        }
    };
    match sel {
        Selection::None => {}
        Selection::Disk(i) => {
            let Some(d) = s.disks.get(i) else { return rows };
            push("Disk", d.number.to_string());
            push("Model", d.model.clone());
            push("Serial number", d.serial.clone());
            push("Connection", d.bus.clone());
            push("Size", format!("{} ({} bytes)", Bytes(d.size), d.size));
            push("Partition table", d.style.name().to_string());
            push(
                "Sector size",
                format!("{} logical, {} physical", d.logical_sector, d.physical_sector),
            );
            push("Partitions", d.partitions.len().to_string());
            push("Unallocated", Bytes(d.free_bytes()).to_string());
            push("Device path", d.path.clone());
            for n in &d.notes {
                push("Note", n.clone());
            }
        }
        Selection::Partition { disk, part } => {
            let Some(p) = s.disks.get(disk).and_then(|d| d.partitions.get(part)) else {
                return rows;
            };
            push("Partition", p.number.to_string());
            push("Type", p.type_name.clone());
            push("Type ID", p.type_id.clone());
            push("Name", p.name.clone());
            push("File system", p.fs.clone());
            push("Label", p.label.clone());
            push("Mounted at", p.mounts.join(", "));
            push("Start", format!("{} (byte {})", Bytes(p.start), p.start));
            push("Size", format!("{} ({} bytes)", Bytes(p.len), p.len));
            if let (Some(u), Some(t)) = (p.used_bytes, p.fs_bytes) {
                push("Used", format!("{} of {}", Bytes(u), Bytes(t)));
            }
            let mut flags = Vec::new();
            if p.active {
                flags.push("active");
            }
            if p.hidden {
                flags.push("hidden");
            }
            if p.logical {
                flags.push("logical");
            }
            if p.hibernated {
                flags.push("hibernated");
            }
            match p.bitlocker {
                BitLocker::Locked => flags.push("BitLocker locked"),
                BitLocker::Unlocked => flags.push("BitLocker unlocked"),
                BitLocker::None => {}
            }
            push("Flags", flags.join(", "));
        }
        Selection::Free { disk, seg } => {
            let Some(d) = s.disks.get(disk) else { return rows };
            if let Some(Segment::Free { start, len }) = d.segments().get(seg).copied() {
                push("Unallocated", Bytes(len).to_string());
                push("Start", format!("{} (byte {start})", Bytes(start)));
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrodisk_core::identity::DiskFlags;
    use ferrodisk_core::model::{PartInfo, TableStyle};

    const MIB: u64 = 1 << 20;

    fn snap() -> Snapshot {
        let p = |n, start, len, fs: &str, role| PartInfo {
            number: n,
            start,
            len,
            type_name: "Basic data".into(),
            type_id: String::new(),
            name: String::new(),
            uid: String::new(),
            fs: fs.into(),
            label: String::new(),
            mounts: if n == 3 { vec!["C:\\".into()] } else { vec![] },
            used_bytes: (n == 3).then_some(30_000 * MIB),
            fs_bytes: (n == 3).then_some(60_000 * MIB),
            role,
            hidden: false,
            active: false,
            logical: false,
            bitlocker: BitLocker::None,
            hibernated: false,
        };
        Snapshot {
            generation: 1,
            errors: vec![],
            disks: vec![DiskInfo {
                number: 0,
                path: r"\\.\PhysicalDrive0".into(),
                model: "Test SSD".into(),
                serial: "X".into(),
                bus: "NVMe".into(),
                removable: false,
                size: 100_000 * MIB,
                logical_sector: 512,
                physical_sector: 4096,
                style: TableStyle::Gpt,
                partitions: vec![
                    p(1, MIB, 100 * MIB, "FAT32", Role::Esp),
                    p(2, 101 * MIB, 16 * MIB, "Unformatted", Role::Msr),
                    p(3, 117 * MIB, 60_000 * MIB, "NTFS", Role::Windows),
                ],
                flags: DiskFlags::default(),
                notes: vec!["note".into()],
            }],
        }
    }

    #[test]
    fn map_blocks_cover_the_bar_and_stay_visible() {
        let s = snap();
        let blocks = disk_map(&s.disks[0]);
        assert_eq!(blocks.len(), 4); // three partitions and the free tail
        let total: f32 = blocks.iter().map(|b| b.w).sum();
        assert!((total - 1.0).abs() < 1e-4);
        assert!(blocks.iter().all(|b| b.w >= MIN_SEGMENT_SHARE - 1e-4));
        assert_eq!(blocks[2].title, "C:");
        assert!((blocks[2].used.unwrap() - 0.5).abs() < 1e-3);
        assert_eq!(blocks[3].title, crate::strings::UNALLOCATED);
        assert_eq!(blocks[0].color, fs_color("FAT32", Role::Esp, BitLocker::None));
    }

    #[test]
    fn properties_rows() {
        let s = snap();
        let rows = properties(&s, Selection::Disk(0));
        assert!(rows.iter().any(|(k, v)| k == "Model" && v == "Test SSD"));
        assert!(rows.iter().any(|(k, v)| k == "Note" && v == "note"));
        let rows = properties(&s, Selection::Partition { disk: 0, part: 2 });
        assert!(rows.iter().any(|(k, v)| k == "Mounted at" && v == "C:\\"));
        assert!(rows.iter().any(|(k, _)| k == "Used"));
        let rows = properties(&s, Selection::Free { disk: 0, seg: 3 });
        assert!(rows.iter().any(|(k, _)| k == "Unallocated"));
        assert!(properties(&s, Selection::Partition { disk: 5, part: 0 }).is_empty());
    }

    #[test]
    fn pending_counter_text() {
        assert_eq!(crate::strings::pending(0), "No pending changes");
        assert_eq!(crate::strings::pending(1), "1 pending change");
        assert_eq!(crate::strings::pending(3), "3 pending changes");
    }
}
