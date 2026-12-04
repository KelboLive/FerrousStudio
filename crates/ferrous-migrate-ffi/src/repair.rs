//! Generic helpers over JSON documents: the path of every difference between what a file said and
//! what the current types keep, and error-driven repair of values that do not fit the types.
//!
//! Reports carry **paths only**, never values: a legacy file holds stream keys and passwords, and
//! nothing derived from it for display may echo one.

use serde::de::DeserializeOwned;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Seg {
    Key(String),
    Idx(usize),
}

pub fn show(path: &[Seg]) -> String {
    let mut s = String::new();
    for seg in path {
        match seg {
            Seg::Key(k) => {
                if !s.is_empty() {
                    s.push('.');
                }
                s.push_str(k);
            }
            Seg::Idx(i) => s.push_str(&format!("[{i}]")),
        }
    }
    s
}

fn child(path: &[Seg], k: &str) -> Vec<Seg> {
    let mut p = path.to_vec();
    p.push(Seg::Key(k.to_string()));
    p
}

/// A value that serde skips when serialising, so its absence from the output is not a loss.
fn trivially_empty(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
        Value::String(s) => s.is_empty(),
        Value::Bool(b) => !b,
        Value::Number(n) => n.as_f64() == Some(0.0),
    }
}

/// Keys the current types read once and no longer write; they are folded into another field, not
/// dropped. (path, what happened)
pub const CONSUMED: &[(&str, &str)] = &[(
    "ui.reduce_motion",
    "folded into ui.motion (Animations: Off)",
)];

/// Compares what a file said (`input`) with the current type re-serialised (`output`).
/// `unknown`: keys the file has that the types dropped. `defaulted`: keys the types have that the
/// file lacked (an absent object is listed once, not per child).
pub fn diff(
    path: &[Seg],
    input: &Value,
    output: &Value,
    unknown: &mut Vec<String>,
    defaulted: &mut Vec<String>,
) {
    match (input, output) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, av) in a {
                match b.get(k) {
                    Some(bv) => diff(&child(path, k), av, bv, unknown, defaulted),
                    None if trivially_empty(av) => {}
                    None => unknown.push(show(&child(path, k))),
                }
            }
            for k in b.keys() {
                if !a.contains_key(k) {
                    defaulted.push(show(&child(path, k)));
                }
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            for (i, (av, bv)) in a.iter().zip(b).enumerate() {
                let mut p = path.to_vec();
                p.push(Seg::Idx(i));
                diff(&p, av, bv, unknown, defaulted);
            }
        }
        _ => {}
    }
}

/// Paths whose leaf values differ between two documents of the same shape (what `sanitize` changed).
pub fn changed(path: &[Seg], a: &Value, b: &Value, out: &mut Vec<String>) {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for (k, xv) in x {
                if let Some(yv) = y.get(k) {
                    changed(&child(path, k), xv, yv, out);
                }
            }
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            for (i, (xv, yv)) in x.iter().zip(y).enumerate() {
                let mut p = path.to_vec();
                p.push(Seg::Idx(i));
                changed(&p, xv, yv, out);
            }
        }
        _ if a != b => out.push(show(path)),
        _ => {}
    }
}

/// One value that did not fit the current types and was dropped (so its field takes the default).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invalid {
    pub path: String,
}

/// Serialises `doc` one scalar or bracket per line, with the path each line belongs to, so a
/// `serde_json` error line number identifies the offending value.
fn emit(doc: &Value) -> (String, Vec<Vec<Seg>>) {
    fn go(
        v: &Value,
        path: &mut Vec<Seg>,
        label: String,
        last: bool,
        lines: &mut Vec<String>,
        paths: &mut Vec<Vec<Seg>>,
    ) {
        let comma = if last { "" } else { "," };
        match v {
            Value::Object(o) if !o.is_empty() => {
                lines.push(format!("{label}{{"));
                paths.push(path.clone());
                let n = o.len();
                for (i, (k, c)) in o.iter().enumerate() {
                    path.push(Seg::Key(k.clone()));
                    let l = format!("{}: ", Value::String(k.clone()));
                    go(c, path, l, i + 1 == n, lines, paths);
                    path.pop();
                }
                lines.push(format!("}}{comma}"));
                paths.push(path.clone());
            }
            Value::Array(a) if !a.is_empty() => {
                lines.push(format!("{label}["));
                paths.push(path.clone());
                let n = a.len();
                for (i, c) in a.iter().enumerate() {
                    path.push(Seg::Idx(i));
                    go(c, path, String::new(), i + 1 == n, lines, paths);
                    path.pop();
                }
                lines.push(format!("]{comma}"));
                paths.push(path.clone());
            }
            other => {
                lines.push(format!("{label}{other}{comma}"));
                paths.push(path.clone());
            }
        }
    }
    let (mut lines, mut paths) = (Vec::new(), Vec::new());
    go(
        doc,
        &mut Vec::new(),
        String::new(),
        true,
        &mut lines,
        &mut paths,
    );
    (lines.join("\n"), paths)
}

fn remove_at(doc: &mut Value, path: &[Seg]) -> bool {
    let Some((last, parent)) = path.split_last() else {
        return false;
    };
    let mut cur = doc;
    for seg in parent {
        cur = match (seg, cur) {
            (Seg::Key(k), Value::Object(o)) => match o.get_mut(k) {
                Some(v) => v,
                None => return false,
            },
            (Seg::Idx(i), Value::Array(a)) => match a.get_mut(*i) {
                Some(v) => v,
                None => return false,
            },
            _ => return false,
        };
    }
    match (last, cur) {
        (Seg::Key(k), Value::Object(o)) => o.remove(k).is_some(),
        (Seg::Idx(i), Value::Array(a)) if *i < a.len() => {
            a.remove(*i);
            true
        }
        _ => false,
    }
}

/// Maps a path in the repaired document back to the original document's indices.
fn original(path: &[Seg], removed: &[(String, usize)]) -> Vec<Seg> {
    let mut out: Vec<Seg> = Vec::new();
    for seg in path {
        match seg {
            Seg::Idx(i) => {
                let key = show(&out);
                let mut gone: Vec<usize> = removed
                    .iter()
                    .filter(|(k, _)| *k == key)
                    .map(|(_, r)| *r)
                    .collect();
                gone.sort_unstable();
                let mut orig = *i;
                for r in gone {
                    if r <= orig {
                        orig += 1;
                    }
                }
                out.push(Seg::Idx(orig));
            }
            s => out.push(s.clone()),
        }
    }
    out
}

/// Deserialises `doc` into `T`, dropping each value the types reject (an object field falls back to
/// its default; an array element is removed) until it fits. Returns `Err` when the document can
/// not be repaired (the failure is at the root, or too many values are bad).
pub fn repair<T: DeserializeOwned>(
    doc: &mut Value,
    invalid: &mut Vec<Invalid>,
    max_repairs: usize,
) -> Result<T, String> {
    let mut removed: Vec<(String, usize)> = Vec::new();
    for _ in 0..=max_repairs {
        let (text, paths) = emit(doc);
        match serde_json::from_str::<T>(&text) {
            Ok(t) => return Ok(t),
            Err(e) => {
                let line = e.line();
                let Some(path) = line.checked_sub(1).and_then(|i| paths.get(i)) else {
                    return Err("the document does not match the expected shape".into());
                };
                if path.is_empty() {
                    return Err("the document does not match the expected shape".into());
                }
                let shown = original(path, &removed);
                if !remove_at(doc, path) {
                    return Err("the document does not match the expected shape".into());
                }
                if let Some((Seg::Idx(i), parent)) = path.split_last() {
                    let orig_parent = original(parent, &removed);
                    let orig_i = match shown.last() {
                        Some(Seg::Idx(o)) => *o,
                        _ => *i,
                    };
                    removed.push((show(&orig_parent), orig_i));
                }
                invalid.push(Invalid { path: show(&shown) });
            }
        }
    }
    Err(format!(
        "more than {max_repairs} values do not fit the current types"
    ))
}

/// Sorted, de-duplicated.
pub fn tidy(v: &mut Vec<String>) {
    v.sort();
    v.dedup();
}
