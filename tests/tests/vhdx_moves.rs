//! Phase 3 raw operations on real VHDX disks: moving an NTFS volume with an
//! interruption and a resume, MBR<->GPT conversion and primary<->logical,
//! each checked with file hashes and chkdsk. Windows only, elevated,
//! `--ignored`.
#![cfg(windows)]

use ferrodisk_core::guard::{Guard, Mode, SafeWriter};
use ferrodisk_core::journal::{FileStore, Journal, Status};
use ferrodisk_core::manifest::{Manifest, fill_dir};
use ferrodisk_core::model::{DiskInfo, TableStyle};
use ferrodisk_core::mover;
use ferrodisk_core::plan::{FsType, Layout, Op, Style};
use ferrodisk_core::progress::Progress;
use ferrodisk_core::queue::PendingQueue;
use ferrodisk_core::units::MIB;
use ferrodisk_fs::exec::{self, ExecError};
use ferrodisk_pt::read_table;
use ferrodisk_win::raw::RawDisk;
use ferrodisk_win::volops::WinVolumes;
use ferrodisk_win::{inventory, query};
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

fn journal_path(d: &Disk) -> PathBuf {
    harness_dir()
        .unwrap()
        .join("journal")
        .join(format!("{}.fdj", d.name))
}

fn progress() -> Mutex<Progress> {
    Mutex::new(Progress::new(mover::progress_phases()))
}

/// Plans `make(&layout)` on a fresh read and applies it, letting through
/// `chunks` chunks of any move before stopping (as a crash would).
fn apply_gated(d: &Disk, make: impl Fn(&Layout) -> Vec<Op>, chunks: u64) -> Result<Layout, ExecError> {
    let (info, letters, generation) = read(d);
    let base = Layout::from_disk(&info, letters);
    let mut q = PendingQueue::new(base, generation);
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
    let disk = RawDisk::open_write(&d.phys, &token).unwrap();
    let mut w = SafeWriter::open(disk, token, &rep.identity).unwrap();
    let jpath = journal_path(d);
    let _ = std::fs::remove_file(&jpath);
    let mut j = Journal::open(FileStore::open(&jpath).unwrap());
    let r = exec::apply_gated(&q, &table, &mut w, &mut vols, &mut j, &progress(), &mut |k| {
        k < chunks
    });
    if let Err(err) = &r
        && !matches!(err, ExecError::Step { source, .. } if matches!(**source, ExecError::Move(mover::MoveError::Stopped { .. })))
    {
        eprintln!("apply failed: {err}\n{}", volumes_on(rep.number));
    }
    drop(w);
    std::thread::sleep(std::time::Duration::from_secs(2));
    r
}

/// Every volume Windows lists on disk `number`, with its extents, file
/// system and mount paths, for a failure message.
fn volumes_on(number: u32) -> String {
    let mut out = format!("volumes on disk {number}:");
    for v in ferrodisk_win::volumes::list().unwrap_or_default() {
        let ext = query::volume_extents(&v.guid_path).unwrap_or_default();
        if v.disk_numbers.contains(&number) || ext.iter().any(|x| x.disk == number) {
            let ext: Vec<_> = ext.iter().map(|x| (x.offset, x.len)).collect();
            out += &format!(
                "\n  {} fs={:?} mounts={:?} extents={ext:?}",
                v.guid_path, v.file_system, v.mount_paths
            );
        }
    }
    out
}

fn apply(d: &Disk, make: impl Fn(&Layout) -> Vec<Op>) -> Layout {
    apply_gated(d, make, u64::MAX).unwrap_or_else(|e| panic!("{e}"))
}

/// What the app does on start after a crash: re-read the disk and carry on
/// from the journal.
fn resume(d: &Disk) -> Layout {
    let mut j = Journal::open(FileStore::open(&journal_path(d)).unwrap());
    let s = exec::interrupted(&mut j).expect("an interrupted apply in the journal");
    let base = s.base.clone().unwrap();
    let rep = query::identify(&d.phys).unwrap();
    let token = Guard::new(Mode::Normal)
        .authorize(&rep.identity, &exec::plan_extents_for(&base, &s.ops), &s.plan_id)
        .unwrap();
    let mut vols = WinVolumes::new(&token, rep.number);
    let mut raw = RawDisk::open_read(&d.phys).unwrap();
    let table = read_table(&mut raw).ok();
    drop(raw);
    let disk = RawDisk::open_write(&d.phys, &token).unwrap();
    let mut w = SafeWriter::open(disk, token, &rep.identity).unwrap();
    let fin = exec::resume(table.as_ref(), &mut w, &mut vols, &mut j, &progress())
        .unwrap_or_else(|e| panic!("{e}"));
    drop(w.finish().unwrap());
    assert_eq!(j.latest().unwrap().status, Status::Finished);
    std::thread::sleep(std::time::Duration::from_secs(2));
    fin
}

fn free_letters(n: usize) -> Vec<char> {
    ('P'..='Z')
        .rev()
        .filter(|c| !Path::new(&format!("{c}:\\")).exists())
        .take(n)
        .collect()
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

/// The test files' folder on volume `c:`. Files go in a folder, not the
/// volume's root, because the root's System Volume Information can't be
/// read.
fn root(c: char) -> PathBuf {
    let p = PathBuf::from(format!("{c}:\\ferrodisk-test"));
    let _ = std::fs::create_dir_all(&p);
    p
}

/// The volume root, for chkdsk.
fn vol(c: char) -> PathBuf {
    PathBuf::from(format!("{c}:\\"))
}

fn same_files(want: &Manifest, at: &Path, when: &str) {
    let got = Manifest::build(at).unwrap_or_else(|e| panic!("{when}: can't read {}: {e}", at.display()));
    let diff = want.compare(&got);
    assert!(diff.is_empty(), "files changed {when}: {diff:?}");
}

#[test]
#[ignore = "attaches VHDX files; run elevated on Windows with --ignored"]
fn vhdx_move_ntfs_interrupted_and_resumed() {
    let d = attach_fresh("mv-ntfs", 1024 * MIB);
    let dir = harness_dir().unwrap();
    let mnt = win::partition(&dir, d.name).unwrap().join("ferrodisk-test");
    std::fs::create_dir_all(&mnt).unwrap();
    fill_dir(&mnt, 300, 120 * MIB, 11).unwrap();
    let want = Manifest::build(&mnt).unwrap();
    let letter = free_letters(1)[0];
    // Make room after it and give it a letter.
    apply(&d, |l| {
        vec![
            Op::Resize {
                id: l.parts[0].id,
                new_len: 400 * MIB,
            },
            Op::SetLetter {
                id: l.parts[0].id,
                letter: Some(letter),
            },
        ]
    });
    same_files(&want, &root(letter), "after the shrink");
    let (info, ..) = read(&d);
    let start = info.partitions[0].start;
    // Move it 96 MiB to the right (overlapping, back to front), stopping
    // after 8 chunks as a crash would.
    let r = apply_gated(
        &d,
        |l| {
            vec![Op::Move {
                id: l.parts[0].id,
                new_start: start + 96 * MIB,
            }]
        },
        8,
    );
    assert!(
        matches!(&r, Err(ExecError::Step { source, .. }) if matches!(**source, ExecError::Move(mover::MoveError::Stopped { chunk: 8 }))),
        "{r:?}"
    );
    // While stopped half-way, Windows shows no volume for it (it is parked).
    let (info, ..) = read(&d);
    assert!(
        info.partitions.iter().all(|p| p.mounts.is_empty()),
        "a half-moved volume was mounted: {:?}",
        info.partitions
    );
    let fin = resume(&d);
    assert_eq!(fin.parts[0].start, start + 96 * MIB);
    let (info, ..) = read(&d);
    assert_eq!(info.partitions[0].start, start + 96 * MIB);
    assert_eq!(info.partitions[0].letter(), Some(format!("{letter}:")));
    same_files(&want, &root(letter), "after the resumed move");
    chkdsk_clean(&vol(letter));
    // And back to where it was, front to back, in one go.
    apply(&d, |l| {
        vec![Op::Move {
            id: l.parts[0].id,
            new_start: start,
        }]
    });
    same_files(&want, &root(letter), "after moving back");
    chkdsk_clean(&vol(letter));
}

#[test]
#[ignore = "attaches VHDX files; run elevated on Windows with --ignored"]
fn vhdx_convert_mbr_gpt_and_back_keeps_files() {
    let d = attach_fresh("mv-conv", 512 * MIB);
    let ls = free_letters(2);
    let (a, b) = (ls[0], ls[1]);
    apply(&d, |_| {
        vec![
            Op::Initialize { style: Style::Mbr },
            Op::Create {
                start: MIB,
                len: 200 * MIB,
                fs: FsType::Ntfs,
                label: "A".into(),
                letter: Some(a),
                logical: false,
            },
            Op::Create {
                start: 201 * MIB,
                len: 200 * MIB,
                fs: FsType::Ntfs,
                label: "B".into(),
                letter: Some(b),
                logical: false,
            },
        ]
    });
    fill_dir(&root(a), 100, 40 * MIB, 21).unwrap();
    fill_dir(&root(b), 100, 40 * MIB, 22).unwrap();
    let (wa, wb) = (
        Manifest::build(&root(a)).unwrap(),
        Manifest::build(&root(b)).unwrap(),
    );
    apply(&d, |_| vec![Op::ConvertStyle { to: Style::Gpt }]);
    let (info, ..) = read(&d);
    assert_eq!(info.style, TableStyle::Gpt);
    assert_eq!(info.partitions.len(), 2);
    same_files(&wa, &root(a), "after converting to GPT");
    same_files(&wb, &root(b), "after converting to GPT");
    chkdsk_clean(&vol(a));
    apply(&d, |_| vec![Op::ConvertStyle { to: Style::Mbr }]);
    let (info, ..) = read(&d);
    assert_eq!(info.style, TableStyle::Mbr);
    same_files(&wa, &root(a), "after converting back to MBR");
    same_files(&wb, &root(b), "after converting back to MBR");
    chkdsk_clean(&vol(b));
}

#[test]
#[ignore = "attaches VHDX files; run elevated on Windows with --ignored"]
fn vhdx_logical_to_primary_keeps_files() {
    let d = attach_fresh("mv-logical", 512 * MIB);
    let letter = free_letters(1)[0];
    apply(&d, |_| {
        vec![
            Op::Initialize { style: Style::Mbr },
            Op::Create {
                start: MIB,
                len: 100 * MIB,
                fs: FsType::Ntfs,
                label: "P1".into(),
                letter: None,
                logical: false,
            },
            Op::Create {
                start: 102 * MIB,
                len: 100 * MIB,
                fs: FsType::Ntfs,
                label: "L5".into(),
                letter: None,
                logical: true,
            },
            Op::Create {
                start: 203 * MIB,
                len: 100 * MIB,
                fs: FsType::Ntfs,
                label: "L6".into(),
                letter: Some(letter),
                logical: true,
            },
        ]
    });
    fill_dir(&root(letter), 100, 30 * MIB, 31).unwrap();
    let want = Manifest::build(&root(letter)).unwrap();
    apply(&d, |l| {
        let id = l.parts.iter().find(|p| p.start == 203 * MIB).unwrap().id;
        vec![Op::SetLogical { id, logical: false }]
    });
    let (info, ..) = read(&d);
    let p = info.partitions.iter().find(|p| p.start == 203 * MIB).unwrap();
    assert!(p.number <= 4, "now a primary: {p:?}");
    same_files(&want, &root(letter), "after making it primary");
    chkdsk_clean(&vol(letter));
    // And the other way: the first primary can't become logical (no room for
    // an EBR before it), but the planner says so before anything is written.
    let (info, letters, g) = read(&d);
    let mut q = PendingQueue::new(Layout::from_disk(&info, letters), g);
    let first = q.base().parts.iter().find(|p| p.start == MIB).unwrap().id;
    assert!(
        q.push(Op::SetLogical {
            id: first,
            logical: true
        })
        .is_err()
    );
}
