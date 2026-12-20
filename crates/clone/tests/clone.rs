//! Clone on real file systems: an NTFS volume made by mkntfs with files
//! copied in by ntfscp, and a FAT32 volume made by mkfs.vfat (see
//! fixtures/make_fixtures.sh).

use ferrodisk_clone::engine::{CopyError, FromDisk, clone_disk, target_extents};
use ferrodisk_clone::plan::plan;
use ferrodisk_clone::reader::RangeReader;
use ferrodisk_clone::used::{Source, used_map};
use ferrodisk_core::guard::{Guard, Mode, SafeWriter};
use ferrodisk_core::identity::DiskIdentity;
use ferrodisk_core::io::{BlockDevice, BlockWrite, IoError, MemDisk, WriteProof};
use ferrodisk_core::manifest::TestRng;
use ferrodisk_core::plan::{FsType, Layout, Op, Style, simulate};
use ferrodisk_core::progress::{Phase, Progress};
use ferrodisk_pt::layout::{self, Table};
use ferrodisk_pt::{PartitionTable, read_table};
use std::sync::Mutex;

const MIB: u64 = 1 << 20;

fn ntfs_volume() -> MemDisk {
    MemDisk::from_fixture(include_bytes!("fixtures/ntfs-files.fdfx")).unwrap()
}

fn progress() -> Mutex<Progress> {
    Mutex::new(Progress::new(vec![Phase {
        name: "Cloning".into(),
        weight: 1.0,
    }]))
}

#[test]
fn ntfs_used_map_matches_ntfsinfo() {
    let mut v = ntfs_volume();
    let len = v.len();
    let m = used_map(&mut v, 0, len);
    let free: u64 = include_str!("fixtures/ntfs-files.free").trim().parse().unwrap();
    let Source::NtfsBitmap {
        clusters,
        used,
        cluster_size,
    } = m.source
    else {
        panic!("not read from $Bitmap: {:?}", m.source)
    };
    assert_eq!(cluster_size, 4096);
    assert_eq!(clusters - used, free, "free clusters agree with ntfsinfo");
    // Every nonzero sector of the volume is inside a used range.
    let b = v.bytes();
    for s in (0..b.len()).step_by(512) {
        if b[s..s + 512].iter().any(|&x| x != 0) {
            let o = s as u64;
            assert!(
                m.ranges.iter().any(|&(a, n)| o >= a && o < a + n),
                "data at byte {o} isn't in the used map"
            );
        }
    }
    assert!(m.bytes() < len / 2, "most of the volume is skipped");
}

#[test]
fn fat32_used_map_follows_the_fat() {
    let mut v = MemDisk::from_fixture(include_bytes!("fixtures/fat32.fdfx")).unwrap();
    let len = v.len();
    let m = used_map(&mut v, 0, len);
    let Source::Fat32 { used, .. } = m.source else {
        panic!("{:?}", m.source)
    };
    assert_eq!(used, 1, "a fresh volume uses only the root directory's cluster");
    // Mark clusters 5..=9 as a file's chain in the first FAT.
    let b = v.bytes().to_vec();
    let reserved = u16::from_le_bytes([b[14], b[15]]) as u64;
    let fat = reserved * 512;
    for c in 5u64..=9 {
        let next: u32 = if c == 9 { 0x0FFF_FFFF } else { c as u32 + 1 };
        v.poke(fat + c * 4, &next.to_le_bytes());
    }
    let m = used_map(&mut v, 0, len);
    let Source::Fat32 { used, .. } = m.source else {
        panic!()
    };
    assert_eq!(used, 6);
}

/// A GPT source disk: partition 1 is the NTFS fixture, partition 2 random
/// bytes (copied whole), partition 3 recovery-typed random bytes.
fn source_disk(last_is_data: bool) -> (MemDisk, Layout) {
    let size = 64 * MIB;
    let mut l = Layout {
        disk_number: 1,
        size,
        sector: 512,
        style: Style::Gpt,
        parts: vec![],
        next_id: 1,
        letters_elsewhere: vec![],
        protected: None,
    };
    for (s, n, fs) in [(1, 8, FsType::Ntfs), (10, 6, FsType::Raw), (17, 4, FsType::Raw)] {
        l = simulate(
            &l,
            &Op::Create {
                start: s * MIB,
                len: n * MIB,
                fs,
                label: String::new(),
                letter: None,
                logical: false,
            },
        )
        .unwrap();
    }
    if last_is_data {
        l.parts.pop();
    }
    let t = layout::build(&l, &PartitionTable::None).unwrap();
    let mut bytes = vec![0u8; size as usize];
    let nt = ntfs_volume();
    bytes[MIB as usize..(MIB + nt.len()) as usize].copy_from_slice(nt.bytes());
    TestRng::new(3).fill(&mut bytes[(10 * MIB) as usize..(16 * MIB) as usize]);
    if !last_is_data {
        TestRng::new(4).fill(&mut bytes[(17 * MIB) as usize..(21 * MIB) as usize]);
    }
    let mut d = MemDisk::from_bytes(bytes, 512);
    let id = DiskIdentity::memory(&mut d).unwrap();
    let tok = Guard::new(Mode::Normal)
        .authorize(&id, &t.extents(), "setup")
        .unwrap();
    let mut w = SafeWriter::open(d, tok, &id).unwrap();
    if let Table::Gpt(g) = &t {
        g.write(&mut w).unwrap();
    }
    let d = w.finish().unwrap();
    // Read it back the way the app would.
    for p in &mut l.parts {
        p.orig = Some((p.start, p.len));
    }
    (d, l)
}

fn target_writer<D: BlockWrite>(mut d: D, p: &ferrodisk_clone::plan::ClonePlan) -> SafeWriter<D> {
    let id = DiskIdentity::memory(&mut d).unwrap();
    let tok = Guard::new(Mode::Normal)
        .authorize(&id, &target_extents(p), "clone")
        .unwrap();
    SafeWriter::open(d, tok, &id).unwrap()
}

#[test]
fn clone_to_a_larger_disk_keeps_data_and_gets_new_ids() {
    let (mut src, layout) = source_disk(true);
    let src_table = read_table(&mut src).unwrap();
    let p = plan(&layout, 128 * MIB, 512, 0, true).unwrap();
    // The last partition is Raw, not NTFS, so nothing grows.
    assert_eq!(p.grown, None);
    let mut w = target_writer(MemDisk::new(128 * MIB, 512), &p);
    let reports = clone_disk(
        &mut FromDisk(&mut src),
        &src_table,
        &p,
        &mut w,
        &progress(),
        &mut || false,
    )
    .unwrap();
    let mut dst = w.finish().unwrap();
    assert_eq!(reports.len(), 2);
    assert!(matches!(reports[0].how, Source::NtfsBitmap { .. }));
    assert!(matches!(reports[1].how, Source::Whole(_)));
    // Same places, new GUIDs.
    let (PartitionTable::Gpt(a), PartitionTable::Gpt(b)) = (src_table, read_table(&mut dst).unwrap()) else {
        panic!()
    };
    assert_ne!(a.gpt.disk_guid, b.gpt.disk_guid);
    let pa: Vec<_> = a.gpt.entries.iter().filter(|e| !e.is_empty()).collect();
    let pb: Vec<_> = b.gpt.entries.iter().filter(|e| !e.is_empty()).collect();
    assert_eq!(pa.len(), pb.len());
    for (x, y) in pa.iter().zip(&pb) {
        assert_eq!((x.first_lba, x.last_lba), (y.first_lba, y.last_lba));
        assert_ne!(x.unique_guid, y.unique_guid);
    }
    // Raw partition: every byte. NTFS: every used range, and it still parses.
    let (s, e) = ((10 * MIB) as usize, (16 * MIB) as usize);
    assert!(src.bytes()[s..e] == dst.bytes()[s..e]);
    let m = used_map(&mut src, MIB, 8 * MIB);
    for (o, n) in m.ranges {
        let (o, n) = ((MIB + o) as usize, n as usize);
        assert!(
            src.bytes()[o..o + n] == dst.bytes()[o..o + n],
            "NTFS range at {o} differs"
        );
    }
    let mut rd = RangeReader::new(&mut dst, MIB, 8 * MIB);
    let fs = ntfs::Ntfs::new(&mut rd).unwrap();
    let name = fs.volume_name(&mut rd).unwrap().unwrap();
    assert_eq!(name.name().to_string_lossy(), "FDCLONE");
}

#[test]
fn ntfs_last_partition_grows_on_a_larger_disk() {
    let (_, mut layout) = source_disk(true);
    layout.parts.pop(); // only the NTFS partition
    let p = plan(&layout, 128 * MIB, 512, 0, true).unwrap();
    assert_eq!(p.grown, Some(layout.parts[0].id));
    assert!(p.target.parts[0].len > 100 * MIB);
}

/// Stores one byte wrong on one write.
#[derive(Debug)]
struct Lying(MemDisk, u64);
impl BlockDevice for Lying {
    fn len(&self) -> u64 {
        self.0.len()
    }
    fn logical_sector_size(&self) -> u32 {
        512
    }
    fn read_at(&mut self, o: u64, b: &mut [u8]) -> Result<(), IoError> {
        self.0.read_at(o, b)
    }
}
impl BlockWrite for Lying {
    fn write_at(&mut self, p: &WriteProof, o: u64, b: &[u8]) -> Result<(), IoError> {
        let mut v = b.to_vec();
        if o == self.1 {
            v[100] ^= 1;
        }
        self.0.write_at(p, o, &v)
    }
    fn flush(&mut self, p: &WriteProof) -> Result<(), IoError> {
        self.0.flush(p)
    }
}

#[test]
fn a_bad_write_on_the_target_is_caught() {
    let (mut src, layout) = source_disk(false);
    let src_table = read_table(&mut src).unwrap();
    let p = plan(&layout, 64 * MIB, 512, 0, false).unwrap();
    let mut w = target_writer(Lying(MemDisk::new(64 * MIB, 512), 10 * MIB), &p);
    let r = clone_disk(
        &mut FromDisk(&mut src),
        &src_table,
        &p,
        &mut w,
        &progress(),
        &mut || false,
    );
    assert!(
        matches!(r, Err(CopyError::VerifyFailed { offset: 0, .. })),
        "{r:?}"
    );
}

/// A snapshot device a few sectors shorter than its partition: the tail
/// is read from the disk.
#[test]
fn a_short_snapshot_device_is_topped_up_from_the_disk() {
    use ferrodisk_clone::engine::Sources;
    struct Short<'a> {
        disk: &'a mut MemDisk,
        snap: MemDisk,
    }
    impl Sources for Short<'_> {
        fn source(&mut self, id: u32, off: u64, _len: u64) -> (&mut dyn BlockDevice, u64) {
            if id == 2 {
                (&mut self.snap, 0)
            } else {
                (self.disk, off)
            }
        }
        fn disk(&mut self) -> &mut dyn BlockDevice {
            self.disk
        }
    }
    let (mut src, layout) = source_disk(true);
    let src_table = read_table(&mut src).unwrap();
    // Partition 2 (10..16 MiB) as a snapshot missing its last 8 sectors.
    let snap = MemDisk::from_bytes(
        src.bytes()[(10 * MIB) as usize..(16 * MIB - 4096) as usize].to_vec(),
        512,
    );
    let p = plan(&layout, 64 * MIB, 512, 0, false).unwrap();
    let mut w = target_writer(MemDisk::new(64 * MIB, 512), &p);
    clone_disk(
        &mut Short { disk: &mut src, snap },
        &src_table,
        &p,
        &mut w,
        &progress(),
        &mut || false,
    )
    .unwrap();
    let dst = w.finish().unwrap();
    let (s, e) = ((10 * MIB) as usize, (16 * MIB) as usize);
    assert!(src.bytes()[s..e] == dst.bytes()[s..e]);
}
