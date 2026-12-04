//! Keeping secrets out of free text (log tails, notes, the GPU string, version strings).
//!
//! Redaction of the settings document is by field name (`ferrous_config_ffi::redact`). A key can
//! also leak through a place with no field name, so two more layers apply to text:
//!
//! 1. every value found under a secret-named field of the settings (or app state) is removed from
//!    the text wherever it appears, and
//! 2. stream URLs (`rtmp://`, `rtmps://`, `srt://`) lose their user info, their query and every
//!    path segment after the first (an RTMP stream key is the second segment).
//!
//! Secrets shorter than [`MIN_SECRET_LEN`] characters are not searched for: a 4-digit PIN would
//! otherwise delete every "1234" in a log, and nothing short is a stream key.

use ferrous_config_ffi::redact::is_secret_name;
use serde_json::Value;

pub(crate) const MIN_SECRET_LEN: usize = 6;
pub(crate) const MASK: &str = "<redacted>";

/// All scalar values under secret-named fields, longest first, without duplicates.
pub(crate) fn collect_secrets(doc: &Value, into: &mut Vec<String>) {
    fn scalars(v: &Value, into: &mut Vec<String>) {
        match v {
            Value::String(s) => into.push(s.clone()),
            Value::Number(n) => into.push(n.to_string()),
            Value::Array(a) => a.iter().for_each(|x| scalars(x, into)),
            Value::Object(o) => o.values().for_each(|x| scalars(x, into)),
            _ => {}
        }
    }
    fn walk(v: &Value, into: &mut Vec<String>) {
        match v {
            Value::Object(o) => {
                for (k, child) in o {
                    if is_secret_name(k) {
                        scalars(child, into);
                    } else {
                        walk(child, into);
                    }
                }
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, into)),
            _ => {}
        }
    }
    walk(doc, into);
    into.retain(|s| s.chars().count() >= MIN_SECRET_LEN);
    into.sort_by_key(|s| std::cmp::Reverse(s.len()));
    into.dedup();
}

/// Removes every secret and every stream-URL credential from `text`. Returns the clean text and
/// how many things were replaced.
pub(crate) fn scrub_text(text: &str, secrets: &[String]) -> (String, usize) {
    // URLs first: the mask contains '<', which would otherwise end a URL token early.
    let (mut out, mut count) = scrub_urls(text);
    for s in secrets {
        let n = out.matches(s.as_str()).count();
        if n > 0 {
            out = out.replace(s.as_str(), MASK);
            count += n;
        }
    }
    (out, count)
}

/// True when any secret still appears in `bytes`.
pub(crate) fn contains_secret(bytes: &[u8], secrets: &[String]) -> bool {
    secrets.iter().any(|s| {
        let needle = s.as_bytes();
        !needle.is_empty() && bytes.windows(needle.len()).any(|w| w == needle)
    })
}

fn is_token_end(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '"' | '\'' | '<' | '>' | ')' | ']' | '}' | ',' | ';' | '`'
        )
}

fn scrub_urls(text: &str) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut count = 0;
    let mut rest = text;
    'outer: while !rest.is_empty() {
        // Earliest scheme in what is left.
        let mut best: Option<(usize, &str)> = None;
        for scheme in ["rtmps://", "rtmp://", "srt://"] {
            if let Some(i) = find_ci(rest, scheme) {
                // "rtmps://" must win over "rtmp://" at the same place; "rtmp://" cannot match there.
                if best.is_none_or(|(b, _)| i < b) {
                    best = Some((i, scheme));
                }
            }
        }
        let Some((at, scheme)) = best else {
            out.push_str(rest);
            break 'outer;
        };
        let body_start = at + scheme.len();
        out.push_str(&rest[..body_start]);
        let tail = &rest[body_start..];
        let end = tail.find(is_token_end).unwrap_or(tail.len());
        let token = &tail[..end];
        let clean = clean_url_body(token, scheme != "srt://");
        if clean != token {
            count += 1;
        }
        out.push_str(&clean);
        rest = &tail[end..];
    }
    (out, count)
}

fn find_ci(hay: &str, needle: &str) -> Option<usize> {
    let h = hay.as_bytes();
    let n = needle.as_bytes();
    if n.len() > h.len() {
        return None;
    }
    (0..=h.len() - n.len()).find(|&i| h[i..i + n.len()].eq_ignore_ascii_case(n))
}

/// `body` is everything after `scheme://`.
fn clean_url_body(body: &str, keep_first_segment_only: bool) -> String {
    let no_query = body.split(['?', '#']).next().unwrap_or(body);
    let (authority, path) = match no_query.find('/') {
        Some(i) => (&no_query[..i], &no_query[i..]),
        None => (no_query, ""),
    };
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let mut out = host.to_string();
    if keep_first_segment_only {
        let mut segs = path.split('/').filter(|s| !s.is_empty());
        if let Some(first) = segs.next() {
            out.push('/');
            out.push_str(first);
            if segs.next().is_some() {
                out.push('/');
                out.push_str(MASK);
            }
        }
    } else {
        out.push_str(path);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn secret_values_come_from_secret_named_fields_only() {
        let doc = json!({
            "stream": {"server": "rtmp://live.example/app", "key": "live_abc_123456", "keyframe_secs": 2},
            "obs": {"password": "hunter2hunter2", "pin": 1234, "extra": {"token": ["tok_aaaaaaaa"]}},
            "name": "My Scene"
        });
        let mut s = Vec::new();
        collect_secrets(&doc, &mut s);
        assert!(s.contains(&"live_abc_123456".to_string()));
        assert!(s.contains(&"hunter2hunter2".to_string()));
        assert!(s.contains(&"tok_aaaaaaaa".to_string()));
        assert!(!s.iter().any(|x| x == "1234" || x == "My Scene" || x == "2"));
    }

    #[test]
    fn text_is_scrubbed_of_values_and_url_credentials() {
        let secrets = vec!["live_abc_123456".to_string()];
        let (t, n) = scrub_text(
            "start live_abc_123456 ok\nconnect rtmp://live.example/app/live_zzz_999 done\nrtmps://u:p@h.example:443/app/KEYKEY?x=1)\nsrt://h:9000?passphrase=abcdefghijk end\nrtmp://h.example/app plain",
            &secrets,
        );
        assert!(
            !t.contains("live_abc_123456") && !t.contains("live_zzz_999") && !t.contains("KEYKEY")
        );
        assert!(!t.contains("u:p@") && !t.contains("passphrase") && !t.contains("x=1"));
        assert!(t.contains("rtmp://live.example/app/<redacted>"));
        assert!(t.contains("rtmps://h.example:443/app/<redacted>)"));
        assert!(t.contains("rtmp://h.example/app plain"), "{t}");
        assert_eq!(n, 4);
        assert!(contains_secret(b"xx live_abc_123456 yy", &secrets));
        assert!(!contains_secret(t.as_bytes(), &secrets));
    }
}
