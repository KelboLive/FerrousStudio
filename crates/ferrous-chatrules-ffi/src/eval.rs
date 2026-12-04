//! The deterministic evaluator: event + rules + state in, decision + new state out.
//!
//! No clock is read (`now_ms` comes with the event), nothing is random (state maps are ordered, the
//! repeat hash is FNV-1a), and the returned state is the only mutation, so the same three inputs
//! always give the same output.
//!
//! Order, for a `message`:
//!
//! 1. **Moderation filters**, in this fixed order, each on the text as the earlier ones left it:
//!    banned words, regex, links, caps, emote limit. The first filter that *drops* ends moderation
//!    (later filters do not run and `reasons` names only it); a filter that *masks* rewrites the
//!    text and moderation continues.
//! 2. **Repeat** records the message in the sender's history (always, even when step 1 dropped it,
//!    and judged on the original text) and drops it if the sender already sent it `max` times in
//!    the window, unless step 1 already dropped it.
//! 3. **Command match**, only if the message was not dropped: the first word, case-insensitively,
//!    against every trigger and alias; then permission, then the global cooldown, then the
//!    per-user cooldown. Only a command that runs records its use.
//!
//! A `gift` event skips 1 to 3 and goes to the **gift triggers**. `follow`, `like` and `join` have
//! no rules yet and return an empty decision. An unknown `kind` returns an empty decision with
//! the reason `unknown_kind`.

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use crate::rules::*;
use crate::text::*;

pub const STATE_SCHEMA: &str = "ferrous.chatrules.state/1";

/// Users whose history is kept; past this the least recently seen is forgotten.
pub(crate) const MAX_USERS: usize = 1024;
/// Recent messages remembered per user for the repeat filter.
pub(crate) const MAX_RECENT: usize = 16;
/// Per-command per-user cooldown entries kept.
pub(crate) const MAX_COOLDOWN_USERS: usize = 1024;

// ---- state --------------------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandState {
    pub last_ms: Option<u64>,
    pub users: BTreeMap<String, u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UserState {
    pub last_seen_ms: u64,
    /// `(timestamp, hash)`, oldest first.
    pub recent: Vec<(u64, String)>,
    pub caps_violations: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub commands: BTreeMap<String, CommandState>,
    pub users: BTreeMap<String, UserState>,
}

fn state_err(path: &str, why: &str) -> String {
    format!("state.{path}: {why}")
}

impl State {
    /// Reads persisted state. Empty text, `null` and `{}` are a fresh state; anything else must be
    /// an object with `schema` equal to [`STATE_SCHEMA`].
    pub fn from_value(v: &Value) -> Result<State, (bool, String)> {
        // `true` in the error = wrong schema, `false` = malformed.
        let obj = match v {
            Value::Null => return Ok(State::default()),
            Value::Object(m) => m,
            _ => return Err((false, "the state must be a JSON object".into())),
        };
        if obj.is_empty() {
            return Ok(State::default());
        }
        match obj.get("schema") {
            Some(Value::String(s)) if s == STATE_SCHEMA => {}
            Some(Value::String(s)) => {
                return Err((
                    true,
                    format!("unsupported state schema \"{s}\" (expected \"{STATE_SCHEMA}\")"),
                ))
            }
            _ => return Err((false, state_err("schema", "is required"))),
        }
        let mut st = State::default();
        if let Some(c) = obj.get("commands") {
            let c = c
                .as_object()
                .ok_or((false, state_err("commands", "must be an object")))?;
            for (k, v) in c {
                let m = v.as_object().ok_or((
                    false,
                    state_err(&format!("commands.{k}"), "must be an object"),
                ))?;
                let mut cs = CommandState::default();
                if let Some(l) = m.get("last_ms") {
                    if !l.is_null() {
                        cs.last_ms = Some(l.as_u64().ok_or((
                            false,
                            state_err(&format!("commands.{k}.last_ms"), "must be a whole number"),
                        ))?);
                    }
                }
                if let Some(u) = m.get("users") {
                    let u = u.as_object().ok_or((
                        false,
                        state_err(&format!("commands.{k}.users"), "must be an object"),
                    ))?;
                    for (id, t) in u {
                        let t = t.as_u64().ok_or((
                            false,
                            state_err(
                                &format!("commands.{k}.users.{id}"),
                                "must be a whole number",
                            ),
                        ))?;
                        cs.users.insert(id.clone(), t);
                    }
                }
                st.commands.insert(k.clone(), cs);
            }
        }
        if let Some(u) = obj.get("users") {
            let u = u
                .as_object()
                .ok_or((false, state_err("users", "must be an object")))?;
            for (id, v) in u {
                let m = v.as_object().ok_or((
                    false,
                    state_err(&format!("users.{id}"), "must be an object"),
                ))?;
                let mut us = UserState::default();
                if let Some(t) = m.get("last_seen_ms") {
                    us.last_seen_ms = t.as_u64().ok_or((
                        false,
                        state_err(
                            &format!("users.{id}.last_seen_ms"),
                            "must be a whole number",
                        ),
                    ))?;
                }
                if let Some(t) = m.get("caps_violations") {
                    us.caps_violations = t
                        .as_u64()
                        .map(|n| n.min(u64::from(u32::MAX)) as u32)
                        .ok_or((
                            false,
                            state_err(
                                &format!("users.{id}.caps_violations"),
                                "must be a whole number",
                            ),
                        ))?;
                }
                if let Some(r) = m.get("recent") {
                    let r = r.as_array().ok_or((
                        false,
                        state_err(&format!("users.{id}.recent"), "must be an array"),
                    ))?;
                    for e in r {
                        let pair = e.as_array().filter(|p| p.len() == 2);
                        let (Some(ts), Some(h)) = (
                            pair.and_then(|p| p[0].as_u64()),
                            pair.and_then(|p| p[1].as_str()),
                        ) else {
                            return Err((
                                false,
                                state_err(
                                    &format!("users.{id}.recent"),
                                    "entries must be [timestamp, \"hash\"]",
                                ),
                            ));
                        };
                        us.recent.push((ts, h.to_string()));
                    }
                }
                st.users.insert(id.clone(), us);
            }
        }
        st.bound();
        Ok(st)
    }

    /// Enforces the size caps (so a hand-edited or foreign state cannot grow without bound).
    fn bound(&mut self) {
        for u in self.users.values_mut() {
            if u.recent.len() > MAX_RECENT {
                let cut = u.recent.len() - MAX_RECENT;
                u.recent.drain(..cut);
            }
        }
        evict(&mut self.users, MAX_USERS, |u| u.last_seen_ms, None);
        for c in self.commands.values_mut() {
            evict(&mut c.users, MAX_COOLDOWN_USERS, |t| *t, None);
        }
    }

    pub fn to_value(&self) -> Value {
        let mut commands = Map::new();
        for (k, c) in &self.commands {
            let mut o = Map::new();
            o.insert("last_ms".into(), c.last_ms.map_or(Value::Null, Value::from));
            let users: Map<String, Value> =
                c.users.iter().map(|(u, t)| (u.clone(), json!(t))).collect();
            o.insert("users".into(), Value::Object(users));
            commands.insert(k.clone(), Value::Object(o));
        }
        let mut users = Map::new();
        for (id, u) in &self.users {
            users.insert(
                id.clone(),
                json!({
                    "last_seen_ms": u.last_seen_ms,
                    "recent": u.recent.iter().map(|(t, h)| json!([t, h])).collect::<Vec<_>>(),
                    "caps_violations": u.caps_violations,
                }),
            );
        }
        json!({ "schema": STATE_SCHEMA, "commands": commands, "users": users })
    }
}

/// Removes the entries with the smallest `age_key` (ties: smallest key) until at most `cap` remain,
/// never removing `keep`.
fn evict<T>(
    map: &mut BTreeMap<String, T>,
    cap: usize,
    age_key: impl Fn(&T) -> u64,
    keep: Option<&str>,
) {
    while map.len() > cap {
        let victim = map
            .iter()
            .filter(|(k, _)| Some(k.as_str()) != keep)
            .min_by(|a, b| age_key(a.1).cmp(&age_key(b.1)).then_with(|| a.0.cmp(b.0)))
            .map(|(k, _)| k.clone());
        match victim {
            Some(k) => {
                map.remove(&k);
            }
            None => break,
        }
    }
}

// ---- event --------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Message,
    Gift,
    Follow,
    Like,
    Join,
    Unknown(String),
}

#[derive(Clone, Debug, Default)]
pub struct User {
    pub id: String,
    pub name: String,
    pub roles: Vec<String>,
}

impl User {
    /// The history key: the id, else the name, else the shared anonymous bucket.
    fn key(&self) -> String {
        if !self.id.is_empty() {
            self.id.clone()
        } else {
            self.name.clone()
        }
    }

    fn rank(&self) -> Permission {
        self.roles
            .iter()
            .filter_map(|r| Permission::parse(r))
            .max()
            .unwrap_or(Permission::Everyone)
    }
}

#[derive(Clone, Debug)]
pub struct Event {
    pub kind: Kind,
    pub user: User,
    pub text: String,
    pub gift: Option<(String, u32)>,
    pub now_ms: u64,
}

impl Event {
    pub fn from_value(v: &Value) -> Result<Event, String> {
        let obj = v.as_object().ok_or("event: must be a JSON object")?;
        let kind = match obj.get("kind") {
            Some(Value::String(s)) => match s.as_str() {
                "message" => Kind::Message,
                "gift" => Kind::Gift,
                "follow" => Kind::Follow,
                "like" => Kind::Like,
                "join" => Kind::Join,
                other => Kind::Unknown(other.chars().take(64).collect()),
            },
            _ => return Err("event.kind: a string is required".into()),
        };
        // An unknown kind is a normal, empty result, so nothing else is required of it.
        let now_ms = match obj.get("now_ms") {
            Some(n) => match n.as_u64() {
                Some(n) => n,
                None => return Err("event.now_ms: must be a whole number of milliseconds".into()),
            },
            None if matches!(kind, Kind::Unknown(_)) => 0,
            None => return Err("event.now_ms: is required".into()),
        };
        let mut user = User::default();
        match obj.get("user") {
            None | Some(Value::Null) => {}
            Some(Value::Object(u)) => {
                user.id = match u.get("id") {
                    Some(Value::String(s)) => s.trim().to_string(),
                    Some(Value::Number(n)) => n.to_string(),
                    None | Some(Value::Null) => String::new(),
                    Some(_) => return Err("event.user.id: must be a string or a number".into()),
                };
                user.name = match u.get("name") {
                    Some(Value::String(s)) => s.trim().to_string(),
                    None | Some(Value::Null) => String::new(),
                    Some(_) => return Err("event.user.name: must be a string".into()),
                };
                match u.get("roles") {
                    None | Some(Value::Null) => {}
                    Some(Value::Array(a)) => {
                        for r in a {
                            match r.as_str() {
                                Some(s) => user.roles.push(s.trim().to_ascii_lowercase()),
                                None => {
                                    return Err(
                                        "event.user.roles: must be an array of strings".into()
                                    )
                                }
                            }
                        }
                    }
                    Some(_) => return Err("event.user.roles: must be an array of strings".into()),
                }
            }
            Some(_) => return Err("event.user: must be an object".into()),
        }
        let text = match obj.get("text") {
            Some(Value::String(s)) => s.clone(),
            None | Some(Value::Null) => String::new(),
            Some(_) => return Err("event.text: must be a string".into()),
        };
        let gift = match (&kind, obj.get("gift")) {
            (Kind::Gift, Some(Value::Object(g))) => {
                let name = match g.get("name") {
                    Some(Value::String(s)) if !s.trim().is_empty() => s.trim().to_string(),
                    _ => return Err("event.gift.name: a non-empty string is required".into()),
                };
                let count = match g.get("count") {
                    None | Some(Value::Null) => 1,
                    Some(c) => match c.as_u64() {
                        Some(c) => c.clamp(1, u64::from(u32::MAX)) as u32,
                        None => return Err("event.gift.count: must be a whole number".into()),
                    },
                };
                Some((name, count))
            }
            (Kind::Gift, _) => {
                return Err("event.gift: an object {name, count} is required for a gift".into())
            }
            _ => None,
        };
        Ok(Event {
            kind,
            user,
            text,
            gift,
            now_ms,
        })
    }
}

// ---- decision -----------------------------------------------------------------------------------

pub struct Decision {
    pub kind: String,
    pub drop: bool,
    pub text: String,
    pub reasons: Vec<String>,
    pub replies: Vec<Value>,
    pub actions: Vec<Value>,
    pub caps_violations: u32,
}

fn user_json(u: &User) -> Value {
    json!({ "id": u.id, "name": u.name })
}

/// A name safe to put in a reply: control characters removed, at most 64 scalars.
fn display_name(u: &User) -> String {
    let n = if u.name.is_empty() { &u.id } else { &u.name };
    n.chars().filter(|c| !c.is_control()).take(64).collect()
}

/// Emits one action. `reply` goes to `replies`; the others to `actions` with the app capability
/// they map onto (`hotkey` is the `HotkeyAction` the shell's hotkey dispatcher already understands,
/// null when the capability has no hotkey form).
fn emit(d: &mut Decision, action: &Action, source: &str, trigger: &str, user: &User) {
    let mut o = Map::new();
    match action {
        Action::None => return,
        Action::Reply { text } => {
            let text = text.replace("{user}", &display_name(user));
            d.replies.push(json!({
                "text": text,
                "source": source,
                "trigger": trigger,
                "user": user_json(user),
            }));
            return;
        }
        Action::PlaySound { pad } => {
            o.insert("type".into(), "play_sound".into());
            o.insert("pad".into(), pad.clone().into());
            o.insert(
                "hotkey".into(),
                json!({ "action": "play_sound", "pad": pad }),
            );
        }
        Action::SwitchScene { scene } => {
            o.insert("type".into(), "switch_scene".into());
            o.insert("scene".into(), scene.clone().into());
            o.insert(
                "hotkey".into(),
                json!({ "action": "switch_scene", "scene": scene }),
            );
        }
        Action::StartStop { output, mode } => {
            o.insert("type".into(), "start_stop".into());
            o.insert("output".into(), output.name().into());
            o.insert("mode".into(), mode.name().into());
            let hotkey = match (mode, output) {
                (StartStopMode::Toggle, Output::Recording) => {
                    json!({ "action": "toggle_recording" })
                }
                (StartStopMode::Toggle, Output::Streaming) => {
                    json!({ "action": "toggle_streaming" })
                }
                (StartStopMode::Toggle, Output::Replay) => {
                    json!({ "action": "toggle_replay_buffer" })
                }
                _ => Value::Null,
            };
            o.insert("hotkey".into(), hotkey);
        }
        Action::ClearChat => {
            o.insert("type".into(), "clear_chat".into());
            o.insert("hotkey".into(), Value::Null);
        }
    }
    o.insert("source".into(), source.into());
    o.insert("trigger".into(), trigger.into());
    o.insert("user".into(), user_json(user));
    d.actions.push(Value::Object(o));
}

// ---- the filters --------------------------------------------------------------------------------

/// Spans of `chars` that a banned word matches.
fn word_spans(chars: &[char], folded: &[char], w: &BannedWord) -> Vec<(usize, usize)> {
    let hay: &[char] = if w.case_sensitive { chars } else { folded };
    match w.mode {
        MatchMode::Exact => {
            let start = chars.iter().position(|c| !c.is_whitespace());
            let end = chars.iter().rposition(|c| !c.is_whitespace());
            match (start, end) {
                (Some(s), Some(e)) if hay[s..=e] == w.chars[..] => vec![(s, e + 1)],
                _ => Vec::new(),
            }
        }
        MatchMode::Substring => find_all(hay, &w.chars)
            .into_iter()
            .map(|s| (s, s + w.chars.len()))
            .collect(),
        MatchMode::Word => find_all(hay, &w.chars)
            .into_iter()
            .map(|s| (s, s + w.chars.len()))
            .filter(|&(s, e)| {
                (s == 0 || !is_word_char(chars[s - 1]))
                    && (e == chars.len() || !is_word_char(chars[e]))
            })
            .collect(),
    }
}

enum Verdict {
    Pass,
    Drop,
}

/// Runs the moderation filters on `text`, rewriting it for masks.
fn moderate(
    rules: &Rules,
    text: &mut String,
    reasons: &mut Vec<String>,
    caps_hit: &mut bool,
) -> Verdict {
    // Banned words: all entries are looked at on the same text, then masked together, so two
    // overlapping words become one `***`. A single drop entry drops the message.
    if !rules.banned.is_empty() {
        let chars: Vec<char> = text.chars().collect();
        let folded: Vec<char> = chars.iter().map(|&c| fold_char(c)).collect();
        let mut spans = Vec::new();
        for w in &rules.banned {
            let s = word_spans(&chars, &folded, w);
            if s.is_empty() {
                continue;
            }
            if w.action == Treat::Drop {
                reasons.push("drop:banned_word".into());
                return Verdict::Drop;
            }
            spans.extend(s);
        }
        if !spans.is_empty() {
            *text = mask_spans(&chars, spans);
            reasons.push("mask:banned_word".into());
        }
    }
    if !rules.regex.is_empty() {
        let chars: Vec<char> = text.chars().collect();
        // Byte offsets from the regex engine → scalar indices.
        let mut byte_to_char = Vec::with_capacity(text.len() + 1);
        for (ci, c) in chars.iter().enumerate() {
            for _ in 0..c.len_utf8() {
                byte_to_char.push(ci);
            }
        }
        byte_to_char.push(chars.len());
        let mut spans = Vec::new();
        for r in &rules.regex {
            let mut found = false;
            for m in r.regex.find_iter(text) {
                if m.start() == m.end() {
                    continue;
                }
                found = true;
                if r.action == Treat::Drop {
                    break;
                }
                spans.push((byte_to_char[m.start()], byte_to_char[m.end()]));
            }
            if found && r.action == Treat::Drop {
                reasons.push("drop:regex".into());
                return Verdict::Drop;
            }
        }
        if !spans.is_empty() {
            *text = mask_spans(&chars, spans);
            reasons.push("mask:regex".into());
        }
    }
    if let Some(links) = rules.links.as_ref().filter(|l| l.enabled) {
        let chars: Vec<char> = text.chars().collect();
        let bad: Vec<(usize, usize)> = find_links(&chars)
            .into_iter()
            .filter(|l| !host_allowed(&l.host, &links.allow))
            .map(|l| (l.start, l.end))
            .collect();
        if !bad.is_empty() {
            match links.action {
                Treat::Drop => {
                    reasons.push("drop:link".into());
                    return Verdict::Drop;
                }
                Treat::Mask => {
                    *text = mask_spans(&chars, bad);
                    reasons.push("mask:link".into());
                }
            }
        }
    }
    if let Some(caps) = rules.caps.as_ref().filter(|c| c.enabled) {
        let chars: Vec<char> = text.chars().collect();
        let (upper, cased) = caps_counts(&chars);
        if cased >= caps.min_length
            && u64::from(upper) * 100 >= u64::from(caps.percent) * u64::from(cased)
        {
            *caps_hit = true;
            reasons.push("drop:caps".into());
            return Verdict::Drop;
        }
    }
    if let Some(e) = rules.emotes.as_ref().filter(|e| e.enabled) {
        let chars: Vec<char> = text.chars().collect();
        if emote_count(&chars) > e.max {
            reasons.push("drop:emote_limit".into());
            return Verdict::Drop;
        }
    }
    Verdict::Pass
}

/// Records `text` in the sender's history and says whether it is one repeat too many.
fn note_repeat(rep: &Repeat, user: &mut UserState, key: &str, now: u64) -> bool {
    let window = u64::from(rep.window_secs) * 1000;
    // Live entries: not older than the window, and not from the future (a clock that went back).
    user.recent.retain(|(t, _)| *t <= now && now - *t < window);
    let hash = fnv_hex(key);
    let seen = user.recent.iter().filter(|(_, h)| *h == hash).count() as u32;
    user.recent.push((now, hash));
    if user.recent.len() > MAX_RECENT {
        let cut = user.recent.len() - MAX_RECENT;
        user.recent.drain(..cut);
    }
    user.last_seen_ms = now;
    seen >= rep.max
}

/// `Some(remaining_ms)` while `last` is within `cooldown_ms` of `now`. A `last` in the future of
/// `now` (the clock moved back) counts as expired.
fn cooling(last: Option<u64>, cooldown_ms: u64, now: u64) -> Option<u64> {
    let last = last?;
    if cooldown_ms == 0 || last > now {
        return None;
    }
    let elapsed = now - last;
    (elapsed < cooldown_ms).then(|| cooldown_ms - elapsed)
}

fn run_command(rules: &Rules, ev: &Event, text: &str, state: &mut State, d: &mut Decision) {
    let first = text.split_whitespace().next().unwrap_or("");
    if !first.starts_with('!') {
        return;
    }
    let Some(&idx) = rules.names.get(&fold_string(first)) else {
        return;
    };
    let cmd = &rules.commands[idx];
    if ev.user.rank() < cmd.permission {
        d.reasons.push(format!("denied:permission:{}", cmd.trigger));
        return;
    }
    let uid = ev.user.key();
    let cs = state.commands.entry(cmd.key.clone()).or_default();
    // Forget per-user entries that have expired: that is exactly "no entry".
    if cmd.user_cooldown_ms > 0 {
        let now = ev.now_ms;
        let cd = cmd.user_cooldown_ms;
        cs.users.retain(|_, t| cooling(Some(*t), cd, now).is_some());
    } else {
        cs.users.clear();
    }
    if cooling(cs.last_ms, cmd.cooldown_ms, ev.now_ms).is_some() {
        d.reasons.push(format!("denied:cooldown:{}", cmd.trigger));
        return;
    }
    if cooling(cs.users.get(&uid).copied(), cmd.user_cooldown_ms, ev.now_ms).is_some() {
        d.reasons
            .push(format!("denied:user_cooldown:{}", cmd.trigger));
        return;
    }
    cs.last_ms = Some(ev.now_ms);
    if cmd.user_cooldown_ms > 0 {
        cs.users.insert(uid.clone(), ev.now_ms);
        evict(
            &mut cs.users,
            MAX_COOLDOWN_USERS,
            |t| *t,
            Some(uid.as_str()),
        );
    }
    d.reasons.push(format!("command:{}", cmd.trigger));
    emit(d, &cmd.action, "command", &cmd.trigger, &ev.user);
}

fn run_gift(rules: &Rules, ev: &Event, d: &mut Decision) {
    let Some((name, count)) = &ev.gift else {
        return;
    };
    let key = fold_string(name);
    // The highest satisfied tier for this gift wins; tiers are unique per gift.
    let best = rules
        .gifts
        .iter()
        .filter(|g| g.key == key && *count >= g.min_count)
        .max_by_key(|g| g.min_count);
    if let Some(g) = best {
        d.reasons.push(format!("gift:{}", g.name));
        emit(d, &g.action, "gift", &g.name, &ev.user);
    }
}

/// The evaluator. Pure: the same `(rules, event, state)` always gives the same `(decision, state)`.
pub fn evaluate(rules: &Rules, ev: &Event, mut state: State) -> (Decision, State) {
    let mut d = Decision {
        kind: match &ev.kind {
            Kind::Message => "message".into(),
            Kind::Gift => "gift".into(),
            Kind::Follow => "follow".into(),
            Kind::Like => "like".into(),
            Kind::Join => "join".into(),
            Kind::Unknown(k) => k.clone(),
        },
        drop: false,
        text: ev.text.clone(),
        reasons: Vec::new(),
        replies: Vec::new(),
        actions: Vec::new(),
        caps_violations: 0,
    };
    match &ev.kind {
        Kind::Unknown(_) => d.reasons.push("unknown_kind".into()),
        Kind::Follow | Kind::Like | Kind::Join => {}
        Kind::Gift => run_gift(rules, ev, &mut d),
        Kind::Message => {
            let uid = ev.user.key();
            let blank = ev.text.trim().is_empty();
            let mut caps_hit = false;
            let mut verdict = Verdict::Pass;
            if !blank {
                if ev.text.chars().take(MAX_SCAN_CHARS + 1).count() > MAX_SCAN_CHARS {
                    d.reasons.push("drop:too_long".into());
                    verdict = Verdict::Drop;
                } else {
                    let mut text = ev.text.clone();
                    verdict = moderate(rules, &mut text, &mut d.reasons, &mut caps_hit);
                    d.text = text;
                }
            }
            let mut dropped = matches!(verdict, Verdict::Drop);
            if caps_hit {
                let u = state.users.entry(uid.clone()).or_default();
                u.caps_violations = u.caps_violations.saturating_add(1);
                u.last_seen_ms = ev.now_ms;
            }
            if let Some(rep) = rules.repeat.as_ref().filter(|r| r.enabled && !blank) {
                let u = state.users.entry(uid.clone()).or_default();
                let over = note_repeat(rep, u, &repeat_key(&ev.text), ev.now_ms);
                if over && !dropped {
                    d.reasons.push("drop:repeat".into());
                    dropped = true;
                }
            }
            if let Some(u) = state.users.get(&uid) {
                d.caps_violations = u.caps_violations;
            }
            evict(
                &mut state.users,
                MAX_USERS,
                |u| u.last_seen_ms,
                Some(uid.as_str()),
            );
            d.drop = dropped;
            if !dropped && !blank {
                let text = d.text.clone();
                run_command(rules, ev, &text, &mut state, &mut d);
            }
        }
    }
    (d, state)
}
