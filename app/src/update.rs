//! Update check: asks GitHub for the latest release once a launch and reports it.
//!
//! The check runs on a helper thread so the window never waits on the network, and its result is
//! shown as an ordinary toast (the same message style as recording and encoding notices). The check
//! is off if the user turns it off in Settings → General, but Help → Check for updates always runs
//! it on demand.

use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

/// GitHub's API: the latest published, non-prerelease release.
const LATEST_URL: &str = "https://api.github.com/repos/KelboLive/FerrousStudio/releases/latest";
/// Where to send people if the API response has no page of its own.
const RELEASES_URL: &str = "https://github.com/KelboLive/FerrousStudio/releases/latest";

/// The running version, from `Cargo.toml` (see the workspace version).
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// A published release newer than the running build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// The tag without its `v`, e.g. `1.0.2`.
    pub version: String,
    /// The release page to open.
    pub url: String,
}

/// The result of one check; `manual` says whether the user asked for it (so an up-to-date or failed
/// check can be acknowledged instead of staying silent).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// `Ok(Some(release))` when something newer exists, `Ok(None)` when this build is current.
    pub result: Result<Option<Release>, String>,
    pub manual: bool,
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
                let _ = tx.send(Outcome {
                    result: fetch(),
                    manual,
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

/// `Ok(Some(release))` if GitHub has a newer release, `Ok(None)` if this is the latest.
fn fetch() -> Result<Option<Release>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .into();
    let mut response = agent
        .get(LATEST_URL)
        .header("Accept", "application/vnd.github+json")
        .header(
            "User-Agent",
            concat!("FerrousStudio/", env!("CARGO_PKG_VERSION")),
        )
        .call()
        .map_err(|e| e.to_string())?;
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|e| e.to_string())?;
    let release = parse_latest(&body).ok_or("GitHub's answer could not be read")?;
    let latest =
        parse_version(&release.version).ok_or("the release has an unexpected version number")?;
    let current = parse_version(CURRENT).ok_or("this build's version number could not be read")?;
    Ok((latest > current).then_some(release))
}

/// Reads the fields we need from GitHub's `releases/latest` JSON. Drafts and prereleases are
/// ignored (the endpoint normally excludes them, but the check must not advertise one anyway).
fn parse_latest(json: &str) -> Option<Release> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let flag = |name: &str| {
        value
            .get(name)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    };
    if flag("draft") || flag("prerelease") {
        return None;
    }
    let tag = value.get("tag_name")?.as_str()?;
    let version = tag.trim_start_matches(['v', 'V']);
    parse_version(version)?;
    let url = value
        .get("html_url")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(RELEASES_URL);
    Some(Release {
        version: version.to_string(),
        url: url.to_string(),
    })
}

/// A plain `major.minor.patch`, compared numerically (1.10 after 1.9).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Version {
    major: u32,
    minor: u32,
    patch: u32,
}

fn parse_version(text: &str) -> Option<Version> {
    let text = text.trim().trim_start_matches(['v', 'V']);
    let mut parts = text.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(Version {
        major,
        minor,
        patch,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_numerically() {
        assert!(parse_version("1.10.0") > parse_version("1.9.9"));
        assert!(parse_version("v2.0") > parse_version("1.99.99"));
        assert_eq!(parse_version("v1.0.1"), parse_version("1.0.1"));
        assert_eq!(parse_version("1.0.1-beta"), None);
    }

    #[test]
    fn a_newer_release_is_found() {
        let json = r#"{"tag_name":"v99.0.0","html_url":"https://example.test/tag","draft":false,"prerelease":false}"#;
        let release = parse_latest(json).expect("release");
        assert_eq!(release.version, "99.0.0");
        assert_eq!(release.url, "https://example.test/tag");
    }

    #[test]
    fn drafts_and_prereleases_are_ignored() {
        let draft = r#"{"tag_name":"v99.0.0","html_url":"https://example.test","draft":true}"#;
        let pre = r#"{"tag_name":"v99.0.0","html_url":"https://example.test","prerelease":true}"#;
        assert!(parse_latest(draft).is_none());
        assert!(parse_latest(pre).is_none());
        assert!(parse_latest("not json").is_none());
    }
}
