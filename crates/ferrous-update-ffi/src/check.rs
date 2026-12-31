//! "Is there an update for this client?": verify, then apply the version, channel and asset rules.
//!
//! # Rules
//!
//! 1. **Verify first.** Nothing below runs unless the signature verified; a verification error is
//!    returned as an error code, never as "no update".
//! 2. **Channel.** Channels rank `stable < beta < nightly`. A client takes a manifest whose channel
//!    ranks **at or below its own**: a stable client takes only `stable`; a beta client takes `stable`
//!    and `beta`; a nightly client takes all three. Otherwise: `channel_not_allowed`.
//! 3. **Version.** Compared by semver *precedence* (build metadata ignored; `1.3.0-beta.1 < 1.3.0`).
//!    Newer than the client: an update. Equal: `up_to_date`. Older: `older_than_current`, **always
//!    refused**, so replaying an old signed manifest cannot roll a client back.
//! 4. **`min_supported`** is the oldest client version the release still supports. It never
//!    authorises a downgrade. A client older than it is `mandatory` (and `supported: false`); a
//!    client exactly at it is supported.
//! 5. **Asset.** The asset for this OS and architecture, of the requested kind, or, with no kind
//!    asked for, the installer, else the portable zip. None: `no_asset_for_this_build`, a normal
//!    result (`available: false`, `newer: true`).

use serde_json::{json, Value};

use crate::manifest::{Asset, Manifest, CHANNELS};
use crate::verify::Verified;

/// The running build an update is checked for: OS, arch and preferred asset kind.
pub struct Target {
    pub os: String,
    pub arch: String,
    /// `None`: prefer the installer, else the portable zip.
    pub kind: Option<String>,
}

impl Target {
    /// The OS and architecture this library was compiled for.
    pub fn host() -> Self {
        Target {
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            kind: None,
        }
    }
}

fn rank(channel: &str) -> usize {
    CHANNELS
        .iter()
        .position(|c| *c == channel)
        .unwrap_or(usize::MAX)
}

fn select<'a>(m: &'a Manifest, t: &Target) -> Option<&'a Asset> {
    let same = |a: &&Asset| a.os == t.os && a.arch == t.arch;
    match &t.kind {
        Some(k) => m.assets.iter().filter(same).find(|a| &a.kind == k),
        None => ["installer", "portable"]
            .iter()
            .find_map(|k| m.assets.iter().filter(same).find(|a| a.kind == *k)),
    }
}

/// Decides, from a verified manifest, whether an update is available for `t` and returns the JSON verdict.
pub fn evaluate(
    current: &semver::Version,
    client_channel: &str,
    v: &Verified,
    t: &Target,
) -> Value {
    let m = &v.manifest;
    // The manifest was validated, so these parse.
    let version = semver::Version::parse(&m.version).expect("validated");
    let min = semver::Version::parse(&m.min_supported).expect("validated");
    let supported = current.cmp_precedence(&min).is_ge();

    let (available, newer, reason, asset): (bool, bool, &str, Option<&Asset>) =
        if rank(&m.channel) > rank(client_channel) {
            (false, false, "channel_not_allowed", None)
        } else {
            match version.cmp_precedence(current) {
                std::cmp::Ordering::Less => (false, false, "older_than_current", None),
                std::cmp::Ordering::Equal => (false, false, "up_to_date", None),
                std::cmp::Ordering::Greater => match select(m, t) {
                    Some(a) => (true, true, "update_available", Some(a)),
                    None => (false, true, "no_asset_for_this_build", None),
                },
            }
        };
    json!({
        "available": available,
        "reason": reason,
        "newer": newer,
        "version": m.version,
        "current_version": current.to_string(),
        "channel": m.channel,
        "client_channel": client_channel,
        "mandatory": newer && !supported,
        "supported": supported,
        "min_supported": m.min_supported,
        "asset": asset,
        "notes_url": m.notes_url,
        "published_at": m.published_at,
        "key_id": v.key_id,
        "manifest_sha256": v.manifest_sha256,
        "target": { "os": t.os, "arch": t.arch, "kind": t.kind },
    })
}
