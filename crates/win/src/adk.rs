//! Finds the Windows ADK and its WinPE add-on, which building PreOS media
//! needs (Ferrodisk can't ship WinPE itself).

use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adk {
    pub kits_root: PathBuf,
    /// The WinPE add-on (copype.cmd) is installed too.
    pub winpe: bool,
}

/// Reads `KitsRoot10` from the registry (`reg query`, 32-bit view where
/// the ADK registers itself).
pub fn find() -> Option<Adk> {
    let out = std::process::Command::new("reg")
        .args([
            "query",
            r"HKLM\SOFTWARE\WOW6432Node\Microsoft\Windows Kits\Installed Roots",
            "/v",
            "KitsRoot10",
        ])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let root = text.lines().find_map(|l| {
        let l = l.trim();
        l.strip_prefix("KitsRoot10")
            .and_then(|r| r.trim_start().strip_prefix("REG_SZ"))
            .map(|r| PathBuf::from(r.trim()))
    })?;
    let winpe = root
        .join(r"Assessment and Deployment Kit\Windows Preinstallation Environment\copype.cmd")
        .exists();
    Some(Adk {
        kits_root: root,
        winpe,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn find_never_fails_hard() {
        // On the runner the SDK may be there without the ADK; either way
        // this must answer, not panic.
        let a = super::find();
        eprintln!("ADK: {a:?}");
    }
}
