//! Phase 2 operations on real VHDX disks through the whole stack: planner,
//! queue, guard, executor and Windows' own file-system calls. Every test
//! checks file hashes and a clean chkdsk where a file system survives.
//! Windows only, elevated, `--ignored`.
#![cfg(windows)]

use ferrodisk_core::guard::{Guard, Mode, SafeWriter};
use ferrodisk_core::journal::{FileStore, Journal, Status};
use ferrodisk_core::manifest::{Manifest, fill_dir};
use ferrodisk_core::model::DiskInfo;
use ferrodisk_core::plan::{FsType, Layout, Op, PartType, Style, WipeMethod, largest_free};
use ferrodisk_core::progress::{Phase, Progress};
use ferrodisk_core::queue::PendingQueue;
use ferrodisk_core::units::MIB;
use ferrodisk_fs::exec;
use ferrodisk_pt::read_table;
use ferrodisk_win::raw::RawDisk;
use ferrodisk_win::volops::WinVolumes;
use ferrodisk_win::{inventory, query};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use xtask::{harness_dir, mount_dir, win};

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

/// Plans `make(&layout)` on a fresh read and applies it.
fn apply(d: &Disk, make: impl Fn(&Layout) -> Vec<Op>) -> Layout {
    let (info, letters, generation) = read(d);
    let base = Layout::from_disk(&info, letters);
    let mut q = PendingQueue::new(base.clone(), generation);
    for op in make(&base) {
        q.push(op.clone()).unwrap_or_else(|e| panic!("{op:?}: {e}"));
    }
    let mut raw = RawDisk::open_read(&d.phys).unwrap();
    let table = read_table(&mut raw).unwrap();
    drop(raw);
    let rep = query::identify(&d.phys).unwrap();
    q.check_fresh(generation).unwrap();
    let token = Guard::new(Mode::Normal)
        .authorize(&rep.identity, &exec::plan_extents(&q), &q.plan_id())
        .unwrap();
    let mut vols = WinVolumes::new(&token, rep.number);
    let disk = RawDisk::open_write(&d.phys, &token).unwrap();
    let mut w = SafeWriter::open(disk, token, &rep.identity).unwrap();
    let jpath = harness_dir()
        .unwrap()
        .join("journal")
        .join(format!("{}.fdj", d.name));
    let _ = std::fs::remove_file(&jpath);
    let mut j = Journal::open(FileStore::open(&jpath).unwrap());
    let progress = Mutex::new(Progress::new(vec![
        Phase {
            name: "Applying".into(),
            weight: 1.0,
        },
        Phase {
            name: "Wiping".into(),
            weight: 1.0,
        },
    ]));
    let fin = exec::apply(&q, &table, &mut w, &mut vols, &mut j, &progress).unwrap_or_else(|e| panic!("{e}"));
    drop(w.finish().unwrap());
    assert_eq!(j.latest().unwrap().status, Status::Finished);
    std::thread::sleep(std::time::Duration::from_secs(2));
    fin
}

fn free_letter() -> char {
    ('P'..='Z')
        .rev()
        .find(|c| !Path::new(&format!("{c}:\\")).exists())
        .expect("a free drive letter")
}

fn chkdsk_clean(path: &Path) {
    // chkdsk takes "E:" or a mount-point folder without its trailing
    // backslash.
    let s = path.display().to_string();
    let arg = s.trim_end_matches('\\');
    let out = std::process::Command::new("chkdsk").arg(arg).output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "chkdsk {} found problems:\n{}",
        path.display(),
        String::from_utf8_lossy(&out.stdout)
    );
}

fn mounted(info: &DiskInfo, start: u64) -> PathBuf {
    let p = info
        .partitions
        .iter()
        .find(|p| p.start == start)
        .expect("partition");
    PathBuf::from(
        p.mounts
            .first()
            .unwrap_or_else(|| panic!("partition at {start} not mounted: {p:?}")),
    )
}

#[test]
#[ignore = "attaches VHDX files; run elevated on Windows with --ignored"]
fn vhdx_create_format_label_letter() {
    let d = attach_fresh("ops-create", 512 * MIB);
    let l1 = free_letter();
    apply(&d, |_| {
        vec![
            Op::Initialize { style: Style::Gpt },
            Op::Create {
                start: MIB,
                len: 128 * MIB,
                fs: FsType::Ntfs,
                label: "ONE".into(),
                letter: Some(l1),
                logical: false,
            },
            Op::Create {
                start: 129 * MIB,
                len: 64 * MIB,
                fs: FsType::ExFat,
                label: "TWO".into(),
                letter: None,
                logical: false,
            },
        ]
    });
    let (info, ..) = read(&d);
    assert_eq!(info.partitions.len(), 2);
    let one = &info.partitions[0];
    assert_eq!((one.fs.as_str(), one.label.as_str()), ("NTFS", "ONE"), "{one:?}");
    assert_eq!(one.letter(), Some(format!("{l1}:")));
    assert_eq!(info.partitions[1].fs, "exFAT");
    assert_eq!(info.partitions[1].label, "TWO");
    std::fs::write(format!("{l1}:\\hello.txt"), b"hi").unwrap();
    chkdsk_clean(Path::new(&format!("{l1}:\\")));
    // Relabel and remove the letter.
    apply(&d, |l| {
        vec![
            Op::SetLabel {
                id: l.parts[0].id,
                label: "RENAMED".into(),
            },
            Op::SetLetter {
                id: l.parts[0].id,
                letter: None,
            },
        ]
    });
    let (info, ..) = read(&d);
    assert_eq!(info.partitions[0].label, "RENAMED");
    assert!(info.partitions[0].letter().is_none());
}

#[test]
#[ignore = "attaches VHDX files; run elevated on Windows with --ignored"]
fn vhdx_shrink_and_extend_keep_files() {
    let d = attach_fresh("ops-resize", 1024 * MIB);
    let dir = harness_dir().unwrap();
    let mnt = win::partition(&dir, d.name).unwrap();
    fill_dir(&mnt, 300, 100 * MIB, 5).unwrap();
    let want = Manifest::build(&mnt).unwrap();
    let (info, ..) = read(&d);
    let start = info.partitions[0].start;
    let before_len = info.partitions[0].len;
    // Shrink to 400 MiB.
    let fin = apply(&d, |l| {
        vec![Op::Resize {
            id: l.parts[0].id,
            new_len: 400 * MIB,
        }]
    });
    assert_eq!(fin.parts[0].len, 400 * MIB);
    let (info, ..) = read(&d);
    assert_eq!(info.partitions[0].len, 400 * MIB);
    let m = mounted(&info, start);
    assert!(
        want.compare(&Manifest::build(&m).unwrap()).is_empty(),
        "files changed after shrink"
    );
    chkdsk_clean(&m);
    assert!(info.partitions[0].fs_bytes.unwrap() <= 400 * MIB);
    // Extend back to the end of the disk.
    apply(&d, |l| {
        let (_, max, _) = l.resize_limits(l.parts[0].id).unwrap();
        vec![Op::Resize {
            id: l.parts[0].id,
            new_len: max,
        }]
    });
    let (info, ..) = read(&d);
    assert!(info.partitions[0].len >= before_len - MIB);
    let m = mounted(&info, start);
    assert!(
        want.compare(&Manifest::build(&m).unwrap()).is_empty(),
        "files changed after extend"
    );
    chkdsk_clean(&m);
    assert!(
        info.partitions[0].fs_bytes.unwrap() > 900 * MIB,
        "file system didn't grow: {:?}",
        info.partitions[0]
    );
    let _ = mount_dir;
}

#[test]
#[ignore = "attaches VHDX files; run elevated on Windows with --ignored"]
fn vhdx_wipe_hide_type_delete() {
    let d = attach_fresh("ops-wipe", 512 * MIB);
    apply(&d, |_| {
        vec![
            Op::Initialize { style: Style::Gpt },
            Op::Create {
                start: MIB,
                len: 64 * MIB,
                fs: FsType::Ntfs,
                label: "A".into(),
                letter: None,
                logical: false,
            },
            Op::Create {
                start: 65 * MIB,
                len: 64 * MIB,
                fs: FsType::Ntfs,
                label: "B".into(),
                letter: None,
                logical: false,
            },
        ]
    });
    apply(&d, |l| {
        vec![
            Op::Wipe {
                id: Some(l.parts[0].id),
                method: WipeMethod::Zero,
            },
            Op::SetHidden {
                id: l.parts[1].id,
                hidden: true,
            },
            Op::SetType {
                id: l.parts[1].id,
                ptype: PartType::Gpt(PartType::GPT_RECOVERY.into()),
            },
        ]
    });
    let mut raw = RawDisk::open_read(&d.phys).unwrap();
    let mut buf = vec![0u8; MIB as usize];
    use ferrodisk_core::io::BlockDevice;
    raw.read_at(MIB, &mut buf).unwrap();
    assert!(buf.iter().all(|&b| b == 0), "wiped partition isn't zero");
    drop(raw);
    let (info, ..) = read(&d);
    assert_eq!(info.partitions[0].fs, "Unformatted");
    assert!(info.partitions[1].hidden);
    assert_eq!(info.partitions[1].type_name, "Windows recovery");
    apply(&d, |l| vec![Op::Delete { id: l.parts[0].id }]);
    let (info, ..) = read(&d);
    assert_eq!(info.partitions.len(), 1);
    assert_eq!(info.partitions[0].start, 65 * MIB);
}

#[test]
#[ignore = "attaches VHDX files; run elevated on Windows with --ignored"]
fn vhdx_mbr_logicals_active_fat32() {
    let d = attach_fresh("ops-mbr", 512 * MIB);
    let letter = free_letter();
    apply(&d, |_| {
        vec![
            Op::Initialize { style: Style::Mbr },
            Op::Create {
                start: MIB,
                len: 100 * MIB,
                fs: FsType::Fat32,
                label: "BOOT".into(),
                letter: None,
                logical: false,
            },
            Op::Create {
                start: 102 * MIB,
                len: 100 * MIB,
                fs: FsType::Ntfs,
                label: "L5".into(),
                letter: Some(letter),
                logical: true,
            },
            Op::Create {
                start: 203 * MIB,
                len: 100 * MIB,
                fs: FsType::Ntfs,
                label: "L6".into(),
                letter: None,
                logical: true,
            },
        ]
    });
    apply(&d, |l| vec![Op::SetActive { id: l.parts[0].id }]);
    let (info, ..) = read(&d);
    assert_eq!(info.style, ferrodisk_core::model::TableStyle::Mbr);
    let nums: Vec<u32> = info.partitions.iter().map(|p| p.number).collect();
    assert_eq!(nums, [1, 5, 6]);
    assert!(info.partitions[0].active);
    assert_eq!(info.partitions[0].fs, "FAT32");
    assert_eq!(info.partitions[1].label, "L5");
    std::fs::write(format!("{letter}:\\x.bin"), vec![1u8; MIB as usize]).unwrap();
    chkdsk_clean(Path::new(&format!("{letter}:\\")));
    let _ = largest_free;
}
