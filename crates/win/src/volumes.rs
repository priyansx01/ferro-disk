//! Volume enumeration: every `\\?\Volume{...}\`, where it is mounted, which
//! disks it lives on, its file system, label and space.

use crate::handle::Owned;
use crate::query::{volume_disk_numbers, volume_mount_path};
use crate::wide::{from_wide, to_wide};
use crate::{Result, WinError};
use windows::Win32::Storage::FileSystem::{
    DeleteVolumeMountPointW, FindFirstVolumeW, FindNextVolumeW, FindVolumeClose, GetDiskFreeSpaceExW,
    GetVolumeInformationW, GetVolumePathNamesForVolumeNameW, SetVolumeMountPointW,
};
use windows::core::PCWSTR;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeInfo {
    /// `\\?\Volume{...}\`
    pub guid_path: String,
    /// Drive letters and folder mount points, such as `C:\`.
    pub mount_paths: Vec<String>,
    pub disk_numbers: Vec<u32>,
    pub file_system: String,
    pub label: String,
    pub total_bytes: Option<u64>,
    pub free_bytes: Option<u64>,
}

struct FindHandle(windows::Win32::Foundation::HANDLE);
impl Drop for FindHandle {
    fn drop(&mut self) {
        // SAFETY: the handle came from FindFirstVolumeW and is closed once.
        let _ = unsafe { FindVolumeClose(self.0) };
    }
}

/// Every volume Windows knows about.
pub fn list() -> Result<Vec<VolumeInfo>> {
    let mut name = vec![0u16; 64];
    // SAFETY: `name` is a live buffer whose length the call takes from it.
    let h = unsafe { FindFirstVolumeW(&mut name) }.map_err(|e| WinError::from_win("FindFirstVolumeW", e))?;
    let h = FindHandle(h);
    let mut out = Vec::new();
    loop {
        let guid = from_wide(&name);
        out.push(describe(&guid));
        // SAFETY: `h.0` is a live find handle; `name` is a live buffer.
        if unsafe { FindNextVolumeW(h.0, &mut name) }.is_err() {
            break;
        }
    }
    Ok(out)
}

/// Facts about one volume; parts Windows can't answer are left empty.
pub fn describe(guid: &str) -> VolumeInfo {
    let wide = to_wide(guid);
    let mut paths = vec![0u16; 2048];
    let mut len = 0u32;
    // SAFETY: `wide` is NUL-terminated; `paths` is a live buffer with its
    // length; `len` is an out-pointer.
    let mount_paths =
        if unsafe { GetVolumePathNamesForVolumeNameW(PCWSTR(wide.as_ptr()), Some(&mut paths), &mut len) }
            .is_ok()
        {
            // A double-NUL-terminated list of strings.
            paths[..len as usize]
                .split(|&c| c == 0)
                .filter(|s| !s.is_empty())
                .map(String::from_utf16_lossy)
                .collect()
        } else {
            Vec::new()
        };
    let mut label = vec![0u16; 261];
    let mut fs = vec![0u16; 261];
    // SAFETY: `wide` is NUL-terminated and ends with a backslash as the call
    // requires; both output buffers are live with their lengths.
    let info_ok = unsafe {
        GetVolumeInformationW(
            PCWSTR(wide.as_ptr()),
            Some(&mut label),
            None,
            None,
            None,
            Some(&mut fs),
        )
    }
    .is_ok();
    let (mut total, mut free) = (0u64, 0u64);
    // SAFETY: `wide` is NUL-terminated; out-pointers are live locals.
    let space_ok =
        unsafe { GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), None, Some(&mut total), Some(&mut free)) }
            .is_ok();
    VolumeInfo {
        guid_path: guid.to_string(),
        mount_paths,
        disk_numbers: volume_disk_numbers(guid).unwrap_or_default(),
        file_system: if info_ok { from_wide(&fs) } else { String::new() },
        label: if info_ok { from_wide(&label) } else { String::new() },
        total_bytes: space_ok.then_some(total),
        free_bytes: space_ok.then_some(free),
    }
}

/// Mounts `volume` (a `\\?\Volume{...}\` path) at an empty folder.
pub fn mount_at(volume: &str, folder: &str) -> Result<()> {
    let mut f = folder.to_string();
    if !f.ends_with('\\') {
        f.push('\\');
    }
    let wf = to_wide(&f);
    let wv = to_wide(volume);
    // SAFETY: both strings are NUL-terminated and outlive the call.
    unsafe { SetVolumeMountPointW(PCWSTR(wf.as_ptr()), PCWSTR(wv.as_ptr())) }
        .map_err(|e| WinError::from_win("SetVolumeMountPointW", e))
}

/// Removes a folder mount point (the volume stays).
pub fn unmount_folder(folder: &str) -> Result<()> {
    let mut f = folder.to_string();
    if !f.ends_with('\\') {
        f.push('\\');
    }
    let wf = to_wide(&f);
    // SAFETY: `wf` is NUL-terminated and outlives the call.
    unsafe { DeleteVolumeMountPointW(PCWSTR(wf.as_ptr())) }
        .map_err(|e| WinError::from_win("DeleteVolumeMountPointW", e))
}

#[allow(dead_code)]
fn _keep(_: Owned) {
    let _ = volume_mount_path;
}
