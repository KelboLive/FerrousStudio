# Studio mode (L1) — shell wiring

Status: **implemented, built, run and gated** on `ui/modern-shell` (commit `10c2ca2`; the lane was not
allowed to build, the main session owns `cmake --build`, `--verify` and the commit). Base:
`ui/modern-shell`, 2026-12-07. Verified with `--studio-mode`: the preview ring is 1280x720 BGRA8 and
the pane draws it; evidence `studio-mode-1440x725.png`.

The Rust side is finished (`ferrous_studio_state_json`, `ferrous_studio_set_enabled`,
`ferrous_scene_set_preview`, `ferrous_studio_trigger`, the `"preview"` shared-ring target, and the
render half in `docs/archive/PLAN-STUDIO-RENDER.md` §Status). This lane only wires the shell to it.

## What the shell now does

| Piece | File | What it is |
|---|---|---|
| `EngineBridge` | `enginebridge.h/.cpp` | Resolves the four studio exports (optional, like `statsJson`/`audioSnapshot`). `studioFfiAvailable()`, `studioStateJson(QString*)`, `studioSetEnabled(bool)`, `sceneSetPreview(QString)`, `studioTrigger()`. A missing export leaves studio off with a reason, never a crash. |
| `StudioBridge` | **new** `studiobridge.h/.cpp` | Polls `ferrous_studio_state_json` every **500 ms** (2 Hz; not per frame, not per pane). Exposes `available`, `enabled`, `previewScene`, `programScene`, `previewIndex`, `programIndex`, `recovering`, `reason`, `statusText`, plus the ring state (`live`, `fps`, `width`, `height`, `generation`, `frames`). Invokables `setEnabled(bool)`, `setPreviewScene(name)`, `take()`, `refresh()`, and the demand-only `paneVisible`. |
| `StudioTextureItem` | same header/cpp | The scene-graph consumer for the `"preview"` target (BGRA8 + shared fence, one lease per painted frame, `free_value` signalled from `afterFrameEnd`). No read-back, no copy, no second render. |
| `main.cpp` | UI | Constructs `StudioBridge studio(&bridge)` next to `verticalPreview`, registers the `studioBridge` context property, logs FFI/target availability. |
| `Main.qml` | UI | `paneVisible` binding (`previewPanel.visible && previewPanel.studioPaneVisible && window shown`), a command-palette entry, and `studioMode: studioBridge.enabled` on the Preview dock. |
| `PreviewPanel.qml` | UI | The 16:9 Studio pane (picture + preview-scene selector + Fade), the checkable **Studio mode** chip in the preview bar, and the wedge/slot rule below. |
| `CMakeLists.txt` | build | `studiobridge.h/.cpp` added to the `FerrousShell` QML module `SOURCES` (the `VerticalPreviewController` precedent), not to `add_executable`. |

## Data flow

```text
user clicks "Studio mode" (preview bar chip / palette)
        │
        ▼
StudioBridge::setEnabled(true)
        │  one fresh state read first (so a click right after startup is not refused by a stale read)
        │  refuse locally while `available` is false  -> reason, toggle stays off
        ▼
ferrous_studio_set_enabled(1)          (engine starts at the program scene)
        │
        ▼
StudioBridge::refresh()  ->  ferrous_studio_state_json  (every 500 ms too)
        │        available / enabled / preview_scene / program_scene / recovering
        ▼
Main.qml binding: studioBridge.paneVisible = previewPanel.visible && studioPaneVisible
        │
        ▼
ferrous_preview_shared_enable_target("preview", BGRA8, 30 fps, 1 consumer)
        │        withdrawn when the mode is off, the pane is hidden, or the engine goes away
        ▼
engine render loop: composes the preview scene -> publishes the "preview" ring
        │
        ▼
StudioTextureItem: acquire_target("preview") -> OpenSharedResource1/OpenSharedFence
        -> Wait(signal_value) before Qt draws -> Signal(free_value) in afterFrameEnd
```

Writes then re-read: after `set_enabled`, `scene_set_preview` and `studio_trigger` the bridge reads
the state again and the UI shows the engine's answer, never a shell-invented one. A take swaps
preview and program, so the pane's selector, the program scene name and the Fade key all follow the
same 2 Hz read.

Hot path: the only engine state call is the 500 ms read. `StudioTextureItem` has the same 16 ms
liveness tick as the program/vertical panes, but that tick only reports "this pane is live" to the
shared preview driver (`requestPreviewFrame`) so one window frame is requested per period; it never
polls the engine. The per-painted-frame `acquire_target` is the ring protocol itself (a slot lease
+ fence), the same call the program pane already makes.

Failures the shell handles:

* **No studio exports** (older `ferrous_ffi.dll`): `ffiAvailable:false`, chip/palette disabled with
  the reason, nothing requested.
* **`available:false`** (CPU compositor or a renderer that cannot host a ring): enabling is refused
  locally (and by the engine, `FERROUS_E_UNSUPPORTED`). This is the CPU-fallback rule: availability
  false must never enable.
* **Engine restart / `probe()`**: the ring request is dropped, the state is cleared, and the next
  500 ms read re-requests on the engine's answer (studio is off on a new handle). The item keys its
  slots by generation and re-opens the new one.
* **GPU epoch / compositor rebuild** (video resize, device loss): the ring request is dropped and
  re-issued on the new generation while the mode survives (the state is engine-owned and
  `apply_settings` keeps it). `recovering:true` keeps the last frame and disables Fade.
* **`recovering:true`**: the pane keeps its last frame (the item holds the previous generation) and
  the notice says the GPU is rebuilding; Fade is disabled until the read clears.
* **Stall** (requested, no frame for 4 s): one bounded disable+enable (two per session window), the
  same recovery the program/vertical panes use.

## Placement decision for the 16:9 pane

`PreviewPanel.qml`'s stage is `.duo`: the program screen plus the mockup's 72 px 9:16 PVW wedge
(`ui-studio-v4.html:84,92`).

* **Studio mode off (default):** unchanged — program screen + 9:16 wedge bound to the `"vertical"`
  ring, "No vertical output" until it publishes.
* **Studio mode on:** the 16:9 pane takes the wedge's slot (`studioPaneVisible`), the wedge is hidden
  (`pvwVisible` adds `!studioPaneVisible`), and the vertical ring is withdrawn while the pane is up
  (`Main.qml`'s vertical `paneVisible` binding uses `pvwRingWanted`). Two preview consumers at once
  would compose two preview pictures for one screen; the wedge returns as soon as Studio mode is off.
  A *refused* enable does not open the pane: the chip (or the palette) posts one warning toast with
  the engine's reason, so the vertical wedge is never taken away by a failed click.

The pane is `stage.width * 0.34` wide, 16:9, bottom-aligned with the program screen like the wedge;
under it are the preview-scene `FerrousCombo` (the engine's scene list, `textRole: "name"`) and the
accent Fade button. In Program/Vertical frame modes (`view.mode != 0`) the pane is not shown and the
`"preview"` ring is not requested (an unheld target does not compose).

### Known gap: the View menu row

The requested checkable **View → Studio mode** row lives in `ui-qt/ViewMenu.qml` with its state and
signal in `ui-qt/Toolbar.qml`; both are **outside this lane's file list**, so the row is not added
here. Studio mode is still user-selectable (preview-bar chip + command palette). The main session
can add the row in one place each — this is the exact patch:

```qml
// Toolbar.qml: beside the other dock flags
property bool studioMode: false
signal studioModeToggled(bool on)

// ViewMenu.qml: after the "Vertical canvas" row (or before "Settings…")
MenuRow {
    text: qsTr("Studio mode")
    checkable: true
    checked: menu.host !== null && menu.host.studioMode
    enabledRow: studioBridge.enabled || studioBridge.available
    onActivated: { menu.close(); menu.host.studioModeToggled(!menu.host.studioMode) }
}
```

and in `Main.qml`'s `Toolbar { ... }`: `studioMode: studioBridge.enabled` plus
`onStudioModeToggled: function (on) { studioBridge.setEnabled(on) }`. Until then the chip is the
product control; the palette entry is the keyboard route.

## GPU cost (from `docs/archive/PLAN-STUDIO-RENDER.md` §Measurements)

Studio **off** is counter-identical to before on all six `render_bench` rows (the hard rule).

Studio **on**, one consumer holding the preview at 30 fps, 1080p program scene:

| Counter / resource | Value |
|---|---|
| `compose_passes` / frame | 1.00 → **1.50** (90 passes in 60 frames, not 120) |
| `layer_draws` / frame | 3.00 → 4.50 |
| read-backs / copies / NV12 / damage | **unchanged** (the pane never reads back) |
| preview pass GPU time | ≈ 0.025–0.031 ms |
| Windows `GPU Engine 3D` | 11.1 % (nobody holds) → 17.5 % at 30 fps, 13.4 % at 15 fps |
| VRAM | +25.3 MB (the 1080p preview ring: 23.7 MB + ~1.6 MB caches) |
| program picture | bit-identical with/without the preview (side render) |

The shell's contribution to that is the ring request (30 fps, one consumer) and one texture import
per painted frame; the pane adds no compose of its own. The cost only exists while Studio mode is on
**and** the pane is on screen; the pane requests nothing otherwise, and the 9:16 vertical wedge is
withdrawn while the studio pane is up, so the two are not paid for at once.

## What the main session must build and test

Build (gate):

```powershell
cmake --build ui-qt\build            # after the normal configure; no new CMake options
```

Watch for: `qmltyperegistrar` registering `StudioTextureItem`, and `/W4 /WX` on the new `.cpp`
(it is a close port of `verticalpreviewcontroller.cpp`'s consumer, but this lane could not compile).

Behavioural checks (normal launch, RTX machine, engine with the render half):

1. **Off by default**: fresh launch, View-menu/palette/chip all show Studio mode off; the program
   preview is live; no `"preview"` target in `[studio]` logs; `compose_passes` unchanged.
2. **Enable**: chip (or palette) → `[studio] enabled`, the 16:9 pane replaces the wedge, selector
   shows the program scene, `[studio] first preview frame WxH slot … generation …`, Fade enabled.
3. **Preview scene**: pick another scene → engine log/state shows `preview_scene` moved, the pane
   changes, the program stays (check the Scenes dock "on air").
4. **Take**: Fade → preview and program swap in the pane/selector and the Scenes "on air" row; the
   transition plays once; the pane keeps a picture (a generation change is fine).
5. **Off**: chip → pane closes, the wedge returns (with the vertical ring if a vertical canvas
   exists), `[studio] disable_target`, no preview compose in Stats counters.
6. **CPU fallback**: Settings → Video → Renderer `Cpu` (the settings document's
   `video.renderer: "Cpu"`), which forces the CPU compositor and makes the engine report
   `available:false`. The chip must refuse to enable, the pane must show the reason ("needs the GPU
   compositor…"), and Fade must stay disabled. (`FERROUS_STUDIO_FORCE_AVAILABLE=1` only exists in
   debug builds and makes the FFI *claim* availability with no picture; use it to exercise the
   state/write paths, not as the CPU-fallback test.)
7. **Device loss**: `FERROUS_FORCE_DEVICE_LOSS=120,3000` while studio is on → banner appears, the
   pane blinks, re-opens the new generation by itself, studio stays enabled.
8. **Restart**: status-bar Re-scan while studio is on → the mode comes back off (a new handle) with
   no crash, and can be enabled again.
9. **A11y**: Tab reaches the Studio chip, the preview-scene combo and Fade; names/descriptions are
   the strings in `PreviewPanel.qml`; Fade's description changes with the disabled reason; no focus
   stop that does nothing.
10. **GPU budget**: `pwsh -File tools/gpu-probe.ps1 -Launch` with studio off vs on (pane visible),
    plus one recording run; compare with the table above. Studio off must be unchanged.

`--verify` cases: the suite has no studio case yet (this lane did not add one inside the shared
verify state machine). The smoke that matters is that no existing case regresses: the Preview dock
renders, the vertical wedge case still passes with Studio off, and `qml.loadFromModule` has no new
warnings. A follow-up can add `verifyStudioMode()` driving `studioBridge.setEnabled/…` with an
injected state document the way `SharedPreviewController` injects GPU state.

## Risks / notes for the reviewer

* **The consumer is duplicated, not shared.** `VerticalTextureItem` is hard-wired to the `"vertical"`
  target (`verticalpreviewcontroller.cpp`'s `kTargetName`) and `TextureItem` is hard-wired to the
  program ring, so the `"preview"` consumer is a close port of `VerticalTextureNode` in
  `studiobridge.cpp`. Folding all three into one target-parameterised item is the right cleanup, but
  it needs edits to `verticalpreviewcontroller.*`/`textureitem.*`, which are outside this lane.
  Until then, a bug fixed in one consumer must be fixed in the other.
* **30 fps comes from `EngineBridge::previewSharedEnableTarget`**, which applies
  `FERROUS_VERTICAL_RING_FPS` (default 30) to every named target. That matches the plan's preview
  default; if the studio pane ever needs its own rate it needs a new parameter (not done here).
* **Concurrent edit seen**: while this lane was working, `PreviewPanel.qml`
  (`pvwRingWanted`) and `Main.qml` (the vertical `paneVisible` binding) changed from the version
  this lane started from. `pvwRingWanted` referenced `verticalKnown`/`verticalHeight` without the
  `view.` scope, which would have broken the vertical ring demand with a QML `ReferenceError`; this
  lane corrected it to `view.verticalKnown`/`view.verticalHeight` (PreviewPanel.qml is this lane's
  file). Re-check the merge if the other change lands again.
* **Hidden pane on a non-ring fallback.** The pane withdraws the `"preview"` target when it is not
  on screen (GPU-BUDGET). If the *program* ring has also fallen back (a native child preview or an
  unsupported ring), `SharedPreviewController` turns the engine's CPU preview back on for that
  fallback, and with studio mode still enabled the engine can take its CPU studio compose path
  (`preview_due`) for a pane nobody sees. The normal path (both rings on the GPU) never does this,
  because the CPU preview is off while the program ring is the source. Worth a follow-up: disable
  studio mode (or keep the preview target enabled but unheld) when the pane is hidden for long.
* The pane shows the *engine's* reason for every disabled state; do not replace those strings with
  invented ones. `studioBridge.reason` also carries the last failed write for 4 s.
