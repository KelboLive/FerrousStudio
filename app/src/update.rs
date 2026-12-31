//! Update check: reads the **signed** `ferrous.update/1` manifest for this build's channel.
//!
//! The check is **notify-only**. It fetches `update.json` and its detached Ed25519 signature
//! `update.json.sig` (two GETs, one 10 s deadline), writes both to a temporary folder **byte for
//! byte**, and hands the two files to `ferrous-update-ffi`, which verifies the signature over those
//! exact bytes *before* it parses anything. Only a verified manifest is compared with this build by
//! semver precedence. Nothing is downloaded, installed or launched: the only follow-up is the
//! existing "Get x" action, which opens the verified manifest's `notes_url`.
//!
//! The check runs on a helper thread so the window never waits on the network, and its result is
//! shown as an ordinary toast (the same message style as recording and encoding notices). The check
//! is off if the user turns it off in Settings → General, but Help → Check for updates always runs
//! it on demand.
//!
//! A missing, tampered or wrongly signed manifest is an **error**, never "up to date": the reason is
//! the verifier's own message, and the key that signed (or the refusal) is logged. The key, the
//! endpoints and the trust model are in `docs/UPDATE-CHANNEL.md`.

use std::cmp::Ordering;
use std::ffi::{c_char, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use serde::Deserialize;

/// The trusted update-signer Ed25519 public keys, as `(public key hex, key id)`.
///
/// The key id is the first 8 bytes of SHA-256 of the raw 32-byte key, hex, for logs. It is
/// **separate** from the Authenticode certificate: a stolen code-signing key must not sign manifests, and vice versa
/// (`docs/SIGNING.md`). During a rotation the next key is appended here and both are accepted; the
/// list is tried in order, and a burned key is removed the same way.
const TRUSTED_UPDATE_KEYS: [(&str, &str); 2] = [
    (
        "b710919c611278924220045e0f2948e5f0c89194412f2d085cf9c5351795f746",
        "364410d52fe9f547",
    ),
    (
        "d3dedecf44fcd2deb2c0634774f176422d4e66f1a58a11e0802203c36e8df21c",
        "77be37c59bb991db",
    ),
];

/// The manifest endpoints, one per channel. The `(manifest, manifest.sig)` pair is published
/// together as assets of a fixed release tag, so the URL stays stable across uploads.
const STABLE_MANIFEST_URL: &str =
    "https://github.com/KelboLive/FerrousStudio/releases/download/update-stable/update.json";
const BETA_MANIFEST_URL: &str =
    "https://github.com/KelboLive/FerrousStudio/releases/download/update-beta/update.json";
const NIGHTLY_MANIFEST_URL: &str =
    "https://github.com/KelboLive/FerrousStudio/releases/download/update-nightly/update.json";

/// One deadline for the whole check (both requests), not one per request.
const CHECK_TIMEOUT: Duration = Duration::from_secs(10);
/// The verifier's own limits (`crates/ferrous-update-ffi/src/io.rs`): a manifest is at most 1 MiB
/// and a signature file at most 4 KiB. Reading is bounded to the same values.
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
const MAX_SIGNATURE_BYTES: u64 = 4 * 1024;

/// The running version, from `Cargo.toml` (see the workspace version).
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// A published release newer than the running build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// The version in the verified manifest, e.g. `1.2.0-beta.2`.
    pub version: String,
    /// The verified manifest's `notes_url`; the release page to open.
    pub url: String,
    /// The manifest's channel: `stable`, `beta` or `nightly`.
    pub channel: String,
    /// The client is below the manifest's `min_supported` version.
    pub mandatory: bool,
}

/// What the signature check said about the manifest, if one was fetched at all.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Verification {
    /// The check stopped before the verifier reached a verdict (network, HTTP, configuration, or a
    /// running version that cannot be read).
    #[default]
    NotRun,
    /// The manifest's Ed25519 signature verified over the exact downloaded bytes.
    Verified {
        key_id: String,
        manifest_sha256: String,
    },
    /// The verifier refused the manifest; `reason` is the verifier's own words.
    Refused { reason: String },
}

/// The result of one check; `manual` says whether the user asked for it (so an up-to-date or failed
/// check can be acknowledged instead of staying silent).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// `Ok(Some(release))` when something newer exists, `Ok(None)` when this build is current.
    pub result: Result<Option<Release>, String>,
    pub manual: bool,
    /// Signature verified, refused (with the reason) or not reached. Notify-only: the existing
    /// About/update row is unchanged, the state is logged for support.
    pub verification: Verification,
}

/// Runs the checks; keep one per app.
#[derive(Default)]
pub struct Checker {
    rx: Option<Receiver<Outcome>>,
    /// The once-per-launch check has been started (even if it failed or was turned off later).
    started: bool,
}

impl Checker {
    /// Starts the startup check. Call once when the window opens; a second call does nothing.
    pub fn start(&mut self, ctx: &eframe::egui::Context) {
        if self.started {
            return;
        }
        self.started = true;
        self.spawn(false, ctx.clone());
    }

    /// A check the user asked for from the Help menu. Works even when the startup check is off.
    pub fn check_now(&mut self, ctx: &eframe::egui::Context) {
        if self.rx.is_some() {
            return;
        }
        self.spawn(true, ctx.clone());
    }

    /// The finished check's result, if one finished since the last frame.
    pub fn poll(&mut self) -> Option<Outcome> {
        let rx = self.rx.as_ref()?;
        match rx.try_recv() {
            Ok(outcome) => {
                self.rx = None;
                log_check(&outcome);
                Some(outcome)
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.rx = None;
                None
            }
        }
    }

    fn spawn(&mut self, manual: bool, ctx: eframe::egui::Context) {
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("update check".into())
            .spawn(move || {
                // A startup check waits until the window and the first frame are up, so the launch
                // itself is not competing with a network request.
                if !manual {
                    std::thread::sleep(Duration::from_secs(8));
                }
                let checked = check();
                let _ = tx.send(Outcome {
                    result: checked.result,
                    manual,
                    verification: checked.verification,
                });
                // The idle UI no longer polls: wake it so the result is shown promptly.
                ctx.request_repaint();
            });
        match spawned {
            Ok(_) => self.rx = Some(rx),
            Err(e) => log::warn!("couldn't start the update check: {e}"),
        }
    }
}

/// One check's result plus what the signature check said.
struct Checked {
    result: Result<Option<Release>, String>,
    verification: Verification,
}

impl Checked {
    fn failed(reason: String) -> Self {
        Checked {
            result: Err(reason),
            verification: Verification::NotRun,
        }
    }
}

/// The whole check, in the documented order: channel and URL, then both downloads, then the
/// signature over the exact bytes, and only after that the semver comparison.
fn check() -> Checked {
    let current = match parse_version(CURRENT) {
        Some(version) => version,
        None => {
            return Checked::failed(format!(
                "this build's version number ({CURRENT}) could not be read, so it cannot be \
                 compared to a signed update manifest"
            ))
        }
    };
    let channel = match resolve_channel(&current) {
        Ok(channel) => channel,
        Err(reason) => return Checked::failed(reason),
    };
    let url = match manifest_url(channel) {
        Ok(url) => url,
        Err(reason) => return Checked::failed(reason),
    };
    let (manifest, signature) = match download_manifest(&url) {
        Ok(pair) => pair,
        Err(reason) => return Checked::failed(reason),
    };
    // The manifest bytes are untouched: they are written as received and verified as those bytes.
    // Our own JSON parser is never pointed at the manifest.
    check_downloaded(
        CURRENT,
        channel,
        &TRUSTED_UPDATE_KEYS,
        &manifest,
        &signature,
    )
}

/// Verifies already-downloaded bytes against `keys`, then compares the verified version with
/// `current_text`. This is the seam the tests drive, with their own signing key.
fn check_downloaded(
    current_text: &str,
    channel: &str,
    keys: &[(&str, &str)],
    manifest: &[u8],
    signature: &[u8],
) -> Checked {
    let verdict = match verify_downloaded(current_text, channel, keys, manifest, signature) {
        Ok(verdict) => verdict,
        Err(reason) => {
            return Checked {
                result: Err(reason.clone()),
                verification: Verification::Refused { reason },
            }
        }
    };
    let verification = Verification::Verified {
        key_id: verdict.key_id.clone(),
        manifest_sha256: verdict.manifest_sha256.clone(),
    };
    let result = match parse_version(current_text) {
        Some(current) => interpret(&verdict, &current, channel),
        None => Err(format!(
            "this build's version number ({current_text}) could not be read"
        )),
    };
    Checked {
        result,
        verification,
    }
}

/// The verifier's answer (`ferrous_update_check_json`) for the selected asset, as far as the notify
/// path uses it. Unknown fields are ignored, exactly like the manifest's own schema.
#[derive(Debug, Deserialize)]
struct Verdict {
    reason: String,
    version: String,
    newer: bool,
    channel: String,
    mandatory: bool,
    notes_url: String,
    key_id: String,
    manifest_sha256: String,
}

/// Why the verifier did not produce a verdict.
enum VerifierFailure {
    /// `E_BAD_SIGNATURE`: a rotation key may have signed the manifest, so the next key is tried.
    BadSignature(String),
    /// Any other refusal (schema, malformed JSON, I/O, a key that is not Ed25519, ...). Trying
    /// another key cannot help.
    Fatal(String),
}

/// Writes the downloaded bytes to a temporary folder, then lets the verifier decide. Signature
/// first, parse second; the manifest is never re-serialised.
fn verify_downloaded(
    current: &str,
    channel: &str,
    keys: &[(&str, &str)],
    manifest: &[u8],
    signature: &[u8],
) -> Result<Verdict, String> {
    let folder = TempDir::create()
        .map_err(|e| format!("could not create a temporary folder for the update manifest: {e}"))?;
    let manifest_path = folder.0.join("update.json");
    let signature_path = folder.0.join("update.json.sig");
    std::fs::write(&manifest_path, manifest)
        .map_err(|e| format!("could not write the update manifest to a temporary folder: {e}"))?;
    std::fs::write(&signature_path, signature).map_err(|e| {
        format!("could not write the manifest signature to a temporary folder: {e}")
    })?;

    let mut last_bad_signature = None;
    for (key, _) in keys {
        match call_verifier(current, channel, &manifest_path, &signature_path, key) {
            Ok(verdict) => return Ok(verdict),
            Err(VerifierFailure::BadSignature(message)) => last_bad_signature = Some(message),
            Err(VerifierFailure::Fatal(reason)) => return Err(reason),
        }
    }

    let ids: Vec<&str> = keys.iter().map(|(_, id)| *id).collect();
    Err(format!(
        "the update manifest signature does not match any trusted update key (key ids: {}): {}. \
         It was not downloaded by us, or it changed after signing.",
        ids.join(", "),
        last_bad_signature.unwrap_or_else(|| "no detail".to_string())
    ))
}

/// Calls `ferrous_update_check_json` (the verifier's C ABI, linked in) on two files. The result is
/// the verifier's JSON document, parsed only now that the bytes have been verified.
fn call_verifier(
    current: &str,
    channel: &str,
    manifest: &Path,
    signature: &Path,
    key: &str,
) -> Result<Verdict, VerifierFailure> {
    let current = c_string(current, "the running version")?;
    let channel = c_string(channel, "the update channel")?;
    let manifest = c_string(
        path_str(manifest, "the temporary update manifest path")?,
        "the manifest path",
    )?;
    let signature = c_string(
        path_str(signature, "the temporary signature path")?,
        "the signature path",
    )?;
    let key = c_string(key, "the update public key")?;

    let mut out: *mut c_char = std::ptr::null_mut();
    // SAFETY: every argument is a live NUL-terminated CString for the duration of the call, and
    // `out` is writable storage for one pointer. The callee copies everything it keeps.
    let code = unsafe {
        ferrous_update_ffi::ferrous_update_check_json(
            current.as_ptr(),
            channel.as_ptr(),
            manifest.as_ptr(),
            signature.as_ptr(),
            key.as_ptr(),
            &mut out,
        )
    };
    if code != ferrous_update_ffi::FERROUS_UPDATE_OK {
        let message = last_verifier_error()
            .unwrap_or_else(|| format!("no detail from the verifier (error {code})"));
        return Err(
            if code == ferrous_update_ffi::FERROUS_UPDATE_E_BAD_SIGNATURE {
                VerifierFailure::BadSignature(message)
            } else {
                VerifierFailure::Fatal(format!(
                    "the signed update manifest could not be verified (error {code}): {message}"
                ))
            },
        );
    }
    if out.is_null() {
        return Err(VerifierFailure::Fatal(
            "the update verifier returned no result".to_string(),
        ));
    }
    // SAFETY: non-null, NUL-terminated, owned by the verifier until it is freed below.
    let json = unsafe { CStr::from_ptr(out) }
        .to_string_lossy()
        .into_owned();
    // SAFETY: `out` came from this library and has not been freed.
    unsafe { ferrous_update_ffi::ferrous_update_string_free(out) };
    serde_json::from_str(&json).map_err(|e| {
        VerifierFailure::Fatal(format!(
            "the update verifier returned an unreadable result: {e}"
        ))
    })
}

fn c_string(text: &str, what: &str) -> Result<CString, VerifierFailure> {
    CString::new(text).map_err(|_| {
        VerifierFailure::Fatal(format!(
            "{what} contains a NUL character, so it cannot be passed"
        ))
    })
}

fn path_str<'a>(path: &'a Path, what: &str) -> Result<&'a str, VerifierFailure> {
    path.to_str().ok_or_else(|| {
        VerifierFailure::Fatal(format!("{what} is not valid UTF-8, so it cannot be read"))
    })
}

fn last_verifier_error() -> Option<String> {
    // SAFETY: the verifier returns either null or a thread-local string valid until its next
    // failing call on this thread; the pointer itself is a plain return value.
    let message = ferrous_update_ffi::ferrous_update_last_error();
    if message.is_null() {
        None
    } else {
        Some(
            // SAFETY: non-null and NUL-terminated as documented; copied immediately, never freed.
            unsafe { CStr::from_ptr(message) }
                .to_string_lossy()
                .into_owned(),
        )
    }
}

/// Maps a verified verdict to the toast's result. Our own semver comparison must agree with the
/// verifier's `newer`, or the result is refused rather than reported.
fn interpret(
    verdict: &Verdict,
    current: &Version,
    client_channel: &str,
) -> Result<Option<Release>, String> {
    let latest = parse_version(&verdict.version).ok_or_else(|| {
        format!(
            "the signed manifest's version ({}) cannot be compared",
            verdict.version
        )
    })?;
    let order = latest.cmp(current);
    let disagreement = || {
        "the update verifier and this build disagree about the version order; the result was \
         refused"
            .to_string()
    };
    match verdict.reason.as_str() {
        "update_available" | "no_asset_for_this_build" => {
            if order != Ordering::Greater || !verdict.newer {
                return Err(disagreement());
            }
            Ok(Some(Release {
                version: verdict.version.clone(),
                url: verdict.notes_url.clone(),
                channel: verdict.channel.clone(),
                mandatory: verdict.mandatory,
            }))
        }
        "up_to_date" => {
            if order != Ordering::Equal || verdict.newer {
                return Err(disagreement());
            }
            Ok(None)
        }
        "older_than_current" => {
            if order != Ordering::Less || verdict.newer {
                return Err(disagreement());
            }
            Err(format!(
                "the signed manifest is for {}, older than this build ({CURRENT}); it was refused \
                 so an update cannot roll this build back",
                verdict.version
            ))
        }
        "channel_not_allowed" => Err(format!(
            "the signed manifest is on the \"{}\" channel, which this build ({CURRENT}, \
             {client_channel}) does not take",
            verdict.channel
        )),
        other => Err(format!(
            "the update verifier returned an unknown reason: {other}"
        )),
    }
}

/// The channel comes from the running version unless `FERROUS_UPDATE_CHANNEL` says otherwise:
/// a release takes `stable`, a `nightly.*` prerelease takes `nightly`, any other prerelease
/// (for example `1.2.0-beta.1`) takes `beta`.
fn resolve_channel(current: &Version) -> Result<&'static str, String> {
    if let Ok(raw) = std::env::var("FERROUS_UPDATE_CHANNEL") {
        let chosen = raw.trim().to_ascii_lowercase();
        if !chosen.is_empty() {
            return match chosen.as_str() {
                "stable" => Ok("stable"),
                "beta" => Ok("beta"),
                "nightly" => Ok("nightly"),
                _ => Err(format!(
                    "FERROUS_UPDATE_CHANNEL must be stable, beta or nightly, not \"{raw}\""
                )),
            };
        }
    }
    Ok(channel_for(current))
}

fn channel_for(version: &Version) -> &'static str {
    match version.prerelease.first() {
        None => "stable",
        Some(Identifier::Alpha(name)) if name == "nightly" => "nightly",
        Some(_) => "beta",
    }
}

/// The channel default, or `FERROUS_UPDATE_MANIFEST_URL` for a mirror or a test server (https
/// only). The signature is always `<manifest>.sig`.
fn manifest_url(channel: &str) -> Result<String, String> {
    if let Ok(raw) = std::env::var("FERROUS_UPDATE_MANIFEST_URL") {
        let chosen = raw.trim();
        if !chosen.is_empty() {
            if !is_https_url(chosen) {
                return Err(format!(
                    "FERROUS_UPDATE_MANIFEST_URL must be a valid https:// URL, not \"{chosen}\""
                ));
            }
            return Ok(chosen.to_string());
        }
    }
    Ok(match channel {
        "beta" => BETA_MANIFEST_URL,
        "nightly" => NIGHTLY_MANIFEST_URL,
        _ => STABLE_MANIFEST_URL,
    }
    .to_string())
}

fn is_https_url(text: &str) -> bool {
    text.get(..8)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
        && text.len() > 8
        && !text.chars().any(char::is_whitespace)
}

/// GETs the manifest, then `<manifest>.sig`, both bounded, under one deadline.
fn download_manifest(manifest_url: &str) -> Result<(Vec<u8>, Vec<u8>), String> {
    let signature_url = format!("{manifest_url}.sig");
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(true)
        .build()
        .into();
    let deadline = Instant::now() + CHECK_TIMEOUT;
    let manifest = download(
        &agent,
        manifest_url,
        "application/json",
        MAX_MANIFEST_BYTES,
        "update manifest",
        deadline,
    )?;
    let signature = download(
        &agent,
        &signature_url,
        "text/plain",
        MAX_SIGNATURE_BYTES,
        "manifest signature",
        deadline,
    )?;
    Ok((manifest, signature))
}

fn download(
    agent: &ureq::Agent,
    url: &str,
    accept: &str,
    limit: u64,
    what: &str,
    deadline: Instant,
) -> Result<Vec<u8>, String> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(format!(
            "the update check timed out after {} seconds",
            CHECK_TIMEOUT.as_secs()
        ));
    }
    let mut response = agent
        .get(url)
        .header("Accept", accept)
        .header(
            "User-Agent",
            concat!("FerrousStudio/", env!("CARGO_PKG_VERSION")),
        )
        .config()
        .timeout_global(Some(remaining))
        .build()
        .call()
        .map_err(|e| describe_network_error(&e, what, url))?;
    response
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .map_err(|e| format!("the {what} could not be read from {url}: {e}"))
}

fn describe_network_error(error: &ureq::Error, what: &str, url: &str) -> String {
    match error {
        ureq::Error::StatusCode(404) => {
            format!("the {what} is not published yet at {url} (HTTP 404)")
        }
        ureq::Error::StatusCode(code) => {
            format!("the update server answered HTTP {code} for {url}")
        }
        ureq::Error::Timeout(_) => format!(
            "the update check timed out after {} seconds",
            CHECK_TIMEOUT.as_secs()
        ),
        _ => format!("couldn't download the {what} from {url}: {error}"),
    }
}

/// A temporary folder that removes itself, so a failed check leaves nothing behind. The name is
/// unique per process and call; `create_dir` (not `create_dir_all`) refuses a folder someone else
/// already made.
struct TempDir(PathBuf);

impl TempDir {
    fn create() -> std::io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "ferrous-update-{}-{stamp}-{}",
            std::process::id(),
            NEXT.fetch_add(1, AtomicOrdering::Relaxed)
        ));
        std::fs::create_dir(&path)?;
        Ok(TempDir(path))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A semantic version, compared by **precedence** (build metadata ignored). The identifiers keep
/// their text so a numeric identifier of any length compares numerically without overflowing.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Version {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Vec<Identifier>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Identifier {
    /// No leading zeros, so a longer number is a larger number.
    Numeric(String),
    /// ASCII letters and `-`, compared in ASCII order.
    Alpha(String),
}

impl PartialOrd for Identifier {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Identifier {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Identifier::Numeric(a), Identifier::Numeric(b)) => numeric_cmp(a, b),
            (Identifier::Alpha(a), Identifier::Alpha(b)) => a.cmp(b),
            // A numeric identifier is lower than an alphanumeric one (semver §11.4.3).
            (Identifier::Numeric(_), Identifier::Alpha(_)) => Ordering::Less,
            (Identifier::Alpha(_), Identifier::Numeric(_)) => Ordering::Greater,
        }
    }
}

fn numeric_cmp(a: &str, b: &str) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.major
            .cmp(&other.major)
            .then_with(|| self.minor.cmp(&other.minor))
            .then_with(|| self.patch.cmp(&other.patch))
            .then_with(
                || match (self.prerelease.is_empty(), other.prerelease.is_empty()) {
                    (true, true) => Ordering::Equal,
                    // A release outranks its prereleases.
                    (true, false) => Ordering::Greater,
                    (false, true) => Ordering::Less,
                    (false, false) => self.prerelease.cmp(&other.prerelease),
                },
            )
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Parses `[v]major.minor.patch[-prerelease][+build]`. Everything semver's precedence needs is
/// kept; build metadata is validated and then ignored. Anything malformed is `None` and is never
/// guessed, so callers report "cannot be compared" instead of a wrong order.
fn parse_version(text: &str) -> Option<Version> {
    let text = text.trim().trim_start_matches(['v', 'V']);
    if text.is_empty() {
        return None;
    }
    let (text, build) = match text.split_once('+') {
        Some((main, build)) => (main, Some(build)),
        None => (text, None),
    };
    if build.is_some_and(|build| !valid_identifiers(build, false)) {
        return None;
    }
    let (core, prerelease) = match text.split_once('-') {
        Some((core, prerelease)) => (core, Some(prerelease)),
        None => (text, None),
    };
    let prerelease = match prerelease {
        Some(prerelease) => {
            if !valid_identifiers(prerelease, true) {
                return None;
            }
            prerelease
                .split('.')
                .map(|identifier| {
                    if identifier.bytes().all(|b| b.is_ascii_digit()) {
                        Identifier::Numeric(identifier.to_string())
                    } else {
                        Identifier::Alpha(identifier.to_string())
                    }
                })
                .collect()
        }
        None => Vec::new(),
    };
    let mut parts = core.split('.');
    let major = parse_core_number(parts.next()?)?;
    let minor = parse_core_number(parts.next()?)?;
    let patch = parse_core_number(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some(Version {
        major,
        minor,
        patch,
        prerelease,
    })
}

fn parse_core_number(text: &str) -> Option<u64> {
    if text.is_empty() || (text.len() > 1 && text.starts_with('0')) {
        return None;
    }
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// A non-empty, dot-separated list of semver identifiers. In a prerelease a numeric identifier may
/// not have a leading zero (§9); build metadata has no such rule.
fn valid_identifiers(text: &str, prerelease: bool) -> bool {
    !text.is_empty()
        && text.split('.').all(|identifier| {
            !identifier.is_empty()
                && identifier
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !(prerelease
                    && identifier.len() > 1
                    && identifier.starts_with('0')
                    && identifier.bytes().all(|b| b.is_ascii_digit()))
        })
}

/// The signature state and the reason, one line per finished check. The About/update row itself is
/// unchanged; this is the state text support needs (verified with which key, or refused why).
fn log_check(outcome: &Outcome) {
    match &outcome.verification {
        Verification::Verified {
            key_id,
            manifest_sha256,
        } => match &outcome.result {
            Ok(Some(release)) => log::info!(
                "update: signed manifest verified with key {key_id} (manifest sha256 \
                 {manifest_sha256}); {} on the {} channel is available{}. Notify-only: nothing was \
                 downloaded.",
                release.version,
                release.channel,
                if release.mandatory { " (required)" } else { "" }
            ),
            Ok(None) => log::info!(
                "update: signed manifest verified with key {key_id} (manifest sha256 \
                 {manifest_sha256}); {CURRENT} is the latest version."
            ),
            Err(reason) => log::warn!(
                "update: signed manifest verified with key {key_id} (manifest sha256 \
                 {manifest_sha256}) but refused: {reason}"
            ),
        },
        Verification::Refused { reason } => {
            log::warn!("update: signed manifest refused before any comparison: {reason}")
        }
        Verification::NotRun => {
            if let Err(reason) = &outcome.result {
                log::warn!("update: check failed: {reason}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use base64::Engine;
    use ed25519_dalek::{Signer, SigningKey};

    /// A throwaway signing key: the same 32 bytes every run, so the fixtures are reproducible.
    fn test_key(label: u8) -> (SigningKey, String) {
        let key = SigningKey::from_bytes(&[label; 32]);
        let hex: String = key
            .verifying_key()
            .to_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        (key, hex)
    }

    fn sign(key: &SigningKey, bytes: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(key.sign(bytes).to_bytes())
    }

    /// A valid `ferrous.update/1` manifest for this host, as the bytes that get signed.
    fn release_manifest(version: &str, channel: &str) -> String {
        serde_json::json!({
            "schema": "ferrous.update/1",
            "version": version,
            "channel": channel,
            "published_at": "2026-12-03T18:30:00Z",
            "notes_url": "https://example.invalid/notes",
            "min_supported": "1.0.0",
            "assets": [{
                "os": std::env::consts::OS,
                "arch": std::env::consts::ARCH,
                "kind": "installer",
                "url": "https://example.invalid/setup.exe",
                "size": 123456u64,
                "sha256": "0".repeat(64),
            }],
        })
        .to_string()
    }

    #[test]
    fn semver_precedence_matches_the_documented_table() {
        let lower = [
            ("1.2.0-beta.1", "1.2.0-beta.2"),
            // Numeric identifiers compare numerically, not as strings.
            ("1.2.0-beta.2", "1.2.0-beta.10"),
            // A shorter prerelease list is lower.
            ("1.2.0-beta", "1.2.0-beta.1"),
            ("1.2.0-alpha.1", "1.2.0-beta.1"),
            ("1.2.0-beta.10", "1.2.0-rc.1"),
            // A numeric identifier is lower than an alphanumeric one.
            ("1.2.0-1", "1.2.0-alpha"),
            // A release outranks its prereleases.
            ("1.2.0-beta.2", "1.2.0"),
            ("1.9.9", "1.10.0"),
        ];
        for (a, b) in lower {
            let a = parse_version(a).expect(a);
            let b = parse_version(b).expect(b);
            assert!(a < b, "{a:?} should be lower than {b:?}");
            assert!(b > a);
            assert_ne!(a, b);
        }

        // Build metadata is ignored for precedence; a leading `v` is a tag, not a version.
        assert_eq!(parse_version("1.2.0+build.7"), parse_version("1.2.0"));
        assert_eq!(parse_version("v1.0.1"), parse_version("1.0.1"));
        assert!(parse_version("1.2.0-beta.1+build.7") < parse_version("1.2.0"));
    }

    #[test]
    fn malformed_versions_are_never_guessed() {
        for text in [
            "",
            "dev",
            "1.2",
            "1.2.0.1",
            "1.2.0-",
            "1.2.0-beta..1",
            "1.2.0-beta.01",
            "1.2.0-beta_1",
            "1.2.0+",
            "01.2.0",
            "1.02.0",
        ] {
            assert_eq!(parse_version(text), None, "{text:?} must not parse");
        }
    }

    #[test]
    fn the_channel_follows_the_running_version() {
        let channel = |version: &str| channel_for(&parse_version(version).expect(version));
        assert_eq!(channel("1.1.6"), "stable");
        assert_eq!(channel("1.2.0-beta.1"), "beta");
        assert_eq!(channel("1.2.0-rc.1"), "beta");
        assert_eq!(channel("1.2.0-nightly.20261207"), "nightly");
        assert_eq!(channel("2.0.0+local"), "stable");
    }

    #[test]
    fn a_valid_manifest_verifies_and_a_newer_version_is_reported() {
        let (key, key_hex) = test_key(7);
        let manifest = release_manifest("1.2.0-beta.2", "beta");
        let signature = sign(&key, manifest.as_bytes());
        let checked = check_downloaded(
            "1.1.6",
            "beta",
            &[(key_hex.as_str(), "test")],
            manifest.as_bytes(),
            signature.as_bytes(),
        );
        assert!(
            matches!(checked.verification, Verification::Verified { .. }),
            "{:?}",
            checked.verification
        );
        let release = checked
            .result
            .expect("a verified manifest")
            .expect("a newer release");
        assert_eq!(release.version, "1.2.0-beta.2");
        assert_eq!(release.url, "https://example.invalid/notes");
        assert_eq!(release.channel, "beta");
    }

    #[test]
    fn the_same_version_is_up_to_date() {
        let (key, key_hex) = test_key(7);
        let manifest = release_manifest("1.1.6", "stable");
        let signature = sign(&key, manifest.as_bytes());
        let checked = check_downloaded(
            "1.1.6",
            "stable",
            &[(key_hex.as_str(), "test")],
            manifest.as_bytes(),
            signature.as_bytes(),
        );
        assert!(matches!(
            checked.verification,
            Verification::Verified { .. }
        ));
        assert_eq!(checked.result, Ok(None));
    }

    #[test]
    fn one_changed_byte_is_refused() {
        let (key, key_hex) = test_key(7);
        let manifest = release_manifest("1.2.0-beta.2", "beta");
        let signature = sign(&key, manifest.as_bytes());
        // Still valid JSON and still a newer version: only the signature can catch this.
        let tampered = manifest.replace("1.2.0-beta.2", "1.3.0-beta.2");
        assert_ne!(tampered, manifest);
        assert_eq!(tampered.len(), manifest.len());
        let checked = check_downloaded(
            "1.1.6",
            "beta",
            &[(key_hex.as_str(), "test")],
            tampered.as_bytes(),
            signature.as_bytes(),
        );
        let reason = checked.result.expect_err("a tampered manifest is an error");
        assert!(
            reason.contains("does not match any trusted update key"),
            "{reason}"
        );
        assert!(
            reason.contains("the signature does not match the manifest and key"),
            "{reason}"
        );
        assert!(matches!(checked.verification, Verification::Refused { .. }));
    }

    #[test]
    fn a_wrong_key_is_refused() {
        let (signer, _) = test_key(7);
        let (_, other_hex) = test_key(8);
        let manifest = release_manifest("1.2.0-beta.2", "beta");
        let signature = sign(&signer, manifest.as_bytes());
        let checked = check_downloaded(
            "1.1.6",
            "beta",
            &[(other_hex.as_str(), "other")],
            manifest.as_bytes(),
            signature.as_bytes(),
        );
        let reason = checked.result.expect_err("the wrong key cannot verify");
        assert!(
            reason.contains("does not match any trusted update key"),
            "{reason}"
        );
        assert!(matches!(checked.verification, Verification::Refused { .. }));
    }

    #[test]
    fn an_older_manifest_is_refused_not_up_to_date() {
        let (key, key_hex) = test_key(7);
        let manifest = release_manifest("1.0.0", "stable");
        let signature = sign(&key, manifest.as_bytes());
        let checked = check_downloaded(
            "1.2.0",
            "stable",
            &[(key_hex.as_str(), "test")],
            manifest.as_bytes(),
            signature.as_bytes(),
        );
        let reason = checked.result.expect_err("an older manifest is refused");
        assert!(reason.contains("older than this build"), "{reason}");
        // The signature was good: this is the version rule, not a verification problem.
        assert!(matches!(
            checked.verification,
            Verification::Verified { .. }
        ));
    }

    #[test]
    fn a_malformed_manifest_is_an_error_not_up_to_date() {
        let (key, key_hex) = test_key(7);
        let manifest = b"not json";
        let signature = sign(&key, manifest);
        let checked = check_downloaded(
            "1.1.6",
            "stable",
            &[(key_hex.as_str(), "test")],
            manifest,
            signature.as_bytes(),
        );
        let reason = checked
            .result
            .expect_err("a malformed manifest is an error");
        assert!(reason.contains("could not be verified"), "{reason}");
        assert!(reason.contains("not valid JSON"), "{reason}");
        assert!(matches!(checked.verification, Verification::Refused { .. }));
    }

    #[test]
    fn an_empty_signature_is_an_error() {
        let (_key, key_hex) = test_key(7);
        let manifest = release_manifest("1.2.0", "stable");
        let checked = check_downloaded(
            "1.1.6",
            "stable",
            &[(key_hex.as_str(), "test")],
            manifest.as_bytes(),
            b"",
        );
        let reason = checked.result.expect_err("no signature is an error");
        assert!(
            reason.contains("the signature must be 64 bytes"),
            "{reason}"
        );
        assert!(matches!(checked.verification, Verification::Refused { .. }));
    }

    #[test]
    fn a_beta_manifest_is_refused_for_a_stable_client() {
        let (key, key_hex) = test_key(7);
        let manifest = release_manifest("1.2.0-beta.2", "beta");
        let signature = sign(&key, manifest.as_bytes());
        let checked = check_downloaded(
            "1.1.6",
            "stable",
            &[(key_hex.as_str(), "test")],
            manifest.as_bytes(),
            signature.as_bytes(),
        );
        let reason = checked
            .result
            .expect_err("a stable client takes no beta manifest");
        assert!(reason.contains("does not take"), "{reason}");
        assert!(matches!(
            checked.verification,
            Verification::Verified { .. }
        ));
    }

    #[test]
    fn the_compiled_in_key_is_a_valid_ed25519_key() {
        let signature = base64::engine::general_purpose::STANDARD.encode([0u8; 64]);
        let checked = check_downloaded(
            "1.1.6",
            "stable",
            &TRUSTED_UPDATE_KEYS,
            b"{}",
            signature.as_bytes(),
        );
        let reason = checked.result.expect_err("a zero signature cannot verify");
        // A key that does not parse would say so instead of reaching verify_strict.
        assert!(!reason.contains("not a valid Ed25519 key"), "{reason}");
        assert!(
            reason.contains("does not match any trusted update key"),
            "{reason}"
        );
    }

    #[test]
    fn the_trusted_key_ids_match_the_keys() {
        use sha2::{Digest, Sha256};
        let mut ids = Vec::new();
        for (key_hex, key_id) in TRUSTED_UPDATE_KEYS {
            let raw: Vec<u8> = (0..key_hex.len() / 2)
                .map(|i| u8::from_str_radix(&key_hex[i * 2..i * 2 + 2], 16).expect("hex"))
                .collect();
            assert_eq!(raw.len(), 32);
            let computed: String = Sha256::digest(&raw)[..8]
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            assert_eq!(computed, key_id);
            ids.push(key_id);
        }
        // The original key (private half lost, kept only so old manifests still verify) and the
        // rotation key generated 2026-12-31.
        assert!(ids.contains(&"364410d52fe9f547"));
        assert!(ids.contains(&"77be37c59bb991db"));
    }
}
