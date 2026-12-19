//! Reads every disk, read-only, into a [`Snapshot`].
//!
//! Each disk is read on its own thread with a time limit, so one dead or
//! slow disk shows up as an error line instead of freezing the list
//! (FAILURE-MODES P1-2). Nothing here opens a disk for writing.

use crate::query::{self, volume_extents};
use crate::raw::RawDisk;
use crate::volumes::{self, VolumeInfo};
use ferrodisk_core::model::Snapshot;
use ferrodisk_core::timebox;
use ferrodisk_fs::inventory::{OsDisk, OsVolume, describe};
use std::time::Duration;

/// Reads one disk: `None` if there is no such disk, else the disk or why
/// it couldn't be read.
type DiskJob = Box<dyn FnOnce() -> Option<Result<ferrodisk_core::model::DiskInfo, String>> + Send>;

/// Highest `\\.\PhysicalDriveN` number probed.
pub const MAX_DISKS: u32 = 64;
/// How long one full read of all disks may take.
pub const READ_LIMIT: Duration = Duration::from_secs(15);

/// Whether a volume holds an active hibernation or Fast Startup image.
/// Only volumes with a mount path can be checked; the running Windows
/// volume is skipped (its own `hiberfil.sys` is in use and expected).
fn hibernated(v: &VolumeInfo, windows_volume: &str) -> bool {
    if v.guid_path.eq_ignore_ascii_case(windows_volume) {
        return false;
    }
    let Some(root) = v.mount_paths.first() else {
        return false;
    };
    let path = std::path::Path::new(root).join("hiberfil.sys");
    match std::fs::File::open(&path) {
        Ok(mut f) => {
            use std::io::Read;
            let mut sig = [0u8; 4];
            match f.read_exact(&mut sig) {
                // Active images start with "HIBR" or "WAKE" (any case);
                // after a clean resume the header is zeroed.
                Ok(()) => {
                    sig.make_ascii_uppercase();
                    matches!(&sig, b"HIBR" | b"WAKE" | b"RSTR")
                }
                Err(_) => true,
            }
        }
        // Exists but can't be opened: assume the worst.
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

/// Reads every disk. `generation` is stored in the snapshot.
pub fn snapshot(generation: u64) -> Snapshot {
    let windows_volume = query::windows_volume().unwrap_or_default();
    let boot_disk = query::boot_disk_number().ok();
    let vols: Vec<(VolumeInfo, Vec<query::Extent>)> = volumes::list()
        .unwrap_or_default()
        .into_iter()
        .map(|v| {
            let e = volume_extents(&v.guid_path).unwrap_or_default();
            (v, e)
        })
        .collect();

    let mut jobs: Vec<DiskJob> = Vec::new();
    for n in 0..MAX_DISKS {
        let path = format!(r"\\.\PhysicalDrive{n}");
        let vol_facts: Vec<OsVolume> = vols
            .iter()
            .filter_map(|(v, ext)| {
                // Volumes spanning several disks (dynamic, Storage Spaces)
                // aren't matched to a partition.
                let [e] = ext.as_slice() else { return None };
                (e.disk == n).then(|| OsVolume {
                    offset: e.offset,
                    mounts: v.mount_paths.clone(),
                    fs: v.file_system.clone(),
                    label: v.label.clone(),
                    total: v.total_bytes,
                    free: v.free_bytes,
                    windows: !windows_volume.is_empty() && v.guid_path.eq_ignore_ascii_case(&windows_volume),
                    hibernated: hibernated(v, &windows_volume),
                })
            })
            .collect();
        jobs.push(Box::new(move || {
            let mut disk = match RawDisk::open_read(&path) {
                Ok(d) => d,
                // ERROR_FILE_NOT_FOUND / ERROR_PATH_NOT_FOUND: no such disk.
                Err(e) if matches!(e.code(), Some(0x80070002) | Some(0x80070003) | Some(2) | Some(3)) => {
                    return None;
                }
                Err(e) => return Some(Err(format!("Disk {n}: {e}"))),
            };
            let report = match query::identify(&path) {
                Ok(r) => r,
                Err(e) => return Some(Err(format!("Disk {n}: {e}"))),
            };
            let os = OsDisk {
                number: n,
                path: path.clone(),
                model: report.identity.model.clone(),
                serial: report.identity.serial.clone(),
                bus: report.info.bus.name().to_string(),
                removable: report.info.removable,
                flags: report.identity.flags.clone(),
                boot: boot_disk == Some(n),
                volumes: vol_facts,
            };
            Some(Ok(describe(&mut disk, &os)))
        }));
    }
    let results = timebox::run_all(jobs, READ_LIMIT);
    let mut snap = Snapshot {
        generation,
        ..Default::default()
    };
    for (n, r) in results.into_iter().enumerate() {
        match r {
            None => snap.errors.push(format!(
                "Disk {n} didn't answer within {} seconds.",
                READ_LIMIT.as_secs()
            )),
            Some(None) => {}
            Some(Some(Ok(d))) => snap.disks.push(d),
            Some(Some(Err(e))) => snap.errors.push(e),
        }
    }
    snap
}
