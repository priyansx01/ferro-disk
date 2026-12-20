//! Volume Shadow Copy snapshots for live clones (L6).
//!
//! A snapshot freezes a volume's contents at one moment while Windows keeps
//! running, so a clone of a volume in use is consistent. Anything written
//! after the snapshot is *not* in the clone; the app says so before a live
//! clone starts.
//!
//! Snapshots are made through WMI's `Win32_ShadowCopy.Create` (run in
//! PowerShell) rather than the VSS COM interfaces for now. The snapshot is
//! deleted when the [`Snapshot`] is dropped.

use crate::{Result, WinError};

#[derive(Debug)]
pub struct Snapshot {
    /// The shadow copy's ID (a GUID in braces).
    pub id: String,
    /// The device to read it from, such as
    /// `\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopy3`.
    pub device: String,
    /// The volume it is a snapshot of.
    pub volume: String,
}

fn powershell(script: &str) -> Result<String> {
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output()
        .map_err(|e| WinError::Other(format!("couldn't run PowerShell: {e}")))?;
    if !out.status.success() {
        return Err(WinError::Other(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// What a shadow-copy result code means.
pub fn describe_result(code: u32) -> &'static str {
    match code {
        0 => "success",
        1 => "access denied (Ferrodisk needs to run as administrator)",
        2 => "invalid argument",
        3 => "the volume wasn't found",
        4 => "the volume doesn't support shadow copies",
        5 => "shadow copies are turned off for this volume's context",
        6 => "there isn't enough storage for the shadow copy",
        7 => "a shadow copy is already being made",
        8 => "the shadow copy service timed out while preparing",
        9 => "the shadow copy service is busy",
        10 => "the shadow copy service timed out while making the copy",
        11 => "the shadow copy service hit an unexpected error",
        12 => "the volume's file system doesn't support shadow copies",
        13 => "the shadow copy limit for this volume has been reached",
        _ => "an unknown shadow copy error",
    }
}

/// Makes a snapshot of `volume`: a drive root like `E:\` or a volume GUID
/// path ending in a backslash.
pub fn create(volume: &str) -> Result<Snapshot> {
    let mut v = volume.to_string();
    if !v.ends_with('\\') {
        v.push('\\');
    }
    let q = v.replace('\'', "''");
    let out = powershell(&format!(
        "$r = Invoke-CimMethod -ClassName Win32_ShadowCopy -MethodName Create \
         -Arguments @{{Volume='{q}'; Context='ClientAccessible'}}; \
         if ($r.ReturnValue -ne 0) {{ Write-Output \"ERR|$($r.ReturnValue)\"; exit 0 }}; \
         $s = Get-CimInstance Win32_ShadowCopy | Where-Object ID -eq $r.ShadowID; \
         Write-Output \"OK|$($r.ShadowID)|$($s.DeviceObject)\""
    ))?;
    let line = out.lines().last().unwrap_or_default();
    let parts: Vec<&str> = line.split('|').collect();
    match parts.as_slice() {
        ["OK", id, dev] if dev.starts_with(r"\\?\GLOBALROOT\Device\") => Ok(Snapshot {
            id: id.to_string(),
            device: dev.to_string(),
            volume: v,
        }),
        ["ERR", code] => {
            let c: u32 = code.trim().parse().unwrap_or(u32::MAX);
            Err(WinError::Other(format!(
                "Windows couldn't make a shadow copy of {v}: {} (code {c}).",
                describe_result(c)
            )))
        }
        _ => Err(WinError::Other(format!(
            "unexpected answer from the shadow copy service: {out}"
        ))),
    }
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        let id = self.id.replace('\'', "''");
        if let Err(e) = powershell(&format!(
            "Get-CimInstance Win32_ShadowCopy | Where-Object ID -eq '{id}' | Remove-CimInstance"
        )) {
            tracing::warn!(id = %self.id, error = %e, "couldn't delete a shadow copy");
        }
    }
}
