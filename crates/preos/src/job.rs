//! The job file Windows leaves for the PreOS agent.
//!
//! Layout: a first line `FDJOB1 <blake3 of the rest>`, then the job as JSON.
//! The agent refuses a file whose hash doesn't match (torn or edited), whose
//! format it doesn't know, or that is for a disk it can't find exactly once.

use ferrodisk_core::identity::DiskIdentity;
use ferrodisk_core::plan::{Layout, Op};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const MAGIC: &str = "FDJOB1";

/// What identifies the disk, independent of its number.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskMatch {
    pub model: String,
    pub serial: String,
    pub size_bytes: u64,
    pub logical_sector: u32,
    /// The partition tables' fingerprint when the job was made.
    pub table_fingerprint: String,
}

impl DiskMatch {
    pub fn of(id: &DiskIdentity) -> DiskMatch {
        DiskMatch {
            model: id.model.clone(),
            serial: id.serial.clone(),
            size_bytes: id.size_bytes,
            logical_sector: id.logical_sector,
            table_fingerprint: id.table_fingerprint.clone(),
        }
    }

    /// Same physical disk (the table may have changed since).
    pub fn same_disk(&self, id: &DiskIdentity) -> bool {
        self.model == id.model
            && self.serial == id.serial
            && self.size_bytes == id.size_bytes
            && self.logical_sector == id.logical_sector
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub format: u32,
    pub disk: DiskMatch,
    /// The layout planned against, already as the agent sees it
    /// ([`Layout::for_preos`]).
    pub base: Layout,
    pub generation: u64,
    pub ops: Vec<Op>,
    /// What the user saw in the pending queue, for the log.
    pub summary: Vec<String>,
    /// The disk model the user typed in Windows to confirm writing to a
    /// real disk (release builds with physical writes only); empty for
    /// harness disks.
    #[serde(default)]
    pub confirmation: String,
}

#[derive(Debug, thiserror::Error)]
pub enum JobError {
    #[error("The job file couldn't be read: {0}")]
    Io(#[from] std::io::Error),
    #[error("The job file is damaged or was changed after Ferrodisk wrote it, so it was not run.")]
    Damaged,
    #[error("The job file is from a different version of Ferrodisk (format {0}).")]
    Format(u32),
    #[error("The job file couldn't be understood: {0}")]
    Json(#[from] serde_json::Error),
}

impl Job {
    pub fn to_bytes(&self) -> Result<Vec<u8>, JobError> {
        let body = serde_json::to_vec_pretty(self)?;
        let mut out = format!("{MAGIC} {}\n", blake3::hash(&body).to_hex()).into_bytes();
        out.extend_from_slice(&body);
        Ok(out)
    }

    pub fn from_bytes(b: &[u8]) -> Result<Job, JobError> {
        let nl = b.iter().position(|&c| c == b'\n').ok_or(JobError::Damaged)?;
        let head = std::str::from_utf8(&b[..nl]).map_err(|_| JobError::Damaged)?;
        let body = &b[nl + 1..];
        let mut it = head.split(' ');
        if it.next() != Some(MAGIC) || it.next() != Some(blake3::hash(body).to_hex().as_str()) {
            return Err(JobError::Damaged);
        }
        let job: Job = serde_json::from_slice(body)?;
        if job.format != 1 {
            return Err(JobError::Format(job.format));
        }
        Ok(job)
    }

    /// Writes the job next to its final name and renames it into place, so
    /// a crash leaves either the old file or the new one.
    pub fn write(&self, path: &Path) -> Result<(), JobError> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = path.with_extension("tmp");
        {
            use std::io::Write;
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(&self.to_bytes()?)?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn read(path: &Path) -> Result<Job, JobError> {
        Job::from_bytes(&std::fs::read(path)?)
    }
}
