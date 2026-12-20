//! Windows back end for Ferrodisk.
//!
//! This is the only crate allowed to use `unsafe`. Every Win32 call is
//! wrapped in a safe function here, with a comment saying what the call
//! (and, for IOCTLs, the control code) does and why the buffers are valid.
//! On other platforms the crate builds empty, so `cargo test` on Linux still
//! covers the platform-free crates.

pub mod bus;

#[cfg(windows)]
pub mod adk;
#[cfg(windows)]
pub mod boot;
#[cfg(windows)]
pub mod clone;
#[cfg(windows)]
pub mod deps;
#[cfg(windows)]
pub mod devwatch;
#[cfg(windows)]
pub mod elevation;
#[cfg(windows)]
mod handle;
#[cfg(windows)]
pub mod inventory;
#[cfg(windows)]
pub mod ioctl;
#[cfg(windows)]
pub mod query;
#[cfg(windows)]
pub mod raw;
#[cfg(windows)]
pub mod smart;
#[cfg(windows)]
pub mod vhdx;
#[cfg(windows)]
pub mod volops;
#[cfg(windows)]
pub mod volumes;
#[cfg(windows)]
pub mod vss;
#[cfg(windows)]
mod wide;

/// Errors from the Windows back end.
#[derive(Debug, thiserror::Error)]
pub enum WinError {
    #[error("{call} failed: {message} (code {code:#x})")]
    Win32 {
        call: &'static str,
        code: u32,
        message: String,
    },
    #[error("{0}")]
    Other(String),
    #[error(transparent)]
    Io(#[from] ferrodisk_core::io::IoError),
}

#[cfg(windows)]
impl WinError {
    pub(crate) fn from_win(call: &'static str, e: windows::core::Error) -> Self {
        WinError::Win32 {
            call,
            code: e.code().0 as u32,
            message: e.message(),
        }
    }

    pub(crate) fn from_code(call: &'static str, code: windows::Win32::Foundation::WIN32_ERROR) -> Self {
        let e = windows::core::Error::from(code.to_hresult());
        WinError::Win32 {
            call,
            code: code.0,
            message: e.message(),
        }
    }

    /// The Win32 error code, if this is a Win32 failure.
    pub fn code(&self) -> Option<u32> {
        match self {
            WinError::Win32 { code, .. } => Some(*code),
            _ => None,
        }
    }
}

pub type Result<T> = std::result::Result<T, WinError>;
