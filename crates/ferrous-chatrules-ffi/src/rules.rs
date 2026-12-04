//! The `ferrous.chatrules/1` rules: the typed model, the parser that builds it from JSON, the
//! validation issues, and the defaults.
//!
//! One parser serves both `validate_json` and `evaluate_json`. It never fails on a bad *item*: a bad
//! banned word, regex, command or gift is skipped and recorded as an [`Issue`], so `validate` can
//! list every problem at once and `evaluate` keeps moderating with the good rules instead of taking
//! chat down because a streamer saved one bad pattern. Only a document that is not an object or has
//! the wrong `schema` is fatal.

use std::collections::BTreeMap;

use regex::{Regex, RegexBuilder};
use serde_json::{json, Map, Value};

use crate::text::{fold, fold_string, normalise_allow};

pub const SCHEMA: &str = "ferrous.chatrules/1";

// ---- limits (the security bounds; the README lists them) ----------------------------------------

/// Rules text, bytes.
pub(crate) const MAX_RULES_BYTES: usize = 512 * 1024;
/// Event text, bytes.
pub(crate) const MAX_EVENT_BYTES: usize = 16 * 1024;
/// State text, bytes.
pub(crate) const MAX_STATE_BYTES: usize = 2 * 1024 * 1024;
/// A message longer than this many scalar values is dropped unscanned (`drop:too_long`). Chat is
/// capped far below it; the cap bounds what any filter, regex included, can be asked to scan.
pub(crate) const MAX_SCAN_CHARS: usize = 1024;

pub(crate) const MAX_BANNED_WORDS: usize = 500;
pub(crate) const MAX_WORD_CHARS: usize = 64;
pub(crate) const MAX_REGEX: usize = 16;
pub(crate) const MAX_PATTERN_CHARS: usize = 200;
/// Compiled-program size limit for one regex, bytes (the `regex` crate's `size_limit`).
pub(crate) const REGEX_SIZE_LIMIT: usize = 64 * 1024;
/// Lazy-DFA cache limit for one regex, bytes (`dfa_size_limit`).
pub(crate) const REGEX_DFA_LIMIT: usize = 256 * 1024;
/// Nesting depth of a pattern.
pub(crate) const REGEX_NEST_LIMIT: u32 = 32;
pub(crate) const MAX_ALLOW: usize = 64;
pub(crate) const MAX_COMMANDS: usize = 200;
pub(crate) const MAX_ALIASES: usize = 8;
pub(crate) const MAX_TRIGGER_CHARS: usize = 32;
pub(crate) const MAX_GIFTS: usize = 200;
pub(crate) const MAX_TEXT_CHARS: usize = 300;
pub(crate) const MAX_NAME_CHARS: usize = 128;
pub(crate) const MAX_COOLDOWN_SECS: u64 = 86_400;
pub(crate) const MAX_ISSUES: usize = 100;

/// Triggers a streamer cannot take: the dock answers them itself.
pub(crate) const RESERVED_TRIGGERS: &[&str] = &["!help", "!rules"];

// ---- model --------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchMode {
    Substring,
    Word,
    Exact,
}

/// What a filter does with a hit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Treat {
    Drop,
    Mask,
}

pub struct BannedWord {
    /// Pattern scalars, already case-folded when the entry is case-insensitive.
    pub chars: Vec<char>,
    pub mode: MatchMode,
    pub case_sensitive: bool,
    pub action: Treat,
}

pub struct RegexRule {
    pub regex: Regex,
    pub action: Treat,
}

pub struct Links {
    pub enabled: bool,
    pub allow: Vec<String>,
    pub action: Treat,
}

pub struct Caps {
    pub enabled: bool,
    pub min_length: u32,
    pub percent: u32,
}

pub struct EmoteLimit {
    pub enabled: bool,
    pub max: u32,
}

pub struct Repeat {
    pub enabled: bool,
    pub window_secs: u32,
    pub max: u32,
}

/// Who may run a command. Ordered: a higher permission includes every lower one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Permission {
    Everyone,
    Follower,
    Subscriber,
    Moderator,
    Broadcaster,
}

impl Permission {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "everyone" => Self::Everyone,
            "follower" => Self::Follower,
            "subscriber" => Self::Subscriber,
            "moderator" => Self::Moderator,
            "broadcaster" => Self::Broadcaster,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    Recording,
    Streaming,
    Replay,
    Vcam,
}

impl Output {
    pub fn name(self) -> &'static str {
        match self {
            Self::Recording => "recording",
            Self::Streaming => "streaming",
            Self::Replay => "replay",
            Self::Vcam => "vcam",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartStopMode {
    Toggle,
    Start,
    Stop,
}

impl StartStopMode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Toggle => "toggle",
            Self::Start => "start",
            Self::Stop => "stop",
        }
    }
}

/// What a command or gift trigger does: a tagged union over capabilities the app already has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    PlaySound { pad: String },
    SwitchScene { scene: String },
    Reply { text: String },
    StartStop { output: Output, mode: StartStopMode },
    ClearChat,
    None,
}

pub struct Command {
    /// The trigger as the streamer wrote it (reported in reasons).
    pub trigger: String,
    /// The folded trigger: the key cooldown state is stored under.
    pub key: String,
    pub permission: Permission,
    pub cooldown_ms: u64,
    pub user_cooldown_ms: u64,
    pub action: Action,
}

pub struct GiftRule {
    pub name: String,
    pub key: String,
    pub min_count: u32,
    pub action: Action,
}

#[derive(Default)]
pub struct Rules {
    pub banned: Vec<BannedWord>,
    pub regex: Vec<RegexRule>,
    pub links: Option<Links>,
    pub caps: Option<Caps>,
    pub emotes: Option<EmoteLimit>,
    pub repeat: Option<Repeat>,
    pub commands: Vec<Command>,
    /// Folded trigger or alias → index into `commands`.
    pub names: BTreeMap<String, usize>,
    pub gifts: Vec<GiftRule>,
}

/// One problem found in the rules.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub path: String,
    pub code: &'static str,
    pub message: String,
}

impl Issue {
    pub fn to_json(&self) -> Value {
        json!({ "path": self.path, "code": self.code, "message": self.message })
    }
}

pub struct Parsed {
    pub rules: Rules,
    pub issues: Vec<Issue>,
}

// ---- defaults -----------------------------------------------------------------------------------

/// The default rules: every filter present and switched off, no commands or gifts.
pub fn default_rules_json() -> Value {
    json!({
        "schema": SCHEMA,
        "filters": {
            "banned_words": [],
            "regex": [],
            "links": { "enabled": false, "allow": [], "action": "drop" },
            "caps": { "enabled": false, "min_length": 10, "percent": 70 },
            "emote_limit": { "enabled": false, "max": 10 },
            "repeat": { "enabled": false, "window_secs": 30, "max": 2 }
        },
        "commands": [],
        "gifts": []
    })
}

// ---- parser -------------------------------------------------------------------------------------

struct Ctx {
    issues: Vec<Issue>,
}

impl Ctx {
    fn add(&mut self, path: &str, code: &'static str, message: impl Into<String>) {
        if self.issues.len() < MAX_ISSUES {
            self.issues.push(Issue {
                path: path.to_string(),
                code,
                message: message.into(),
            });
        }
    }

    /// An optional object member that must be an object; anything else is an issue and `None`.
    fn object<'a>(&mut self, v: Option<&'a Value>, path: &str) -> Option<&'a Map<String, Value>> {
        match v {
            None | Some(Value::Null) => None,
            Some(Value::Object(m)) => Some(m),
            Some(_) => {
                self.add(path, "type", "must be an object");
                None
            }
        }
    }

    fn array<'a>(&mut self, v: Option<&'a Value>, path: &str) -> &'a [Value] {
        match v {
            None | Some(Value::Null) => &[],
            Some(Value::Array(a)) => a,
            Some(_) => {
                self.add(path, "type", "must be an array");
                &[]
            }
        }
    }

    fn boolean(&mut self, m: &Map<String, Value>, key: &str, path: &str, default: bool) -> bool {
        match m.get(key) {
            None | Some(Value::Null) => default,
            Some(Value::Bool(b)) => *b,
            Some(_) => {
                self.add(&format!("{path}.{key}"), "type", "must be true or false");
                default
            }
        }
    }

    /// A whole number in `min..=max`. A negative number is `range` ("must not be negative"), a
    /// fraction or non-number is `type`. `None` for the value means "the member was bad": the
    /// caller skips its item.
    fn uint(
        &mut self,
        m: &Map<String, Value>,
        key: &str,
        path: &str,
        default: u64,
        min: u64,
        max: u64,
    ) -> Option<u64> {
        let p = format!("{path}.{key}");
        match m.get(key) {
            None | Some(Value::Null) => Some(default),
            Some(Value::Number(n)) => {
                if let Some(u) = n.as_u64() {
                    if u < min || u > max {
                        self.add(&p, "range", format!("must be between {min} and {max}"));
                        None
                    } else {
                        Some(u)
                    }
                } else if n.as_i64().is_some() {
                    self.add(&p, "range", "must not be negative");
                    None
                } else {
                    self.add(&p, "type", "must be a whole number");
                    None
                }
            }
            Some(_) => {
                self.add(&p, "type", "must be a whole number");
                None
            }
        }
    }

    /// A required, non-empty (after trimming) string of at most `max_chars` scalars.
    fn string(
        &mut self,
        m: &Map<String, Value>,
        key: &str,
        path: &str,
        max_chars: usize,
    ) -> Option<String> {
        let p = format!("{path}.{key}");
        match m.get(key) {
            None | Some(Value::Null) => {
                self.add(&p, "missing", "is required");
                None
            }
            Some(Value::String(s)) => {
                let t = s.trim();
                if t.is_empty() {
                    self.add(&p, "empty", "must not be empty");
                    None
                } else if t.chars().count() > max_chars {
                    self.add(
                        &p,
                        "too_long",
                        format!("must be at most {max_chars} characters"),
                    );
                    None
                } else {
                    Some(t.to_string())
                }
            }
            Some(_) => {
                self.add(&p, "type", "must be a string");
                None
            }
        }
    }
}

/// `Some(issue)` is the single fatal error: the document is not usable at all.
pub fn parse_rules(doc: &Value) -> Result<Parsed, Issue> {
    let root = match doc {
        Value::Object(m) => m,
        _ => {
            return Err(Issue {
                path: String::new(),
                code: "type",
                message: "the rules must be a JSON object".into(),
            })
        }
    };
    match root.get("schema") {
        Some(Value::String(s)) if s == SCHEMA => {}
        Some(Value::String(s)) => {
            return Err(Issue {
                path: "schema".into(),
                code: "schema",
                message: format!(
                    "unsupported rules schema \"{s}\" (this library reads \"{SCHEMA}\")"
                ),
            })
        }
        _ => {
            return Err(Issue {
                path: "schema".into(),
                code: "missing",
                message: format!("\"schema\": \"{SCHEMA}\" is required"),
            })
        }
    }
    let mut cx = Ctx { issues: Vec::new() };
    let mut rules = Rules::default();

    let filters = cx.object(root.get("filters"), "filters");
    if let Some(f) = filters {
        parse_banned(&mut cx, f.get("banned_words"), &mut rules);
        parse_regex(&mut cx, f.get("regex"), &mut rules);
        parse_links(&mut cx, f.get("links"), &mut rules);
        parse_caps(&mut cx, f.get("caps"), &mut rules);
        parse_emotes(&mut cx, f.get("emote_limit"), &mut rules);
        parse_repeat(&mut cx, f.get("repeat"), &mut rules);
    }
    parse_commands(&mut cx, root.get("commands"), &mut rules);
    parse_gifts(&mut cx, root.get("gifts"), &mut rules);
    Ok(Parsed {
        rules,
        issues: cx.issues,
    })
}

fn treat(cx: &mut Ctx, m: &Map<String, Value>, path: &str, default: Treat) -> Option<Treat> {
    match m.get("action") {
        None | Some(Value::Null) => Some(default),
        Some(Value::String(s)) if s == "drop" => Some(Treat::Drop),
        Some(Value::String(s)) if s == "mask" => Some(Treat::Mask),
        Some(_) => {
            cx.add(
                &format!("{path}.action"),
                "bad_action",
                "must be \"drop\" or \"mask\"",
            );
            None
        }
    }
}

fn parse_banned(cx: &mut Ctx, v: Option<&Value>, rules: &mut Rules) {
    let items = cx.array(v, "filters.banned_words");
    if items.len() > MAX_BANNED_WORDS {
        cx.add(
            "filters.banned_words",
            "too_many",
            format!(
                "at most {MAX_BANNED_WORDS} banned words (found {})",
                items.len()
            ),
        );
    }
    for (i, item) in items.iter().take(MAX_BANNED_WORDS).enumerate() {
        let path = format!("filters.banned_words[{i}]");
        let Some(m) = item.as_object() else {
            cx.add(&path, "type", "must be an object");
            continue;
        };
        let Some(text) = cx.string(m, "text", &path, MAX_WORD_CHARS) else {
            continue;
        };
        let mode = match m.get("match") {
            None | Some(Value::Null) => MatchMode::Word,
            Some(Value::String(s)) if s == "substring" => MatchMode::Substring,
            Some(Value::String(s)) if s == "word" => MatchMode::Word,
            Some(Value::String(s)) if s == "exact" => MatchMode::Exact,
            Some(_) => {
                cx.add(
                    &format!("{path}.match"),
                    "bad_match",
                    "must be \"substring\", \"word\" or \"exact\"",
                );
                continue;
            }
        };
        let cs = cx.boolean(m, "case_sensitive", &path, false);
        let Some(action) = treat(cx, m, &path, Treat::Mask) else {
            continue;
        };
        let chars = if cs {
            text.chars().collect()
        } else {
            fold(&text)
        };
        rules.banned.push(BannedWord {
            chars,
            mode,
            case_sensitive: cs,
            action,
        });
    }
}

/// Compiles one user pattern with every bound set. The `regex` crate is a finite-automaton engine
/// (no backtracking, no look-around, no backreferences), so matching is linear in the text, and
/// `size_limit`/`dfa_size_limit`/`nest_limit` bound what a pattern can cost to build and to run.
pub fn compile_regex(pattern: &str, case_sensitive: bool) -> Result<Regex, (&'static str, String)> {
    RegexBuilder::new(pattern)
        .case_insensitive(!case_sensitive)
        .size_limit(REGEX_SIZE_LIMIT)
        .dfa_size_limit(REGEX_DFA_LIMIT)
        .nest_limit(REGEX_NEST_LIMIT)
        .build()
        .map_err(|e| match e {
            regex::Error::CompiledTooBig(limit) => (
                "regex_too_large",
                format!("the pattern compiles to more than the {limit}-byte limit; simplify it"),
            ),
            other => {
                // First line only: the crate's message is multi-line with a caret diagram.
                let text = other.to_string();
                let line = text
                    .lines()
                    .rev()
                    .find(|l| l.trim_start().starts_with("error:"))
                    .map(|l| {
                        l.trim_start()
                            .trim_start_matches("error:")
                            .trim()
                            .to_string()
                    })
                    .unwrap_or_else(|| {
                        text.lines().next().unwrap_or("invalid pattern").to_string()
                    });
                ("regex_invalid", line)
            }
        })
}

fn parse_regex(cx: &mut Ctx, v: Option<&Value>, rules: &mut Rules) {
    let items = cx.array(v, "filters.regex");
    if items.len() > MAX_REGEX {
        cx.add(
            "filters.regex",
            "too_many",
            format!("at most {MAX_REGEX} patterns (found {})", items.len()),
        );
    }
    for (i, item) in items.iter().take(MAX_REGEX).enumerate() {
        let path = format!("filters.regex[{i}]");
        let Some(m) = item.as_object() else {
            cx.add(&path, "type", "must be an object");
            continue;
        };
        let Some(pattern) = cx.string(m, "pattern", &path, MAX_PATTERN_CHARS) else {
            continue;
        };
        let cs = cx.boolean(m, "case_sensitive", &path, false);
        let Some(action) = treat(cx, m, &path, Treat::Mask) else {
            continue;
        };
        match compile_regex(&pattern, cs) {
            Ok(re) => {
                if re.is_match("") {
                    cx.add(
                        &format!("{path}.pattern"),
                        "regex_matches_empty",
                        "the pattern matches the empty string, so it would match every message",
                    );
                } else {
                    rules.regex.push(RegexRule { regex: re, action });
                }
            }
            Err((code, message)) => cx.add(&format!("{path}.pattern"), code, message),
        }
    }
}

fn parse_links(cx: &mut Ctx, v: Option<&Value>, rules: &mut Rules) {
    let Some(m) = cx.object(v, "filters.links") else {
        return;
    };
    let enabled = cx.boolean(m, "enabled", "filters.links", false);
    let mut allow = Vec::new();
    let list = cx.array(m.get("allow"), "filters.links.allow");
    if list.len() > MAX_ALLOW {
        cx.add(
            "filters.links.allow",
            "too_many",
            format!("at most {MAX_ALLOW} allowed domains (found {})", list.len()),
        );
    }
    for (i, d) in list.iter().take(MAX_ALLOW).enumerate() {
        let path = format!("filters.links.allow[{i}]");
        match d.as_str().map(normalise_allow) {
            Some(s)
                if !s.is_empty()
                    && s.chars().count() <= 253
                    && s.contains('.')
                    && s.chars()
                        .all(|c| c.is_alphanumeric() || c == '-' || c == '.')
                    && !s.starts_with('-')
                    && !s.contains("..") =>
            {
                allow.push(s)
            }
            Some(_) => cx.add(
                &path,
                "bad_domain",
                "must be a domain such as \"twitch.tv\"",
            ),
            None => cx.add(&path, "type", "must be a string"),
        }
    }
    let action = treat(cx, m, "filters.links", Treat::Drop).unwrap_or(Treat::Drop);
    rules.links = Some(Links {
        enabled,
        allow,
        action,
    });
}

fn parse_caps(cx: &mut Ctx, v: Option<&Value>, rules: &mut Rules) {
    let Some(m) = cx.object(v, "filters.caps") else {
        return;
    };
    let enabled = cx.boolean(m, "enabled", "filters.caps", false);
    let min_length = cx.uint(m, "min_length", "filters.caps", 10, 1, 1024);
    let percent = cx.uint(m, "percent", "filters.caps", 70, 1, 100);
    if let (Some(min_length), Some(percent)) = (min_length, percent) {
        rules.caps = Some(Caps {
            enabled,
            min_length: min_length as u32,
            percent: percent as u32,
        });
    }
}

fn parse_emotes(cx: &mut Ctx, v: Option<&Value>, rules: &mut Rules) {
    let Some(m) = cx.object(v, "filters.emote_limit") else {
        return;
    };
    let enabled = cx.boolean(m, "enabled", "filters.emote_limit", false);
    if let Some(max) = cx.uint(m, "max", "filters.emote_limit", 10, 0, 1024) {
        rules.emotes = Some(EmoteLimit {
            enabled,
            max: max as u32,
        });
    }
}

fn parse_repeat(cx: &mut Ctx, v: Option<&Value>, rules: &mut Rules) {
    let Some(m) = cx.object(v, "filters.repeat") else {
        return;
    };
    let enabled = cx.boolean(m, "enabled", "filters.repeat", false);
    let window = cx.uint(m, "window_secs", "filters.repeat", 30, 1, 3600);
    let max = cx.uint(m, "max", "filters.repeat", 2, 1, 10);
    if let (Some(window), Some(max)) = (window, max) {
        rules.repeat = Some(Repeat {
            enabled,
            window_secs: window as u32,
            max: max as u32,
        });
    }
}

/// A command word: `!` then 1 to 31 letters, digits, `_` or `-`; returns the folded form.
fn check_trigger(raw: &str) -> Result<String, (&'static str, String)> {
    if raw.chars().any(char::is_whitespace) {
        return Err(("invalid_trigger", "must not contain spaces".into()));
    }
    let n = raw.chars().count();
    if !(2..=MAX_TRIGGER_CHARS).contains(&n) || !raw.starts_with('!') {
        return Err((
            "invalid_trigger",
            format!(
                "must start with \"!\" and be 2 to {MAX_TRIGGER_CHARS} characters, like \"!sound\""
            ),
        ));
    }
    if !raw[1..]
        .chars()
        .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
    {
        return Err((
            "invalid_trigger",
            "may only contain letters, digits, \"_\" and \"-\" after the \"!\"".into(),
        ));
    }
    let folded = fold_string(raw);
    if RESERVED_TRIGGERS.contains(&folded.as_str()) {
        return Err((
            "reserved_trigger",
            format!("\"{raw}\" is reserved: the chat dock answers it itself"),
        ));
    }
    Ok(folded)
}

/// Parses an Action object. Every parameter must be present and non-empty.
fn parse_action(cx: &mut Ctx, v: Option<&Value>, path: &str) -> Option<Action> {
    let apath = format!("{path}.action");
    let m = match v {
        Some(Value::Object(m)) => m,
        None | Some(Value::Null) => {
            cx.add(
                &apath,
                "missing",
                "is required (use {\"type\": \"none\"} for nothing)",
            );
            return None;
        }
        Some(_) => {
            cx.add(&apath, "type", "must be an object");
            return None;
        }
    };
    let ty = match m.get("type") {
        Some(Value::String(s)) => s.as_str(),
        _ => {
            cx.add(&format!("{apath}.type"), "missing", "is required");
            return None;
        }
    };
    match ty {
        "play_sound" => cx
            .string(m, "pad", &apath, MAX_NAME_CHARS)
            .map(|pad| Action::PlaySound { pad }),
        "switch_scene" => cx
            .string(m, "scene", &apath, MAX_NAME_CHARS)
            .map(|scene| Action::SwitchScene { scene }),
        "reply" => cx
            .string(m, "text", &apath, MAX_TEXT_CHARS)
            .map(|text| Action::Reply { text }),
        "start_stop" => {
            let output = match m.get("output").and_then(Value::as_str) {
                Some("recording") => Output::Recording,
                Some("streaming") => Output::Streaming,
                Some("replay") => Output::Replay,
                Some("vcam") => Output::Vcam,
                Some(_) => {
                    cx.add(
                        &format!("{apath}.output"),
                        "bad_output",
                        "must be \"recording\", \"streaming\", \"replay\" or \"vcam\"",
                    );
                    return None;
                }
                None => {
                    cx.add(&format!("{apath}.output"), "missing", "is required");
                    return None;
                }
            };
            let mode = match m.get("mode") {
                None | Some(Value::Null) => StartStopMode::Toggle,
                Some(Value::String(s)) if s == "toggle" => StartStopMode::Toggle,
                Some(Value::String(s)) if s == "start" => StartStopMode::Start,
                Some(Value::String(s)) if s == "stop" => StartStopMode::Stop,
                Some(_) => {
                    cx.add(
                        &format!("{apath}.mode"),
                        "bad_mode",
                        "must be \"toggle\", \"start\" or \"stop\"",
                    );
                    return None;
                }
            };
            Some(Action::StartStop { output, mode })
        }
        "clear_chat" => Some(Action::ClearChat),
        "none" => Some(Action::None),
        other => {
            cx.add(
                &format!("{apath}.type"),
                "bad_action",
                format!(
                    "unknown action \"{other}\" (play_sound, switch_scene, reply, start_stop, clear_chat, none)"
                ),
            );
            None
        }
    }
}

fn parse_commands(cx: &mut Ctx, v: Option<&Value>, rules: &mut Rules) {
    let items = cx.array(v, "commands");
    if items.len() > MAX_COMMANDS {
        cx.add(
            "commands",
            "too_many",
            format!("at most {MAX_COMMANDS} commands (found {})", items.len()),
        );
    }
    // Every trigger and alias, folded, to the path that first claimed it.
    let mut claimed: BTreeMap<String, String> = BTreeMap::new();
    for (i, item) in items.iter().take(MAX_COMMANDS).enumerate() {
        let path = format!("commands[{i}]");
        let Some(m) = item.as_object() else {
            cx.add(&path, "type", "must be an object");
            continue;
        };
        let mut ok = true;
        let mut names: Vec<(String, String)> = Vec::new(); // (folded, path)
        let trigger = cx.string(m, "trigger", &path, MAX_TRIGGER_CHARS * 4);
        let mut display = String::new();
        if let Some(t) = &trigger {
            match check_trigger(t) {
                Ok(f) => {
                    display = t.clone();
                    names.push((f, format!("{path}.trigger")));
                }
                Err((code, msg)) => {
                    cx.add(&format!("{path}.trigger"), code, msg);
                    ok = false;
                }
            }
        } else {
            ok = false;
        }
        let aliases = cx.array(m.get("aliases"), &format!("{path}.aliases"));
        if aliases.len() > MAX_ALIASES {
            cx.add(
                &format!("{path}.aliases"),
                "too_many",
                format!("at most {MAX_ALIASES} aliases (found {})", aliases.len()),
            );
            ok = false;
        }
        for (j, a) in aliases.iter().take(MAX_ALIASES).enumerate() {
            let apath = format!("{path}.aliases[{j}]");
            match a.as_str() {
                Some(s) => match check_trigger(s.trim()) {
                    Ok(f) => names.push((f, apath)),
                    Err((code, msg)) => {
                        cx.add(&apath, code, msg);
                        ok = false;
                    }
                },
                None => {
                    cx.add(&apath, "type", "must be a string");
                    ok = false;
                }
            }
        }
        let permission = match m.get("permission") {
            None | Some(Value::Null) => Some(Permission::Everyone),
            Some(Value::String(s)) => match Permission::parse(s) {
                Some(p) => Some(p),
                None => {
                    cx.add(
                        &format!("{path}.permission"),
                        "bad_permission",
                        "must be \"everyone\", \"follower\", \"subscriber\", \"moderator\" or \"broadcaster\"",
                    );
                    None
                }
            },
            Some(_) => {
                cx.add(
                    &format!("{path}.permission"),
                    "bad_permission",
                    "must be a string",
                );
                None
            }
        };
        let cooldown = cx.uint(m, "cooldown_secs", &path, 0, 0, MAX_COOLDOWN_SECS);
        let user_cooldown = cx.uint(m, "per_user_cooldown_secs", &path, 0, 0, MAX_COOLDOWN_SECS);
        let action = parse_action(cx, m.get("action"), &path);
        let (Some(permission), Some(cooldown), Some(user_cooldown), Some(action)) =
            (permission, cooldown, user_cooldown, action)
        else {
            continue;
        };
        if !ok {
            continue;
        }
        // Collisions: against earlier commands and inside this one.
        let mut collided = false;
        let mut seen_here: Vec<&str> = Vec::new();
        for (name, npath) in &names {
            if let Some(first) = claimed.get(name) {
                cx.add(
                    npath,
                    "duplicate_trigger",
                    format!("\"{name}\" is already used by {first}"),
                );
                collided = true;
            } else if seen_here.contains(&name.as_str()) {
                cx.add(
                    npath,
                    "duplicate_trigger",
                    format!("\"{name}\" is listed twice in this command"),
                );
                collided = true;
            }
            seen_here.push(name);
        }
        if collided {
            continue;
        }
        let idx = rules.commands.len();
        for (name, npath) in &names {
            claimed.insert(name.clone(), npath.clone());
            rules.names.insert(name.clone(), idx);
        }
        rules.commands.push(Command {
            trigger: display,
            key: names[0].0.clone(),
            permission,
            cooldown_ms: cooldown * 1000,
            user_cooldown_ms: user_cooldown * 1000,
            action,
        });
    }
}

fn parse_gifts(cx: &mut Ctx, v: Option<&Value>, rules: &mut Rules) {
    let items = cx.array(v, "gifts");
    if items.len() > MAX_GIFTS {
        cx.add(
            "gifts",
            "too_many",
            format!("at most {MAX_GIFTS} gift rules (found {})", items.len()),
        );
    }
    let mut seen: BTreeMap<(String, u32), String> = BTreeMap::new();
    for (i, item) in items.iter().take(MAX_GIFTS).enumerate() {
        let path = format!("gifts[{i}]");
        let Some(m) = item.as_object() else {
            cx.add(&path, "type", "must be an object");
            continue;
        };
        let name = cx.string(m, "gift", &path, 64);
        let min = cx.uint(m, "min_count", &path, 1, 1, 1_000_000);
        let action = parse_action(cx, m.get("action"), &path);
        let (Some(name), Some(min), Some(action)) = (name, min, action) else {
            continue;
        };
        let key = fold_string(&name);
        let min = min as u32;
        if let Some(first) = seen.get(&(key.clone(), min)) {
            cx.add(
                &path,
                "duplicate_gift",
                format!("gift \"{name}\" with min_count {min} is already defined at {first}"),
            );
            continue;
        }
        seen.insert((key.clone(), min), path);
        rules.gifts.push(GiftRule {
            name,
            key,
            min_count: min,
            action,
        });
    }
}
