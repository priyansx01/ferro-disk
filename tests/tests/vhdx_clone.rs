//! Phase 4 clone on real VHDX disks: a GPT disk with two NTFS volumes full
//! of files is cloned onto a larger empty disk, offline and live (from
//! shadow copies), and the clone is checked with file hashes and chkdsk.
//! Windows only, elevated, `--ignored`.
#![cfg(windows)]

use ferrodisk_clone::engine::{clone_disk, target_extents};
use ferrodisk_clone::plan::plan;
use ferrodisk_clone::used::Source;
use ferrodisk_core::guard::{Guard, Mode, SafeWriter};
use ferrodisk_core::journal::{FileStore, Journal};
use ferrodisk_core::manifest::{Manifest, fill_dir};
use ferrodisk_core::model::DiskInfo;
use ferrodisk_core::mover;
use ferrodisk_core::plan::{FsType, Layout, Op, Style};
use ferrodisk_core::progress::Progress;
use ferrodisk_core::queue::PendingQueue;
use ferrodisk_core::units::MIB;
use ferrodisk_fs::exec::{self, Volumes};
use ferrodisk_pt::read_table;
use ferrodisk_win::clone::WinSources;
use ferrodisk_win::raw::RawDisk;
use ferrodisk_win::volops::WinVolumes;
use ferrodisk_win::{inventory, query, volumes};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use xtask::{harness_dir, win};

struct Disk {
    name: &'static str,
    phys: String,
}

impl Drop for Disk {
    fn drop(&mut self) {
        let dir = harness_dir().unwrap();
        let _ = win::detach(&dir, self.name);
        let _ = win::delete(&dir, self.name);
    }
}

fn attach_fresh(name: &'static str, size: u64) -> Disk {
    let dir = harness_dir().unwrap();
    let _ = win::detach(&dir, name);
    win::delete(&dir, name).unwrap();
    win::create(&dir, name, size, 512).unwrap();
    let phys = win::attach(&dir, name).unwrap();
    Disk { name, phys }
}

fn read(d: &Disk) -> (DiskInfo, Vec<char>, u64) {
    let snap = inventory::snapshot(1);
    let info = snap
        .disks
        .iter()
        .find(|x| x.path.eq_ignore_ascii_case(&d.phys))
        .unwrap_or_else(|| panic!("{} not listed: {:?}", d.phys, snap.errors))
        .clone();
    let letters = snap
        .disks
        .iter()
        .filter(|x| x.number != info.number)
        .flat_map(|x| x.partitions.iter().filter_map(|p| p.letter()?.chars().next()))
        .collect();
    (info, letters, snap.generation)
}

fn progress() -> Mutex<Progress> {
    Mutex::new(Progress::new(mover::progress_phases()))
}

fn apply(d: &Disk, make: impl Fn(&Layout) -> Vec<Op>) {
    let (info, letters, generation) = read(d);
    let mut q = PendingQueue::new(Layout::from_disk(&info, letters), generation);
    for op in make(q.base()) {
        q.push(op.clone()).unwrap_or_else(|e| panic!("{op:?}: {e}"));
    }
    let mut raw = RawDisk::open_read(&d.phys).unwrap();
    let table = read_table(&mut raw).unwrap();
    drop(raw);
    let rep = query::identify(&d.phys).unwrap();
    let token = Guard::new(Mode::Normal)
        .authorize(&rep.identity, &exec::plan_extents(&q), &q.plan_id())
        .unwrap();
    let mut vols = WinVolumes::new(&token, rep.number);
    let mut w = SafeWriter::open(
        RawDisk::open_write(&d.phys, &token).unwrap(),
        token,
        &rep.identity,
    )
    .unwrap();
    let jpath = harness_dir()
        .unwrap()
        .join("journal")
        .join(format!("{}.fdj", d.name));
    let _ = std::fs::remove_file(&jpath);
    let mut j = Journal::open(FileStore::open(&jpath).unwrap());
    exec::apply(&q, &table, &mut w, &mut vols, &mut j, &progress()).unwrap_or_else(|e| panic!("{e}"));
    drop(w.finish().unwrap());
    std::thread::sleep(std::time::Duration::from_secs(2));
}

fn free_letters(n: usize) -> Vec<char> {
    ('P'..='Z')
        .rev()
        .filter(|c| !Path::new(&format!("{c}:\\")).exists())
        .take(n)
        .collect()
}

/// The test files' folder on volume `c:` (the root's System Volume
/// Information can't be read, so files don't go in the root).
fn root(c: char) -> PathBuf {
    let p = PathBuf::from(format!("{c}:\\ferrodisk-test"));
    let _ = std::fs::create_dir_all(&p);
    p
}

fn chkdsk_clean(path: &Path) {
    let s = path.display().to_string();
    let arg = s.trim_end_matches('\\');
    let out = std::process::Command::new("chkdsk").arg(arg).output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "chkdsk {arg} found problems:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

/// Mounts the target's volume at byte `offset` in a harness folder.
fn mount_target(d: &Disk, number: u32, offset: u64, tag: &str) -> PathBuf {
    let folder = harness_dir()
        .unwrap()
        .join("mnt")
        .join(format!("{}-{tag}", d.name));
    std::fs::create_dir_all(&folder).unwrap();
    let start = std::time::Instant::now();
    loop {
        for v in volumes::list().unwrap() {
            if let Ok(ext) = query::volume_extents(&v.guid_path)
                && let [x] = ext.as_slice()
                && x.disk == number
                && x.offset == offset
            {
                if !v
                    .mount_paths
                    .iter()
                    .any(|m| m.starts_with(&*folder.to_string_lossy()))
                {
                    volumes::mount_at(&v.guid_path, &folder.to_string_lossy()).unwrap();
                }
                return folder;
            }
        }
        assert!(
            start.elapsed().as_secs() < 30,
            "no volume at {offset} on disk {number}"
        );
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

/// A source disk: two NTFS volumes with files and letters.
fn source() -> (Disk, char, char, Manifest, Manifest) {
    let d = attach_fresh("cl-src", 512 * MIB);
    let ls = free_letters(2);
    let (a, b) = (ls[0], ls[1]);
    apply(&d, |_| {
        vec![
            Op::Initialize { style: Style::Gpt },
            Op::Create {
                start: MIB,
                len: 200 * MIB,
                fs: FsType::Ntfs,
                label: "SYS".into(),
                letter: Some(a),
                logical: false,
            },
            Op::Create {
                start: 201 * MIB,
                len: 200 * MIB,
                fs: FsType::Ntfs,
                label: "DATA".into(),
                letter: Some(b),
                logical: false,
            },
        ]
    });
    fill_dir(&root(a), 150, 60 * MIB, 41).unwrap();
    fill_dir(&root(b), 150, 60 * MIB, 42).unwrap();
    let (ma, mb) = (
        Manifest::build(&root(a)).unwrap(),
        Manifest::build(&root(b)).unwrap(),
    );
    (d, a, b, ma, mb)
}

/// Clones `src` onto `tgt`; returns the target's disk number and the
/// partitions' starts.
fn clone(src: &Disk, tgt: &Disk, live: bool, between: impl FnOnce()) -> (u32, Vec<u64>, Vec<Source>) {
    let (info, letters, _) = read(src);
    let layout = Layout::from_disk(&info, letters);
    let mut raw = RawDisk::open_read(&src.phys).unwrap();
    let table = read_table(&mut raw).unwrap();
    drop(raw);
    let (tinfo, ..) = read(tgt);
    let p = plan(
        &layout,
        tinfo.size,
        tinfo.logical_sector,
        tinfo.partitions.len(),
        true,
    )
    .unwrap();
    assert_eq!(p.grown, Some(layout.parts[1].id), "the last NTFS partition grows");
    let rep = query::identify(&tgt.phys).unwrap();
    let token = Guard::new(Mode::Normal)
        .authorize(&rep.identity, &target_extents(&p), "clone-test")
        .unwrap();
    let mut vols = WinVolumes::new(&token, rep.number);
    let mut sources = if live {
        WinSources::live(&src.phys, info.number, &layout).unwrap()
    } else {
        WinSources::offline(&src.phys).unwrap()
    };
    if live {
        assert_eq!(sources.snapshotted().len(), 2, "both volumes snapshotted");
    }
    between();
    let mut w = SafeWriter::open(
        RawDisk::open_write(&tgt.phys, &token).unwrap(),
        token,
        &rep.identity,
    )
    .unwrap();
    let reports = clone_disk(&mut sources, &table, &p, &mut w, &progress(), &mut || false)
        .unwrap_or_else(|e| panic!("{e}"));
    drop(w.finish().unwrap());
    drop(sources);
    eprintln!(
        "from the disk instead of a snapshot: {:?}",
        reports.iter().map(|r| r.from_disk).collect::<Vec<_>>()
    );
    vols.rescan().unwrap();
    let grown = p.target.part(p.grown.unwrap()).unwrap();
    vols.extend_fs(grown).unwrap_or_else(|e| panic!("{e}"));
    std::thread::sleep(std::time::Duration::from_secs(2));
    (
        rep.number,
        p.target.parts.iter().map(|x| x.start).collect(),
        reports.into_iter().map(|r| r.how).collect(),
    )
}

fn check_target(tgt: &Disk, number: u32, starts: &[u64], ma: &Manifest, mb: &Manifest, src: &Disk) {
    let fa = mount_target(tgt, number, starts[0], "a");
    let fb = mount_target(tgt, number, starts[1], "b");
    let diff = ma.compare(&Manifest::build(&fa.join("ferrodisk-test")).unwrap());
    assert!(diff.is_empty(), "first volume differs: {diff:?}");
    let diff = mb.compare(&Manifest::build(&fb.join("ferrodisk-test")).unwrap());
    assert!(diff.is_empty(), "second volume differs: {diff:?}");
    chkdsk_clean(&fa);
    chkdsk_clean(&fb);
    let (tinfo, ..) = read(tgt);
    let (sinfo, ..) = read(src);
    assert!(
        !tinfo.flags.offline && !sinfo.flags.offline,
        "a disk went offline (duplicate IDs?)"
    );
    for (s, t) in sinfo.partitions.iter().zip(&tinfo.partitions) {
        assert_ne!(s.uid, t.uid, "partition GUIDs must differ");
    }
    assert!(
        tinfo.partitions[1].fs_bytes.unwrap_or(0) > 700 * MIB,
        "the last volume grew: {:?}",
        tinfo.partitions[1]
    );
}

#[test]
#[ignore = "attaches VHDX files; run elevated on Windows with --ignored"]
fn vhdx_clone_offline_to_larger_disk() {
    let (src, a, b, ma, mb) = source();
    let tgt = attach_fresh("cl-tgt", 1024 * MIB);
    // An offline clone reads the disk directly, so nothing may still be in
    // Windows' write cache.
    let st = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            &format!("Write-VolumeCache -DriveLetter {a},{b}"),
        ])
        .status()
        .unwrap();
    assert!(st.success());
    let (n, starts, how) = clone(&src, &tgt, false, || {});
    assert!(
        how.iter().all(|h| matches!(h, Source::NtfsBitmap { .. })),
        "{how:?}"
    );
    check_target(&tgt, n, &starts, &ma, &mb, &src);
}

#[test]
#[ignore = "attaches VHDX files; run elevated on Windows with --ignored"]
fn vhdx_clone_live_from_shadow_copies() {
    let (src, a, _b, ma, mb) = source();
    let tgt = attach_fresh("cl-tgt-live", 1024 * MIB);
    // A file written after the snapshot isn't in the clone (L6).
    let (n, starts, _) = clone(&src, &tgt, true, || {
        std::fs::write(root(a).join("after-snapshot.txt"), b"too late").unwrap();
    });
    check_target(&tgt, n, &starts, &ma, &mb, &src);
}

#[test]
#[ignore = "loads a registry hive; run elevated on Windows with --ignored"]
fn offline_hive_gets_the_clones_c_drive() {
    use ferrodisk_clone::boot::gpt_mount_value;
    use ferrodisk_win::boot::{read_offline_mount, set_offline_mount};
    let run = |args: &[&str]| {
        let st = std::process::Command::new("reg").args(args).status().unwrap();
        assert!(st.success(), "reg {args:?}");
    };
    // A stand-in SYSTEM hive whose root has MountedDevices with an old C:.
    let key = r"HKLM\SOFTWARE\FerrodiskHiveTest";
    let _ = std::process::Command::new("reg")
        .args(["delete", key, "/f"])
        .status();
    run(&[
        "add",
        &format!(r"{key}\MountedDevices"),
        "/v",
        r"\DosDevices\C:",
        "/t",
        "REG_BINARY",
        "/d",
        "00112233",
        "/f",
    ]);
    let hive = harness_dir().unwrap().join("SYSTEM-test.hiv");
    let _ = std::fs::remove_file(&hive);
    run(&["save", key, &hive.to_string_lossy(), "/y"]);
    run(&["delete", key, "/f"]);
    assert_eq!(
        read_offline_mount(&hive, 'C').unwrap(),
        Some(vec![0x00, 0x11, 0x22, 0x33])
    );
    let g = ferrodisk_pt::guid::Guid::random();
    set_offline_mount(&hive, 'C', &gpt_mount_value(&g)).unwrap();
    assert_eq!(read_offline_mount(&hive, 'c').unwrap(), Some(gpt_mount_value(&g)));
    let _ = std::fs::remove_file(&hive);
}
