//! Redaction for diagnostics zips and bug reports.
//!
//! A value is a secret when its field is marked `secret` in the schema (at any depth, including
//! list items) or when its key *name* says so (`key`, `pin`, `password`, `token`, `secret`,
//! `passphrase`, or any name ending in `_key`, `_pin`, `_password`, `_token`, `_secret`,
//! `_passphrase`). `keys` (a hotkey's key combination) and `keyframe_interval_secs` are not
//! secrets. Server URLs additionally lose any `user:password@` and query string.

use serde_json::Value;

pub(crate) const REDACTED: &str = "<redacted>";

pub fn is_secret_name(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    matches!(
        k.as_str(),
        "key" | "pin" | "password" | "token" | "secret" | "passphrase"
    ) || [
        "_key",
        "_pin",
        "_password",
        "_token",
        "_secret",
        "_passphrase",
    ]
    .iter()
    .any(|suffix| k.ends_with(suffix))
}

/// `rtmp://user:pass@host/app?token=x` becomes `rtmp://<redacted>@host/app?<redacted>`.
/// Returns `None` when there was nothing to remove.
pub fn redact_url(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let (authority_and_path, query) = match rest.split_once('?') {
        Some((a, q)) => (a, Some(q)),
        None => (rest, None),
    };
    let authority_end = authority_and_path
        .find('/')
        .unwrap_or(authority_and_path.len());
    let (authority, path) = authority_and_path.split_at(authority_end);
    let userinfo = authority.rsplit_once('@').map(|(u, _)| u);
    if userinfo.is_none() && query.is_none() {
        return None;
    }
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let mut out = format!("{scheme}://");
    if userinfo.is_some() {
        out.push_str(REDACTED);
        out.push('@');
    }
    out.push_str(host);
    out.push_str(path);
    if query.is_some() {
        out.push('?');
        out.push_str(REDACTED);
    }
    Some(out)
}

/// Redacts `value` in place and returns the paths that were changed (`stream.key`,
/// `destinations[0].key`, ...). Empty strings and `null` are left alone: nothing is hidden there.
pub fn redact(value: &mut Value) -> Vec<String> {
    let mut out = Vec::new();
    walk(value, "", &mut out);
    out
}

fn walk(v: &mut Value, path: &str, out: &mut Vec<String>) {
    match v {
        Value::Object(map) => {
            for (k, child) in map.iter_mut() {
                let p = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                if is_secret_name(k) {
                    let hide = match child {
                        Value::Null => false,
                        Value::String(s) => !s.is_empty(),
                        _ => true,
                    };
                    if hide {
                        *child = Value::String(REDACTED.into());
                        out.push(p);
                    }
                } else if k == "server" {
                    if let Some(clean) = child.as_str().and_then(redact_url) {
                        *child = Value::String(clean);
                        out.push(p);
                    }
                } else {
                    walk(child, &p, out);
                }
            }
        }
        Value::Array(items) => {
            for (i, child) in items.iter_mut().enumerate() {
                walk(child, &format!("{path}[{i}]"), out);
            }
        }
        _ => {}
    }
}

/// Empties every secret (used before a preset is stored: presets never hold keys). Returns how
/// many values were cleared.
pub fn clear_secrets(value: &mut Value) -> usize {
    let mut n = 0;
    if let Value::Object(map) = value {
        for (k, child) in map.iter_mut() {
            if is_secret_name(k) {
                if !matches!(child, Value::Null) && *child != Value::String(String::new()) {
                    *child = Value::String(String::new());
                    n += 1;
                }
            } else {
                n += clear_secrets(child);
            }
        }
    } else if let Value::Array(items) = value {
        for child in items {
            n += clear_secrets(child);
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn names_that_are_secrets_and_names_that_are_not() {
        for k in [
            "key",
            "KEY",
            "pin",
            "password",
            "api_key",
            "session_token",
            "client_secret",
        ] {
            assert!(is_secret_name(k), "{k}");
        }
        for k in [
            "keys",
            "keyframe_interval_secs",
            "keyboard",
            "monkey",
            "name",
            "pinned",
            "port",
        ] {
            assert!(!is_secret_name(k), "{k}");
        }
    }

    #[test]
    fn urls_lose_userinfo_and_query_only() {
        assert_eq!(
            redact_url("rtmp://user:pw@host:1935/app?token=abc").unwrap(),
            "rtmp://<redacted>@host:1935/app?<redacted>"
        );
        assert_eq!(
            redact_url("rtmp://host/app?x=1").unwrap(),
            "rtmp://host/app?<redacted>"
        );
        assert_eq!(redact_url("rtmp://live.twitch.tv/app"), None);
        assert_eq!(redact_url("not a url"), None);
        // An @ in the path is not userinfo.
        assert_eq!(redact_url("rtmp://host/a@b"), None);
    }

    #[test]
    fn nested_and_listed_secrets_are_found() {
        let mut v = json!({
            "stream": {"key": "live_123", "keyframe_interval_secs": 2},
            "destinations": [{"key": "k1", "name": "a"}, {"key": "", "name": "b"}],
            "links": [{"pin": "1234"}],
            "remote": {"password": "pw"},
            "hotkeys": [{"keys": "Ctrl+R"}]
        });
        let hit = redact(&mut v);
        let mut hit = hit;
        hit.sort();
        assert_eq!(
            hit,
            [
                "destinations[0].key",
                "links[0].pin",
                "remote.password",
                "stream.key"
            ]
        );
        assert_eq!(v["stream"]["key"], REDACTED);
        assert_eq!(v["destinations"][1]["key"], "");
        assert_eq!(v["hotkeys"][0]["keys"], "Ctrl+R");
        assert_eq!(v["stream"]["keyframe_interval_secs"], 2);
    }
}
