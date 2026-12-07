//! `ferrous-update-ffi`: release integrity for the updater.
//!
//! It decides whether the bytes are trustworthy: a **signed update manifest** (`ferrous.update/1`)
//! and the **downloaded asset** it describes. It has no network code, runs nothing and installs
//! nothing: the shell downloads, this crate returns a verdict, and only a verified path goes on to
//! the installer.
//!
//! * The manifest's detached signature (base64 Ed25519, a `.sig` file) covers the **exact bytes of
//!   the manifest file as downloaded**. There is no JSON canonicalisation. The signature is checked
//!   first and the JSON parsed second; if anything re-serialises the manifest before verification,
//!   the check fails rather than "fixing" the bytes.
//! * `check_json` verifies, then applies the channel, version, `min_supported` and asset rules
//!   documented in `check.rs` and the README.
//! * `verify_asset_json` streams the file through SHA-256 in 256 KiB chunks: a 200 MB installer is
//!   never read into memory.
//!
//! Conventions: functions returning `int32_t` return 0 or a negative `FERROUS_UPDATE_E_*` code with
//! the reason in `ferrous_update_last_error()` (a later success does not clear it). Strings out are
//! Rust-owned and freed with `ferrous_update_string_free`. Strings in are NUL-terminated UTF-8.
//! Inputs are bounded: manifest 1 MiB, signature file 4 KiB. No panic crosses the ABI.

#![allow(clippy::missing_safety_doc)]

mod check;
mod error;
mod io;
mod manifest;
mod strings;
mod verify;

/// The offline signing helper's Rust half (`--features tooling`). It lives here so signing and
/// verification use one Ed25519 implementation; it is **not** part of the C ABI and not compiled
/// into the shell's DLL by default.
#[cfg(feature = "tooling")]
pub mod tooling;

#[cfg(test)]
mod tests;

use std::ffi::c_char;
use std::path::Path;

use error::*;
use io::Fail;
use serde_json::json;
use strings::{input_str, write_string};

pub use error::{
    FerrousUpdateCode, FERROUS_UPDATE_ABI_VERSION, FERROUS_UPDATE_E_BAD_SIGNATURE,
    FERROUS_UPDATE_E_HASH_MISMATCH, FERROUS_UPDATE_E_INVALID, FERROUS_UPDATE_E_IO,
    FERROUS_UPDATE_E_KEY_FORMAT, FERROUS_UPDATE_E_KEY_LENGTH, FERROUS_UPDATE_E_MALFORMED,
    FERROUS_UPDATE_E_NOT_FOUND, FERROUS_UPDATE_E_PANIC, FERROUS_UPDATE_E_SCHEMA,
    FERROUS_UPDATE_E_SIGNATURE_FORMAT, FERROUS_UPDATE_E_SIZE_MISMATCH, FERROUS_UPDATE_E_TOO_LARGE,
    FERROUS_UPDATE_OK,
};

static VERSION_STRING: &str = concat!("ferrous-update-ffi ", env!("CARGO_PKG_VERSION"), "\0");

fn out_ptr(out: *mut *mut c_char) -> Result<(), FerrousUpdateCode> {
    if out.is_null() {
        return Err(fail(FERROUS_UPDATE_E_INVALID, "null output string pointer"));
    }
    // SAFETY: non-null, writable per the contract.
    unsafe { *out = std::ptr::null_mut() };
    Ok(())
}

/// A required, non-empty UTF-8 argument.
unsafe fn arg<'a>(ptr: *const c_char, what: &str) -> Result<&'a str, FerrousUpdateCode> {
    // SAFETY: caller contract.
    let s = unsafe { input_str(ptr, what, 64 * 1024) }?;
    if s.trim().is_empty() {
        return Err(fail(FERROUS_UPDATE_E_INVALID, format!("{what} is empty")));
    }
    Ok(s)
}

/// An optional argument: null or empty is `None`.
unsafe fn opt_arg<'a>(
    ptr: *const c_char,
    what: &str,
) -> Result<Option<&'a str>, FerrousUpdateCode> {
    if ptr.is_null() {
        return Ok(None);
    }
    // SAFETY: caller contract.
    let s = unsafe { input_str(ptr, what, 64 * 1024) }?;
    Ok(if s.trim().is_empty() {
        None
    } else {
        Some(s.trim())
    })
}

fn from_fail(Fail(code, message): Fail) -> FerrousUpdateCode {
    fail(code, message)
}

/// The ABI generation, `major << 16 | minor`. The shell refuses a mismatch.
#[no_mangle]
pub extern "C" fn ferrous_update_abi_version() -> u32 {
    guard_value(0, || FERROUS_UPDATE_ABI_VERSION)
}

/// A static, NUL-terminated version string. Do not free it.
#[no_mangle]
pub extern "C" fn ferrous_update_version_string() -> *const c_char {
    VERSION_STRING.as_ptr().cast()
}

/// The calling thread's last error message, or null if there has been none. Valid until the next
/// failing call on the same thread; do not free it. A later success does not clear it.
#[no_mangle]
pub extern "C" fn ferrous_update_last_error() -> *const c_char {
    thread_local! {
        static HOLD: std::cell::RefCell<Option<std::ffi::CString>> = const { std::cell::RefCell::new(None) };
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
pub unsafe extern "C" fn ferrous_update_string_free(s: *mut c_char) {
    if !s.is_null() {
        let _ = std::panic::catch_unwind(|| {
            // SAFETY: the pointer came from CString::into_raw in write_string.
            drop(unsafe { std::ffi::CString::from_raw(s) });
        });
    }
}

/// A documented example: `{ schema, manifest_text, signature_text, public_key_hex, notes }`.
/// `manifest_text` is a valid `ferrous.update/1` document exactly as it would be signed;
/// `signature_text` is a **placeholder** (64 zero bytes) that never verifies; the key is a
/// placeholder too. For tests and the README only.
#[no_mangle]
pub unsafe extern "C" fn ferrous_update_manifest_example_json(
    out_json: *mut *mut c_char,
) -> FerrousUpdateCode {
    guard(|| {
        if let Err(c) = out_ptr(out_json) {
            return c;
        }
        let v = json!({
            "schema": "ferrous.update.example/1",
            "manifest_text": manifest::EXAMPLE_MANIFEST,
            "signature_text": format!("{}==\n", "A".repeat(86)),
            "public_key_hex": "00".repeat(32),
            "notes": [
                "manifest_text is the exact file content; the signature covers these bytes, not a re-serialised form.",
                "signature_text is a placeholder (64 zero bytes) and never verifies; a real .sig is base64 of the 64-byte Ed25519 signature.",
                "public_key_hex is a placeholder; use the release public key (64 hex characters)."
            ],
        });
        // SAFETY: out_json checked above.
        unsafe { write_string(out_json, &v.to_string()) }
    })
}

/// Verifies the manifest file against its detached signature and the public key (64 hex
/// characters), then returns `{ "valid": true, "key_id", "manifest_sha256", "manifest": {...} }`.
///
/// The signature is verified over the raw bytes of `manifest_path` before anything is parsed.
/// Errors: `E_KEY_LENGTH`, `E_KEY_FORMAT`, `E_NOT_FOUND`, `E_TOO_LARGE`, `E_SIGNATURE_FORMAT`,
/// `E_BAD_SIGNATURE`, then (signature good) `E_SCHEMA` and `E_MALFORMED`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_update_verify_manifest_json(
    manifest_path: *const c_char,
    signature_path: *const c_char,
    public_key_hex: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousUpdateCode {
    guard(|| {
        if let Err(c) = out_ptr(out_json) {
            return c;
        }
        // SAFETY: caller contract.
        let (mp, sp, key) = unsafe {
            match (
                arg(manifest_path, "manifest_path"),
                arg(signature_path, "signature_path"),
                arg(public_key_hex, "public_key_hex"),
            ) {
                (Ok(a), Ok(b), Ok(c)) => (a, b, c),
                (Err(c), ..) | (_, Err(c), _) | (.., Err(c)) => return c,
            }
        };
        match verify::verify_files(Path::new(mp), Path::new(sp), key) {
            Ok(v) => {
                let doc = json!({
                    "valid": true,
                    "key_id": v.key_id,
                    "manifest_sha256": v.manifest_sha256,
                    "manifest": v.manifest,
                });
                // SAFETY: out_json checked above.
                unsafe { write_string(out_json, &doc.to_string()) }
            }
            Err(f) => from_fail(f),
        }
    })
}

fn parse_channel(s: &str) -> Result<&str, FerrousUpdateCode> {
    if manifest::CHANNELS.contains(&s) {
        Ok(s)
    } else {
        Err(fail(
            FERROUS_UPDATE_E_INVALID,
            format!("channel \"{s}\" is not stable, beta or nightly"),
        ))
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn run_check(
    current_version: *const c_char,
    channel: *const c_char,
    manifest_path: *const c_char,
    signature_path: *const c_char,
    public_key_hex: *const c_char,
    target: check::Target,
    out_json: *mut *mut c_char,
) -> FerrousUpdateCode {
    // SAFETY: caller contract.
    let (cur, chan, mp, sp, key) = unsafe {
        match (
            arg(current_version, "current_version"),
            arg(channel, "channel"),
            arg(manifest_path, "manifest_path"),
            arg(signature_path, "signature_path"),
            arg(public_key_hex, "public_key_hex"),
        ) {
            (Ok(a), Ok(b), Ok(c), Ok(d), Ok(e)) => (a, b, c, d, e),
            (Err(c), ..)
            | (_, Err(c), ..)
            | (_, _, Err(c), ..)
            | (.., Err(c), _)
            | (.., Err(c)) => return c,
        }
    };
    let current = match semver::Version::parse(cur.trim()) {
        Ok(v) => v,
        Err(e) => {
            return fail(
                FERROUS_UPDATE_E_INVALID,
                format!("current_version \"{cur}\" is not a semantic version: {e}"),
            )
        }
    };
    let chan = match parse_channel(chan.trim()) {
        Ok(c) => c,
        Err(c) => return c,
    };
    match verify::verify_files(Path::new(mp), Path::new(sp), key) {
        Ok(v) => {
            let doc = check::evaluate(&current, chan, &v, &target);
            // SAFETY: out_json checked by the caller.
            unsafe { write_string(out_json, &doc.to_string()) }
        }
        Err(f) => from_fail(f),
    }
}

/// Verifies the manifest, then answers "is there an update for this client?" as
/// `{ available, reason, newer, version, current_version, channel, client_channel, mandatory,
/// supported, min_supported, asset, notes_url, published_at, key_id, manifest_sha256, target }`.
///
/// `channel` is the client's: `stable`, `beta` or `nightly`. The asset is selected for the OS and
/// architecture this library was compiled for, installer first, then portable. No asset for this
/// build is a normal result (`available: false`, `reason: "no_asset_for_this_build"`). Verification
/// errors are error codes, never "no update". See `check.rs` for the exact rules.
#[no_mangle]
pub unsafe extern "C" fn ferrous_update_check_json(
    current_version: *const c_char,
    channel: *const c_char,
    manifest_path: *const c_char,
    signature_path: *const c_char,
    public_key_hex: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousUpdateCode {
    guard(|| {
        if let Err(c) = out_ptr(out_json) {
            return c;
        }
        // SAFETY: caller contract.
        unsafe {
            run_check(
                current_version,
                channel,
                manifest_path,
                signature_path,
                public_key_hex,
                check::Target::host(),
                out_json,
            )
        }
    })
}

/// Like `ferrous_update_check_json` for an explicit target: `os` (`windows`, `linux`, `macos`),
/// `arch` (`x86_64`, `aarch64`) and `kind` (`installer` or `portable`). Null or empty selects the
/// default for that argument (this build's OS and architecture; installer first, then portable).
#[no_mangle]
pub unsafe extern "C" fn ferrous_update_check_for_json(
    current_version: *const c_char,
    channel: *const c_char,
    manifest_path: *const c_char,
    signature_path: *const c_char,
    public_key_hex: *const c_char,
    os: *const c_char,
    arch: *const c_char,
    kind: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousUpdateCode {
    guard(|| {
        if let Err(c) = out_ptr(out_json) {
            return c;
        }
        // SAFETY: caller contract.
        let target = unsafe {
            let host = check::Target::host();
            let os = opt_arg(os, "os");
            let arch = opt_arg(arch, "arch");
            let kind = opt_arg(kind, "kind");
            match (os, arch, kind) {
                (Ok(os), Ok(arch), Ok(kind)) => {
                    if let Some(k) = kind {
                        if !manifest::KINDS.contains(&k) {
                            return fail(
                                FERROUS_UPDATE_E_INVALID,
                                format!("kind \"{k}\" is not installer or portable"),
                            );
                        }
                    }
                    check::Target {
                        os: os.map(str::to_string).unwrap_or(host.os),
                        arch: arch.map(str::to_string).unwrap_or(host.arch),
                        kind: kind.map(str::to_string),
                    }
                }
                (Err(c), ..) | (_, Err(c), _) | (.., Err(c)) => return c,
            }
        };
        // SAFETY: caller contract.
        unsafe {
            run_check(
                current_version,
                channel,
                manifest_path,
                signature_path,
                public_key_hex,
                target,
                out_json,
            )
        }
    })
}

/// Hashes the downloaded file in a stream and compares it to the manifest's `expected_sha256`
/// (64 hex characters, either case) and `expected_size`. Returns
/// `{ "ok": true, "actual_sha256", "actual_size" }`, or `E_SIZE_MISMATCH` / `E_HASH_MISMATCH` with
/// both values in the last error. The size is checked first from the file's length, so a truncated
/// download is rejected without hashing it.
#[no_mangle]
pub unsafe extern "C" fn ferrous_update_verify_asset_json(
    path: *const c_char,
    expected_sha256: *const c_char,
    expected_size: u64,
    out_json: *mut *mut c_char,
) -> FerrousUpdateCode {
    guard(|| {
        if let Err(c) = out_ptr(out_json) {
            return c;
        }
        // SAFETY: caller contract.
        let (p, want) = unsafe {
            match (arg(path, "path"), arg(expected_sha256, "expected_sha256")) {
                (Ok(a), Ok(b)) => (a, b.trim().to_ascii_lowercase()),
                (Err(c), _) | (_, Err(c)) => return c,
            }
        };
        if want.len() != 64 || !want.bytes().all(|b| b.is_ascii_hexdigit()) {
            return fail(
                FERROUS_UPDATE_E_INVALID,
                "expected_sha256 must be 64 hex characters",
            );
        }
        let path = Path::new(p);
        // Size first: a truncated download is rejected without reading it.
        let len = match std::fs::metadata(path) {
            Ok(m) if m.is_file() => m.len(),
            Ok(_) => {
                return fail(
                    FERROUS_UPDATE_E_INVALID,
                    format!("asset is not a regular file: {p}"),
                )
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return fail(
                    FERROUS_UPDATE_E_NOT_FOUND,
                    format!("asset does not exist: {p}"),
                )
            }
            Err(e) => return fail(FERROUS_UPDATE_E_IO, format!("cannot stat asset {p}: {e}")),
        };
        if len != expected_size {
            return fail(
                FERROUS_UPDATE_E_SIZE_MISMATCH,
                format!("size mismatch: expected {expected_size} bytes, the file is {len} bytes"),
            );
        }
        // Read at most one byte past the expected size, so a file that grows cannot run away.
        let (actual, total) = match io::hash_file(path, expected_size) {
            Ok(r) => r,
            Err(f) => return from_fail(f),
        };
        if total != expected_size {
            return fail(
                FERROUS_UPDATE_E_SIZE_MISMATCH,
                format!("size mismatch: expected {expected_size} bytes, read {total} bytes"),
            );
        }
        if actual != want {
            return fail(
                FERROUS_UPDATE_E_HASH_MISMATCH,
                format!("sha256 mismatch: expected {want}, the file is {actual}"),
            );
        }
        let v = json!({ "ok": true, "actual_sha256": actual, "actual_size": total });
        // SAFETY: out_json checked above.
        unsafe { write_string(out_json, &v.to_string()) }
    })
}
