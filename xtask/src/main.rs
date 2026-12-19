//! `cargo xtask` entry point.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use ferrodisk_core::manifest::{Manifest, fill_dir};
use ferrodisk_core::units::parse_size;
use std::path::PathBuf;
use xtask::{harness_dir, manifest_path, mount_dir};

#[derive(Parser, Debug)]
#[command(name = "xtask", about = "Ferrodisk developer tasks")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// VHDX test disks (Windows, elevated).
    #[command(subcommand)]
    Vhdx(Vhdx),
}

#[derive(Subcommand, Debug)]
enum Vhdx {
    /// Create an empty, dynamically expanding VHDX in the harness folder.
    Create {
        #[arg(long)]
        name: String,
        #[arg(long, default_value = "1GiB")]
        size: String,
        #[arg(long, default_value_t = 512)]
        sector: u32,
    },
    /// Attach a VHDX (no drive letters) until `detach`.
    Attach {
        #[arg(long)]
        name: String,
    },
    /// Write a GPT with one NTFS partition and mount it under mnt/<name>.
    Partition {
        #[arg(long)]
        name: String,
    },
    /// Fill a folder (default: the disk's mount folder) with test files and
    /// save their hash manifest.
    Fill {
        #[arg(long)]
        name: String,
        #[arg(long)]
        dir: Option<PathBuf>,
        #[arg(long, default_value_t = 1000)]
        files: usize,
        #[arg(long, default_value = "256MiB")]
        budget: String,
        #[arg(long, default_value_t = 1)]
        seed: u64,
    },
    /// Check every file against the saved manifest.
    Verify {
        #[arg(long)]
        name: String,
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Detach an attached VHDX.
    Detach {
        #[arg(long)]
        name: String,
    },
    /// Delete a detached VHDX and its manifest.
    Delete {
        #[arg(long)]
        name: String,
    },
    /// Detach and delete everything in the harness folder.
    Cleanup,
    /// The Phase 0 exit check: create, attach, partition, fill, verify,
    /// detach, re-attach, verify again, detach, delete.
    Roundtrip {
        #[arg(long, default_value = "rt")]
        name: String,
        #[arg(long, default_value = "1GiB")]
        size: String,
        #[arg(long, default_value_t = 1000)]
        files: usize,
        #[arg(long, default_value = "256MiB")]
        budget: String,
    },
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    let Cmd::Vhdx(cmd) = cli.cmd;
    let dir = harness_dir()?;
    match cmd {
        Vhdx::Fill {
            name,
            dir: target,
            files,
            budget,
            seed,
        } => {
            let target = target.map_or_else(|| mount_dir(&dir, &name), Ok)?;
            std::fs::create_dir_all(&target)?;
            let budget = parse_size(&budget)?;
            let rep = fill_dir(&target, files, budget, seed)
                .with_context(|| format!("fill {}", target.display()))?;
            let m = Manifest::build(&target)?;
            m.save(&manifest_path(&dir, &name)?)?;
            println!("wrote {} files, {} bytes, manifest saved", rep.files, rep.bytes);
            Ok(())
        }
        Vhdx::Verify { name, dir: target } => {
            let target = target.map_or_else(|| mount_dir(&dir, &name), Ok)?;
            let want = Manifest::load(&manifest_path(&dir, &name)?)?;
            let got = Manifest::build(&target)?;
            let diffs = want.compare(&got);
            if diffs.is_empty() {
                println!("all {} files match", want.files.len());
                Ok(())
            } else {
                for d in diffs.iter().take(50) {
                    eprintln!("{d}");
                }
                anyhow::bail!("{} differences", diffs.len())
            }
        }
        other => windows_only(&dir, other),
    }
}

#[cfg(windows)]
fn windows_only(dir: &std::path::Path, cmd: Vhdx) -> Result<()> {
    use xtask::win;
    ferrodisk_win::elevation::require_elevated()?;
    match cmd {
        Vhdx::Create { name, size, sector } => {
            let p = win::create(dir, &name, parse_size(&size)?, sector)?;
            println!("{}", p.display());
        }
        Vhdx::Attach { name } => println!("{}", win::attach(dir, &name)?),
        Vhdx::Partition { name } => println!("{}", win::partition(dir, &name)?.display()),
        Vhdx::Detach { name } => win::detach(dir, &name)?,
        Vhdx::Delete { name } => win::delete(dir, &name)?,
        Vhdx::Cleanup => win::cleanup(dir)?,
        Vhdx::Roundtrip {
            name,
            size,
            files,
            budget,
        } => win::roundtrip(dir, &name, parse_size(&size)?, files, parse_size(&budget)?)?,
        Vhdx::Fill { .. } | Vhdx::Verify { .. } => unreachable!("handled above"),
    }
    Ok(())
}

#[cfg(not(windows))]
fn windows_only(_dir: &std::path::Path, _cmd: Vhdx) -> Result<()> {
    anyhow::bail!(
        "this command needs Windows (the Virtual Disk API); fill and verify work anywhere with --dir"
    )
}
