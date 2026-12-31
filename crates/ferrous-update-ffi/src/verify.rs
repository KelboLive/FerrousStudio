//! Ed25519 verification over the exact manifest bytes.
//!
//! **The signature covers the raw bytes of the manifest file exactly as downloaded.** There is no
//! JSON canonicalisation: whitespace, key order and escapes are all part of what was signed. The
//! bytes are verified first and parsed second, and the parsed value is never serialised back, so a
//! manifest that something re-serialised fails here instead of being "fixed".

use base64::Engine;
use ed25519_dalek::{Signature, VerifyingKey};
use sha2::{Digest, Sha256};

use crate::error::*;
use crate::io::{hex, read_bounded, sha256_hex, Fail, MAX_MANIFEST_BYTES, MAX_SIGNATURE_BYTES};
use crate::manifest::{self, Manifest};

/// A public key from 64 hex characters (surrounding whitespace is ignored).
pub fn parse_key(hex_text: &str) -> Result<VerifyingKey, Fail> {
    let t = hex_text.trim();
    if t.len() != 64 {
        return Err(Fail::new(
            FERROUS_UPDATE_E_KEY_LENGTH,
            format!(
                "the public key must be 64 hex characters (32 bytes), got {} characters",
                t.len()
            ),
        ));
    }
    let mut raw = [0u8; 32];
    for (i, pair) in t.as_bytes().chunks(2).enumerate() {
        let hi = (pair[0] as char).to_digit(16);
        let lo = (pair[1] as char).to_digit(16);
        match (hi, lo) {
            (Some(h), Some(l)) => raw[i] = (h * 16 + l) as u8,
            _ => {
                return Err(Fail::new(
                    FERROUS_UPDATE_E_KEY_FORMAT,
                    "the public key is not hexadecimal",
                ))
            }
        }
    }
    VerifyingKey::from_bytes(&raw).map_err(|_| {
        Fail::new(
            FERROUS_UPDATE_E_KEY_FORMAT,
            "the public key is not a valid Ed25519 key",
        )
    })
}

/// A short stable id for a key: the first 8 bytes of SHA-256 of the 32 raw key bytes, as hex.
pub fn key_id(key: &VerifyingKey) -> String {
    hex(&Sha256::digest(key.to_bytes())[..8])
}

/// A signature file: base64 (standard alphabet, padded) of the 64 raw signature bytes. All ASCII
/// whitespace is ignored, so `base64` output wrapped at 76 columns and a trailing newline work.
pub fn parse_signature(file: &[u8]) -> Result<Signature, Fail> {
    let text = std::str::from_utf8(file).map_err(|_| {
        Fail::new(
            FERROUS_UPDATE_E_SIGNATURE_FORMAT,
            "the signature file is not text",
        )
    })?;
    let compact: String = text.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    let raw = base64::engine::general_purpose::STANDARD
        .decode(compact.as_bytes())
        .map_err(|_| {
            Fail::new(
                FERROUS_UPDATE_E_SIGNATURE_FORMAT,
                "the signature file is not base64",
            )
        })?;
    Signature::from_slice(&raw).map_err(|_| {
        Fail::new(
            FERROUS_UPDATE_E_SIGNATURE_FORMAT,
            format!(
                "the signature must be 64 bytes (88 base64 characters), got {} bytes",
                raw.len()
            ),
        )
    })
}

/// A manifest whose signature verified, plus the key and hash used.
pub struct Verified {
    pub manifest: Manifest,
    pub key_id: String,
    /// SHA-256 of the manifest file as signed (for logs and support).
    pub manifest_sha256: String,
}

/// Reads the manifest and signature files, verifies the signature over the raw manifest bytes with
/// `key_hex`, and only then parses the manifest.
pub fn verify_files(
    manifest_path: &std::path::Path,
    signature_path: &std::path::Path,
    key_hex: &str,
) -> Result<Verified, Fail> {
    let key = parse_key(key_hex)?;
    let bytes = read_bounded(manifest_path, MAX_MANIFEST_BYTES, "the manifest")?;
    let sig_file = read_bounded(signature_path, MAX_SIGNATURE_BYTES, "the signature file")?;
    let sig = parse_signature(&sig_file)?;
    // verify_strict also rejects small-order keys and non-canonical signatures.
    key.verify_strict(&bytes, &sig).map_err(|_| {
        Fail::new(
            FERROUS_UPDATE_E_BAD_SIGNATURE,
            "the signature does not match the manifest and key",
        )
    })?;
    let manifest = manifest::parse(&bytes)?;
    Ok(Verified {
        manifest,
        key_id: key_id(&key),
        manifest_sha256: sha256_hex(&bytes),
    })
}
