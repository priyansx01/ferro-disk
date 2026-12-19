//! VHDX files through the Virtual Disk API (virtdisk.dll).
//!
//! Used by the test harness: create a VHDX, attach it, find the
//! `\\.\PhysicalDriveN` path Windows gave it, detach it. A disk is always
//! addressed by the path [`VirtualDisk::physical_path`] returns for the open
//! handle, never by a remembered number (FAILURE-MODES P0-1). A handle that
//! was attached without `permanent` detaches when dropped, even on panic
//! (P0-3).

use crate::handle::Owned;
use crate::wide::{from_wide, to_wide};
use crate::{Result, WinError};
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
use windows::Win32::Storage::Vhd::{
    ATTACH_VIRTUAL_DISK_FLAG_NO_DRIVE_LETTER, ATTACH_VIRTUAL_DISK_FLAG_PERMANENT_LIFETIME,
    ATTACH_VIRTUAL_DISK_PARAMETERS, ATTACH_VIRTUAL_DISK_VERSION_1, AttachVirtualDisk,
    CREATE_VIRTUAL_DISK_FLAG_NONE, CREATE_VIRTUAL_DISK_PARAMETERS, CREATE_VIRTUAL_DISK_VERSION_2,
    CreateVirtualDisk, DETACH_VIRTUAL_DISK_FLAG_NONE, DetachVirtualDisk, GetVirtualDiskPhysicalPath,
    OPEN_VIRTUAL_DISK_FLAG_NONE, OPEN_VIRTUAL_DISK_PARAMETERS, OPEN_VIRTUAL_DISK_VERSION_2, OpenVirtualDisk,
    VIRTUAL_DISK_ACCESS_NONE, VIRTUAL_STORAGE_TYPE, VIRTUAL_STORAGE_TYPE_DEVICE_VHDX,
    VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
};
use windows::core::PCWSTR;

fn vhdx_type() -> VIRTUAL_STORAGE_TYPE {
    VIRTUAL_STORAGE_TYPE {
        DeviceId: VIRTUAL_STORAGE_TYPE_DEVICE_VHDX,
        VendorId: VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
    }
}

/// An open VHDX file.
#[derive(Debug)]
pub struct VirtualDisk {
    h: Owned,
    path: PathBuf,
    attached: bool,
    permanent: bool,
}

/// Creates a dynamically expanding VHDX of `size` bytes with the given
/// logical and physical sector sizes (512/4096). Fails if the file exists.
pub fn create(path: &Path, size: u64, logical_sector: u32, physical_sector: u32) -> Result<()> {
    let wide = to_wide(path.as_os_str());
    let ty = vhdx_type();
    let mut params = CREATE_VIRTUAL_DISK_PARAMETERS {
        Version: CREATE_VIRTUAL_DISK_VERSION_2,
        ..Default::default()
    };
    params.Anonymous.Version2.MaximumSize = size;
    params.Anonymous.Version2.SectorSizeInBytes = logical_sector;
    params.Anonymous.Version2.PhysicalSectorSizeInBytes = physical_sector;
    let mut h = HANDLE::default();
    // SAFETY: CreateVirtualDisk reads `ty`, `wide` (NUL-terminated) and
    // `params` (Version 2 set, rest zeroed or filled) for the duration of the
    // call, and writes the new handle to `h`. Version 2 requires access NONE.
    let rc = unsafe {
        CreateVirtualDisk(
            &ty,
            PCWSTR(wide.as_ptr()),
            VIRTUAL_DISK_ACCESS_NONE,
            None,
            CREATE_VIRTUAL_DISK_FLAG_NONE,
            0,
            &params,
            None,
            &mut h,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(WinError::from_code("CreateVirtualDisk", rc));
    }
    drop(Owned::new(h));
    Ok(())
}

impl VirtualDisk {
    /// Opens an existing VHDX for attaching.
    pub fn open(path: &Path) -> Result<VirtualDisk> {
        let wide = to_wide(path.as_os_str());
        let ty = vhdx_type();
        let mut params = OPEN_VIRTUAL_DISK_PARAMETERS {
            Version: OPEN_VIRTUAL_DISK_VERSION_2,
            ..Default::default()
        };
        params.Anonymous.Version2.GetInfoOnly = false.into();
        params.Anonymous.Version2.ReadOnly = false.into();
        let mut h = HANDLE::default();
        // SAFETY: OpenVirtualDisk reads `ty`, `wide` and `params` during the
        // call and writes the handle to `h`. Version 2 requires access NONE.
        let rc = unsafe {
            OpenVirtualDisk(
                &ty,
                PCWSTR(wide.as_ptr()),
                VIRTUAL_DISK_ACCESS_NONE,
                OPEN_VIRTUAL_DISK_FLAG_NONE,
                Some(&params),
                &mut h,
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(WinError::from_code("OpenVirtualDisk", rc));
        }
        Ok(VirtualDisk {
            h: Owned::new(h),
            path: path.to_path_buf(),
            attached: false,
            permanent: false,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Attaches the disk without giving its volumes drive letters. With
    /// `permanent`, it stays attached after this handle closes (until
    /// [`VirtualDisk::detach`] or `xtask vhdx cleanup`).
    pub fn attach(&mut self, permanent: bool) -> Result<()> {
        let params = ATTACH_VIRTUAL_DISK_PARAMETERS {
            Version: ATTACH_VIRTUAL_DISK_VERSION_1,
            ..Default::default()
        };
        let mut flags = ATTACH_VIRTUAL_DISK_FLAG_NO_DRIVE_LETTER;
        if permanent {
            flags |= ATTACH_VIRTUAL_DISK_FLAG_PERMANENT_LIFETIME;
        }
        // SAFETY: the handle is an open virtual disk; `params` lives for the
        // call; no security descriptor or OVERLAPPED is passed.
        let rc = unsafe { AttachVirtualDisk(self.h.raw(), None, flags, 0, Some(&params), None) };
        if rc != ERROR_SUCCESS {
            return Err(WinError::from_code("AttachVirtualDisk", rc));
        }
        self.attached = true;
        self.permanent = permanent;
        tracing::info!(path = %self.path.display(), permanent, "VHDX attached");
        Ok(())
    }

    /// The `\\.\PhysicalDriveN` path of the attached disk, asked from this
    /// handle each time.
    pub fn physical_path(&self) -> Result<String> {
        let mut buf = vec![0u16; 260];
        let mut bytes = (buf.len() * 2) as u32;
        // SAFETY: `buf` is a live UTF-16 buffer of `bytes` bytes; `bytes` is
        // an in/out pointer.
        let rc = unsafe {
            GetVirtualDiskPhysicalPath(self.h.raw(), &mut bytes, windows::core::PWSTR(buf.as_mut_ptr()))
        };
        if rc != ERROR_SUCCESS {
            return Err(WinError::from_code("GetVirtualDiskPhysicalPath", rc));
        }
        Ok(from_wide(&buf))
    }

    /// Detaches the disk.
    pub fn detach(&mut self) -> Result<()> {
        // SAFETY: the handle is an open virtual disk.
        let rc = unsafe { DetachVirtualDisk(self.h.raw(), DETACH_VIRTUAL_DISK_FLAG_NONE, 0) };
        if rc != ERROR_SUCCESS {
            return Err(WinError::from_code("DetachVirtualDisk", rc));
        }
        self.attached = false;
        tracing::info!(path = %self.path.display(), "VHDX detached");
        Ok(())
    }

    pub fn is_attached(&self) -> bool {
        self.attached
    }
}

impl Drop for VirtualDisk {
    fn drop(&mut self) {
        if self.attached
            && !self.permanent
            && let Err(e) = self.detach()
        {
            tracing::warn!(path = %self.path.display(), error = %e, "detach on drop failed");
        }
    }
}
