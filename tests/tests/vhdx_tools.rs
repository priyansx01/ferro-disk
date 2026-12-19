//! Phase 8 tools on a real NTFS volume on a VHDX: the space walk, the
//! duplicate finder and the junk cleaner, including the cases that only a
//! real Windows volume has (junctions, System Volume Information, a file
//! held open by another program). Windows only, elevated, `--ignored`.
#![cfg(windows)]

use ferrodisk_core::guard::{Guard, Mode, SafeWriter};
use ferrodisk_core::journal::{FileStore, Journal};
use ferrodisk_core::mover;
use ferrodisk_core::plan::{FsType, Layout, Op, Style};
use ferrodisk_core::progress::Progress;
use ferrodisk_core::queue::PendingQueue;
use ferrodisk_core::units::MIB;
use ferrodisk_fs::exec;
use ferrodisk_pt::read_table;
use ferrodisk_tools::{dupes, junk, space};
use ferrodisk_win::raw::RawDisk;
use ferrodisk_win::volops::WinVolumes;
use ferrodisk_win::{inventory, query};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};
use xtask::{harness_dir, win};

const NAME: &str = "tools";

struct Disk(String);

impl Drop for Disk {
    fn drop(&mut self) {
        let dir = harness_dir().unwrap();
        let _ = win::detach(&dir, NAME);
        let _ = win::delete(&dir, NAME);
    }
}

fn free_letter() -> char {
    ('P'..='Z')
        .rev()
        .find(|c| !Path::new(&format!("{c}:\\")).exists())
        .expect("a free drive letter")
}

/// A fresh GPT VHDX with one NTFS volume at `letter`.
fn volume(letter: char) -> Disk {
    let dir = harness_dir().unwrap();
    let _ = win::detach(&dir, NAME);
    win::delete(&dir, NAME).unwrap();
    win::create(&dir, NAME, 256 * MIB, 512).unwrap();
    let d = Disk(win::attach(&dir, NAME).unwrap());
    let snap = inventory::snapshot(1);
    let info = snap
        .disks
        .iter()
        .find(|x| x.path.eq_ignore_ascii_case(&d.0))
        .unwrap_or_else(|| panic!("{} not listed: {:?}", d.0, snap.errors))
        .clone();
    let letters = snap
        .disks
        .iter()
        .filter(|x| x.number != info.number)
        .flat_map(|x| x.partitions.iter().filter_map(|p| p.letter()?.chars().next()))
        .collect();
    let mut q = PendingQueue::new(Layout::from_disk(&info, letters), snap.generation);
    for op in [
        Op::Initialize { style: Style::Gpt },
        Op::Create {
            start: MIB,
            len: 200 * MIB,
            fs: FsType::Ntfs,
            label: "TOOLS".into(),
            letter: Some(letter),
            logical: false,
        },
    ] {
        q.push(op.clone()).unwrap_or_else(|e| panic!("{op:?}: {e}"));
    }
    let mut raw = RawDisk::open_read(&d.0).unwrap();
    let table = read_table(&mut raw).unwrap();
    drop(raw);
    let rep = query::identify(&d.0).unwrap();
    let token = Guard::new(Mode::Normal)
        .authorize(&rep.identity, &exec::plan_extents(&q), &q.plan_id())
        .unwrap();
    let mut vols = WinVolumes::new(&token, rep.number);
    let mut w = SafeWriter::open(RawDisk::open_write(&d.0, &token).unwrap(), token, &rep.identity).unwrap();
    let jpath = dir.join("journal").join(format!("{NAME}.fdj"));
    let _ = std::fs::remove_file(&jpath);
    let mut j = Journal::open(FileStore::open(&jpath).unwrap());
    let progress = Mutex::new(Progress::new(mover::progress_phases()));
    exec::apply(&q, &table, &mut w, &mut vols, &mut j, &progress).unwrap_or_else(|e| panic!("{e}"));
    drop(w.finish().unwrap());
    let start = std::time::Instant::now();
    while !Path::new(&format!("{letter}:\\")).exists() {
        assert!(start.elapsed().as_secs() < 30, "{letter}: never appeared");
        std::thread::sleep(Duration::from_millis(500));
    }
    d
}

fn write(p: &Path, bytes: usize, seed: u8) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let data: Vec<u8> = (0..bytes).map(|i| (i as u8).wrapping_mul(31) ^ seed).collect();
    std::fs::write(p, data).unwrap();
}

fn age(p: &Path, by: Duration) {
    let f = std::fs::File::options().write(true).open(p).unwrap();
    f.set_modified(SystemTime::now() - by).unwrap();
}

#[test]
#[ignore = "needs Windows, elevation and Hyper-V's VHD support"]
fn tools_on_an_ntfs_vhdx() {
    let letter = free_letter();
    let _disk = volume(letter);
    let root = PathBuf::from(format!("{letter}:\\"));
    let top = root.join("data");

    // Known sizes: 3 files of 1 MiB in a, 2 of 512 KiB in b, one 64 KiB.
    for i in 0..3 {
        write(&top.join(format!("a\\f{i}.bin")), MIB as usize, i);
    }
    write(&top.join("b\\g0.bin"), 512 * 1024, 10);
    write(&top.join("b\\g1.bin"), 512 * 1024, 11);
    write(&top.join("small.bin"), 64 * 1024, 12);
    // Duplicates: two copies of a\f0 with other names, and two files the
    // same size as f1 that differ only in their last byte.
    std::fs::copy(top.join("a\\f0.bin"), top.join("b\\copy-of-f0.bin")).unwrap();
    std::fs::copy(top.join("a\\f0.bin"), top.join("copy2.bin")).unwrap();
    let mut near = std::fs::read(top.join("a\\f1.bin")).unwrap();
    *near.last_mut().unwrap() ^= 0xFF;
    std::fs::write(top.join("near-f1.bin"), near).unwrap();
    // A junction back to a: the walk must not count a twice.
    let link = top.join("link-to-a");
    let out = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(&link)
        .arg(top.join("a"))
        .output()
        .unwrap();
    assert!(out.status.success(), "mklink: {out:?}");
    assert!(link.join("f0.bin").exists(), "the junction works");

    // Space walk of the data folder: exact bytes, junction skipped.
    let expected = 3 * MIB + 2 * 512 * 1024 + 64 * 1024 + 2 * MIB + MIB;
    let (n, w) = space::walk(&top, 5);
    assert_eq!(n.bytes, expected, "bytes under {}", top.display());
    assert_eq!(n.files, 9);
    assert!(
        !n.children.iter().any(|c| c.path == link),
        "the junction was walked into"
    );
    assert_eq!(w.largest.len(), 5);
    assert!(w.largest.iter().all(|f| f.1 == MIB));
    assert!(w.skipped.is_empty(), "{:?}", w.skipped);

    // A folder no one may list (as System Volume Information is on a
    // used volume): it is reported with its reason and the walk still
    // finishes. The deny entry for Everyone applies to administrators,
    // unless the process can bypass it.
    let locked = root.join("locked");
    write(&locked.join("inside.bin"), 4096, 13);
    let out = std::process::Command::new("icacls")
        .arg(&locked)
        .args(["/deny", "*S-1-1-0:(OI)(CI)(RX)"])
        .output()
        .unwrap();
    assert!(out.status.success(), "icacls: {out:?}");
    let denied = std::fs::read_dir(&locked).is_err();
    let (rn, rw) = space::walk(&root, 3);
    assert!(rn.bytes >= expected);
    if denied {
        assert!(
            rw.skipped.iter().any(|(p, _)| p.ends_with("locked")),
            "skipped: {:?}",
            rw.skipped
        );
    } else {
        // This process can read folders denied to everyone (CI runners
        // hold the backup privilege), so the folder is simply counted;
        // the skip itself is covered by the tools crate's own test.
        eprintln!("note: the deny entry didn't stop this process from listing the folder");
        assert!(!rw.skipped.iter().any(|(p, _)| p.ends_with("locked")));
    }

    // Duplicates: exactly one group, the three copies of f0. The near
    // copy of f1 is the same size but different, so it isn't reported.
    let mut files = Vec::new();
    fn list(d: &Path, out: &mut Vec<(PathBuf, u64)>) {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let m = std::fs::symlink_metadata(e.path()).unwrap();
            use std::os::windows::fs::MetadataExt;
            if m.file_attributes() & 0x400 != 0 {
                continue;
            }
            if m.is_dir() {
                list(&e.path(), out);
            } else {
                out.push((e.path(), m.len()));
            }
        }
    }
    list(&top, &mut files);
    let groups = dupes::duplicates(&files);
    assert_eq!(groups.len(), 1, "{groups:?}");
    let (size, paths) = &groups[0];
    assert_eq!(*size, MIB);
    assert_eq!(paths.len(), 3);
    for name in ["f0.bin", "copy-of-f0.bin", "copy2.bin"] {
        assert!(
            paths.iter().any(|p| p.ends_with(name)),
            "{name} missing from {paths:?}"
        );
    }

    // Junk cleaner on a temp folder on the volume.
    let temp = root.join("Temp");
    write(&temp.join("old.tmp"), 4096, 1);
    write(&temp.join("sub\\old2.tmp"), 8192, 2);
    write(&temp.join("held.tmp"), 1024, 3);
    write(&temp.join("new.tmp"), 2048, 4);
    let keep = root.join("keep.txt");
    write(&keep, 100, 5);
    let day = Duration::from_secs(24 * 3600);
    for p in ["old.tmp", "sub\\old2.tmp", "held.tmp"] {
        age(&temp.join(p), 2 * day);
    }
    age(&keep, 2 * day);
    // A junction inside Temp that points out of it, to the file we keep.
    let out_link = temp.join("escape");
    let out = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(&out_link)
        .arg(&root)
        .output()
        .unwrap();
    assert!(out.status.success(), "mklink: {out:?}");

    let roots = vec![temp.clone()];
    let p = junk::preview(&roots, day);
    let names: Vec<_> = p.iter().map(|c| c.path.clone()).collect();
    assert_eq!(p.len(), 3, "{names:?}");
    assert!(
        !names.iter().any(|n| n.ends_with("new.tmp")),
        "a recent file was offered"
    );
    assert!(
        !names.iter().any(|n| n.starts_with(&out_link)),
        "the preview followed a junction out of Temp"
    );

    // Hold held.tmp open with no sharing, as a running program would.
    let held = std::fs::File::options()
        .read(true)
        .share_mode(0)
        .open(temp.join("held.tmp"))
        .unwrap();
    let ticked = vec![
        temp.join("old.tmp"),
        temp.join("held.tmp"),
        temp.join("new.tmp"),
        out_link.join("keep.txt"),
    ];
    let r = junk::clean(&roots, &ticked, day);
    drop(held);
    assert_eq!((r.deleted, r.bytes), (1, 4096), "{r:?}");
    assert!(!temp.join("old.tmp").exists());
    assert!(temp.join("held.tmp").exists(), "a file in use was deleted");
    assert!(temp.join("new.tmp").exists(), "a recent file was deleted");
    assert!(
        temp.join("sub\\old2.tmp").exists(),
        "an unticked file was deleted"
    );
    assert!(
        keep.exists(),
        "a file outside Temp was deleted through a junction"
    );
    assert_eq!(r.skipped.len(), 3, "{:?}", r.skipped);
}
