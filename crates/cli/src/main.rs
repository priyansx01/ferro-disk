//! The `ferrodisk` command line.
//!
//! Every command that only reads works on this PC's disks (Windows) or on
//! a disk image file (`--image`, any OS). `plan` simulates a list of
//! operations and, with `--apply`, runs it through the same guard, journal
//! and executor as the window; in debug builds the guard lets that touch
//! only image files inside a `ferrodisk-harness` folder.

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use ferrodisk_core::guard::{Guard, Mode, SafeWriter};
use ferrodisk_core::identity::DiskIdentity;
use ferrodisk_core::io::{BlockDevice, FileDisk};
use ferrodisk_core::journal::{FileStore, Journal};
use ferrodisk_core::model::Snapshot;
use ferrodisk_core::plan::{Layout, PlanPart};
use ferrodisk_core::progress::{Phase, Progress};
use ferrodisk_core::queue::PendingQueue;
use ferrodisk_fs::exec::{self, ExecError, Volumes};
use ferrodisk_fs::inventory::{OsDisk, OsVolume, describe};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

#[derive(Parser, Debug)]
#[command(name = "ferrodisk", version, about = "Ferrodisk disk and partition manager")]
struct Cli {
    /// Also write a log of everything Ferrodisk does to this file.
    #[arg(long, global = true)]
    log: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(clap::Args, Debug, Clone)]
struct Image {
    /// A raw disk image file.
    #[arg(long)]
    image: PathBuf,
    /// Sector size of the image.
    #[arg(long, default_value_t = 512)]
    sector: u32,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// List disks and partitions. Reads only; changes nothing.
    List {
        /// Print JSON instead of a table.
        #[arg(long)]
        json: bool,
        /// Read a raw disk image file instead of this PC's disks.
        #[arg(long)]
        image: Option<PathBuf>,
        /// Sector size of the image.
        #[arg(long, default_value_t = 512)]
        sector: u32,
    },
    /// Simulate operations (a JSON list, as the pending queue holds them)
    /// on an image and show the result; `--apply` runs them.
    Plan {
        #[command(flatten)]
        img: Image,
        /// JSON file with the operations.
        #[arg(long)]
        ops: PathBuf,
        /// Run the plan (after showing it). Needs `--journal`.
        #[arg(long)]
        apply: bool,
        /// Journal file, on a different disk than the image.
        #[arg(long)]
        journal: Option<PathBuf>,
    },
    /// Look for partitions missing from the partition table. Reads only.
    Scan {
        #[command(flatten)]
        img: Image,
        /// Look at every sector, not just the usual starting places.
        #[arg(long)]
        deep: bool,
        #[arg(long, default_value_t = 600)]
        max_seconds: u64,
        #[arg(long)]
        json: bool,
    },
    /// List deleted files on the NTFS volume starting at byte OFFSET.
    Deleted {
        #[command(flatten)]
        img: Image,
        #[arg(long)]
        offset: u64,
        #[arg(long)]
        json: bool,
    },
    /// Read every sector and list unreadable ones. Reads only.
    Surface {
        #[command(flatten)]
        img: Image,
        #[arg(long, default_value_t = 3600)]
        max_seconds: u64,
    },
    /// Measure read speed. Reads only.
    Bench {
        #[command(flatten)]
        img: Image,
    },
    /// Show what uses the space under a folder.
    Space {
        path: PathBuf,
        #[arg(long, default_value_t = 20)]
        top: usize,
    },
    /// Find duplicate files under a folder.
    Dupes { path: PathBuf },
}

fn open_image(img: &Image) -> Result<FileDisk> {
    FileDisk::open(&img.image, img.sector).with_context(|| format!("open {}", img.image.display()))
}

/// The image as the planner sees it. Volumes on an image aren't mounted,
/// so hibernation can't be ruled out; they are treated as checked (an
/// image is never a running PC's disk).
fn image_layout(dev: &mut FileDisk, path: &Path) -> Layout {
    let table = ferrodisk_pt::read_table(dev).ok();
    let vols = table
        .map(|t| {
            t.partitions()
                .iter()
                .map(|p| OsVolume {
                    offset: p.start,
                    mounts: vec!["(image)".into()],
                    ..Default::default()
                })
                .collect()
        })
        .unwrap_or_default();
    let info = describe(
        dev,
        &OsDisk {
            path: path.display().to_string(),
            model: "Disk image".into(),
            bus: "File".into(),
            volumes: vols,
            ..Default::default()
        },
    );
    Layout::from_disk(&info, vec![])
}

/// File-system work isn't possible on an image file; Ferrodisk says so
/// rather than pretending.
#[derive(Debug)]
struct ImageVolumes;
impl Volumes for ImageVolumes {
    fn take_offline(&mut self, _: &PlanPart) -> Result<(), ExecError> {
        Ok(())
    }
    fn rescan(&mut self) -> Result<(), ExecError> {
        Ok(())
    }
    fn format(&mut self, _: &PlanPart) -> Result<(), ExecError> {
        Err(ExecError::Volume(
            "Formatting needs Windows; it can't be done on an image file.".into(),
        ))
    }
    fn set_label(&mut self, _: &PlanPart) -> Result<(), ExecError> {
        Err(ExecError::Volume(
            "Labels need Windows; they can't be set on an image file.".into(),
        ))
    }
    fn set_letter(&mut self, _: &PlanPart, _: Option<char>) -> Result<(), ExecError> {
        Ok(())
    }
    fn shrink_fs(&mut self, _: &PlanPart, _: u64) -> Result<(), ExecError> {
        Err(ExecError::Volume("Shrinking a file system needs Windows.".into()))
    }
    fn extend_fs(&mut self, _: &PlanPart) -> Result<(), ExecError> {
        Err(ExecError::Volume("Extending a file system needs Windows.".into()))
    }
}

fn progress() -> Mutex<Progress> {
    Mutex::new(Progress::new(ferrodisk_core::mover::progress_phases()))
}

fn plan(img: &Image, ops: &Path, apply: bool, journal: Option<&Path>) -> Result<()> {
    let mut dev = open_image(img)?;
    let base = image_layout(&mut dev, &img.image);
    let ops: Vec<ferrodisk_core::plan::Op> =
        serde_json::from_slice(&std::fs::read(ops).with_context(|| format!("read {}", ops.display()))?)?;
    let mut q = PendingQueue::new(base, 1);
    for (i, op) in ops.into_iter().enumerate() {
        let d = op.describe();
        q.push(op)
            .map_err(|e| anyhow::anyhow!("operation {} ({d}) can't be planned: {e}", i + 1))?;
        println!("{}. {d}", i + 1);
    }
    println!("Plan {} leaves:", q.plan_id());
    for p in &q.current().parts {
        println!(
            "  partition {}: {} to {} ({})",
            p.id,
            p.start,
            p.end(),
            p.fs.name()
        );
    }
    if !apply {
        println!("Nothing was written. Add --apply to run it.");
        return Ok(());
    }
    let Some(journal) = journal else {
        bail!("--apply needs --journal FILE (on a different disk than the image)");
    };
    let table = ferrodisk_pt::read_table(&mut dev).unwrap_or(ferrodisk_pt::PartitionTable::None);
    drop(dev);
    let mut dev = FileDisk::open_rw(&img.image, img.sector)?;
    let id = DiskIdentity::image_file(&mut dev, img.image.clone())?;
    let token = Guard::new(Mode::Normal)
        .authorize(&id, &exec::plan_extents(&q), &q.plan_id())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let mut w = SafeWriter::open(dev, token, &id).map_err(|e| anyhow::anyhow!("{e}"))?;
    let mut j = Journal::open(FileStore::open(journal)?);
    exec::apply(&q, &table, &mut w, &mut ImageVolumes, &mut j, &progress())?;
    w.finish()?;
    println!("Applied.");
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    if let Some(log) = &cli.log {
        let f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .with_context(|| format!("open log {}", log.display()))?;
        tracing_subscriber::fmt()
            .with_writer(Mutex::new(f))
            .with_ansi(false)
            .init();
        tracing::info!(args = ?std::env::args().collect::<Vec<_>>(), "ferrodisk started");
    }
    match cli.cmd {
        Cmd::List { json, image, sector } => {
            let snap = match image {
                Some(path) => {
                    let mut dev =
                        FileDisk::open(&path, sector).with_context(|| format!("open {}", path.display()))?;
                    let os = OsDisk {
                        path: path.display().to_string(),
                        model: "Disk image".into(),
                        bus: "File".into(),
                        ..Default::default()
                    };
                    Snapshot {
                        generation: 1,
                        disks: vec![describe(&mut dev, &os)],
                        errors: vec![],
                    }
                }
                None => this_pc()?,
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&snap)?);
            } else {
                print!("{}", ferrodisk_cli::render_snapshot(&snap));
            }
        }
        Cmd::Plan {
            img,
            ops,
            apply,
            journal,
        } => plan(&img, &ops, apply, journal.as_deref())?,
        Cmd::Scan {
            img,
            deep,
            max_seconds,
            json,
        } => {
            let mut dev = open_image(&img)?;
            let known: Vec<(u64, u64)> = ferrodisk_pt::read_table(&mut dev)
                .map(|t| t.partitions().iter().map(|p| (p.start, p.len)).collect())
                .unwrap_or_default();
            let depth = if deep {
                ferrodisk_recovery::scan::Depth::Deep
            } else {
                ferrodisk_recovery::scan::Depth::Quick
            };
            let r = ferrodisk_recovery::scan::scan(&mut dev, depth, &known, Duration::from_secs(max_seconds));
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                for f in &r.found {
                    println!(
                        "{} at byte {}, {} bytes, found from its {}{}",
                        f.fs.name(),
                        f.start,
                        f.len,
                        f.how,
                        if f.verified { "; its MFT opens" } else { "" }
                    );
                }
                if r.found.is_empty() {
                    println!("No lost partitions found.");
                }
                if r.partial {
                    println!(
                        "Stopped at the time limit after {} bytes; results are partial.",
                        r.scanned
                    );
                }
            }
        }
        Cmd::Deleted { img, offset, json } => {
            let mut dev = open_image(&img)?;
            let len = dev.len() - offset;
            let list = ferrodisk_recovery::undelete::list(&mut dev, offset, len)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else {
                for d in &list {
                    println!(
                        "record {}: {} ({} bytes){}",
                        d.record,
                        d.name,
                        d.size,
                        if d.is_dir { ", folder" } else { "" }
                    );
                }
                if list.is_empty() {
                    println!("No deleted files found.");
                }
            }
        }
        Cmd::Surface { img, max_seconds } => {
            let mut dev = open_image(&img)?;
            let p = Mutex::new(Progress::new(vec![Phase {
                name: "Reading every sector".into(),
                weight: 1.0,
            }]));
            let r = ferrodisk_health::surface::scan(&mut dev, 4 << 20, Duration::from_secs(max_seconds), &p);
            println!("{}", serde_json::to_string_pretty(&r)?);
        }
        Cmd::Bench { img } => {
            let mut dev = open_image(&img)?;
            let b = ferrodisk_health::bench::read_bench(&mut dev, 256 << 20, 2000)?;
            println!(
                "Sequential read: {:.0} MB/s. Random 4 KiB reads: {:.0} per second.",
                b.sequential_mb_s, b.random_4k_iops
            );
        }
        Cmd::Space { path, top } => {
            let (n, w) = ferrodisk_tools::space::walk(&path, top);
            println!("{} bytes in {} files under {}", n.bytes, n.files, path.display());
            for c in n.children.iter().take(top) {
                println!("  {:>14}  {}", c.bytes, c.path.display());
            }
            println!("Largest files:");
            for (p, b) in &w.largest {
                println!("  {b:>14}  {}", p.display());
            }
            for (p, why) in &w.skipped {
                println!("Couldn't read {}: {why}", p.display());
            }
        }
        Cmd::Dupes { path } => {
            let (_, w) = ferrodisk_tools::space::walk(&path, usize::MAX / 8);
            let groups = ferrodisk_tools::dupes::duplicates(&w.largest);
            for (size, g) in &groups {
                println!("{} copies of {size} bytes:", g.len());
                for p in g {
                    println!("  {}", p.display());
                }
            }
            if groups.is_empty() {
                println!("No duplicate files.");
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
fn this_pc() -> Result<Snapshot> {
    ferrodisk_win::elevation::require_elevated()?;
    Ok(ferrodisk_win::inventory::snapshot(1))
}

#[cfg(not(windows))]
fn this_pc() -> Result<Snapshot> {
    anyhow::bail!("listing this PC's disks needs Windows; use --image to read a disk image file")
}
