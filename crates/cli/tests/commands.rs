//! The command line on disk images and folders.

use ferrodisk_core::guard::{Guard, Mode, SafeWriter};
use ferrodisk_core::identity::DiskIdentity;
use ferrodisk_core::io::{FileDisk, MemDisk};
use ferrodisk_core::plan::{FsType, Layout, Op, Style, simulate};
use ferrodisk_pt::PartitionTable;
use ferrodisk_pt::layout::{self, Table};
use std::path::{Path, PathBuf};
use std::process::Command;

const MIB: u64 = 1 << 20;

fn fd() -> Command {
    Command::new(env!("CARGO_BIN_EXE_ferrodisk"))
}

/// Writes a 64 MiB image with the NTFS volume (from the clone tests) at
/// 1 MiB, listed in a GPT table if `listed`.
fn image(dir: &Path, name: &str, listed: bool) -> PathBuf {
    // Made inside a harness folder (the guard allows nothing else), then
    // moved where the test wants it.
    let setup = dir.join("ferrodisk-harness").join(".setup");
    std::fs::create_dir_all(&setup).unwrap();
    let path = setup.join(name);
    let v = MemDisk::from_fixture(include_bytes!("../../clone/tests/fixtures/ntfs-files.fdfx")).unwrap();
    let mut l = Layout {
        disk_number: 1,
        size: 64 * MIB,
        sector: 512,
        style: Style::Gpt,
        parts: vec![],
        next_id: 1,
        letters_elsewhere: vec![],
        protected: None,
    };
    if listed {
        l = simulate(
            &l,
            &Op::Create {
                start: MIB,
                len: 8 * MIB,
                fs: FsType::Ntfs,
                label: String::new(),
                letter: None,
                logical: false,
            },
        )
        .unwrap();
    }
    let t = layout::build(&l, &PartitionTable::None).unwrap();
    let mut d = FileDisk::create(&path, 64 * MIB, 512).unwrap();
    let id = DiskIdentity::image_file(&mut d, path.clone()).unwrap();
    let mut ext = t.extents();
    ext.push(ferrodisk_core::guard::Extent::new(MIB, 8 * MIB));
    let tok = Guard::new(Mode::Normal).authorize(&id, &ext, "setup").unwrap();
    let mut w = SafeWriter::open(d, tok, &id).unwrap();
    if let Table::Gpt(g) = &t {
        g.write(&mut w).unwrap();
    }
    w.write_at(MIB, v.bytes()).unwrap();
    w.finish().unwrap();
    let dest = dir.join(name);
    std::fs::rename(&path, &dest).unwrap();
    dest
}

fn run(c: &mut Command) -> (bool, String) {
    let o = c.output().unwrap();
    (
        o.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        ),
    )
}

#[test]
fn plan_shows_then_applies_a_move_on_a_harness_image() {
    let d = tempfile::tempdir().unwrap();
    let h = d.path().join("ferrodisk-harness");
    std::fs::create_dir_all(&h).unwrap();
    let img = image(&h, "disk.img", true);
    let ops = h.join("ops.json");
    std::fs::write(&ops, br#"[{"Move":{"id":1,"new_start":16777216}}]"#).unwrap();
    let before = std::fs::read(&img).unwrap();
    let (ok, out) = run(fd().args(["plan", "--image"]).arg(&img).arg("--ops").arg(&ops));
    assert!(ok, "{out}");
    assert!(
        out.contains("Move partition 1") && out.contains("Nothing was written"),
        "{out}"
    );
    assert!(
        std::fs::read(&img).unwrap() == before,
        "a plan without --apply writes nothing"
    );
    let log = h.join("log.txt");
    let (ok, out) = run(fd()
        .args(["plan", "--image"])
        .arg(&img)
        .arg("--ops")
        .arg(&ops)
        .arg("--apply")
        .arg("--journal")
        .arg(d.path().join("j.fdj"))
        .arg("--log")
        .arg(&log));
    assert!(ok, "{out}");
    let (ok, out) = run(fd().args(["list", "--json", "--image"]).arg(&img));
    assert!(ok, "{out}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["disks"][0]["partitions"][0]["start"], 16 * MIB);
    assert_eq!(v["disks"][0]["partitions"][0]["fs"], "NTFS");
    assert!(std::fs::read_to_string(&log).unwrap().contains("applying"));
}

#[test]
fn apply_outside_the_harness_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let img = image(d.path(), "elsewhere.img", true);
    let ops = d.path().join("ops.json");
    std::fs::write(&ops, br#"[{"Move":{"id":1,"new_start":16777216}}]"#).unwrap();
    let before = std::fs::read(&img).unwrap();
    let (ok, out) = run(fd()
        .args(["plan", "--image"])
        .arg(&img)
        .arg("--ops")
        .arg(&ops)
        .arg("--apply")
        .arg("--journal")
        .arg(d.path().join("j.fdj")));
    assert!(!ok, "{out}");
    assert!(std::fs::read(&img).unwrap() == before);
}

#[test]
fn scan_finds_a_lost_partition() {
    let d = tempfile::tempdir().unwrap();
    let img = image(d.path(), "lost.img", false);
    let (ok, out) = run(fd().args(["scan", "--image"]).arg(&img));
    assert!(ok, "{out}");
    assert!(
        out.contains("NTFS at byte 1048576, 8388608 bytes") && out.contains("MFT opens"),
        "{out}"
    );
}

#[test]
fn space_and_dupes_on_a_folder() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("a.bin"), vec![7u8; 3000]).unwrap();
    std::fs::write(d.path().join("b.bin"), vec![7u8; 3000]).unwrap();
    let (ok, out) = run(fd().arg("space").arg(d.path()));
    assert!(ok && out.contains("6000 bytes in 2 files"), "{out}");
    let (ok, out) = run(fd().arg("dupes").arg(d.path()));
    assert!(ok && out.contains("2 copies of 3000 bytes"), "{out}");
}
