//! Is this process running elevated (as administrator)? (FAILURE-MODES P0-6)

use crate::handle::Owned;
use crate::{Result, WinError};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// The message shown when Ferrodisk isn't elevated.
pub const NOT_ELEVATED_MESSAGE: &str = "Ferrodisk needs to run as administrator to read and change disks. Right-click it and choose \"Run as administrator\".";

pub fn is_elevated() -> Result<bool> {
    let mut token = HANDLE::default();
    // SAFETY: returns a pseudo-handle for this process; it needs no closing.
    let me = unsafe { GetCurrentProcess() };
    // SAFETY: `me` is the process pseudo-handle; `token` is a valid
    // out-pointer.
    unsafe { OpenProcessToken(me, TOKEN_QUERY, &mut token) }
        .map_err(|e| WinError::from_win("OpenProcessToken", e))?;
    let token = Owned::new(token);
    let mut elev = TOKEN_ELEVATION::default();
    let mut len = 0u32;
    // SAFETY: the output buffer is a TOKEN_ELEVATION of the size passed, as
    // TokenElevation requires; `len` is a valid out-pointer.
    unsafe {
        GetTokenInformation(
            token.raw(),
            TokenElevation,
            Some((&mut elev as *mut TOKEN_ELEVATION).cast()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
    }
    .map_err(|e| WinError::from_win("GetTokenInformation", e))?;
    Ok(elev.TokenIsElevated != 0)
}

/// Returns an error with [`NOT_ELEVATED_MESSAGE`] unless elevated.
pub fn require_elevated() -> Result<()> {
    if is_elevated()? {
        Ok(())
    } else {
        Err(WinError::Other(NOT_ELEVATED_MESSAGE.into()))
    }
}
