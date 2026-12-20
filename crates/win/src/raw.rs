//! Raw disk handles (`\\.\PhysicalDriveN`).
//!
//! [`RawDisk::open_read`] gives a read-only handle. [`RawDisk::open_write`]
//! needs a [`WriteToken`] for the same device path, and even then its writes
//! can only be made through `ferrodisk_core::guard::SafeWriter`, because
//! [`BlockWrite`] needs a proof only the guard can make.

use crate::handle::Owned;
use crate::ioctl;
use crate::wide::to_wide;
use crate::{Result, WinError};
use ferrodisk_core::guard::WriteToken;
use ferrodisk_core::io::{BlockDevice, BlockWrite, IoError, WriteProof, check_range};
use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_WRITE_THROUGH, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FlushFileBuffers, OPEN_EXISTING, ReadFile, WriteFile,
};
use windows::Win32::System::IO::{OVERLAPPED, OVERLAPPED_0, OVERLAPPED_0_0};
use windows::Win32::System::Ioctl::{
    DISK_GEOMETRY_EX, GET_LENGTH_INFORMATION, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, IOCTL_DISK_GET_LENGTH_INFO,
    IOCTL_DISK_UPDATE_PROPERTIES, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery,
    STORAGE_ACCESS_ALIGNMENT_DESCRIPTOR, STORAGE_PROPERTY_QUERY, StorageAccessAlignmentProperty,
};
use windows::core::PCWSTR;

/// A whole-disk handle.
#[derive(Debug)]
pub struct RawDisk {
    h: Owned,
    path: String,
    len: u64,
    logical: u32,
    physical: u32,
    writable: bool,
}

pub(crate) fn open_handle(path: &str, write: bool) -> Result<Owned> {
    let wide = to_wide(path);
    let access = if write {
        GENERIC_READ.0 | GENERIC_WRITE.0
    } else {
        GENERIC_READ.0
    };
    let flags = if write {
        FILE_ATTRIBUTE_NORMAL | FILE_FLAG_WRITE_THROUGH
    } else {
        FILE_ATTRIBUTE_NORMAL
    };
    // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the
    // call; no security attributes or template handle are passed.
    let h = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            flags,
            None,
        )
    }
    .map_err(|e| WinError::from_win("CreateFileW", e))?;
    Ok(Owned::new(h))
}

/// Disk size and sector sizes for an open disk handle.
pub(crate) fn geometry(h: &Owned) -> Result<(u64, u32, u32)> {
    // IOCTL_DISK_GET_DRIVE_GEOMETRY_EX: fills DISK_GEOMETRY_EX with the disk
    // size in bytes and the logical sector size. Extra space is for the
    // variable-length partition/detection data that follows it.
    let mut out = vec![0u8; 256];
    ioctl::call(
        h.raw(),
        IOCTL_DISK_GET_DRIVE_GEOMETRY_EX,
        "IOCTL_DISK_GET_DRIVE_GEOMETRY_EX",
        &[],
        &mut out,
    )?;
    let g: DISK_GEOMETRY_EX = ioctl::read_struct(&out);
    let len = g.DiskSize as u64;
    let logical = g.Geometry.BytesPerSector;

    // IOCTL_STORAGE_QUERY_PROPERTY(StorageAccessAlignmentProperty): logical
    // and physical sector sizes. Some USB bridges don't answer; fall back to
    // the logical size then.
    let q = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageAccessAlignmentProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    let mut out = vec![0u8; std::mem::size_of::<STORAGE_ACCESS_ALIGNMENT_DESCRIPTOR>()];
    let physical = match ioctl::call(
        h.raw(),
        IOCTL_STORAGE_QUERY_PROPERTY,
        "IOCTL_STORAGE_QUERY_PROPERTY(alignment)",
        ioctl::bytes_of(&q),
        &mut out,
    ) {
        Ok(n) if n >= out.len() => {
            let a: STORAGE_ACCESS_ALIGNMENT_DESCRIPTOR = ioctl::read_struct(&out);
            a.BytesPerPhysicalSector.max(logical)
        }
        _ => logical,
    };
    Ok((len, logical, physical))
}

impl RawDisk {
    /// Opens a disk for reading.
    pub fn open_read(path: &str) -> Result<RawDisk> {
        let h = open_handle(path, false)?;
        let (len, logical, physical) = geometry(&h)?;
        Ok(RawDisk {
            h,
            path: path.to_string(),
            len,
            logical,
            physical,
            writable: false,
        })
    }

    /// Opens a disk for guarded writing. The token must be for this exact
    /// device path; the caller then wraps the disk in a `SafeWriter`.
    pub fn open_write(path: &str, token: &WriteToken) -> Result<RawDisk> {
        if token.identity().device_path != path {
            return Err(WinError::Other(format!(
                "write token is for {}, not {path}",
                token.identity().device_path
            )));
        }
        let h = open_handle(path, true)?;
        let (len, logical, physical) = geometry(&h)?;
        Ok(RawDisk {
            h,
            path: path.to_string(),
            len,
            logical,
            physical,
            writable: true,
        })
    }

    /// Opens a volume, or a shadow copy's device
    /// (`\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopyN`), for reading. Its
    /// size comes from IOCTL_DISK_GET_LENGTH_INFO, which volumes answer;
    /// `sector` is the sector size of the disk it lives on.
    pub fn open_volume_device(path: &str, sector: u32) -> Result<RawDisk> {
        let h = open_handle(path, false)?;
        let mut out = vec![0u8; std::mem::size_of::<GET_LENGTH_INFORMATION>()];
        // IOCTL_DISK_GET_LENGTH_INFO: no input; GET_LENGTH_INFORMATION out
        // with the length in bytes.
        ioctl::call(
            h.raw(),
            IOCTL_DISK_GET_LENGTH_INFO,
            "IOCTL_DISK_GET_LENGTH_INFO",
            &[],
            &mut out,
        )?;
        let info: GET_LENGTH_INFORMATION = ioctl::read_struct(&out);
        Ok(RawDisk {
            h,
            path: path.to_string(),
            len: info.Length as u64,
            logical: sector,
            physical: sector,
            writable: false,
        })
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    /// Treats the device as `len` bytes long (never longer than it says).
    pub(crate) fn limit_len(&mut self, len: u64) {
        self.len = self.len.min(len);
    }

    /// Tells Windows to re-read the partition table
    /// (IOCTL_DISK_UPDATE_PROPERTIES; no buffers).
    pub fn update_properties(&self) -> Result<()> {
        ioctl::call(
            self.h.raw(),
            IOCTL_DISK_UPDATE_PROPERTIES,
            "IOCTL_DISK_UPDATE_PROPERTIES",
            &[],
            &mut [],
        )?;
        Ok(())
    }

    pub(crate) fn handle(&self) -> &Owned {
        &self.h
    }

    fn overlapped(offset: u64) -> OVERLAPPED {
        OVERLAPPED {
            Anonymous: OVERLAPPED_0 {
                Anonymous: OVERLAPPED_0_0 {
                    Offset: offset as u32,
                    OffsetHigh: (offset >> 32) as u32,
                },
            },
            ..Default::default()
        }
    }

    /// Reads whole sectors at an aligned offset.
    fn read_aligned(&mut self, offset: u64, buf: &mut [u8]) -> std::result::Result<(), IoError> {
        let mut ov = Self::overlapped(offset);
        let mut done = 0u32;
        // SAFETY: `buf` is a live mutable slice whose length ReadFile gets
        // from the slice; the handle is synchronous, so `ov` (carrying only
        // the offset) and `done` only need to live for the call.
        unsafe { ReadFile(self.h.raw(), Some(buf), Some(&mut done), Some(&mut ov)) }
            .map_err(|e| IoError::os(format!("read {}", self.path), std::io::Error::other(e)))?;
        if done as usize != buf.len() {
            return Err(IoError::os(
                format!("read {}", self.path),
                std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "short read"),
            ));
        }
        Ok(())
    }
}

impl BlockDevice for RawDisk {
    fn len(&self) -> u64 {
        self.len
    }
    fn logical_sector_size(&self) -> u32 {
        self.logical
    }
    fn physical_sector_size(&self) -> u32 {
        self.physical
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> std::result::Result<(), IoError> {
        check_range(offset, buf.len() as u64, self.len)?;
        if buf.is_empty() {
            return Ok(());
        }
        let ss = self.logical as u64;
        let start = offset - offset % ss;
        let end = (offset + buf.len() as u64).div_ceil(ss) * ss;
        if start == offset && end == offset + buf.len() as u64 {
            return self.read_aligned(offset, buf);
        }
        // Disk handles need sector-aligned I/O: read the covering sectors.
        let mut tmp = vec![0u8; (end - start) as usize];
        self.read_aligned(start, &mut tmp)?;
        let skip = (offset - start) as usize;
        buf.copy_from_slice(&tmp[skip..skip + buf.len()]);
        Ok(())
    }
}

impl BlockWrite for RawDisk {
    fn write_at(&mut self, _proof: &WriteProof, offset: u64, buf: &[u8]) -> std::result::Result<(), IoError> {
        check_range(offset, buf.len() as u64, self.len)?;
        if !self.writable {
            return Err(IoError::os(
                format!("write {}", self.path),
                std::io::Error::new(std::io::ErrorKind::PermissionDenied, "opened read-only"),
            ));
        }
        let ss = self.logical as u64;
        if !offset.is_multiple_of(ss) || !(buf.len() as u64).is_multiple_of(ss) {
            return Err(IoError::Unaligned {
                offset,
                len: buf.len() as u64,
                sector: self.logical,
            });
        }
        let mut ov = Self::overlapped(offset);
        let mut done = 0u32;
        // SAFETY: `buf` is a live slice whose length WriteFile takes from the
        // slice; synchronous handle, so `ov` and `done` only need to outlive
        // the call.
        unsafe { WriteFile(self.h.raw(), Some(buf), Some(&mut done), Some(&mut ov)) }.map_err(|e| {
            IoError::os(
                format!("write {} at byte {offset} for {} bytes", self.path, buf.len()),
                io_error(e),
            )
        })?;
        if done as usize != buf.len() {
            return Err(IoError::os(
                format!("write {}", self.path),
                std::io::Error::new(std::io::ErrorKind::WriteZero, "short write"),
            ));
        }
        Ok(())
    }

    fn flush(&mut self, _proof: &WriteProof) -> std::result::Result<(), IoError> {
        // SAFETY: the handle is open and owned by `self`.
        unsafe { FlushFileBuffers(self.h.raw()) }
            .map_err(|e| IoError::os(format!("flush {}", self.path), std::io::Error::other(e)))
    }
}

/// Opens a volume (`\\?\Volume{...}` without the trailing backslash) for
/// queries only.
pub(crate) fn open_volume_read(path: &str) -> Result<Owned> {
    let wide = to_wide(path);
    // SAFETY: `wide` is NUL-terminated and outlives the call. Access 0 asks
    // for no read or write rights, which is enough for these IOCTLs and
    // doesn't need the volume to be unlocked.
    let h = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .map_err(|e| WinError::from_win("CreateFileW(volume)", e))?;
    Ok(Owned::new(h))
}

/// A Windows error as an `std::io::Error` with its Win32 code, so callers
/// can tell an access-denied write (`ErrorKind::PermissionDenied`) from
/// other failures.
fn io_error(e: windows::core::Error) -> std::io::Error {
    let hr = e.code().0 as u32;
    if hr & 0xFFFF_0000 == 0x8007_0000 {
        std::io::Error::from_raw_os_error((hr & 0xFFFF) as i32)
    } else {
        std::io::Error::other(e)
    }
}
