//! The PreOS agent on memory disks: finding the disk again, refusing bad
//! job files, changing the system partition only in PreOS mode, and
//! finishing a move after a forced power-off.

use ferrodisk_core::fault::FaultyDisk;
use ferrodisk_core::guard::{Guard, Mode, Refusal, SafeWriter};
use ferrodisk_core::identity::DiskIdentity;
use ferrodisk_core::io::{BlockWrite, MemDisk};
use ferrodisk_core::journal::{Journal, MemStore};
use ferrodisk_core::manifest::TestRng;
use ferrodisk_core::plan::{FsType, Layout, Op, PlanPart, Style, simulate};
use ferrodisk_core::text::NOTE_SYSTEM_DISK;
use ferrodisk_fs::exec::{self, ExecError, Volumes};
use ferrodisk_preos::agent::{self, FindError, Start};
use ferrodisk_preos::job::{DiskMatch, Job, JobError};
use ferrodisk_pt::layout::{self, Table};
use ferrodisk_pt::{PartitionTable, read_table};

const MIB: u64 = 1 << 20;

struct NoVolumes;
impl Volumes for NoVolumes {
    fn take_offline(&mut self, _: &PlanPart) -> Result<(), ExecError> {
        Ok(())
    }
    fn rescan(&mut self) -> Result<(), ExecError> {
        Ok(())
    }
    fn format(&mut self, _: &PlanPart) -> Result<(), ExecError> {
        Ok(())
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

/// A "Windows" disk: partition 1 (system, 1..33 MiB) full of data, free
/// space after it.
fn windows_disk() -> (MemDisk, Layout) {
    let size = 96 * MIB;
    let mut l = Layout {
        disk_number: 0,
        size,
        sector: 512,
        style: Style::Gpt,
        parts: vec![],
        next_id: 1,
        letters_elsewhere: vec![],
        protected: None,
    };
    l = simulate(
        &l,
        &Op::Create {
            start: MIB,
            len: 32 * MIB,
            fs: FsType::Ntfs,
            label: String::new(),
            letter: None,
            logical: false,
        },
    )
    .unwrap();
    let mut bytes = vec![0u8; size as usize];
    TestRng::new(9).fill(&mut bytes[MIB as usize..(33 * MIB) as usize]);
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
    let d = w.finish().unwrap();
    // As Windows would see it: the partition holds the running Windows.
    for p in &mut l.parts {
        p.orig = Some((p.start, p.len));
        p.protected = Some(NOTE_SYSTEM_DISK.into());
    }
    (d, l)
}

fn system_identity(d: &mut MemDisk) -> DiskIdentity {
    let mut id = DiskIdentity::memory(d).unwrap();
    id.serial = "SYS-1".into();
    id.flags.system = true;
    id
}

fn job_for(d: &mut MemDisk, l: &Layout, new_start: u64) -> Job {
    let base = l.clone().for_preos();
    Job {
        format: 1,
        disk: DiskMatch::of(&system_identity(d)),
        base,
        generation: 7,
        ops: vec![Op::Move { id: 1, new_start }],
        summary: vec!["Move C: to start at 40 MiB".into()],
        confirmation: String::new(),
    }
}

#[test]
fn job_file_round_trips_and_refuses_damage() {
    let (mut d, l) = windows_disk();
    let job = job_for(&mut d, &l, 40 * MIB);
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("job.fdjob");
    job.write(&p).unwrap();
    assert_eq!(Job::read(&p).unwrap(), job);
    let mut b = std::fs::read(&p).unwrap();
    let n = b.len();
    b[n - 10] ^= 1;
    assert!(matches!(Job::from_bytes(&b), Err(JobError::Damaged)));
    let b = std::fs::read(&p).unwrap();
    assert!(matches!(
        Job::from_bytes(&b[..b.len() / 2]),
        Err(JobError::Damaged)
    ));
}

#[test]
fn the_system_partition_is_changed_only_in_preos_mode() {
    let (mut d, l) = windows_disk();
    // In Windows the planner refuses...
    assert!(
        simulate(
            &l,
            &Op::Move {
                id: 1,
                new_start: 40 * MIB
            }
        )
        .is_err()
    );
    // ...and so does the guard.
    let id = system_identity(&mut d);
    let ext = [ferrodisk_core::guard::Extent::new(0, MIB)];
    assert!(matches!(
        Guard::new(Mode::Normal).authorize(&id, &ext, "x"),
        Err(Refusal::SystemDisk)
    ));
    assert!(Guard::new(Mode::PreOs).authorize(&id, &ext, "x").is_ok());
}

#[test]
fn disk_is_found_by_identity_not_number() {
    let (mut d, l) = windows_disk();
    let job = job_for(&mut d, &l, 40 * MIB);
    let mine = system_identity(&mut d);
    let mut other = mine.clone();
    other.serial = "USB-STICK".into();
    // WinPE lists the USB stick first.
    assert_eq!(
        agent::find_disk(&job, &[other.clone(), mine.clone()], None, None),
        Ok(Start::Fresh(1))
    );
    assert!(
        agent::find_disk(&job, &[other.clone()], None, None)
            .unwrap_err()
            .to_string()
            .contains("isn't connected")
    );
    assert!(matches!(
        agent::find_disk(&job, &[mine.clone(), mine.clone()], None, None),
        Err(FindError::Ambiguous(2))
    ));
    let mut changed = mine.clone();
    changed.table_fingerprint = "different".into();
    assert_eq!(
        agent::find_disk(&job, &[changed.clone()], None, None),
        Err(FindError::Changed)
    );
    // ...unless this job already started on it.
    let pid = agent::plan_id(&job).unwrap();
    assert_eq!(
        agent::find_disk(&job, &[changed], Some(&pid), None),
        Ok(Start::Resume(0))
    );
}

fn writer<D: BlockWrite>(dev: D, id: &DiskIdentity, job: &Job) -> SafeWriter<D> {
    let q_plan = agent::plan_id(job).unwrap();
    let ext = exec::plan_extents_for(&job.base, &job.ops);
    let tok = Guard::new(Mode::PreOs).authorize(id, &ext, &q_plan).unwrap();
    SafeWriter::open(dev, tok, id).unwrap()
}

#[test]
fn queued_move_of_the_system_partition_survives_a_forced_power_off() {
    let (mut d, l) = windows_disk();
    let orig = d.clone();
    let job = job_for(&mut d, &l, 40 * MIB);
    let mut store = MemStore::default();
    // First start of the agent: the power goes after 6 writes.
    {
        let id = system_identity(&mut d);
        let start = agent::find_disk(&job, std::slice::from_ref(&id), None, None).unwrap();
        assert_eq!(start, Start::Fresh(0));
        let table = read_table(&mut d).unwrap();
        let mut w = writer(FaultyDisk::new(d, 6, true), &id, &job);
        let mut j = Journal::open(&mut store);
        let out = agent::run(
            &job,
            start,
            Some(&table),
            &mut w,
            &mut NoVolumes,
            &mut j,
            std::io::sink(),
        );
        assert!(!out.ok, "the cut should stop it: {out:?}");
        d = w.device().clone().into_inner();
    }
    // Second start: the journal says this job is under way.
    let id = system_identity(&mut d);
    let mut j = Journal::open(&mut store);
    let running = exec::interrupted(&mut j).map(|s| s.plan_id);
    let start = agent::find_disk(&job, std::slice::from_ref(&id), running.as_deref(), None).unwrap();
    assert_eq!(start, Start::Resume(0));
    let table = read_table(&mut d).ok();
    let mut w = writer(d, &id, &job);
    let out = agent::run(
        &job,
        start,
        table.as_ref(),
        &mut w,
        &mut NoVolumes,
        &mut j,
        std::io::sink(),
    );
    assert!(out.ok, "{out:?}");
    let mut d = w.finish().unwrap();
    let PartitionTable::Gpt(g) = read_table(&mut d).unwrap() else {
        panic!()
    };
    assert_eq!(g.gpt.entries[0].first_lba, 40 * MIB / 512);
    assert!(
        d.bytes()[(40 * MIB) as usize..(72 * MIB) as usize]
            == orig.bytes()[MIB as usize..(33 * MIB) as usize],
        "moved data matches"
    );
    assert!(out.log.iter().any(|l| l.contains("Carrying on")));
    // A power cut after it finished, before Windows started: the next
    // start sees the job done and changes nothing, though the table now
    // differs from the one the job was made for.
    let id = system_identity(&mut d);
    assert_eq!(exec::interrupted(&mut j).map(|s| s.plan_id), None);
    let finished = agent::finished_plan(&mut j);
    assert_eq!(
        agent::find_disk(&job, std::slice::from_ref(&id), None, None),
        Err(agent::FindError::Changed)
    );
    let start = agent::find_disk(&job, std::slice::from_ref(&id), None, finished.as_deref()).unwrap();
    assert_eq!(start, Start::Done(0));
    let before = d.bytes().to_vec();
    let table = read_table(&mut d).ok();
    let mut w = writer(d, &id, &job);
    let out = agent::run(
        &job,
        start,
        table.as_ref(),
        &mut w,
        &mut NoVolumes,
        &mut j,
        std::io::sink(),
    );
    assert!(out.ok, "{out:?}");
    assert!(
        w.finish().unwrap().bytes() == before.as_slice(),
        "a finished job changed the disk"
    );
}
