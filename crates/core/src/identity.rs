//! Who a disk is. The safety guard records this in every write token and
//! checks it again when the disk is opened for writing (FAILURE-MODES G2).

use crate::io::{BlockDevice, IoError};
use crate::units::MIB;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// What kind of storage sits behind a disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiskKind {
    /// RAM, used by the simulator and tests.
    Memory,
    /// A raw image in a regular file.
    ImageFile { path: PathBuf },
    /// A VHD/VHDX attached through the Virtual Disk API (bus type
    /// `BusTypeFileBackedVirtual`), with the file that backs it.
    Virtual { backing_file: PathBuf },
    /// A real disk.
    Physical,
}

/// Facts that make a disk unsafe to modify. Each one the guard sees set is a
/// refusal with a plain-language reason (FAILURE-MODES G8, L17).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskFlags {
    /// Holds the running Windows installation.
    pub system: bool,
    /// Holds the boot manager (ESP or active partition) the PC started from.
    pub boot: bool,
    /// A BitLocker volume on it is locked.
    pub bitlocker_locked: bool,
    /// Dynamic disk (LDM metadata).
    pub dynamic: bool,
    /// Part of a Storage Spaces pool, or a Storage Spaces virtual disk.
    pub storage_spaces: bool,
    /// Behind a RAID controller or Intel VMD.
    pub raid_or_vmd: bool,
    /// Connected through a USB bridge (not refused, but not a boot target).
    pub usb_bridge: bool,
    /// A volume on it holds a hibernation image.
    pub hibernated: bool,
    /// A volume on it was left in a Fast Startup state.
    pub fast_startup: bool,
    /// Windows reports the disk read-only.
    pub read_only: bool,
    /// Windows reports the disk offline.
    pub offline: bool,
}

/// Everything the guard pins about a disk when it issues a token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskIdentity {
    pub kind: DiskKind,
    /// The path the disk was opened by, such as `\\.\PhysicalDrive3`.
    pub device_path: String,
    pub model: String,
    pub serial: String,
    pub size_bytes: u64,
    pub logical_sector: u32,
    pub physical_sector: u32,
    /// BLAKE3 of the first and last MiB, which hold the partition tables.
    pub table_fingerprint: String,
    pub flags: DiskFlags,
}

impl DiskIdentity {
    /// Identity of an in-memory disk.
    pub fn memory(dev: &mut impl BlockDevice) -> Result<Self, IoError> {
        Ok(DiskIdentity {
            kind: DiskKind::Memory,
            device_path: "memory".into(),
            model: "Ferrodisk memory disk".into(),
            serial: String::new(),
            size_bytes: dev.len(),
            logical_sector: dev.logical_sector_size(),
            physical_sector: dev.physical_sector_size(),
            table_fingerprint: table_fingerprint(dev)?,
            flags: DiskFlags::default(),
        })
    }

    /// Identity of a raw image file.
    pub fn image_file(dev: &mut impl BlockDevice, path: PathBuf) -> Result<Self, IoError> {
        Ok(DiskIdentity {
            device_path: path.display().to_string(),
            kind: DiskKind::ImageFile { path },
            model: "Ferrodisk image file".into(),
            serial: String::new(),
            size_bytes: dev.len(),
            logical_sector: dev.logical_sector_size(),
            physical_sector: dev.physical_sector_size(),
            table_fingerprint: table_fingerprint(dev)?,
            flags: DiskFlags::default(),
        })
    }
}

/// Hashes the first and last MiB of a device (or all of it, if smaller).
/// Both GPT copies and the MBR live there, so any change to the partition
/// table changes the fingerprint.
pub fn table_fingerprint(dev: &mut impl BlockDevice) -> Result<String, IoError> {
    let len = dev.len();
    let mut hasher = blake3::Hasher::new();
    hasher.update(&len.to_le_bytes());
    let head = len.min(MIB);
    let mut buf = vec![0u8; head as usize];
    dev.read_at(0, &mut buf)?;
    hasher.update(&buf);
    if len > MIB {
        let tail = (len - MIB).min(MIB);
        let mut buf = vec![0u8; tail as usize];
        dev.read_at(len - tail, &mut buf)?;
        hasher.update(&buf);
    }
    Ok(hasher.finalize().to_hex().to_string())
}
