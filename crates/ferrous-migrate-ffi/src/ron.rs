//! A small, lenient reader for the RON the egui shell saved (`ron::to_string` of a
//! `DockState<Dock>`). It builds a generic tree and leaves the meaning to `layout.rs`, so it does
//! not depend on `ron` or on `egui_stack`'s types (neither builds a portable crate cheaply, and the
//! saved text must stay readable even if those types change).
//!
//! Accepted: struct bodies `(a: 1, b: 2)` with or without a leading name, tuples `(1, 2)`, named
//! variants `Leaf(...)`, bare identifiers (`Preview`, `None`, `true`), numbers, strings, lists
//! `[...]`, maps `{k: v}`, comments and `#![...]` attributes. Depth and size are bounded.

const MAX_DEPTH: usize = 64;
const MAX_NODES: usize = 200_000;

#[derive(Clone, Debug, PartialEq)]
pub enum Rv {
    /// A bare identifier: unit variant, `None`, `true`, `false`.
    Unit(String),
    Num(f64),
    Str(String),
    Seq(Vec<Rv>),
    Map(Vec<(Rv, Rv)>),
    /// `(a: 1)` or `Name(a: 1)`.
    Fields(Option<String>, Vec<(String, Rv)>),
    /// `(1, 2)` or `Name(1, 2)`; a newtype is a one-element tuple.
    Tuple(Option<String>, Vec<Rv>),
}

impl Rv {
    pub fn field(&self, name: &str) -> Option<&Rv> {
        match self {
            Rv::Fields(_, f) => f.iter().find(|(k, _)| k == name).map(|(_, v)| v),
            _ => None,
        }
    }

    /// `Name(x)` / `(x)` → `x`.
    pub fn unwrap_newtype(&self) -> &Rv {
        match self {
            Rv::Tuple(_, v) if v.len() == 1 => v[0].unwrap_newtype(),
            other => other,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self.unwrap_newtype() {
            Rv::Num(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_usize(&self) -> Option<usize> {
        self.as_f64()
            .filter(|n| *n >= 0.0 && n.fract() == 0.0 && *n < 1e12)
            .map(|n| n as usize)
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Rv::Unit(s) if s == "true" => Some(true),
            Rv::Unit(s) if s == "false" => Some(false),
            _ => None,
        }
    }

    pub fn seq(&self) -> Option<&[Rv]> {
        match self {
            Rv::Seq(v) => Some(v),
            _ => None,
        }
    }

    /// `(name, arguments)` of an enum value: `Preview` → ("Preview", []), `Custom(3)` → ("Custom", [3]).
    pub fn variant(&self) -> Option<(&str, &[Rv])> {
        match self {
            Rv::Unit(n) => Some((n, &[])),
            Rv::Tuple(Some(n), a) => Some((n, a)),
            Rv::Fields(Some(n), _) => Some((n, &[])),
            _ => None,
        }
    }

    /// `Some(x)` → `Some(x)`; `None` and anything else → `None`.
    pub fn some(&self) -> Option<&Rv> {
        match self {
            Rv::Tuple(Some(n), a) if n == "Some" && a.len() == 1 => Some(&a[0]),
            _ => None,
        }
    }
}

struct P<'a> {
    s: &'a [u8],
    i: usize,
    nodes: usize,
}

type R<T> = Result<T, String>;

pub fn parse(text: &str) -> R<Rv> {
    let mut p = P {
        s: text.as_bytes(),
        i: 0,
        nodes: 0,
    };
    p.skip();
    let v = p.value(0)?;
    p.skip();
    if p.i != p.s.len() {
        return Err(format!("unexpected text at byte {}", p.i));
    }
    Ok(v)
}

impl P<'_> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }

    fn skip(&mut self) {
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | b'\n' | b'\r') => self.i += 1,
                Some(b'/') if self.s.get(self.i + 1) == Some(&b'/') => {
                    while self.peek().is_some_and(|c| c != b'\n') {
                        self.i += 1;
                    }
                }
                Some(b'/') if self.s.get(self.i + 1) == Some(&b'*') => {
                    self.i += 2;
                    while self.i < self.s.len() && !self.s[self.i..].starts_with(b"*/") {
                        self.i += 1;
                    }
                    self.i = (self.i + 2).min(self.s.len());
                }
                Some(b'#') if self.s[self.i..].starts_with(b"#![") => {
                    while self.peek().is_some_and(|c| c != b']') {
                        self.i += 1;
                    }
                    self.i = (self.i + 1).min(self.s.len());
                }
                _ => break,
            }
        }
    }

    fn ident(&mut self) -> Option<String> {
        let start = self.i;
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_')
        {
            self.i += 1;
        }
        // `r#raw` identifiers are not produced by serde; plain identifiers only.
        (self.i > start && !self.s[start].is_ascii_digit())
            .then(|| String::from_utf8_lossy(&self.s[start..self.i]).into_owned())
    }

    fn number(&mut self) -> R<Rv> {
        let start = self.i;
        if matches!(self.peek(), Some(b'-' | b'+')) {
            self.i += 1;
        }
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-' | b'+'))
        {
            // Stop before a sign that does not follow an exponent.
            if matches!(self.peek(), Some(b'-' | b'+'))
                && !matches!(self.s.get(self.i - 1), Some(b'e' | b'E'))
            {
                break;
            }
            self.i += 1;
        }
        let t = String::from_utf8_lossy(&self.s[start..self.i]).replace('_', "");
        match t.as_str() {
            "inf" | "+inf" => Ok(Rv::Num(f64::INFINITY)),
            "-inf" => Ok(Rv::Num(f64::NEG_INFINITY)),
            "NaN" => Ok(Rv::Num(f64::NAN)),
            _ => t
                .parse::<f64>()
                .map(Rv::Num)
                .map_err(|_| format!("bad number at byte {start}")),
        }
    }

    fn string(&mut self) -> R<Rv> {
        let quote = self.peek().unwrap();
        self.i += 1;
        let mut out = Vec::new();
        loop {
            match self.peek() {
                None => return Err("unterminated string".into()),
                Some(c) if c == quote => {
                    self.i += 1;
                    break;
                }
                Some(b'\\') => {
                    self.i += 1;
                    match self.peek() {
                        Some(b'n') => out.push(b'\n'),
                        Some(b't') => out.push(b'\t'),
                        Some(b'r') => out.push(b'\r'),
                        Some(c) => out.push(c),
                        None => return Err("unterminated string".into()),
                    }
                    self.i += 1;
                }
                Some(c) => {
                    out.push(c);
                    self.i += 1;
                }
            }
        }
        Ok(Rv::Str(String::from_utf8_lossy(&out).into_owned()))
    }

    fn list(&mut self, close: u8, depth: usize) -> R<Vec<Rv>> {
        let mut v = Vec::new();
        loop {
            self.skip();
            if self.peek() == Some(close) {
                self.i += 1;
                return Ok(v);
            }
            v.push(self.value(depth + 1)?);
            self.skip();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(c) if c == close => {}
                _ => {
                    return Err(format!(
                        "expected ',' or closing bracket at byte {}",
                        self.i
                    ))
                }
            }
        }
    }

    fn map(&mut self, depth: usize) -> R<Rv> {
        self.i += 1;
        let mut v = Vec::new();
        loop {
            self.skip();
            if self.peek() == Some(b'}') {
                self.i += 1;
                return Ok(Rv::Map(v));
            }
            let k = self.value(depth + 1)?;
            self.skip();
            if self.peek() != Some(b':') {
                return Err(format!("expected ':' at byte {}", self.i));
            }
            self.i += 1;
            self.skip();
            let val = self.value(depth + 1)?;
            v.push((k, val));
            self.skip();
            if self.peek() == Some(b',') {
                self.i += 1;
            }
        }
    }

    /// `( ... )` after an optional name: fields if it starts `ident :`, else a tuple.
    fn paren(&mut self, name: Option<String>, depth: usize) -> R<Rv> {
        self.i += 1;
        let save = self.i;
        self.skip();
        let field_form = {
            let at = self.i;
            let id = self.ident();
            self.skip();
            let colon = id.is_some() && self.peek() == Some(b':');
            self.i = at;
            colon
        };
        if self.peek() == Some(b')') {
            self.i += 1;
            return Ok(Rv::Tuple(name, Vec::new()));
        }
        if !field_form {
            self.i = save;
            return Ok(Rv::Tuple(name, self.list(b')', depth)?));
        }
        let mut fields = Vec::new();
        loop {
            self.skip();
            if self.peek() == Some(b')') {
                self.i += 1;
                return Ok(Rv::Fields(name, fields));
            }
            let k = self
                .ident()
                .ok_or_else(|| format!("expected a field name at byte {}", self.i))?;
            self.skip();
            if self.peek() != Some(b':') {
                return Err(format!("expected ':' at byte {}", self.i));
            }
            self.i += 1;
            self.skip();
            let v = self.value(depth + 1)?;
            fields.push((k, v));
            self.skip();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b')') => {}
                _ => return Err(format!("expected ',' or ')' at byte {}", self.i)),
            }
        }
    }

    fn value(&mut self, depth: usize) -> R<Rv> {
        if depth > MAX_DEPTH {
            return Err("nested too deeply".into());
        }
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err("too large".into());
        }
        self.skip();
        match self.peek() {
            None => Err("unexpected end of text".into()),
            Some(b'(') => self.paren(None, depth),
            Some(b'[') => {
                self.i += 1;
                Ok(Rv::Seq(self.list(b']', depth)?))
            }
            Some(b'{') => self.map(depth),
            Some(b'"' | b'\'') => self.string(),
            Some(c) if c.is_ascii_digit() || matches!(c, b'-' | b'+') => self.number(),
            Some(c) if c.is_ascii_alphabetic() || c == b'_' => {
                let id = self.ident().unwrap();
                if matches!(id.as_str(), "inf" | "NaN") {
                    return Ok(Rv::Num(if id == "NaN" { f64::NAN } else { f64::INFINITY }));
                }
                if self.peek() == Some(b'(') {
                    self.paren(Some(id), depth)
                } else {
                    Ok(Rv::Unit(id))
                }
            }
            Some(c) => Err(format!("unexpected '{}' at byte {}", c as char, self.i)),
        }
    }
}
