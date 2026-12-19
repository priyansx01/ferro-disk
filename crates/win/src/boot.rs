//! Boot repair steps on Windows for a cloned system (see
//! `ferrodisk_clone::boot` for what each one is for).
//!
//! The clone's SYSTEM hive is edited offline with `reg.exe load` /
//! `unload`, which needs administrator rights (it uses the backup and
//! restore privileges).

use crate::{Result, WinError};
use std::path::Path;
use std::process::Command;

fn run(program: &str, args: &[&str]) -> Result<String> {
    let out = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| WinError::Other(format!("couldn't run {program}: {e}")))?;
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    if !out.status.success() {
        return Err(WinError::Other(format!(
            "{program} {} failed: {}{}",
            args.join(" "),
            text.trim(),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(text)
}

/// A hive loaded under `HKLM\<name>` until dropped.
#[derive(Debug)]
struct Loaded(String);

impl Loaded {
    fn new(hive: &Path) -> Result<Loaded> {
        let name = format!("FD_OFFLINE_{}", std::process::id());
        run(
            "reg",
            &["load", &format!(r"HKLM\{name}"), &hive.to_string_lossy()],
        )?;
        Ok(Loaded(name))
    }
    fn key(&self) -> String {
        format!(r"HKLM\{}\MountedDevices", self.0)
    }
}

impl Drop for Loaded {
    fn drop(&mut self) {
        // A hive stays loaded while any handle to it is open; retry briefly.
        for _ in 0..10 {
            if run("reg", &["unload", &format!(r"HKLM\{}", self.0)]).is_ok() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        tracing::error!(key = %self.0, "couldn't unload an offline hive");
    }
}

fn value_name(letter: char) -> String {
    format!(r"\DosDevices\{}:", letter.to_ascii_uppercase())
}

/// Sets `\DosDevices\<letter>:` in the offline SYSTEM hive at `hive` (the
/// clone's `Windows\System32\config\SYSTEM`) to `value`.
pub fn set_offline_mount(hive: &Path, letter: char, value: &[u8]) -> Result<()> {
    let h = Loaded::new(hive)?;
    let hex: String = value.iter().map(|b| format!("{b:02x}")).collect();
    run(
        "reg",
        &[
            "add",
            &h.key(),
            "/v",
            &value_name(letter),
            "/t",
            "REG_BINARY",
            "/d",
            &hex,
            "/f",
        ],
    )?;
    Ok(())
}

/// Reads `\DosDevices\<letter>:` from the offline hive at `hive`.
pub fn read_offline_mount(hive: &Path, letter: char) -> Result<Option<Vec<u8>>> {
    let h = Loaded::new(hive)?;
    let name = value_name(letter);
    let Ok(out) = run("reg", &["query", &h.key(), "/v", &name]) else {
        return Ok(None);
    };
    Ok(out.lines().find_map(|l| {
        let mut it = l.split_whitespace();
        (it.next()? == name && it.next()? == "REG_BINARY").then(|| {
            let hex = it.next().unwrap_or("");
            (0..hex.len() / 2)
                .filter_map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok())
                .collect()
        })
    }))
}

/// Copies boot files to the clone's boot partition (`bcdboot`).
pub fn bcdboot(args: &[String]) -> Result<String> {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    run("bcdboot", &a)
}
