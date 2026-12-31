//! Bounded file reads and the streaming SHA-256.
//!
//! Nothing here writes, renames or executes anything.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::error::*;

/// Manifest size bound (1 MiB) and signature file bound (4 KiB).
pub(crate) const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
pub(crate) const MAX_SIGNATURE_BYTES: u64 = 4096;
/// The hash reads in chunks of this size, so memory use does not depend on the file size.
pub(crate) const HASH_CHUNK: usize = 256 * 1024;

/// A failed update check: an FFI error code plus a human-readable message.
#[derive(Debug)]
pub struct Fail(pub FerrousUpdateCode, pub String);

impl Fail {
    /// Builds a `Fail` from a code and message.
    pub fn new(code: FerrousUpdateCode, message: impl Into<String>) -> Self {
        Fail(code, message.into())
    }
}

fn open_regular(path: &Path, what: &str) -> Result<(File, u64), Fail> {
    // Check the path before opening: Windows refuses to open a directory (access denied) while
    // Unix opens it and fails on read, and both must report the same "not a regular file" error.
    match std::fs::metadata(path) {
        Ok(meta) if !meta.is_file() => {
            return Err(Fail::new(
                FERROUS_UPDATE_E_INVALID,
                format!("{what} is not a regular file: {}", path.display()),
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(Fail::new(
                FERROUS_UPDATE_E_NOT_FOUND,
                format!("{what} does not exist: {}", path.display()),
            ));
        }
        Err(e) => {
            return Err(Fail::new(
                FERROUS_UPDATE_E_IO,
                format!("cannot stat {what} {}: {e}", path.display()),
            ));
        }
    }
    let file = File::open(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => Fail::new(
            FERROUS_UPDATE_E_NOT_FOUND,
            format!("{what} does not exist: {}", path.display()),
        ),
        _ => Fail::new(
            FERROUS_UPDATE_E_IO,
            format!("cannot open {what} {}: {e}", path.display()),
        ),
    })?;
    let meta = file.metadata().map_err(|e| {
        Fail::new(
            FERROUS_UPDATE_E_IO,
            format!("cannot stat {what} {}: {e}", path.display()),
        )
    })?;
    if !meta.is_file() {
        return Err(Fail::new(
            FERROUS_UPDATE_E_INVALID,
            format!("{what} is not a regular file: {}", path.display()),
        ));
    }
    Ok((file, meta.len()))
}

/// Reads a whole file of at most `max` bytes: exactly the bytes on disk, never re-encoded.
pub fn read_bounded(path: &Path, max: u64, what: &str) -> Result<Vec<u8>, Fail> {
    let (file, len) = open_regular(path, what)?;
    let too_large = || {
        Fail::new(
            FERROUS_UPDATE_E_TOO_LARGE,
            format!("{what} is over the {max}-byte limit"),
        )
    };
    if len > max {
        return Err(too_large());
    }
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(max + 1).read_to_end(&mut bytes).map_err(|e| {
        Fail::new(
            FERROUS_UPDATE_E_IO,
            format!("cannot read {what} {}: {e}", path.display()),
        )
    })?;
    if bytes.len() as u64 > max {
        return Err(too_large());
    }
    Ok(bytes)
}

/// Lowercase hex encoding of `bytes`.
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(DIGITS[(b >> 4) as usize] as char);
        s.push(DIGITS[(b & 15) as usize] as char);
    }
    s
}

/// Lowercase hex SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// SHA-256 and length of a file, streamed in [`HASH_CHUNK`] pieces. At most `limit` bytes are
/// read, so a file that grows while it is hashed cannot make this run away.
pub fn hash_file(path: &Path, limit: u64) -> Result<(String, u64), Fail> {
    let (mut file, _) = open_regular(path, "asset")?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; HASH_CHUNK];
    let mut total = 0u64;
    loop {
        let want = (limit.saturating_sub(total)).min(buf.len() as u64) as usize;
        if want == 0 {
            // `limit` bytes read: is there more?
            let mut probe = [0u8; 1];
            let more = file
                .read(&mut probe)
                .map_err(|e| Fail::new(FERROUS_UPDATE_E_IO, format!("cannot read asset: {e}")))?;
            total += more as u64;
            break;
        }
        let n = file.read(&mut buf[..want]).map_err(|e| {
            Fail::new(
                FERROUS_UPDATE_E_IO,
                format!("cannot read asset {}: {e}", path.display()),
            )
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((hex(&hasher.finalize()), total))
}
