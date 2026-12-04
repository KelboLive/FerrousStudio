//! `ferrous-loudness-ffi`: EBU R 128 / ITU-R BS.1770-4 loudness analysis and gain advice.
//!
//! Pure DSP on caller-provided PCM: no devices, no files, no clock, no network. The analyzer is a
//! streaming object (`new`, `push`, `finish_json`, `advice_json`, `reset`, `free`). It measures
//! integrated loudness (gated), loudness range (EBU Tech 3342), momentary and short-term maxima and
//! 4x true peak, and advises a gain; it never limits, resamples or reads a file. The filters and
//! the oversampling are implemented in `dsp.rs` with no DSP crate, so every number can be audited
//! (see the README for the clauses and the formulas).
//!
//! Samples that are not finite (NaN, infinity) are treated as 0 and counted in
//! `non_finite_samples`; no non-finite number is ever returned: a measurement that is undefined
//! (silence, too short) is JSON `null`.
//!
//! Conventions: functions returning `int32_t` return 0 or a negative `FERROUS_LOUDNESS_E_*` code
//! with the reason in `ferrous_loudness_last_error()` (a later success does not clear it). Strings
//! out are Rust-owned and freed with `ferrous_loudness_string_free`. A handle is used by one thread
//! at a time (calls are serialised internally, but do not free it while another call is running).

#![allow(clippy::missing_safety_doc)]

// The analyzer is public for Rust callers (the mixer meters the live mix with it, in
// `ferrous-audio`); its C ABI (`ferrous_loudness_*`) is unchanged.
pub mod analyzer;
mod dsp;
mod error;
mod strings;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::ffi::c_char;
use std::sync::{Mutex, MutexGuard};

pub use analyzer::{Analyzer, Measurement, PushError};
use error::*;
use strings::write_string;

pub use error::{
    FerrousLoudnessCode, FERROUS_LOUDNESS_ABI_VERSION, FERROUS_LOUDNESS_E_INVALID,
    FERROUS_LOUDNESS_E_LIMIT, FERROUS_LOUDNESS_E_NO_DATA, FERROUS_LOUDNESS_E_PANIC,
    FERROUS_LOUDNESS_E_RANGE, FERROUS_LOUDNESS_E_TOO_LARGE, FERROUS_LOUDNESS_OK,
};

static VERSION_STRING: &str = concat!("ferrous-loudness-ffi ", env!("CARGO_PKG_VERSION"), "\0");

/// An analyzer. Created by `ferrous_loudness_new`, released by `ferrous_loudness_free`.
pub struct FerrousLoudness {
    inner: Mutex<Analyzer>,
}

fn out_ptr(out: *mut *mut c_char) -> Result<(), FerrousLoudnessCode> {
    if out.is_null() {
        return Err(fail(
            FERROUS_LOUDNESS_E_INVALID,
            "null output string pointer",
        ));
    }
    // SAFETY: non-null, writable per the contract.
    unsafe { *out = std::ptr::null_mut() };
    Ok(())
}

fn lock<'a>(h: *const FerrousLoudness) -> Result<MutexGuard<'a, Analyzer>, FerrousLoudnessCode> {
    if h.is_null() {
        return Err(fail(FERROUS_LOUDNESS_E_INVALID, "null analyzer handle"));
    }
    // SAFETY: non-null and live per the contract (created by `ferrous_loudness_new`, not freed).
    let h = unsafe { &*h };
    h.inner.lock().map_err(|_| {
        fail(
            FERROUS_LOUDNESS_E_PANIC,
            "the analyzer panicked earlier and refuses further calls until ferrous_loudness_reset",
        )
    })
}

/// The ABI generation, `major << 16 | minor`. The shell refuses a mismatch.
#[no_mangle]
pub extern "C" fn ferrous_loudness_abi_version() -> u32 {
    guard_value(0, || FERROUS_LOUDNESS_ABI_VERSION)
}

/// A static, NUL-terminated version string. Do not free it.
#[no_mangle]
pub extern "C" fn ferrous_loudness_version_string() -> *const c_char {
    VERSION_STRING.as_ptr().cast()
}

/// The calling thread's last error message, or null if there has been none. Valid until the next
/// failing call on the same thread; do not free it. A later success does not clear it.
#[no_mangle]
pub extern "C" fn ferrous_loudness_last_error() -> *const c_char {
    thread_local! {
        static HOLD: RefCell<Option<std::ffi::CString>> = const { RefCell::new(None) };
    }
    guard_value(std::ptr::null(), || match last_error_message() {
        Some(m) => HOLD.with(|h| {
            let c = std::ffi::CString::new(m.replace('\0', "")).unwrap_or_default();
            let p = c.as_ptr();
            *h.borrow_mut() = Some(c);
            p
        }),
        None => std::ptr::null(),
    })
}

/// Frees a string returned by this library. Null is allowed.
#[no_mangle]
pub unsafe extern "C" fn ferrous_loudness_string_free(s: *mut c_char) {
    if !s.is_null() {
        let _ = std::panic::catch_unwind(|| {
            // SAFETY: the pointer came from CString::into_raw in write_string.
            drop(unsafe { std::ffi::CString::from_raw(s) });
        });
    }
}

/// Creates an analyzer for `channels` interleaved channels (1 to 8) at `sample_rate` Hz (8000 to
/// 192000). Returns null on failure (`ferrous_loudness_last_error` says why). Release with
/// `ferrous_loudness_free`. Channel order and weights: see the README.
#[no_mangle]
pub extern "C" fn ferrous_loudness_new(sample_rate: u32, channels: u32) -> *mut FerrousLoudness {
    guard_value(std::ptr::null_mut(), || {
        match Analyzer::new(sample_rate, channels) {
            Ok(a) => Box::into_raw(Box::new(FerrousLoudness {
                inner: Mutex::new(a),
            })),
            Err(e) => {
                set_last_error(e.to_string());
                std::ptr::null_mut()
            }
        }
    })
}

/// Releases an analyzer. Null is allowed. Using the handle afterwards, or freeing it twice, is
/// undefined behaviour.
#[no_mangle]
pub unsafe extern "C" fn ferrous_loudness_free(handle: *mut FerrousLoudness) {
    if !handle.is_null() {
        let _ = std::panic::catch_unwind(|| {
            // SAFETY: created by Box::into_raw in `ferrous_loudness_new`.
            drop(unsafe { Box::from_raw(handle) });
        });
    }
}

/// Feeds `frames` interleaved frames (`frames * channels` floats). At most one second of frames
/// (`sample_rate`) per call: more is `E_TOO_LARGE` and nothing is analysed. `frames == 0` is a
/// no-op. The result does not depend on how the audio is cut into pushes. Samples that are not
/// finite are treated as 0 and counted. `E_LIMIT` once about 58 hours are held: read the result and
/// reset.
#[no_mangle]
pub unsafe extern "C" fn ferrous_loudness_push(
    handle: *const FerrousLoudness,
    interleaved: *const f32,
    frames: u32,
) -> FerrousLoudnessCode {
    guard(|| {
        let mut a = match lock(handle) {
            Ok(a) => a,
            Err(c) => return c,
        };
        if frames == 0 {
            return FERROUS_LOUDNESS_OK;
        }
        if interleaved.is_null() {
            return fail(FERROUS_LOUDNESS_E_INVALID, "null sample pointer");
        }
        if frames > a.sample_rate() {
            return fail(
                FERROUS_LOUDNESS_E_TOO_LARGE,
                format!(
                    "{frames} frames is over the limit of one second ({} frames)",
                    a.sample_rate()
                ),
            );
        }
        // SAFETY: the caller provides frames * channels readable floats.
        let samples =
            unsafe { std::slice::from_raw_parts(interleaved, frames as usize * a.channels()) };
        match a.push(samples) {
            Ok(()) => FERROUS_LOUDNESS_OK,
            Err(PushError::HistoryFull) => fail(
                FERROUS_LOUDNESS_E_LIMIT,
                "the analyzer holds about 58 hours of audio; read the result and reset",
            ),
        }
    })
}

/// The measurement so far, as JSON: `{ "integrated_lufs", "lra_lu", "true_peak_dbtp",
/// "short_term_max_lufs", "momentary_max_lufs", "momentary_lufs", "short_term_lufs", "frames",
/// "non_finite_samples", "gated_blocks" }`. A measurement that is undefined (nothing above the gates,
/// under 400 ms or 3 s of audio, digital silence) is `null`; no value is ever NaN or infinite. Does
/// not stop or change the analysis: it may be called at any time, and pushing may continue.
#[no_mangle]
pub unsafe extern "C" fn ferrous_loudness_finish_json(
    handle: *const FerrousLoudness,
    out_json: *mut *mut c_char,
) -> FerrousLoudnessCode {
    guard(|| {
        if let Err(c) = out_ptr(out_json) {
            return c;
        }
        let a = match lock(handle) {
            Ok(a) => a,
            Err(c) => return c,
        };
        let text = a.measure().to_json().to_string();
        drop(a);
        // SAFETY: out_json checked above.
        unsafe { write_string(out_json, &text) }
    })
}

/// Gain advice from the measurement so far, as JSON: `{ "gain_db", "predicted_lufs",
/// "predicted_true_peak_dbtp", "limiter_needed", "warning", "integrated_lufs", "true_peak_dbtp",
/// "target_lufs", "ceiling_dbtp" }`. `gain_db` takes the integrated loudness to `target_lufs`; if
/// that would put the true peak over `ceiling_dbtp`, `limiter_needed` is true, the gain is limited so
/// the peak stays at the ceiling and `warning` says so (otherwise `warning` is null). Targets are
/// the caller's: -14 (streaming), -16 (podcast) and -23 (EBU R 128) are typical and ADVISORY only.
/// `E_RANGE` for a target outside -70..0 LUFS or a ceiling outside -40..+6 dBTP, `E_INVALID` for a
/// non-finite one, `E_NO_DATA` if nothing is measurable yet. The advice is only a suggestion: nothing
/// is applied.
#[no_mangle]
pub unsafe extern "C" fn ferrous_loudness_advice_json(
    handle: *const FerrousLoudness,
    target_lufs: f64,
    ceiling_dbtp: f64,
    out_json: *mut *mut c_char,
) -> FerrousLoudnessCode {
    guard(|| {
        if let Err(c) = out_ptr(out_json) {
            return c;
        }
        if !target_lufs.is_finite() || !ceiling_dbtp.is_finite() {
            return fail(
                FERROUS_LOUDNESS_E_INVALID,
                "the target and the ceiling must be finite numbers",
            );
        }
        if !(-70.0..=0.0).contains(&target_lufs) {
            return fail(
                FERROUS_LOUDNESS_E_RANGE,
                format!("target {target_lufs} LUFS is outside -70 to 0"),
            );
        }
        if !(-40.0..=6.0).contains(&ceiling_dbtp) {
            return fail(
                FERROUS_LOUDNESS_E_RANGE,
                format!("ceiling {ceiling_dbtp} dBTP is outside -40 to +6"),
            );
        }
        let a = match lock(handle) {
            Ok(a) => a,
            Err(c) => return c,
        };
        let m = a.measure();
        drop(a);
        let Some(advice) = analyzer::advise(&m, target_lufs, ceiling_dbtp) else {
            return fail(
                FERROUS_LOUDNESS_E_NO_DATA,
                "no integrated loudness yet: need at least 400 ms of audio above -70 LUFS",
            );
        };
        let text = advice.to_json(target_lufs, ceiling_dbtp).to_string();
        // SAFETY: out_json checked above.
        unsafe { write_string(out_json, &text) }
    })
}

/// Returns the analyzer to a fresh state (the same sample rate and channel count). Also clears the
/// refusal after a caught panic.
#[no_mangle]
pub unsafe extern "C" fn ferrous_loudness_reset(
    handle: *const FerrousLoudness,
) -> FerrousLoudnessCode {
    guard(|| {
        if handle.is_null() {
            return fail(FERROUS_LOUDNESS_E_INVALID, "null analyzer handle");
        }
        // SAFETY: non-null and live per the contract.
        let h = unsafe { &*handle };
        let mut a = h.inner.lock().unwrap_or_else(|e| e.into_inner());
        a.reset();
        drop(a);
        h.inner.clear_poison();
        FERROUS_LOUDNESS_OK
    })
}
