//! The VHDX test harness (FAILURE-MODES P0-1 to P0-5).
//!
//! Every test disk lives in a folder named `ferrodisk-harness`; that is the
//! only place a debug build's safety guard lets anything write. Disks are
//! found by the path Windows gives the attached VHDX handle, never by a disk
//! number.

use anyhow::{Context, Result, bail};
use ferrodisk_core::guard::HARNESS_DIR_NAME;
use std::path::{Path, PathBuf};

/// The harness folder: `$FERRODISK_HARNESS` if set (it must end in a
/// `ferrodisk-harness` folder), else `<workspace>/target/ferrodisk-harness`.
pub fn harness_dir() -> Result<PathBuf> {
    let dir = match std::env::var_os("FERRODISK_HARNESS") {
        Some(d) => PathBuf::from(d),
        None => {
            let ws = Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .context("xtask has no parent folder")?;
            ws.join("target").join(HARNESS_DIR_NAME)
        }
    };
    if dir.file_name().and_then(|n| n.to_str()) != Some(HARNESS_DIR_NAME) {
        bail!(
            "the harness folder must be named {HARNESS_DIR_NAME}, got {}",
            dir.display()
        );
    }
    std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    let dir = std::path::absolute(&dir)?;
    Ok(dir)
}

/// Checks a disk name is a plain file stem, so it can't escape the folder.
pub fn check_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !ok {
        bail!("disk names may only use letters, digits, - and _ (got {name:?})");
    }
    Ok(())
}

pub fn vhdx_path(dir: &Path, name: &str) -> Result<PathBuf> {
    check_name(name)?;
    Ok(dir.join(format!("{name}.vhdx")))
}

pub fn mount_dir(dir: &Path, name: &str) -> Result<PathBuf> {
    check_name(name)?;
    Ok(dir.join("mnt").join(name))
}

pub fn manifest_path(dir: &Path, name: &str) -> Result<PathBuf> {
    check_name(name)?;
    Ok(dir.join(format!("{name}.manifest.json")))
}

#[cfg(windows)]
pub mod win;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_escape() {
        assert!(check_name("t1").is_ok());
        assert!(check_name("my-disk_2").is_ok());
        for bad in ["", "..", "a/b", r"a\b", "c:", "x.vhdx", &"a".repeat(65)] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
    }
}
