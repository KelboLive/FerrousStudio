# w3d — Controls dock

**Status:** replacement file, not registered. Nothing imports this copy and no build lists it; copy it over
`ui-qt/ControlsPanel.qml` (already in `ui-qt/CMakeLists.txt:156`) and `Main.qml` picks it up unchanged.

Sources: `docs/mockups/ui-controls-settings.html` §1 (idle + live), `docs/mockups/ui-switches.html`
"A · tally key" (the decision record), `docs/mockups/ui-kit.html` (Tally key cell), `docs/mockups/README.md`
(palette, 9 px floor, radius scale, honesty), `ui-qt/Theme.qml`, `ui-qt/controlsbridge.h`.

Checked with `qmllint` (Qt 6.8.3, `-I ui-qt`) from outside the tree: parses clean, no layout-positioning
warnings. The only remaining warnings are the expected "cannot resolve `FerrousButton`/`DockRail`/`Theme`"
ones for a file that sits in `docs/wip/` — the same categories the in-tree file reports.

---

## Public surface — preserved exactly

| Member | Type / default | Used by |
|---|---|---|
| `sessionExpanded` | `bool`, `false` | `Main.qml:2458` opens it; `:7766-7792` saves, forces and restores it |
| `sessionPreset` | `int`, `0` (0 saved settings, 1 custom) | `Main.qml:7767-7792` reads/writes it; the combo is kept in sync both ways |
| `dockActive` | `bool` | bound to `controlsDw.isFocused` at `Main.qml:1422` |
| `dockCommand(string)` | signal | `Main.qml:1423-1425` routes the rail's float/close |
| `DockRail` | child | still `onFloatRequested`/`onCloseRequested` → `dockCommand` |

Also preserved because `--verify` depends on them:

- **The two session fields keep their identity.** `FerrousField` with `placeholderText:
  "rtmp://ingest.example/live"` and `placeholderText: "Stream key (masked)"`; the key keeps
  `echoMode: TextInput.Password`, `passwordCharacter: "•"`. Case 375 finds both by placeholder, asserts
  `visible` and asserts `echoMode === TextInput.Password`.
- **The shared-control audit stays green.** `FerrousCombo` (1) + `FerrousField` (2) are still there, and no
  stock `ComboBox/TextField/CheckBox/Slider/Switch` is added (cases 374 and 381).
- **The start paths are unchanged:** `startStream("{}")` for saved settings,
  `startStreamWithCredentials(serverField.text, keyField.text)` for custom, `start/stop/save*` per output.
- The `ScrollView` keeps its Tab stop, its `Accessible.Pane` "Outputs" and the Page Up/Down/Home/End
  handler (with the measured comment).
- The missing-ABI sentence keeps its original wording.
- `onSessionPresetChanged` now also moves the combo (`Main.qml` writes the int directly).

---

## What changed

| Area | Before | Now |
|---|---|---|
| Header | `Outputs` + `4 HZ` chip + engine run-on in the footer | one status fact: `Ready` / `1 output live` / `2 outputs live` / `1 pending` / `1 output failed` / `Outputs unavailable`; detail is the engine state or `FFmpeg unavailable` |
| Stream | a card with Start/Stop and a separate `Session` button | the dock's **single primary action**: destination well (`To …`) + `Session` + `Go live` → `End stream` (red). Live shows an inline session strip: elapsed timer, BITRATE, DROPPED, STATUS when reconnecting, or `FAILED` + the engine's message |
| Record | card, dot + `RECORD` + `IDLE` + Start/Stop | one row: name (12 px), arming state or `timer · size`, red tally key |
| Replay | card with Start/Stop + Save | row: `buffer off` or timer, accent tally key, `Save` beside it only while the buffer is armed, last-saved-clip line kept |
| Virtual camera | card with Start/Stop | row: `camera off` or timer, camera tally key |
| Pending | `STARTING`/`STOPPING` chip on the card | row sub-line says `STARTING`/`STOPPING`; the key rings instead of filling |
| Errors | raw `stream_start: invalid session JSON…` in 9 px warn | inline note: `Could not start <op> — <engine's own text>` at 11 px, never a toast |
| FFmpeg gate | not visible in the dock | inline note directly under the disabled primary action: the check's own `mediaProblem` + `Check again` (`recheckMedia()`) |
| Type | 10/9/9/9 px | name 12, sub 10 mono, prose/values 11, tracked labels 9; integer sizes only |

Layout follows the mockup: destination + `Session`, the primary action, the honesty notes, then the three
output rows at 40 px each.

---

## Every output affordance moved from a switch/toggle to a tally key

| Output | Was | Now |
|---|---|---|
| **Record** | Start/Stop button (card action) | **34 × 30 tally key**, fills `Theme.rec` (red) while recording, glyph = record circle, timer + bytes in the row |
| **Replay buffer** | Start/Stop button + Save | **34 × 30 tally key**, fills `Theme.accent` while armed; `Save` sits beside the key only while armed; key stops |
| **Virtual camera** | Start/Stop button | **34 × 30 tally key**, fills `Theme.accent2` while publishing |
| **Stream** | Start/Stop button + a second `Session` action | **the one primary action bar** (`Go live` → `End stream`): its red fill while live *is* the stream's tally, and the header says `1 output live`. It gets no second 34 × 30 key because that would give one output two controls — exactly what the switch/one-primary decision in `ui-switches.html` removed. The mockup's own dock has no stream row. |

No `Switch`/`ToggleSwitch` remains in the dock. Each key is the toggle: press to arm, press again (filled)
to stop. `Accessible.checked` carries the armed state, and the key reports `Start <output>` /
`Stop <output>` / `Cancel the start`.

---

## Rules encoded

| Rule | Where |
|---|---|
| An output is armed with a 34 × 30 key, not a preference switch | `TallyKey`; 34 = `Theme.rowDock + Theme.space2`, 30 = `Theme.rowDock` |
| Running shows: key filled, timer, stop affordance | record/replay/vcam sub-line + key; stream timer + `End stream` |
| Stopped shows the arming state | `recording off · <target>`, `buffer off`, `camera off`, `Go live` |
| A disabled control says why | row sub-line repeats the blocking fact; the key tooltip carries `mediaProblem` / the missing-ABI sentence; the credentials case gets a visible sentence under the button |
| An error is inline with the engine's own text | `NoteStrip` (media gate, refused/failed start); no toast, no "open Diagnostics" substitute |
| A number is never invented | no sparkline, no RTT/`NETWORK` row, no loss %; BITRATE/DROPPED appear only when `bitrateKbps > 0` / `frames > 0`; `bytes == -1` prints nothing |
| 9 px floor, integer sizes | smallest text 9 (tracked labels); values 11; no fractional `pixelSize` |
| Event-driven motion only | colour `Behavior`s at `Theme.animMs` (0 when reduced motion); no ambient animation |
| No new GPU work | no shadow, no glow, no `MultiEffect`; the mockup's key glow is deliberately dropped (GPU budget: no new blended passes for a dock) |

## Token mapping (honest deviations)

| Asked for | Used | Why |
|---|---|---|
| `--line` | `Theme.lineSoft` | the 1 px hairline token |
| `--good` | `Theme.ok` | same colour, project name |
| cyan camera (`#22d3ee`) | `Theme.accent2` | there is no cyan token in `Theme.qml`; `accent2` is the palette's second accent (violet in Graphite, teal in Glass, orange in Broadcast). Hard-coding cyan would break the three-shell promise |
| white key glyph | `Theme.inkOn(tone)` | white on Graphite's `accent` measures ≈2.3:1; `inkOn` is the app's own "black or white by luminance" rule |
| key glow / inset highlight | flat tone fill + 1 px border + 2 px foot | a glow is a shadow (new blended pass); the foot keeps the key readable as a key |
| `.session` / `.err` alphas | `Qt.rgba(tone, 0.08)` fill, `Qt.rgba(tone, 0.40)` border | the only literal numbers; same recipe as the mockups |

All 44 `Theme.*` identifiers used by the file exist in `ui-qt/Theme.qml`, and every
`controlsBridge.*` member exists in `ui-qt/controlsbridge.h`.

## Deliberate omissions (flag in review)

- **No second tally for Stream** — see the table above; the primary bar is its lit state.
- **No 120 s / RAM estimate for the replay buffer**: the bridge exposes no buffer length or memory cost, and
  the mockup's "120 s · ≈ 1.1 GB" would be invented.
- **No vcam registration/consumer count**: not on the ABI either. `camera off` / timer only.
- **No encoder line** (`NVENC · HEVC · 6.0 Mbps · same LUID`): the dock has no encoder readout; the rail
  shows the engine state instead. The session strip's BITRATE is the real reported rate.
- **No sparkline / network latency**: no history and no RTT on the bridge.
- **No record-file path after stop**: the row shows the destination folder while stopped; the replay row
  keeps `lastSaveText` because that path is real. Adding a second path line would push the row past 40 px.
- **The FFmpeg note is not dismissible.** `Main.qml`'s global `mediaBanner` is the dismissible copy; the dock's
  note is the reason sitting next to the disabled action, so it stays while `mediaChecked && !mediaReady`.
- **No glyph inside the primary button**: `FerrousButton`'s `glyph` replaces its label, and a text-only
  `Go live` at 13 px DemiBold reads better than a boxed icon.

## Behaviour worth knowing

- **A queued start can be cancelled.** While `stateLabel` is `STARTING` the key stays enabled and pressing it
  issues the stop the FFI queues (the contract in the file header). `STOPPING` disables it with the reason
  "The engine is stopping this output."
- **A running output can always be stopped.** The media gate only blocks *new* starts, so a check that fails
  mid-recording cannot strand a recording with a dead key.
- **The root never binds to a field id.** Root bindings are evaluated before the fields exist, which would
  break at load; the server URL is mirrored into `customServer` and the key is only remembered as
  `customKeySet` — it is never copied out of the masked field.
- **Custom + empty fields** disables `Go live` and says so in a visible sentence (not just a tooltip), because
  the session editor can be collapsed while the preset is `1`.
- The destination well shows the engine's real `stream.target` while live, the typed server for a custom
  destination, and `saved stream settings` otherwise. It never shows the key.

## When this is registered

1. Copy `ControlsPanel.qml` to `ui-qt/ControlsPanel.qml`; no `Main.qml` or `CMakeLists.txt` edit is needed.
2. Run the two Controls verify cases that touch it (`--verify-from 373 --verify-to 376`) and the all-docks
   stock-control sweep (381); the field contract above is what they assert.
3. If the Mixer later needs the compact key, the `26 × 24` variant from `ui-kit.html` should be extracted as a
   shared `TallyKey.qml` rather than copied — this dock only ships the `34 × 30` size.
