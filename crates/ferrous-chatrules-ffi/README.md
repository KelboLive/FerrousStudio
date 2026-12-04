# ferrous-chatrules-ffi

TikTok **chat rules** for the Qt shell: moderation filters, `!commands` and gift triggers as **pure data plus a
deterministic evaluator**. C ABI (`cdylib` + `staticlib` + `rlib`), header `include/ferrous_chatrules.h`.

The shell already receives the room events (`ft_tiktok_poll_events`). It passes one event, with its own `now_ms`, and the
saved state; it gets back a decision (drop, masked text, replies, actions) and the **new state**, and applies them. The
crate has **no network, no clock reads, no engine and no randomness**: the same `(rules, event, state)` always gives the
same output, and the returned state is the only mutation. It builds and tests on Linux (no `ferrous-core`, no Windows API).
Dependencies: `regex`, `serde`, `serde_json`, `log`.

## Exports

| function | result |
| --- | --- |
| `ferrous_chatrules_abi_version()` | `0x10000` |
| `ferrous_chatrules_version_string()` | static string |
| `ferrous_chatrules_last_error()` | thread-local message; **not** cleared by success |
| `ferrous_chatrules_string_free(s)` | frees any string this library returned |
| `ferrous_chatrules_config_json(&out)` | the default rules (every filter present and off) |
| `ferrous_chatrules_validate_json(rules, &out)` | `{ ok, truncated, errors: [{ path, code, message }] }`; problems are **data**, the call returns 0 |
| `ferrous_chatrules_evaluate_json(rules, event, state, &out)` | the decision below |

| code | name | meaning |
| --- | --- | --- |
| `-1` | `E_INVALID` | null, empty (rules/event) or non-UTF-8 argument; null output pointer |
| `-5` | `E_MALFORMED` | `evaluate` only: rules/event/state is not JSON of the expected shape (the message names the field) |
| `-6` | `E_SCHEMA` | `evaluate` only: rules or state `schema` is not one this library reads |
| `-7` | `E_TOO_LARGE` | rules over 512 KiB, event over 16 KiB or state over 2 MiB |
| `-8` | `E_PANIC` | a panic was caught at the boundary |

`evaluate` is **lenient about individual rules**: a banned word, regex, command or gift that fails validation is skipped
and listed in the result's `warnings`, so one bad pattern a streamer saved never stops moderation. Only a rules
document that is not an object or has the wrong `schema` is an error. Validate on save; evaluate keeps working on whatever
is stored.

## Rules: `ferrous.chatrules/1`

```json
{
  "schema": "ferrous.chatrules/1",
  "filters": {
    "banned_words": [ { "text": "badword", "match": "word", "case_sensitive": false, "action": "mask" } ],
    "regex":        [ { "pattern": "\\d{7,}", "case_sensitive": false, "action": "drop" } ],
    "links":        { "enabled": true, "allow": ["twitch.tv", "tiktok.com"], "action": "drop" },
    "caps":         { "enabled": true, "min_length": 10, "percent": 70 },
    "emote_limit":  { "enabled": true, "max": 10 },
    "repeat":       { "enabled": true, "window_secs": 30, "max": 2 }
  },
  "commands": [
    { "trigger": "!airhorn", "aliases": ["!horn"], "permission": "subscriber",
      "cooldown_secs": 20, "per_user_cooldown_secs": 60,
      "action": { "type": "play_sound", "pad": "pad-airhorn" } }
  ],
  "gifts": [
    { "gift": "Rose", "min_count": 10, "action": { "type": "switch_scene", "scene": "Party" } }
  ]
}
```

Unknown members are ignored. Every filter member is optional; defaults are in `config_json()`.

| member | rule |
| --- | --- |
| `banned_words[]` (≤ 500) | `text` 1-64 chars; `match` `word` (default), `substring` or `exact`; `case_sensitive` default false; `action` `mask` (default) or `drop` |
| `regex[]` (≤ 16) | `pattern` ≤ 200 chars, must compile within the limits below and must **not match the empty string**; `case_sensitive` default false; `action` `mask` (default) or `drop` |
| `links` | `allow` ≤ 64 domains (`twitch.tv`, `*.twitch.tv` and `.twitch.tv` all mean the domain and its subdomains); `action` `drop` (default) or `mask` |
| `caps` | `min_length` 1-1024 (default 10), `percent` 1-100 (default 70) |
| `emote_limit` | `max` 0-1024 (default 10) |
| `repeat` | `window_secs` 1-3600 (default 30), `max` 1-10 (default 2) |
| `commands[]` (≤ 200) | `trigger` `!` + 1-31 letters/digits/`_`/`-` (case-insensitive; **`!help` and `!rules` are reserved**); `aliases` ≤ 8, same shape; `permission` `everyone` (default), `follower`, `subscriber`, `moderator`, `broadcaster`; `cooldown_secs`/`per_user_cooldown_secs` 0-86400 (default 0, negative is an error); `action` required |
| `gifts[]` (≤ 200) | `gift` name (case-insensitive), `min_count` 1-1,000,000 (default 1), `action` required; the same gift + `min_count` twice is an error |

**Actions** (a tagged union over capabilities the app already has; every parameter must be present and non-empty):

| `type` | parameters | maps to |
| --- | --- | --- |
| `play_sound` | `pad` (a Soundboard pad **id**) | `HotkeyAction::PlaySound { pad }` |
| `switch_scene` | `scene` (scene name) | `HotkeyAction::SwitchScene { scene }` / `ferrous_scene_set_current` |
| `reply` | `text` ≤ 300 chars; `{user}` is replaced by the sender's name | a chat message (see "What the TikTok dock still needs") |
| `start_stop` | `output` `recording`, `streaming`, `replay` or `vcam`; `mode` `toggle` (default), `start` or `stop` | `ToggleRecording` / `ToggleStreaming` / `ToggleReplayBuffer`, or `ferrous_record_*`, `ferrous_stream_*`, `ferrous_replay_*`, `ferrous_vcam_*` |
| `clear_chat` | none | the dock clears its own list |
| `none` | none | nothing (the command still runs, logs and starts its cooldown) |

`validate_json` error codes: `malformed_json`, `type`, `missing`, `schema`, `empty`, `too_long`, `too_many`, `range`,
`bad_match`, `bad_action`, `bad_permission`, `bad_output`, `bad_mode`, `bad_domain`, `invalid_trigger`,
`reserved_trigger`, `duplicate_trigger` (a trigger or alias used twice, anywhere, case-insensitively, including an
alias equal to its own trigger), `duplicate_gift`, `regex_invalid`, `regex_too_large`, `regex_matches_empty`. When a
command has a collision the **first definition keeps its names** and the later command is skipped as a whole.

## Evaluating an event

```
evaluate_json(rules, event, state) -> decision
```

**Event**

```json
{ "kind": "message|gift|follow|like|join",
  "user": { "id": "7001", "name": "Ann", "roles": ["follower", "subscriber", "moderator", "broadcaster"] },
  "text": "!airhorn",
  "gift": { "name": "Rose", "count": 10 },
  "now_ms": 1796350059005 }
```

`now_ms` is the shell's wall clock in milliseconds and is **required** for the known kinds. `user.id` may be a string or an
integer; with no id the name is the history key. Roles are matched case-insensitively; unknown roles are ignored. An
unknown `kind` is not an error: it returns an empty decision with the reason `unknown_kind` and the state untouched
(forward-compatible with new TikTok event types). `follow`, `like` and `join` have no rules yet and return an empty decision.

**Decision**

```json
{ "kind": "message", "drop": false, "text": "possibly *** masked",
  "reasons": ["mask:banned_word", "command:!airhorn"],
  "replies": [ { "text": "Hi Ann!", "source": "command", "trigger": "!hi", "user": { "id": "7001", "name": "Ann" } } ],
  "actions": [ { "type": "play_sound", "pad": "pad-airhorn", "hotkey": { "action": "play_sound", "pad": "pad-airhorn" },
                 "source": "command", "trigger": "!airhorn", "user": { "id": "7001", "name": "Ann" } } ],
  "warnings": [ { "path": "filters.regex[1].pattern", "code": "regex_invalid", "message": "..." } ],
  "counters": { "caps_violations": 3 },
  "state": { ... } }
```

* `drop`: hide the message. `text`: the text to show (masked); when `drop` is true it is the text as far as moderation
  got, for a moderator view.
* `reasons` (stable codes): `mask:banned_word|regex|link`, `drop:banned_word|regex|link|caps|emote_limit|repeat|too_long`,
  `command:<trigger>`, `denied:permission|cooldown|user_cooldown:<trigger>`, `gift:<gift>`, `unknown_kind`.
* `actions`: everything except `reply`, in order. `hotkey` is the `HotkeyAction` JSON (`{"action": ...}`) the shell's hotkey
  dispatcher already understands, or `null` where the capability has no hotkey form (`vcam`, explicit `start`/`stop`,
  `clear_chat`). `replies`: the `reply` actions.
* `counters.caps_violations`: this user's running count of caps drops (informational: use it to time someone out).

### Evaluation order

For a **message**:

1. **Moderation filters**, in this fixed order, each on the text as the earlier ones left it: banned words → regex → links →
   caps → emote limit. A filter that **masks** rewrites the text and moderation continues; the first filter that **drops**
   ends moderation (later filters do not run, `reasons` names only it).
2. **Repeat**: the message is recorded in the sender's history **always** (even if step 1 dropped it, and judged on the
   original text), and dropped if the sender already sent it `max` times in the window, unless step 1 already dropped it.
3. **Command match**, only if the message is **not dropped**: the first word, case-insensitively and exactly, against
   every trigger and alias, **on the masked text**; then permission → global cooldown → per-user cooldown. Only a command
   that runs records its use. A dropped message never runs a command and never starts a cooldown.

For a **gift**: the gift triggers only (chat moderation and commands do not apply). Among the rules for that gift (name
compared case-insensitively) whose `min_count` the count reaches, the one with the **highest** `min_count` fires, so 10
roses play the 10-rose rule and not also the 1-rose one. Gifts have no cooldown; for combo gifts pass the event once the
streak is done (`FT_TIKTOK_EVENT_FLAG_STREAK_DONE`) or every combo tick will fire.

### Moderation semantics

* **Matching** is by Unicode scalar value. Case-insensitive means *simple folding*: each scalar is lowercased when that
  gives exactly one scalar (so `ПЛОХО` matches `плохо`; `İ` and `ß` fold to themselves), so indices in the folded text are
  indices in the original.
* **word**: the match must not touch a word character on either side; a word character is any Unicode letter or digit, or
  `_`. So `bad` is in `😀bad😀` and `«bad»` but not in `badge`, `bad1` or `неплохо` (for `плохо`). **substring**: anywhere.
  **exact**: the whole message, ignoring surrounding whitespace. Search is linear (Knuth-Morris-Pratt).
* **Masking** replaces each matched span with the fixed string `***` (always three, whatever the length, so the word's length is
  not revealed), merges overlapping or touching spans into one, and **keeps the rest of the text** exactly.
* **Caps**: the letters that have a case are counted; the message is dropped when there are at least `min_length` of them and
  the uppercase share is at least `percent` (integer arithmetic, `upper*100 >= percent*cased`). Caseless scripts, digits,
  punctuation and emoji count in neither.
* **Emote limit**: counted by Unicode scalar value, not grapheme: every emoji scalar (the ranges in `text.rs`) plus every
  TikTok bracket code `[name]` (1-24 letters/digits/`_`/`-`) once. Joiners (U+200D), variation selectors (U+FE0F) and skin-tone
  modifiers are free, so a family emoji is its three people and a flag is its two regional indicators. Dropped when the count is
  **over** `max`.
* **Repeat**: the text is case-folded, whitespace-collapsed and trimmed, then hashed (FNV-1a 64). An entry is live while
  `now - ts < window_secs * 1000` and `ts <= now`. The `max + 1`-th identical message in the window is dropped; the
  sender's history is per user and bounded.
* **Links** use a bounded single-pass extractor, never a regular expression. The text is split into tokens at whitespace and
  `, ; | " ' ` < > ( ) { }`. Inside a token zero-width characters are ignored, ideographic and fullwidth full stops read as `.`,
  everything is lowercased, unbalanced `[`/`]` and trailing `. : ! ? * ~` are stripped. A token is a link when it
  (a) contains `://` and the scheme before it ends in `http`, `https`, `ftp`, `ftps`, `ws` or `wss` (so `lookhttps://x.com` is
  one: chat clients auto-link it), the host being the authority after the last `@`, minus the port; or (b) starts with `www.`;
  or (c) is a bare `host[/path]` with no `@` (an e-mail address is not a link) whose host has two or more labels and a last
  label in the TLD list in `text.rs` (`com`, `net`, `tv`, `gg`, `io`, ...), starting with `xn--`, or a dotted IPv4 address.
  Bare-name detection is a deliberate heuristic: `hello.world` and `e.g.` are not links.
* **Allow-list**: the host must equal an allowed domain or end in `.` + an allowed domain. `evil.twitch.tv.evil.com`,
  `nottwitch.tv`, `twitch.tv@evil.com` and `evil.com/twitch.tv` are **not** allowed. Hosts are compared as written: punycode
  (`xn--...`) is never decoded and a Cyrillic look-alike letter is a different host, so neither matches an allowed domain.
* A message over **1024 Unicode scalar values** is dropped unscanned (`drop:too_long`). Chat is capped far below that; the
  cap bounds what any filter, regex included, can be asked to scan.

### State

Opaque to the shell: **store the text the previous call returned and pass it to the next.** `"{}"`, `""` and `"null"` are a
fresh state; a state with another `schema` is `E_SCHEMA`, a damaged one `E_MALFORMED`.

```json
{ "schema": "ferrous.chatrules.state/1",
  "commands": { "!airhorn": { "last_ms": 1796350059005, "users": { "7001": 1796350059005 } } },
  "users":    { "7001": { "last_seen_ms": 1796350059005, "recent": [[1796350059005, "9f3a0c2b7d41e855"]], "caps_violations": 3 } } }
```

* `commands.<folded trigger>.last_ms` is the last global use; `.users` the last use per user (kept only while the per-user
  cooldown has not elapsed, and only for commands that have one). Aliases share their command's entry.
* `users.<id>.recent` is the repeat history, `[timestamp, hash]`, at most 16 entries per user; `caps_violations` the counter.
* Bounded: at most 1024 users (the least recently seen is forgotten first, never the sender) and 1024 cooldown users per
  command, so the state stays well under the 2 MiB input limit.
* **Persisting**: keep it in memory for a session; write it with the dock's settings (atomically, like the other config) if
  cooldowns should survive a restart. It is safe to drop: a lost state only resets cooldowns and repeat history. Never edit
  it by hand; it is not secret but it does contain user ids.
* **Clock**: pass wall-clock milliseconds. A recorded time in the *future* of `now_ms` (the clock moved back) counts as expired,
  so a clock change never locks a command out.
* The shell calls `evaluate` for one event at a time, in arrival order; threads must serialise calls that share a state.

## Security limits

| limit | value |
| --- | --- |
| rules / event / state text | 512 KiB / 16 KiB / 2 MiB (`E_TOO_LARGE`) |
| banned words / regex / allow-list / commands / aliases per command / gifts | 500 / 16 / 64 / 200 / 8 / 200 |
| pattern length, banned-word length, trigger length | 200, 64, 32 characters |
| message scanned | 1024 scalars, longer is dropped (`drop:too_long`) |
| regex compiled size (`size_limit`) | 64 KiB |
| regex lazy-DFA cache (`dfa_size_limit`) | 256 KiB |
| regex nesting (`nest_limit`) | 32 |
| remembered messages per user / users / cooldown users per command | 16 / 1024 / 1024 |
| validation errors reported | 100 (`truncated: true`) |

**User regular expressions** are compiled with `regex::RegexBuilder` under the three limits above. The `regex` crate is a
finite-automaton engine: matching is linear in the text, with no backtracking, no look-around and no backreferences (those
are rejected at validation as `regex_invalid`). So `(a+)+$`, `(a*)*b` and friends neither spin nor blow the stack; patterns
that would compile to something huge (`\p{L}{1000}`, `(\pL{200}){200}`) are `regex_too_large`; patterns that match the
empty string are refused. The text a regex can ever see is the 1024-scalar capped message. A test runs nine classic
catastrophic patterns against a 1000-character near-miss and asserts each finishes in well under two seconds.
Regexes are compiled once per distinct rules text (a one-entry per-thread cache), not per event. Nothing in this crate
allocates or loops in proportion to anything but the (bounded) input.

## Qt recipe

The real exports to call (all from `ferrous.h` / `ferrous_tiktok.h`):

```
ft_tiktok_poll_events(handle, events, max)        -> FtTikTokEvent[]  (kind FT_TIKTOK_EVENT_ROOM, room_kind FT_TIKTOK_ROOM_CHAT / _GIFT / _FOLLOW / _LIKE / _JOIN)
ferrous_chatrules_evaluate_json(rules, event, state, &out)
```

1. Load rules once (`config_json()` for a new profile), edit them in the dock, **`validate_json` on every save** and show
   `errors[].path/message`; store the rules text with the profile.
2. For each room event build the JSON event: `kind` from `room_kind` (`FT_TIKTOK_ROOM_CHAT` → `"message"` with `text`,
   `FT_TIKTOK_ROOM_GIFT` → `"gift"` with `gift_name`/`count`, `_FOLLOW` → `"follow"`, `_LIKE`, `_JOIN`; anything else not at all or
   as is: unknown kinds are harmless), `user` from `user_handle`/`user_nickname`, and `now_ms` from the wall clock. Call
   `evaluate_json`, **replace the stored state with `state`**, free the string.
3. Apply the decision: hide or show the line (`drop`, `text`), then each `action`:
   * `play_sound` / `switch_scene` / `start_stop` toggle: hand `action.hotkey` to the same dispatcher the global hotkeys use
     (`HotkeyAction`), so there is one implementation of each;
   * `switch_scene` directly: resolve the scene name to an index from `ferrous_engine_collection_json` and call
     `ferrous_scene_set_current(engine, index)`;
   * `start_stop` with `mode` `start`/`stop`, or `vcam`: `ferrous_record_start`/`ferrous_record_stop`,
     `ferrous_stream_start`/`ferrous_stream_stop`, `ferrous_replay_start`/`ferrous_replay_stop` (+ `ferrous_replay_save`),
     `ferrous_vcam_start`/`ferrous_vcam_stop` (a `toggle` of `vcam` has no hotkey: read the status and call the matching one);
   * `clear_chat`: clear the chat model.
   Send each `replies[].text` to the chat (see below).
4. Moderator views can show `reasons` and the original text for dropped lines.

### What the TikTok dock still needs

Found while mapping the actions onto the real exports:

* **No send-chat export.** `ferrous_tiktok.h` has `connect_chat`, `disconnect_chat` and `poll_events` but nothing that posts a
  message, and the `ferrous-tiktok` service only reads the room. `reply` actions therefore can only be shown locally until
  a send path exists (TikTok's chat API needs the streamer's session).
* **No Soundboard C ABI.** `play_sound` maps to `HotkeyAction::PlaySound`, and the engine has `soundboard().play(pad)`, but
  `ferrous.h` exports no pad-play function; the shell reaches it through the hotkey dispatcher or a new export.
* **Chat events carry no user id or roles.** `FtTikTokEvent` has `user_handle` and `user_nickname`, but the `Viewer` that
  `ferrous-tiktok` decodes also has the numeric id and the `moderator`, `subscriber` and `follower` flags, which the C event
  drops. Until they are exported, every chatter is `everyone` (use `user_handle` as `user.id`), so any non-`everyone`
  permission can never be satisfied except by the broadcaster, whom the shell can recognise itself and mark with
  `"roles": ["broadcaster"]`.
* Gift combos: only pass the final tick of a streak (`FT_TIKTOK_EVENT_FLAG_STREAK_DONE`).
* A rules editor, the per-gift and per-command UI, and persisting rules and state in the profile.
* Cross-checking that a `pad` id exists in the Soundboard and a `scene` exists in the collection (this crate does not know
  either; run the check where both are available).

## Header

```
cd crates/ferrous-chatrules-ffi
cbindgen --config cbindgen.toml --crate ferrous-chatrules-ffi --output include/ferrous_chatrules.h
```

`tests/header.rs` (unix) compiles `smoke.c` as C11 and `smoke.cpp` as C++17 with `-Wall -Wextra -Wpedantic -Werror` and runs
them; `tests/header/check.bat` does the same with MSVC.

## Tests

```
cargo test -p ferrous-chatrules-ffi
cargo clippy -p ferrous-chatrules-ffi --all-targets
cargo fmt -p ferrous-chatrules-ffi -- --check
crates\ferrous-chatrules-ffi\tests\header\check.bat
```
