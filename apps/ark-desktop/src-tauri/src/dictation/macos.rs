//! Blocking bridge to Apple Speech. All pointers are borrowed for the single
//! synchronous call. Only Objective-C objects escape into framework callbacks.

use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicU8, Ordering};

struct Capture<'a> {
    signal: &'a AtomicU8,
    feedback: &'a super::Feedback,
}

unsafe extern "C" {
    fn ark_dictate_zh_cn(
        context: *const c_void,
        poll: extern "C" fn(*const c_void) -> u8,
        update: extern "C" fn(*const c_void, f32, *const u8, usize) -> u8,
        finishing: extern "C" fn(*const c_void),
        output: *mut u8,
        capacity: usize,
    ) -> c_int;
}

extern "C" fn poll(context: *const c_void) -> u8 {
    // SAFETY: macos.m only polls on the invoking thread before the FFI returns.
    let capture = unsafe { &*context.cast::<Capture<'_>>() };
    match capture.signal.load(Ordering::Acquire) {
        super::STOP => 1,
        super::CANCEL => 2,
        _ => 0,
    }
}

// Map -50 dBFS through full scale to the shared 0..100 meter on the worker.
fn level(power: f32) -> u8 {
    if power <= 0.0 || !power.is_finite() {
        return 0;
    }
    (100.0 + 20.0 * power.log10()).round().clamp(0.0, 100.0) as u8
}

extern "C" fn update(context: *const c_void, power: f32, bytes: *const u8, len: usize) -> u8 {
    // SAFETY: only the worker invokes this synchronous callback. The capture
    // lives on its stack and NSData retains the bytes until this call returns.
    let capture = unsafe { &*context.cast::<Capture<'_>>() };
    if capture.signal.load(Ordering::Acquire) == super::CANCEL {
        return 1;
    }
    let preview = if bytes.is_null() || len == 0 {
        None
    } else {
        // SAFETY: macos.m supplies exactly the length of the borrowed NSData.
        std::str::from_utf8(unsafe { std::slice::from_raw_parts(bytes, len) }).ok()
    };
    let speech = preview.is_some();
    u8::from(capture.feedback.update(level(power), preview, speech))
}

extern "C" fn finishing(context: *const c_void) {
    // SAFETY: like update(), this is called synchronously before the bridge returns.
    let capture = unsafe { &*context.cast::<Capture<'_>>() };
    if capture.signal.load(Ordering::Acquire) != super::CANCEL {
        capture.feedback.finishing();
    }
}

/// Run one on-device Mandarin dictation on a worker thread.
///
/// Takes an `&AtomicU8` for stop/cancel and a `&Feedback` for live updates.
/// Returns the final UTF-8 transcript as `String` or a stable `&'static str` error code.
pub(super) fn recognize(
    signal: &AtomicU8,
    feedback: &super::Feedback,
) -> Result<String, &'static str> {
    let capture = Capture { signal, feedback };
    // A fixed upper bound avoids transferring an allocation across the ABI.
    let mut output = vec![0u8; 16 * 1024];
    // SAFETY: both buffers outlive the call. The bridge checks the capacity
    // and writes the transcript once, synchronously, after recognition ends.
    let result = unsafe {
        ark_dictate_zh_cn(
            std::ptr::from_ref(&capture).cast(),
            poll,
            update,
            finishing,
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
