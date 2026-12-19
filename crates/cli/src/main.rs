//! The `ferrodisk` command line.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use ferrodisk_core::io::FileDisk;
use ferrodisk_core::model::Snapshot;
use ferrodisk_fs::inventory::{OsDisk, describe};
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(name = "ferrodisk", version, about = "Ferrodisk disk and partition manager")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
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
}

fn main() -> Result<()> {
    let cli = Cli::parse();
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
            Ok(())
        }
    }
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
