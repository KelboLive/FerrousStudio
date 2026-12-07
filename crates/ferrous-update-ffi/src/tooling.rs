//! The release-signing tool's Rust half (feature `tooling`).
//!
//! `tools/update-manifest.ps1` shells out to the `ferrous-update-tool` bin because PowerShell has
//! no Ed25519 implementation that is worth trusting. Everything cryptographic stays in the same
//! crate as the verifier: `ed25519-dalek` for the signature, `base64` for the detached `.sig` file,
//! and the exact same `verify::verify_files` entry point the shell uses.
//!
//! **Exact-bytes rule:** the manifest is read byte-for-byte and signed/verified as those bytes.
//! There is no JSON canonicalisation, no re-serialisation and no normalisation. If an editor adds a
//! newline after signing, verification fails; that is the point.
//!
//! The key file is the raw 32-byte Ed25519 seed (the RFC 8032 private-key seed), not a PEM. It is
//! created with `create_new` unless the caller passes `force`; `new_key` only writes it. The
//! PowerShell wrapper restricts its ACL on Windows (this module does not manage Windows ACLs).

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use base64::Engine;
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{json, Value};

use crate::error::{FERROUS_UPDATE_E_INVALID, FERROUS_UPDATE_E_IO, FERROUS_UPDATE_E_NOT_FOUND};
use crate::io::{self, Fail, MAX_MANIFEST_BYTES};
use crate::manifest;
use crate::verify;

/// A tool error that carries the same code space as the C ABI, so the wrapper can tell a bad
/// signature from a bad argument.
#[derive(Debug)]
pub struct ToolError {
    pub code: i32,
    pub message: String,
}

impl From<Fail> for ToolError {
    fn from(Fail(code, message): Fail) -> Self {
        ToolError { code, message }
    }
}

impl ToolError {
    fn new(code: i32, message: impl Into<String>) -> Self {
        ToolError {
            code,
            message: message.into(),
        }
    }
}

/// `<manifest>.sig`, the sibling the README and the shell fetch.
pub fn signature_path_for(manifest: &Path) -> PathBuf {
    let mut path = manifest.as_os_str().to_owned();
    path.push(".sig");
    PathBuf::from(path)
}

fn read_key_file(path: &Path) -> Result<[u8; 32], ToolError> {
    let bytes = std::fs::read(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => ToolError::new(
            FERROUS_UPDATE_E_NOT_FOUND,
            format!("the key file does not exist: {}", path.display()),
        ),
        _ => ToolError::new(
            FERROUS_UPDATE_E_IO,
            format!("cannot read the key file {}: {e}", path.display()),
        ),
    })?;
    if bytes.len() != 32 {
        return Err(ToolError::new(
            FERROUS_UPDATE_E_INVALID,
            format!(
                "the key file must be the raw 32-byte Ed25519 seed, got {} bytes: {}",
                bytes.len(),
                path.display()
            ),
        ));
    }
    let mut seed = [0u8; 32];
    seed.copy_from_slice(&bytes);
    Ok(seed)
}

fn signing_key(path: &Path) -> Result<SigningKey, ToolError> {
    let seed = read_key_file(path)?;
    Ok(SigningKey::from_bytes(&seed))
}

fn key_fields(key: &SigningKey) -> (String, String) {
    let public = key.verifying_key();
    (io::hex(&public.to_bytes()), verify::key_id(&public))
}

/// Generates a key. The seed is written raw; the metadata/ACL is the wrapper's job. Existing key
/// files are never overwritten unless `force` is true.
pub fn new_key(key_path: &Path, force: bool) -> Result<Value, ToolError> {
    if key_path.exists() && !force {
        return Err(ToolError::new(
            FERROUS_UPDATE_E_INVALID,
            format!(
                "the key file already exists: {} (pass force to replace it; never replace a key \
                 that signed a published release)",
                key_path.display()
            ),
        ));
    }
    if let Some(parent) = key_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| {
                ToolError::new(
                    FERROUS_UPDATE_E_IO,
                    format!("cannot create {}: {e}", parent.display()),
                )
            })?;
        }
    }

    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|e| {
        ToolError::new(
            FERROUS_UPDATE_E_IO,
            format!("the operating system random number generator failed: {e}"),
        )
    })?;
    let key = SigningKey::from_bytes(&seed);
    let (public_hex, key_id) = key_fields(&key);

    let mut options = OpenOptions::new();
    options.write(true);
    if force {
        options.create(true).truncate(true);
    } else {
        options.create_new(true);
    }
    let mut file = options.open(key_path).map_err(|e| {
        ToolError::new(
            FERROUS_UPDATE_E_IO,
            format!("cannot create the key file {}: {e}", key_path.display()),
        )
    })?;
    file.write_all(&seed).map_err(|e| {
        ToolError::new(
            FERROUS_UPDATE_E_IO,
            format!("cannot write the key file {}: {e}", key_path.display()),
        )
    })?;
    file.sync_all().ok();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(key_path, std::fs::Permissions::from_mode(0o600));
    }
    // Best effort: the seed lives on in the SigningKey/SigningKey drop path.
    seed.fill(0);

    Ok(json!({
        "ok": true,
        "algorithm": "ed25519",
        "key_file": key_path.display().to_string(),
        "public_key_hex": public_hex,
        "key_id": key_id,
        "seed_bytes": 32,
    }))
}

/// Reads the raw manifest bytes, validates that they are a well-formed `ferrous.update/1`
/// document, signs **those exact bytes** and writes `<manifest>.sig` (base64, no newline).
pub fn sign_manifest(
    key_path: &Path,
    manifest_path: &Path,
    signature_path: Option<&Path>,
) -> Result<Value, ToolError> {
    let key = signing_key(key_path)?;
    let (public_hex, key_id) = key_fields(&key);

    let bytes = io::read_bounded(manifest_path, MAX_MANIFEST_BYTES, "the manifest")?;
    // Validate before writing a signature, but never alter `bytes`: the signature covers the file
    // exactly as it is on disk. A malformed manifest is refused rather than signed.
    let parsed = manifest::parse(&bytes)?;

    let signature = base64::engine::general_purpose::STANDARD.encode(key.sign(&bytes).to_bytes());
    let destination = match signature_path {
        Some(path) => path.to_path_buf(),
        None => signature_path_for(manifest_path),
    };
    std::fs::write(&destination, signature.as_bytes()).map_err(|e| {
        ToolError::new(
            FERROUS_UPDATE_E_IO,
            format!("cannot write the signature {}: {e}", destination.display()),
        )
    })?;

    Ok(json!({
        "ok": true,
        "manifest_path": manifest_path.display().to_string(),
        "signature_path": destination.display().to_string(),
        "public_key_hex": public_hex,
        "key_id": key_id,
        "manifest_sha256": io::sha256_hex(&bytes),
        "manifest_bytes": bytes.len(),
        "version": parsed.version,
        "channel": parsed.channel,
    }))
}

/// Verifies `manifest` + `.sig` with either a 64-hex public key or a path to the raw key file.
/// Uses the same `verify::verify_files` the shell reaches through the C ABI.
pub fn verify_manifest(
    key: &str,
    manifest_path: &Path,
    signature_path: Option<&Path>,
) -> Result<Value, ToolError> {
    let candidate = key.trim();
    let (public_hex, public_key) =
        if candidate.len() == 64 && candidate.bytes().all(|b| b.is_ascii_hexdigit()) {
            let parsed = verify::parse_key(candidate)?;
            (candidate.to_ascii_lowercase(), parsed)
        } else {
            let key_file = signing_key(Path::new(candidate))?;
            let (hex, _) = key_fields(&key_file);
            (hex, key_file.verifying_key())
        };

    let destination = match signature_path {
        Some(path) => path.to_path_buf(),
        None => signature_path_for(manifest_path),
    };
    let bytes = io::read_bounded(manifest_path, MAX_MANIFEST_BYTES, "the manifest")?;
    let verified = verify::verify_files(manifest_path, &destination, &public_hex)?;
    Ok(json!({
        "ok": true,
        "valid": true,
        "manifest_path": manifest_path.display().to_string(),
        "signature_path": destination.display().to_string(),
        "public_key_hex": io::hex(&public_key.to_bytes()),
        "key_id": verified.key_id,
        "manifest_sha256": verified.manifest_sha256,
        "manifest_bytes": bytes.len(),
        "version": verified.manifest.version,
        "channel": verified.manifest.channel,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::FERROUS_UPDATE_E_BAD_SIGNATURE;

    fn tmp(tag: &str) -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let p = std::env::temp_dir().join(format!(
            "ferrous-update-tool-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn manifest_text(version: &str) -> String {
        format!(
            r#"{{"schema":"ferrous.update/1","version":"{version}","channel":"beta","published_at":"2026-12-03T18:30:00Z","notes_url":"https://example.invalid/n","min_supported":"1.0.0","assets":[]}}"#
        )
    }

    #[test]
    fn keygen_sign_verify_roundtrip_and_exact_bytes() {
        let dir = tmp("roundtrip");
        let key_path = dir.join("update-ed25519.key");
        let created = new_key(&key_path, false).unwrap();
        assert_eq!(created["algorithm"], "ed25519");
        assert_eq!(created["seed_bytes"], 32);
        assert_eq!(created["public_key_hex"].as_str().unwrap().len(), 64);
        assert_eq!(created["key_id"].as_str().unwrap().len(), 16);
        assert_eq!(std::fs::metadata(&key_path).unwrap().len(), 32);

        let manifest = dir.join("update.json");
        std::fs::write(&manifest, manifest_text("1.2.0-beta.1")).unwrap();
        let signed = sign_manifest(&key_path, &manifest, None).unwrap();
        assert_eq!(signed["version"], "1.2.0-beta.1");
        assert_eq!(signed["channel"], "beta");
        let sig = signature_path_for(&manifest);
        assert!(sig.exists());
        let raw = base64::engine::general_purpose::STANDARD
            .decode(std::fs::read(&sig).unwrap())
            .unwrap();
        assert_eq!(raw.len(), 64);

        let verified =
            verify_manifest(created["public_key_hex"].as_str().unwrap(), &manifest, None).unwrap();
        assert_eq!(verified["valid"], true);
        assert_eq!(verified["key_id"], created["key_id"]);
        assert_eq!(verified["manifest_sha256"], signed["manifest_sha256"]);

        // One byte appended after signing: exact-bytes rule, not a JSON-value comparison.
        let mut tampered = std::fs::read(&manifest).unwrap();
        tampered.push(b'\n');
        std::fs::write(&manifest, &tampered).unwrap();
        let err = verify_manifest(created["public_key_hex"].as_str().unwrap(), &manifest, None)
            .unwrap_err();
        assert_eq!(err.code, FERROUS_UPDATE_E_BAD_SIGNATURE);

        // A different key does not verify the original bytes.
        std::fs::write(&manifest, manifest_text("1.2.0-beta.1")).unwrap();
        let other = dir.join("other.key");
        let other_created = new_key(&other, false).unwrap();
        let err = verify_manifest(
            other_created["public_key_hex"].as_str().unwrap(),
            &manifest,
            None,
        )
        .unwrap_err();
        assert_eq!(err.code, FERROUS_UPDATE_E_BAD_SIGNATURE);
    }

    #[test]
    fn a_key_is_never_replaced_by_accident() {
        let dir = tmp("replace");
        let key_path = dir.join("update-ed25519.key");
        new_key(&key_path, false).unwrap();
        let err = new_key(&key_path, false).unwrap_err();
        assert_eq!(err.code, FERROUS_UPDATE_E_INVALID);
        assert!(err.message.contains("already exists"));
        let replaced = new_key(&key_path, true).unwrap();
        assert!(replaced["ok"].as_bool().unwrap());
    }

    #[test]
    fn a_malformed_manifest_is_refused_before_signing() {
        let dir = tmp("malformed");
        let key_path = dir.join("update-ed25519.key");
        new_key(&key_path, false).unwrap();
        let manifest = dir.join("update.json");
        std::fs::write(&manifest, b"not json").unwrap();
        let err = sign_manifest(&key_path, &manifest, None).unwrap_err();
        assert_eq!(err.code, crate::error::FERROUS_UPDATE_E_MALFORMED);
        assert!(!signature_path_for(&manifest).exists());
    }

    #[test]
    fn a_key_file_that_is_not_a_seed_is_rejected() {
        let dir = tmp("badkey");
        let key_path = dir.join("short.key");
        std::fs::write(&key_path, b"not a 32-byte seed").unwrap();
        let err = verify_manifest(key_path.to_str().unwrap(), &dir.join("missing.json"), None)
            .unwrap_err();
        assert_eq!(err.code, FERROUS_UPDATE_E_INVALID);
    }
}
