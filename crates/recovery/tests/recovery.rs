//! Recovery on a real NTFS volume (made by mkntfs, files copied in by
//! ntfscp): a partition whose table entry is gone, one whose first sector
//! is also wiped, and a deleted file.

use ferrodisk_core::guard::{Guard, Mode, SafeWriter};
use ferrodisk_core::identity::DiskIdentity;
use ferrodisk_core::io::{BlockDevice, MemDisk};
use ferrodisk_core::journal::{Journal, MemStore};
use ferrodisk_core::plan::{FsType, Layout, Op, PlanPart, Style};
use ferrodisk_core::progress::{Phase, Progress};
use ferrodisk_core::queue::PendingQueue;
use ferrodisk_fs::exec::{self, ExecError, Volumes};
use ferrodisk_pt::layout::{self, Table};
use ferrodisk_pt::{PartitionTable, read_table};
use ferrodisk_recovery::scan::{Depth, scan};
use ferrodisk_recovery::undelete;
use std::sync::Mutex;
use std::time::Duration;

const MIB: u64 = 1 << 20;
const AT: u64 = 2 * MIB + 63 * 512; // an old, unaligned start

fn volume() -> MemDisk {
    MemDisk::from_fixture(include_bytes!("../../clone/tests/fixtures/ntfs-files.fdfx")).unwrap()
}

/// A GPT disk whose table lists nothing, with the NTFS volume at `AT`.
fn lost_disk() -> MemDisk {
    let size = 32 * MIB;
    let l = Layout {
        disk_number: 1,
        size,
        sector: 512,
        style: Style::Gpt,
        parts: vec![],
        next_id: 1,
        letters_elsewhere: vec![],
        protected: None,
    };
    let mut bytes = vec![0u8; size as usize];
    let v = volume();
    bytes[AT as usize..AT as usize + v.len() as usize].copy_from_slice(v.bytes());
    let mut d = MemDisk::from_bytes(bytes, 512);
    let t = layout::build(&l, &PartitionTable::None).unwrap();
    let id = DiskIdentity::memory(&mut d).unwrap();
    let tok = Guard::new(Mode::Normal)
        .authorize(&id, &t.extents(), "setup")
        .unwrap();
    let mut w = SafeWriter::open(d, tok, &id).unwrap();
    if let Table::Gpt(g) = &t {
        g.write(&mut w).unwrap();
    }
    w.finish().unwrap()
}

#[test]
fn deep_scan_finds_a_partition_with_no_table_entry() {
    let mut d = lost_disk();
    // Quick looks only at MiB boundaries and sector 63: it misses this one.
    assert!(
        scan(&mut d, Depth::Quick, &[], Duration::from_secs(30))
            .found
            .is_empty()
    );
    // Deep looks at every sector.
    let r = scan(&mut d, Depth::Deep, &[], Duration::from_secs(30));
    assert!(!r.partial);
    assert_eq!(r.found.len(), 1, "{:?}", r.found);
    let f = &r.found[0];
    assert_eq!(
        (f.start, f.len, f.fs, f.verified),
        (AT, 8 * MIB, FsType::Ntfs, true)
    );
}

#[test]
fn found_from_the_backup_when_the_first_sector_is_wiped() {
    let mut d = lost_disk();
    d.poke(AT, &[0u8; 512]);
    let r = scan(&mut d, Depth::Deep, &[], Duration::from_secs(30));
    assert_eq!(r.found.len(), 1, "{:?}", r.found);
    assert_eq!(r.found[0].start, AT);
    assert!(r.found[0].how.contains("backup"));
}

struct NoVolumes;
impl Volumes for NoVolumes {
    fn take_offline(&mut self, _: &PlanPart) -> Result<(), ExecError> {
        Ok(())
    }
    fn rescan(&mut self) -> Result<(), ExecError> {
        Ok(())
    }
    fn format(&mut self, _: &PlanPart) -> Result<(), ExecError> {
        panic!("restore must not format")
    }
    fn set_label(&mut self, _: &PlanPart) -> Result<(), ExecError> {
        Ok(())
    }
    fn set_letter(&mut self, _: &PlanPart, _: Option<char>) -> Result<(), ExecError> {
        Ok(())
    }
    fn shrink_fs(&mut self, _: &PlanPart, _: u64) -> Result<(), ExecError> {
        Ok(())
    }
    fn extend_fs(&mut self, _: &PlanPart) -> Result<(), ExecError> {
        Ok(())
    }
}

#[test]
fn restoring_puts_the_entry_back_and_leaves_the_data() {
    let mut d = lost_disk();
    let before = d.clone();
    let f = scan(&mut d, Depth::Deep, &[], Duration::from_secs(30))
        .found
        .remove(0);
    let table = read_table(&mut d).unwrap();
    let base = Layout {
        disk_number: 1,
        size: d.len(),
        sector: 512,
        style: Style::Gpt,
        parts: vec![],
        next_id: 1,
        letters_elsewhere: vec![],
        protected: None,
    };
    let mut q = PendingQueue::new(base, 1);
    q.push(Op::Restore {
        start: f.start,
        len: f.len,
        fs: f.fs,
    })
    .unwrap();
    let id = DiskIdentity::memory(&mut d).unwrap();
    let tok = Guard::new(Mode::Normal)
        .authorize(&id, &exec::plan_extents(&q), &q.plan_id())
        .unwrap();
    let mut w = SafeWriter::open(d, tok, &id).unwrap();
    let p = Mutex::new(Progress::new(vec![Phase {
        name: "Applying".into(),
        weight: 1.0,
    }]));
    exec::apply(
        &q,
        &table,
        &mut w,
        &mut NoVolumes,
        &mut Journal::open(MemStore::default()),
        &p,
    )
    .unwrap();
    let mut d = w.finish().unwrap();
    let PartitionTable::Gpt(g) = read_table(&mut d).unwrap() else {
        panic!()
    };
    let e = g.gpt.entries.iter().find(|e| !e.is_empty()).unwrap();
    assert_eq!((e.first_lba * 512, (e.last_lba + 1) * 512), (AT, AT + 8 * MIB));
    let (s, n) = (AT as usize, (8 * MIB) as usize);
    assert!(
        d.bytes()[s..s + n] == before.bytes()[s..s + n],
        "the volume's data is untouched"
    );
}

#[test]
fn a_deleted_file_is_listed_and_its_data_comes_back() {
    let mut v = volume();
    let len = v.len();
    // Find a.bin's record while it is still in use, and its data.
    let (record, original) = {
        let mut rd = ferrodisk_clone::reader::RangeReader::new(&mut v, 0, len);
        let fs = ntfs::Ntfs::new(&mut rd).unwrap();
        let mut found = None;
        for n in 24..400 {
            if let Ok(f) = fs.file(&mut rd, n)
                && let Some(Ok(name)) = f.name(&mut rd, None, None)
                && name.name().to_string_lossy() == "a.bin"
            {
                found = Some((
                    n,
                    fs.mft_position().value().unwrap().get() + n * fs.file_record_size() as u64,
                ));
            }
        }
        let (n, at) = found.expect("a.bin in the MFT");
        let mut data = Vec::new();
        undelete::recover(&mut v, 0, len, n, &mut data).unwrap();
        assert_eq!(data.len(), 40000);
        // "Delete" it the way NTFS does to the record: clear IN_USE.
        let mut flags = [0u8; 2];
        let mut sec = vec![0u8; 512];
        v.read_at(at, &mut sec).unwrap();
        flags.copy_from_slice(&sec[22..24]);
        let f = u16::from_le_bytes(flags) & !1;
        v.poke(at + 22, &f.to_le_bytes());
        (n, data)
    };
    let list = undelete::list(&mut v, 0, len).unwrap();
    let d = list
        .iter()
        .find(|d| d.record == record)
        .expect("listed as deleted");
    assert_eq!((d.name.as_str(), d.size, d.is_dir), ("a.bin", 40000, false));
    assert!(!list.iter().any(|d| d.name == "b.bin"), "b.bin isn't deleted");
    let mut back = Vec::new();
    undelete::recover(&mut v, 0, len, record, &mut back).unwrap();
    assert!(back == original);
}
