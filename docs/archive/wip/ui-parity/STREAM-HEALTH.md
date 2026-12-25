# Status-bar stream health glance (lane: stream health)

Written 2026-12-07 on `ui/modern-shell`. Nothing here was built or run from the authoring session
(no `cargo`, `cmake` or `ferrous_qt.exe`); the QML parses under `qmlformat`/`qmllint` and that is
the only mechanical check this lane ran. The main session integrates and runs the gates.

**Update 2026-12-07 (follow-up closed):** the loudness timer now also runs for this row while the
Mixer dock is closed — one poll, two consumers, same 4 Hz cadence — and the row reads a freshness
gate (`loudnessLive`) so a stopped poll or engine reads "no reading yet" instead of a stale verdict.
See §7 and the evidence steps in §5.

Files: new `ui-qt/StreamHealth.qml`; wiring in `ui-qt/StatusBar.qml` and `ui-qt/Main.qml`; QML
module entry in `ui-qt/CMakeLists.txt`; verify cases 448-451 in `ui-qt/VerifyHarness.qml`.

## 1. What it is

One compact row on the trailing side of the status bar, between the engine/error text and the last
action/fps/Diagnostics items. Four readings that answer "is my stream healthy right now" without
opening a dock:

| Item | Body copy | Means | Source |
|---|---|---|---|
| Loudness | dot + verdict (`12 too quiet`, `On target`, `no reading yet`) | the mixer's judgement of the programme loudness against the user's target, in words | `mixerBridge.loudnessLive` / `loudnessState` / `loudnessVerdictText` / `loudnessHint` / `loudnessTarget` / `peaksClipping` (the loudness lane's 4 Hz reading, kept running by the row's demand while the Mixer dock is closed) |
| Dropped | `<n> dropped` (`0 dropped`) | frames the **active output's** encoder could not keep up with since that output started; 0 while nothing runs | `controlsBridge.stream` / `.record` / `.replay` / `.vcam` `framesSkipped` (the 4 Hz outputs snapshot) |
| Network | `4000 kbps`, `starting…`, `stopping…`, `reconnecting`, `failed`, `idle` | the live stream bitrate, or why there is no number | `controlsBridge.stream` `state` / `pending` / `reconnecting` / `bitrateKbps` |
| Encoder | `NVENC`, `x264`, `QSV`, … or `no output` | which encoder the running output uses | the saved `stream.encoder.encoder` (or `record.encoder.encoder` when `record.same_as_stream` is false), read through `engineBridge.settingsJson()` when the engine first reports ready and again after every applied settings document |

The row never calculates a loudness verdict and never adds sampling: every value comes from a bridge
that already polls (MixerBridge's 4 Hz loudness timer, ControlsBridge's 4 Hz outputs timer) or from a
settings read at engine-ready and after each applied settings document. No new timer, no FFI call per
frame, no GPU work. For the loudness reading the row is the second consumer of the existing poll: it
asks `MixerBridge` to keep that one timer running while it is visible (`setHealthRowVisible`), so the
Mixer dock can stay closed without freezing the verdict. See §7.

### Why "dropped" is the output counter, not the app-bar chip

The app-bar dropped chip shows the engine-wide **encoder drops** (`statsBridge.encoderDroppedFrames`);
that counter is sampled only while a Stats/Performance/Link dock is open, so a status-bar glance built
on it would read "— dropped" in most sessions. The health row therefore uses the **live output's own
skip counter**, which `controlsBridge` polls at 4 Hz whenever the engine is ready and which the
engine documents as "frames the encoder couldn't keep up with (skipped frames in OBS)". The two
numbers measure different things, so the tooltip names this one ("since the active output started")
instead of claiming parity with the chip.

## 2. Component API (`ui-qt/StreamHealth.qml`)

Root: `Item` (`id: health`), 232 × 20 px preferred, no background of its own.

| Member | Kind | Use |
|---|---|---|
| `activated()` | signal | emitted by `activate()`; `StatusBar` forwards it as `statsRequested()` |
| `activate()` | function | the row's one action; does not touch docks itself |
| `compact` | bool | `width < Theme.scaled(208)`; true when the bar squeezes the row |
| `narrowAt` | int | the collapse threshold (`Theme.scaled(208)`) |
| `loudnessLive` | bool | the bridge's freshness gate: its one 4 Hz loudness poll is running and the engine's reading is ≤ 5 s old (§7); false also when there is no loudness export |
| `loudnessVerdict` | string | the mixer verdict verbatim (already `"Loudness: no reading yet"` when `loudnessLive` is false), or `"—"` when the bridge has no loudness export |
| `loudnessValueText` | string | the verdict with the bridge's own `Loudness:` prefix removed |
| `loudnessText` | string | `loudnessValueText`, shortened to 18 characters for the row |
| `loudnessTone` | string | `onTarget`, `quiet`, `loud`, `clip` or `unknown` (the mixer's vocabulary plus peaks clipping) |
| `loudnessInk` | color | `mockGood` / `accent2` / `mockWarn` / `mockLive` / `muted`, matching `MixerPanel.loudnessStateColor` |
| `droppedValue`, `droppedText`, `droppedCountText` | real/string | the active output's skipped frames, `"0 dropped"`, `"0"` |
| `networkText`, `networkDescription()`, `networkInk` | string/color | the state word or `"<n> kbps"`, its one-sentence explanation, its ink |
| `activeEncoderId`, `encoderText`, `encoderDescription()` | string | `h264_nvenc` → `NVENC`; `no output` when nothing runs |
| `loudnessItemName`, `loudnessItemDescription` | string | the spoken loudness pair (`"Loudness, 12 too quiet"` + hint) |
| `summaryText` | string | the row's own Accessible name: all four readings in one sentence |
| `tooltipText` | string | four lines, one per item, complete at every width |
| `healthItems()` | function | `[{id, label, value, name, description, shown}]` for verify and tooltips |
| `readEncoderSetting()` | function | the one settings read; called by `maybeReadEncoder()` on the first ready status and on `settings_applied` |
| `maybeReadEncoder(force)` | function | gates the read so scene/source status changes never re-read the document |

`StatusBar.qml` exposes the instance as `readonly property alias healthRow: <id>` so the evidence
harness can assert on the real item.

## 3. Narrow-width behaviour

The row hides entirely below a 900 px window (`Window.width < Theme.scaled(900)`), the same rule the
toolbar's context chips use, so the engine text, last error, fps and Diagnostics button never clip.

Between 900 px and its preferred width the row collapses instead of eliding everything: below
`Theme.scaled(208)` of allocated width it keeps **Loudness + Dropped** and drops Network and Encoder
from the visual row. Both folded readings stay in the tooltip (always four lines) and in each item's
Accessible name, so nothing is lost — it is one hover or one screen-reader item away. The preferred
width is a fixed 232 px (not derived from the content): a width that followed `compact` would shrink
its own preferred width when it collapsed and could never grow back after the window widened.

No value widens the bar: the loudness text elides at 100 px, the other three at 56-72 px, and the
status bar gives the row a 250 px maximum and a 150 px minimum (the compact pair's own floor).

## 4. Accessibility

- **One Tab stop.** The row is `activeFocusOnTab: true`, `Accessible.role: Button`, with a
  `focusRing` outline; Enter, Return, Space and `Accessible.onPressAction` all call `activate()`.
  A pointer click on the row does the same (TapHandler).
- **Name.** `Accessible.name: summaryText` speaks all four readings on focus (e.g.
  "Stream health: Loudness, 12 too quiet, 0 dropped, idle, no output"), so a keyboard user does not
  have to visit each item.
- **Per item.** Each item is a `Accessible.StaticText` with its own name/description pair, e.g.
  `Loudness, 12 too quiet` + the lane's hint; `Dropped, 0 dropped` + "Frames the active output could
  not keep up with since it started."; `Network, idle` + why; `Encoder, no output` + what that means.
  The inner glyph/text nodes are `Accessible.ignored`, so nothing is read twice.
- **Never colour alone.** The loudness verdict is text ("12 too quiet", "On target"); the 6 px dot
  and the ink only repeat the state. `unknown`/`—` is `Theme.muted`, never green.
- **Tooltip.** One line per item, one sentence each, all four present at every width.
- Screen readers: the existing a11y suite follows `nextItemInFocusChain()`, so the row adds **one**
  named stop when it is visible. Do not hardcode the chain total — the suite prints it
  (`[verify] a11y focus chain: …`); the expected change is +1 versus a build without the row.

## 5. Verify cases

`ui-qt/VerifyHarness.qml`, before `finishVerify("end")`. The two toast cases that used to be 448/449
moved to **450/451**; case numbers 0-447 are untouched.

| Case | Asserts | Evidence |
|---|---|---|
| 448 | `ctx.statusBar.healthRow` exists; `healthItems()` returns exactly four items with ids `loudness,dropped,network,encoder`; every item has a non-empty name **and** description; the row is one Tab stop with an Accessible summary; `droppedText` equals `Math.round(<active output>.framesSkipped) + " dropped"` (0 while idle); `encoderText` is `no output` when no output runs and not `no output` when one does (and follows `encoderName(activeEncoderId)` for a known id); `networkText` is `idle` when not streaming, else `reconnecting`/`<n> kbps`; `loudnessVerdict` equals `mixerBridge.loudnessVerdictText` (or `"—"` while `loudnessAvailable` is false, so the case passes on a bridge without the lane); the visible loudness text does not repeat the `Loudness:` prefix; the tone is one of `onTarget/quiet/loud/clip/unknown`; an absent verdict cannot carry a state colour | `stream-health.png`, `[verify] stream health: …` log line |
| 449 | closes the Stats dock, focuses the row through the real focus path, calls `activate()` | `[verify] stream health activation: focus: …` |
| 450 | the activation **opened the Stats dock** (`ctx.statsDw.isOpen`), then closes it again so the toast evidence is unchanged; also shows the three toast fixtures (moved from the old 448) | `[verify]` assert line |
| 451 | the toast row still renders three chips, captures it, dismisses | `toast-chips.png` |

The a11y cases are unchanged: the focus-chain/unnamed-stop audit (331) and the tab walk (332) now
include the health row as one more named stop (the row is visible under `--verify` because the status
bar keeps it in diagnostics mode, unlike the product line's error/last-action items which the overlay
replaces). Read the chain total from the suite's own `[verify] a11y focus chain:` line instead of
hardcoding one.

### Demand + freshness evidence (follow-up closure; `VerifyHarness.qml` is not in this lane)

`mixerBridge.healthRowReport()` is the small unit-style check. It returns

```json
{"dockVisible":…,"healthRowVisible":…,"healthRowDemand":…,"loudnessFfi":…,
 "loudnessPollActive":…,"loudnessHz":4,"freshMs":5000,"ageMs":…,"stale":…,
 "live":…,"gateSelfCheck":"PASS"}
```

`gateSelfCheck` evaluates all 16 combinations of (engine ready, loudness FFI, dock visible, row
visible) against the policy: loudness wanted = `ready && ffi && (dock || row)`; meters/state wanted =
`ready && dock`. The main session can add these calls to case 448 (or run them from a QML console):

1. Mixer dock closed, health row visible, engine ready and playing: `healthRowReport()` has
   `healthRowDemand == true`, `loudnessPollActive == true`, `gateSelfCheck == "PASS"`;
   `JSON.parse(mixerBridge.loudnessReport()).live` is true and `ageMs` stays below `freshMs`
   (5000). Then call `mixerBridge.setHealthRowVisible(false)` last and assert
   `healthRowDemand == false` and `loudnessPollActive == false` **with the Mixer still closed**;
   call it with `true` again to restore.
2. Manual: close the Mixer dock and play loud then quiet material — the status-bar verdict and tone
   follow a poll or two later (250-500 ms). Shrink the window below 900 px: the log gains
   `[mixer] health row hidden | demand off | loudness poll off` and the poll stops. Widen it:
   `health row visible | demand on | loudness poll on`, and the bridge reads once immediately so a
   verdict cached from the last dock session is not painted. Stop the engine: within the engine's
   1 Hz status tick the poll stops and the row reads "Loudness: no reading yet" (the bridge marks
   the reading stale on the stop transition), not the last verdict.
3. Case 448 is unchanged: `health.loudnessVerdict` still equals `mixerBridge.loudnessVerdictText`;
   when the reading is not live both are the bridge's no-reading text.
4. `VerifyHarness.qml`'s `verifyLoudnessState()` / `verifyPeaksClip()` (cases 452-455) derive
   freshness from `report.master.stale`. The bridge sets that same flag (and clears the age) when
   the shared poll stops, so the harness's expectation still matches even in a run where the row is
   hidden and the Mixer is closed; the existing cases need no change. `report.live`
   (`poll active && !stale`) is there if a later case wants the explicit gate.

`stdout` markers to look for: `[mixer] health row visible | demand on | loudness poll on` and
`[mixer] health row hidden | demand off | loudness poll off`. The verify path's isolated INI is not
affected: `main.cpp` already points `mixer.setStoragePath()` at
`<verifyDir>/mixer-settings.ini` in restore/verify/bench mode, and the demand wire reads and writes
no settings.

## 6. Wiring

```qml
// ui-qt/StatusBar.qml
signal statsRequested()
readonly property alias healthRow: streamHealth

StreamHealth {
    id: streamHealth
    visible: Window.width >= Theme.scaled(900)
    Layout.maximumWidth: Theme.scaled(250)
    Layout.minimumWidth: Theme.scaled(150)
    onActivated: root.statsRequested()
}

// The row's loudness demand (see §7). StatusBar is the ONLY writer of this flag.
function updateHealthDemand() {
    mixerBridge.setHealthRowVisible(streamHealth.visible
                                    && Window.visibility !== Window.Minimized)
}

Component.onCompleted: {
    ...
    root.updateHealthDemand()
}

Connections {
    target: streamHealth
    function onVisibleChanged() { root.updateHealthDemand() }
}

Window.onVisibilityChanged: root.updateHealthDemand()
```

It sits after the `Item { Layout.fillWidth: true }` spacer and before the fading last-action text; the
engine state, error, fps and Diagnostics button are untouched, and the bar's 26 px height is
unchanged (the row is 20 px and vertically centred).

```qml
// ui-qt/Main.qml
StatusBar {
    ...
    onStatsRequested: {
        if (!dockLayout.activatePanel("stats"))
            dockLayout.activatePanel("mixer")
    }
}
```

`activatePanel()` opens a closed dock and raises a tabbed one, so the fallback only matters for a
layout that has no Stats dock at all (then the Mixer, where the verdict is computed). The bridges are
context properties, so the component takes no injected bridge arguments.

## 7. What waited for the loudness lane — and what still does

- The loudness lane **landed while this row was being written** (`MixerBridge` now has
  `loudnessState`, `loudnessVerdictText`, `loudnessHint`, `loudnessTarget`, `loudnessTargetLabel`,
  `loudnessDelta`, `peaksClipping`, `loudnessDetailsText`). The row reads `loudnessVerdictText` for
  the value, `loudnessHint` for the description, `loudnessState`/`peaksClipping` for the tone, and
  never re-derives any of them. Every read is still guarded (`try` + `typeof`), so a build whose
  `ferrous_ffi.dll` predates the lane shows `—` with no colour rather than a broken binding.
- **Loudness freshness follows the Mixer dock — CLOSED 2026-12-07.** The original limitation was
  real: `MixerBridge` started its 4 Hz loudness timer only while the Mixer dock was visible
  (`setDockVisible`), so with the dock closed the row kept the last verdict indefinitely. The fix
  lives in the bridge (not a new timer in this file):

  - **One poll, two consumers.** `setHealthRowVisible(bool)` is a demand input;
    `healthRowDemand` is its effective value (row visible + engine ready + loudness FFI). The
    existing single `m_loudnessTimer` starts when `dockVisible || healthRowVisible`, with the
    **unchanged 4 Hz / 250 ms** cadence. The 30 Hz meter snapshot and the 2 Hz state poll remain
    dock-only; the row never starts them. With **both** surfaces hidden the poll stops exactly as
    before. There is no second timer, no second read and no second FFI rate.
  - **Single writer.** `ui-qt/StatusBar.qml` is the only caller: it writes
    `streamHealth.visible && Window.visibility !== Window.Minimized` on load, on the row's
    `visibleChanged` and on the window's `visibilityChanged`. Hiding the row (narrower than 900 px
    or minimised) withdraws the demand. `Main.qml` is untouched — `setDockVisible` stays the
    dock's own writer, so neither file is a co-writer of the health-row flag.
  - **Freshness: N = 5 s, the bridge's existing `kLoudnessStaleMs`.** `loudnessLive` is true only
    while that poll is active **and** the engine's `updated_ms` is at most 5 s behind
    `ferrous_audio_loudness_clock_ms()`. The row reads `loudnessLive` for its tone; the wording
    stays the bridge's (`loudnessVerdictText` / `loudnessState` / `peaksClipping` already collapse
    to "no reading yet" / `unknown` when stale). The bridge now also marks the reading stale and
    emits `loudnessChanged` when the poll stops, so a stopped engine or a withdrawn demand
    withdraws the verdict (within the engine's 1 Hz status tick) instead of freezing it. No UI
    timer: the bridge uses the timestamp it already reads and notifies on its own poll/stop. On
    demand gain with the timer stopped it reads once immediately, so the first paint cannot show a
    verdict cached from the last dock session.
    - Why not 2 × the poll period (500 ms)? The engine publishes the integrated reading at 4 Hz
      only while the programme is short; `crates/ferrous-audio/src/loudness.rs` scales the publish
      interval with programme length (250 ms, then proportionally, capped at 4 s), so a 500 ms
      bound would mark a multi-hour stream stale. 5 s is also the bound the Mixer dock uses, so
      the row and dock cannot disagree, and it tolerates normal speech pauses without withdrawing
      an integrated verdict on every breath. A live-but-silent reading (valid bit clear) is still
      "no reading yet", never a fabricated state.
  - **Verify path.** The demand wire has no `QSettings` side effects. `main.cpp` already calls
    `mixer.setStoragePath(<verifyDir>/mixer-settings.ini)` for restore/verify/bench runs, so the
    isolated INI and target are unchanged (this also closes the `QSettings` isolation follow-up
    noted in `AUDIO-MASTER-LIMITER.md` §5).
  - **Check.** `mixerBridge.healthRowReport()` returns the runtime state plus `gateSelfCheck`
    (`PASS` over the 16 readiness/visibility combinations); `loudnessReport()` now carries
    `live` and `healthRowDemand`. Steps in §5.
- **Encoder is a setting, not a measurement.** The outputs JSON has no encoder name and there is no
  per-output encoder getter in the FFI, so the row reads the saved encoder on the first engine-ready
  status and after each `settings_applied` event (never on the 50 Hz event pump, never on a scene or
  source mutation). An encoder changed in Settings shows correctly after the apply notification; a
  stream that falls back from NVENC to x264 at start time is not visible in the ABI and would still
  read as the configured encoder.
- A `record.same_as_stream` recording reuses the stream encoder, which the settings read mirrors, so
  the label cannot name a different box than the engine uses.
