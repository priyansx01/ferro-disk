//! A safe wrapper around `DeviceIoControl` with byte buffers.

use crate::{Result, WinError};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::IO::DeviceIoControl;

/// Sends control code `code` to the device behind `h`, with `input` as the
/// input buffer and `output` as the output buffer. Returns the number of
/// bytes the driver wrote to `output`.
pub(crate) fn call(
    h: HANDLE,
    code: u32,
    name: &'static str,
    input: &[u8],
    output: &mut [u8],
) -> Result<usize> {
    let mut returned = 0u32;
    let in_ptr = (!input.is_empty()).then_some(input.as_ptr().cast());
    let out_ptr = (!output.is_empty()).then_some(output.as_mut_ptr().cast());
    // SAFETY: `input` and `output` are live slices whose lengths are passed
    // with them, so the driver reads and writes only inside them; `returned`
    // outlives the call; the handle is synchronous, so no OVERLAPPED is used.
    unsafe {
        DeviceIoControl(
            h,
            code,
            in_ptr,
            input.len() as u32,
            out_ptr,
            output.len() as u32,
            Some(&mut returned),
            None,
        )
    }
    .map_err(|e| WinError::from_win(name, e))?;
    Ok(returned as usize)
}

/// Bytes of a plain-old-data value, for IOCTL input buffers.
pub(crate) fn bytes_of<T: Copy>(v: &T) -> &[u8] {
    // SAFETY: `T: Copy` structs from the windows crate are `repr(C)` plain
    // data; viewing one as bytes for its exact size is sound for reading.
    unsafe { std::slice::from_raw_parts((v as *const T).cast::<u8>(), std::mem::size_of::<T>()) }
}

/// Reads a `T` from the start of `buf`. Panics if `buf` is too short.
pub(crate) fn read_struct<T: Copy>(buf: &[u8]) -> T {
    assert!(buf.len() >= std::mem::size_of::<T>(), "IOCTL output too short");
    // SAFETY: length checked above; `read_unaligned` copes with any
    // alignment, and `T` is plain data from the windows crate for which
    // every bit pattern the driver writes is valid.
    unsafe { std::ptr::read_unaligned(buf.as_ptr().cast::<T>()) }
}
