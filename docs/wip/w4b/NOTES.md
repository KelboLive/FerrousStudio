# w4b — Scene transition: dialog + editor

**Status:** replacement files for `ui-qt/SceneTransitionDialog.qml` and `ui-qt/TransitionEditor.qml`.
Not built or run in the app: this lane may not run cmake, cargo, `ferrous_qt.exe` or git. What *was*
run is `qmllint` 6.8.3 and a `qml.exe` harness (both off-tree), described under *Checks*.

| File | Replaces | What it is |
|---|---|---|
| `SceneTransitionDialog.qml` | `ui-qt/SceneTransitionDialog.qml` (142 lines) | the per-scene override modal |
| `TransitionEditor.qml` | `ui-qt/TransitionEditor.qml` (657 lines) | the kind cards + the eight kinds' parameters; also embedded by Settings → Video |
| `NOTES.md` | — | this file |

Sources: `docs/mockups/ui-recovery.html` §3 (lines 908-1132: eight kind cards, stinger editor,
scrubber with the cut marker, missing-file state, disabled audio row), `docs/mockups/README.md`
(palette, 9 px floor, radius scale, states, honesty), `ui-qt/Theme.qml`,
`crates/ferrous-core/src/scene.rs:915-1050` (`TransitionKind`, `Transition`).

Both files are already listed in `ui-qt/CMakeLists.txt:185-186`. No new QML file, no new import in
the edited surface (the editor keeps `QtQuick`, `QtQuick.Controls`, `QtQuick.Dialogs`,
`QtQuick.Layouts`; the dialog now needs only `QtQuick` because its body is a `Flickable` and every
child is a local type), no C++/bridge change, no collection-schema change.

---

## Public surface — `SceneTransitionDialog.qml`

Everything `Main.qml`, `ScenesPanel.qml` and `SettingsDialog.qml` reach is unchanged. Grepped before
touching: `Main.qml:5517-5574, 5725, 7156`; `ScenesPanel.qml:148-175, 339-341`;
`SettingsDialog.qml:56-57, 877-886`; `docs/wip/w3b/ScenesPanel.qml:282-308, 603-605`.

| Member | Was | Now |
|---|---|---|
| `int sceneIndex`, `string sceneName` | open target | same |
| `var sceneTransition`, `var collectionTransition`, `var pendingValue` | input / draft / collection fallback | same |
| `bool dirty` | unsaved edits | same (still set only from `editor.edited`) |
| `openFor(index, name, transition, fallback)` | load + open | same signature; **mode is now reset per scene** (see *Behaviour fixes*) |
| `save()` | apply + close | same; **commits the editor first** |
| `setForVerify(useDefault, value)` | `openSceneTransitionForVerify` / `applySceneTransitionForVerify` path | same: writes through `editor.applyScene(sceneIndex, useDefault, value)` and returns the bool |
| `headerActions` | `Close` | `Close` + a state chip (`scene override` / `collection default`) |
| `footerActions` | `Cancel`, `Apply` (accent, disabled until dirty) | same, same enabled rule |
| `onAccepted` | dirty → save, else close | same |
| `title` / `subtitle` | “Scene transition” / “%1 · overrides …” | same strings |
| `footerText` / `footerTextWarn` | dirty warn / status text | same |
| `implicitWidth` | 560 | 560 |
| `implicitHeight` | 320 | content height: header + footer + 2 rules + editor + 24 px; `FerrousDialog` keeps its own 240 px floor |

**Added (nothing removed):** `string mediaError` — the engine’s own `stinger: …` line, passed to the
editor. Default `""`. See *The missing-file state*.

## Public surface — `TransitionEditor.qml`

| Member | Was | Now |
|---|---|---|
| `var transition`, `var fallback`, `bool allowDefault`, `bool useDefault`, `string statusText` | editor contract | same, same defaults |
| `signal edited(var value)` | the only write path | same; `null` still means “use the collection default” |
| `kinds` | 8 × `{id,label}` | **identical array** (cut, fade, fade_to_color, swipe, slide, stinger, matte, luma) |
| `directions`, `matteLayouts`, `wipes` | option lists | identical |
| `loading`, `kindId`, `kindObject`, `directionIndex`, `matteLayoutIndex`, `wipeIndex`, `invert`, `hexColor`, `mediaPath`, `lumaImage`, `softness`, `cutPointMs` | per-field state | same names/defaults |
| `indexForKind`, `indexIn`, `kindLabel`, `summary`, `hexFromBgra`, `bgraFromHex`, `load`, `buildKind`, `currentKind`, `commit`, `collectionDocument`, `applyCollection`, `applyScene`, `urlToPath` | the document + form API | same signatures and same JSON shapes |
| `implicitHeight` | `content.implicitHeight` | same |
| `edited` payload | `{ kind: buildKind(), duration_ms }`, `duration_ms = 0` for `cut` | byte-for-byte the same object shape |

**Added:** `int kindIndex`, `string mediaError`, `bool usingDefault`, `bool showDetails`,
`int kindGridWidth`, `int kindCardWidth`, `real cutFraction`, `kindHint(id)`, `kindGlyph(id)`,
`selectKind(i)`, `setCutFromFraction(f)`, `nudgeCut(ms)`, `timeText(ms)`, `axisLabel(slot)`,
`cutStatusText()`, `previewText()`, `hasMediaError()`, `missingMediaBehaviourText()`,
`entryPhrase(direction)`, `exitPhrase(direction)`, `monospace(fragment)`.

**Removed:** the internal `kindCombo` id only. Nothing outside the file referenced it (grepped
`kindCombo|durationSpin|cutSpin|useDefaultCheck|wipeCombo|matteCombo` — all hits were in
`TransitionEditor.qml` itself). `durationSpin`, `cutSpin`, `softnessSpin`, `mediaField`,
`lumaImageField`, the combos and the checks keep their ids.

---

## What changed

**Kind cards replace the type combo.** A 4 × 2 `Grid` of `Button`-based cards, one per
`TransitionKind` — exactly eight, none invented (`scene.rs:1005-1034`). Each card is a 12 px MDL2
glyph + an 11 px DemiBold label + a 9 px mono hint (`instant · no duration`, `lerp 0 → 1`,
`bgra fill`, `incoming moves`, `both move`, `video · cut point`, `mask from video`, `wipe map`).
Current = `Theme.accentSoft` fill + `Theme.accent` border; hover = `hover`/`hoverBorder`; keyboard
focus = a 2 px `Theme.text` ring drawn *outside* the card (nothing moves). Role is
`Accessible.RadioButton`, name = label, description = hint, checked = current. Cards are capped at a
620 px grid so the same component is not absurdly wide in Settings → Video (which embeds this editor
unchanged, `SettingsDialog.qml:877-886`).

**Stinger editor.** `Video` (path field + Browse, invalid ring when the media is known bad), the
**Audio row**, `Cut at` with the scrubber, `Duration`, then `Preview`. The scrub is a 22 px strip
with 1 px quarter ticks, an accent wash up to the cut, and an amber 2 px marker with `switch here`
(`ui-recovery.html:344-355`). It is scaled to the **transition window** (`duration_ms`), the only
length the model has; the mockup’s clip length needs a media probe that does not exist. Pointer
press/drag sets the cut on a 10 ms grid, Left/Right do the same from the keyboard, and the 10 ms
spin beside `Cut at` (the original control, 0–5000, step 10) takes an exact value and follows the
scrub; the duration spins in 50s (mockup Decisions, `duration`). The scrub is
`Accessible.role: Slider`. Cut > duration is legal: the marker parks at the end, the head turns amber
and reads “Past the … transition: the outgoing scene holds”, and the preview sentence says the
video’s tail is dropped.

**Audio row, disabled with the reason.** `TransitionKind::Stinger` is `{ path, cut_point_ms }`
(`scene.rs:939-944`): no track, no volume. The row is drawn as a lock + a flat track + `— dB` + a
`no field` chip, and the note says `TransitionKind::Stinger is { path, cut_point_ms }: no track and
no volume. Drawn disabled so the gap is visible, not hidden.` It is not a `Slider` and cannot be
dragged, because there is nothing to set. The mockup prints `0.0 dB`; that number has no field
behind it, so the value is an em dash (README: *a number is never invented*).

**Preview is a sentence, not a play button.** One sentence per kind, written from the renderer’s
actual behaviour, plus the note `Nothing plays on demand: the ABI has no transition preview call…`.
The stinger sentence is derived from `ferrous-engine/src/lib.rs:4634-4666` (the outgoing scene under
the video until `cut_point_ms`, then the incoming one), the matte sentence from `4668-4706`. Swipe
and Slide use the transition direction as the **travel** direction
(`ferrous-render/src/transitions.rs:30-38`), so the sentence says where the incoming scene enters and
where the outgoing one goes — a “Left” swipe enters from the right.

**Collection-default mode shows nothing else.** Ticked, the scene writes no `transition` key and the
cards and parameter rows are hidden; only the collection’s live value (`Fade · 300 ms`, 9 px mono,
right-aligned) and one line — “This scene writes no transition key, so it follows the collection,
including the next change made there.” — remain. Unticking commits a value through the same
`edited` path.

**Frame.** `FerrousDialog` (56 px header, 56 px footer, 1 px rules) unchanged; the scene name moved
to the subtitle (it used to be repeated as a body heading) and the override state is one header chip
(`scene override` accent / `collection default` faint). The body is a `Flickable` with
`boundsBehavior: StopAtBounds` and **no scrollbar** (the kit has no Ferrous scrollbar); the dialog’s
`implicitHeight` is its content height, and `FerrousDialog`’s own `Math.max(240, …)` gives the
collection-default state a 240 px floor. The stinger state measures ~615 px, so it fits a 725 px
window whole; the missing-file state is ~730 px and scrolls in that window instead of painting over
the footer.

**Behaviour fixes carried in the same diff**

- `openFor()` sets `editor.useDefault` *before* assigning `sceneTransition`. The old binding
  (`useDefault: dialog.sceneTransition === null` in the editor declaration) broke the first time the
  user toggled the check, so the next scene opened with the previous scene’s mode. `setForVerify()`
  still sets the mode explicitly, so the verify path is unchanged.
- `selectKind()` is a no-op on the already-selected card, so merely re-clicking the current kind no
  longer marks the dialog dirty.
- `save()` calls `editor.commit()` before `applyScene`, so a path typed but not yet committed is not
  written stale. `setForVerify()` does **not** go through `save()` and keeps its exact old body.
- Luma’s wipe / softness / invert were three controls on one 560 px row (~586 px of preferred width);
  they are now two rows, and the wipe combo fills.

---

## The missing-file state

The shell cannot stat a path from QML and there is no media-probe ABI, so **no file check is
invented**. The state is driven by one input: `mediaError` on the dialog, forwarded to
`TransitionEditor.mediaError`. Empty means “nothing is known”, never “the file is fine”.

When it is set and the kind is stinger (or matte):

- the `Video` field gets the invalid (2 px warn) ring;
- an inline amber block shows “The stinger video is not there. The path is kept, so nothing else is
  lost.” and then the engine’s line **verbatim**, in 9 px mono (the mockup’s
  `stinger: The system cannot find the file specified. (os error 2)`);
- one sentence states what the engine really does without the video — stinger: the outgoing scene is
  held until the cut, then the incoming one; matte: the outgoing scene is held for the whole
  transition; neither plays a video (`ferrous-engine/src/lib.rs:4634-4706`);
- `Fix` offers **Use Cut instead** (a real edit) and says the cut point and duration stay in the
  editor.

The engine emits that line itself: `log::warn!("stinger: {e}")` at
`crates/ferrous-engine/src/lib.rs:4196`, in the media-open path at `4178-4207`. Wiring it is a host
job: whatever reads the engine log can pass that line into `transitionDialog.mediaError`
(`ScenesPanel.qml:339-341` owns the instance today). Until then the block stays hidden — the honest
result, not a missing feature that pretends to check the disk.

## The control with no model field behind it

**The audio volume row.** `TransitionKind::Stinger { path: PathBuf, cut_point_ms: u32 }` is the whole
variant (`crates/ferrous-core/src/scene.rs:939-944`); there is no audio track, no path for one, and
no volume, so the row cannot write anything. It is present, disabled, labelled `no field`, and
explains itself. (Separately, the mockup’s `Play preview` button has no **method** behind it either:
no ABI call plays a transition on demand. That button is not drawn at all and the preview block says
why.)

## Mockup elements deliberately not drawn

1. **`1.20 s · alpha` badge** on the video row — needs a media probe (duration + alpha), no ABI.
   The stage capture says so (`ui-recovery.html:1099`).
2. **The clip-length axis / “of the 1.20 s clip”** — the axis is the transition window; the clip’s
   own length is unknown.
3. **`0.0 dB`** on the audio row — no field, no number.
4. **`Play preview`** — no ABI call; the note replaces it.
5. **A second `Browse…` in the fix row** — the video row’s Browse is 40 px above it; the fix row
   keeps the one action the error actually needs (switch to Cut).
6. **The cut value as plain mono text** — the mockup prints `520 ms` there. It is a 10 ms
   `SettingsDragSpin` instead, because that is the original control and the only way to type an exact
   cut point without a media probe; the scrub and the axis are unchanged around it.

## Tokens

- Type: 9 px (`fontMicro`) for hints, chips, axis, the engine line; 10 (`fontMeta`) for notes, the
  preview sentence and the cut time; 11 (`fontTable`) for card labels; 12 (`fontBody`) for field
  labels. No fractional `pixelSize`.
- Space: `space1…space6`; control heights `controlSm`/`controlMd`; `dividerWidth`, `focusWidth`,
  `disabledOpacity`.
- Radius: `radiusControl`, `radiusSm`, `radiusXs`, pills via `Theme.pill(h)`.
- Colour: only `Theme` tokens plus washes computed from them (`Qt.rgba(Theme.accent…, 0.20)` is
  `Theme.accentSoft`; the amber error block is `Theme.warn` at 8 % fill / 34 % border; the card wash
  is `accentSoft`). No gradients (README: one palette, no hard gradients).
- Glyphs are Segoe MDL2 Assets (`Theme.iconFont`), rendered in the smoke pass: `E8C6` Cut, `E706`
  Fade, `E790` Fade to Color, `E72A` Swipe, `E7C2` Slide, `E768` Stinger, `E81E` Track Matte, `E7A1`
  Luma Wipe, `E72E` lock, `E7BA` warning. Swap any of them in `kindGlyph()` if the reviewer prefers
  the wave-1 SVG set — that needs `Icon`/`import FerrousShell`, which this lane may not add.

## Checks

- `qmllint` 6.8.3 against a scratch copy of `ui-qt` (all 61 `.qml` files + a generated `qmldir`, so
  the local component types and the `Theme` singleton resolve): **0 warnings** on
  `SceneTransitionDialog.qml`; `TransitionEditor.qml` has 8 `unqualified` warnings, all of them
  outer-id reads from a delegate or a function (`root.kindCardWidth`, `strip.width`, `cutSpin`,
  `engineBridge.collectionJson`). They are the same class the shipped file already has (it read
  `engineBridge` and `kindCombo` the same way) and the repo uses no
  `pragma ComponentBehavior: Bound` anywhere. No syntax, type, duplicate-id or layout-positioning
  warnings remain.
- `qml.exe` smoke renders of the real files (Graphite): the dialog with a Stinger/1200 ms scene, the
  same with `mediaError` set (also at a 725 px window, where the body scrolls and the footer stays
  intact), the collection-default state, and the editor alone for Luma Wipe, Fade to Color, Swipe and
  Cut. Checked in the images: all eight cards fit a 560 px dialog, no horizontal overflow
  (content stays inside x 24-583), the missing-file block and its Fix row appear only with
  `mediaError`, the duration/colour/luma rows fit, every glyph renders (no tofu), and the footer
  keeps `Apply` disabled while clean. Not photographed: Studio Glass and Broadcast (the verify cases
  269-272 already do that in the app).
- **Not run:** cmake, cargo, `ferrous_qt.exe`, git; no golden-image or SSIM comparison (no pixels
  changed in the preview/compositor, so none applies).

## Applying this

1. Copy the two files over `ui-qt/SceneTransitionDialog.qml` and `ui-qt/TransitionEditor.qml`.
   Nothing else changes: both are already in `CMakeLists.txt`, no new QML type, no bridge.
2. `--verify` cases 265-273 (`Main.qml:5487-5574`) drive the same entry points and will photograph
   the new layout into `264/265/266-scene-transition-*.png`; the scene/collection write and clear
   logs are produced through `setForVerify()` exactly as before. Settings → Video (`261/262/263`)
   now shows the card grid.
3. Worth a human pass in the shell: pick each of the eight cards, drag the cut marker past the
   duration and back, tick “Use collection default” and reopen a scene that has an override, and
   check the dialog in all three themes.
4. Photographing the missing-file state needs a verify hook that sets
   `transitionDialog.mediaError = "stinger: The system cannot find the file specified. (os error 2)"`.
   That hook is not added here because it needs `ScenesPanel` (w3b owns that file); the property is
   public for exactly that.
