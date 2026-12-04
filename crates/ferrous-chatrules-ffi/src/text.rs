//! Text primitives for the filters: simple case folding, linear-time substring search, the bounded
//! URL extractor, the caps and emote counters, the repeat hash and masking.
//!
//! Everything works on `Vec<char>` (Unicode scalar values) so a match found in the folded text has
//! the same index in the original, and every loop is linear in the text length.

/// What a masked span is replaced with: always three asterisks, whatever was matched, so the
/// replacement does not reveal how long the word was.
pub const MASK: &str = "***";

/// Simple, length-preserving case folding: the lowercase of the scalar when it is a single scalar,
/// otherwise the scalar itself (`İ` stays `İ`, `ß` stays `ß`). Index-for-index, so a span found in
/// folded text is the same span in the original.
pub fn fold_char(c: char) -> char {
    let mut it = c.to_lowercase();
    match (it.next(), it.next()) {
        (Some(a), None) => a,
        _ => c,
    }
}

pub fn fold(s: &str) -> Vec<char> {
    s.chars().map(fold_char).collect()
}

pub fn fold_string(s: &str) -> String {
    s.chars().map(fold_char).collect()
}

/// A character that is part of a "word" for whole-word matching: any Unicode letter or digit, or `_`.
pub fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// All start indices where `needle` occurs in `hay` (overlapping matches included), Knuth-Morris-
/// Pratt: O(hay + needle) with no worst case.
pub fn find_all(hay: &[char], needle: &[char]) -> Vec<usize> {
    let m = needle.len();
    let mut out = Vec::new();
    if m == 0 || hay.len() < m {
        return out;
    }
    let mut fail = vec![0usize; m];
    let mut k = 0;
    for i in 1..m {
        while k > 0 && needle[i] != needle[k] {
            k = fail[k - 1];
        }
        if needle[i] == needle[k] {
            k += 1;
        }
        fail[i] = k;
    }
    k = 0;
    for (i, &c) in hay.iter().enumerate() {
        while k > 0 && c != needle[k] {
            k = fail[k - 1];
        }
        if c == needle[k] {
            k += 1;
        }
        if k == m {
            out.push(i + 1 - m);
            k = fail[k - 1];
        }
    }
    out
}

/// Sorts and merges overlapping or touching `[start, end)` spans.
pub fn merge_spans(mut spans: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    spans.sort_unstable();
    let mut out: Vec<(usize, usize)> = Vec::with_capacity(spans.len());
    for (s, e) in spans {
        match out.last_mut() {
            Some(last) if s <= last.1 => last.1 = last.1.max(e),
            _ => out.push((s, e)),
        }
    }
    out
}

/// Replaces each (merged) span with [`MASK`] and keeps the rest of the text.
pub fn mask_spans(chars: &[char], spans: Vec<(usize, usize)>) -> String {
    let spans = merge_spans(spans);
    let mut out = String::with_capacity(chars.len() + 8);
    let mut at = 0;
    for (s, e) in spans {
        out.extend(&chars[at..s]);
        out.push_str(MASK);
        at = e;
    }
    out.extend(&chars[at..]);
    out
}

// ---- caps and emotes ---------------------------------------------------------------------------

/// `(uppercase, cased)`: how many scalars are uppercase letters and how many are letters that have
/// a case at all. Scripts without case (CJK, Arabic, digits, emoji) count in neither.
pub fn caps_counts(chars: &[char]) -> (u32, u32) {
    let mut upper = 0u32;
    let mut cased = 0u32;
    for &c in chars {
        if c.is_uppercase() {
            upper += 1;
            cased += 1;
        } else if c.is_lowercase() {
            cased += 1;
        }
    }
    (upper, cased)
}

/// An emoji scalar, by range: Mahjong, cards, enclosed, symbols and pictographs, emoticons,
/// transport, supplemental symbols (U+1F000..=U+1FAFF) without the skin-tone modifiers
/// (U+1F3FB..=U+1F3FF), Miscellaneous Symbols and Dingbats (U+2600..=U+27BF), a few stand-alones
/// (U+203C, U+2049, U+2122, U+2139, U+231A..=U+231B, U+23E9..=U+23F3, U+23F8..=U+23FA, U+2B1B,
/// U+2B1C, U+2B50, U+2B55). Joiners (U+200D), variation selectors (U+FE0F) and keycap marks
/// (U+20E3) are not emoji by themselves and are not counted.
pub fn is_emoji_scalar(c: char) -> bool {
    let u = c as u32;
    matches!(u,
        0x1F000..=0x1F3FA
        | 0x1F400..=0x1FAFF
        | 0x2600..=0x27BF
        | 0x203C | 0x2049 | 0x2122 | 0x2139
        | 0x231A..=0x231B
        | 0x23E9..=0x23F3
        | 0x23F8..=0x23FA
        | 0x2B1B | 0x2B1C | 0x2B50 | 0x2B55)
}

/// Emotes in a message: every emoji scalar, plus every TikTok-style bracket code `[name]` (1 to 24
/// letters, digits, `_` or `-` between the brackets) counted once. Counted by Unicode scalar value,
/// not by grapheme: a family emoji joined with U+200D counts its three people.
pub fn emote_count(chars: &[char]) -> u32 {
    let mut n = 0u32;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '[' {
            let mut j = i + 1;
            while j < chars.len()
                && j - i - 1 <= 24
                && (chars[j].is_alphanumeric() || chars[j] == '_' || chars[j] == '-')
            {
                j += 1;
            }
            if j < chars.len() && chars[j] == ']' && j > i + 1 && j - i - 1 <= 24 {
                n = n.saturating_add(1);
                i = j + 1;
                continue;
            }
        }
        if is_emoji_scalar(c) {
            n = n.saturating_add(1);
        }
        i += 1;
    }
    n
}

// ---- repeat ------------------------------------------------------------------------------------

/// The text a repeat is judged on: case-folded, whitespace runs collapsed to one space, trimmed.
pub fn repeat_key(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            pending_space = !out.is_empty();
        } else {
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            out.push(fold_char(c));
        }
    }
    out
}

/// FNV-1a, 64 bit, as 16 hex digits. Fixed algorithm: the same text hashes the same in every
/// process, so persisted state stays comparable.
pub fn fnv_hex(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

// ---- links -------------------------------------------------------------------------------------

/// One URL-like token found in a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// `[start, end)` in scalar values of the original text.
    pub start: usize,
    pub end: usize,
    /// The lowercased host: no scheme, user info, port, path or trailing dot.
    pub host: String,
}

/// Top-level domains recognised for a bare `name.tld` with no scheme and no `www.` prefix. A
/// deliberately short list of TLDs that chat spam really uses and ordinary words rarely are: the
/// bare-name rule is a heuristic, a scheme or `www.` is always a link, and an `xn--` (punycode) TLD
/// or a dotted IPv4 address counts too.
pub const BARE_TLDS: &[&str] = &[
    "com", "net", "org", "edu", "gov", "io", "tv", "gg", "me", "co", "uk", "us", "ca", "de", "fr",
    "es", "nl", "ru", "jp", "cn", "br", "au", "ly", "to", "ws", "cc", "xyz", "info", "biz", "app",
    "dev", "live", "shop", "site", "online", "club", "link", "top", "store", "tech", "cloud",
    "page", "pro", "fm", "gl", "gd", "sh", "vc", "fun", "lol", "wtf", "ink", "art",
];

const SCHEMES: &[&str] = &["https", "http", "ftps", "ftp", "wss", "ws"];

/// A separator ends a token: whitespace and the delimiters people wrap links in.
fn is_separator(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            ',' | ';' | '|' | '"' | '\'' | '`' | '<' | '>' | '(' | ')' | '{' | '}'
        )
}

/// Characters that carry no visible width: ignored inside a token so `evil\u{200b}.com` is `evil.com`.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{2060}' | '\u{feff}' | '\u{00ad}'
    )
}

/// Ideographic and fullwidth full stops read as a dot.
fn normalise_dot(c: char) -> char {
    match c {
        '\u{3002}' | '\u{ff0e}' | '\u{ff61}' => '.',
        other => other,
    }
}

/// Finds the URL-like tokens in `chars`.
///
/// The extractor is a single left-to-right pass: split into tokens at whitespace and the
/// delimiters `, ; | " ' ` < > ( ) { }`; inside a token ignore zero-width characters, read
/// ideographic full stops as `.`, lowercase, and strip trailing `. : ! ? * ~`. Then a token is a
/// link when
///
/// * it contains `://` and the scheme before it ends in `http`, `https`, `ftp`, `ftps`, `ws` or
///   `wss` (so `lookhttps://x.com` counts: chat clients auto-link it); the host is the authority
///   after the last `@`, without port; or
/// * it starts with `www.`; or
/// * it is a bare `host/path` whose host has two or more labels of letters, digits and `-`, no
///   `@` (an e-mail address is not a link), and a last label in [`BARE_TLDS`], starting with
///   `xn--`, or a dotted IPv4 address.
///
/// No regular expression is involved, nothing backtracks, and the work is linear in the text.
pub fn find_links(chars: &[char]) -> Vec<Link> {
    let mut out = Vec::new();
    let n = chars.len();
    let mut i = 0;
    while i < n {
        if is_separator(chars[i]) {
            i += 1;
            continue;
        }
        let ts = i;
        while i < n && !is_separator(chars[i]) {
            i += 1;
        }
        // The analysed token: visible, dot-normalised, lowercase; `map[k]` is its original index.
        let mut a: Vec<char> = Vec::with_capacity(i - ts);
        let mut map: Vec<usize> = Vec::with_capacity(i - ts);
        for (off, &c) in chars[ts..i].iter().enumerate() {
            if is_invisible(c) {
                continue;
            }
            a.push(fold_char(normalise_dot(c)));
            map.push(ts + off);
        }
        // Unbalanced square brackets are wrapping, not part of the link: `[evil.com]` is `evil.com`,
        // while the brackets of an IPv6 literal (`http://[::1]/x`) are balanced and stay.
        loop {
            let open = a.iter().filter(|&&c| c == '[').count();
            let close = a.iter().filter(|&&c| c == ']').count();
            if open > close && a.first() == Some(&'[') {
                a.remove(0);
                map.remove(0);
            } else if (close > open && a.last() == Some(&']'))
                || matches!(a.last(), Some('.' | ':' | '!' | '?' | '*' | '~'))
            {
                a.pop();
                map.pop();
            } else {
                break;
            }
        }
        if a.is_empty() {
            continue;
        }
        if let Some(host) = token_host(&a) {
            out.push(Link {
                start: map[0],
                end: map[map.len() - 1] + 1,
                host,
            });
        }
    }
    out
}

fn find_str(hay: &[char], needle: &str) -> Option<usize> {
    let nd: Vec<char> = needle.chars().collect();
    find_all(hay, &nd).first().copied()
}

/// The host if this (already normalised, lowercase) token is a link.
fn token_host(a: &[char]) -> Option<String> {
    let host_end = |s: &[char]| {
        s.iter()
            .position(|c| matches!(c, '/' | '?' | '#' | '\\'))
            .unwrap_or(s.len())
    };
    if let Some(pos) = find_str(a, "://") {
        let scheme: String = a[..pos].iter().collect();
        if !SCHEMES.iter().any(|s| scheme.ends_with(s)) {
            return None;
        }
        let rest = &a[pos + 3..];
        return clean_host(&rest[..host_end(rest)], true);
    }
    if a.len() > 4 && a[..4] == ['w', 'w', 'w', '.'] {
        return clean_host(&a[..host_end(a)], true);
    }
    let auth = &a[..host_end(a)];
    if auth.contains(&'@') {
        return None;
    }
    let host = clean_host(auth, false)?;
    let tld = host.rsplit('.').next().unwrap_or("");
    let ipv4 = {
        let parts: Vec<&str> = host.split('.').collect();
        parts.len() == 4
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.len() <= 3 && p.bytes().all(|b| b.is_ascii_digit()))
    };
    if ipv4 || tld.starts_with("xn--") || BARE_TLDS.contains(&tld) {
        Some(host)
    } else {
        None
    }
}

/// Strips user info and port from an authority and checks the host's shape. `lenient` (a scheme or
/// `www.` was present) accepts any non-empty host; otherwise it must have two or more well-formed
/// labels.
fn clean_host(authority: &[char], lenient: bool) -> Option<String> {
    let mut s: &[char] = authority;
    if let Some(at) = s.iter().rposition(|&c| c == '@') {
        s = &s[at + 1..];
    }
    // `[v6]:port` keeps the brackets; `host:port` drops the port.
    let host: Vec<char> = if s.first() == Some(&'[') {
        match s.iter().position(|&c| c == ']') {
            Some(end) => s[..=end].to_vec(),
            None => s.to_vec(),
        }
    } else {
        match s.iter().position(|&c| c == ':') {
            Some(colon) => s[..colon].to_vec(),
            None => s.to_vec(),
        }
    };
    let mut host: String = host.into_iter().collect();
    while host.ends_with('.') {
        host.pop();
    }
    if host.is_empty() || host.chars().count() > 253 {
        // An absurdly long host is still a link; keep a bounded copy for allow-list matching.
        return if host.is_empty() {
            None
        } else {
            Some(host.chars().take(253).collect())
        };
    }
    if lenient {
        return Some(host);
    }
    let labels: Vec<&str> = host.split('.').collect();
    let ok = labels.len() >= 2
        && labels.iter().all(|l| {
            !l.is_empty()
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.chars().all(|c| c.is_alphanumeric() || c == '-')
        });
    ok.then_some(host)
}

/// Normalises an allow-list entry: lowercase, no leading `*.` or `.`, no trailing `.`.
pub fn normalise_allow(entry: &str) -> String {
    let mut s = fold_string(entry.trim());
    while let Some(rest) = s.strip_prefix("*.").or_else(|| s.strip_prefix('.')) {
        s = rest.to_string();
    }
    while s.ends_with('.') {
        s.pop();
    }
    s
}

/// `host` equals an allowed domain or is a subdomain of one (`clips.twitch.tv` of `twitch.tv`;
/// `evil.twitch.tv.evil.com` and `nottwitch.tv` are not).
pub fn host_allowed(host: &str, allow: &[String]) -> bool {
    allow.iter().any(|a| {
        host == a
            || (host.len() > a.len() + 1
                && host.ends_with(a.as_str())
                && host.as_bytes()[host.len() - a.len() - 1] == b'.')
    })
}
