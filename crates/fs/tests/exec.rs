//! Applying plans to an in-memory disk full of data: the table on disk
//! matches the plan, and every partition the plan didn't destroy keeps
//! every byte.

use ferrodisk_core::fault::FaultyDisk;
use ferrodisk_core::guard::{Guard, Mode, SafeWriter};
use ferrodisk_core::identity::DiskIdentity;
use ferrodisk_core::io::{BlockDevice, BlockWrite, IoError, MemDisk, WriteProof};
use ferrodisk_core::journal::{Journal, MemStore, Status};
use ferrodisk_core::manifest::TestRng;
use ferrodisk_core::plan::{FsType, Layout, Op, PartId, PlanPart, Style, WipeMethod, simulate};
use ferrodisk_core::progress::{Phase, Progress};
use ferrodisk_core::queue::PendingQueue;
use ferrodisk_fs::exec::{self, ExecError, Volumes};
use ferrodisk_fs::inventory::{OsDisk, OsVolume, describe};
use ferrodisk_pt::layout;
use ferrodisk_pt::{PartitionTable, read_table};
use proptest::prelude::*;
use std::sync::Mutex;

const MIB: u64 = 1 << 20;
const SIZE: u64 = 64 * MIB;

#[derive(Default, Debug)]
struct FakeVolumes {
    calls: Vec<String>,
}

impl Volumes for FakeVolumes {
    fn take_offline(&mut self, p: &PlanPart) -> Result<(), ExecError> {
        self.calls.push(format!("offline {}", p.id));
        Ok(())
    }
    fn rescan(&mut self) -> Result<(), ExecError> {
        self.calls.push("rescan".into());
        Ok(())
    }
    fn format(&mut self, p: &PlanPart) -> Result<(), ExecError> {
        self.calls.push(format!("format {} {:?}", p.id, p.fs));
        Ok(())
    }
    fn set_label(&mut self, p: &PlanPart) -> Result<(), ExecError> {
        self.calls.push(format!("label {}", p.id));
        Ok(())
    }
    fn set_letter(&mut self, p: &PlanPart, _old: Option<char>) -> Result<(), ExecError> {
        self.calls.push(format!("letter {}", p.id));
        Ok(())
    }
    fn shrink_fs(&mut self, p: &PlanPart, _n: u64) -> Result<(), ExecError> {
        self.calls.push(format!("shrink {}", p.id));
        Ok(())
    }
    fn extend_fs(&mut self, p: &PlanPart) -> Result<(), ExecError> {
        self.calls.push(format!("extend {}", p.id));
        Ok(())
    }
}

fn progress() -> Mutex<Progress> {
    Mutex::new(Progress::new(vec![
        Phase {
            name: "Applying".into(),
            weight: 1.0,
        },
        Phase {
            name: "Wiping".into(),
            weight: 1.0,
        },
    ]))
}

/// 64 MiB of random bytes, made once.
fn noise() -> &'static [u8] {
    static N: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    N.get_or_init(|| {
        let mut bytes = vec![0u8; SIZE as usize];
        TestRng::new(77).fill(&mut bytes);
        bytes
    })
}

/// A disk full of random bytes with a table for `parts` (start MiB, len MiB).
fn data_disk(style: Style, parts: &[(u64, u64, bool)], seed: u64) -> MemDisk {
    let mut bytes = noise().to_vec();
    bytes[..8].copy_from_slice(&seed.to_le_bytes());
    let mut d = MemDisk::from_bytes(bytes, 512);
    let mut l = Layout {
        disk_number: 1,
        size: SIZE,
        sector: 512,
        style,
        parts: vec![],
        next_id: 1,
        letters_elsewhere: vec![],
        protected: None,
    };
    for &(s, n, logical) in parts {
        l = simulate(
            &l,
            &Op::Create {
                start: s * MIB,
                len: n * MIB,
                fs: FsType::Ntfs,
                label: String::new(),
                letter: None,
                logical,
            },
        )
        .unwrap();
    }
    let t = layout::build(&l, &PartitionTable::None).unwrap();
    let id = DiskIdentity::memory(&mut d).unwrap();
    let tok = Guard::new(Mode::Normal)
        .authorize(&id, &t.extents(), "setup")
        .unwrap();
    let mut w = SafeWriter::open(d, tok, &id).unwrap();
    match &t {
        layout::Table::Gpt(g) => g.write(&mut w).unwrap(),
        layout::Table::Mbr(m) => m.write(&mut w).unwrap(),
        layout::Table::None => {}
    }
    w.finish().unwrap()
}

/// Reads the disk back the way the app does, with every NTFS volume
/// mounted (so hibernation is known) and 1 MiB used.
fn read_layout(d: &mut MemDisk) -> (Layout, PartitionTable) {
    let table = read_table(d).unwrap();
    let vols = table
        .partitions()
        .iter()
        .enumerate()
        .map(|(i, p)| OsVolume {
            offset: p.start,
            mounts: vec![format!("{}:\\", (b'E' + i as u8) as char)],
            fs: "NTFS".into(),
            total: Some(p.len),
            free: Some(p.len.saturating_sub(MIB)),
            ..Default::default()
        })
        .collect();
    let info = describe(
        d,
        &OsDisk {
            number: 1,
            volumes: vols,
            ..Default::default()
        },
    );
    (Layout::from_disk(&info, vec!['C']), table)
}

fn run(
    d: MemDisk,
    q: &PendingQueue,
    table: &PartitionTable,
) -> (Result<Layout, ExecError>, MemDisk, FakeVolumes) {
    let mut d = d;
    let id = DiskIdentity::memory(&mut d).unwrap();
    let tok = Guard::new(Mode::Normal)
        .authorize(&id, &exec::plan_extents(q), &q.plan_id())
        .unwrap();
    let mut w = SafeWriter::open(d, tok, &id).unwrap();
    let mut vols = FakeVolumes::default();
    let mut j = Journal::open(MemStore::default());
    let r = exec::apply(q, table, &mut w, &mut vols, &mut j, &progress());
    if r.is_ok() {
        assert_eq!(j.latest().unwrap().status, Status::Finished);
    }
    (r, w.finish().unwrap(), vols)
}

/// Every byte of partitions the plan kept (not deleted, wiped or
/// formatted, and not moved) is unchanged.
fn assert_kept(before: &MemDisk, after: &MemDisk, base: &Layout, ops: &[Op], fin: &Layout) {
    let destroyed: Vec<PartId> = ops
        .iter()
        .filter_map(|o| match o {
            Op::Delete { id } | Op::Format { id, .. } | Op::Wipe { id: Some(id), .. } => Some(*id),
            _ => None,
        })
        .collect();
    if ops.iter().any(|o| matches!(o, Op::Wipe { id: None, .. })) {
        return;
    }
    for p in &base.parts {
        if destroyed.contains(&p.id) {
            continue;
        }
        let Some(q) = fin.parts.iter().find(|q| q.id == p.id) else {
            continue;
        };
        // A shrink part-way through the plan cuts the data that is kept,
        // even if the partition grows again later.
        let mut keep = p.len.min(q.len);
        let mut cur = base.clone();
        for op in ops {
            cur = simulate(&cur, op).expect("queued ops simulate");
            if let Ok(x) = cur.part(p.id) {
                keep = keep.min(x.len);
            }
        }
        let keep = keep as usize;
        let (s, t) = (p.start as usize, q.start as usize);
        assert!(
            before.bytes()[s..s + keep] == after.bytes()[t..t + keep],
            "partition {} lost data after {ops:?}",
            p.id
        );
    }
}

fn assert_table_matches(after: &mut MemDisk, fin: &Layout) {
    let t = read_table(after).unwrap();
    let mut got: Vec<(u64, u64)> = t.partitions().iter().map(|p| (p.start, p.len)).collect();
    let mut want: Vec<(u64, u64)> = fin.parts.iter().map(|p| (p.start, p.len)).collect();
    got.sort();
    want.sort();
    assert_eq!(got, want);
}

#[test]
fn simple_operations_apply_and_keep_other_data() {
    let disk = data_disk(Style::Gpt, &[(1, 10, false), (11, 10, false), (30, 10, false)], 1);
    let mut d = disk.clone();
    let (base, table) = read_layout(&mut d);
    let mut q = PendingQueue::new(base.clone(), 1);
    q.push(Op::Delete { id: 2 }).unwrap();
    q.push(Op::Create {
        start: 45 * MIB,
        len: 10 * MIB,
        fs: FsType::ExFat,
        label: "NEW".into(),
        letter: Some('Q'),
        logical: false,
    })
    .unwrap();
    q.push(Op::Resize {
        id: 1,
        new_len: 8 * MIB,
    })
    .unwrap();
    q.push(Op::Resize {
        id: 3,
        new_len: 14 * MIB,
    })
    .unwrap();
    q.push(Op::SetHidden { id: 3, hidden: true }).unwrap();
    q.push(Op::SetLabel {
        id: 1,
        label: "Kept".into(),
    })
    .unwrap();
    let (r, mut after, vols) = run(disk.clone(), &q, &table);
    let fin = r.unwrap();
    assert_table_matches(&mut after, &fin);
    assert_kept(&disk, &after, &base, q.ops(), &fin);
    // Shrink happens in the file system before the table; extend after.
    let pos = |s: &str| vols.calls.iter().position(|c| c == s).unwrap();
    assert!(pos("offline 2") < pos("format 4 ExFat"));
    assert!(vols.calls.contains(&"shrink 1".to_string()));
    assert!(vols.calls.contains(&"extend 3".to_string()));
    // The new partition's first MiB was cleared.
    assert!(
        after.bytes()[(45 * MIB) as usize..(46 * MIB) as usize]
            .iter()
            .all(|&b| b == 0)
    );
    // Hidden attribute written.
    let (l2, _) = read_layout(&mut after);
    assert!(l2.parts.iter().find(|p| p.start == 30 * MIB).unwrap().hidden);
}

#[test]
fn mbr_with_logicals_keeps_data() {
    let disk = data_disk(Style::Mbr, &[(1, 10, false), (12, 8, true), (22, 8, true)], 2);
    let mut d = disk.clone();
    let (base, table) = read_layout(&mut d);
    assert_eq!(base.parts.iter().filter(|p| p.logical).count(), 2);
    let mut q = PendingQueue::new(base.clone(), 1);
    q.push(Op::Create {
        start: 32 * MIB,
        len: 8 * MIB,
        fs: FsType::Ntfs,
        label: String::new(),
        letter: None,
        logical: true,
    })
    .unwrap();
    q.push(Op::SetActive { id: 1 }).unwrap();
    q.push(Op::Wipe {
        id: Some(2),
        method: WipeMethod::Dod3,
    })
    .unwrap();
    let (r, mut after, _) = run(disk.clone(), &q, &table);
    let fin = r.unwrap();
    assert_table_matches(&mut after, &fin);
    assert_kept(&disk, &after, &base, q.ops(), &fin);
    let p2 = base.part(2).unwrap();
    // DoD's last pass is random: not all zeros, not the old data.
    let wiped = &after.bytes()[p2.start as usize..p2.end() as usize];
    assert!(wiped != &disk.bytes()[p2.start as usize..p2.end() as usize]);
}

#[test]
fn interrupted_apply_is_journalled() {
    let disk = data_disk(Style::Gpt, &[(1, 10, false)], 3);
    let mut d = disk.clone();
    let (base, table) = read_layout(&mut d);
    let mut q = PendingQueue::new(base, 1);
    q.push(Op::Create {
        start: 20 * MIB,
        len: 4 * MIB,
        fs: FsType::Raw,
        label: String::new(),
        letter: None,
        logical: false,
    })
    .unwrap();
    q.push(Op::Create {
        start: 30 * MIB,
        len: 4 * MIB,
        fs: FsType::Raw,
        label: String::new(),
        letter: None,
        logical: false,
    })
    .unwrap();
    let mut d = disk.clone();
    let id = DiskIdentity::memory(&mut d).unwrap();
    let tok = Guard::new(Mode::Normal)
        .authorize(&id, &exec::plan_extents(&q), "p")
        .unwrap();
    // Power cut after a few writes, during the second operation.
    let faulty = FaultyDisk::new(d, 7, true);
    let mut w = SafeWriter::open(faulty, tok, &id).unwrap();
    let mut j = Journal::open(MemStore::default());
    let r = exec::apply(
        &q,
        &table,
        &mut w,
        &mut FakeVolumes::default(),
        &mut j,
        &progress(),
    );
    assert!(r.is_err());
    let s = j.latest().unwrap();
    assert_eq!(s.status, Status::Running);
    assert_eq!(s.plan_id, q.plan_id());
    // The disk still has a readable table: the old one or the new one.
    let mut after = w.device().clone().into_inner();
    assert!(read_table(&mut after).is_ok());
    let _ = after.len();
}

fn arb_op() -> impl Strategy<Value = Op> {
    let id = 1u32..8;
    prop_oneof![
        3 => (1u64..60, 1u64..12, any::<bool>()).prop_map(|(s, n, logical)| Op::Create {
            start: s * MIB, len: n * MIB, fs: FsType::Ntfs, label: String::new(), letter: None, logical
        }),
        2 => id.clone().prop_map(|id| Op::Delete { id }),
        2 => (id.clone(), 2u64..20).prop_map(|(id, n)| Op::Resize { id, new_len: n * MIB }),
        1 => id.clone().prop_map(|id| Op::SetActive { id }),
        1 => (id.clone(), any::<bool>()).prop_map(|(id, hidden)| Op::SetHidden { id, hidden }),
        1 => id.clone().prop_map(|id| Op::Format { id, fs: FsType::Fat32, label: String::new() }),
        1 => id.clone().prop_map(|id| Op::Wipe { id: Some(id), method: WipeMethod::Zero }),
        3 => (id.clone(), 1u64..60).prop_map(|(id, s)| Op::Move { id, new_start: s * MIB }),
        1 => (id, any::<bool>()).prop_map(|(id, logical)| Op::SetLogical { id, logical }),
        1 => prop_oneof![Just(Style::Gpt), Just(Style::Mbr)].prop_map(|to| Op::ConvertStyle { to }),
    ]
}

/// Applies `q` with power cuts after the given numbers of writes, resuming
/// from the journal after each, the way the app does after a restart.
fn run_with_cuts(
    disk: MemDisk,
    q: &PendingQueue,
    table: &PartitionTable,
    cuts: &[(u64, bool)],
) -> (Layout, MemDisk) {
    let mut d = disk;
    let mut store = MemStore::default();
    let mut first = true;
    let mut cuts = cuts.iter();
    loop {
        let id = DiskIdentity::memory(&mut d).unwrap();
        let mut j = Journal::open(&mut store);
        let (base, ops, plan) = match exec::interrupted(&mut j) {
            Some(s) if !first => (s.base.clone().unwrap(), s.ops.clone(), s.plan_id.clone()),
            _ => (q.base().clone(), q.ops().to_vec(), q.plan_id()),
        };
        let tok = Guard::new(Mode::Normal)
            .authorize(&id, &exec::plan_extents_for(&base, &ops), &plan)
            .unwrap();
        // A cut in the middle of an EBR chain rewrite can leave the table
        // unreadable; resume then rebuilds it from the journal.
        let now = if first {
            Some(table.clone())
        } else {
            read_table(&mut d).ok()
        };
        let cut = cuts.next();
        let dev = FaultyDisk::new(d, cut.map_or(u64::MAX, |c| c.0), cut.is_some_and(|c| c.1));
        let mut w = SafeWriter::open(dev, tok, &id).unwrap();
        let mut vols = FakeVolumes::default();
        let r = if first {
            exec::apply(q, now.as_ref().unwrap(), &mut w, &mut vols, &mut j, &progress())
        } else {
            exec::resume(now.as_ref(), &mut w, &mut vols, &mut j, &progress())
        };
        d = w.device().clone().into_inner();
        match r {
            Ok(fin) => return (fin, d),
            Err(e) => {
                assert!(cut.is_some(), "failed without a power cut: {e}");
                if exec::interrupted(&mut j).is_none() {
                    // The cut came before the first journal record: start
                    // again from the top.
                    first = true;
                    continue;
                }
                first = false;
            }
        }
    }
}

#[test]
fn move_partitions_both_ways() {
    let disk = data_disk(
        Style::Gpt,
        &[(1, 10, false), (20, 10, false), (40, 10, false)],
        11,
    );
    let mut d = disk.clone();
    let (base, table) = read_layout(&mut d);
    let mut q = PendingQueue::new(base.clone(), 1);
    // Overlapping move left, a far move right, and an overlapping right.
    q.push(Op::Move {
        id: 2,
        new_start: 15 * MIB,
    })
    .unwrap();
    q.push(Op::Move {
        id: 3,
        new_start: 52 * MIB,
    })
    .unwrap();
    q.push(Op::Move {
        id: 1,
        new_start: 3 * MIB,
    })
    .unwrap();
    let (r, mut after, vols) = run(disk.clone(), &q, &table);
    let fin = r.unwrap();
    assert_table_matches(&mut after, &fin);
    assert_kept(&disk, &after, &base, q.ops(), &fin);
    // Each move took the volume offline and parked it before copying.
    assert!(vols.calls.iter().filter(|c| c.starts_with("offline")).count() >= 3);
    // GUIDs kept.
    let (l2, _) = read_layout(&mut after);
    for p in &base.parts {
        assert!(
            l2.parts.iter().any(|x| x.uid == p.uid),
            "GUID of {} changed",
            p.id
        );
    }
}

/// Refuses the first `refusals` writes that land in `[lo, hi)` with
/// "access denied", as Windows does while a volume there has a mounted
/// file system.
#[derive(Debug, Clone)]
struct RefusingDisk {
    inner: MemDisk,
    lo: u64,
    hi: u64,
    refusals: u32,
}

impl BlockDevice for RefusingDisk {
    fn len(&self) -> u64 {
        self.inner.len()
    }
    fn logical_sector_size(&self) -> u32 {
        self.inner.logical_sector_size()
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), IoError> {
        self.inner.read_at(offset, buf)
    }
}

impl BlockWrite for RefusingDisk {
    fn write_at(&mut self, proof: &WriteProof, offset: u64, buf: &[u8]) -> Result<(), IoError> {
        let end = offset + buf.len() as u64;
        if self.refusals > 0 && offset < self.hi && end > self.lo {
            self.refusals -= 1;
            return Err(IoError::Os {
                context: "write memory".into(),
                source: std::io::Error::from(std::io::ErrorKind::PermissionDenied),
            });
        }
        self.inner.write_at(proof, offset, buf)
    }
    fn flush(&mut self, proof: &WriteProof) -> Result<(), IoError> {
        self.inner.flush(proof)
    }
}

fn run_refusing(
    disk: &MemDisk,
    q: &PendingQueue,
    table: &PartitionTable,
    lo: u64,
    hi: u64,
    refusals: u32,
) -> (Result<Layout, ExecError>, MemDisk, FakeVolumes) {
    let mut d = disk.clone();
    let id = DiskIdentity::memory(&mut d).unwrap();
    let tok = Guard::new(Mode::Normal)
        .authorize(&id, &exec::plan_extents(q), &q.plan_id())
        .unwrap();
    let dev = RefusingDisk {
        inner: d,
        lo,
        hi,
        refusals,
    };
    let mut w = SafeWriter::open(dev, tok, &id).unwrap();
    let mut vols = FakeVolumes::default();
    let mut j = Journal::open(MemStore::default());
    let r = exec::apply(q, table, &mut w, &mut vols, &mut j, &progress());
    (r, w.finish().unwrap().inner, vols)
}

#[test]
fn move_locks_the_volume_again_when_a_write_is_refused() {
    let disk = data_disk(Style::Gpt, &[(1, 10, false), (20, 10, false)], 13);
    let mut d = disk.clone();
    let (base, table) = read_layout(&mut d);
    let mut q = PendingQueue::new(base.clone(), 1);
    // An overlapping move right: the first chunks written land inside the
    // partition's old place, where the refused writes are (past its boot
    // sector, which the move blanks while the volume is still locked).
    q.push(Op::Move {
        id: 2,
        new_start: 24 * MIB,
    })
    .unwrap();
    let (r, mut after, vols) = run_refusing(&disk, &q, &table, 21 * MIB, 34 * MIB, 2);
    let fin = r.unwrap_or_else(|e| panic!("{e}"));
    assert_table_matches(&mut after, &fin);
    assert_kept(&disk, &after, &base, q.ops(), &fin);
    // Offline before parking, after parking, and once per refused write.
    let offline = vols.calls.iter().filter(|c| *c == "offline 2").count();
    assert_eq!(offline, 4, "{:?}", vols.calls);

    // A volume that stays locked out gives up after a few tries, with
    // nothing written inside the old place.
    let (r, after, vols) = run_refusing(&disk, &q, &table, 21 * MIB, 34 * MIB, 100);
    let err = r.unwrap_err().to_string();
    assert!(err.contains("Move partition 2"), "{err}");
    let offline = vols.calls.iter().filter(|c| *c == "offline 2").count();
    assert_eq!(offline, 2 + 4, "{:?}", vols.calls);
    // The partition's data is still all at the old place, except the
    // boot sector's first bytes, blanked so nothing mounts it there (the
    // journal keeps them for the resume).
    let p = base.parts.iter().find(|p| p.id == 2).unwrap();
    let (a, b) = (p.start as usize, p.end() as usize);
    assert_eq!(&after.bytes()[a + 11..b], &disk.bytes()[a + 11..b]);
    assert_eq!(&after.bytes()[a..a + 11], b"\0\0\0FDMOVING");
}

#[test]
fn convert_mbr_to_gpt_and_back_keeps_data() {
    let disk = data_disk(Style::Mbr, &[(1, 10, false), (12, 8, true), (22, 8, true)], 12);
    let mut d = disk.clone();
    let (base, table) = read_layout(&mut d);
    let mut q = PendingQueue::new(base.clone(), 1);
    q.push(Op::ConvertStyle { to: Style::Gpt }).unwrap();
    let (r, mut after, _) = run(disk.clone(), &q, &table);
    let fin = r.unwrap();
    assert!(matches!(read_table(&mut after).unwrap(), PartitionTable::Gpt(_)));
    assert_table_matches(&mut after, &fin);
    assert_kept(&disk, &after, &base, q.ops(), &fin);
    // And back.
    let (base2, table2) = read_layout(&mut after);
    let mut q = PendingQueue::new(base2.clone(), 2);
    q.push(Op::ConvertStyle { to: Style::Mbr }).unwrap();
    let (r, mut back, _) = run(after.clone(), &q, &table2);
    let fin = r.unwrap();
    assert!(matches!(read_table(&mut back).unwrap(), PartitionTable::Mbr(_)));
    assert_table_matches(&mut back, &fin);
    assert_kept(&after, &back, &base2, q.ops(), &fin);
    // The old GPT headers are gone.
    assert!(back.bytes()[512..1024].iter().all(|&b| b == 0));
}

#[test]
fn logical_to_primary_and_back() {
    let disk = data_disk(Style::Mbr, &[(1, 10, false), (12, 8, true), (22, 8, true)], 13);
    let mut d = disk.clone();
    let (base, table) = read_layout(&mut d);
    let mut q = PendingQueue::new(base.clone(), 1);
    // The last logical becomes primary (the extended shrinks to the first).
    q.push(Op::SetLogical {
        id: 3,
        logical: false,
    })
    .unwrap();
    let (r, mut after, _) = run(disk.clone(), &q, &table);
    let fin = r.unwrap();
    assert_table_matches(&mut after, &fin);
    assert_kept(&disk, &after, &base, q.ops(), &fin);
    let PartitionTable::Mbr(m) = read_table(&mut after).unwrap() else {
        panic!()
    };
    assert_eq!(m.logicals.len(), 1);
}

#[test]
fn interrupted_move_resumes_after_each_kind_of_cut() {
    let disk = data_disk(Style::Gpt, &[(1, 10, false), (20, 30, false)], 14);
    let mut d = disk.clone();
    let (base, table) = read_layout(&mut d);
    let mut q = PendingQueue::new(base.clone(), 1);
    // A 30 MiB move by 4 MiB: chunks overlap their own source.
    q.push(Op::Move {
        id: 2,
        new_start: 24 * MIB,
    })
    .unwrap();
    q.push(Op::SetLabel {
        id: 1,
        label: "after".into(),
    })
    .unwrap();
    for cut in 0..14u64 {
        for tear in [false, true] {
            let (fin, mut after) = run_with_cuts(disk.clone(), &q, &table, &[(cut, tear)]);
            assert_table_matches(&mut after, &fin);
            assert_kept(&disk, &after, &base, q.ops(), &fin);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 200, ..ProptestConfig::default() })]
    #[test]
    fn random_plans_survive_power_cuts(
        mbr in any::<bool>(),
        ops in prop::collection::vec(arb_op(), 1..6),
        cuts in prop::collection::vec((0u64..30, any::<bool>()), 1..4),
    ) {
        let style = if mbr { Style::Mbr } else { Style::Gpt };
        let layout = if mbr { vec![(1, 8, false), (10, 8, true), (20, 8, true)] } else { vec![(1, 8, false), (10, 8, false), (20, 8, false)] };
        let disk = data_disk(style, &layout, 10);
        let mut d = disk.clone();
        let (base, table) = read_layout(&mut d);
        let mut q = PendingQueue::new(base.clone(), 1);
        for op in ops {
            // Only operations that keep data can be checked byte for byte.
            if !op.destroys_data() && !matches!(op, Op::Create { .. }) {
                let _ = q.push(op);
            }
        }
        let (fin, mut after) = run_with_cuts(disk.clone(), &q, &table, &cuts);
        assert_table_matches(&mut after, &fin);
        assert_kept(&disk, &after, &base, q.ops(), &fin);
    }

    #[test]
    fn random_plans_keep_untouched_partitions(
        mbr in any::<bool>(),
        ops in prop::collection::vec(arb_op(), 1..10),
    ) {
        let style = if mbr { Style::Mbr } else { Style::Gpt };
        let layout = if mbr { vec![(1, 8, false), (10, 8, true), (20, 8, true)] } else { vec![(1, 8, false), (10, 8, false), (20, 8, false)] };
        let disk = data_disk(style, &layout, 9);
        let mut d = disk.clone();
        let (base, table) = read_layout(&mut d);
        let mut q = PendingQueue::new(base.clone(), 1);
        for op in ops {
            let _ = q.push(op);
        }
        let (r, mut after, _) = run(disk.clone(), &q, &table);
        let fin = r.unwrap();
        assert_table_matches(&mut after, &fin);
        assert_kept(&disk, &after, &base, q.ops(), &fin);
    }
}
