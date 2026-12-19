//! What a disk is: model, serial, bus, size, sector sizes, the file behind
//! a VHDX, and the flags the safety guard checks.

use crate::bus::Bus;
use crate::handle::Owned;
use crate::ioctl;
use crate::raw::{self, RawDisk};
use crate::wide::{from_wide, to_wide};
use crate::{Result, WinError};
use ferrodisk_core::identity::{DiskFlags, DiskIdentity, DiskKind, table_fingerprint};
use std::path::PathBuf;
use windows::Win32::Storage::FileSystem::{
    GetVolumeNameForVolumeMountPointW, GetVolumePathNameW, GetVolumePathNamesForVolumeNameW,
    IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
};
use windows::Win32::Storage::Vhd::{
    GET_STORAGE_DEPENDENCY_FLAG_DISK_HANDLE, GET_STORAGE_DEPENDENCY_FLAG_HOST_VOLUMES,
    GetStorageDependencyInformation, STORAGE_DEPENDENCY_INFO, STORAGE_DEPENDENCY_INFO_TYPE_2,
    STORAGE_DEPENDENCY_INFO_VERSION_2,
};
use windows::Win32::System::Ioctl::{
    DISK_ATTRIBUTE_OFFLINE, DISK_ATTRIBUTE_READ_ONLY, DISK_EXTENT, GET_DISK_ATTRIBUTES,
    IOCTL_DISK_GET_DISK_ATTRIBUTES, IOCTL_STORAGE_GET_DEVICE_NUMBER, IOCTL_STORAGE_QUERY_PROPERTY,
    PropertyStandardQuery, STORAGE_DEVICE_DESCRIPTOR, STORAGE_DEVICE_NUMBER, STORAGE_PROPERTY_QUERY,
    StorageDeviceProperty,
};
use windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows::core::PCWSTR;

/// Device facts from `STORAGE_DEVICE_DESCRIPTOR`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub vendor: String,
    pub product: String,
    pub serial: String,
    pub bus: Bus,
    pub removable: bool,
}

impl DeviceInfo {
    /// Model name as shown to the user and typed to confirm: vendor and
    /// product, trimmed and joined.
    pub fn model(&self) -> String {
        let v = self.vendor.trim();
        let p = self.product.trim();
        if v.is_empty() || p.starts_with(v) {
            p.to_string()
        } else {
            format!("{v} {p}")
        }
    }
}

fn ascii_at(buf: &[u8], off: u32) -> String {
    let off = off as usize;
    if off == 0 || off >= buf.len() {
        return String::new();
    }
    let end = buf[off..]
        .iter()
        .position(|&b| b == 0)
        .map_or(buf.len(), |p| off + p);
    String::from_utf8_lossy(&buf[off..end]).trim().to_string()
}

pub(crate) fn device_info(h: &Owned) -> Result<DeviceInfo> {
    // IOCTL_STORAGE_QUERY_PROPERTY(StorageDeviceProperty): returns
    // STORAGE_DEVICE_DESCRIPTOR followed by vendor, product and serial
    // strings at byte offsets inside the same buffer.
    let q = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    let mut out = vec![0u8; 4096];
    let n = ioctl::call(
        h.raw(),
        IOCTL_STORAGE_QUERY_PROPERTY,
        "IOCTL_STORAGE_QUERY_PROPERTY(device)",
        ioctl::bytes_of(&q),
        &mut out,
    )?;
    if n < std::mem::size_of::<STORAGE_DEVICE_DESCRIPTOR>() {
        return Err(WinError::Other("storage device descriptor too short".into()));
    }
    let d: STORAGE_DEVICE_DESCRIPTOR = ioctl::read_struct(&out);
    let buf = &out[..n
        .min(d.Size as usize)
        .max(std::mem::size_of::<STORAGE_DEVICE_DESCRIPTOR>())];
    Ok(DeviceInfo {
        vendor: ascii_at(buf, d.VendorIdOffset),
        product: ascii_at(buf, d.ProductIdOffset),
        serial: ascii_at(buf, d.SerialNumberOffset),
        bus: Bus::from_raw(d.BusType.0),
        removable: d.RemovableMedia,
    })
}

/// The `N` in `\\.\PhysicalDriveN` for an open disk or volume handle.
pub(crate) fn device_number(h: &Owned) -> Result<u32> {
    // IOCTL_STORAGE_GET_DEVICE_NUMBER: fills STORAGE_DEVICE_NUMBER.
    let mut out = vec![0u8; std::mem::size_of::<STORAGE_DEVICE_NUMBER>()];
    ioctl::call(
        h.raw(),
        IOCTL_STORAGE_GET_DEVICE_NUMBER,
        "IOCTL_STORAGE_GET_DEVICE_NUMBER",
        &[],
        &mut out,
    )?;
    let n: STORAGE_DEVICE_NUMBER = ioctl::read_struct(&out);
    Ok(n.DeviceNumber)
}

fn disk_attributes(h: &Owned) -> Result<u64> {
    // IOCTL_DISK_GET_DISK_ATTRIBUTES: fills GET_DISK_ATTRIBUTES; bit 0 is
    // offline, bit 1 read-only.
    let mut out = vec![0u8; std::mem::size_of::<GET_DISK_ATTRIBUTES>()];
    ioctl::call(
        h.raw(),
        IOCTL_DISK_GET_DISK_ATTRIBUTES,
        "IOCTL_DISK_GET_DISK_ATTRIBUTES",
        &[],
        &mut out,
    )?;
    let a: GET_DISK_ATTRIBUTES = ioctl::read_struct(&out);
    Ok(a.Attributes)
}

/// For an attached VHD/VHDX, the full path of the file behind it.
pub(crate) fn backing_file(h: &Owned) -> Result<Option<PathBuf>> {
    // GetStorageDependencyInformation with a disk handle: describes the
    // virtual disk file this disk is built on. Version 2 entries hold
    // pointers to strings stored later in the same buffer, so the buffer is
    // kept alive while they are read.
    let mut buf = vec![0u64; 1024]; // 8 KiB, 8-byte aligned
    let bytes = (buf.len() * 8) as u32;
    let info = buf.as_mut_ptr().cast::<STORAGE_DEPENDENCY_INFO>();
    // SAFETY: `info` points at the start of `buf`, which is large enough
    // and suitably aligned for the header; we only set its Version field.
    unsafe { (*info).Version = STORAGE_DEPENDENCY_INFO_VERSION_2 };
    let mut used = 0u32;
    // SAFETY: `info` covers `bytes` bytes of live memory; `used` is a valid
    // out-pointer.
    let rc = unsafe {
        GetStorageDependencyInformation(
            h.raw(),
            GET_STORAGE_DEPENDENCY_FLAG_DISK_HANDLE | GET_STORAGE_DEPENDENCY_FLAG_HOST_VOLUMES,
            bytes,
            info,
            Some(&mut used),
        )
    };
    if rc.is_err() {
        // Not a virtual disk (ERROR_INVALID_FUNCTION and similar).
        return Ok(None);
    }
    // SAFETY: the call succeeded, so the header is initialised.
    let count = unsafe { (*info).NumberEntries };
    if count == 0 {
        return Ok(None);
    }
    // SAFETY: the call succeeded, so the header behind `info` is initialised.
    let entries = unsafe { &(*info).Anonymous };
    // SAFETY: Version 2 was requested, so the union holds Version2Entries,
    // and at least one entry was written inside `buf`.
    let e: STORAGE_DEPENDENCY_INFO_TYPE_2 = unsafe { entries.Version2Entries[0] };
    let host = pwstr(e.HostVolumeName);
    let rel = pwstr(e.DependentVolumeRelativePath);
    drop(buf);
    if rel.is_empty() {
        return Ok(None);
    }
    let root = volume_mount_path(&host).unwrap_or(host);
    let rel = rel.trim_start_matches('\\');
    Ok(Some(PathBuf::from(root).join(rel)))
}

fn pwstr(p: windows::core::PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: the pointer came from a successful
    // GetStorageDependencyInformation call and points at a NUL-terminated
    // string inside the buffer, which the caller keeps alive.
    unsafe { p.to_string() }.unwrap_or_default()
}

/// First mount path (such as `C:\`) of a volume GUID path.
pub(crate) fn volume_mount_path(volume: &str) -> Option<String> {
    let wide = to_wide(volume);
    let mut out = vec![0u16; 1024];
    let mut len = 0u32;
    // SAFETY: `wide` is NUL-terminated and outlives the call; `out` is a
    // live buffer whose length is passed with it; `len` is an out-pointer.
    unsafe { GetVolumePathNamesForVolumeNameW(PCWSTR(wide.as_ptr()), Some(&mut out), &mut len) }.ok()?;
    let first = from_wide(&out);
    (!first.is_empty()).then_some(first)
}

/// Disk numbers holding the volume Windows runs from.
pub fn system_disk_numbers() -> Result<Vec<u32>> {
    volume_disk_numbers(&windows_volume()?)
}

/// Disk numbers a volume (given as `\\?\Volume{...}\`) lives on.
pub fn volume_disk_numbers(volume: &str) -> Result<Vec<u32>> {
    let mut v = Vec::new();
    for e in volume_extents(volume)? {
        if !v.contains(&e.disk) {
            v.push(e.disk);
        }
    }
    Ok(v)
}

/// One piece of a volume on a disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Extent {
    pub disk: u32,
    pub offset: u64,
    pub len: u64,
}

/// Where a volume (given as `\\?\Volume{...}\`) lives.
pub fn volume_extents(volume: &str) -> Result<Vec<Extent>> {
    let path = volume.trim_end_matches('\\');
    let h = raw::open_volume_read(path)?;
    // IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: VOLUME_DISK_EXTENTS with one
    // DISK_EXTENT per piece of the volume.
    let mut out = vec![0u8; 8 + 16 * 24 * 4];
    ioctl::call(
        h.raw(),
        IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
        "IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS",
        &[],
        &mut out,
    )?;
    let count = u32::from_le_bytes(out[0..4].try_into().expect("4")) as usize;
    let mut v = Vec::new();
    let ext = std::mem::size_of::<DISK_EXTENT>();
    for i in 0..count {
        let off = 8 + i * ext;
        if off + ext > out.len() {
            break;
        }
        let e: DISK_EXTENT = ioctl::read_struct(&out[off..]);
        v.push(Extent {
            disk: e.DiskNumber,
            offset: e.StartingOffset as u64,
            len: e.ExtentLength as u64,
        });
    }
    Ok(v)
}

/// The volume GUID path (`\\?\Volume{...}\`) of the running Windows.
pub fn windows_volume() -> Result<String> {
    let mut dir = vec![0u16; 512];
    // SAFETY: `dir` is a live buffer whose length is passed with it.
    let n = unsafe { GetSystemWindowsDirectoryW(Some(&mut dir)) } as usize;
    if n == 0 || n >= dir.len() {
        return Err(WinError::Other("GetSystemWindowsDirectoryW failed".into()));
    }
    let mut mount = vec![0u16; 512];
    // SAFETY: `dir` is NUL-terminated; `mount` is a live buffer.
    unsafe { GetVolumePathNameW(PCWSTR(dir.as_ptr()), &mut mount) }
        .map_err(|e| WinError::from_win("GetVolumePathNameW", e))?;
    let mut vol = vec![0u16; 64];
    // SAFETY: `mount` is NUL-terminated; `vol` is a live buffer.
    unsafe { GetVolumeNameForVolumeMountPointW(PCWSTR(mount.as_ptr()), &mut vol) }
        .map_err(|e| WinError::from_win("GetVolumeNameForVolumeMountPointW", e))?;
    Ok(from_wide(&vol))
}

/// The disk the firmware started Windows from: the disk holding the
/// partition named in `HKLM\SYSTEM\Setup\SystemPartition`.
pub fn boot_disk_number() -> Result<u32> {
    use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let key = to_wide("SYSTEM\\Setup");
    let val = to_wide("SystemPartition");
    let mut buf = vec![0u16; 260];
    let mut bytes = (buf.len() * 2) as u32;
    // SAFETY: key and value names are NUL-terminated; `buf` is a live
    // buffer of `bytes` bytes, and `bytes` is an in/out pointer.
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(key.as_ptr()),
            PCWSTR(val.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if rc != windows::Win32::Foundation::ERROR_SUCCESS {
        return Err(WinError::from_code("RegGetValueW(SystemPartition)", rc));
    }
    let dev = from_wide(&buf); // like \Device\HarddiskVolume1
    let h = raw::open_volume_read(&format!("\\\\?\\GLOBALROOT{dev}"))?;
    device_number(&h)
}

/// Everything about one disk, read just now.
#[derive(Debug, Clone)]
pub struct DiskReport {
    pub number: u32,
    pub info: DeviceInfo,
    pub identity: DiskIdentity,
}

/// Reads a disk's identity for the guard. A disk only counts as
/// [`DiskKind::Virtual`] when the bus is `BusTypeFileBackedVirtual` *and*
/// Windows names the file behind it (FAILURE-MODES P0-2).
pub fn identify(path: &str) -> Result<DiskReport> {
    let mut disk = RawDisk::open_read(path)?;
    let info = device_info(disk.handle())?;
    let number = device_number(disk.handle())?;
    let attrs = disk_attributes(disk.handle()).unwrap_or(0);
    let backing = if info.bus == Bus::FileBackedVirtual {
        backing_file(disk.handle())?
    } else {
        None
    };
    let kind = match backing {
        Some(f) => DiskKind::Virtual { backing_file: f },
        None => DiskKind::Physical,
    };
    let system = system_disk_numbers().map(|v| v.contains(&number)).unwrap_or(true);
    let flags = DiskFlags {
        system,
        storage_spaces: info.bus == Bus::Spaces,
        raid_or_vmd: info.bus == Bus::Raid,
        usb_bridge: info.bus == Bus::Usb,
        read_only: attrs & DISK_ATTRIBUTE_READ_ONLY != 0,
        offline: attrs & DISK_ATTRIBUTE_OFFLINE != 0,
        ..DiskFlags::default()
    };
    use ferrodisk_core::io::BlockDevice;
    let identity = DiskIdentity {
        kind,
        device_path: path.to_string(),
        model: info.model(),
        serial: info.serial.clone(),
        size_bytes: disk.len(),
        logical_sector: disk.logical_sector_size(),
        physical_sector: disk.physical_sector_size(),
        table_fingerprint: table_fingerprint(&mut disk)?,
        flags,
    };
    Ok(DiskReport {
        number,
        info,
        identity,
    })
}
