//! Device-change notifications (FAILURE-MODES L1): when a disk arrives or
//! leaves, the app reads every disk again instead of trusting old data.

use crate::{Result, WinError};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_NOTIFY_ACTION, CM_NOTIFY_EVENT_DATA, CM_NOTIFY_FILTER, CM_NOTIFY_FILTER_0, CM_NOTIFY_FILTER_0_0,
    CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE, CM_Register_Notification, CM_Unregister_Notification, CR_SUCCESS,
    HCMNOTIFICATION,
};
use windows::Win32::System::Ioctl::GUID_DEVINTERFACE_DISK;

type Callback = Box<dyn Fn() + Send + Sync>;

/// Calls a function whenever a disk interface arrives or is removed. The
/// callback runs on a system thread; keep it short (send on a channel).
/// Unregisters on drop.
pub struct DeviceWatcher {
    handle: HCMNOTIFICATION,
    // Boxed twice so the pointer handed to Windows stays fixed.
    _callback: Box<Callback>,
}

impl std::fmt::Debug for DeviceWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceWatcher").finish_non_exhaustive()
    }
}

unsafe extern "system" fn on_change(
    _h: HCMNOTIFICATION,
    context: *const core::ffi::c_void,
    _action: CM_NOTIFY_ACTION,
    _data: *const CM_NOTIFY_EVENT_DATA,
    _size: u32,
) -> u32 {
    if !context.is_null() {
        // SAFETY: `context` is the `*const Callback` registered below; the
        // `DeviceWatcher` that owns it unregisters (which waits for running
        // callbacks) before freeing it.
        let cb = unsafe { &*(context as *const Callback) };
        cb();
    }
    0
}

impl DeviceWatcher {
    pub fn start(callback: impl Fn() + Send + Sync + 'static) -> Result<DeviceWatcher> {
        let callback: Box<Callback> = Box::new(Box::new(callback));
        let filter = CM_NOTIFY_FILTER {
            cbSize: std::mem::size_of::<CM_NOTIFY_FILTER>() as u32,
            Flags: 0,
            FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
            Reserved: 0,
            u: CM_NOTIFY_FILTER_0 {
                DeviceInterface: CM_NOTIFY_FILTER_0_0 {
                    ClassGuid: GUID_DEVINTERFACE_DISK,
                },
            },
        };
        let mut handle = HCMNOTIFICATION::default();
        let ctx = (&*callback as *const Callback).cast::<core::ffi::c_void>();
        // SAFETY: `filter` is fully initialised and lives for the call;
        // `ctx` points at the heap-allocated callback, kept alive in the
        // returned watcher until it unregisters; `handle` is an out-pointer.
        let rc = unsafe { CM_Register_Notification(&filter, Some(ctx), Some(on_change), &mut handle) };
        if rc != CR_SUCCESS {
            return Err(WinError::Other(format!(
                "CM_Register_Notification failed ({})",
                rc.0
            )));
        }
        Ok(DeviceWatcher {
            handle,
            _callback: callback,
        })
    }
}

impl Drop for DeviceWatcher {
    fn drop(&mut self) {
        // SAFETY: `handle` came from a successful registration and is
        // unregistered once. This waits for in-flight callbacks, so the
        // callback box is freed only after it can no longer be called.
        let _ = unsafe { CM_Unregister_Notification(self.handle) };
    }
}

// SAFETY: the handle is an opaque registration token usable from any
// thread, and the callback is `Send + Sync`.
unsafe impl Send for DeviceWatcher {}
