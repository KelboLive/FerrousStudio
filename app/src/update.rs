//! Update check and in-app install: reads the **signed** `ferrous.update/1` manifest for this
//! build's channel, and, on consent, downloads and installs the asset it names.
//!
//! The check fetches `update.json` and its detached Ed25519 signature `update.json.sig` (two GETs,
//! one 10 s deadline), writes both to a temporary folder **byte for byte**, and hands the two files
//! to `ferrous-update-ffi`, which verifies the signature over those exact bytes *before* it parses
//! anything. Only a verified manifest is compared with this build by semver precedence, and only a
//! verified manifest's asset is ever downloaded. A release with no asset for this build still
//! offers the notes page; a release with an asset offers "Update now", which downloads the asset
//! to a shell-owned temporary file, verifies its size and SHA-256 with
//! `ferrous_update_verify_asset_json`, re-verifies immediately before launching it, and only then
//! hands it to the installer (or, for a portable copy, to a detached helper that swaps the files
//! once this process exits). Any failure deletes the download and reports; nothing is claimed
//! installed until the installer exits successfully.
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
use std::io::Write;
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

/// One downloadable asset from a verified manifest.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Asset {
    /// `windows`, `linux` or `macos`.
    pub os: String,
    /// `x86_64` or `aarch64`.
    pub arch: String,
    /// `installer` (Inno Setup) or `portable` (zip of the app folder).
    pub kind: String,
    /// The `https://` download URL, from the signed manifest.
    pub url: String,
    /// The exact byte count the download must have.
    pub size: u64,
    /// The SHA-256 of the asset, hex.
    pub sha256: String,
}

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
    /// The asset for this build, when the verifier selected one. `None` means the manifest is
    /// newer but has no installer or portable asset for this OS and architecture.
    pub asset: Option<Asset>,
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
    // Our own JSON parser is never pointed at the manifest. Prefer the asset kind this copy was
    // installed as; if the manifest has none for that kind, fall back to the other one.
    check_downloaded_kind(
        CURRENT,
        channel,
        &TRUSTED_UPDATE_KEYS,
        &manifest,
        &signature,
        install_kind(),
    )
}

/// Which asset kind this running copy wants: an installer copy has Inno's `unins000.exe` beside
/// the exe; a portable copy does not. `None` (no exe path) takes the verifier's default order.
fn install_kind() -> Option<&'static str> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| kind_for_exe(&exe))
}

/// The asset kind for a running exe at `exe`: `installer` when Inno's `unins000.exe` sits beside
/// it, `portable` otherwise.
fn kind_for_exe(exe: &Path) -> Option<&'static str> {
    let installed = exe
        .parent()
        .is_some_and(|dir| dir.join("unins000.exe").is_file());
    Some(if installed { "installer" } else { "portable" })
}

/// Verifies already-downloaded bytes against `keys`, then compares the verified version with
/// `current_text`. This is the seam the tests drive, with their own signing key.
#[cfg(test)]
fn check_downloaded(
    current_text: &str,
    channel: &str,
    keys: &[(&str, &str)],
    manifest: &[u8],
    signature: &[u8],
) -> Checked {
    check_downloaded_kind(current_text, channel, keys, manifest, signature, None)
}

fn check_downloaded_kind(
    current_text: &str,
    channel: &str,
    keys: &[(&str, &str)],
    manifest: &[u8],
    signature: &[u8],
    kind: Option<&str>,
) -> Checked {
    let mut verdict =
        match verify_downloaded(current_text, channel, keys, manifest, signature, kind) {
            Ok(verdict) => verdict,
            Err(reason) => {
                return Checked {
                    result: Err(reason.clone()),
                    verification: Verification::Refused { reason },
                }
            }
        };
    // The preferred kind had no asset: try the other kind before giving up on in-app install.
    if verdict.reason == "no_asset_for_this_build" && kind.is_some() {
        let other = if kind == Some("installer") {
            "portable"
        } else {
            "installer"
        };
        if let Ok(candidate) = verify_downloaded(
            current_text,
            channel,
            keys,
            manifest,
            signature,
            Some(other),
        ) {
            if candidate.reason == "update_available" {
                verdict = candidate;
            }
        }
    }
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

/// The verifier's answer (`ferrous_update_check_for_json`) for the selected asset. Unknown fields
/// are ignored, exactly like the manifest's own schema.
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
    #[serde(default)]
    asset: Option<Asset>,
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
    kind: Option<&str>,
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
        match call_verifier(current, channel, &manifest_path, &signature_path, key, kind) {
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

/// Calls `ferrous_update_check_for_json` (the verifier's C ABI, linked in) on two files, asking
/// for this build's OS and architecture and, when `kind` is set, that asset kind. The result is
/// the verifier's JSON document, parsed only now that the bytes have been verified.
fn call_verifier(
    current: &str,
    channel: &str,
    manifest: &Path,
    signature: &Path,
    key: &str,
    kind: Option<&str>,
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
    let kind = c_string(kind.unwrap_or(""), "the asset kind")?;

    let mut out: *mut c_char = std::ptr::null_mut();
    // SAFETY: every argument is a live NUL-terminated CString for the duration of the call, and
    // `out` is writable storage for one pointer. The callee copies everything it keeps.
    let code = unsafe {
        ferrous_update_ffi::ferrous_update_check_for_json(
            current.as_ptr(),
            channel.as_ptr(),
            manifest.as_ptr(),
            signature.as_ptr(),
            key.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            kind.as_ptr(),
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
        "update_available" => {
            if order != Ordering::Greater || !verdict.newer {
                return Err(disagreement());
            }
            // A downloadable release must carry the asset the verifier selected; without it
            // there is nothing to install, so refuse rather than offer a dead button.
            let Some(asset) = verdict.asset.clone() else {
                return Err(
                    "the update verifier reported an update but selected no asset for this build"
                        .to_string(),
                );
            };
            Ok(Some(Release {
                version: verdict.version.clone(),
                url: verdict.notes_url.clone(),
                channel: verdict.channel.clone(),
                mandatory: verdict.mandatory,
                asset: Some(asset),
            }))
        }
        "no_asset_for_this_build" => {
            if order != Ordering::Greater || !verdict.newer {
                return Err(disagreement());
            }
            // Newer, but nothing downloadable for this build: the notes page is all there is.
            Ok(Some(Release {
                version: verdict.version.clone(),
                url: verdict.notes_url.clone(),
                channel: verdict.channel.clone(),
                mandatory: verdict.mandatory,
                asset: None,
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

/// One step of an in-app install, for the progress dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallEvent {
    /// Bytes downloaded so far out of the asset's expected size, and what is happening.
    Progress {
        downloaded: u64,
        total: u64,
        phase: &'static str,
    },
    /// Finished: `Ok` means a helper installs it as soon as this process exits; `Err` is why not.
    Done(Result<String, String>),
}

/// Starts downloading and installing `release` on a helper thread. The caller polls the returned
/// receiver once per frame; the thread wakes the UI on every event. Only a release carrying a
/// verified asset can be installed.
pub fn start_install(
    release: Release,
    ctx: eframe::egui::Context,
) -> std::sync::mpsc::Receiver<InstallEvent> {
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("update install".into())
        .spawn(move || {
            let outcome = install(&release, &tx);
            let _ = tx.send(InstallEvent::Done(outcome));
            ctx.request_repaint();
        });
    rx
}

fn report(tx: &std::sync::mpsc::Sender<InstallEvent>, event: InstallEvent) {
    let _ = tx.send(event);
}

/// Guards on a verified manifest's asset before anything is downloaded: an https URL, a
/// non-zero size and a 64-character hash. The manifest is signed, but a bad entry must still
/// never reach the network or the installer.
fn validate_asset(asset: &Asset) -> Result<(), String> {
    if !is_https_url(&asset.url) {
        return Err(
            "the signed manifest's asset URL is not an https:// URL, so it was not downloaded"
                .to_string(),
        );
    }
    if asset.size == 0 || asset.sha256.len() != 64 {
        return Err(
            "the signed manifest's asset has no usable size or hash, so it was not downloaded"
                .to_string(),
        );
    }
    Ok(())
}

fn install(
    release: &Release,
    tx: &std::sync::mpsc::Sender<InstallEvent>,
) -> Result<String, String> {
    let Some(asset) = &release.asset else {
        return Err(format!(
            "Ferrous Studio {} has no downloadable asset for this build, so it cannot be \
             installed from here. Open the release page instead.",
            release.version
        ));
    };
    validate_asset(asset)?;
    let folder = TempDir::create()
        .map_err(|e| format!("could not create a temporary folder for the update download: {e}"))?;
    let file = folder.0.join(if asset.kind == "portable" {
        "FerrousStudio-portable.zip"
    } else {
        "FerrousStudio-Setup.exe"
    });
    download_asset(asset, &file, tx)?;
    report(
        tx,
        InstallEvent::Progress {
            downloaded: asset.size,
            total: asset.size,
            phase: "Verifying",
        },
    );
    verify_asset(&file, asset)?;
    match asset.kind.as_str() {
        "installer" => install_installer(folder, &file, asset, tx),
        "portable" => install_portable(&file, asset, tx),
        other => Err(format!(
            "the signed manifest's asset kind \"{other}\" is not installer or portable, so it was not installed"
        )),
    }
}

/// Streams the asset to `file`, reporting progress as whole percentages change. Aborts if the
/// server sends more than the manifest's expected size.
fn download_asset(
    asset: &Asset,
    file: &Path,
    tx: &std::sync::mpsc::Sender<InstallEvent>,
) -> Result<(), String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(true)
        .build()
        .into();
    let response = agent
        .get(&asset.url)
        .header(
            "User-Agent",
            concat!("FerrousStudio/", env!("CARGO_PKG_VERSION")),
        )
        .config()
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_per_read(Some(Duration::from_secs(120)))
        .build()
        .call()
        .map_err(|e| describe_network_error(&e, "update download", &asset.url))?;
    let mut reader = response.into_body().into_reader();
    let mut out = std::fs::File::create(file)
        .map_err(|e| format!("could not create the update download file: {e}"))?;
    let mut buf = [0u8; 256 * 1024];
    let mut downloaded: u64 = 0;
    let mut last_percent: Option<u64> = None;
    loop {
        let n = std::io::Read::read(&mut reader, &mut buf)
            .map_err(|e| format!("the update download from {} stopped: {e}", asset.url))?;
        if n == 0 {
            break;
        }
        downloaded = downloaded.saturating_add(n as u64);
        if downloaded > asset.size {
            return Err(format!(
                "the update download from {} sent more than the signed manifest's {} bytes, so it was discarded",
                asset.url, asset.size
            ));
        }
        out.write_all(&buf[..n])
            .map_err(|e| format!("could not write the update download: {e}"))?;
        let percent = downloaded.saturating_mul(100) / asset.size.max(1);
        if last_percent != Some(percent) {
            last_percent = Some(percent);
            report(
                tx,
                InstallEvent::Progress {
                    downloaded,
                    total: asset.size,
                    phase: "Downloading",
                },
            );
        }
    }
    out.flush()
        .map_err(|e| format!("could not finish the update download: {e}"))?;
    if downloaded != asset.size {
        return Err(format!(
            "the update download stopped at {downloaded} of {} bytes, so it was discarded",
            asset.size
        ));
    }
    Ok(())
}

/// Verifies a downloaded asset with the verifier's streaming hash check. Only `ok: true` may
/// proceed; the error text is the verifier's own.
fn verify_asset(file: &Path, asset: &Asset) -> Result<(), String> {
    let to_string = |e: VerifierFailure| match e {
        VerifierFailure::Fatal(reason) => reason,
        VerifierFailure::BadSignature(reason) => reason,
    };
    let path = c_string(
        path_str(file, "the downloaded update path").map_err(to_string)?,
        "the download path",
    )
    .map_err(to_string)?;
    let hash = c_string(&asset.sha256, "the expected asset hash").map_err(to_string)?;
    let mut out: *mut c_char = std::ptr::null_mut();
    // SAFETY: both arguments are live NUL-terminated CStrings; `out` is writable storage.
    let code = unsafe {
        ferrous_update_ffi::ferrous_update_verify_asset_json(
            path.as_ptr(),
            hash.as_ptr(),
            asset.size,
            &mut out,
        )
    };
    if code != ferrous_update_ffi::FERROUS_UPDATE_OK {
        return Err(last_verifier_error().unwrap_or_else(|| {
            format!("the downloaded update failed verification (error {code})")
        }));
    }
    if !out.is_null() {
        // SAFETY: `out` came from this library and has not been freed.
        unsafe { ferrous_update_ffi::ferrous_update_string_free(out) };
    }
    Ok(())
}

/// Inno Setup switches for a silent install: no prompts, no restart, and close whatever else still
/// uses the files. The `[Run]` launch entry is `skipifsilent`, so the helper opens the new version.
const INSTALLER_SILENT_ARGS: [&str; 4] = [
    "/VERYSILENT",
    "/SUPPRESSMSGBOXES",
    "/NORESTART",
    "/CLOSEAPPLICATIONS",
];

/// Hands the verified installer to a helper that waits for this process to exit. The installer
/// needs administrator rights, which a plain child process cannot be given ("requires elevation"),
/// and it cannot replace a program that is running and waiting for it.
fn install_installer(
    folder: TempDir,
    file: &Path,
    asset: &Asset,
    tx: &std::sync::mpsc::Sender<InstallEvent>,
) -> Result<String, String> {
    report(
        tx,
        InstallEvent::Progress {
            downloaded: asset.size,
            total: asset.size,
            phase: "Getting ready to install",
        },
    );
    verify_asset(file, asset)?;
    let current = std::env::current_exe()
        .map_err(|e| format!("could not find this copy of Ferrous Studio: {e}"))?;
    let script = installer_script(&InstallerScript {
        pid: std::process::id(),
        setup: file,
        sha256: &asset.sha256,
        folder: &folder.0,
        installed: &installed_exe_path(&current),
        current: &current,
        log: &helper_log(),
    });
    start_helper(&script)?;
    // The helper removes the folder once the installer is done with it.
    folder.keep();
    Ok(ready_message(asset))
}

fn ready_message(asset: &Asset) -> String {
    format!(
        "Ferrous Studio {} is ready to install.",
        asset_version(asset)
    )
}

/// Where a helper writes why an update did not go through: by then there is no window to say it in.
fn helper_log() -> PathBuf {
    ferrous_core::paths::config_dir().join("update.log")
}

/// Runs `script` in a PowerShell that outlives this process, with no console window.
fn start_helper(script: &str) -> Result<(), String> {
    let mut command = std::process::Command::new("powershell");
    command
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            script,
        ])
        // PowerShell 7's, if Ferrous was started from it, hides Windows PowerShell's own modules.
        .env_remove("PSModulePath")
        // Not this copy's own folder, which the update replaces.
        .current_dir(std::env::temp_dir());
    crate::job::spawn_outlives_us(&mut command)
        .map(|_| ())
        .map_err(|e| format!("could not start the update helper: {e}"))
}

/// The exe the installer will have written: this copy's own path when it was installed, else the
/// default `Program Files\Ferrous Studio` location, which may not exist yet.
fn installed_exe_path(current: &Path) -> PathBuf {
    if let Some(own) = own_exe_if_installed(current) {
        return own;
    }
    let root = std::env::var_os("ProgramW6432")
        .or_else(|| std::env::var_os("ProgramFiles"))
        .map_or_else(|| PathBuf::from(r"C:\Program Files"), PathBuf::from);
    root.join("Ferrous Studio").join("Ferrous Studio.exe")
}

/// `exe` itself, when it sits beside Inno's `unins000.exe` (an installed copy).
fn own_exe_if_installed(exe: &Path) -> Option<PathBuf> {
    exe.parent()
        .is_some_and(|dir| dir.join("unins000.exe").is_file())
        .then(|| exe.to_path_buf())
}

fn asset_version(asset: &Asset) -> String {
    // The asset URL carries the version (FerrousStudio-<version>-...); fall back to a generic
    // summary rather than guessing a version from the file name.
    let name = asset.url.rsplit('/').next().unwrap_or("Ferrous Studio");
    name.trim_start_matches("FerrousStudio-")
        .trim_end_matches("-Setup.exe")
        .trim_end_matches("-portable-win64.zip")
        .to_string()
}

fn install_portable(
    file: &Path,
    asset: &Asset,
    tx: &std::sync::mpsc::Sender<InstallEvent>,
) -> Result<String, String> {
    report(
        tx,
        InstallEvent::Progress {
            downloaded: asset.size,
            total: asset.size,
            phase: "Extracting",
        },
    );
    verify_asset(file, asset)?;
    let staging = unique_temp_dir("ferrous-update-staging")
        .map_err(|e| format!("could not create a temporary folder for the portable update: {e}"))?;
    extract_portable(file, &staging)?;
    let dest = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .ok_or_else(|| "could not find this copy's folder to update".to_string())?;
    let exe = dest.join("Ferrous Studio.exe");
    let pid = std::process::id();
    // The running exe cannot be overwritten, so a detached helper waits for this process to
    // exit, swaps the files, relaunches, and removes the staging folder.
    let script = portable_swap_script(pid, &staging, &dest, &exe, &helper_log());
    start_helper(&script)?;
    Ok(ready_message(asset))
}

fn unique_temp_dir(prefix: &str) -> std::io::Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let path = std::env::temp_dir().join(format!(
        "{prefix}-{}-{stamp}-{}",
        std::process::id(),
        NEXT.fetch_add(1, AtomicOrdering::Relaxed)
    ));
    std::fs::create_dir(&path)?;
    Ok(path)
}

/// Extracts the portable zip into `staging`, refusing entries that escape the folder.
fn extract_portable(zip_path: &Path, staging: &Path) -> Result<(), String> {
    let file = std::fs::File::open(zip_path)
        .map_err(|e| format!("could not open the downloaded portable zip: {e}"))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| format!("the downloaded portable zip could not be read: {e}"))?;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("the portable zip could not be read: {e}"))?;
        let Some(name) = entry.enclosed_name() else {
            return Err("the portable zip contains a path outside the update folder, so it was not extracted".to_string());
        };
        let target = staging.join(name);
        if entry.is_dir() {
            std::fs::create_dir_all(&target)
                .map_err(|e| format!("could not create an update folder: {e}"))?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("could not create an update folder: {e}"))?;
        }
        let mut out = std::fs::File::create(&target)
            .map_err(|e| format!("could not write an extracted update file: {e}"))?;
        std::io::copy(&mut entry, &mut out)
            .map_err(|e| format!("could not extract the portable update: {e}"))?;
    }
    Ok(())
}

/// A path as a PowerShell string: single-quoted, with embedded quotes doubled.
fn ps_quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "''"))
}

/// The start of both helpers: stop at the first error, and wait for `pid` to exit.
fn ps_wait(pid: u32) -> String {
    format!(
        "$ErrorActionPreference = 'Stop'; \
         while (Get-Process -Id {pid} -ErrorAction SilentlyContinue) {{ Start-Sleep -Milliseconds 200 }}; "
    )
}

/// The `catch` of both helpers: say why in `log`, and go on to open the old version again.
fn ps_log_failure(log: &Path) -> String {
    format!(
        "catch {{ Add-Content -LiteralPath {} -Value \
         ((Get-Date -Format s) + ' The update did not install: ' + $_) -ErrorAction SilentlyContinue }}; ",
        ps_quote(log)
    )
}

/// PowerShell that waits for `pid` to exit, copies what is in `staging` over `dest`, opens `exe`,
/// and removes the staging folder. A child (FFmpeg, a browser) may hold a file for a moment longer
/// than the app, so the copy is tried for a few seconds.
fn portable_swap_script(pid: u32, staging: &Path, dest: &Path, exe: &Path, log: &Path) -> String {
    format!(
        "{wait}\
         try {{ for ($n = 1; ; $n++) {{ \
         try {{ Get-ChildItem -LiteralPath {staging} -Force | Copy-Item -Destination {dest} -Recurse -Force; break }} \
         catch {{ if ($n -ge 20) {{ throw }}; Start-Sleep -Milliseconds 500 }} }} }} \
         {log}\
         Start-Process -FilePath {exe}; \
         Remove-Item -LiteralPath {staging} -Recurse -Force -ErrorAction SilentlyContinue",
        wait = ps_wait(pid),
        log = ps_log_failure(log),
        staging = ps_quote(staging),
        dest = ps_quote(dest),
        exe = ps_quote(exe),
    )
}

struct InstallerScript<'a> {
    pid: u32,
    setup: &'a Path,
    sha256: &'a str,
    folder: &'a Path,
    installed: &'a Path,
    current: &'a Path,
    log: &'a Path,
}

/// PowerShell that waits for `pid` to exit, checks the installer's hash once more, runs it, opens
/// the installed version (or this copy again when nothing was installed), and removes the download.
/// The hash comes from .NET: `Get-FileHash` lives in a module that Windows PowerShell cannot always
/// load (not when it was started from PowerShell 7, whose module path it then inherits).
/// `Start-Process` goes through the Windows shell, which is what asks for administrator rights.
fn installer_script(s: &InstallerScript) -> String {
    let args = INSTALLER_SILENT_ARGS.map(|a| format!("'{a}'")).join(",");
    format!(
        "{wait}\
         try {{ $file = [IO.File]::OpenRead({setup}); \
         try {{ $hash = [BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash($file)) -replace '-', '' }} \
         finally {{ $file.Dispose() }}; \
         if ($hash -ne '{sha256}') {{ throw 'the download changed after it was checked' }}; \
         $p = Start-Process -FilePath {setup} -ArgumentList {args} -Wait -PassThru; \
         if ($p.ExitCode -ne 0) {{ throw ('the installer ended with code ' + $p.ExitCode) }} }} \
         {log}\
         if (Test-Path -LiteralPath {installed}) {{ Start-Process -FilePath {installed} }} \
         else {{ Start-Process -FilePath {current} }}; \
         Remove-Item -LiteralPath {folder} -Recurse -Force -ErrorAction SilentlyContinue",
        wait = ps_wait(s.pid),
        log = ps_log_failure(s.log),
        setup = ps_quote(s.setup),
        sha256 = s.sha256,
        installed = ps_quote(s.installed),
        current = ps_quote(s.current),
        folder = ps_quote(s.folder),
    )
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

    /// Leaves the folder for somebody else to remove.
    fn keep(self) {
        std::mem::forget(self);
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
                 {manifest_sha256}); {} on the {} channel is available{}.{}",
                release.version,
                release.channel,
                if release.mandatory { " (required)" } else { "" },
                if release.asset.is_some() {
                    " The user can install it from the toast."
                } else {
                    " No asset for this build; only the notes page is offered."
                }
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

    /// One asset entry for a manifest fixture, for this host unless `os`/`arch` say otherwise.
    fn asset_json(kind: &str, os: &str, arch: &str) -> serde_json::Value {
        serde_json::json!({
            "os": os,
            "arch": arch,
            "kind": kind,
            "url": format!("https://example.invalid/FerrousStudio-1.2.0-{kind}.bin"),
            "size": 123456u64,
            "sha256": "0".repeat(64),
        })
    }

    /// A valid `ferrous.update/1` manifest with the given assets, as the bytes that get signed.
    fn manifest_with_assets(
        version: &str,
        channel: &str,
        assets: Vec<serde_json::Value>,
    ) -> String {
        serde_json::json!({
            "schema": "ferrous.update/1",
            "version": version,
            "channel": channel,
            "published_at": "2026-12-03T18:30:00Z",
            "notes_url": "https://example.invalid/notes",
            "min_supported": "1.0.0",
            "assets": assets,
        })
        .to_string()
    }

    /// A valid `ferrous.update/1` manifest for this host, installer only, as the bytes that
    /// get signed.
    fn release_manifest(version: &str, channel: &str) -> String {
        manifest_with_assets(
            version,
            channel,
            vec![asset_json(
                "installer",
                std::env::consts::OS,
                std::env::consts::ARCH,
            )],
        )
    }

    /// Checks a signed fixture through `check_downloaded_kind` and returns the release it
    /// reports (panicking on refusal).
    fn checked_release(manifest: &str, kind: Option<&str>) -> Release {
        let (key, key_hex) = test_key(7);
        let signature = sign(&key, manifest.as_bytes());
        let checked = check_downloaded_kind(
            "1.1.6",
            "stable",
            &[(key_hex.as_str(), "test")],
            manifest.as_bytes(),
            signature.as_bytes(),
            kind,
        );
        checked
            .result
            .expect("a signed fixture verifies")
            .expect("a newer fixture is a release")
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

    #[test]
    fn the_preferred_kind_wins_when_both_assets_exist() {
        let manifest = manifest_with_assets(
            "1.2.0",
            "stable",
            vec![
                asset_json("installer", std::env::consts::OS, std::env::consts::ARCH),
                asset_json("portable", std::env::consts::OS, std::env::consts::ARCH),
            ],
        );
        let release = checked_release(&manifest, Some("portable"));
        let asset = release.asset.expect("portable asset selected");
        assert_eq!(asset.kind, "portable");
        assert!(asset.url.contains("-portable."));
    }

    #[test]
    fn an_installer_preference_falls_back_to_portable() {
        let manifest = manifest_with_assets(
            "1.2.0",
            "stable",
            vec![asset_json(
                "portable",
                std::env::consts::OS,
                std::env::consts::ARCH,
            )],
        );
        let release = checked_release(&manifest, Some("installer"));
        let asset = release.asset.expect("fallback selects the portable asset");
        assert_eq!(asset.kind, "portable");
    }

    #[test]
    fn a_portable_preference_falls_back_to_installer() {
        let manifest = manifest_with_assets(
            "1.2.0",
            "stable",
            vec![asset_json(
                "installer",
                std::env::consts::OS,
                std::env::consts::ARCH,
            )],
        );
        let release = checked_release(&manifest, Some("portable"));
        let asset = release.asset.expect("fallback selects the installer asset");
        assert_eq!(asset.kind, "installer");
    }

    #[test]
    fn no_kind_prefers_the_installer() {
        let manifest = manifest_with_assets(
            "1.2.0",
            "stable",
            vec![
                asset_json("portable", std::env::consts::OS, std::env::consts::ARCH),
                asset_json("installer", std::env::consts::OS, std::env::consts::ARCH),
            ],
        );
        let release = checked_release(&manifest, None);
        let asset = release.asset.expect("an asset is selected");
        assert_eq!(asset.kind, "installer");
    }

    #[test]
    fn no_asset_for_this_build_when_no_kind_matches() {
        // Only a Linux asset: neither the preferred kind nor the fallback can match.
        let manifest = manifest_with_assets(
            "1.2.0",
            "stable",
            vec![asset_json("installer", "linux", "x86_64")],
        );
        let release = checked_release(&manifest, Some("portable"));
        assert_eq!(release.asset, None);
        assert_eq!(release.version, "1.2.0");
    }

    #[test]
    fn asset_version_parses_installer_and_portable_urls() {
        let asset = |url: &str| Asset {
            os: "windows".into(),
            arch: "x86_64".into(),
            kind: "installer".into(),
            url: url.into(),
            size: 1,
            sha256: "0".repeat(64),
        };
        assert_eq!(
            asset_version(&asset(
                "https://github.com/KelboLive/FerrousStudio/releases/download/v1.3.1/FerrousStudio-1.3.1-Setup.exe"
            )),
            "1.3.1"
        );
        assert_eq!(
            asset_version(&asset(
                "https://example.invalid/FerrousStudio-1.3.1-portable-win64.zip"
            )),
            "1.3.1"
        );
        assert_eq!(
            asset_version(&asset(
                "https://example.invalid/FerrousStudio-1.2.0-beta.2-Setup.exe"
            )),
            "1.2.0-beta.2"
        );
        // A bare file name (no directory) still parses.
        assert_eq!(
            asset_version(&asset("FerrousStudio-2.0.0-Setup.exe")),
            "2.0.0"
        );
    }

    #[test]
    fn is_https_url_accepts_only_plain_https() {
        assert!(is_https_url("https://example.invalid/update.json"));
        assert!(is_https_url("HTTPS://example.invalid/update.json"));
        assert!(!is_https_url("http://example.invalid/update.json"));
        assert!(!is_https_url("https://"));
        assert!(!is_https_url("https://example.invalid/a b"));
        assert!(!is_https_url("https://example.invalid/a\tb"));
        assert!(!is_https_url("https:/example.invalid"));
        assert!(!is_https_url(""));
    }

    #[test]
    fn validate_asset_rejects_unusable_assets_before_download() {
        let base = Asset {
            os: "windows".into(),
            arch: "x86_64".into(),
            kind: "installer".into(),
            url: "https://example.invalid/FerrousStudio-1.2.0-Setup.exe".into(),
            size: 123,
            sha256: "0".repeat(64),
        };
        assert!(validate_asset(&base).is_ok());
        let mut bad = base.clone();
        bad.url = "http://example.invalid/setup.exe".into();
        assert!(validate_asset(&bad).unwrap_err().contains("not an https"));
        bad = base.clone();
        bad.size = 0;
        assert!(validate_asset(&bad).unwrap_err().contains("no usable size"));
        bad = base.clone();
        bad.sha256 = "abc".into();
        assert!(validate_asset(&bad).unwrap_err().contains("no usable size"));
    }

    #[test]
    fn installer_silent_args_are_the_inno_setup_set() {
        assert_eq!(
            INSTALLER_SILENT_ARGS,
            [
                "/VERYSILENT",
                "/SUPPRESSMSGBOXES",
                "/NORESTART",
                "/CLOSEAPPLICATIONS"
            ]
        );
    }

    #[test]
    fn kind_for_exe_detects_installer_by_unins000() {
        let dir = unique_temp_dir("ferrous-update-test").expect("temp dir");
        let exe = dir.join("Ferrous Studio.exe");
        assert_eq!(kind_for_exe(&exe), Some("portable"));
        std::fs::write(dir.join("unins000.exe"), b"").expect("uninstaller marker");
        assert_eq!(kind_for_exe(&exe), Some("installer"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_installed_copy_is_opened_again_from_its_own_folder() {
        let dir = unique_temp_dir("ferrous-update-test").expect("temp dir");
        let exe = dir.join("Ferrous Studio.exe");
        assert_eq!(own_exe_if_installed(&exe), None);
        assert!(installed_exe_path(&exe).ends_with("Ferrous Studio/Ferrous Studio.exe"));
        std::fs::write(dir.join("unins000.exe"), b"").expect("uninstaller marker");
        assert_eq!(installed_exe_path(&exe), exe);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Runs a helper script the way the app does, to its end. `false` where there is no PowerShell
    /// (Linux without `pwsh`); Windows always has one.
    fn run_helper(script: &str) -> bool {
        let shell = if cfg!(windows) { "powershell" } else { "pwsh" };
        let out = std::process::Command::new(shell)
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .output();
        match out {
            Ok(out) => {
                println!(
                    "{}{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
                true
            }
            Err(_) if !cfg!(windows) => false,
            Err(e) => panic!("PowerShell did not start: {e}"),
        }
    }

    /// A small program that writes its arguments to `marker` and ends with `code`.
    fn program(path: &Path, marker: &Path, code: i32) {
        let text = if cfg!(windows) {
            format!(
                "@echo off\r\necho ran %*> \"{}\"\r\nexit /b {code}\r\n",
                marker.display()
            )
        } else {
            format!(
                "#!/bin/sh\necho \"ran $@\" > \"{}\"\nexit {code}\n",
                marker.display()
            )
        };
        std::fs::write(path, text).expect("program");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("mode");
        }
    }

    /// The last step starts the program without waiting for it, so its marker may take a moment.
    fn appears(path: &Path) -> bool {
        (0..100).any(|_| {
            let there = std::fs::metadata(path).is_ok_and(|m| m.len() > 0);
            if !there {
                std::thread::sleep(Duration::from_millis(100));
            }
            there
        })
    }

    const PROGRAM: &str = if cfg!(windows) { "app.cmd" } else { "app" };
    /// No process has this id, so the helpers do not wait.
    const NOBODY: u32 = i32::MAX as u32;

    /// The real script in a real PowerShell: the copy used to fail on every path, and the old
    /// version came back as if nothing had happened.
    #[test]
    fn the_portable_helper_replaces_the_files_and_opens_the_new_version() {
        let dir = unique_temp_dir("ferrous-update-o'test").expect("temp dir");
        let (staging, dest) = (dir.join("new files"), dir.join("Ferrous Studio"));
        let (marker, log) = (dir.join("opened.txt"), dir.join("update.log"));
        std::fs::create_dir_all(staging.join("assets")).expect("staging");
        std::fs::create_dir_all(dest.join("assets")).expect("dest");
        std::fs::write(dest.join(PROGRAM), b"old").expect("old program");
        std::fs::write(dest.join("assets/font"), b"old").expect("old asset");
        std::fs::write(dest.join("mine.txt"), b"mine").expect("the user's file");
        program(&staging.join(PROGRAM), &marker, 0);
        std::fs::write(staging.join("assets/font"), b"new").expect("new asset");

        let script = portable_swap_script(NOBODY, &staging, &dest, &dest.join(PROGRAM), &log);
        if run_helper(&script) {
            assert!(!log.exists(), "{:?}", std::fs::read_to_string(&log));
            assert_eq!(std::fs::read(dest.join("assets/font")).unwrap(), b"new");
            assert_eq!(std::fs::read(dest.join("mine.txt")).unwrap(), b"mine");
            assert!(appears(&marker), "the new version was opened");
            assert!(!staging.exists(), "the staging folder is removed");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_installer_helper_installs_silently_and_opens_the_new_version() {
        let dir = unique_temp_dir("ferrous-update-test").expect("temp dir");
        let run = |case: &str, sha: Option<&str>, code: i32| {
            let at = dir.join(case);
            let folder = at.join("down load");
            std::fs::create_dir_all(&folder).expect("folder");
            let setup = folder.join(if cfg!(windows) { "setup.cmd" } else { "setup" });
            let (installed, opened) = (at.join("installed.txt"), at.join("opened.txt"));
            let (app, log) = (at.join(PROGRAM), at.join("update.log"));
            program(&setup, &installed, code);
            program(&app, &opened, 0);
            use sha2::Digest as _;
            let hash: String = sha2::Sha256::digest(std::fs::read(&setup).unwrap())
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            let script = installer_script(&InstallerScript {
                pid: NOBODY,
                setup: &setup,
                sha256: sha.unwrap_or(&hash),
                folder: &folder,
                installed: &at.join("not there"),
                current: &app,
                log: &log,
            });
            run_helper(&script).then(|| {
                assert!(appears(&opened), "{case}: a version is opened either way");
                assert!(!folder.exists(), "{case}: the download is removed");
                (
                    std::fs::read_to_string(&installed).unwrap_or_default(),
                    std::fs::read_to_string(&log).unwrap_or_default(),
                )
            })
        };
        if let Some((ran, log)) = run("good", None, 0) {
            for arg in INSTALLER_SILENT_ARGS {
                assert!(ran.contains(arg), "installer: {ran:?}, log: {log:?}");
            }
            assert_eq!(log, "");
            let (ran, log) = run("refused", None, 5).unwrap();
            assert!(
                !ran.is_empty() && log.contains("code 5"),
                "installer: {ran:?}, log: {log:?}"
            );
            let (ran, log) = run("changed", Some(&"0".repeat(64)), 0).unwrap();
            assert!(ran.is_empty(), "a changed download never runs: {ran}");
            assert!(log.contains("changed after it was checked"), "{log}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_helpers_wait_for_this_process_and_quote_paths() {
        let script = portable_swap_script(
            4242,
            Path::new(r"C:\Users\O'Brien\staging"),
            Path::new(r"C:\Games\Ferrous Studio"),
            Path::new(r"C:\Games\Ferrous Studio\Ferrous Studio.exe"),
            Path::new(r"C:\update.log"),
        );
        let wait = script.find("Get-Process -Id 4242").expect("wait for pid");
        assert!(wait < script.find("Copy-Item").expect("copy step"));
        assert!(script.contains(r"'C:\Users\O''Brien\staging'"));
    }

    fn write_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write as _;
        let mut bytes = Vec::new();
        {
            let mut writer = zip::ZipWriter::new(std::io::Cursor::new(&mut bytes));
            let options = zip::write::SimpleFileOptions::default();
            for (name, content) in entries {
                writer.start_file(*name, options).expect("zip entry");
                writer.write_all(content).expect("zip content");
            }
            writer.finish().expect("finish zip");
        }
        bytes
    }

    #[test]
    fn extract_portable_writes_flat_files_and_subfolders() {
        let dir = unique_temp_dir("ferrous-update-test").expect("temp dir");
        let zip_path = dir.join("portable.zip");
        std::fs::write(
            &zip_path,
            write_zip(&[
                ("Ferrous Studio.exe", b"exe"),
                ("assets/fonts/font.ttf", b"font"),
            ]),
        )
        .expect("zip file");
        let staging = dir.join("staging");
        std::fs::create_dir(&staging).expect("staging");
        extract_portable(&zip_path, &staging).expect("extract");
        assert_eq!(
            std::fs::read(staging.join("Ferrous Studio.exe")).expect("exe extracted"),
            b"exe"
        );
        assert_eq!(
            std::fs::read(staging.join("assets/fonts/font.ttf")).expect("font extracted"),
            b"font"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn extract_portable_refuses_entries_that_escape_the_folder() {
        let dir = unique_temp_dir("ferrous-update-test").expect("temp dir");
        let zip_path = dir.join("portable.zip");
        std::fs::write(&zip_path, write_zip(&[("../evil.txt", b"evil")])).expect("zip file");
        let staging = dir.join("staging");
        std::fs::create_dir(&staging).expect("staging");
        let err = extract_portable(&zip_path, &staging).expect_err("traversal refused");
        assert!(err.contains("outside the update folder"), "{err}");
        assert!(!dir.join("evil.txt").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn unique_temp_dirs_are_distinct() {
        let first = unique_temp_dir("ferrous-update-test").expect("first");
        let second = unique_temp_dir("ferrous-update-test").expect("second");
        assert_ne!(first, second);
        assert!(first.is_dir() && second.is_dir());
        std::fs::remove_dir_all(&first).ok();
        std::fs::remove_dir_all(&second).ok();
    }
}
