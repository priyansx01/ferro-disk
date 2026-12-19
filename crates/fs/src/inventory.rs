//! Builds the read-only [`DiskInfo`] for one disk from its raw bytes and
//! what the operating system says about it. Platform-free, so the rules
//! (what counts as dynamic, locked, hibernated, the system disk) are tested
//! on fixture images.

use crate::boot::{FsKind, probe_device};
use ferrodisk_core::identity::DiskFlags;
use ferrodisk_core::io::BlockDevice;
use ferrodisk_core::model::{BitLocker, DiskInfo, PartInfo, Role, TableStyle};
use ferrodisk_core::text;
use ferrodisk_pt::gpt::attr;
use ferrodisk_pt::guid::types;
use ferrodisk_pt::mbr;
use ferrodisk_pt::{PartitionKind, PartitionTable, TableError, read_table};

/// What the OS reports about the disk.
#[derive(Debug, Clone, Default)]
pub struct OsDisk {
    pub number: u32,
    pub path: String,
    pub model: String,
    pub serial: String,
    pub bus: String,
    pub removable: bool,
    /// Flags only the OS can know: bus-based (Storage Spaces, RAID, USB),
    /// read-only, offline.
    pub flags: DiskFlags,
    /// The firmware started this PC from this disk.
    pub boot: bool,
    pub volumes: Vec<OsVolume>,
}

/// What the OS reports about one volume on the disk.
#[derive(Debug, Clone, Default)]
pub struct OsVolume {
    /// Byte offset of the volume on this disk; matches a partition start.
    pub offset: u64,
    pub mounts: Vec<String>,
    /// File system as Windows reports it; empty when Windows can't read the
    /// volume (for example, BitLocker locked).
    pub fs: String,
    pub label: String,
    pub total: Option<u64>,
    pub free: Option<u64>,
    /// Holds the Windows folder of the running system.
    pub windows: bool,
    /// Holds a hibernation or Fast Startup image (`hiberfil.sys` with an
    /// active header).
    pub hibernated: bool,
}

/// Reads the table and boot sectors of `dev` and merges in `os`.
pub fn describe(dev: &mut impl BlockDevice, os: &OsDisk) -> DiskInfo {
    let mut info = DiskInfo {
        number: os.number,
        path: os.path.clone(),
        model: os.model.clone(),
        serial: os.serial.clone(),
        bus: os.bus.clone(),
        removable: os.removable,
        size: dev.len(),
        logical_sector: dev.logical_sector_size(),
        physical_sector: dev.physical_sector_size(),
        style: TableStyle::None,
        partitions: Vec::new(),
        flags: os.flags.clone(),
        notes: Vec::new(),
    };
    info.flags.boot |= os.boot;
    let table = match read_table(dev) {
        Ok(t) => t,
        Err(e) => {
            info.style = TableStyle::Damaged;
            info.notes.push(text::note_damaged_table(&short(&e)));
            // A damaged table is never written to.
            info.flags.read_only = true;
            add_notes(&mut info);
            return info;
        }
    };
    match &table {
        PartitionTable::Gpt(r) => {
            info.style = TableStyle::Gpt;
            if let Some(p) = &r.primary {
                info.notes
                    .push(text::note_table_repaired_from_backup(&p.to_string()));
            }
        }
        PartitionTable::Mbr(_) => info.style = TableStyle::Mbr,
        PartitionTable::None => {
            info.style = TableStyle::None;
            info.notes.push(text::NOTE_NOT_INITIALISED.into());
        }
    }
    for p in table.partitions() {
        let boot = probe_device(dev, p.start).ok();
        let fs_kind = boot.as_ref().map_or(FsKind::Unknown, |b| b.kind);
        let vol = os.volumes.iter().find(|v| v.offset == p.start);
        let uid = match &p.kind {
            PartitionKind::Gpt { unique_guid, .. } => unique_guid.to_string(),
            PartitionKind::Mbr { .. } => String::new(),
        };
        let (type_id, name, role, hidden, active, logical) = match &p.kind {
            PartitionKind::Gpt {
                type_guid,
                name,
                attributes,
                ..
            } => {
                let role = match *type_guid {
                    types::EFI_SYSTEM => Role::Esp,
                    types::MICROSOFT_RESERVED => Role::Msr,
                    types::WINDOWS_RECOVERY => Role::Recovery,
                    types::LDM_DATA | types::LDM_METADATA | types::STORAGE_SPACES => Role::Managed,
                    types::BASIC_DATA => Role::Data,
                    _ => Role::Other,
                };
                if matches!(*type_guid, types::LDM_DATA | types::LDM_METADATA) {
                    info.flags.dynamic = true;
                }
                if *type_guid == types::STORAGE_SPACES {
                    info.flags.storage_spaces = true;
                }
                (
                    type_guid.to_string(),
                    name.clone(),
                    role,
                    attributes & attr::MS_HIDDEN != 0,
                    false,
                    false,
                )
            }
            PartitionKind::Mbr {
                type_id,
                bootable,
                logical,
            } => {
                let role = match *type_id {
                    mbr::TYPE_EFI_SYSTEM => Role::Esp,
                    mbr::TYPE_WINRE => Role::Recovery,
                    mbr::TYPE_LDM => Role::Managed,
                    _ => Role::Data,
                };
                if *type_id == mbr::TYPE_LDM {
                    info.flags.dynamic = true;
                }
                let hidden = matches!(*type_id, 0x11 | 0x14 | 0x16 | 0x17 | 0x1B | 0x1C | 0x1E);
                (
                    format!("{type_id:#04x}"),
                    String::new(),
                    role,
                    hidden,
                    *bootable,
                    *logical,
                )
            }
        };
        let windows = vol.is_some_and(|v| v.windows);
        let role = if windows { Role::Windows } else { role };
        let bitlocker = if fs_kind == FsKind::BitLocker {
            // Windows names the file system of an unlocked BitLocker volume;
            // a locked one has none, or isn't listed at all.
            match vol {
                Some(v) if !v.fs.is_empty() && !v.fs.eq_ignore_ascii_case("RAW") => BitLocker::Unlocked,
                _ => BitLocker::Locked,
            }
        } else {
            BitLocker::None
        };
        let hibernated = vol.is_some_and(|v| v.hibernated);
        // Windows' own name for a mounted file system wins; the boot
        // sector is used for everything Windows doesn't mount.
        let fs = match (fs_kind, vol) {
            (FsKind::BitLocker, Some(v)) if !v.fs.is_empty() => format!("{} (BitLocker)", v.fs),
            (_, Some(v)) if !v.fs.is_empty() && !v.fs.eq_ignore_ascii_case("RAW") => v.fs.clone(),
            (k, _) => k.name().to_string(),
        };
        let label = vol
            .map(|v| v.label.clone())
            .filter(|l| !l.is_empty())
            .or_else(|| boot.as_ref().and_then(|b| b.label.clone()))
            .unwrap_or_default();
        let used = vol.and_then(|v| Some(v.total? - v.free?));
        info.partitions.push(PartInfo {
            number: p.number,
            start: p.start,
            len: p.len,
            type_name: p.type_name().to_string(),
            type_id,
            name,
            uid,
            fs,
            label,
            mounts: vol.map(|v| v.mounts.clone()).unwrap_or_default(),
            used_bytes: used,
            fs_bytes: vol.and_then(|v| v.total).or(boot.and_then(|b| b.size_bytes)),
            role,
            hidden,
            active,
            logical,
            bitlocker,
            hibernated,
        });
        if windows {
            info.flags.system = true;
        }
        if bitlocker == BitLocker::Locked {
            info.flags.bitlocker_locked = true;
        }
        if hibernated {
            info.flags.hibernated = true;
        }
    }
    add_notes(&mut info);
    info
}

fn short(e: &TableError) -> String {
    let s = e.to_string();
    s.chars().take(160).collect()
}

fn add_notes(info: &mut DiskInfo) {
    let f = info.flags.clone();
    let mut notes = Vec::new();
    if f.system {
        notes.push(text::NOTE_SYSTEM_DISK.to_string());
    }
    if f.boot {
        notes.push(text::NOTE_BOOT_DISK.to_string());
    }
    if f.dynamic {
        notes.push(text::NOTE_DYNAMIC.to_string());
    }
    if f.storage_spaces {
        notes.push(text::NOTE_STORAGE_SPACES.to_string());
    }
    if f.raid_or_vmd {
        notes.push(text::NOTE_RAID.to_string());
    }
    if f.usb_bridge {
        notes.push(text::NOTE_USB_BRIDGE.to_string());
    }
    if f.read_only && info.style != TableStyle::Damaged {
        notes.push(text::NOTE_READ_ONLY.to_string());
    }
    if f.offline {
        notes.push(text::NOTE_OFFLINE.to_string());
    }
    for p in &info.partitions {
        let what = describe_part(p);
        if p.bitlocker == BitLocker::Locked {
            notes.push(text::note_bitlocker_locked(&what));
        }
        if p.hibernated {
            notes.push(text::note_hibernated(&what));
        }
    }
    notes.append(&mut info.notes);
    info.notes = notes;
}

fn describe_part(p: &PartInfo) -> String {
    match p.letter() {
        Some(l) => format!("Volume {l}"),
        None => format!("Partition {}", p.number),
    }
}
