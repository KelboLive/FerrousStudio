# ferrous-hotkeys-ffi

The hotkey **model** for the Qt shell, behind a C ABI: parsing and normalising key chords,
validating them, finding conflicts between bindings, and deciding which actions a key event
triggers. Portable Rust only: no engine, no Win32, no OS registration. It builds and tests on
Linux.

**What this crate does not do.** It never registers a hotkey with the OS and never sees a global key
event. The shell does that (`RegisterHotKey`, or the `global-hotkey` crate the egui shell uses), then
asks this crate what a chord *means*. The crate keeps no state; every call is a pure function of its
arguments.

Output is `cdylib` (`ferrous_hotkeys_ffi.dll`), `staticlib` and `rlib`. Header:
`include/ferrous_hotkeys.h`.

## The rule that shaped it

`settings.hotkeys[].keys` is persisted user data. The egui shell parses it with
`global_hotkey::hotkey::HotKey::from_str(keys.replace(' ', ""))` (`app/src/hotkeys.rs::parse`).
`keys::parse_egui` is a port of that algorithm and its key table, checked against the real crate by
differential tests; `keys::parse` is that parser plus a few Qt spellings. **Whatever egui accepts,
this crate parses to the same modifiers and key**, including odd strings it should arguably have
rejected (`Ctrl+Ctrl+R`). Where this crate is stricter it says so in `validate`, in a field the
shell may choose to show, never by failing `format`, `match` or `conflicts` on a binding the user
already has. Tightening is for new input in the Settings window only.

## API

Conventions as in the other `ferrous-*-ffi` crates: functions returning `int32_t` return `0` or a
negative `FERROUS_HOTKEYS_E_*` code with the reason in `ferrous_hotkeys_last_error()`; strings out are
Rust-owned and freed with `ferrous_hotkeys_string_free`; strings in are NUL-terminated UTF-8; no
panic crosses the ABI; every `out` pointer is set to null first. All JSON is compact UTF-8.

| Function | Purpose |
| --- | --- |
| `uint32_t ferrous_hotkeys_abi_version(void)` | `0x00010000`. Refuse a mismatch. |
| `const char *ferrous_hotkeys_version_string(void)` | Static, do not free. |
| `const char *ferrous_hotkeys_last_error(void)` | Thread-local; valid until the next call on that thread; **a success does not clear it**. |
| `void ferrous_hotkeys_string_free(char *)` | Frees any returned string; null is fine. |
| `ferrous_hotkeys_actions_json(&out)` | The action catalog. |
| `ferrous_hotkeys_format(chord, &out)` | Normalise a chord (text or `{modifiers,key}` JSON). |
| `ferrous_hotkeys_validate(chord, &out)` | Normalise plus errors and warnings, as data. |
| `ferrous_hotkeys_conflicts_json(bindings, pads_or_null, &out)` | Duplicates, repeated actions, reserved chords, pad collisions. |
| `ferrous_hotkeys_match(event, bindings, pads_or_null, &out)` | Actions a key event triggers. |
| `ferrous_hotkeys_defaults_json(&out)` | Shipping defaults as `settings.hotkeys` entries. |

Error codes: `OK 0`, `E_INVALID -1` (null, non-UTF-8, empty where text is required, malformed JSON,
a chord `format` cannot produce, an unknown event key), `E_TOO_LARGE -2` (input over 1 MiB, or more
than 4096 rows), `E_PANIC -3`.

### Action catalog: `ferrous_hotkeys_actions_json`

`{ "schema": "ferrous.hotkeys.actions/1", "actions": [ ... ] }`, one entry per `HotkeyAction`
variant, in declaration order:

```json
{ "id": "switch_scene", "label": "Switch to Scene", "has_params": true,
  "params": [ { "name": "scene", "kind": "scene" } ], "scope": "global",
  "listed_in_settings": true, "bound_from": "settings",
  "template": { "action": "switch_scene", "scene": "" } }
```

* `id` is the serde `"action"` tag (`rename_all = "snake_case"`). A binding row is
  `{ "keys": "...", ...template }`, which is exactly how `Hotkey` serialises (`#[serde(flatten)]`),
  so the shell can round-trip `settings.hotkeys` verbatim: take rows from settings, edit `keys`,
  write them back, and this crate never reshapes them.
* `label` is `HotkeyAction::label()`.
* `params[].kind` tells the shell which picker to offer: `scene`, `source`, `mixer_channel`,
  `soundboard_pad`.
* `scope` is `"global"` for every action. All bindings go through the same `GlobalHotKeyManager`
  (`Hotkeys::sync`), so none is in-app only. The field exists so a future in-app-only action is
  data, not a code change.
* `listed_in_settings` is `HotkeyAction::all()`; `PlaySound` is `false` and `bound_from` is
  `"soundboard_pad"`: it is bound from the pad in the Soundboard dock and merged into the list
  before registration.
* `template` is `HotkeyAction::all()`'s entry when there is one (so `toggle_mute` carries
  `"channel": "Mic/Aux"`), otherwise an empty-parameter sample.

Parity is enforced: an exhaustive `match` on `HotkeyAction` (`variant_index`) stops this crate
compiling when a variant is added, and tests check each variant appears exactly once and every
entry deserialises into the real enum.

### Chords: `format` and `validate`

`format` returns the normalised chord:

```json
{ "modifiers": ["ctrl", "shift"], "key": "f9", "canonical": "Ctrl+Shift+F9" }
```

`chord` is user text (`"ctrl + shift + f9"`) or a JSON object `{ "modifiers": [...], "key": "..." }`
(what a Qt key handler builds; extra fields such as `canonical` are ignored, so the output of
`format` is a valid input). `format` of something that is not a chord fails with `E_INVALID` and the
message in `last_error`. It does **not** apply the reserved or Windows-registrability rules: those
are validation.

`validate` always returns `0` for text (an empty string is the `empty` result; null is `E_INVALID`):

```json
{ "valid": false, "normalized": { ... } | null,
  "errors":   [ { "code": "reserved", "message": "..." } ],
  "warnings": [ { "code": "bare_typing_key", "message": "..." } ] }
```

`normalized` is present whenever the text parsed, even if it has errors (a reserved chord still has a
canonical form). Codes and messages are stable and covered by tests.

| Errors (`valid: false`) | Cause |
| --- | --- |
| `empty` | Nothing, or only spaces. |
| `empty_token` | `Ctrl+`, `Ctrl++R`, `+R`. Write `Equal` or `NumpadAdd` for the plus key. |
| `unknown_key` | A token that is neither modifier nor key. |
| `modifier_only` | `Ctrl`, `Ctrl+Shift`. |
| `modifier_after_key` | `R+Ctrl`. |
| `multiple_keys` | `Ctrl+R+S`. |
| `too_long` | Over 1024 characters. |
| `reserved` | See below. |
| `unsupported_key` | Parses in egui, but the key has no Windows virtual-key code, so registration fails ("Unknown VKCode"). |

| Warnings (`valid` unaffected) | Cause |
| --- | --- |
| `duplicate_modifier` | `Ctrl+Ctrl+R`: counts once. |
| `bare_typing_key` | A letter, digit, punctuation, Space, Enter, Tab, Backspace, Escape, arrows, Home/End/PageUp/PageDown, Insert or Delete with no modifier: would be taken from every other app. |
| `system_shortcut` | `Alt+F4`, `Alt+Tab`, `Ctrl+Shift+Esc`, `Ctrl+Esc`: Windows uses it too. |

**Reserved combinations** (errors): `Ctrl+Alt+Delete` (the secure attention sequence) and `Meta+L`
(lock). These are the two the egui source and the OS refuse; the list is short on purpose and lives
in `keys::reserved`.

"Too many modifiers" cannot occur: there are four modifiers, a repeated one is a warning, and
`Ctrl+Shift+Alt+Meta+F9` is accepted by egui and by Windows, so it is valid here.

### Canonical chord grammar

```
chord      = [ modifier "+" ]* key
modifier   = "Ctrl" | "Shift" | "Alt" | "Meta"            (written in this order)
key        = a letter "A".."Z" | a digit "0".."9" | "F1".."F24" | a W3C code name
             ("Space", "Enter", "ArrowUp", "Numpad1", "Backquote", "MediaPlayPause", ...)
```

Output is always `Ctrl+Shift+Alt+Meta+Key`, one `+` between parts, no spaces. **Input** is the egui
grammar: tokens split on `+`, ASCII spaces removed, each token trimmed and matched case-insensitively.

* Modifiers: `Ctrl`/`Control`, `Shift`, `Alt`/`Option`, `Meta`/`Command`/`Cmd`/`Super`,
  `CmdOrCtrl`/`CommandOrControl`/`CommandOrCtrl`/`CmdOrControl` (Ctrl on Windows), plus `Win`/`Windows`
  (Qt-style, **an addition**).
* Keys: the whole `global-hotkey` 0.10 table (216 keys, of which 139 have a Windows virtual-key code: `A`..`Z` or `KeyA`, `0`..`9` or `Digit0`,
  `F1`..`F24`, `Numpad0`.., `Space`, `Enter`, `Escape`/`Esc`, `ArrowUp`, `PageDown`, `Backquote`/`` ` ``,
  `Minus`/`-`, `Equal`/`=`, media and volume keys, ...), plus the Qt spellings below.
* A single token is a key (`F9`, `Space`).

`key` in the JSON is the canonical name lower-cased: `r`, `5`, `f9`, `arrowup`, `numpad1`,
`mediaplaypause`. It is stable and is what `match` expects back. Canonical names (the `canonical`
field) are the W3C code names without the `Key`/`Digit` prefix, and every one parses in egui.

### Qt key mapping

Key capture is the shell's job. Build `{ "modifiers": [...], "key": "..." }` from the key event and
pass it to `format` (or to `match` as the event). The name the shell must produce:

| Qt | `key` string |
| --- | --- |
| `Qt::Key_A`..`Key_Z` | `a`..`z` (from `QKeyEvent::key()`, not `text()`, so Shift and layout do not change it) |
| `Qt::Key_0`..`Key_9` | `0`..`9` (without `Qt::KeypadModifier`) |
| `Qt::Key_F1`..`Key_F35` | `f1`..`f24` (F25..F35 have no Windows code: the shell must not offer them) |
| `Qt::Key_Space`, `Key_Tab`, `Key_Backspace`, `Key_Escape` | `space`, `tab`, `backspace`, `escape` (`esc` accepted) |
| `Qt::Key_Return`, `Key_Enter` | `enter` (`return` accepted) |
| `Qt::Key_Delete`, `Key_Insert` | `delete`, `insert` (`del`, `ins` accepted) |
| `Qt::Key_Home`, `Key_End`, `Key_PageUp`, `Key_PageDown` | `home`, `end`, `pageup`, `pagedown` (`pgup`, `pgdown`, `pgdn` accepted) |
| `Qt::Key_Up/Down/Left/Right` | `arrowup`, `arrowdown`, `arrowleft`, `arrowright` (`up`.. accepted) |
| `Qt::Key_QuoteLeft` | `backquote` |
| `Qt::Key_Minus`, `Key_Equal` | `minus`, `equal` |
| `Qt::Key_BracketLeft/Right`, `Key_Backslash` | `bracketleft`, `bracketright`, `backslash` |
| `Qt::Key_Semicolon`, `Key_Apostrophe`, `Key_Comma`, `Key_Period`, `Key_Slash` | `semicolon`, `quote`, `comma`, `period`, `slash` |
| `Qt::Key_Print`, `Key_ScrollLock`, `Key_Pause` | `printscreen` (`print` accepted), `scrolllock`, `pause` |
| `Qt::Key_CapsLock`, `Key_NumLock` | `capslock`, `numlock` |
| `Qt::Key_Menu` | `contextmenu` (`menu` accepted) |
| `Qt::Key_MediaPlay`, `Key_MediaTogglePlayPause`, `Key_MediaStop`, `Key_MediaNext`, `Key_MediaPrevious` | `mediaplaypause`, `mediaplaypause`, `mediastop`, `mediatracknext` (`medianext`), `mediatrackprevious` (`mediaprevious`) |
| `Qt::Key_VolumeUp/Down/Mute` | `audiovolumeup`, `audiovolumedown`, `audiovolumemute` (`volumeup`... accepted) |
| `Qt::Key_Back/Forward/Refresh/HomePage/Favorites/Search` | `browserback`, `browserforward`, `browserrefresh`, `browserhome`, `browserfavorites`, `browsersearch` |
| Numpad: a key event with `Qt::KeypadModifier` | `numpad0`..`numpad9`, `numpadadd`, `numpadsubtract`, `numpadmultiply`, `numpaddivide`, `numpaddecimal`, `numpadenter`, `numpadequal` |
| `Qt::ShiftModifier`, `ControlModifier`, `AltModifier`, `MetaModifier` | `shift`, `ctrl`, `alt`, `meta` |

Qt reports the numpad as the same `Qt::Key` as the main block plus `Qt::KeypadModifier`, and
`QKeySequence::toString()` drops that distinction: **do not capture from a `QKeySequence` string if
the numpad matters**; capture from the event. `Qt::Key_Meta` is the Windows key. A modifier pressed
alone is never a key (`modifier_only`); the capture widget should wait for the non-modifier key.

`QKeySequence::PortableText` strings (`Ctrl+Return`, `Ctrl+Esc`, `Ctrl+PgUp`, `Ctrl+Up`, `Ctrl+Del`,
`Ctrl+Meta+Q`) parse as they are; `QKeySequence` can write several chords (`"Ctrl+A, Ctrl+B"`) and a
comma-separated list is **not** a chord here (`Ctrl+A,Ctrl+B` is `unknown_key`).

### Conflicts: `ferrous_hotkeys_conflicts_json(bindings_json, pads_json, &out)`

`bindings_json` is exactly `settings.hotkeys`: an array of `{ "keys": "...", "action": "...", ... }`.
`pads_json` is null or empty for none, or the Soundboard pad hotkeys, as either shape (mixed is fine):

* the pads as stored, `[ { "id": "pad-1", "hotkey": "Ctrl+1", ... } ]` (other fields ignored; an
  empty `hotkey` is "no hotkey" and skipped), or
* rows like `bindings_json`, `[ { "keys": "Ctrl+1", "action": "play_sound", "pad": "pad-1" } ]`.

Result:

```json
{ "schema": "ferrous.hotkeys.conflicts/1", "ok": false,
  "problems": [ { "kind": "duplicate_chord", "severity": "error", "message": "...",
                  "chord": "Ctrl+F9",
                  "rows": [ { "source": "hotkeys", "index": 0 }, { "source": "hotkeys", "index": 1 } ] } ],
  "rows": [ { "source": "hotkeys", "index": 0, "canonical": "Ctrl+F9", "status": "error" } ] }
```

`index` is the position in that source's array, `source` is `"hotkeys"` or `"pads"`. `rows` has one
entry per input row for highlighting: `status` is `ok`, `warning`, `error` or `unbound` (empty keys:
the egui shell skips these, so they are not an error). `ok` is false when any problem is an error.

| Kind | Severity | Rule |
| --- | --- | --- |
| `bad_row` | error | The row is not a hotkey (unknown `action`, missing parameter, not an object). |
| `invalid_keys` | error | The keys text does not parse. |
| `reserved` | error | `Ctrl+Alt+Delete`, `Meta+L`. |
| `unsupported_key` | error | Key Windows cannot register. |
| `duplicate_chord` | error | Two rows with the same chord *after normalisation* (`ctrl + f9` equals `Ctrl+F9`). Only the first can be registered; the OS refuses the second ("already registered"). |
| `pad_collision` | error | As `duplicate_chord`, where at least one row is from `pads`. |
| `same_action` | warning | The same action (all parameters equal) on two or more *different* chords. Allowed: each works. Identical chords are reported as `duplicate_chord` only. |
| `duplicate_modifier`, `bare_typing_key`, `system_shortcut` | warning | As in `validate`. |

Two **different** actions on one chord is `duplicate_chord`. A pad bound both on the pad and as a
`play_sound` row is a `pad_collision`.

### Matching: `ferrous_hotkeys_match(event_json, bindings_json, pads_json, &out)`

`event_json` is the normalised event: `{ "modifiers": ["ctrl","shift"], "key": "r", "pressed": true }`.
`modifiers` may be omitted; names are case-insensitive and any alias `format` accepts works;
`key` is any key name (`"r"`, `"KeyR"`, `"Return"`). `bindings_json` and `pads_json` are as above.

```json
{ "schema": "ferrous.hotkeys.match/1",
  "chord": { "modifiers": ["ctrl","shift"], "key": "r", "canonical": "Ctrl+Shift+R" },
  "pressed":  [ { "source": "hotkeys", "index": 0, "keys": "Ctrl+Shift+R",
                  "action": { "action": "toggle_recording" }, "shadowed": false } ],
  "released": [] }
```

* A **press** event fills `pressed`, a **release** `released`; the other is empty. egui reports both
  (`poll_with_release`): the shell calls this once per OS event and acts on what comes back.
  Soundboard *Hold* pads play on `pressed` and stop on `released`; every other action acts on
  `pressed` only. The crate does not know the pad mode: the shell looks it up by the action's `pad`.
* **Modifiers match exactly**: `Ctrl+R` does not match an event with Ctrl+Shift+R. That is how the
  OS registers them (the id is modifiers plus code).
* Rows with empty or unparseable keys, and rows that are not valid hotkeys, never match.
* A chord bound twice matches twice; every match after the first has `"shadowed": true`, because
  the OS only registered the first. Act on the entries where `shadowed` is false.
* The `action` object is the serde form of `HotkeyAction`, ready to hand to the same dispatch the
  egui shell uses (`perform`).
* If the OS delivers an event you did not register (a modifier chord Qt decodes differently), it
  simply matches nothing.

This is also the in-app path: a `QShortcut` or `keyPressEvent` can call `match` too.

### Defaults: `ferrous_hotkeys_defaults_json`

Returns a JSON array of `settings.hotkeys` entries. **Today it is `[]`.** `Settings::default().hotkeys`
is empty and the egui shell registers nothing until the user binds something; this crate does not
invent defaults. The function runs the shipped list through the same conflict check before
returning and fails with `E_INVALID` if it is not clean, so adding defaults later is a one-place
change that cannot ship a bad one.

## Divergences from egui

* **Reserved combinations are a validation rule, not an egui parse rule.** egui parses
  `Ctrl+Alt+Delete` fine and then fails at `register`, producing a toast. Here `validate` and
  `conflicts` flag it up front; `format` and `match` still parse it.
* **Windows registrability** (`unsupported_key`) is also up front: egui discovers it at `register`.
  Keys outside the Windows table (`F25`..`F35`, the side-specific modifier keys such as
  `ControlLeft`, `Fn`, `Power`, `Lang1`, `Hyper`, `Turbo`, `Super` as a key, ...) parse but do not
  validate. The table is the one in `global-hotkey` 0.10.0
  (`key_to_vk`), the version in `Cargo.lock`.
* **Duplicate modifiers** (`Ctrl+Ctrl+R`) are accepted, as egui does, with a warning.
* **No "too many modifiers" error**: egui has no limit, there are only four, and all four together
  register fine.
* **Added spellings** (Qt): `Win`/`Windows`, `Return`, `Del`, `Ins`, `PgUp`, `PgDown`/`PgDn`, `Print`,
  `SysReq`, `Menu`, `Break`, `MediaNext`, `MediaPrevious`, `MediaTogglePlayPause`, `Back`, `Forward`,
  `Refresh`, `HomePage`, `Favorites`, `Search`. They are looked up *after* the egui table, so no
  spelling egui accepts changes meaning. egui rejects these, so none can already be persisted.
* **Messages**: the texts differ from `global-hotkey`'s `HotKeyParseError` (they are written for
  the Settings window). The *accept/reject decision* is identical except for the additions above and
  `modifier_only`, which egui reports as an unsupported key; both reject.
* **Empty keys**: egui skips a row with blank keys silently; so does this crate (`unbound`), while
  `validate("")` reports `empty` for a field the user is editing.
* **No defaults**, see above.
* **Length**: over 1024 characters is `too_long` (egui has no limit).

## Qt: wiring the Settings window

This crate gives the Settings window everything except the OS side:

1. Build the action picker from `actions_json` (label, parameter pickers by `params[].kind`).
2. Capture a chord from a key event, send `{ modifiers, key }` to `validate`, show `errors`
   and `warnings` next to the field, store `normalized.canonical` in `keys`.
3. After any edit, call `conflicts_json(settings.hotkeys, pads)` and mark rows from `rows[].status`
   and `problems[].rows`.
4. Register: for each row with `status` not `error`/`unbound`, parse `canonical` with the
   shell's own registration code and register it; on a registration failure, show the OS error
   (this crate cannot know about chords other programs hold: that is the egui "unavailable" toast).
5. On a hotkey event, build the event JSON, call `match`, act on the non-shadowed entries.
6. Merge the Soundboard pad hotkeys as `pads_json` for 3 and 5 (or as `play_sound` rows, as egui
   does before `sync`).

## Packaging

`tools/package-qt.ps1` stages the other FFI DLLs next to `ferrous_qt.exe`; this one needs the same
lines, beside the existing FFI ones (not changed by this crate):

```powershell
$hotkeysFfiDll = Join-Path $RepoRoot 'target\release\ferrous_hotkeys_ffi.dll'
Assert-PathExists $hotkeysFfiDll 'ferrous_hotkeys_ffi.dll (run cargo build --release -p ferrous-hotkeys-ffi)'
...
Copy-Item -LiteralPath $hotkeysFfiDll -Destination (Join-Path $Staging 'ferrous_hotkeys_ffi.dll') -Force
```

## Regenerating the header

`include/ferrous_hotkeys.h` is generated and committed:

```
cd crates/ferrous-hotkeys-ffi
cbindgen --config cbindgen.toml --crate ferrous-hotkeys-ffi --output include/ferrous_hotkeys.h
```

(cbindgen 0.29.4.) Keep non-ABI constants `pub(crate)`: cbindgen exports every `pub const` it finds.

## Tests

```
cargo test -p ferrous-hotkeys-ffi
cargo clippy -p ferrous-hotkeys-ffi --all-targets
cargo fmt -p ferrous-hotkeys-ffi -- --check
crates\ferrous-hotkeys-ffi\tests\header\check.bat      (Windows, MSVC: C11 and C++17)
```

* The unit tests cover parse/format round trips (case, modifier order, spaces, every canonical name
  re-parsed by the egui table), stable messages for every invalid input, conflicts, matching,
  defaults, null and empty arguments, and catalog parity in both directions.
* **Differential tests** run the ported parser and `HotKey::from_str(keys.replace(' ', ""))`
  from the real `global-hotkey` (a dev-dependency) over every key name with several modifier
  prefixes and a corpus of spellings, and fail on any disagreement. If `global-hotkey` is upgraded
  and its table changes, these fail first.
* `tests/header.rs` compiles `include/ferrous_hotkeys.h` with `cc -std=c11` and `c++ -std=c++17`
  (`-Wall -Wextra -Wpedantic -Werror`), links and runs a smoke test; skipped when there is no
  compiler. `tests/header/check.bat` is the MSVC equivalent.
* **Not covered here (needs Windows):** that Windows actually registers every chord this crate calls
  registrable. `WINDOWS_KEYS` is a copy of `key_to_vk`'s mapped codes; check on the PC by registering
  each key once if you want to be certain.
