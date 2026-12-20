//! Applies a pending queue to a disk.
//!
//! Raw writes (partition tables, wipes, clearing old signatures) go through
//! the `SafeWriter` the caller opened with a token covering
//! [`plan_extents`]. File-system work (format, label, letter, shrink,
//! extend) goes through the [`Volumes`] trait, which the Windows back end
//! implements with Windows' own file-system calls. Every operation is
//! journalled before it starts and after it ends, so an interrupted Apply is
//! reported on the next start.

use ferrodisk_core::guard::{Extent, SafeWriter, WriteError};
use ferrodisk_core::io::{BlockDevice, BlockWrite, IoError};
use ferrodisk_core::journal::{Journal, JournalError, State, Status, Store, TableIds};
use ferrodisk_core::manifest::TestRng;
use ferrodisk_core::mover::{self, MoveError};
use ferrodisk_core::plan::{ALIGN, FsType, Layout, Op, PartType, PlanPart, Style, WipeMethod};
use ferrodisk_core::progress::Progress;
use ferrodisk_core::queue::PendingQueue;
use ferrodisk_core::units::MIB;
use ferrodisk_pt::PartitionTable;
use ferrodisk_pt::layout::{self, LayoutError, Table};
use std::sync::Mutex;

#[derive(Debug, thiserror::Error)]
pub enum ExecError {
    #[error(transparent)]
    Write(#[from] WriteError),
    #[error(transparent)]
    Io(#[from] ferrodisk_core::io::IoError),
    #[error(transparent)]
    Layout(#[from] LayoutError),
    #[error(transparent)]
    Gpt(#[from] ferrodisk_pt::gpt::GptError),
    #[error(transparent)]
    Mbr(#[from] ferrodisk_pt::mbr::MbrError),
    #[error(transparent)]
    Journal(#[from] JournalError),
    #[error("{0}")]
    Volume(String),
    #[error(transparent)]
    Move(#[from] MoveError),
    #[error(transparent)]
    Patch(#[from] crate::relocate::PatchError),
    #[error("The journal has no record of the plan to resume.")]
    NothingToResume,
    #[error("Operation {index} ({what}) failed: {source}")]
    Step {
        index: usize,
        what: String,
        #[source]
        source: Box<ExecError>,
    },
}

/// File-system work done by the operating system.
pub trait Volumes {
    /// Locks and dismounts the volume on `part` so nothing else uses it
    /// while it is deleted, wiped or formatted.
    fn take_offline(&mut self, part: &PlanPart) -> Result<(), ExecError>;
    /// Makes Windows read the partition table again.
    fn rescan(&mut self) -> Result<(), ExecError>;
    /// Windows refused a write inside `part` during a move: a volume it
    /// created again after a table change has a file system mounted. Waits
    /// for that volume, then locks and dismounts it like
    /// [`Volumes::take_offline`].
    fn retake_offline(&mut self, part: &PlanPart) -> Result<(), ExecError> {
        self.take_offline(part)
    }
    fn format(&mut self, part: &PlanPart) -> Result<(), ExecError>;
    fn set_label(&mut self, part: &PlanPart) -> Result<(), ExecError>;
    fn set_letter(&mut self, part: &PlanPart, old: Option<char>) -> Result<(), ExecError>;
    /// Shrinks the file system to `new_len` bytes before the partition
    /// shrinks.
    fn shrink_fs(&mut self, part: &PlanPart, new_len: u64) -> Result<(), ExecError>;
    /// Grows the file system to fill its partition after it grew.
    fn extend_fs(&mut self, part: &PlanPart) -> Result<(), ExecError>;
    /// Called once at the end of an Apply: every partition in `l` that has
    /// a letter gets it back if a table rewrite lost it.
    fn ensure_letters(&mut self, _l: &Layout) -> Result<(), ExecError> {
        Ok(())
    }
}

/// Byte ranges an Apply of `q` may write directly: both table areas, the
/// EBR sector before every logical partition, the first MiB of every new
/// partition (to clear old signatures), and everything a wipe covers.
pub fn plan_extents(q: &PendingQueue) -> Vec<Extent> {
    plan_extents_for(q.base(), q.ops())
}

/// [`plan_extents`] for a base layout and operations (as the journal keeps
/// them, for a resume).
pub fn plan_extents_for(base: &Layout, ops: &[Op]) -> Vec<Extent> {
    let size = base.size;
    let mut v = vec![
        Extent::new(0, ALIGN.min(size)),
        Extent::new(size.saturating_sub(ALIGN), ALIGN.min(size)),
    ];
    let mut states = vec![base.clone()];
    let mut cur = base.clone();
    for op in ops {
        cur = ferrodisk_core::plan::simulate(&cur, op).expect("queued ops simulate");
        states.push(cur.clone());
    }
    for (i, op) in ops.iter().enumerate() {
        let (before, after) = (&states[i], &states[i + 1]);
        // EBR chains are rewritten whole, so every logical's EBR in the
        // layouts before and after a step may be written.
        for p in before.parts.iter().chain(&after.parts) {
            if p.logical {
                v.push(Extent::new(p.start - ALIGN, ALIGN));
            }
        }
        match op {
            Op::Create { .. } => {
                if let Some(p) = after.parts.iter().max_by_key(|p| p.id) {
                    v.push(Extent::new(p.start, ALIGN.min(p.len)));
                }
            }
            Op::Wipe { id: Some(id), .. } => {
                if let Ok(p) = before.part(*id) {
                    v.push(Extent::new(p.start, p.len));
                }
            }
            Op::Wipe { id: None, .. } => v.push(Extent::new(0, size)),
            Op::Move { id, .. } => {
                if let (Ok(a), Ok(b)) = (before.part(*id), after.part(*id)) {
                    let lo = a.start.min(b.start);
                    v.push(Extent::new(lo, a.end().max(b.end()) - lo));
                }
            }
            _ => {}
        }
    }
    v
}

/// Bytes at the start of a boot sector (jump instruction and OEM name)
/// that a move blanks at the old place.
const BOOT_HEAD: usize = 11;
/// What a move writes over them: no file system recognises it.
const MOVING_MARK: [u8; BOOT_HEAD] = *b"\0\0\0FDMOVING";

/// How many times a move locks its volume again after Windows refused a
/// write.
const MOVE_RETRIES: u32 = 4;

/// Whether the operating system refused a write (access denied), as
/// Windows does for sectors of a volume with a mounted file system.
fn write_refused(e: &MoveError) -> bool {
    let io = match e {
        MoveError::Write(WriteError::Io(io)) | MoveError::Io(io) => io,
        _ => return false,
    };
    matches!(io, IoError::Os { source, .. } if source.kind() == std::io::ErrorKind::PermissionDenied)
}

fn write_table<D: BlockWrite>(w: &mut SafeWriter<D>, t: &Table) -> Result<(), ExecError> {
    match t {
        Table::Gpt(g) => g.write(w)?,
        Table::Mbr(m) => m.write(w)?,
        Table::None => {}
    }
    Ok(())
}

/// Writes `pattern` passes over `[start, start + len)`.
fn wipe<D: BlockWrite>(
    w: &mut SafeWriter<D>,
    start: u64,
    len: u64,
    method: WipeMethod,
    progress: &Mutex<Progress>,
) -> Result<(), ExecError> {
    let chunk = 4 * MIB;
    let mut buf = vec![0u8; chunk as usize];
    let passes = method.passes();
    let mut rng = TestRng::new(start ^ len);
    if let Ok(mut p) = progress.lock() {
        p.start_phase(1, len * passes as u64);
    }
    for pass in 0..passes {
        let mut pos = 0;
        while pos < len {
            let n = (len - pos).min(chunk) as usize;
            match (method, pass) {
                (WipeMethod::Zero, _) | (WipeMethod::Dod3, 0) => buf[..n].fill(0),
                (WipeMethod::Dod3, 1) => buf[..n].fill(0xFF),
                _ => rng.fill(&mut buf[..n]),
            }
            w.write_at(start + pos, &buf[..n])?;
            pos += n as u64;
            if let Ok(mut p) = progress.lock() {
                p.advance(n as u64);
            }
        }
        w.flush()?;
    }
    Ok(())
}

/// Runs every queued operation in order. Returns the final layout.
///
/// The caller has already checked the queue is fresh (`check_fresh`) and
/// opened `w` with a token for [`plan_extents`].
pub fn apply<D: BlockWrite, V: Volumes, S: Store>(
    q: &PendingQueue,
    original: &PartitionTable,
    w: &mut SafeWriter<D>,
    vols: &mut V,
    journal: &mut Journal<S>,
    progress: &Mutex<Progress>,
) -> Result<Layout, ExecError> {
    let state = new_state(q, w.token().identity().device_path.clone(), original);
    // A move's chunk hashes from an earlier, finished plan mustn't be
    // mistaken for this one's.
    journal.clear_hashes()?;
    run_from(state, Some(original), w, vols, journal, progress, &mut |_| true)
}

fn new_state(q: &PendingQueue, disk: String, original: &PartitionTable) -> State {
    let table_ids = match original {
        PartitionTable::Mbr(m) => TableIds {
            mbr_signature: Some(m.disk_signature),
            mbr_boot_code: Some(m.boot_code.clone()),
            gpt_disk_guid: None,
        },
        PartitionTable::Gpt(g) => TableIds {
            gpt_disk_guid: Some(g.gpt.disk_guid.to_string()),
            ..Default::default()
        },
        _ => TableIds::default(),
    };
    State {
        plan_id: q.plan_id(),
        disk,
        ops: q.ops().to_vec(),
        op_index: 0,
        status: Status::Running,
        copy: None,
        base: Some(q.base().clone()),
        table_ids: Some(table_ids),
    }
}

/// Whether the journal holds an Apply that didn't finish, and so should be
/// resumed (or at least reported) before anything else touches the disk.
pub fn interrupted<S: Store>(journal: &mut Journal<S>) -> Option<State> {
    journal
        .latest()
        .filter(|s| s.status == Status::Running && s.base.is_some())
}

/// Carries on with an Apply that was cut short, from the operation it was
/// doing. An interrupted move continues from its last finished chunk.
///
/// `table` is the partition table read from the disk now, or `None` if a
/// power cut left it unreadable (it is then rebuilt from the journal); `w` must be
/// opened with a token for [`plan_extents_for`] the journal's base and
/// operations, and the journal's plan id.
pub fn resume<D: BlockWrite, V: Volumes, S: Store>(
    table: Option<&PartitionTable>,
    w: &mut SafeWriter<D>,
    vols: &mut V,
    journal: &mut Journal<S>,
    progress: &Mutex<Progress>,
) -> Result<Layout, ExecError> {
    let state = interrupted(journal).ok_or(ExecError::NothingToResume)?;
    tracing::warn!(plan = %state.plan_id, index = state.op_index, "resuming an interrupted apply");
    run_from(state, table, w, vols, journal, progress, &mut |_| true)
}

/// Like [`resume`], with a gate called between a move's chunks (tests use
/// it to stop a move part-way, as a crash would).
pub fn resume_gated<D: BlockWrite, V: Volumes, S: Store>(
    table: Option<&PartitionTable>,
    w: &mut SafeWriter<D>,
    vols: &mut V,
    journal: &mut Journal<S>,
    progress: &Mutex<Progress>,
    gate: mover::Gate,
) -> Result<Layout, ExecError> {
    let state = interrupted(journal).ok_or(ExecError::NothingToResume)?;
    run_from(state, table, w, vols, journal, progress, gate)
}

/// [`apply`] with a gate between a move's chunks.
pub fn apply_gated<D: BlockWrite, V: Volumes, S: Store>(
    q: &PendingQueue,
    original: &PartitionTable,
    w: &mut SafeWriter<D>,
    vols: &mut V,
    journal: &mut Journal<S>,
    progress: &Mutex<Progress>,
    gate: mover::Gate,
) -> Result<Layout, ExecError> {
    let state = new_state(q, w.token().identity().device_path.clone(), original);
    journal.clear_hashes()?;
    run_from(state, Some(original), w, vols, journal, progress, gate)
}

fn as_read(t: Table) -> PartitionTable {
    match t {
        Table::Gpt(g) => PartitionTable::Gpt(ferrodisk_pt::gpt::GptReport {
            gpt: g,
            primary: None,
            backup: None,
            warnings: vec![],
        }),
        Table::Mbr(m) => PartitionTable::Mbr(m),
        Table::None => PartitionTable::None,
    }
}

/// The table as it should be before the interrupted step, rebuilt from the
/// journal when the disk's own copy can't be read.
fn rebuild_table(l: &Layout, ids: Option<&TableIds>) -> Result<PartitionTable, ExecError> {
    tracing::warn!("the partition table couldn't be read; rebuilding it from the journal");
    let mut t = layout::build(l, &PartitionTable::None)?;
    if let Some(ids) = ids {
        match &mut t {
            Table::Mbr(m) => {
                if let Some(s) = ids.mbr_signature {
                    m.disk_signature = s;
                }
                if let Some(b) = &ids.mbr_boot_code {
                    m.boot_code = b.clone();
                }
            }
            Table::Gpt(g) => {
                if let Some(guid) = ids.gpt_disk_guid.as_ref().and_then(|s| s.parse().ok()) {
                    g.disk_guid = guid;
                }
            }
            Table::None => {}
        }
    }
    Ok(as_read(t))
}

#[allow(clippy::too_many_arguments)]
fn run_from<D: BlockWrite, V: Volumes, S: Store>(
    mut state: State,
    table: Option<&PartitionTable>,
    w: &mut SafeWriter<D>,
    vols: &mut V,
    journal: &mut Journal<S>,
    progress: &Mutex<Progress>,
    gate: mover::Gate,
) -> Result<Layout, ExecError> {
    let base = state.base.clone().ok_or(ExecError::NothingToResume)?;
    let ops = state.ops.clone();
    let mut cur = base;
    for op in &ops[..state.op_index.min(ops.len())] {
        cur = ferrodisk_core::plan::simulate(&cur, op).expect("journalled ops simulate");
    }
    let mut table_before = match table {
        Some(t) => t.clone(),
        None => rebuild_table(&cur, state.table_ids.as_ref())?,
    };
    for (i, op) in ops.iter().enumerate().skip(state.op_index) {
        if state.op_index != i {
            state.op_index = i;
            state.copy = None;
        }
        state.status = Status::Running;
        journal.record(&state)?;
        if let Ok(mut p) = progress.lock() {
            p.start_phase(0, ops.len() as u64);
            p.set_done(i as u64);
        }
        let next = ferrodisk_core::plan::simulate(&cur, op).expect("queued ops simulate");
        tracing::info!(plan = %state.plan_id, index = i, op = %op.describe(), "applying");
        let mut ctx = Ctx {
            w: &mut *w,
            vols: &mut *vols,
            journal: &mut *journal,
            state: &mut state,
            progress,
            gate: &mut *gate,
        };
        step(op, &cur, &next, &table_before, &mut ctx).map_err(|e| ExecError::Step {
            index: i + 1,
            what: op.describe(),
            source: Box::new(e),
        })?;
        // Later table writes keep slots and EBRs relative to what is on the
        // disk now.
        table_before = as_read(layout::build(&next, &table_before)?);
        cur = next;
    }
    vols.ensure_letters(&cur)?;
    state.status = Status::Finished;
    state.op_index = ops.len();
    state.copy = None;
    journal.record(&state)?;
    journal.clear_hashes()?;
    Ok(cur)
}

struct Ctx<'a, 'g, D: BlockWrite, V: Volumes, S: Store> {
    w: &'a mut SafeWriter<D>,
    vols: &'a mut V,
    journal: &'a mut Journal<S>,
    state: &'a mut State,
    progress: &'a Mutex<Progress>,
    gate: &'a mut (dyn FnMut(u64) -> bool + 'g),
}

fn step<D: BlockWrite, V: Volumes, S: Store>(
    op: &Op,
    before: &Layout,
    after: &Layout,
    table_before: &PartitionTable,
    ctx: &mut Ctx<'_, '_, D, V, S>,
) -> Result<(), ExecError> {
    let table = || layout::build(after, table_before);
    let progress = ctx.progress;
    let w = &mut *ctx.w;
    let vols = &mut *ctx.vols;
    match op {
        Op::Initialize { .. } => {
            write_table(w, &table()?)?;
            vols.rescan()?;
        }
        Op::Create { .. } => {
            let p = after
                .parts
                .iter()
                .max_by_key(|p| p.id)
                .expect("created partition");
            // Clear whatever an old file system left at the start, so it
            // can't reappear as a ghost volume.
            let first = vec![0u8; ALIGN.min(p.len) as usize];
            w.write_at(p.start, &first)?;
            w.flush()?;
            write_table(w, &table()?)?;
            vols.rescan()?;
            if matches!(p.fs, FsType::Ntfs | FsType::Fat32 | FsType::ExFat) {
                vols.format(p)?;
            }
            if p.letter.is_some() {
                vols.set_letter(p, None)?;
            }
        }
        Op::Delete { id } => {
            vols.take_offline(before.part(*id).expect("planned"))?;
            write_table(w, &table()?)?;
            vols.rescan()?;
        }
        Op::Format { id, .. } => {
            let p = after.part(*id).expect("planned");
            vols.take_offline(p)?;
            if before.part(*id).map(|b| b.ptype != p.ptype).unwrap_or(false) {
                write_table(w, &table()?)?;
                vols.rescan()?;
            }
            vols.format(p)?;
        }
        Op::SetLabel { id, .. } => vols.set_label(after.part(*id).expect("planned"))?,
        Op::SetLetter { id, .. } => {
            let old = before.part(*id).ok().and_then(|p| p.letter);
            vols.set_letter(after.part(*id).expect("planned"), old)?;
        }
        Op::Resize { id, new_len } => {
            let old = before.part(*id).expect("planned");
            let new = after.part(*id).expect("planned");
            // The file system shrinks first, while mounted. The volume is
            // then dismounted while its partition entry changes, so Windows
            // picks up the new size when it mounts it again; only then does
            // the file system grow into the space.
            if *new_len < old.len {
                if old.fs != FsType::Raw {
                    vols.shrink_fs(old, *new_len)?;
                }
                vols.take_offline(old)?;
                write_table(w, &table()?)?;
                vols.rescan()?;
            } else if *new_len > old.len {
                vols.take_offline(old)?;
                write_table(w, &table()?)?;
                vols.rescan()?;
                if new.fs != FsType::Raw {
                    vols.extend_fs(new)?;
                }
            }
        }
        Op::Wipe { id: Some(id), method } => {
            let p = before.part(*id).expect("planned");
            vols.take_offline(p)?;
            wipe(w, p.start, p.len, *method, progress)?;
            vols.rescan()?;
        }
        Op::Wipe { id: None, method } => {
            for p in &before.parts {
                vols.take_offline(p)?;
            }
            let len = w.len();
            wipe(w, 0, len, *method, progress)?;
            vols.rescan()?;
        }
        Op::SetHidden { .. }
        | Op::SetActive { .. }
        | Op::SetType { .. }
        | Op::SetLogical { .. }
        | Op::Restore { .. } => {
            write_table(w, &table()?)?;
            vols.rescan()?;
        }
        Op::Move { id, .. } => {
            let old = before.part(*id).expect("planned");
            let new = after.part(*id).expect("planned");
            let resuming = ctx.state.copy.is_some();
            if resuming {
                // After a restart nothing should have mounted a parked
                // partition, but make sure.
                vols.take_offline(old)?;
            } else {
                // 1. Offline, and "parked" under a type Windows won't
                //    mount, so a crash mid-move can't let anything write to
                //    a half-moved volume.
                vols.take_offline(old)?;
                // While it is locked, blank the boot sector's jump and name,
                // so no file system recognises the volume at its old place:
                // Windows can keep the old volume around for a while after
                // the table changes, and would mount it again once unlocked,
                // refusing the copy's writes (or writing to it itself). The
                // saved bytes are journalled first and go back at the new
                // place after the copy.
                let mut copy = mover::new_copy(old.start, new.start, old.len, mover::CHUNK);
                let ss = w.device().logical_sector_size() as u64;
                let mut sector = vec![0u8; ss as usize];
                w.read_at(old.start, &mut sector)?;
                copy.boot_head = Some(sector[..BOOT_HEAD].to_vec());
                ctx.state.copy = Some(copy);
                ctx.journal.record(ctx.state)?;
                sector[..BOOT_HEAD].copy_from_slice(&MOVING_MARK);
                w.write_at(old.start, &sector)?;
                w.flush()?;
                let mut parked = before.clone();
                if let Some(p) = parked.parts.iter_mut().find(|p| p.id == *id) {
                    p.ptype = PartType::moving(before.style);
                }
                write_table(w, &layout::build(&parked, table_before)?)?;
                vols.rescan()?;
                // If Windows still shows the old volume, lock and dismount
                // it again (and keep it so).
                vols.take_offline(old)?;
            }
            // 2. Copy, verify (resumes from the journal).
            if !ctx.state.copy.as_ref().is_some_and(|c| c.finished) {
                // Windows can mount the parked volume again in its own time
                // after the table write; a write inside it is then refused
                // before anything lands. The copy resumes from the journal
                // like after a power cut, so lock it again and carry on.
                let mut tries = 0;
                loop {
                    match mover::run(w, ctx.journal, ctx.state, progress, &mut *ctx.gate) {
                        Err(err) if write_refused(&err) && tries < MOVE_RETRIES => {
                            tries += 1;
                            tracing::warn!(%err, tries, "write refused during a move; locking the volume again");
                            vols.retake_offline(old)?;
                        }
                        r => break r?,
                    }
                }
                // 3. Put back the boot sector's first bytes, then point it
                //    at the new start.
                if let Some(head) = ctx.state.copy.as_ref().and_then(|c| c.boot_head.clone()) {
                    let ss = w.device().logical_sector_size() as u64;
                    let mut sector = vec![0u8; ss as usize];
                    w.read_at(new.start, &mut sector)?;
                    sector[..head.len()].copy_from_slice(&head);
                    w.write_at(new.start, &sector)?;
                    w.flush()?;
                }
                let patched = crate::relocate::patch_start(w, new.start, new.len)?;
                tracing::info!(?patched, "boot sector start updated");
                if let Some(c) = ctx.state.copy.as_mut() {
                    c.finished = true;
                }
                ctx.journal.record(ctx.state)?;
            }
            // 4. The table points at the new place, with the real type.
            // (If Windows doesn't give the volume its letter back, the
            // end of the Apply does.)
            write_table(w, &table()?)?;
            vols.rescan()?;
        }
        Op::ConvertStyle { to } => {
            for p in &before.parts {
                vols.take_offline(p)?;
            }
            let t = table()?;
            write_table(w, &t)?;
            if *to == Style::Mbr {
                // The MBR is in place, so the disk reads as MBR from here;
                // clear the old GPT headers so nothing mistakes them for a
                // table.
                let ss = w.device().logical_sector_size() as u64;
                let len = w.len();
                let zeros = vec![0u8; (33 * ss) as usize];
                w.write_at(ss, &zeros)?;
                w.write_at(len - 33 * ss, &zeros)?;
                w.flush()?;
            }
            // Letters Windows doesn't give back are set at the end of the
            // Apply.
            vols.rescan()?;
        }
    }
    Ok(())
}
