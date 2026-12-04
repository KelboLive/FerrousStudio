//! A small, allocation-light URL splitter for ingest servers. Hand-rolled on purpose: it never
//! resolves a name or opens a socket, and it only has to answer "is this a sane `scheme://host[:port]`
//! with an optional path?".

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum UrlError {
    /// No `scheme://` prefix.
    NoScheme,
    /// The scheme has characters a scheme cannot have.
    BadScheme,
    EmptyHost,
    BadHost,
    /// Port present but not 1..=65535.
    BadPort,
    /// `user:password@` in the authority.
    Userinfo,
}

#[derive(Debug)]
pub(crate) struct Url<'a> {
    /// Lower-cased.
    pub scheme: String,
    /// Lower-cased; IPv6 literals keep their brackets.
    pub host: String,
    pub port: Option<u16>,
    /// Without the leading `/`; may be empty.
    pub path: &'a str,
    /// Text after `?` (up to any `#`); `Some("")` is a bare trailing `?`.
    pub query: Option<&'a str>,
    /// Text after `#`; `Some("")` is a bare trailing `#`.
    pub fragment: Option<&'a str>,
}

pub(crate) fn parse(text: &str) -> Result<Url<'_>, UrlError> {
    let (scheme, rest) = text.split_once("://").ok_or(UrlError::NoScheme)?;
    let mut sc = scheme.chars();
    let scheme_ok = sc.next().is_some_and(|c| c.is_ascii_alphabetic())
        && sc.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    if !scheme_ok {
        return Err(UrlError::BadScheme);
    }
    let (rest, fragment) = match rest.split_once('#') {
        Some((r, f)) => (r, Some(f)),
        None => (rest, None),
    };
    let (rest, query) = match rest.split_once('?') {
        Some((r, q)) => (r, Some(q)),
        None => (rest, None),
    };
    let (authority, path) = match rest.split_once('/') {
        Some((a, p)) => (a, p),
        None => (rest, ""),
    };
    if authority.contains('@') {
        return Err(UrlError::Userinfo);
    }
    let (host, port_text) = if let Some(stripped) = authority.strip_prefix('[') {
        // IPv6 literal.
        let (inner, after) = stripped.split_once(']').ok_or(UrlError::BadHost)?;
        if inner.is_empty()
            || !inner
                .chars()
                .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
        {
            return Err(UrlError::BadHost);
        }
        let port = match after {
            "" => None,
            a => Some(a.strip_prefix(':').ok_or(UrlError::BadHost)?),
        };
        (format!("[{}]", inner.to_ascii_lowercase()), port)
    } else {
        let (h, p) = match authority.rsplit_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        };
        if h.is_empty() {
            return Err(UrlError::EmptyHost);
        }
        let valid = h
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
            && !h.starts_with('.')
            && !h.ends_with("..");
        if !valid {
            return Err(UrlError::BadHost);
        }
        (h.to_ascii_lowercase(), p)
    };
    let port = match port_text {
        None => None,
        Some(p) => {
            let n: u32 = if !p.is_empty() && p.len() <= 5 && p.chars().all(|c| c.is_ascii_digit()) {
                p.parse().map_err(|_| UrlError::BadPort)?
            } else {
                return Err(UrlError::BadPort);
            };
            if n == 0 || n > 65535 {
                return Err(UrlError::BadPort);
            }
            Some(n as u16)
        }
    };
    Ok(Url {
        scheme: scheme.to_ascii_lowercase(),
        host,
        port,
        path,
        query,
        fragment,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_the_parts() {
        let u = parse("RTMPS://Live.Example.com:443/app/x?a=1#f").unwrap();
        assert_eq!(u.scheme, "rtmps");
        assert_eq!(u.host, "live.example.com");
        assert_eq!(u.port, Some(443));
        assert_eq!(u.path, "app/x");
        assert_eq!(u.query, Some("a=1"));
        assert_eq!(u.fragment, Some("f"));
    }

    #[test]
    fn rejects_what_is_not_a_server() {
        assert_eq!(parse("live.twitch.tv/app").unwrap_err(), UrlError::NoScheme);
        assert_eq!(parse("rtmp:///app").unwrap_err(), UrlError::EmptyHost);
        assert_eq!(parse("rtmp://h:0/a").unwrap_err(), UrlError::BadPort);
        assert_eq!(parse("rtmp://h:70000/a").unwrap_err(), UrlError::BadPort);
        assert_eq!(parse("rtmp://h:x/a").unwrap_err(), UrlError::BadPort);
        assert_eq!(parse("rtmp://u:p@h/a").unwrap_err(), UrlError::Userinfo);
        assert_eq!(parse("rtmp://ho st/a").unwrap_err(), UrlError::BadHost);
        assert_eq!(parse("1tmp://h/a").unwrap_err(), UrlError::BadScheme);
        assert_eq!(parse("rtmp://[::1/a").unwrap_err(), UrlError::BadHost);
    }

    #[test]
    fn bare_trailing_marks_are_visible() {
        assert_eq!(parse("rtmp://h/app?").unwrap().query, Some(""));
        assert_eq!(parse("rtmp://h/app#").unwrap().fragment, Some(""));
        assert_eq!(parse("rtmp://[::1]:1935/app").unwrap().port, Some(1935));
    }
}
