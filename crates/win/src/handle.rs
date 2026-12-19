//! An owned Win32 handle that is closed on drop.

use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};

#[derive(Debug)]
pub(crate) struct Owned(HANDLE);

impl Owned {
    /// Takes ownership of `h`. The caller must own it (nobody else closes it).
    pub(crate) fn new(h: HANDLE) -> Owned {
        Owned(h)
    }

    pub(crate) fn raw(&self) -> HANDLE {
        self.0
    }

    pub(crate) fn is_valid(&self) -> bool {
        !self.0.is_invalid() && self.0 != INVALID_HANDLE_VALUE
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        if self.is_valid() {
            // SAFETY: `self.0` is a handle this value owns and no one else
            // closes; after drop it is never used again.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

// SAFETY: Win32 kernel handles may be used and closed from any thread.
unsafe impl Send for Owned {}
