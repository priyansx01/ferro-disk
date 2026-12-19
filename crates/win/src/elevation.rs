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

/// Starts this program again with administrator rights (Windows shows its
/// UAC prompt) and returns `true` if the new copy started. Used by the
/// window instead of a `requireAdministrator` manifest, because GPUI already
/// embeds its own manifest and an executable can only carry one.
pub fn relaunch_elevated() -> bool {
    use crate::wide::to_wide;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::PCWSTR;
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let verb = to_wide("runas");
    let file = to_wide(exe.as_os_str());
    let args: Vec<String> = std::env::args().skip(1).collect();
    let params = to_wide(args.join(" "));
    // SAFETY: all strings are NUL-terminated and outlive the call; no
    // window handle or working folder is passed.
    let h = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR(params.as_ptr()),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // Values above 32 mean success.
    h.0 as usize > 32
}
