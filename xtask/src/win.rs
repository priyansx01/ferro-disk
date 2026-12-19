//! Windows side of the harness: the Virtual Disk API, the safety guard and
//! the GPT writer, used together the way the product will use them.

use crate::{manifest_path, mount_dir, vhdx_path};
use anyhow::{Context, Result, bail, ensure};
use ferrodisk_core::guard::{Guard, Mode, SafeWriter};
use ferrodisk_core::identity::DiskKind;
use ferrodisk_core::manifest::{Manifest, fill_dir};
use ferrodisk_core::units::{MIB, align_down, align_up};
use ferrodisk_pt::gpt::{Gpt, GptEntry, attr};
use ferrodisk_pt::guid::{Guid, types};
use ferrodisk_win::query::{self, DiskReport};
use ferrodisk_win::raw::RawDisk;
use ferrodisk_win::vhdx::{self, VirtualDisk};
use ferrodisk_win::volumes;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub fn create(dir: &Path, name: &str, size: u64, sector: u32) -> Result<PathBuf> {
    ensure!(sector == 512 || sector == 4096, "sector size must be 512 or 4096");
    ensure!(size >= 64 * MIB, "test disks must be at least 64 MiB");
    let path = vhdx_path(dir, name)?;
    vhdx::create(&path, size, sector, 4096).with_context(|| format!("create {}", path.display()))?;
    Ok(path)
}

/// Attaches with a permanent lifetime, so later commands find it attached.
pub fn attach(dir: &Path, name: &str) -> Result<String> {
    let path = vhdx_path(dir, name)?;
    let mut vd = VirtualDisk::open(&path)?;
    vd.attach(true)?;
    Ok(vd.physical_path()?)
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x.as_os_str().eq_ignore_ascii_case(y.as_os_str()),
        _ => false,
    }
}

/// Opens an attached harness VHDX and identifies the disk Windows made from
/// it, checking that the disk really is backed by that file (P0-1, P0-2).
pub fn open_attached(dir: &Path, name: &str) -> Result<(VirtualDisk, DiskReport)> {
    let path = vhdx_path(dir, name)?;
    let vd = VirtualDisk::open(&path)?;
    let phys = vd.physical_path().context("is the VHDX attached?")?;
    let report = query::identify(&phys)?;
    match &report.identity.kind {
        DiskKind::Virtual { backing_file } if same_file(backing_file, &path) => {}
        other => bail!(
            "{phys} is not backed by {} (found {other:?}); refusing",
            path.display()
        ),
    }
    Ok((vd, report))
}

/// The one volume on `disk`, waiting for Windows to notice it.
fn wait_volume(disk: u32) -> Result<String> {
    let start = Instant::now();
    loop {
        let vols: Vec<_> = volumes::list()?
            .into_iter()
            .filter(|v| v.disk_numbers == [disk])
            .collect();
        if let [v] = vols.as_slice() {
            return Ok(v.guid_path.clone());
        }
        if start.elapsed() > Duration::from_secs(30) {
            bail!("expected one volume on disk {disk}, found {}", vols.len());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Writes a GPT with one basic data partition (1 MiB aligned), formats it
/// NTFS and mounts it at `mnt/<name>`.
pub fn partition(dir: &Path, name: &str) -> Result<PathBuf> {
    let (_vd, report) = open_attached(dir, name)?;
    let id = &report.identity;
    let ss = id.logical_sector as u64;
    let mut gpt = Gpt::new(id.size_bytes, id.logical_sector)?;
    let first = align_up(gpt.first_usable * ss, MIB) / ss;
    let last = align_down((gpt.last_usable + 1) * ss, MIB) / ss - 1;
    gpt.add(GptEntry {
        type_guid: types::BASIC_DATA,
        unique_guid: Guid::random(),
        first_lba: first,
        last_lba: last,
        attributes: attr::MS_NO_DRIVE_LETTER,
        name: "Ferrodisk test data".into(),
    })?;
    let guard = Guard::new(Mode::Normal);
    let token = guard.authorize(id, &gpt.extents(), "xtask-partition")?;
    let disk = RawDisk::open_write(&id.device_path, &token)?;
    let mut w = SafeWriter::open(disk, token, id)?;
    gpt.write(&mut w)?;
    let disk = w.finish()?;
    disk.update_properties()?;
    drop(disk);

    let vol = wait_volume(report.number)?;
    let status = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!(
                "Format-Volume -Path '{vol}' -FileSystem NTFS -NewFileSystemLabel FDTEST -Force -Confirm:$false | Out-Null"
            ),
        ])
        .status()
        .context("run powershell Format-Volume")?;
    ensure!(status.success(), "Format-Volume failed for {vol}");
    mount(dir, name)
}

/// Mounts the disk's volume at `mnt/<name>`.
pub fn mount(dir: &Path, name: &str) -> Result<PathBuf> {
    let (_vd, report) = open_attached(dir, name)?;
    let vol = wait_volume(report.number)?;
    let m = mount_dir(dir, name)?;
    std::fs::create_dir_all(&m)?;
    let _ = volumes::unmount_folder(&m.display().to_string());
    volumes::mount_at(&vol, &m.display().to_string())?;
    Ok(m)
}

pub fn unmount(dir: &Path, name: &str) -> Result<()> {
    let m = mount_dir(dir, name)?;
    if m.exists() {
        let _ = volumes::unmount_folder(&m.display().to_string());
    }
    Ok(())
}

pub fn detach(dir: &Path, name: &str) -> Result<()> {
    unmount(dir, name)?;
    let path = vhdx_path(dir, name)?;
    let mut vd = VirtualDisk::open(&path)?;
    vd.detach()?;
    Ok(())
}

pub fn delete(dir: &Path, name: &str) -> Result<()> {
    let path = vhdx_path(dir, name)?;
    if let Ok(vd) = VirtualDisk::open(&path)
        && vd.physical_path().is_ok()
    {
        bail!("{} is still attached; detach it first", path.display());
    }
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    let m = manifest_path(dir, name)?;
    if m.exists() {
        std::fs::remove_file(m)?;
    }
    let md = mount_dir(dir, name)?;
    if md.exists() {
        let _ = std::fs::remove_dir(md);
    }
    Ok(())
}

/// Detaches and deletes every VHDX in the harness folder (P0-3).
pub fn cleanup(dir: &Path) -> Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let p = entry?.path();
        if p.extension().and_then(|e| e.to_str()) != Some("vhdx") {
            continue;
        }
        let Some(name) = p.file_stem().and_then(|s| s.to_str()).map(str::to_string) else {
            continue;
        };
        let _ = unmount(dir, &name);
        if let Ok(mut vd) = VirtualDisk::open(&p) {
            let _ = vd.detach();
        }
        match delete(dir, &name) {
            Ok(()) => println!("removed {}", p.display()),
            Err(e) => eprintln!("could not remove {}: {e}", p.display()),
        }
    }
    Ok(())
}

pub fn verify(dir: &Path, name: &str) -> Result<usize> {
    let want = Manifest::load(&manifest_path(dir, name)?)?;
    let got = Manifest::build(&mount_dir(dir, name)?)?;
    let diffs = want.compare(&got);
    if !diffs.is_empty() {
        for d in diffs.iter().take(20) {
            eprintln!("{d}");
        }
        bail!("{} differences against the manifest", diffs.len());
    }
    Ok(want.files.len())
}

pub fn roundtrip(dir: &Path, name: &str, size: u64, files: usize, budget: u64) -> Result<()> {
    let _ = unmount(dir, name);
    if let Ok(mut vd) = VirtualDisk::open(&vhdx_path(dir, name)?) {
        let _ = vd.detach();
    }
    delete(dir, name)?;
    create(dir, name, size, 512)?;
    println!("attached at {}", attach(dir, name)?);
    let m = partition(dir, name)?;
    let rep = fill_dir(&m, files, budget, 1)?;
    Manifest::build(&m)?.save(&manifest_path(dir, name)?)?;
    println!("filled {} files ({} bytes)", rep.files, rep.bytes);
    println!("verified {} files", verify(dir, name)?);
    detach(dir, name)?;
    attach(dir, name)?;
    mount(dir, name)?;
    println!("verified {} files after re-attach", verify(dir, name)?);
    detach(dir, name)?;
    delete(dir, name)?;
    println!("roundtrip ok");
    Ok(())
}
