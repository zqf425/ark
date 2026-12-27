//! Blocking bridge to Apple Speech. All pointers are borrowed for the single
//! synchronous call. Only Objective-C objects escape into framework callbacks.

use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicU8, Ordering};

unsafe extern "C" {
    fn ark_dictate_zh_cn(
        context: *const c_void,
        poll: extern "C" fn(*const c_void) -> u8,
        output: *mut u8,
        capacity: usize,
    ) -> c_int;
}

extern "C" fn poll(context: *const c_void) -> u8 {
    // SAFETY: macos.m only polls on the invoking thread before the FFI returns.
    let signal = unsafe { &*context.cast::<AtomicU8>() };
    match signal.load(Ordering::Acquire) {
        super::STOP => 1,
        super::CANCEL => 2,
        _ => 0,
    }
}

/// Run one on-device Mandarin dictation on a worker thread.
///
/// Takes a borrowed `AtomicU8` for stop/cancel. Returns the final UTF-8
/// transcript as `String` or a stable `&'static str` error code.
pub(super) fn recognize(signal: &AtomicU8) -> Result<String, &'static str> {
    // A fixed upper bound avoids transferring an allocation across the ABI.
    let mut output = vec![0u8; 16 * 1024];
    // SAFETY: both buffers outlive the call. The bridge checks the capacity
    // and writes the transcript once, synchronously, after recognition ends.
    let result = unsafe {
        ark_dictate_zh_cn(
            std::ptr::from_ref(signal).cast(),
            poll,
            output.as_mut_ptr(),
            output.len(),
        )
    };
    if signal.load(Ordering::Acquire) == super::CANCEL {
        return Err("cancelled");
    }
    match result {
        -1 => Err("permission_denied"),
        -2 => Err("microphone"),
        -3 => Err("offline_unavailable"),
        -4 => Err("recognizer_missing"),
        -5 => Err("no_speech"),
        -6 => Err("timeout"),
        -7 => Err("cancelled"),
        size if size > 0 && size as usize <= output.len() => {
            output.truncate(size as usize);
            String::from_utf8(output).map_err(|_| "failed")
        }
        _ => Err("failed"),
    }
}
