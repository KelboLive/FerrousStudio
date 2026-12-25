# w3c — the mixer, as rows

**Status:** replacement files, **not applied**. `MixerPanel.qml` and `ChannelStrip.qml` here are complete
files meant to overwrite `ui-qt/MixerPanel.qml` and `ui-qt/ChannelStrip.qml`. Both paths are already listed
in `ui-qt/CMakeLists.txt` (lines 157 and 173) and `Main.qml:1466` already instantiates `MixerPanel` with
`dockActive` / `onDockCommand`, so applying them needs no CMake, QML-module or `Main.qml` change.

Read against: `docs/mockups/ui-mixer-obs.html` (the approved form), `docs/mockups/ui-mixer-vertical.html`
(the pieces that are vertical — the master's readouts), `docs/mockups/README.md` (meter rule, ballistics),
`docs/GPU-BUDGET.md`, `docs/archive/PIPELINE-REBUILD-BRIEF.md` §7, `ui-qt/Theme.qml`, `ui-qt/mixerbridge.h`,
`app/src/mixer.rs` (the parity reference for the dB mapping and the clip threshold).

Not compiled and not run: this lane may not build, so the evidence is a parse + lint pass, not a `--verify`
run (see *What was checked* at the end).

---

## What the two files now are

| File | Before | After |
|---|---|---|
| `MixerPanel.qml` | rail + horizontal ListView of 92 px strips + a 176–200 px master column of stacked text | rail + a 32 px head (loudness chip, clip latches, Reset) + a wrapping row list (one or two columns) + a 288 px master block |
| `ChannelStrip.qml` | one 92 × 118 px vertical strip (fader + two 8 px meters + M/S/MON + LUFS) | one 34 px row: kind mark · name · meter · fader · gain · M / S / MON. The master block reuses **the same file** with `master: true` |

The engine side is untouched: `MixerBridge` still owns the one 30/10 Hz snapshot timer, the 4 Hz loudness
timer and the 2 Hz state timer; nothing in either file calls the FFI, opens a timer or polls. Every
fader/mute/solo/monitor/track/delay call site is the same slot it was before.

---

## Public surface, per file

### `MixerPanel.qml` — everything the panel already published is still here

| | State |
|---|---|
| `bool dockActive`, `signal dockCommand(string)` | unchanged (used by `Main.qml:1468`) |
| `bool shortPanel` (`height < 240`) | unchanged; now drops the I/TP/LRA line only |
| `deviceIndex(list, selected)`, `syncDeviceSelection()`, `activateDevice(kind, index)`, `selectedDesktopIndex()`, `openDevicesPopup()`, `closeDevicesPopup()` | unchanged (verify cases 233–236) |
| `bool devicesOpen` | unchanged |
| `alias outputDeviceListRef`, `alias inputDeviceListRef` | unchanged (same ids `outputDeviceList` / `inputDeviceList`) |
| `meterFraction(linear)`, `loudnessFraction(lufs, valid)` | unchanged. `loudnessFraction` is no longer drawn (the head chip carries the number) and is kept because it is published surface |
| **new:** `int rowHeight` (34), `int minRowWidth` (360), `int meterColumns` (1 or 2), `bool live`, `var clipIds`, `int clipCount`, `isClipped(id)`, `latchClip(id)`, `clearClip(id)`, `clearAllClips()` | additions; nothing existing depends on them |

The devices popup keeps its ids, its worker-thread copy, its keyboard contract (both lists are Tab stops,
arrows own `currentIndex`, Enter/Space run `activateDevice`) and its 2 px ring on the current row.

### `ChannelStrip.qml` — all 19 properties and 7 signals unchanged

| | State |
|---|---|
| `string channelId`, `label`, `kindLabel`; `real volumeDb`; `bool muted`, `solo`, `silencedBySolo`, `active`; `int monitor`; `string monitorLabel`; `int tracks`; `string tracksLabel`; `int delayMs`; `real bufferedMs`, `peak`, `rms`, `held`, `integrated`; `bool integratedValid`; `string integratedText` | unchanged |
| `volumeEdited(real)`, `volumeCommitted()`, `muteToggled()`, `soloToggled(bool)`, `monitorCycled()`, `trackMaskEdited(int)`, `delayChanged(int)` | unchanged, same bridge slots |
| `bool compactStrip`, `totalDelayText`, `loudnessTrackText`, `meterFraction()`, `loudnessFraction()` | unchanged (the last two are retained helpers; `loudnessFraction` is not drawn) |
| `implicitWidth` / `implicitHeight` | **changed 92 × 118 → 360 × 34.** Geometry, not contract: the panel has always set width/height explicitly |
| **new:** `bool clipped`, `bool live`, `bool master`, `bool volumeEnabled`, `string volumeTooltip`, `signal clipLatched()`, `signal clipCleared()`, helpers `dbFraction/dbFor/levelText/pushPeak`, readouts `bodyFraction/holdFraction/hotGain/gainText/levelBucketText/stateText` | additions; the panel sets all five properties |

Right-click menu, tracks submenu and delay actions are unchanged; the menu gained one item ("Clear clip
latch", enabled while latched) and every channel-only item is `visible: !master`.

---

## The meter

One painter, in `ChannelStrip.qml` (the master uses it through `master: true`). Structure, outside in:

1. **Well** — `Theme.bg`, 1 px `Theme.lineSoft` hairline, `Theme.radiusXs`.
2. **Unlit scale** — the zone gradient, inset 1 px, **opacity 0.22** exactly as the mockup's
   `rgba(green,.22) / rgba(amber,.22) / rgba(red,.26)`. Painted once, so the zones read before any signal.
3. **Lit part** — a 1 px-inset `Item` whose **width is the level fraction**, `clip: true`, containing a
   child **as wide as the whole track** with the same gradient at full saturation. The gradient is revealed
   by clipping; it is never squeezed into the fill (`mockups/README.md`, "Meters").
4. **Hairlines** — 1 px `Theme.text` at 28 % at **−18 dB (70 %)** and **−6 dB (90 %)**.
5. **Peak hold** — a 2 px `Theme.text` marker at `max(hold, body)`.
6. **Clip lamp** — 4 px at the right end; `Theme.live` when latched, otherwise `Theme.live` at 16 %.

Stops (the mockup's, on the shell's own mapping): `0 · green`, `0.58 · green`, `0.66 · amber`, `0.82 ·
amber`, `0.90 · red`, `1.0 · red`. That puts the green→amber blend at 58–66 % (ending on −20 dB, OBS's
boundary) and the amber→red blend at 82–90 % (ending on −6 dB).

Mapping: `fraction = clamp((dB + 60) / 60)`, i.e. **−60..0 dBFS linear**, identical to
`app/src/mixer.rs:63-65` (`db_to_meter`, `MIN_DB = -60.0`) and to the strip's old `meterFraction`. The
vertical mockup's hairlines at `top:30%` / `top:10%` are the same two thresholds on the same scale, which is
where the numbers came from.

Colours are `Theme.meter` / `Theme.meterHot` / `Theme.meterPeak` — no new tokens.

## Ballistics

| | Implementation |
|---|---|
| attack 0 ms | `bodyDb` takes the new value with `Behavior.duration = 0` |
| release 24 dB/s | `Behavior on bodyDb` with `duration = ΔdB / 24 × 1000 ms`, `Easing.Linear`. The animation restarts from its current position on each snapshot tick, so the fall rate is constant whether the dock is at 30 Hz (focused) or 10 Hz (unfocused) |
| peak hold 1.5 s | raised instantly to `max(body, ABI held)`, then a `SequentialAnimation` = `PauseAnimation 1500` + `NumberAnimation` to −60 dB with `duration = (top + 60) / 24 × 1000`. The marker is drawn at `max(hold, body)`, so it pins to the body when it catches up |
| mute fade 250 ms | `bodyDb`/`holdDb` go to the floor with `duration = 250` when `muted` turns true; the audio mute is still the engine's |
| fader ramp 20 ms | **not a QML concern**: the engine ramps its own gain and `MixerBridge` coalesces writes at ~50 ms with a flush on release. The QML writes exactly what it wrote before |

**No `Timer` in either file.** The only clock is `Date.now()` inside `pushPeak()`, and only to know whether
the 1.5 s dwell has elapsed when a sample arrives — no sample, no clock read, no animation.

Honesty details that fall out of this: a silent channel ends with `bodyDb = holdDb = −60`, every animation
finished, nothing scheduled. The dB text is the **fader gain** (the mockup's `.vol`/`.db` group, and the
egui shell's gain readout) — not the meter level; a gain at or above −6 dB is `Theme.warn`. A muted row keeps
its gain number, dimmed, because that is the value the user may want to adjust while muted.

## The clip latch

`peak >= 0.999` (the egui shell's threshold, `app/src/mixer.rs:124`) latches once. The latch is **owned by
the panel**, keyed by `channelId` (plus `"master"`), so a delegate that is destroyed by a width change or a
flick cannot lose one. It clears on: a click on the lamp (24 px hit area around the 4 px lamp), the row
menu's "Clear clip latch", the head's "1 clip" button (all latches), and nothing else — not time, not a
rebuild, not unmuting.

---

## How the meter costs nothing while the dock is hidden

This is the same gate the shell already uses for its sampling panels
(`statsBridge.setDockVisible("stats", statsPanel.visible)`, `Main.qml:419-423`): KDDW hides the dock's
content widget, so `MixerPanel.visible` is false.

- `MixerPanel.live = visible` and every row gets `live` (master included).
- In `ChannelStrip`, `live` is wired to `Behavior.enabled` on `bodyDb` — a **disabled Behavior does not
  create an animation at all** — and `pushPeak()` takes an early path that assigns the current sample,
  stops the hold cycle and returns. So no animation object exists, nothing is interpolated, nothing is
  scheduled.
- `SequentialAnimation` (peak hold) is only started when the hold rises and is stopped on every hidden/muted
  tick; it ends by itself after its pause and fall.
- Nothing is painted: the item is invisible, so the scene graph skips the subtree.
- What is left is the model traffic the shell already had: `MixerBridge` keeps its snapshot timer and emits
  `dataChanged` for the six delegates, whose bindings evaluate a handful of numbers. That policy is
  `mixerbridge.h`'s and was deliberately not touched.
- No `Timer`, no `RotationAnimator`, no always-on `Animation`, no `ShaderEffect`, no `MultiEffect`, no
  `layer.enabled`. Nothing added to the GPU path.

---

## Deliberate omissions (flag these in review)

1. **No amber mute key.** The mockup paints M-on amber, S-on accent, MON-on cyan. `FerrousButton` has only
   `selected` (accent) and `danger` (red, reserved for on-air/destructive), and forking its fill from this
   file would undo the one-button-language migration. M and S therefore share `selected`; the letter, the
   row's dimmed name/gain and the zeroed meter carry the difference. Wave 1 adding an "armed" (amber)
   variant to `FerrousButton` is the fix, and it is a one-line change here.
2. **No unity tick on the fader.** The tick's x depends on `FerrousSlider`'s handle width; drawing it from
   outside would drift from the knob at the ends. The gain readout is the precise value.
3. **No glow on the hold marker or the clip lamp.** The mockup uses `box-shadow`; in QML that is a blurred
   rect — GPU work `GPU-BUDGET.md` rejects.
4. **No "tail" gradient on a muted meter.** The ghost of the last level *is* the 250 ms fade to the floor; a
   gradient over a 22 px sliver is the "gradient squeezed into the fill" the rules forbid.
5. **No per-row LUFS text or loudness bar.** A 34 px row has no second line. The value is in the row's
   tooltip (`I −23.0 LUFS`) and its accessible description; the master block keeps I / TP / LRA.
6. **No track chips (1 2 3) in the row.** Six 10 px chips do not fit a two-column row; the mask is in the
   tooltip and the context menu (unchanged).
7. **No selected-row state.** The bridge has no selected-channel model; an accent bar would assert one.
8. **No sample-rate chip.** The bridge exposes no sample rate, and a number is never invented (the mockup's
   "48 kHz" chip is not implementable from the ABI).
9. **Kind marks are drawn from rectangles, not MDL2 glyphs.** A wrong codepoint is a tofu box, and the wave-1
   `Icon.qml` does not exist yet. When it lands, the mark block becomes `Icon { name: … }` — one place.
10. **No double-click-to-0 dB** on the fader (not a `FerrousSlider` behaviour, and a tooltip promising it
    would be a lie). Worth a follow-up, engine-side of the control.
11. **The master is a row, not the vertical mockup's strip.** A 240 px band leaves ~172 px under the rail and
    the head; the strip's name + 120 px fader/meters + dB + INT/TP + keys needs ~234 px. So the master is the
    same row (fader + meter + gain) with the strip's readouts stacked underneath it — its content order is the
    vertical page's (dB under the meter, INT/TP under that), and the strip's `top:30%` / `top:10%` hairlines
    are the same −18 / −6 dB thresholds this meter draws. A tall dedicated mixer window can revisit a true
    vertical strip later; this dock cannot fit one.
12. `loudnessFraction()` in both files is retained but not drawn (surface preservation), and
    `MixerPanel.meterFraction()` is likewise kept even though the meters use `ChannelStrip.dbFraction`.

---

## What the applier should check

- Cases 233–236 (device list keyboard path) read `openDevicesPopup`, `devicesOpen`, `outputDeviceListRef`,
  `inputDeviceListRef`, `selectedDesktopIndex`, `activateDevice`, `closeDevicesPopup` — all present.
- Case 381 (no stock controls) walks the mixer: the file uses `FerrousButton`, `FerrousSlider`,
  `FerrousEmptyState`, `DockRail`, plain items and one stock `ScrollBar` (not in `VerifyAudit`'s stock set).
- Case 331 (a11y): the panel root now has `Accessible.Grouping` + "Audio mixer"; the new focus stop (the row
  itself, for the tracks/delay menu) has `Accessible.name`, and the meter is a `ProgressBar` whose
  description is a bucket, never a 30 Hz number.
- Screenshots 54, 55, 91–93, 110–112 keep their file names but change shape — that is the point of the lane.
- The full `--verify` run is the gate: a lane that cannot build must not claim PASS.

## What was checked (and what was not)

- `qmlformat` (Qt 6.8.3) parses both files (exit 0).
- `qmllint` (Qt 6.8.3) against a copy in a temp directory with `Theme` registered as a singleton: no errors,
  no layout-positioning warnings, no missing properties. The remaining warnings are `unqualified access` for
  `mixerBridge` (a context property the linter cannot know), for outer ids inside `Repeater` delegates, and
  for `model.*` inside the delegate — the same warnings the two current files already produce.
- Not checked: rendering, the 150 %/1366 dock, and the master fader against a live engine. Those need the
  build and `--verify`.
- One real bug was found and fixed by the lint pass in the *existing* pattern: the two device-list delegates
  both used `HoverHandler { id: tap }`; they are now `tapOut` / `tapIn`.

## Token mapping (so the next reader does not re-litigate it)

| Asked for by the mockup | Used here |
|---|---|
| `--good #37e0a0`, `--warn`, `--live` | `Theme.meter`, `Theme.meterHot`, `Theme.meterPeak` (the shell's meter colours) |
| `--line` | `Theme.lineSoft` (hairlines) / `Theme.border` (popup edge) |
| `--accent2` (cyan, reporting) | not used: no reporting state in the mixer |
| radius 2 / 3 / 6 / 999 | `Theme.radiusXs` (meter well and its track), `Theme.radiusSm` (rows, device rows, context menu), `Theme.pill(h)` (the chip); the hairlines are 1 px (`Theme.dividerWidth`), not a 2 px radius |
| `34 px` rows, `13 px` kind icon, `8 px` meter, `22–24 px` keys | 34 (`MixerPanel.rowHeight`), `Theme.iconSm`,
`Theme.space3`, `Theme.controlSm` |
