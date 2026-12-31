//! The `ferrous.update/1` manifest: parsing, validation and the documented example.
//!
//! The manifest is only ever parsed **after** its signature verified over the raw file bytes. The
//! parsed form is for reading; it is never serialised back and re-verified, because a re-serialised
//! manifest is not the signed one.
//!
//! Unknown fields are ignored (a later `/1` release may add some, and the signature already covers
//! them). Every field named below is required.

use serde::Serialize;
use serde_json::Value;

use crate::error::*;
use crate::io::Fail;

pub(crate) const SCHEMA: &str = "ferrous.update/1";
pub(crate) const CHANNELS: [&str; 3] = ["stable", "beta", "nightly"];
pub(crate) const KINDS: [&str; 2] = ["installer", "portable"];
pub(crate) const MAX_ASSETS: usize = 64;
pub(crate) const MAX_URL_CHARS: usize = 2048;
/// An asset larger than this (16 GiB) is not a plausible installer.
pub(crate) const MAX_ASSET_BYTES: u64 = 16 * 1024 * 1024 * 1024;

/// A parsed update manifest.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Manifest {
    pub schema: String,
    pub version: String,
    pub channel: String,
    pub published_at: String,
    pub notes_url: String,
    pub min_supported: String,
    pub assets: Vec<Asset>,
}

/// One downloadable asset in a manifest (OS, arch, kind, URL, size, hash).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Asset {
    pub os: String,
    pub arch: String,
    pub kind: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

fn bad(path: &str, why: &str) -> Fail {
    Fail::new(FERROUS_UPDATE_E_MALFORMED, format!("{path}: {why}"))
}

fn string<'a>(v: &'a Value, key: &str, path: &str) -> Result<&'a str, Fail> {
    let p = if path.is_empty() {
        key.to_string()
    } else {
        format!("{path}.{key}")
    };
    match v.get(key) {
        None => Err(bad(&p, "is required")),
        Some(Value::String(s)) => Ok(s),
        Some(_) => Err(bad(&p, "must be a string")),
    }
}

fn https_url(s: &str, path: &str) -> Result<(), Fail> {
    if s.chars().count() > MAX_URL_CHARS {
        return Err(bad(path, "is too long"));
    }
    match s.strip_prefix("https://") {
        Some(rest) if !rest.is_empty() && !s.chars().any(|c| c.is_control() || c == ' ') => Ok(()),
        _ => Err(bad(path, "must be an https:// URL without spaces")),
    }
}

fn token(s: &str, path: &str) -> Result<(), Fail> {
    if !s.is_empty()
        && s.len() <= 32
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        Ok(())
    } else {
        Err(bad(
            path,
            "must be 1-32 lowercase letters, digits, '_' or '-'",
        ))
    }
}

/// `YYYY-MM-DDTHH:MM:SS[.fraction]Z`, a real calendar date and time, UTC only.
pub(crate) fn valid_timestamp(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() < 20 || b[b.len() - 1] != b'Z' {
        return false;
    }
    let digit = |i: usize| b[i].is_ascii_digit();
    let num = |a: usize, z: usize| s[a..z].parse::<u32>().unwrap_or(u32::MAX);
    let shape = [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18]
        .iter()
        .all(|&i| digit(i))
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b'T'
        && b[13] == b':'
        && b[16] == b':';
    if !shape {
        return false;
    }
    let tail = &s[19..s.len() - 1];
    if !tail.is_empty() {
        let frac = tail.strip_prefix('.');
        match frac {
            Some(f) if (1..=9).contains(&f.len()) && f.bytes().all(|c| c.is_ascii_digit()) => {}
            _ => return false,
        }
    }
    let (y, mo, d) = (num(0, 4), num(5, 7), num(8, 10));
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let dim = match mo {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => return false,
    };
    d >= 1 && d <= dim && num(11, 13) < 24 && num(14, 16) < 60 && num(17, 19) < 60
}

fn semver_field(s: &str, path: &str) -> Result<semver::Version, Fail> {
    semver::Version::parse(s).map_err(|e| bad(path, &format!("is not a semantic version: {e}")))
}

/// Parses and validates manifest bytes (already signature-checked by the caller).
pub fn parse(bytes: &[u8]) -> Result<Manifest, Fail> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Fail::new(FERROUS_UPDATE_E_MALFORMED, "the manifest is not UTF-8"))?;
    let v: Value = serde_json::from_str(text).map_err(|e| {
        Fail::new(
            FERROUS_UPDATE_E_MALFORMED,
            format!("the manifest is not valid JSON: {e}"),
        )
    })?;
    if !v.is_object() {
        return Err(Fail::new(
            FERROUS_UPDATE_E_MALFORMED,
            "the manifest is not a JSON object",
        ));
    }
    match v.get("schema") {
        Some(Value::String(s)) if s == SCHEMA => {}
        Some(Value::String(s)) => {
            return Err(Fail::new(
                FERROUS_UPDATE_E_SCHEMA,
                format!("unsupported manifest schema \"{s}\" (this build reads {SCHEMA})"),
            ))
        }
        Some(_) => return Err(bad("schema", "must be a string")),
        None => return Err(bad("schema", "is required")),
    }

    let version = string(&v, "version", "")?;
    let ver = semver_field(version, "version")?;
    let channel = string(&v, "channel", "")?;
    if !CHANNELS.contains(&channel) {
        return Err(bad("channel", "must be stable, beta or nightly"));
    }
    if channel == "stable" && !ver.pre.is_empty() {
        return Err(bad("version", "a stable release cannot be a pre-release"));
    }
    let published_at = string(&v, "published_at", "")?;
    if !valid_timestamp(published_at) {
        return Err(bad(
            "published_at",
            "must be an ISO-8601 UTC time like 2026-12-03T18:30:00Z",
        ));
    }
    let notes_url = string(&v, "notes_url", "")?;
    https_url(notes_url, "notes_url")?;
    let min_supported = string(&v, "min_supported", "")?;
    let min = semver_field(min_supported, "min_supported")?;
    if min.cmp_precedence(&ver).is_gt() {
        return Err(bad("min_supported", "is newer than the release's version"));
    }

    let list = match v.get("assets") {
        Some(Value::Array(a)) => a,
        Some(_) => return Err(bad("assets", "must be an array")),
        None => return Err(bad("assets", "is required")),
    };
    if list.len() > MAX_ASSETS {
        return Err(bad("assets", "has too many entries"));
    }
    let mut assets: Vec<Asset> = Vec::with_capacity(list.len());
    for (i, a) in list.iter().enumerate() {
        let p = format!("assets[{i}]");
        if !a.is_object() {
            return Err(bad(&p, "must be an object"));
        }
        let os = string(a, "os", &p)?;
        token(os, &format!("{p}.os"))?;
        let arch = string(a, "arch", &p)?;
        token(arch, &format!("{p}.arch"))?;
        let kind = string(a, "kind", &p)?;
        if !KINDS.contains(&kind) {
            return Err(bad(&format!("{p}.kind"), "must be installer or portable"));
        }
        let url = string(a, "url", &p)?;
        https_url(url, &format!("{p}.url"))?;
        let size = match a.get("size") {
            None => return Err(bad(&format!("{p}.size"), "is required")),
            Some(n) => n
                .as_u64()
                .filter(|n| (1..=MAX_ASSET_BYTES).contains(n))
                .ok_or_else(|| {
                    bad(
                        &format!("{p}.size"),
                        "must be a whole number of bytes between 1 and 16 GiB",
                    )
                })?,
        };
        let sha = string(a, "sha256", &p)?;
        if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(bad(&format!("{p}.sha256"), "must be 64 hex characters"));
        }
        if assets
            .iter()
            .any(|x| x.os == os && x.arch == arch && x.kind == kind)
        {
            return Err(bad(&p, "repeats an earlier os/arch/kind"));
        }
        assets.push(Asset {
            os: os.into(),
            arch: arch.into(),
            kind: kind.into(),
            url: url.into(),
            size,
            sha256: sha.to_ascii_lowercase(),
        });
    }
    Ok(Manifest {
        schema: SCHEMA.into(),
        version: version.into(),
        channel: channel.into(),
        published_at: published_at.into(),
        notes_url: notes_url.into(),
        min_supported: min_supported.into(),
        assets,
    })
}

/// The documented example manifest, byte for byte as it would be signed.
pub(crate) const EXAMPLE_MANIFEST: &str = r#"{
  "schema": "ferrous.update/1",
  "version": "1.2.0",
  "channel": "stable",
  "published_at": "2026-12-03T18:30:00Z",
  "notes_url": "https://example.invalid/ferrous-studio/releases/1.2.0",
  "min_supported": "1.0.0",
  "assets": [
    {
      "os": "windows",
      "arch": "x86_64",
      "kind": "installer",
      "url": "https://example.invalid/ferrous-studio/FerrousStudio-1.2.0-Setup.exe",
      "size": 123456789,
      "sha256": "0000000000000000000000000000000000000000000000000000000000000000"
    },
    {
      "os": "windows",
      "arch": "x86_64",
      "kind": "portable",
      "url": "https://example.invalid/ferrous-studio/FerrousStudio-Qt-1.2.0-win64.zip",
      "size": 98765432,
      "sha256": "1111111111111111111111111111111111111111111111111111111111111111"
    }
  ]
}
"#;
