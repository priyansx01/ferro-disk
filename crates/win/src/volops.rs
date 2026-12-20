//! Windows' side of applying a plan: locking volumes, formatting, labels,
//! letters, and growing or shrinking NTFS through `FSCTL_*` calls.
//!
//! Only used with a write token for the disk, so the same guard that
//! decides about raw writes decides about these.

use crate::handle::Owned;
use crate::ioctl;
use crate::query::volume_extents;
use crate::raw::RawDisk;
use crate::volumes;
use crate::wide::to_wide;
use crate::{Result, WinError};
use ferrodisk_core::guard::WriteToken;
use ferrodisk_core::plan::{FsType, Layout, PlanPart};
use ferrodisk_fs::exec::{ExecError, Volumes};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, DeleteVolumeMountPointW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE,
    IOCTL_VOLUME_OFFLINE, IOCTL_VOLUME_ONLINE, OPEN_EXISTING, SetVolumeLabelW, SetVolumeMountPointW,
};
use windows::Win32::System::Ioctl::{
    FSCTL_DISMOUNT_VOLUME, FSCTL_EXTEND_VOLUME, FSCTL_LOCK_VOLUME, FSCTL_SHRINK_VOLUME,
    GET_LENGTH_INFORMATION, IOCTL_DISK_GET_LENGTH_INFO, SHRINK_VOLUME_INFORMATION, ShrinkCommit,
    ShrinkPrepare,
};
use windows::core::PCWSTR;

#[derive(Debug)]
pub struct WinVolumes {
    disk_path: String,
    disk_number: u32,
    sector: u32,
    /// Locked, dismounted volumes (handle and GUID path), released on the
    /// next rescan.
    held: Vec<(Owned, String)>,
}

fn e(err: WinError) -> ExecError {
    ExecError::Volume(err.to_string())
}

impl WinVolumes {
    /// For the disk the token is for.
    pub fn new(token: &WriteToken, disk_number: u32) -> WinVolumes {
        WinVolumes {
            disk_path: token.identity().device_path.clone(),
            disk_number,
            sector: token.identity().logical_sector,
            held: Vec::new(),
        }
    }

    /// The volume on this partition, waiting up to 20 s for Windows to
    /// notice it.
    fn find_volume(&self, part: &PlanPart, wait: bool) -> Result<Option<String>> {
        let start = Instant::now();
        loop {
            for v in volumes::list()? {
                if let Ok(ext) = volume_extents(&v.guid_path)
                    && let [x] = ext.as_slice()
                    && x.disk == self.disk_number
                    && x.offset == part.start
                {
                    return Ok(Some(v.guid_path));
                }
            }
            if !wait || start.elapsed() > Duration::from_secs(20) {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    fn volume(&self, part: &PlanPart) -> std::result::Result<String, ExecError> {
        self.find_volume(part, true).map_err(e)?.ok_or_else(|| {
            ExecError::Volume(format!("Windows didn't show a volume for partition {}.", part.id))
        })
    }

    fn lock_and_dismount(&mut self, part: &PlanPart, vol: &str) -> std::result::Result<(), ExecError> {
        let h = open_volume_rw(vol).map_err(e)?;
        // FSCTL_LOCK_VOLUME: exclusive access; fails if a program has files
        // open on the volume. No buffers.
        ioctl::call(h.raw(), FSCTL_LOCK_VOLUME, "FSCTL_LOCK_VOLUME", &[], &mut []).map_err(|err| {
            ExecError::Volume(format!(
                "Windows couldn't lock the volume on partition {} because a program is using it. Close the program and try again. ({err})",
                part.id
            ))
        })?;
        // FSCTL_DISMOUNT_VOLUME: flush and dismount; the lock stays until
        // the handle closes. No buffers.
        ioctl::call(
            h.raw(),
            FSCTL_DISMOUNT_VOLUME,
            "FSCTL_DISMOUNT_VOLUME",
            &[],
            &mut [],
        )
        .map_err(e)?;
        self.held.push((h, vol.to_string()));
        Ok(())
    }
}

fn open_volume_rw(guid: &str) -> Result<Owned> {
    let wide = to_wide(guid.trim_end_matches('\\'));
    // SAFETY: `wide` is NUL-terminated and outlives the call.
    let h = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .map_err(|err| WinError::from_win("CreateFileW(volume, read/write)", err))?;
    Ok(Owned::new(h))
}

fn powershell(script: &str) -> std::result::Result<(), ExecError> {
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output()
        .map_err(|err| ExecError::Volume(format!("couldn't run PowerShell: {err}")))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(ExecError::Volume(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ))
    }
}

impl Volumes for WinVolumes {
    fn take_offline(&mut self, part: &PlanPart) -> std::result::Result<(), ExecError> {
        let Some(vol) = self.find_volume(part, false).map_err(e)? else {
            return Ok(()); // no file system Windows mounted
        };
        self.lock_and_dismount(part, &vol)
    }

    fn retake_offline(&mut self, part: &PlanPart) -> std::result::Result<(), ExecError> {
        // Windows was still adding the volume back after the table write;
        // give it time to finish, then lock whatever is there now.
        std::thread::sleep(Duration::from_secs(2));
        match self.find_volume(part, true).map_err(e)? {
            Some(vol) => self.lock_and_dismount(part, &vol),
            None => Ok(()),
        }
    }

    fn rescan(&mut self) -> std::result::Result<(), ExecError> {
        // A volume unlocked before Windows reads the new table can have NTFS
        // mount on it again, and a volume Windows then removes can stay
        // mounted out of sight, blocking writes to its sectors. Holding the
        // lock through the re-read instead can leave the re-read waiting
        // for that handle for good. So each locked volume is taken offline
        // (nothing mounts on an offline volume), unlocked, and only then is
        // the table read again; volumes that are still there afterwards are
        // brought back online.
        let mut offlined = Vec::new();
        for (h, guid) in self.held.drain(..) {
            if ioctl::call(
                h.raw(),
                IOCTL_VOLUME_OFFLINE,
                "IOCTL_VOLUME_OFFLINE",
                &[],
                &mut [],
            )
            .is_ok()
            {
                offlined.push(guid);
            }
            drop(h); // unlocks
        }
        let d = RawDisk::open_read(&self.disk_path).map_err(e)?;
        d.update_properties().map_err(e)?;
        drop(d);
        std::thread::sleep(Duration::from_millis(500));
        for guid in offlined {
            // Gone when its partition was deleted or changed; nothing to do.
            if let Ok(h) = open_volume_rw(&guid) {
                let _ = ioctl::call(h.raw(), IOCTL_VOLUME_ONLINE, "IOCTL_VOLUME_ONLINE", &[], &mut []);
            }
        }
        Ok(())
    }

    fn format(&mut self, part: &PlanPart) -> std::result::Result<(), ExecError> {
        let vol = self.volume(part)?;
        let fs = match part.fs {
            FsType::Ntfs => "NTFS",
            FsType::Fat32 => "FAT32",
            FsType::ExFat => "exFAT",
            _ => return Ok(()),
        };
        let label = part.label.replace('\'', "''");
        powershell(&format!(
            "Format-Volume -Path '{vol}' -FileSystem {fs} -NewFileSystemLabel '{label}' -Force -Confirm:$false | Out-Null"
        ))
    }

    fn set_label(&mut self, part: &PlanPart) -> std::result::Result<(), ExecError> {
        let vol = self.volume(part)?;
        let root = to_wide(&vol);
        let label = to_wide(&part.label);
        // SAFETY: both strings are NUL-terminated and outlive the call.
        unsafe { SetVolumeLabelW(PCWSTR(root.as_ptr()), PCWSTR(label.as_ptr())) }
            .map_err(|err| e(WinError::from_win("SetVolumeLabelW", err)))
    }

    fn set_letter(&mut self, part: &PlanPart, old: Option<char>) -> std::result::Result<(), ExecError> {
        if let Some(c) = old {
            let mp = to_wide(format!("{c}:\\"));
            // SAFETY: NUL-terminated string that outlives the call.
            unsafe { DeleteVolumeMountPointW(PCWSTR(mp.as_ptr())) }
                .map_err(|err| e(WinError::from_win("DeleteVolumeMountPointW", err)))?;
        }
        if let Some(c) = part.letter {
            let vol = self.volume(part)?;
            let want = format!("{c}:\\");
            if volumes::describe(&vol)
                .mount_paths
                .iter()
                .any(|m| m.eq_ignore_ascii_case(&want))
            {
                return Ok(()); // already there
            }
            let mp = to_wide(format!("{c}:\\"));
            let v = to_wide(&vol);
            // SAFETY: NUL-terminated strings that outlive the call.
            unsafe { SetVolumeMountPointW(PCWSTR(mp.as_ptr()), PCWSTR(v.as_ptr())) }
                .map_err(|err| e(WinError::from_win("SetVolumeMountPointW", err)))?;
        }
        Ok(())
    }

    fn ensure_letters(&mut self, l: &Layout) -> std::result::Result<(), ExecError> {
        for part in l.parts.iter().filter(|p| p.letter.is_some()) {
            let c = part.letter.expect("filtered");
            let vol = self.volume(part)?;
            let info = volumes::describe(&vol);
            let want = format!("{c}:\\");
            if info.mount_paths.iter().any(|m| m.eq_ignore_ascii_case(&want)) {
                continue;
            }
            tracing::info!(letter = %c, volume = %vol, "letter lost after a table rewrite; assigning it again");
            self.set_letter(part, None)?;
        }
        Ok(())
    }

    fn shrink_fs(&mut self, part: &PlanPart, new_len: u64) -> std::result::Result<(), ExecError> {
        let vol = self.volume(part)?;
        let h = open_volume_rw(&vol).map_err(e)?;
        let sectors = (new_len / self.sector as u64) as i64;
        for kind in [ShrinkPrepare, ShrinkCommit] {
            let info = SHRINK_VOLUME_INFORMATION {
                ShrinkRequestType: kind,
                Flags: 0,
                NewNumberOfSectors: if kind == ShrinkPrepare { sectors } else { 0 },
            };
            // FSCTL_SHRINK_VOLUME: Prepare moves data out of the area being
            // cut off and reserves it; Commit makes the file system smaller.
            // Input is one SHRINK_VOLUME_INFORMATION; no output.
            ioctl::call(
                h.raw(),
                FSCTL_SHRINK_VOLUME,
                "FSCTL_SHRINK_VOLUME",
                ioctl::bytes_of(&info),
                &mut [],
            )
            .map_err(e)?;
        }
        Ok(())
    }

    fn extend_fs(&mut self, part: &PlanPart) -> std::result::Result<(), ExecError> {
        let vol = self.volume(part)?;
        let h = open_volume_rw(&vol).map_err(e)?;
        // IOCTL_DISK_GET_LENGTH_INFO on the volume: the partition's length.
        let mut out = vec![0u8; std::mem::size_of::<GET_LENGTH_INFORMATION>()];
        ioctl::call(
            h.raw(),
            IOCTL_DISK_GET_LENGTH_INFO,
            "IOCTL_DISK_GET_LENGTH_INFO",
            &[],
            &mut out,
        )
        .map_err(e)?;
        let len: GET_LENGTH_INFORMATION = ioctl::read_struct(&out);
        if (len.Length as u64) < part.len {
            return Err(ExecError::Volume(format!(
                "Windows still sees the old size of partition {} after the change.",
                part.id
            )));
        }
        let sectors: i64 = len.Length / self.sector as i64;
        // FSCTL_EXTEND_VOLUME: grow the file system to this many sectors.
        // Input is one i64; no output.
        ioctl::call(
            h.raw(),
            FSCTL_EXTEND_VOLUME,
            "FSCTL_EXTEND_VOLUME",
            ioctl::bytes_of(&sectors),
            &mut [],
        )
        .map_err(e)?;
        Ok(())
    }
}
