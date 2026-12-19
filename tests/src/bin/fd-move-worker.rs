//! Helper for the kill-and-resume test (`tests/kill_resume.rs`): moves a
//! partition on an image file inside a `ferrodisk-harness` folder, slowly,
//! so the test can kill it part-way and run it again to resume.
//!
//! Usage: `fd-move-worker setup|run|verify <harness>/disk.img`

use ferrodisk_core::guard::{Guard, Mode, SafeWriter};
use ferrodisk_core::identity::DiskIdentity;
use ferrodisk_core::io::FileDisk;
use ferrodisk_core::journal::{FileStore, Journal};
use ferrodisk_core::manifest::TestRng;
use ferrodisk_core::mover;
use ferrodisk_core::plan::{FsType, Layout, Op, PlanPart, Style, simulate};
use ferrodisk_core::progress::Progress;
use ferrodisk_core::queue::PendingQueue;
use ferrodisk_fs::exec::{self, ExecError, Volumes};
use ferrodisk_fs::inventory::{OsDisk, OsVolume, describe};
use ferrodisk_pt::layout::{self, Table};
use ferrodisk_pt::{PartitionTable, read_table};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;

const MIB: u64 = 1 << 20;
const SIZE: u64 = 96 * MIB;
const FROM: u64 = 2 * MIB;
const TO: u64 = 3 * MIB;
const LEN: u64 = 64 * MIB;
const SEED: u64 = 0xF00D;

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

fn data() -> Vec<u8> {
    let mut v = vec![0u8; LEN as usize];
    TestRng::new(SEED).fill(&mut v);
    v
}

fn journal_path(img: &Path) -> PathBuf {
    img.with_extension("fdj")
}

fn layout_of(d: &mut FileDisk) -> (Layout, PartitionTable) {
    let table = read_table(d).expect("table");
    let vols = table
        .partitions()
        .iter()
        .map(|p| OsVolume {
            offset: p.start,
            mounts: vec!["E:\\".into()],
            fs: "NTFS".into(),
            total: Some(p.len),
            free: Some(p.len / 2),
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
    (Layout::from_disk(&info, vec![]), table)
}

fn writer(img: &Path, extents: &[ferrodisk_core::guard::Extent], plan: &str) -> SafeWriter<FileDisk> {
    let mut d = FileDisk::open_rw(img, 512).expect("open image");
    let id = DiskIdentity::image_file(&mut d, img.to_path_buf()).expect("identity");
    let tok = Guard::new(Mode::Normal)
        .authorize(&id, extents, plan)
        .expect("the guard allows harness images");
    SafeWriter::open(d, tok, &id).expect("open writer")
}

fn setup(img: &Path) {
    let _ = std::fs::remove_file(img);
    let _ = std::fs::remove_file(journal_path(img));
    drop(FileDisk::create(img, SIZE, 512).expect("create image"));
    let mut l = Layout {
        disk_number: 1,
        size: SIZE,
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
            start: FROM,
            len: LEN,
            fs: FsType::Ntfs,
            label: String::new(),
            letter: None,
            logical: false,
        },
    )
    .unwrap();
    let t = layout::build(&l, &PartitionTable::None).unwrap();
    let mut ext = t.extents();
    ext.push(ferrodisk_core::guard::Extent::new(FROM, LEN));
    let mut w = writer(img, &ext, "setup");
    match &t {
        Table::Gpt(g) => g.write(&mut w).unwrap(),
        _ => unreachable!(),
    }
    w.write_at(FROM, &data()).unwrap();
    w.finish().unwrap();
    let _ = std::fs::remove_file(journal_path(img));
}

fn run(img: &Path) -> Result<(), String> {
    let mut j = Journal::open(FileStore::open(&journal_path(img)).map_err(|e| e.to_string())?);
    let progress = Mutex::new(Progress::new(mover::progress_phases()));
    let ms = std::env::var("FD_THROTTLE_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(150);
    let mut gate = |_k: u64| {
        std::thread::sleep(std::time::Duration::from_millis(ms));
        true
    };
    if let Some(s) = exec::interrupted(&mut j) {
        let base = s.base.clone().unwrap();
        let mut w = writer(img, &exec::plan_extents_for(&base, &s.ops), &s.plan_id);
        let table = read_table(w.device()).ok();
        eprintln!(
            "resuming at op {} chunk {:?}",
            s.op_index,
            s.copy.as_ref().map(|c| c.done)
        );
        exec::resume_gated(
            table.as_ref(),
            &mut w,
            &mut NoVolumes,
            &mut j,
            &progress,
            &mut gate,
        )
        .map_err(|e| e.to_string())?;
        w.finish().map_err(|e| e.to_string())?;
        return Ok(());
    }
    let mut d = FileDisk::open(img, 512).map_err(|e| e.to_string())?;
    let (base, table) = layout_of(&mut d);
    drop(d);
    if base.parts[0].start == TO {
        eprintln!("already moved");
        return Ok(());
    }
    let mut q = PendingQueue::new(base.clone(), 1);
    q.push(Op::Move {
        id: base.parts[0].id,
        new_start: TO,
    })
    .map_err(|e| e.to_string())?;
    let mut w = writer(img, &exec::plan_extents(&q), &q.plan_id());
    exec::apply_gated(&q, &table, &mut w, &mut NoVolumes, &mut j, &progress, &mut gate)
        .map_err(|e| e.to_string())?;
    w.finish().map_err(|e| e.to_string())?;
    Ok(())
}

fn verify(img: &Path) -> Result<(), String> {
    let mut d = FileDisk::open(img, 512).map_err(|e| e.to_string())?;
    let (l, _) = layout_of(&mut d);
    if l.parts.len() != 1 || l.parts[0].start != TO || l.parts[0].len != LEN {
        return Err(format!("unexpected table: {:?}", l.parts));
    }
    let mut got = vec![0u8; LEN as usize];
    use ferrodisk_core::io::BlockDevice;
    d.read_at(TO, &mut got).map_err(|e| e.to_string())?;
    if got != data() {
        return Err("moved data differs from the original".into());
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let (Some(cmd), Some(img)) = (args.get(1), args.get(2)) else {
        eprintln!("usage: fd-move-worker setup|run|verify IMAGE");
        return ExitCode::from(2);
    };
    let img = Path::new(img);
    let r = match cmd.as_str() {
        "setup" => {
            setup(img);
            Ok(())
        }
        "run" => run(img),
        "verify" => verify(img),
        _ => Err("unknown command".into()),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
