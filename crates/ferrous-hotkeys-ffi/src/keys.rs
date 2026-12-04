//! Chords: parsing, normalising and the rules about what can be registered.
//!
//! **Parsing is the egui shell's parser.** `app/src/hotkeys.rs` strips spaces and hands the text to
//! `global_hotkey::hotkey::HotKey::from_str`; [`parse`] reproduces that algorithm token for token
//! (the key table in `table.rs` is a verbatim port, and the differential test in `tests.rs` checks
//! both against the real crate). Anything the egui shell accepts, and so anything it has already
//! written to `settings.json`, parses here to the same modifiers and key. A few spellings Qt emits
//! are accepted on top (`QT_KEYS`, `WIN`/`WINDOWS`), which can only turn an egui rejection into
//! an acceptance.

use keyboard_types::Code;

use crate::table::{KEYS, WINDOWS_KEYS};

pub(crate) const SHIFT: u8 = 1;
pub(crate) const CTRL: u8 = 2;
pub(crate) const ALT: u8 = 4;
pub(crate) const META: u8 = 8;

/// Longest key text [`parse`] looks at. egui has no limit, but nothing real is anywhere near this.
pub(crate) const MAX_KEYS_CHARS: usize = 1024;

/// Qt spellings (`QKeySequence::toString`, `QKeyEvent` names) that `global-hotkey` does not know.
/// Upper case; looked up only after the egui table, so they never change what egui accepts.
const QT_KEYS: &[(&str, Code)] = &[
    ("RETURN", Code::Enter),
    ("DEL", Code::Delete),
    ("INS", Code::Insert),
    ("PGUP", Code::PageUp),
    ("PGDOWN", Code::PageDown),
    ("PGDN", Code::PageDown),
    ("PRINT", Code::PrintScreen),
    ("SYSREQ", Code::PrintScreen),
    ("MENU", Code::ContextMenu),
    ("BREAK", Code::Pause),
    ("MEDIANEXT", Code::MediaTrackNext),
    ("MEDIAPREVIOUS", Code::MediaTrackPrevious),
    ("MEDIATOGGLEPLAYPAUSE", Code::MediaPlayPause),
    ("BACK", Code::BrowserBack),
    ("FORWARD", Code::BrowserForward),
    ("REFRESH", Code::BrowserRefresh),
    ("HOMEPAGE", Code::BrowserHome),
    ("FAVORITES", Code::BrowserFavorites),
    ("SEARCH", Code::BrowserSearch),
];

/// Modifiers plus one key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Chord {
    /// `SHIFT | CTRL | ALT | META` bits.
    pub mods: u8,
    pub key: Code,
}

/// Why a key text is not a chord. The codes are stable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseError {
    Empty,
    EmptyToken,
    UnknownKey(String),
    ModifierOnly,
    ModifierAfterKey,
    MultipleKeys,
    TooLong,
}

impl ParseError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::EmptyToken => "empty_token",
            Self::UnknownKey(_) => "unknown_key",
            Self::ModifierOnly => "modifier_only",
            Self::ModifierAfterKey => "modifier_after_key",
            Self::MultipleKeys => "multiple_keys",
            Self::TooLong => "too_long",
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::Empty => "Enter a key combination, for example Ctrl+Shift+R.".into(),
            Self::EmptyToken => {
                "A key name is missing between two plus signs. Write Equal or NumpadAdd for the plus key itself.".into()
            }
            Self::UnknownKey(k) => format!(
                "\"{k}\" isn't a key name Ferrous knows. Use a letter, a digit, F1 to F24, or a key name such as Space or ArrowUp."
            ),
            Self::ModifierOnly => {
                "Add a key after the modifiers; modifiers alone aren't a hotkey.".into()
            }
            Self::ModifierAfterKey => {
                "Put the modifiers (Ctrl, Shift, Alt, Meta) before the key, for example Ctrl+Shift+R.".into()
            }
            Self::MultipleKeys => "Use only one key besides the modifiers.".into(),
            Self::TooLong => "That is too long to be a key combination.".into(),
        }
    }
}

/// A parsed chord and what the parser noticed on the way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parsed {
    pub chord: Chord,
    /// A modifier was written more than once (`Ctrl+Ctrl+R`): accepted, as egui does.
    pub duplicate_modifiers: bool,
}

fn modifier(upper: &str, extended: bool) -> Option<u8> {
    Some(match upper {
        "OPTION" | "ALT" => ALT,
        "CONTROL" | "CTRL" => CTRL,
        "COMMAND" | "CMD" | "SUPER" | "META" => META,
        "SHIFT" => SHIFT,
        // Not macOS: the "or control" spellings are Ctrl.
        "COMMANDORCONTROL" | "COMMANDORCTRL" | "CMDORCTRL" | "CMDORCONTROL" => CTRL,
        "WIN" | "WINDOWS" if extended => META,
        _ => return None,
    })
}

fn key(token: &str, extended: bool) -> Option<Code> {
    let up = token.to_uppercase();
    if let Some((_, c)) = KEYS.iter().find(|(names, _)| names.contains(&up.as_str())) {
        return Some(*c);
    }
    if extended {
        return QT_KEYS.iter().find(|(n, _)| *n == up).map(|(_, c)| *c);
    }
    None
}

/// The egui parser (`extended = false`) or the same plus the Qt spellings (`extended = true`).
fn parse_with(keys: &str, extended: bool) -> Result<Parsed, ParseError> {
    // `app/src/hotkeys.rs::parse`: only ASCII spaces are removed up front.
    let normalised = keys.replace(' ', "");
    let tokens: Vec<&str> = normalised.split('+').collect();
    let mut mods = 0u8;
    let mut dup = false;
    let mut main = None;

    if tokens.len() == 1 {
        // A single token is looked up as a key, untrimmed.
        let t = tokens[0];
        if t.trim().is_empty() {
            return Err(ParseError::Empty);
        }
        return match key(t, extended) {
            Some(k) => Ok(Parsed {
                chord: Chord { mods: 0, key: k },
                duplicate_modifiers: false,
            }),
            None if modifier(&t.to_uppercase(), extended).is_some() => {
                Err(ParseError::ModifierOnly)
            }
            None => Err(ParseError::UnknownKey(t.to_string())),
        };
    }
    for raw in tokens {
        let token = raw.trim();
        if token.is_empty() {
            return Err(ParseError::EmptyToken);
        }
        let up = token.to_uppercase();
        if main.is_some() {
            return Err(if modifier(&up, extended).is_some() {
                ParseError::ModifierAfterKey
            } else {
                ParseError::MultipleKeys
            });
        }
        match modifier(&up, extended) {
            Some(bit) => {
                dup |= mods & bit != 0;
                mods |= bit;
            }
            None => match key(token, extended) {
                Some(k) => main = Some(k),
                None => return Err(ParseError::UnknownKey(token.to_string())),
            },
        }
    }
    match main {
        Some(k) => Ok(Parsed {
            chord: Chord { mods, key: k },
            duplicate_modifiers: dup,
        }),
        None => Err(ParseError::ModifierOnly),
    }
}

/// Parses a chord as the egui shell does, plus the Qt spellings.
pub fn parse(keys: &str) -> Result<Parsed, ParseError> {
    if keys.chars().count() > MAX_KEYS_CHARS {
        return Err(ParseError::TooLong);
    }
    parse_with(keys, true)
}

/// Exactly the egui parser (no Qt spellings): the reference the tests compare against.
#[cfg(test)]
pub fn parse_egui(keys: &str) -> Result<Parsed, ParseError> {
    parse_with(keys, false)
}

/// A key by name or id (`"f9"`, `"R"`, `"ArrowUp"`, `"numpad1"`, any case). Modifier names are not keys.
pub fn parse_key_name(name: &str) -> Option<Code> {
    key(name, true)
}

/// A modifier by name (`"ctrl"`, `"Control"`, `"shift"`, `"alt"`, `"meta"`, `"win"`, any case).
pub fn parse_modifier_name(name: &str) -> Option<u8> {
    modifier(&name.trim().to_uppercase(), true)
}

/// `["ctrl", "shift", "alt", "meta"]` for the bits set, in that fixed order.
pub fn modifier_ids(mods: u8) -> Vec<&'static str> {
    [
        (CTRL, "ctrl"),
        (SHIFT, "shift"),
        (ALT, "alt"),
        (META, "meta"),
    ]
    .iter()
    .filter(|(b, _)| mods & b != 0)
    .map(|(_, n)| *n)
    .collect()
}

/// `"Ctrl"`, `"Shift"`, `"Alt"`, `"Meta"` in canonical order.
fn modifier_labels(mods: u8) -> Vec<&'static str> {
    [
        (CTRL, "Ctrl"),
        (SHIFT, "Shift"),
        (ALT, "Alt"),
        (META, "Meta"),
    ]
    .iter()
    .filter(|(b, _)| mods & b != 0)
    .map(|(_, n)| *n)
    .collect()
}

/// The key's canonical written name: `R`, `1`, `F9`, `ArrowUp`, `Numpad1`, `Backquote`. Every name
/// the shell can write parses in the egui shell (it is in `KEYS` upper-cased), except
/// `Code::Super`, which reads back as the Meta modifier.
pub fn key_name(code: Code) -> String {
    let s = code.to_string();
    if let Some(l) = s.strip_prefix("Key") {
        if l.len() == 1 {
            return l.to_string();
        }
    }
    if let Some(d) = s.strip_prefix("Digit") {
        if d.len() == 1 {
            return d.to_string();
        }
    }
    s
}

/// The key id used in JSON: the canonical name in lower case (`r`, `f9`, `arrowup`).
pub fn key_id(code: Code) -> String {
    key_name(code).to_lowercase()
}

/// `Ctrl+Shift+F9`: modifiers in the order Ctrl, Shift, Alt, Meta, then the key.
pub fn canonical(c: &Chord) -> String {
    let mut parts: Vec<String> = modifier_labels(c.mods)
        .into_iter()
        .map(String::from)
        .collect();
    parts.push(key_name(c.key));
    parts.join("+")
}

/// Windows can register this key (it has a virtual-key code in `global-hotkey`).
pub fn registrable_key(code: Code) -> bool {
    WINDOWS_KEYS.contains(&code)
}

/// Why Windows refuses a chord outright, if it does. The list is short on purpose: only
/// combinations the OS documents as unavailable to `RegisterHotKey`.
pub fn reserved(c: &Chord) -> Option<&'static str> {
    if c.mods == CTRL | ALT && c.key == Code::Delete {
        return Some("Ctrl+Alt+Delete is the Windows secure attention sequence.");
    }
    if c.mods == META && c.key == Code::KeyL {
        return Some("Windows keeps Meta+L (lock the PC) for itself.");
    }
    None
}

/// A key that types or edits: bound without a modifier it takes that key from every other app.
pub fn is_typing_key(code: Code) -> bool {
    let n = key_name(code);
    n.len() == 1
        || matches!(
            n.as_str(),
            "Backquote"
                | "Backslash"
                | "BracketLeft"
                | "BracketRight"
                | "Comma"
                | "Equal"
                | "Minus"
                | "Period"
                | "Quote"
                | "Semicolon"
                | "Slash"
                | "Space"
                | "Enter"
                | "Tab"
                | "Backspace"
                | "Escape"
                | "ArrowUp"
                | "ArrowDown"
                | "ArrowLeft"
                | "ArrowRight"
                | "Home"
                | "End"
                | "PageUp"
                | "PageDown"
                | "Delete"
                | "Insert"
        )
}

/// Combinations Windows uses for itself that Ferrous can still register. They are warnings, not
/// errors: the registration succeeds but the shortcut may do something else too.
pub fn system_shortcut(c: &Chord) -> Option<&'static str> {
    match (c.mods, c.key) {
        (ALT, Code::F4) => Some("Alt+F4 closes the focused window in every app."),
        (ALT, Code::Tab) => {
            Some("Alt+Tab switches windows; Windows may not deliver it to Ferrous.")
        }
        (m, Code::Escape) if m == CTRL | SHIFT => Some("Ctrl+Shift+Esc opens Task Manager."),
        (CTRL, Code::Escape) => Some("Ctrl+Esc opens the Start menu."),
        _ => None,
    }
}
