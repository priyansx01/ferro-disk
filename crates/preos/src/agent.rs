//! Runs a job inside WinPE.
//!
//! The agent never trusts disk numbers (WinPE numbers disks its own way):
//! it finds the job's disk by model, serial, size and sector size, and
//! requires exactly one match. A disk whose partition table changed since
//! the job was made is refused, unless the journal shows this job already
//! started on it (a power cut in WinPE), in which case the job resumes, or
//! already finished on it (a power cut before Windows started again), in
//! which case nothing more is done.

use crate::job::Job;
use crate::text;
use ferrodisk_core::guard::SafeWriter;
use ferrodisk_core::identity::DiskIdentity;
use ferrodisk_core::io::BlockWrite;
use ferrodisk_core::journal::{Journal, Store};
use ferrodisk_core::mover;
use ferrodisk_core::progress::{Progress, spawn_ticker};
use ferrodisk_core::queue::PendingQueue;
use ferrodisk_fs::exec::{self, Volumes};
use ferrodisk_pt::PartitionTable;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FindError {
    #[error("The disk this job is for ({0}) isn't connected, so nothing was changed.")]
    Missing(String),
    #[error(
        "{0} disks look like the one this job is for, so Ferrodisk can't tell which to change. Nothing was changed."
    )]
    Ambiguous(usize),
    #[error(
        "The disk's partition table changed after this job was made, so it was not run. Start Windows, review the plan and queue it again."
    )]
    Changed,
}

/// How the agent should run the job on the disk it found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    Fresh(usize),
    Resume(usize),
    /// The journal shows the job finished; nothing to do.
    Done(usize),
}

impl Start {
    /// The index of the disk the job is for.
    pub fn disk(self) -> usize {
        match self {
            Start::Fresh(i) | Start::Resume(i) | Start::Done(i) => i,
        }
    }
}

/// The job's plan id (what the journal records).
pub fn plan_id(job: &Job) -> Result<String, ferrodisk_core::plan::PlanError> {
    Ok(queue(job)?.plan_id())
}

fn queue(job: &Job) -> Result<PendingQueue, ferrodisk_core::plan::PlanError> {
    let mut q = PendingQueue::new(job.base.clone(), job.generation);
    for op in &job.ops {
        q.push(op.clone())?;
    }
    Ok(q)
}

/// Picks the job's disk among `disks`. `journal_plan` is the plan id of an
/// unfinished Apply in the agent's journal, if there is one, and
/// `finished_plan` the plan id of the newest Apply it shows finished.
pub fn find_disk(
    job: &Job,
    disks: &[DiskIdentity],
    journal_plan: Option<&str>,
    finished_plan: Option<&str>,
) -> Result<Start, FindError> {
    let matches: Vec<usize> = (0..disks.len())
        .filter(|&i| job.disk.same_disk(&disks[i]))
        .collect();
    let i = match matches.as_slice() {
        [] => {
            return Err(FindError::Missing(format!(
                "{} {}",
                job.disk.model, job.disk.serial
            )));
        }
        [i] => *i,
        many => return Err(FindError::Ambiguous(many.len())),
    };
    let pid = plan_id(job).ok();
    let started = journal_plan.is_some() && pid.as_deref() == journal_plan;
    let finished = finished_plan.is_some() && pid.as_deref() == finished_plan;
    if finished && !started {
        Ok(Start::Done(i))
    } else if started {
        Ok(Start::Resume(i))
    } else if disks[i].table_fingerprint == job.disk.table_fingerprint {
        Ok(Start::Fresh(i))
    } else {
        Err(FindError::Changed)
    }
}

/// What the agent leaves for Windows to show after it starts again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    pub ok: bool,
    pub message: String,
    pub log: Vec<String>,
}

/// Runs (or resumes) the job. Progress is printed to `console` once a
/// second; every step goes to the returned log as well.
#[allow(clippy::too_many_arguments)]
pub fn run<D: BlockWrite, V: Volumes, S: Store>(
    job: &Job,
    start: Start,
    table: Option<&PartitionTable>,
    w: &mut SafeWriter<D>,
    vols: &mut V,
    journal: &mut Journal<S>,
    console: impl Write + Send + 'static,
) -> Outcome {
    let mut log = vec![format!("Ferrodisk PreOS: {} operation(s)", job.ops.len())];
    log.extend(job.summary.iter().map(|s| format!("  - {s}")));
    let q = match queue(job) {
        Ok(q) => q,
        Err(e) => {
            log.push(format!("The plan is no longer valid: {e}"));
            return Outcome {
                ok: false,
                message: log.last().cloned().unwrap_or_default(),
                log,
            };
        }
    };
    let progress = Arc::new(Mutex::new(Progress::new(mover::progress_phases())));
    let n = job.ops.len();
    let console = Mutex::new(console);
    let ticker = {
        let p = progress.clone();
        spawn_ticker(p, Duration::from_secs(1), move |r| {
            if let Ok(mut c) = console.lock() {
                let step = ((r.done as usize).min(n.saturating_sub(1)) + 1, n);
                let _ = writeln!(c, "{}", text::line(&r, step));
            }
        })
    };
    let r = match start {
        Start::Fresh(_) => {
            log.push("Starting.".into());
            match table {
                Some(t) => exec::apply(&q, t, w, vols, journal, &progress),
                None => Err(exec::ExecError::NothingToResume),
            }
        }
        Start::Resume(_) => {
            log.push("Carrying on from where the last start stopped.".into());
            exec::resume(table, w, vols, journal, &progress)
        }
        Start::Done(_) => {
            log.push("The journal shows this job already finished on this disk.".into());
            drop(ticker);
            return Outcome {
                ok: true,
                message: "Done. The job had already finished; Windows will start next.".into(),
                log,
            };
        }
    };
    drop(ticker);
    match r {
        Ok(_) => {
            log.push("Every operation finished and was checked.".into());
            Outcome {
                ok: true,
                message: "Done. Windows will start next.".into(),
                log,
            }
        }
        Err(e) => {
            log.push(format!("Stopped: {e}"));
            Outcome {
                ok: false,
                message: format!(
                    "Ferrodisk stopped: {e} The journal keeps the progress; start the agent again to carry on."
                ),
                log,
            }
        }
    }
}

/// The plan id of the newest Apply the journal shows finished.
pub fn finished_plan<S: Store>(journal: &mut Journal<S>) -> Option<String> {
    journal
        .latest()
        .filter(|s| s.status == ferrodisk_core::journal::Status::Finished)
        .map(|s| s.plan_id)
}
