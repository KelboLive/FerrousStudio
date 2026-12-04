//! Server/key validation. Pure string checks: no DNS, no sockets. Messages never contain the key.

use serde_json::{json, Value};

use crate::catalog::{find, Protocol, Service, SERVICES};
use crate::url::{self, UrlError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Issue {
    pub path: &'static str,
    pub code: &'static str,
    pub message: String,
}

impl Issue {
    fn new(path: &'static str, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            path,
            code,
            message: message.into(),
        }
    }
    pub(crate) fn to_json(&self) -> Value {
        json!({ "path": self.path, "code": self.code, "message": self.message })
    }
}

#[derive(Default, Debug)]
pub(crate) struct Report {
    pub errors: Vec<Issue>,
    pub warnings: Vec<Issue>,
}

impl Report {
    pub(crate) fn to_json(&self) -> Value {
        json!({
            "ok": self.errors.is_empty(),
            "errors": self.errors.iter().map(Issue::to_json).collect::<Vec<_>>(),
            "warnings": self.warnings.iter().map(Issue::to_json).collect::<Vec<_>>(),
        })
    }
}

/// `@name` as pasted from a TikTok profile: a handle, not a key.
fn looks_like_username(key: &str) -> bool {
    key.strip_prefix('@').is_some_and(|n| {
        (2..=32).contains(&n.len())
            && n.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
    })
}

/// Text that is plausibly a stream key (used to tell "key pasted into the server" from "typo").
fn looks_like_key_token(s: &str) -> bool {
    if s.contains("://") || s.contains('/') {
        return false;
    }
    if s.starts_with("live_") || s.starts_with("FB-") || s.starts_with("sk_") {
        return true;
    }
    if youtube_shape(s) {
        return true;
    }
    !s.contains('.')
        && !s.contains(':')
        && s.len() >= 16
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn youtube_shape(s: &str) -> bool {
    let groups: Vec<&str> = s.split('-').collect();
    groups.len() >= 4
        && groups
            .iter()
            .all(|g| g.len() == 4 && g.chars().all(|c| c.is_ascii_alphanumeric()))
}

fn host_matches(host: &str, suffixes: &[&str]) -> bool {
    suffixes
        .iter()
        .any(|s| host == *s || host.ends_with(&format!(".{s}")))
}

fn key_shape_ok(svc: &Service, key: &str) -> bool {
    match svc.id {
        "twitch" => key.starts_with("live_"),
        "youtube" => youtube_shape(key),
        "kick" => key.starts_with("sk_"),
        "facebook" => key.starts_with("FB-"),
        _ => true,
    }
}

/// Validates a server/key pair for `service_id`. An empty `server` means "the catalog default" and
/// is an error only for services that have none (Kick, Custom).
pub(crate) fn validate(service_id: &str, server: &str, key: &str) -> Report {
    let mut r = Report::default();
    let Some(svc) = find(service_id) else {
        r.errors.push(Issue::new(
            "service",
            "unknown_service",
            format!(
                "unknown service; the catalog has: {}",
                SERVICES.iter().map(|s| s.id).collect::<Vec<_>>().join(", ")
            ),
        ));
        return r;
    };

    if svc.protocol == Protocol::Managed {
        r.errors.push(Issue::new(
            "service",
            "managed_service",
            "TikTok LIVE is a managed hand-off: the server and key are issued per session by the TikTok service. Use the TikTok dock; do not enter them here.",
        ));
        if !key.is_empty() {
            let code = if looks_like_username(key.trim()) {
                "key_is_username"
            } else {
                "tiktok_manual_key"
            };
            r.errors.push(Issue::new(
                "key",
                code,
                if code == "key_is_username" {
                    "That is a TikTok username, not a stream key, and TikTok keys are never typed in: use the TikTok dock."
                } else {
                    "Do not enter a TikTok key by hand: it changes every LIVE session. Use the TikTok dock."
                },
            ));
        }
        return r;
    }

    let server_protocol = check_server(svc, server, &mut r);
    check_key(svc, key, server_protocol, &mut r);
    r
}

/// Returns the protocol of the server that was checked (or the service's own when it is empty).
fn check_server(svc: &Service, server: &str, r: &mut Report) -> Protocol {
    let mut proto = svc.protocol;
    if server.is_empty() {
        if svc.default_server.is_empty() {
            r.errors.push(Issue::new(
                "server",
                "server_required",
                format!(
                    "{} has no default ingest: paste the server URL your account shows.",
                    svc.label
                ),
            ));
        }
        return proto;
    }
    if server != server.trim() || server.chars().any(char::is_control) {
        r.errors.push(Issue::new(
            "server",
            "server_whitespace",
            "The server has spaces or line breaks around or inside it; paste just the URL.",
        ));
        return proto;
    }

    let u = match url::parse(server) {
        Ok(u) => u,
        Err(UrlError::NoScheme) => {
            if looks_like_key_token(server) {
                r.errors.push(Issue::new(
                    "server",
                    "key_in_server",
                    "That looks like a stream key, not a server. The server starts with rtmps:// (or rtmp://, srt://); put the key in the key field.",
                ));
            } else {
                r.errors.push(Issue::new(
                    "server",
                    "server_no_scheme",
                    "The server needs a scheme, for example rtmps://host/app.",
                ));
            }
            return proto;
        }
        Err(e) => {
            let (code, msg) = match e {
                UrlError::BadScheme => ("server_scheme", "The scheme before :// is not valid."),
                UrlError::EmptyHost => ("server_host", "The server has no host name."),
                UrlError::BadHost => (
                    "server_host",
                    "The host name has characters a host cannot have.",
                ),
                UrlError::BadPort => ("server_port", "The port must be a number from 1 to 65535."),
                UrlError::Userinfo => (
                    "server_credentials",
                    "Remove user:password@ from the server; put the key in the key field.",
                ),
                UrlError::NoScheme => unreachable!(),
            };
            r.errors.push(Issue::new("server", code, msg));
            return proto;
        }
    };

    // Scheme.
    let is_custom = svc.id == "custom";
    proto = match u.scheme.as_str() {
        "rtmp" => Protocol::Rtmp,
        "rtmps" => Protocol::Rtmps,
        "srt" if is_custom => Protocol::Srt,
        "https" | "http" if is_custom => Protocol::Whip,
        other => {
            r.errors.push(Issue::new(
                "server",
                "server_scheme",
                if is_custom {
                    format!(
                        "Unsupported scheme {other}://; use rtmp, rtmps, srt or a WHIP https URL."
                    )
                } else {
                    format!("{} takes rtmps:// or rtmp://, not {other}://.", svc.label)
                },
            ));
            return svc.protocol;
        }
    };
    if u.scheme == "http" {
        r.warnings.push(Issue::new(
            "server",
            "whip_insecure",
            "A WHIP endpoint over plain http:// sends the stream unencrypted; prefer https://.",
        ));
    }
    if proto == Protocol::Rtmp {
        if svc.rtmps_required {
            r.errors.push(Issue::new(
                "server",
                "rtmps_required",
                format!(
                    "{} only accepts RTMPS: use rtmps:// instead of rtmp://.",
                    svc.label
                ),
            ));
        } else if !is_custom {
            r.warnings.push(Issue::new(
                "server",
                "rtmps_recommended",
                format!(
                    "{} supports RTMPS; rtmps:// keeps the key off the wire in clear.",
                    svc.label
                ),
            ));
        }
    }

    // Port.
    match (proto, u.port) {
        (Protocol::Srt, None) => r.errors.push(Issue::new(
            "server",
            "srt_port_missing",
            "An srt:// server needs a port, for example srt://host:9000.",
        )),
        (Protocol::Rtmps, Some(1935)) => r.warnings.push(Issue::new(
            "server",
            "port_unusual",
            "RTMPS normally uses port 443; 1935 is the plain RTMP port.",
        )),
        (Protocol::Rtmp, Some(443)) => r.warnings.push(Issue::new(
            "server",
            "port_unusual",
            "Port 443 is normally RTMPS; with rtmp:// the usual port is 1935.",
        )),
        _ => {}
    }

    // Path: an ingest is `host/app`; more than one segment usually means the key is in it.
    let segments: Vec<&str> = u.path.split('/').filter(|s| !s.is_empty()).collect();
    if !is_custom && matches!(proto, Protocol::Rtmp | Protocol::Rtmps) && segments.len() > 1 {
        r.errors.push(Issue::new(
            "server",
            "server_contains_key",
            "The server has more than the application path (for example /app); it looks like the stream key was pasted in with it. Keep only the part up to /app and put the key in the key field.",
        ));
    }

    // Query / fragment.
    if matches!(u.query, Some("")) || matches!(u.fragment, Some("")) {
        r.errors.push(Issue::new(
            "server",
            "server_trailing_mark",
            "The server ends in a stray ? or #; remove it.",
        ));
    } else if u.fragment.is_some() {
        r.errors.push(Issue::new(
            "server",
            "server_fragment",
            "Remove the #fragment from the server.",
        ));
    } else if u.query.is_some() && proto != Protocol::Srt && proto != Protocol::Whip {
        r.warnings.push(Issue::new(
            "server",
            "server_query",
            "The server has a ?query part. Some services use one (for example a backup flag); check it is intended and not part of a key.",
        ));
    }

    // Host vs the catalog.
    if !svc.host_suffixes.is_empty() && !host_matches(&u.host, svc.host_suffixes) {
        let other = SERVICES
            .iter()
            .find(|o| o.id != svc.id && host_matches(&u.host, o.host_suffixes));
        match other {
            Some(o) => r.errors.push(Issue::new(
                "server",
                "host_wrong_service",
                format!("{} is a {} host, not a {} one.", u.host, o.label, svc.label),
            )),
            None => r.warnings.push(Issue::new(
                "server",
                "host_not_in_catalog",
                format!(
                    "{} is not a known {} ingest host. That is fine for a relay or self-hosted server; check it if it is not.",
                    u.host, svc.label
                ),
            )),
        }
    }
    proto
}

fn check_key(svc: &Service, key: &str, proto: Protocol, r: &mut Report) {
    // A key may be empty only for custom srt/WHIP endpoints.
    let may_be_empty = svc.id == "custom" && matches!(proto, Protocol::Srt | Protocol::Whip);
    if key.is_empty() {
        if !may_be_empty {
            r.errors
                .push(Issue::new("key", "key_empty", "The stream key is empty."));
        }
        return;
    }

    if key.contains('\r') || key.contains('\n') {
        r.errors.push(Issue::new(
            "key",
            "key_has_newline",
            "The key contains a line break (usually from copying a whole line). Paste only the key.",
        ));
    }
    if key
        .chars()
        .any(|c| c.is_control() && c != '\r' && c != '\n')
    {
        r.errors.push(Issue::new(
            "key",
            "key_control_char",
            "The key contains an invisible control character.",
        ));
    }
    if key.chars().any(|c| c == ' ' || c == '\t' || c == '\u{a0}') {
        let edge = key.starts_with(char::is_whitespace) || key.ends_with(char::is_whitespace);
        r.errors.push(Issue::new(
            "key",
            if edge { "key_edge_space" } else { "key_has_space" },
            if edge {
                "The key has a space at the start or end (a copy and paste slip). Remove it."
            } else {
                "The key has a space inside it; stream keys have none. Check you copied all of it and only it."
            },
        ));
    }

    if key.contains("://")
        || (key.contains('/') && key.split('/').next().is_some_and(|h| h.contains('.')))
    {
        r.errors.push(Issue::new(
            "key",
            "key_is_url",
            "That is a full ingest URL, not a key. Put the part up to /app in the server field, and only the text after the last / in the key field.",
        ));
    } else if looks_like_username(key.trim()) {
        r.errors.push(Issue::new(
            "key",
            "key_is_username",
            "That is a username (@name), not a stream key. Copy the key from the service's dashboard.",
        ));
    }

    if key.ends_with('?') || key.ends_with('&') || key.contains('#') {
        r.errors.push(Issue::new(
            "key",
            "key_trailing_mark",
            "The key ends in a stray ?, & or contains a #; that is part of a pasted URL, not of the key.",
        ));
    } else if key.contains('?') {
        if svc.id == "twitch" && key.contains("bandwidthtest=true") {
            r.warnings.push(Issue::new(
                "key",
                "twitch_bandwidthtest",
                "?bandwidthtest=true makes Twitch treat this as a bandwidth test: viewers will not see the stream.",
            ));
        } else if svc.id != "facebook" {
            r.warnings.push(Issue::new(
                "key",
                "key_has_query",
                "The key has a ?query part. Only Facebook keys normally do; check it was copied correctly.",
            ));
        }
    }

    if !key.is_ascii() && svc.id != "custom" {
        r.errors.push(Issue::new(
            "key",
            "key_not_ascii",
            "The key has characters outside plain ASCII; stream keys never do.",
        ));
    }

    let len = key.chars().count();
    if len > svc.key_max_len {
        r.errors.push(Issue::new(
            "key",
            "key_too_long",
            format!(
                "The key is {len} characters; {} keys are at most {}.",
                svc.label, svc.key_max_len
            ),
        ));
    } else if len < svc.key_min_len {
        r.errors.push(Issue::new(
            "key",
            "key_too_short",
            format!(
                "The key is only {len} characters; {} keys are at least {}.",
                svc.label, svc.key_min_len
            ),
        ));
    }

    if r.errors.iter().all(|e| e.path != "key") && !key_shape_ok(svc, key) {
        r.warnings.push(Issue::new(
            "key",
            "key_format_unexpected",
            format!(
                "{} keys usually look like {}.",
                svc.label, svc.key_looks_like
            ),
        ));
    }
}
