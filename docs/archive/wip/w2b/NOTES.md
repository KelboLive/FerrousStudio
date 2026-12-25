# w2b — status bar

**Status:** replacement for `ui-qt/StatusBar.qml`, unregistered. Written against `ui-qt/Theme.qml`
and the `Main.qml` bindings listed below; not compiled or run here (the lane was not allowed to
build). Syntax was checked with `qmlformat` (exit 0) and `qmllint` (only the expected
unresolved-component/context-property warnings for a file outside `ui-qt/`).

Sources: `docs/mockups/ui-chrome.html` §03 (A healthy, B warning, C starting, D the fade),
`docs/mockups/ui-kit.html` Status-bar cell ("26 px · mono 10.5 · warning wins"),
`docs/mockups/README.md` (palette, 9 px floor, radius 2/3/6, honesty, motion).

---

## Public surface preserved

`Main.qml:1644-1649` is the only instantiation in the shell, and its binding set is unchanged:

| `Main.qml` | What it binds | Still works because |
|---|---|---|
| `1644` | `StatusBar {` | root is still a `Rectangle`; `Layout.fillWidth: true` (1645) is a Layout property on any Item |
| `1646` | `nativeFallback: root.nativeFallback` | `property bool nativeFallback: false` kept |
| `1647` | `diagnostics: root.diagnosticsMode` | `property bool diagnostics: false` kept |
| `1648` | `onDiagnosticsRequested: root.toggleDiagnostics()` | `signal diagnosticsRequested()` kept |

Also preserved from the old file, so no behaviour is lost:

- `Accessible.role: Accessible.StatusBar` and the spoken product line: engine state, preview fps
  ("Preview %1 frames per second", still `toFixed(0)`), last error. The warning count is appended.
- The engine tooltip (`engineBridge.detail`) on the state dot.
- The diagnostics run-on (state / events / dropped events / last event / scenes / soundboard /
  library path / dock status / theme / Qt renderer / window size), the `Re-scan` button
  (`engineBridge.probe()`) and the Diagnostics button (`\uE946`, 24 px) — the same items, the same
  data, the same click.
- `nativeFallback` still prints the preview path (`preview: native child` / `preview off`).

No `Main.qml` edit is needed to register this file. It only calls things that already exist:
`dockLayout.activatePanel()` and the `diagnosticsRequested` signal. No new signal, no new C++,
no new QML singleton, no new imports (`QtQuick`, `QtQuick.Controls`, `QtQuick.Layouts`,
`QtQuick.Window`, exactly as before).

## The one value the mockup does not have

**The preview render path** — `preview: native child` / `preview off` (today's
`StatusBar.qml:140-157`). The mockup's bar (chrome §03 A-D, kit status cell) has no segment for it:
it reports engine, fps, encoder, bitrate, drops, warnings and the last action only. It is kept as a
quiet dim segment that only appears when `nativeFallback` is on, so the shared-texture path matches
the mockup exactly and the fallback still says which path is drawing the preview.

## What the bar now shows, in order

| # | Segment | Source (real) | Absent value |
|---|---|---|---|
| 1 | 6 px state dot | `engineBridge.loaded` / `ready`, or amber when a warning is showing | faint dot |
| 2 | `Engine ready` / `Engine starting…` / `No engine` | `engineBridge.ready` / `loaded` | — |
| 3 | rule 1 × 10 | `Theme.line` | — |
| 4 | `59.8 fps` | `sharedPreview.fps` (the reporting surface), 1 decimal | `— fps` |
| 5 | rule 1 × 10 | `Theme.line` | — |
| 6 | `NVENC HEVC` | saved settings: `record.encoder.encoder`, or `stream.encoder.encoder` when the record slot is "same as stream"; stream's encoder while streaming | `encoder —` |
| 7 | `6.02 Mb/s` | live output snapshot `bitrate_kbps` of the running output (record → stream → replay) | `— Mb/s` |
| 8 | `0 dropped` | live output snapshot `frames_skipped` of that output | `dropped —` |
| 9 | `preview: native child` | only when `nativeFallback` | hidden |
| 10 | warning chips (max 2) + `+N` | see below | hidden |
| 11 | flex spacer | — | — |
| 12 | last action `Replay saved · 14:07` | `engineBridge.eventLogged` message + local time, or `soundboardStore.lastAction` | empty slot |
| 13 | Diagnostics button | `diagnosticsRequested()` | — |

`--verify` forces `diagnostics` on, so the run-on, the `Re-scan` button and the theme/window readout
are still there in that mode; the captures at `Main.qml:5413-5431` keep the same product surface, with
the new readings alongside.

### Warnings — clickable, and they name the dock

Every row is a condition an existing bridge already reports; nothing is inferred. A click calls the
**existing** mechanism: `dockLayout.activatePanel(<uniqueName>)`, the same call the View-menu
handlers make (`Main.qml:1122, 1130, 1138, 1146, 1155`), which opens the dock if needed and makes it
the current tab. It never opens a dialog about the dock.

| Warning text | Condition | Opens |
|---|---|---|
| `engineBridge.lastError` | non-empty | **Diagnostics** — via the existing `diagnosticsRequested()` signal, exactly as the old bar did |
| `sharedPreview.gpuBannerText` | `gpuBannerVisible` | Stats (`stats`) — it reports the compositor/GPU rows |
| `controlsBridge.mediaProblem` | `mediaBannerVisible` | Controls (`controls`) — where Start is refused |
| first `filtersBridge.warnings[].message` | list non-empty | Filters (`filters`) |
| first `multiviewBridge.warnings[].message` | list non-empty | Multiview (`multiview`) |
| first `verticalBridge.warnings[].message` | `warningCount > 0` | Vertical (`vertical`) |

The chip is 18 px high (fits the 26 px bar), 1 px amber border, 9 % amber fill, a 6 px amber dot, the
message, a hairline, the dock name in 9 px mono and `›`. Hover lifts the fill to 17 % and the border
to 55 % (mockup `.wlink.hover`); the whole chip is the hit target, the cursor is a pointer, the full
text is in a tooltip when it elides, and the chip is `Accessible.Button` with
"<message>. Opens the <dock> dock" plus `pressAction`.

**Warning wins over healthy** (kit cell): one or more warnings turn the leading dot amber even when
the engine is `ready`. The engine text stays truthful ("Engine ready"), the dot and the chips carry
the warning.

### The last action fades, and only on an action

`eventLogged` (the per-event signal `Main.qml:658` already uses for the engine receipt) and
`soundboardStore.lastActionChanged` call `noteAction()`. That writes one sentence, stamps the local
wall-clock time, resets opacity and restarts a **one-shot** 4 s dwell; the 600 ms fade then clears
the slot. No repeating timer, no clock in the idle path: after the fade nothing runs until the next
action. `Theme.reduceMotion` turns the 600 ms into 0 ms. Error events do not become the last action —
they are already warnings, and a receipt that is an error is not a receipt.

## Rules encoded

| Rule | How |
|---|---|
| 26 px | `implicitHeight: 26` |
| Mono 10.5 px | `Theme.monoFont` at `Theme.fontMeta` (10). Qt 6.8.3 drops a fractional `font.pixelSize`, so 10.5 is not expressible; 10 is the ramp step the token file documents for the status bar |
| 9 px floor | no text below `Theme.fontMicro` (9): the only 9 px text is the dock name and `+N`, both non-numeric labels |
| Integer sizes | every `font.pixelSize`, width and height is an int token or an integer literal |
| Tokens only | `Theme.chrome`, `Theme.line`, `Theme.good`, `Theme.warn`, `Theme.muted`, `Theme.faint`, `Theme.accent2`, `Theme.text`, `Theme.radiusXs`, `Theme.space3`, `Theme.fontMeta`, `Theme.fontMicro`, `Theme.controlSm`. Every colour is a token or a tint computed from `Theme.warn` at the mockup's alphas (9/17/30/35/55 %); no hex literal appears in the file. Geometry literals are the mockup's integers (bar 26, dot 6, chip 18, padding 5/10/8, width clamps 90/110/140/160/220/320/560) and the old file already carried clamps of the same kind |
| No invented numbers | no output -> `—` for fps, bitrate, dropped; encoder `—` when the settings document gives no id. `0 dropped` only appears when a running output reports 0 skipped frames |
| Absent is not zero | three em-dash states; nothing counts up from zero |
| No dead action | a chip exists only for a real condition; nothing is greyed out |
| Pointer affordance | `HoverHandler.cursorShape: PointingHandCursor` on chips |
| No ambient work | no `Timer` outside the action dwell; no animations at rest; no Canvas/MultiEffect |

## Deliberate omissions (flag these in review)

- **No glow on the state dot.** The mockup box-shadows the 6 px dot; a glow is a blurred quad pass
  and `GPU-BUDGET.md` classifies new passes as needs-proof. The dot carries the colour only.
- **No press translate** on the warning chip. The mockup's 1 px press inside a 26 px bar clips
  against the hairline; hover is the feedback, and the click is immediate.
- **No triangle icon in the chip.** Wave 1's icon set is not in `ui-qt/` yet, and this file may not
  add an `Icon.qml` import. The kit's second specimen uses a dot for the same warning chip, so the
  dot is the shape used; the glyph can replace it in one line when the icon set lands.
- **Bitrate/dropped have no sample when nothing is running.** The chrome mockup prints `6.02 Mb/s`
  even in its "idle: no output running" state; that is a specimen number. Honesty wins: the bar says
  `— Mb/s` and `dropped —` until an output reports.
- **The encoder is the configured one, not a live codec read.** No bridge exposes the running
  session's encoder (`statsBridge.encoderInfo` is session/consumer counters, `ControlsBridge` slots
  carry bitrate/frames only), so the segment reads the saved settings and its tooltip says so.
- **Warnings are chipped only where the owning bridge already lists them.** Multiview/Vertical/
  Filters warnings are populated when those docks load; before that there is no warning to show,
  which is correct (nothing has been validated yet), not a missing badge.
- **`Theme.radiusMd` is not used.** Nothing in this bar is a control or a card; the chips are
  `Theme.radiusXs` per the radius scale (3-6). Calling it out so the alias is not assumed wired.
- **Keyboard reach.** Chips are not Tab stops (the 2 px focus ring has no room in a 26 px bar and the
  mockup does not define one); they expose `Accessible.pressAction` for a screen reader, and the
  Diagnostics button remains the keyboard route to the error. If review wants chips in the Tab
  chain, that needs a focus-ring decision for the bar first.
- **`dropped` is the output's skipped-frame counter.** The pipeline's encoder drop counter lives in
  `statsBridge.encoderInfo.drops`, but that sampling only runs while the Stats dock is visible, so it
  would be `—` nearly always. `frames_skipped` is the live 4 Hz output snapshot and always exists
  while an output runs.
- **The last-action slot is event-timed.** A verify capture may or may not catch a sentence in it;
  that is the feature (an action just happened, or one did not), so the screenshots are evidence of
  the surface, not a fixed-pixel assertion. The slot is empty in a freshly booted shell.

## When this is registered

1. Copy `StatusBar.qml` over `ui-qt/StatusBar.qml`. Nothing else changes: `CMakeLists.txt:174`
   already lists it and `Main.qml` needs no edit.
2. Run the product-status range — `ferrous_qt.exe --verify-smoke --verify-from 256 --verify-to 260`
   (or the full `--verify`) — and look at `121-product-status-graphite.png`,
   `122-product-status-glass.png`, `123-product-status-broadcast.png` in the verify dir:
   - the bar is 26 px and nothing clips at 1000 px wide;
   - with no output, fps/bitrate/dropped read em dashes, not zeros;
   - with a recording running, `0 dropped` / real `Mb/s` appear and the encoder matches Settings →
     Output (recording / streaming encoder);
   - a missing LUT (Filters warning) or an FFmpeg gate warning produces a chip that names its dock;
     clicking it opens and focuses that dock;
   - after an engine event the last-action sentence appears at the right, then fades and leaves an
     empty slot (4 s + 600 ms);
   - `Ctrl+Shift+D` still turns the diagnostics run-on on and the Re-scan button still probes.
3. Three themes: `Theme.accent2` is lavender on Graphite, teal on Glass and orange on Broadcast — the
   fps segment follows the theme's "reporting state" colour, not a hard-coded cyan.
