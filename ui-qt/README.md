# Ferrous Studio — Qt 6/QML shell (connected vertical slice)

First connected slice of the Qt Quick shell on branch `ui/modern-shell`. It
loads the real `ferrous_ffi.dll`, creates a live `FerrousEngine`, uses the
99-check parity theme from `qt-theme-spike/`, and hosts the production preview:
the **engine's shared D3D12 preview ring** imported into the Qt Quick scene
graph inside `previewArea`. A local synthetic D3D11 gradient is the warm
fallback while the engine starts or if the ring is unsupported, and the old
**native child-HWND preview** remains the last-resort diagnostic path behind the
toolbar toggle.

The layout is now **KDDockWidgets 2.5.1 (QtQuick frontend)**: the declarative
docks are Scenes (left), Sources (left, below Scenes), Preview (centre, hosting
the shared-texture `TextureItem`), Controls (right, four engine outputs),
Properties (right, below Controls), Mixer (bottom, engine audio channels), Stats +
Performance (live engine statistics and 30 s performance graphs in a nested bottom-right
split), the
closed-by-default **Browser** dock (View → Browser) that hosts a live WebView2
page, the closed-by-default **Soundboard** dock (View → Soundboard) that hosts
the 4×4 pad grid and inline pad editor, and the closed-by-default **TikTok
LIVE** / **TikTok LIVE Chat** docks (View → …) that talk to the headless TikTok
service through `ferrous_tiktok_ffi.dll`, and the closed-by-default **Multiview**
dock (View → Multiview / projectors dock) that edits and previews the
multiview/projector configuration from `ferrous_multiview_ffi.dll`, and the
closed-by-default **Vertical** dock (View → Vertical canvas dock) that plans,
edits and validates the scene's vertical placements with
`ferrous_vertical_ffi.dll`. The **VST3**
tab in the Properties group hosts a plugin through `ferrous_vst3_ffi.dll` (scan,
parameters, programs, state and the plugin's own editor in a native child window).
Panels can be tabbed together, floated into real native windows, split arbitrarily,
and re-docked by dragging. A versioned `ferrous.dock-layout` envelope persists the
workspace.

Scenes, Sources and Properties are **engine-backed**: `EngineBridge` parses
`ferrous_engine_collection_json()` into `scenes`/`sources`, and the panels call
the `ferrous_scene_*` / `ferrous_source_*` CRUD entry points. The collection is
read back after every mutation and refreshed on engine events. Controls and
Mixer are engine-backed too: `ControlsBridge` drives record/stream/replay/
virtual-camera through the output ABI, and `MixerBridge` is the mixer channel
model over `ferrous_audio_snapshot`. See “Controls dock (engine outputs)” and
“Mixer dock (engine audio)”.

**Setup & Benchmark** (View → Setup & Benchmark…) is the first piece of the Qt
Setup wizard: a QML dialog that runs the bounded auto-tune sweep through
`ferrous_autotune_ffi.dll`, shows phase/progress, presents the recommendation and
applies it through `ferrous_engine_apply_settings_async` on request. It is a
Popup, not a dock: the dock manifest and schema are unchanged. See “Setup &
Benchmark (Auto-tune this PC)”.

The rest of the wizard is now wired the same way, as three more overlay Popups
(no docks, no native child HWNDs): **Pre-flight checks** (`Pre-flight checks…`,
`ferrous_preflight_ffi.dll`), **Import from OBS** (`Import from OBS…`,
`ferrous_obsimport_ffi.dll`) and **Save diagnostics** (`Save diagnostics…`,
`ferrous_diagnostics_ffi.dll`). The same View menu also has **Settings…**. The
OBS import previews a collection and only changes the workspace on Confirm; the
profile is a separate choice. Pre-flight rows carry safe fix actions (open
Settings, focus a field, show the folder). Diagnostics always calls the consent
preview first, writes one local .zip on request and never uploads it.

The shell still starts and renders without the DLL: the engine chip reports
`engine: not built`, the preview keeps rendering its local shared texture, and
every other control works.

- Window: 1440 × 860 (min 1100 × 700), both clamped to the screen's available
  logical area so a 1366×768 panel at 125 % (1092×614) fits; Qt **6.8.3
  msvc2022_64**, Release.
- Renderer: QRhi **Direct3D11**, set explicitly before the first window.
- Theme: `Theme.qml` singleton copied from the theme spike (Graphite, Studio
  Glass, Broadcast; glass levels 0/1/2; exact `theme.rs` tokens) plus
  `GlassBackdrop.qml` for the static Studio Glass blobs. Keyboard shortcuts are
  `1`/`2`/`3` (palette) and `Ctrl+,` (Settings); the toolbar buttons switch
  palettes, and its `S`/`L`/`F` **buttons** set the glass level (they are button
  labels, not shortcuts).
- Engine: `EngineBridge` resolves every FFI symbol explicitly, checks
  `FERROUS_ABI_VERSION`, starts the engine with `ferrous_engine_start_async`,
  applies settings with `ferrous_engine_apply_settings_async`, polls
  `ferrous_engine_poll_event` from a 50 Hz GUI timer, keeps the last 100 events
  in memory, and destroys the handle before the DLL is released. Older DLLs
  without the async entry points fall back to the original synchronous path.
- Preview: `SharedPreviewController` chooses between the engine shared ring
  (`EnginePreviewSource` + `ferrous_preview_shared_*`) and the local
  `VideoProducer` gradient; `TextureItem` samples the engine ring first and
  falls back per frame, drawing straight into the window's own scene graph (no
  `layer.enabled`, no mask FBO, no offscreen copy). The rounded corners are four
  anti-aliased corner slivers painted over the picture by one `Shape` in
  `previewArea.color` (`Theme.bg`) at `Theme.radiusControl` — the C3 approach
  (U14), described under “Floating the Preview dock”. `PreviewController` still
  owns the optional child-HWND/swap-chain last resort.
- Browser: `WebViewHost` hosts a windowed Microsoft WebView2 controller as a
  native child of the Qt top-level, over `BrowserPanel.browserItem`. It is
  created lazily on first open, tracks the placeholder in physical pixels,
  clips with `SetWindowRgn`, and bridges focus both ways. The shell keeps the
  egui app's airspace policy: in-scene QML overlays hide the page, native
  popup windows do not.
- TikTok LIVE: `TikTokBridge` loads `ferrous_tiktok_ffi.dll` with `QLibrary`
  (environment, exe dir, build tree), creates the headless service handle from
  the persisted `tiktok.json`, polls its bounded event queue at ~30 Hz plus a
  queued notify wake-up, and exposes account/room/chat state to
  `TikTokDock.qml` / `TikTokChatDock.qml`. `go_live` → `take_start_result` hands
  the server/key to the engine stream output; the key is wiped and never
  logged. A missing DLL disables the docks and leaves the rest of the shell
  untouched.
- VST3: `Vst3Bridge` loads `ferrous_vst3_ffi.dll` with `QLibrary`, scans on the
  worker thread, loads one plugin, mirrors parameters/programs into bounded
  models, saves/restores state and hosts the plugin's own editor in a dedicated
  Win32 child HWND (`Vst3EditorHost`). The editor closes before the plugin is
  destroyed; a missing DLL or a plugin without a view only disables the VST3
  tab. See “VST3 plugin dock”.
- Remote control: `RemoteBridge` hosts the obs-websocket v5 server through
  `ferrous_remote_ffi.dll` + `ferrous_remote_dispatch_ffi.dll`, polls it at
  30 Hz, answers requests from the engine FFI and emits tracker events.
  Settings → Remote control owns the enable/port/password/network card. See
  “Remote control (obs-websocket v5)”.

## Build

Prerequisite: KDDockWidgets 2.5.1 with the QtQuick frontend and its QML
module. The spike's build tree works unchanged:

```bat
call "C:\Program Files\Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvars64.bat"

cmake -S D:\KDDockWidgets -B D:\build\kddw -G Ninja ^
      -DCMAKE_BUILD_TYPE=Release ^
      -DKDDockWidgets_FRONTENDS=qtquick ^
      -DKDDockWidgets_QML_MODULE=ON ^
      -DKDDockWidgets_EXAMPLES=OFF ^
      -DKDDockWidgets_TESTS=OFF ^
      -DCMAKE_PREFIX_PATH=D:\Qt\6.8.3\msvc2022_64 ^
      -DCMAKE_INSTALL_PREFIX=D:\build\kddw-install
cmake --build D:\build\kddw
cmake --install D:\build\kddw
```

Then build the shell from the repository root in the same developer prompt.
The KDDW install prefix is needed for the CMake package and the KDDW build tree
is needed for the QML module (`com/kdab/dockwidgets`):

```bat
cmake -S ui-qt -B ui-qt\build -G Ninja -DCMAKE_BUILD_TYPE=Release ^
      -DCMAKE_PREFIX_PATH="D:\Qt\6.8.3\msvc2022_64;D:\build\kddw-install" ^
      -DKDDW_QML_IMPORT_DIR=D:/build/kddw
cmake --build ui-qt\build
```

The target is `ferrous_qt`; the executable is `ui-qt\build\ferrous_qt.exe`.
MSVC builds with `/W4 /permissive- /utf-8 /WX`; the current source is
warning-clean. `-DKDDW_QML_IMPORT_DIR` defaults to `D:/build/kddw`; override it
if KDDW is installed elsewhere. CMake fails the module copy with a warning when
that directory does not contain `com/kdab/dockwidgets`.

The Browser dock needs the Microsoft.Web.WebView2 native SDK (headers and
`WebView2Loader.dll`). The spike's extracted package is used by default:

```bat
cmake -S ui-qt -B ui-qt\build -G Ninja -DCMAKE_BUILD_TYPE=Release ^
      -DCMAKE_PREFIX_PATH="D:\Qt\6.8.3\msvc2022_64;D:\build\kddw-install" ^
      -DKDDW_QML_IMPORT_DIR=D:/build/kddw ^
      -DWEBVIEW2_SDK_DIR=D:/Kelbo AI Dashboard Projects/FerrousStudio/qt-webview-spike/sdk/build/native
```

`WEBVIEW2_SDK_DIR` defaults to
`<repo>/qt-webview-spike/sdk/build/native`; that spike directory is untracked,
so a fresh clone must extract the NuGet package
(`qt-webview-spike/download-sdk.ps1`, or any 1.0.4370.x `build/native` tree)
and set `WEBVIEW2_SDK_DIR`. CMake fails with a clear message before compiling
if `include/WebView2.h` is absent. The post-build step copies
`WebView2Loader.dll` and `ui-qt/web/` next to the executable;
`tools/package-qt.ps1` stages `web/browser-home.html` and asserts it, so the
Browser dock does not fall back to `https://example.com/`.

`textureitem.cpp` links `Qt6::GuiPrivate` for the semi-public QRhi headers, the
same as `qt-texture-spike/`. The KDDW config unconditionally calls
`find_dependency(Qt6Widgets)` even for a QtQuick-only build, so Qt Widgets must
be present at configure time.

Build the engine DLL first (or use an existing `target\release\ferrous_ffi.dll`):

```bat
cargo build --release -p ferrous-ffi
```

The connected panels need the scene/source CRUD exports
(`ferrous_scene_*`, `ferrous_source_*`). A Phase 1 DLL that lacks them still
loads and reports `unsupported (-6)` per mutation, but the lists stay read-only.
The Controls dock additionally needs the output exports
(`ferrous_record_*`, `ferrous_stream_*`, `ferrous_replay_*`, `ferrous_vcam_*`,
`ferrous_outputs_get_json`) and the Mixer dock needs the audio mixer exports
(`ferrous_audio_count/get/snapshot/state_json/devices_json/set_*`). Those are
optional at load time: the panels report “NO OUTPUT FFI” / “NO AUDIO FFI” and the
rest of the shell is unchanged. Check with `dumpbin /exports ferrous_ffi.dll`.
CMake copies `target\release\ferrous_ffi.dll` next to the exe after linking when
it exists. Manual copy is equivalent:

```bat
copy /Y target\release\ferrous_ffi.dll ui-qt\build\
```

The TikTok docks need `ferrous_tiktok_ffi.dll` beside the exe as well. CMake
copies it when present; a missing copy only disables those docks (it is loaded
with `QLibrary`, not linked):

```bat
cargo build --release -p ferrous-tiktok-ffi
copy /Y target\release\ferrous_tiktok_ffi.dll ui-qt\build\
```

The VST3 tab needs `ferrous_vst3_ffi.dll` and, for offline evidence, the test
bundle staged under `ui-qt\build\vst3-plugins`. CMake copies both when present:

```bat
cargo build --release -p ferrous-vst3-ffi
cargo build -p vst3-test-gain
copy /Y target\release\ferrous_vst3_ffi.dll ui-qt\build\
```

A missing VST3 DLL is non-fatal (the dock reports “VST3 bridge unavailable”).

The Setup dialog needs `ferrous_autotune_ffi.dll` beside the exe (also loaded
with `QLibrary`, so a missing copy only disables Auto-tune). The header is
`crates/ferrous-autotune-ffi/include/ferrous_autotune.h`:

```bat
cargo build --release -p ferrous-autotune-ffi
copy /Y target\release\ferrous_autotune_ffi.dll ui-qt\build\
```

CMake copies it when present and `package-qt.ps1` stages and checks it with the
other FFI DLLs.

The Settings window needs `ferrous_config_ffi.dll` beside the exe (loaded with
`QLibrary`, so a missing copy only disables Settings). Header:
`crates/ferrous-config-ffi/include/ferrous_config.h`:

```bat
cargo build --release -p ferrous-config-ffi
copy /Y target\release\ferrous_config_ffi.dll ui-qt\build\
```

CMake copies it when present; `package-qt.ps1` requires, stages and asserts it
and checks the staged process loaded it. `SettingsDialog.qml` imports
`QtQuick.Dialogs`, so the package also needs `qml\QtQuick\Dialogs\qmldir`
(windeployqt deploys it). When running directly from the build tree, main.cpp
adds the compile-time `QT_QML_IMPORT_DIR` (`<Qt prefix>/qml`) because
`QmlImportsPath` points at the build folder and holds only a partial copy; a
build-tree run also needs `<Qt prefix>\bin` on `PATH` so the dialogs plugin can
resolve its own Qt DLLs (the packaged tree gets them from windeployqt).

The OBS import wizard, Pre-flight checks and Save diagnostics need their three
DLLs beside the exe. All three are loaded with `QLibrary` at startup, so a
missing copy disables only that dialog (and would fail the packaged-process
check, which is why `package-qt.ps1` asserts them):
```bat
cargo build --release -p ferrous-obsimport-ffi -p ferrous-preflight-ffi -p ferrous-diagnostics-ffi
copy /Y target\release\ferrous_obsimport_ffi.dll ui-qt\build\
copy /Y target\release\ferrous_preflight_ffi.dll ui-qt\build\
copy /Y target\release\ferrous_diagnostics_ffi.dll ui-qt\build\
```

CMake copies each when present; `package-qt.ps1` requires, stages, asserts and
checks the loaded module path of all three. The headers are committed under
`crates/ferrous-{obsimport,preflight,diagnostics}-ffi/include/`, so no Rust
toolchain is needed to compile the shell.

The first-run migration wizard needs `ferrous_migrate_ffi.dll` beside the exe
(loaded with `QLibrary` at startup, so a missing copy only disables migration):

```bat
cargo build --release -p ferrous-migrate-ffi
copy /Y target\release\ferrous_migrate_ffi.dll ui-qt\build\
```

CMake copies it when present; `package-qt.ps1` requires, stages and asserts it.
The header `crates/ferrous-migrate-ffi/include/ferrous_migrate.h` is committed.

The Multiview dock needs `ferrous_multiview_ffi.dll` beside the exe (loaded with
`QLibrary` at startup, so a missing copy disables only that dock):

```bat
cargo build --release -p ferrous-multiview-ffi
copy /Y target\release\ferrous_multiview_ffi.dll ui-qt\build\
```

CMake copies it when present; `package-qt.ps1` requires, stages, asserts and
checks the loaded module path and the Qt log reference. The header
`crates/ferrous-multiview-ffi/include/ferrous_multiview.h` is committed, so no
Rust toolchain is needed to compile the shell.

The Vertical canvas dock needs `ferrous_vertical_ffi.dll` beside the exe (same
`QLibrary` startup load; a missing copy disables only that dock):

```bat
cargo build --release -p ferrous-vertical-ffi
copy /Y target\release\ferrous_vertical_ffi.dll ui-qt\build\
```

`crates/ferrous-vertical-ffi/include/ferrous_vertical.h` is committed.

Remote control needs both of its DLLs beside the exe (same `QLibrary` startup
load; a missing copy disables only remote control):

```bat
cargo build --release -p ferrous-remote-ffi -p ferrous-remote-dispatch-ffi
copy /Y target\release\ferrous_remote_ffi.dll ui-qt\build\
copy /Y target\release\ferrous_remote_dispatch_ffi.dll ui-qt\build\
```

`crates/ferrous-remote-ffi/include/ferrous_remote.h` and
`crates/ferrous-remote-dispatch-ffi/include/ferrous_remote_dispatch.h` are
committed.

## Deploy and run

```bat
D:\Qt\6.8.3\msvc2022_64\bin\windeployqt.exe --release --qmldir ui-qt ^
      ui-qt\build\ferrous_qt.exe
ui-qt\build\ferrous_qt.exe
```

`windeployqt` must still deploy `Qt6QuickEffects.dll`: `PreviewPanel.qml`
keeps its `QtQuick.Effects` import even though the C3 corner `Shape` no longer
instantiates any effect, because `installer/payload.files.iss` and the CI
deploy-check require that DLL by name (the import's header comment says so; drop
the import and those entries together). It does **not** know
about KDDW's QML module or WebView2, so the build does the KDDW staging and
copies `WebView2Loader.dll` itself.

### KDDW QML import deployment

KDDW's shared QtQuick build installs the DLL, headers and CMake package but not
the `com/kdab/dockwidgets` QML module. The CMake build therefore:

1. copies `kddockwidgets-qt62.dll` next to `ferrous_qt.exe`;
2. copies the whole `com/kdab/dockwidgets` directory (qmldir, QML files,
   `kddockwidgetsplugin.dll`, `qmltypes`) next to the executable.

At runtime `main.cpp` adds import paths in this order:

1. `KDDW_QML_IMPORT` (environment override);
2. the executable directory (where CMake staged `com/kdab/dockwidgets`);
3. the compile-time `KDDW_QML_IMPORT_DIR` (default `D:/build/kddw`, useful when
   running from the build tree without the staged copy).

Keep `com/kdab/dockwidgets` and the KDDW DLL next to the exe when copying the
shell to another staging directory. Also keep the generated
`build\FerrousShell` QML module directory. The engine DLL is optional; the QML
modules are not.

If a deployment omits the module, the app fails at QML load with
`module "com.kdab.dockwidgets" is not installed`. That is the packaging gotcha
the `qt-dock-spike` identified.

## First-run migration (classic profile)

`migratebridge.{h,cpp}` binds `ferrous_migrate_ffi.dll` (header
`crates/ferrous-migrate-ffi/include/ferrous_migrate.h`) for the Qt shell's
first-run wizard. Discovery and the consent plan run on demand on a one-thread
pool (both read files); nothing in the library writes.

- `refresh()` calls `ferrous_migrate_discover_json` and
  `ferrous_migrate_plan_json` and exposes what the dialog shows: found/absent
  profiles and collections, counts, fields that will be dropped (by path),
  settings that gain defaults or are clamped, unsupported/skipped sources,
  warnings, `blocking[]`, and the **redacted** plan document (`planJson`).
  `secrets[]` carries only paths and `"redacted"`/`"empty"`.
- `settingsJson()` / `collectionJson()` are the conversions the import uses.
  They contain secrets (they are the data to apply) and are never displayed or
  logged; `importNow()` runs them on the worker, holds them in memory, applies
  the settings through `EngineBridge::applySettingsAsync`, waits for the
  engine's `settings_applied` / `settings_failed` event, then applies the
  collection through `EngineBridge::setCollectionJson` and waits until the
  engine's scene list shows the imported scenes.
- `layoutPlanJson()` is the **full** `ferrous.layout.plan/1` document
  (`ferrous_migrate_layout_json`, converted on the same worker as discovery).
  The plan block in the consent document is only a summary; the tree, tab
  groups, floating rects and Simple flag come from this document.
- **The dock layout is applied**, not just reported: after the settings and
  scene halves land, `MigrateBridge::applyLayoutPlan()` hands the plan to
  `DockLayoutController::applyPlanJson()`, which validates it, snapshots the
  live layout, rebuilds the docks and verifies the result through the same
  manifest check `restoreFrom()` uses (rollback on mismatch). See
  [Classic layout migration](#classic-layout-migration) for the mapping and the
  limits; the dialog's status line says what was applied and what could not be
  carried. A refused layout does not fail the settings/collection import.

`FirstRunDialog.qml` is an in-window `Popup` (no KDDW dock, no native child
HWND, integer `font.pixelSize` only). It is offered once when a legacy profile
is found and the migration is unanswered. It shows what was found, what will be
imported (settings and scene collection, both ticked by default), what will be
dropped, unsupported sources, warnings, the dock layout (its status line once
applied) and the secrets count. **Nothing changes until Import.** When the
engine already has scenes beyond the default, the dialog requires an explicit
"replace the scene collection" confirmation; a non-empty Qt profile is never
overwritten silently.

- **Skip** is permanent for launch: the answer (`imported`/`skipped`) is stored
  under `migration/*` in the shell's normal `QSettings`. `--verify` and
  `--verify-restore` use `<verify-dir>/migrate-settings.ini`, and evidence runs
  never auto-open the dialog.
- **Re-run**: `View → Settings… → Migrate from the classic app…` opens the same
  dialog explicitly; the done flag does not block it. Importing again re-applies
  the same plan: the applier rebuilds from the document, so a re-run cannot
  duplicate a dock or reorder a tab (verified by comparing a normalised dock
  signature before and after).
- On success the dialog reports the result and marks the migration done. A
  failed settings apply or a refused collection reports the engine's own reason
  and records nothing. A refused *layout* is reported in the layout section and
  leaves the previous layout in place.

```powershell
cargo build --release -p ferrous-migrate-ffi   # ferrous_migrate_ffi.dll
cmake --build ui-qt\build                      # copies it next to the exe
pwsh -File tools/package-qt.ps1                # requires, stages and asserts it
```

CMake copies `target\release\ferrous_migrate_ffi.dll` next to `ferrous_qt.exe`;
`package-qt.ps1` requires it, stages it, asserts it is present and loaded from
the staging folder, and asserts the Qt log names the staged path. A missing DLL
is not fatal: `available` is false, the dialog lists the paths tried, and the
rest of the shell is unchanged.

### Offline evidence

`--verify` writes a fixture classic profile into `<verify-dir>/config` (pointed
at by `FERROUS_CONFIG_DIR`; never an operator profile) with unknown fields, an
unsupported source plus a clone of it, and four distinctive secret values. The
run then logs:

- the plan report (counts, `drop=2`, `skipped=2`, `layout=mapped:7`,
  `secrets=4 | secretLeaks=0`) and the dropped paths;
- the three-theme dialog shots `97-migration-graphite.png`,
  `98-migration-glass.png`, `99-migration-broadcast.png`, closing between each;
- the import proof: state `applied`, engine scenes
  `Verify Game / Verify Overlay`, and `settings.video.fps = 30`,
  `1280x720` read back from the engine (the settings document itself is never
  logged);
- skip persistence (`reloadDone()` reads the INI back as `skipped`);
- the explicit re-run from Settings (`100-migration-rerun.png`).
- the **classic layout** block (phases 2, after the scene-transition, Link and
  source-editor shots).
  `writeLayoutFixturesForVerify(<verify>/layout-fixtures)` writes the classic
  profile used by the apply (`classic-layout.ron` + `classic-layout-profile.json`
  with `simple_mode: true`, two columns, a Scenes/Sources group, a
  Preview/Controls/Mixer/Stats column, Properties floating at 300,200 500x400,
  Soundboard closed) and `classic-layout-invalid.plan.json` (unknown dock id,
  contradicting one-id group, negative floating width). The run logs:
  - `classic layout invalid apply refused: true | reason: unknown dock id
    'nonsense' …` and `refused left the layout intact: true` (the normalised
    dock signature is identical before/after);
  - `classic layout fixture apply: true`, the status line, the full apply report,
    the open/closed id sets, `tab group of three: true controls,mixer,stats`,
    `left column group: true scenes,sources`, `floating rect: true` and
    `closed panel: true`;
  - `279/281/283-classic-layout-status-{graphite,glass,broadcast}.png` (the
    dialog's status line) and `280/282/284-classic-layout-*.png` (the migrated
    arrangement itself), plus `278-classic-layout-invalid-rollback.png`;
  - `classic layout idempotent: true` (the same plan applied twice leaves an
    identical signature) and `classic layout rerun import: applied | signature
    unchanged: true` after a full wizard re-run from Settings.
  `--verify` never saves the migrated layout, so the envelope written by the
  earlier layout phase is still the fixture `--verify-restore` loads.
- The block is self-contained, so it also runs alone through the two-tier
  harness: `--verify-smoke 2 --verify-from 312 --verify-to 325` boots to the
  engine/first-frame prelude, jumps to the block once and ends with
  `[verify] summary: … RESULT=PASS` and exit 0 (`verifyAssert` decides the
  code). A lane smoke needs the jump to happen **once**: `verifyJumped` guards
  it, otherwise the jump condition is true on every tick inside the block and
  the run re-enters its first case forever.

To see Qt/QML diagnostics from the GUI-subsystem exe:

```bat
set QT_ASSUME_STDERR_HAS_CONSOLE=1
ui-qt\build\ferrous_qt.exe 2> ui-qt\build\stderr.log
```

## Docking (KDDockWidgets 2.5.1)

`Main.qml` declares a `KDDW.DockingArea` with `uniqueName: "FerrousMain"` and seventeen
`KDDW.DockWidget`s. The stable panel manifest is:

| id | title | default position | content |
|---|---|---|---|
| `scenes` | Scenes | left split (250 px) | `ScenesPanel` (engine scene list) |
| `sources` | Sources | left, below Scenes (300 px) | `SourcesPanel` (active scene list) |
| `preview` | Preview | centre | `PreviewPanel` (`TextureItem` + `previewArea`) |
| `controls` | Controls | right split (340 px) | `ControlsPanel` (record/stream/replay/vcam, pending-state contract, masked stream session) |
| `properties` | Properties | right, below Controls (300 px) | `PropertiesPanel` (selected source), `Filters…` opens the Filters tab; `vst3` + `filters` tabs |
| `vst3` | VST3 | tab in the Properties group | `Vst3Panel` (plugin picker/scan, parameters, programs, state, embedded editor) |
| `filters` | Filters | tab in the Properties group | `FiltersPanel` (schema-generated chain editor, Apply/Revert, presets) |
| `mixer` | Mixer | bottom split | `MixerPanel` (engine channels, faders, meters, solo, master fader + loudness, devices) |
| `stats` | Stats | tabbed bottom-right | `StatsPanel` (grouped engine readouts, progress bars, output/destination table, "Choose stats") |
| `performance` | Performance | tabbed bottom-right | `PerformancePanel` (30 s CPU/process/GPU/frame/GPU-time graphs, stage costs, encoder card) |
| `link` | Ferrous Link | **closed** tab in the bottom-right Stats group; View → Ferrous Link dock | `LinkPanel` (Link senders with target/codec/fps/bitrate/state, running receivers with jitter/loss/late/decode/window and a per-receiver Reset) |
| `browser` | Browser | **closed** tab in Controls; View → Browser | `BrowserPanel` + WebView2 child |
| `soundboard` | Soundboard | **closed** tab in the bottom-right group; View → Soundboard | `SoundboardPanel` (4×4 pad grid + `PadEditor`), engine-backed playback via `SoundboardStore` |
| `tiktok` | TikTok LIVE | **closed** tab in Controls; View → TikTok LIVE | `TikTokDock` (sign-in, title/category/mature, Go Live) |
| `tiktok-chat` | TikTok LIVE Chat | **closed** tab in the bottom-right group; View → TikTok LIVE Chat | `TikTokChatDock` (room feed + live numbers) |
| `multiview` | Multiview | **closed** tab in the bottom-right group; View → Multiview / projectors dock | `MultiviewPanel` (geometry preview, tiles, grid/labels/safe-area, presets, projector targets and live program projector windows) |
| `vertical` | Vertical | **closed** tab in the bottom-right group; View → Vertical canvas dock | `VerticalPanel` (live vertical target over the plan canvas, presets/mode, safe area, direct manipulation + numeric placements, Apply/Revert) |

The default layout is built in `Main.qml::buildDefaultLayout()` with
`addDockWidget`/`addDockWidgetAsTab`:

```text
preview centre
├─ scenes left (250 px)
│  └─ sources below (300 px)
├─ controls right (340 px)
│  └─ properties below (300 px), with the vst3 and filters tabs
├─ mixer bottom (195 px)
│  └─ stats + performance + link tabbed right (300 px)

browser: a closed tab in the Controls group, not visible until View → Browser
soundboard: a closed tab in the bottom-right group, not visible until View → Soundboard
tiktok: a closed tab in the Controls group, not visible until View → TikTok LIVE
tiktok-chat: a closed tab in the bottom-right group, not visible until View → TikTok LIVE Chat
multiview: a closed tab in the bottom-right group, not visible until View → Multiview / projectors dock
vertical: a closed tab in the same group, not visible until View → Vertical canvas dock
```

KDDW 2.5.1 can collapse a nested `OnBottom` split to the guest's minimum width
on the first layout pass. `Main.qml::fitDefaultColumns()` measures
`dockLayout.panelWidth()` after show and nudges the centre Preview with
`dockLayout.resizePanel("preview", …)`, so the default columns keep the intended
250/340 px widths before the default layout is captured.

Tabs, floating native windows, arbitrary nested splits and drag re-docking are
KDDW behaviour. The toolbar has **Save**, **Restore** and **Reset** actions;
**Reset** re-applies the default layout captured at startup. KDDW is configured
with `Flag_AllowReorderTabs` and `Flag_TabsHaveCloseButton`, the Classic drop
indicator, and no auto-hide flags (see Known limits).

### Persistence envelope

`DockLayoutController` owns persistence. The durable document is a small
versioned envelope; the raw `LayoutSaver` JSON is a *projection* inside it:

```json
{
  "schema": "ferrous.dock-layout",
  "schemaVersion": 10,
  "app": "FerrousStudio",
  "kddwVersion": "2.5.1",
  "qtVersion": "6.8.3",
  "savedAt": "2026-12-03T…Z",
  "layoutVersion": 4,
  "workspace": {
    "panels": [
      { "name": "mixer", "title": "Mixer", "open": true, "floating": true,
        "tabbed": false, "tabIndex": 0, "groupId": "mixer",
        "tabGroup": ["mixer"] }
    ],
    "groups": [ { "docks": ["stats", "performance"],
                  "tabOrder": ["Stats", "Performance"],
                  "currentIndex": 1 } ],
    "openCount": 6,
    "floatingCount": 1
  },
  "layout": { "serializationVersion": 3, "mainWindows": [ … ] }
}
```

- **Storage**: normal runs use
  `QStandardPaths::AppDataLocation/dock-layout.json`. `--verify` and
  `--verify-restore` use `<verify-dir>/ferrous-dock-layout.json`, so evidence
  runs never touch a user profile. `--layout-file <path>` overrides both.
- **Schema v2**: the manifest grew from six to eight panels (Scenes, Sources,
  Preview, Controls, Properties, Mixer, Stats, Performance). Obsolete since v3.
- **Schema v3**: the manifest grew to nine panels with the Custom/Browser dock.
  A v2 (or v1) envelope is refused before restore and the default layout is
  kept; the old projection has no Browser dock, so it is not migrated. The
  floating flag of a closed dock is normalised to `false` (KDDW 2.5.1 can
  report a stale `isFloating()` for a tabbed-then-closed dock).
- **Schema v4**: the manifest grew to ten panels with the Soundboard dock,
  which is closed by default. The workspace records it as
  `{ "name": "soundboard", "open": false }` and the KDDW projection lists it in
  `closedDockWidgets`; that is the closed-dock entry for this schema. A v3 (or
  older) envelope is refused before restore and the default layout is kept.
  View → Soundboard reopens it as a tab in the bottom-right group.
- **Schema v5**: the manifest grew to twelve panels with `tiktok` (TikTok LIVE,
  closed tab in the Controls group) and `tiktok-chat` (TikTok LIVE Chat, closed
  tab in the bottom-right group). Both are saved as closed-dock entries and
  reopened from View. A v4 (or older) envelope is refused before restore and
  the default layout is kept; the old projection has no TikTok docks.
- **Schema v6**: the manifest grew to thirteen panels with `vst3` (VST3), a tab
  in the Properties group. The default layout leaves it open as the second tab
  and keeps Properties current; closing it records a closed-dock entry that
  View → VST3 plugin reopens. A v5 (or older) envelope is refused before
  restore and the default layout is kept; the old projection has no VST3 dock.
- **Schema v7**: Controls and Mixer became engine-backed panels (output ABI and
  audio mixer ABI). The panel manifest is unchanged (same thirteen ids), but the
  workspace generation is bumped: a v6 envelope was written against the static
  placeholder panels, so it is refused before restore and the default layout is
  kept. The validator rejects any other version (older as well as newer) before
  `LayoutSaver` sees the bytes, and the snapshot/rollback behaviour is
  unchanged.
- **Schema v8**: the manifest grew to fourteen panels with `filters` (Filters),
  the third tab of the Properties group. A v7 (or older) envelope cannot name the
  new tab, so it is refused before restore and the default layout is kept. The
  tab is open by default and is also reopened by Properties' **Filters…** and
  **View → Filters dock**.
- **Schema v9**: the manifest grew to fifteen panels with `multiview`
  (Multiview), a closed tab in the bottom-right Stats/Performance group. A v8 (or
  older) envelope cannot name the new dock, so it is refused before restore and
  the default layout is kept. **View → Multiview / projectors dock** reopens it.
  The validator, snapshot/rollback and default-layout fallback are unchanged.
- **Schema v10**: the manifest grew to sixteen panels with `vertical` (Vertical
  canvas), a closed tab beside Multiview in the bottom-right group. A v9 (or
  older) envelope cannot name the new dock, so it is refused before restore and
  the default layout is kept. **View → Vertical canvas dock** reopens it. The
  validator, snapshot/rollback and default-layout fallback are unchanged.
- **Schema v11**: the manifest grew to seventeen panels with `link` (Ferrous
  Link), a closed tab in the Stats/Performance group. A v10 (or older) envelope
  cannot name the new dock, so it is refused before restore and the default
  layout is kept. **View → Ferrous Link dock** reopens it. The validator,
  snapshot/rollback and default-layout fallback are unchanged.
- **Atomic write**: `QSaveFile`; `layoutVersion` increments on every save.
- **Save/load timing**: normal runs save on `aboutToQuit`; evidence runs save
  explicitly at the point they want captured. `--verify` does not auto-save on
  exit.
- **Validation before KDDW sees the bytes**: schema/version, KDDW version
  (`2.5.1`), `serializationVersion == 3`, main window `FerrousMain`, the
  `allDockWidgets` set equals the panel manifest, no duplicate/unknown ids in
  frames or closed docks, valid `currentTabIndex`, and the workspace manifest
  contains exactly the seventeen known panel ids. Unknown ids are refused before
  `restoreLayout()` is called.
- **Defensive restore / rollback**: `LayoutSaver::restoreLayout()` is not
  transactional in 2.5.1. The adapter snapshots the current layout first,
  restores, then verifies the manifest state (open/floating counts and tab-group
  membership). On mismatch it restores the snapshot; if rollback also fails it
  re-applies the default layout captured at startup.
- **Fallback**: no saved file, invalid envelope, refused ids, or a failed
  verified restore all leave the default layout in place.
- **Tab order** is stored in `workspace.groups[].tabOrder` but not enforced on
  restore: KDDW's Qt Quick `TabBar::moveTabTo()` is a no-op in 2.5.1 and
  `LayoutSaver` does not reliably round-trip visual tab order. Group membership
  is verified instead.
- The canonical long-term model remains the RON/plan from `qt-layout-spike`;
  this envelope is the Qt-shell projection for this step. Replacing the
  `layout` object with a plan applier does not change the envelope contract.

### Classic layout migration

`DockLayoutController::applyPlanJson()` applies the migration crate's neutral
`ferrous.layout.plan/1` document. Dock identity is the same manifest the envelope uses
used by the envelope - the plan's `docks[].id` / node tab ids **are** the KDDW
`uniqueName`s, so nothing matches on titles.

| Plan (`layout.rs` output) | KDDW call |
|---|---|
| `main` `tabs` node | first tab `MainWindow::addDockWidget(anchor)`, the rest `anchor->addDockWidgetAsTab(...)` in the saved order |
| `main` `split` node (`dir`, `children[].share`) | first child placed at the parent's location, each later child `addDockWidget(child, OnRight/OnBottom, previousSibling, InitialOption(size))`; `size` is the share of the parent box |
| `grid` node | rows of nested splitters (`columns` per row): order and shares survive, grid-wide resize coupling does not |
| `floating[]` surface | first tab `open()` + `setFloating(true)`, the rest tabbed into the same native window, rect `setFloatingGeometry(...)` |
| `docks[].state == "closed"` (and the Qt-only panels the plan does not know) | left closed; `forceClose()`, then a hidden tab placeholder is recorded in the root group (`addDockWidget(..., InitialOption(StartHidden))`) so View reopens it docked instead of as a bare floating window |
| `groups[].active` | `DockWidget::setAsCurrentTab()` after the build |
| `simple_mode` | reported; the arrangement the flag produced is what is applied (the Qt shell has no Simple switch) |

The applier is a transaction around the existing restore mechanism:

1. **Validate first.** `ferrous.layout.plan/1` schema; every tab id in the
   sixteen-panel manifest (except `custom-N`, which is reported as not carried);
   no duplicate id; non-empty tab groups; `active` in range; positive finite
   split shares; positive floating `w`/`h`; `groups[]`/`docks[]` must agree with
   the tree (a declared one-id group that contradicts the tree is refused);
   state `docked`/`floating`/`closed` must match where the tree put the dock.
   Nothing is touched before this passes.
2. **Snapshot** with `LayoutSaver::serializeLayout()` (the same recovery bytes
   `restoreFrom()` uses). If the snapshot fails the apply is refused.
3. **Rebuild** from the plan (close every dock first, then place).
4. **Verify** with `verifyManifestState()`: the open/floating partition and the
   tab-group membership expected from the plan. On any mismatch the snapshot is
   restored; if that also fails the startup default is re-applied. The status is
   `classic layout not applied; previous layout restored` (or `rollback
   incomplete`) and the report names the reason. There is **no** generated
   `LayoutSaver` JSON and no second rollback path.

**What cannot be carried** (also listed in the dialog and in
`MigrateBridge::layoutLimits()`, which the user guide should quote):

- tab order inside a group: KDDW 2.5.1 has no tab-reorder API, so tabs are added
  in the saved order and cannot be moved afterwards;
- collapsed groups and side bars: KDDW has no collapsed/auto-hide equivalent, a
  collapsed group opens expanded;
- exact split shares: applied as initial sizes and adjusted to each panel's
  minimum;
- Simple mode: no Qt switch; the arrangement it produced is what is applied;
- focus, tab-strip scroll and cached rectangles: runtime state neither format
  stores;
- floating rects are applied 1:1 (egui points and KDDW window geometry are both
  device-independent, so multiplying by `devicePixelRatio` would double a 150 %
  window) and clamped to a connected screen;
- `custom-N` docks: no Qt equivalent, the Browser panel is not substituted;
- the five Qt-only panels the classic layout never named (`vst3`, `filters`,
  `multiview`, `link`, `browser` - and `vertical` when the classic profile had
  no Vertical canvas) stay closed; View reopens them where KDDW remembers;
- a panel the classic layout had closed is left closed; reopening it from View
  returns it to its previous docked place, not to an egui anchor (the classic
  layout stores no anchor for a closed dock).

**Schema:** applying needs no new persisted field and no further bump. The
result is an ordinary `ferrous.dock-layout` envelope at the current
`schemaVersion` (11, seventeen panels) written by the normal save path, so the
applier invalidates nothing that the Link dock's v11 bump had not already
invalidated. Provenance lives in the status line and in the controller's
`lastPlanReport` JSON
(`ok/applied/reason/rollback/counts/panels/closed/floating/notCarried/warnings`),
not in the envelope.

## Controls dock (engine outputs)

`controlsbridge.{h,cpp}` drives the four engine outputs on the C ABI that landed
with the output slice (`ferrous_record_*`, `ferrous_stream_*`, `ferrous_replay_*`,
`ferrous_vcam_*`, `ferrous_outputs_get_json`); `ControlsPanel.qml` is the dock.
`EngineBridge` resolves the symbols (optional: an older DLL reports “NO OUTPUT
FFI” and the panel stays readable) and owns the engine handle; the bridge only
keeps UI state and parses JSON.

| Piece | Role |
|---|---|
| `ControlsBridge` | four `OutputState` slots, start/stop/save invokables, 4 Hz snapshot poll, event handling |
| `OutputState` | QML-facing state for one output (`state`, `pending`, `path`, `elapsed`, `frames`, `bitrate`, `summary`, …) |
| `EngineBridge::outputEvent` | `FERROUS_EV_OUTPUT_STARTED/_STOPPED/_FAILED` forwarded from the existing 50 Hz event pump |

### Pending-state contract (binding)

`FERROUS_OK` from a start means **queued**, not open. The bridge therefore:

1. marks the slot `starting` (or `stopping`) immediately, sets `pending`, and
   disables the card's button;
2. waits for an output event or the snapshot to confirm the transition;
3. clears `pending` on `STARTED` (`running`), `STOPPED` (`stopped`) or `FAILED`
   (`failed`), or after 6 s if neither arrives (the snapshot value wins);
4. keeps the stop button queued, not lost: a stop issued while a start is still
   blocking sets `stopping` and the FFI runs it after the start returns.

The stream card rejects malformed session JSON locally (`startStream()` parses
with `QJsonDocument` before touching the state machine), so an invalid document
cannot leave a pending chip behind. The toolbar's Record/Stream buttons bind to
the same slots (`record.state`, `record.pending`, …).

### Polling and events

- `ferrous_outputs_get_json` is a `try_lock` call, polled at **4 Hz** (250 ms) on
  the GUI thread. The snapshot supplies `engine_state`, `path`/`target`,
  `elapsed_secs`, `frames`, `frames_skipped`, `bitrate_kbps`, `speed`, `bytes`,
  `reconnecting`, `connected` and `error`.
- Output events arrive through `EngineBridge::pollEvents` (50 Hz), so a
  transition is visible on the next event tick, not the next poll. A 120 ms
  one-shot refresh follows each event for the counters/path.
- QML binds per slot, so a record frame counter does not re-evaluate the stream,
  replay or camera cards.

### Stream session / key policy

The panel offers a preset picker: **Saved stream settings** sends `{}` (the
engine uses its saved configuration), **Custom server + key** shows a server
field and a `TextInput.Password` key field. The C++ path
(`startStreamWithCredentials`) builds `{"main":[server,key],"destinations":{}}`,
wipes its buffer after the call, and never logs the key. The bridge never stores,
echoes back, or exposes the key as a property; the engine never returns it.

Build the DLL before the shell so CMake stages it:

```powershell
cargo build --release -p ferrous-ffi
cmake --build ui-qt\build
```

## Mixer dock (engine audio)

`mixerbridge.{h,cpp}` is both the bridge and the channel model
(`QAbstractListModel`, exposed as `mixerBridge`); `MixerPanel.qml` and
`ChannelStrip.qml` render it. It wraps `ferrous_audio_snapshot`,
`ferrous_audio_state_json`, `ferrous_audio_devices_json`, the per-channel
controls (`ferrous_audio_set_volume`, `_muted`, `_solo`, `_tracks`, `_monitor`,
`_delay_ms`), the master fader (`ferrous_audio_set_master_volume`), device
switching (`ferrous_audio_set_device`) and the loudness reads
(`ferrous_audio_loudness`, `_master_loudness`, `_loudness_reset`,
`_loudness_clock_ms`).

### Meters have exactly one consumer (binding)

`ferrous_audio_snapshot` calls the engine's destructive `LevelTap::take()`.
`MixerBridge` owns the **only** meter timer and is the only caller. The shell
never calls `ferrous_audio_levels` / `ferrous_audio_master_levels`; those entry
points are not even resolved by `EngineBridge` (they are tooling-only and would
split the signal). `ferrous_audio_get`, `ferrous_audio_state_json`, the loudness
reads and the `held_*` peak-hold values are non-destructive, so the loudness
timer cannot steal meter signal.

### Snapshot, stride and growth

`EngineBridge::audioSnapshot` sets `struct_size = sizeof` on the master levels,
passes `strip_size = sizeof(FerrousAudioStrip)`, and keeps its own strip buffer.
When the ABI reports `count > capacity` it grows the buffer and polls again, as
the README requires. The model rebuilds (reset) only when the channel id list
changes; otherwise it emits `dataChanged` for the roles that actually moved.
`FerrousAudioChannel` and `FerrousAudioLevels` are full to the last byte, so solo
and `master_volume` are not in the snapshot; both come from the state JSON.

### Timer rates

| Timer | Rate | Notes |
|---|---|---|
| meter snapshot | **30 Hz** focused / **10 Hz** unfocused | `Main.qml` binds `ApplicationWindow.active` to `mixerBridge.setWindowActive()` |
| slow state JSON | **2 Hz** (500 ms) | `solo`, `master_volume`, `max_tracks`, `buffered_ms`, `selected_devices` (non-destructive) |
| loudness | **4 Hz** (250 ms) | `ferrous_audio_loudness` / `_master_loudness` + `_clock_ms` (non-destructive, separate timer) |
| fader flush | 50 ms single-shot | coalesces drags to one FFI write per channel/master, plus an immediate `commitVolume()` / `commitMasterVolume()` on release |
| output snapshot | 4 Hz | Controls dock, see above |

### Solo (global, per channel)

- The strip's **S** button and the right-click **Solo channel** item call
  `ferrous_audio_set_solo`; the menu text is the engine's rule: *solo silences
  every other channel; mute still wins*.
- Solo is global. While any channel is soloed, every channel that is not is
  silent in **all** track sends and in the monitor mix. Mute state and the
  faders are untouched, so clearing the last solo restores exactly the previous
  audible set; a muted channel stays silent even when soloed.
- The bridge mirrors `solo` from `ferrous_audio_state_json` (the snapshot has no
  solo flag) and derives `silencedBySolo` for every row. A strip that is
  silenced by another channel's solo is dimmed; the header shows
  `solo: N channel(s) · every other channel is silent (mute still wins)`.
- The engine re-derives the predicate from its live channel list every 10 ms, so
  a channel that disappears with its source cannot wedge the mixer in solo.

### Master fader and master loudness

- The **MASTER** column is track 1. Its peak/RMS/held meter comes from
  `ferrous_audio_snapshot`; its fader is `ferrous_audio_set_master_volume`
  (post-mix gain for every track and the monitor mix, linear 0..2, −60..+6 dB in
  the UI). `master_volume` is read back from the state JSON.
- The master also shows EBU R128 **integrated**, **true peak** and **LRA**, plus
  a loudness bar. Each strip shows the integrated value for the **lowest track
  it is mixed into** (the ABI exposes loudness per track, not per channel); a
  strip with no track shows no reading. `RESET` calls
  `ferrous_audio_loudness_reset`.
- Loudness semantics: `valid` is a bit mask (0 integrated, 1 short-term, 2 true
  peak, 3 LRA) because silence is `None`, never `-inf`. An unset bit is shown as
  the dim **−70.0** floor (LRA `0.0`), never `-inf`. A reading whose
  `updated_ms` is more than **5 s** behind `ferrous_audio_loudness_clock_ms()` is
  marked stale and dimmed; the tooltip shows the age (`238 ms old`,
  `stale · 6.1 s old`, `no reading yet`).

### Devices (live switch on a worker thread)

- `Devices` lists `{"outputs":[…],"inputs":[…]}` from
  `ferrous_audio_devices_json`, which blocks on the OS and therefore runs on the
  thread pool (`EngineBridge::requestAudioDevices`).
- Clicking a row (or **System default**) calls `ferrous_audio_set_device` with
  `FERROUS_AUDIO_DEVICE_OUTPUT` for desktop loopback and `_INPUT` for the mic.
  Opening a device can take up to 5 s, so it also runs on the thread pool
  (`EngineBridge::requestAudioDeviceSwitch`); the popup shows a pending banner
  and disables the rows meanwhile.
- A failed switch changes nothing audible: the engine keeps the previous device
  and returns `FERROUS_E_ENGINE` with a message naming it (or saying the channel
  is silent because none was open). The bridge keeps the last
  `selected_devices`, shows the engine's text and refreshes the selection on
  success. The engine's ABI comment on `set_device` is the contract.

### Offline evidence

`--verify` covers the panels after the VST3 cases:

- `53-controls-panel.png` — the Controls dock with the stream session editor
  open; all four outputs idle.
- `54-mixer-panel.png` — the docked Mixer with the real engine channels
  (`desktop`, `mic`, `soundboard`, plus engine sources), faders/meters, the
  master fader and the loudness block.
- `55-mixer-volume-roundtrip.png` — after writing a fader through the bridge and
  restoring the original value.
- `56-mixer-glass.png` — the same channels under the Studio Glass palette (the
  panels use `Theme` tokens only, so the three themes restyle without a reload).
- `91-mixer-solo-graphite.png`, `92-mixer-solo-glass.png`,
  `93-mixer-solo-broadcast.png` — a floating Mixer (980×340) with `desktop`
  soloed, the other strips dimmed, the solo status line, the master loudness
  readouts and the loudness bars, in all three themes.

The run logs the solo round-trip through the state JSON (`engine: true |
model: true`), the master-volume round-trip (`engine: -18.0 | model: -18.0 |
delta: 0.00`) and its restore, the loudness report (valid bits, values, age,
staleness, the −70 floor after `RESET`), and a failed device switch that keeps
`selected_devices` unchanged (`kept: true`) with the engine's message. It does
**not** start a recording: that would create a real file on the operator's
machine, so the transition evidence uses the replay buffer instead.

## Stats and Performance docks (engine statistics)

`statsbridge.{h,cpp}` (context property `statsBridge`) replaces the two static
placeholders with the data committed in `2a2f5e0`/`07ea8b7`. The bridge uses four
exports:

| Export | Use |
|---|---|
| `ferrous_engine_stats_json` | 250 ms sample: fps, render/worst frame time, GPU time/wait/stalls, the `gpu_timestamps` collection flag, lagged frames, frame count, the 34 pipeline counters, per-destination stream state and the `system` block |
| `ferrous_engine_set_system_monitor` | turns the engine's 1 Hz CPU/GPU/process sampler on with the first dock and off with the last |
| `ferrous_engine_set_gpu_timestamps` / `ferrous_engine_gpu_timestamps` | turns GPU pass timestamps on with the first dock, off with the last, and reads the flag back |
| `ferrous_outputs_get_json` | 1 Hz output snapshot (state, elapsed, frames, skipped, bitrate, speed, bytes, path, link senders) |

The stats exports are optional at load time; an older DLL logs
`stats entry points: MISSING` and the panels show "FFI unavailable" instead of
numbers. `EngineBridge::statsFfiAvailable()` gates the poll. The two GPU timestamp
exports are separately optional: without them the bridge skips the toggle, logs
`gpu timestamp entry points: MISSING` and the GPU row stays `n/a`.

### Timer and sampling policy (binding)

- **One 250 ms `QTimer`**, owned by `StatsBridge`, and only while at least one of
  the two panels is effectively visible. `Main.qml` forwards
  `statsPanel.visible` / `performancePanel.visible` through
  `statsBridge.setDockVisible(id, visible)`; KDDW hosts dock guests in a
  `StackLayout`, so a background tab and a closed dock both report
  `visible: false`. Closing the last of the two stops the timer and sets
  `sampling`/`monitorActive` to false; the destructor stops the timer and turns
  the engine sampler off, so no timer outlives the bridge.
- **System sampler lifecycle.** The first visible dock calls
  `ferrous_engine_set_system_monitor(true)`; the last one calls it with `false`.
  `FERROUS_E_BUSY` (a synchronous command owns the engine) is not an error: the
  bridge marks the request pending, logs it once and retries on the next tick.
  It never blocks the GUI thread.
- **GPU timestamp lifecycle.** The same gate calls
  `ferrous_engine_set_gpu_timestamps(true)` with the first dock and `false` with
  the last, reads the flag back with `ferrous_engine_gpu_timestamps()` and
  exposes it as `gpuTimestamps`. `E_BUSY` is retried on the next tick. The
  `gpu_ms` row shows `n/a (timestamps off)` **only** while the engine's
  `gpu_timestamps` flag is false; when the flag is on but no reading has arrived
  it shows plain `n/a` with the reason. Collection costs one
  resolve/copy/map per composed frame, so it is off whenever both docks are
  closed.
- **`ferrous_outputs_get_json` at 1 Hz** — every fourth tick. The Controls dock
  keeps its own 4 Hz snapshot; this is the only additional caller.
- **`"state":"busy"` tolerance.** A busy/starting/applying snapshot keeps the
  last good sample, sets `stale`, and the panels show a `STALE · <state>` chip.
  No sample is fabricated and no call waits.

### Ring buffer (30 s)

120 samples at 250 ms, oldest first. Per sample: fps, frame interval
(`1000 / fps`), `render_ms`, `max_frame_ms`, `gpu_ms` (nullable), `gpu_wait_ms`,
`gpu_stalls`, `lagged_frames`, system/process CPU, system/process GPU, VRAM
(system used, process), system memory, disk free, encoder gauges and the
**per-frame deltas** of compose/filter/NV12 passes, canvas copies, readbacks,
VP blits, encode submits, frame repeats, skipped frames and encoder
conversions. A delta is `(counter_now - counter_prev) / (frames_now - frames_prev)`;
a zero frame delta or a counter that moved backwards (engine restart) yields
0.0, never a division result. `--verify` logs
`samples=120 finite=1 negative=0 min=… max=…`.

### Stats readouts

Grouped rows, each with id/label/value/unit/status and an optional progress bar
(natural ceilings only). `statRows` is a constant `StatGroupModel`; each group
is one `StatRowModel`, so a 250 ms update is a `dataChanged` on the roles that
moved and delegates are never rebuilt. The "Choose stats" popup reads the same
rows and persists hides in QSettings.

| Group | Readouts |
|---|---|
| Rendering | frame rate; frame interval; frame time (render) with a bar against the observed interval; worst frame (1 s); frames missed by render; frames skipped (pipeline); compositor; GPU compositing time; GPU wait; GPU stalls |
| Ferrous Studio | process CPU (bar, note gives % of one core), process GPU, process memory, process VRAM |
| System | system CPU, system memory, GPU usage, GPU memory used (system-wide), free space on the recordings drive, scene count |
| Encoder | NVENC sessions, encoder groups, consumers, NV12 conversions/frame, encoder dropped frames, encoder/ NV12/ spare/ total VRAM |
| Outputs | recording, stream, replay buffer, virtual camera: state, elapsed, bitrate, speed, skipped |

The output table below the grid lists the four outputs, every stream
destination (`destinations` in the stats JSON: live/reconnecting/kbps/skipped)
and every Ferrous Link sender (`link` in the outputs snapshot). Receiver entries
(`role:"receiver"`) belong to the **Ferrous Link** dock, not this table. Rows are
updated in place; the model resets only when the destination/link set changes.

Layout: `statsBridge.setPanelWidth(width)` derives 1–4 columns
(`(width + 18) / 300`, clamped), matching the egui dock; hidden rows are
`visible: false`, which Qt Quick Layouts ignore, so the reflow closes the gap.
Progress bars only appear where the ceiling is real (frame time vs. observed
interval, CPU/GPU percentages, memory shares, process memory of system memory).

### Performance dock

- **Graphs** from the ring (`graphSeries`, five 120-point series): system CPU,
  process CPU (share of all cores), GPU, frame time and GPU time. Two `Canvas`
  charts — percent and milliseconds — repaint on `graphSeriesChanged` or a
  resize, never per frame. The ms axis uses a 1/2/5 × 10ⁿ ceiling from the data;
  the percent axis is a fixed 0–100.
- **Stage costs** (`stageCosts`, a `StageCostModel`): compose passes, filter
  passes, NV12 conversions, canvas copies, readbacks, video-processor blits,
  encode submits, frame repeats and skipped frames, in **passes per frame** — the
  ABI reports work counters, not milliseconds, so the bars are labelled
  `/ frame`.
- **Top stages** (`topStages`): the same rows ranked 1…9 by per-frame work; the
  model reorders only when the ranking actually changes. The list shows the top
  five.
- **Encoder card** (`encoderInfo`): sessions, groups, conversions/frame, drops
  and pipeline VRAM, from the same sample.
- **Per-source cost is not exposed by the ABI.** `ferrous_engine_stats_json`
  carries process and pipeline totals only; the shipping egui shell's per-source
  CPU/GPU timings and sparklines stay inside `app/src/docks.rs`. The dock shows an
  explicit "per-source cost is not exposed yet" card instead of estimated
  numbers. Exposing it needs a per-source array in the stats snapshot (engine +
  FFI work), not a UI change.

### Known engine-side gaps

- **GPU time needs the toggle.** `gpu_ms` is null until GPU pass timestamps are
  on. The Stats/Performance gate now turns them on while a dock is open and off
  when both close; the flag is visible as `gpu_timestamps`/`gpuTimestamps`. A
  loaded `ferrous_ffi.dll` that predates the two exports leaves the row `n/a`
  and the bridge logs `gpu timestamp entry points: MISSING`. No value is
  invented. (`FERROUS_GPU_STATS=1` still forces collection from process start.)
- **No per-source array** (above).
- **No frame-time target** in the snapshot: the frame-time bar is measured
  against the observed frame interval, not a configured fps target.
- **`system` is present as soon as the engine runs** (the FFI wraps
  `engine.system()`); its counters stay zero until the 1 Hz sampler has produced
  a sample. `--verify` therefore waits for `cores > 0`, not just for the key.

### Hidden-stat persistence

`StatsBridge` stores the hidden ids as a `QStringList` under `stats/hidden`
(QSettings). Normal runs use the app's native settings store; `--verify` and
`--verify-restore` use `<verify-dir>/stats-settings.ini` so evidence never
touches an operator profile. `setVisible(id, visible)` writes and syncs;
`reloadVisibility()` re-reads through a fresh `QSettings` (verify proof);
`setAllVisible` backs the popup's All/None buttons.

### Offline evidence

`--verify` runs the new cases after Settings:

- `69-stats-graphite.png` — the floating Stats dock (720×540, two columns) with
  the real readouts.
- `70-stats-choose-stats.png` — the "Choose stats" popup over the same rows.
- `71-performance-graphite.png` — graphs, encoder card, stage bars.
- `72-stats-glass.png`, `73-performance-glass.png` — Studio Glass.
- `74-stats-broadcast.png`, `75-performance-broadcast.png` — Broadcast.

The run logs `stats bridge: … poll: 250 ms | ring: 120`, the sampled report
(`available sampling monitor gpu_timestamps gpu_flag state samples stale system
cores gpu json_bytes columns series outputs stages hidden fps render_ms`), the
delta report, the row and visibility reports, the hidden-stat round-trip through
the ini file, the five graph series with their lengths and axis ceilings, the top
three stages, the encoder summary, and the sampling gate (closing both docks →
`sampling: false | monitor: false | gpu timestamps: false`; reopening Stats →
`sampling: true | monitor: true | gpu timestamps: true` with
`gpu available: true`, so `gpu_ms` becomes a real number).

## Ferrous Link panel (senders and receiver quality)

The **`link`** dock (title **Ferrous Link**, objectName `dw-link`) is a closed tab
in the bottom-right Stats/Performance group, reopened from **View → Ferrous Link
dock**. It is a pure QML panel (`ui-qt/LinkPanel.qml`) fed by `StatsBridge`; the
only engine entry points involved are the existing
`ferrous_outputs_get_json` snapshot and `ferrous_link_quality_reset`.

### Data mapping (no invented fields)

The `link` array of `ferrous_outputs_get_json` carries both roles. A sender entry
has no `role`; a running receiver is appended with `"role":"receiver"`. The
bridge splits them with one parser (`StatsBridge::parseLinkEntries`), so the
Stats table and the Link panel cannot disagree.

| Panel field | Source | Notes |
|---|---|---|
| Sender name | `link[].name` | Runtime entry |
| Sender endpoint | `link[].port` | Shown as `port 47778`; receivers connect to the advertised name + port |
| Sender target | `settings.links[].target` joined by name | `Program`, `Scene "X"` or `Source "Y"` — configuration, not a runtime measurement |
| Sender codec | `settings.links[].codec` joined by name | `JPEG 92`, `Lossless`, `HW <encoder>`; the runtime entry has no codec |
| Sender fps | `settings.links[].fps` joined by name | `0` is shown as `canvas fps` |
| Sender bitrate | `link[].kbps` | Runtime, formatted as Mbps above 1000 kbps |
| Sender state | `link[].clients` | `LIVE` with ≥ 1 client, `IDLE` with 0 |
| Sender clients / dropped / skipped | `link[].clients`, `frames_dropped`, `frames_skipped` | Lifetime counters; reset does not touch them |
| Receiver name and id | `link[].name`, `source_id` | `source_id` is the scene item id; Reset accepts either |
| Receiver sender | `link[].sender` | The configured sender target (`host` or `host:port`) |
| Jitter | `receiver_quality.jitter_ms_p95`, `jitter_ms_std` | ms |
| Loss / late | `receiver_quality.loss_permille`, `late_permille` | **per mille (‰)**, rendered with the ‰ glyph |
| Decode | `decode_p50_ms`, `decode_p95_ms`, `decode_p99_ms` | ms; `decodes == 0` says "no decode times yet", never `0 ms` |
| Reordered / window / samples | `reordered`, `window_ms`, `samples` | `window_ms` is the real span the 300-frame window covers |

The settings join is read **once when the dock opens** (and again on an engine
epoch change), never from a timer. The runtime numbers keep the existing 1 Hz
`ferrous_outputs_get_json` cadence (every fourth 250 ms Stats tick). The Link
dock participates in the same sampling gate (`statsBridge.setDockVisible("link",
…)`), so opening it alone starts the existing 250 ms sampler and closing the last
of Stats/Performance/Link stops it. No new timer is created.

### Honest semantics (also printed in the panel)

- **Rates are per mille.** `loss_permille` and `late_permille` are 0–1000 and are
  shown as `1‰`, not `0.1 %`; the footnote says so.
- **`samples == 0` means no data.** The receiver card shows "No data — waiting for
  frames (0 samples in the measurement window)" and no zero-valued metric rows.
  It never reads as a perfect link.
- **`window_ms` is measured, not promised.** The card prints the actual window
  span (`4.95 s window · 300 samples`), not the nominal 5 s.
- **Receiver rows disappear with the source.** The engine appends an entry only
  for a running receiver; hiding or stopping the source removes it. When senders
  exist but no receiver does, the panel says "No running receivers" instead of
  keeping stale zeros.
- **No Link at all** uses the shared `FerrousEmptyState` ("Ferrous Link is idle")
  with **Open Settings** (Settings → Ferrous Link).

### Health thresholds

Health uses only loss, late and decode p95; it is computed in
`StatsBridge::linkHealth` so the verify log and the colour agree:

| Band | Rule |
|---|---|
| Good | loss ≤ 1‰ **and** late ≤ 1‰ **and** decode p95 ≤ 30 ms |
| Warn | loss ≤ 10‰ and late ≤ 10‰ and decode p95 ≤ 60 ms, but outside Good |
| Poor | any of loss > 10‰, late > 10‰, decode p95 > 60 ms |
| No data | `samples == 0` (muted, never green) |

Decode only participates when `decodes > 0` (a hardware stream may have no decode
times). The same threshold sentence is printed under the cards.

### Reset

Each receiver card has a **Reset** button that calls
`statsBridge.resetLinkQuality(sourceId, name)`, which forwards to
`ferrous_link_quality_reset(handle, id_or_name)` (id first, name as fallback; the
export is optional and an older DLL reports the failure instead of pretending).
On success the bridge clears the row's measurement window immediately and the
status line says `window cleared · export ok`; the next 1 Hz poll confirms it.

The reset **clears the quality window only**: the receiver keeps running, and its
lifetime counters plus the sender's `frames_*`/`bytes_*` counters are untouched
(see KI-31).

### Offline evidence (`--verify`)

Cases 277–285 install a fixture through the same parser (no Link peer is needed),
then prove each state:

- `271-link-graphite.png`, `272-link-glass.png`, `273-link-broadcast.png` —
  one sender (`Studio PC`, Program · JPEG 92 · 60 fps · 14.2 Mbps · LIVE), one
  receiver with a measured window (`Gaming PC`: 1.50 ms p95 jitter, 1‰ loss,
  0‰ late, decode p50/p95/p99 2.10/4.20/8.00 ms, 4.95 s · 300 samples), and one
  receiver with `samples: 0` (`Laptop`, health "No data").
- `274-link-reset-graphite.png` — after `resetLinkQuality("7", "Gaming PC")`:
  `linkResetCalls` increments, the export is invoked (its code is logged), and
  the fixture window is cleared so the card flips to "waiting for frames".
- `275-link-no-receivers-graphite.png` — the receiver entries are removed: the
  panel says "No running receivers" and keeps the sender card.
- `276-link-empty-graphite.png` — fixture cleared: the empty state.

The run logs `[verify] link …` with `StatsBridge::linkReport()`
(`fixture`, `senders`, `receivers`, `resets`, each sender's codec/fps/target/state
and each receiver's samples/loss/late/p95/decodes/health/window) before and after
the reset. The verify fixture is installed and cleared only by `--verify`; the
normal shell never calls `setLinkFixtureJson`.

## Multiview and projector panel (configuration preview)

The **`multiview`** dock (title **Multiview**, objectName `dw-multiview`) is a
closed tab in the bottom-right Stats/Performance group, reopened from **View →
Multiview / projectors dock**. It is a pure QML panel: no native child HWND, no
dock beyond KDDW, no engine handle.

> **This panel edits configuration and opens real windows.** Program projectors
> are live: each one draws the engine's program ring through its own fence lease
> (up to three windows with the Preview dock also drawing), with screen choice,
> fullscreen and Esc. Scene/multiview targets are refused with the engine's
> reason because the engine publishes only program/preview/vertical targets. The
> grid tiles remain a geometry preview - there is no CPU/GPU N-up compositor in
> the dock.

`MultiviewPanel.qml` is the dock; `multiviewbridge.{h,cpp}` is the data layer
over `crates/ferrous-multiview-ffi` (header
`crates/ferrous-multiview-ffi/include/ferrous_multiview.h`). The library is
pure data and integer math, so the panel works without an engine.

| File | Role |
|---|---|
| `multiviewbridge.h/.cpp` | loads `ferrous_multiview_ffi.dll`, owns the `ferrous.multiview/1` config, validates it, calls `geometry_json`, exposes tiles/grid/warnings/projectors |
| `MultiviewPanel.qml` | geometry canvas, grid/label/safe-area controls, tile assignment, projector target list, errors |

### Build and payload

```powershell
cargo build --release -p ferrous-multiview-ffi   # ferrous_multiview_ffi.dll
cmake --build ui-qt\build                        # copies it next to the exe
pwsh -File tools/package-qt.ps1                  # stages + asserts it
```

CMake copies `target\release\ferrous_multiview_ffi.dll` next to
`ferrous_qt.exe`. `package-qt.ps1` requires, stages and asserts the DLL (present
and non-empty), asserts the staged process loaded it **from the staging folder**,
and asserts the Qt log names the staged path — the same pattern as the other FFI
DLLs. The bridge loads it at startup even while the dock is closed, so the
packaged-process check sees it.

### DLL lookup, ABI and exports

Lookup order: `FERROUS_MULTIVIEW_DLL` (file or directory),
`<exe>\ferrous_multiview_ffi.dll`,
`<exe>\..\..\target\release\ferrous_multiview_ffi.dll`, the debug tree, then
`<cwd>\target\release`. The ABI must be `0x00010000`. A missing or incomplete DLL
is not fatal: `available` is false, the panel shows the tried paths and the
cargo command, and the rest of the shell is unchanged.

| Export | Use |
|---|---|
| `ferrous_multiview_abi_version` / `_version_string` | load check and header |
| `ferrous_multiview_config_json` | initial defaults; **Defaults** reloads them |
| `ferrous_multiview_validate_json` | full validation with `{path, code, message}` for every error |
| `ferrous_multiview_geometry_json(config, w, h)` | the single source of every rectangle the preview draws |
| `ferrous_multiview_last_error` / `_string_free` | FFI failures and release of every Rust string |

### Geometry is never recomputed in QML (binding)

`MultiviewBridge::setCanvasSize()` forwards the preview item's logical pixel
size (clamped to 64×36…16384). On every config change and every preview resize
the bridge calls `ferrous_multiview_geometry_json()` and exposes a flat
projection of the result:

- `grid` — columns, rows, tile width/height, gap, margin, requested gap/margin,
  `auto`;
- `tiles[]` — `index`, `scene`, `fit`, `muted`, tile `x/y/width/height`,
  `sourceX…`, `destX…`, `uv`, `labelText`, `hasLabel`, `labelX…`,
  `safeX…`;
- `emptyCells[]`, `safeRect`, and `warnings[]` (e.g. `gap_reduced`).

QML places one clipped delegate at each tile rect and draws `dest_rect` inside
it, so a `cover` fit overflows and is clipped exactly as the renderer will clip
it, while `contain` letterboxes. Labels use `label_rect` + `label_text`;
title-safe guides use `safe_area.rect` / `safe_rect`. The grid, gap, margin and
tile size are **only** read from the bridge.

### Controls

- **Grid**: auto grid, or manual columns/rows (0 = derive), gap 0–64 px and
  margin 0–256 px (clamped as the crate documents). The summary shows the
  *actual* grid from the geometry, plus `auto`/`manual`.
- **Labels**: on/off, corner (`top-left`, `top-right`, `bottom-left`,
  `bottom-right`), max characters 1–128.
- **Title-safe guides**: toggles the 5 % canvas/tile safe rects.
- **Tiles**: append/remove; per tile the scene (editable combo fed by the
  current collection), `contain`/`cover`/`stretch`, a label override and the
  mute flag. Tile count drives the auto grid.
- **Projector targets**: add/remove; id, target (`scene`, `program`,
  `multiview`), scene for a scene projector, display id, fullscreen and the
  window rect (x/y ±32768, width 160…16384, height 90…16384).
- **Validation**: every change is validated by the crate. Errors are listed
  with their paths. `loadConfigJson()` (also the verify hook) **rejects** an
  invalid or non-JSON document, keeps the working config and exposes the
  rejected paths in `lastLoadErrors`/`lastError`; a valid document replaces the
  working config.

### Offline evidence

`--verify` cases 166–172 float the dock and log:

```text
qml: [verify] multiview bridge: true | {"available":true,"valid":true,…}
qml: [verify] multiview defaults: valid: true | tiles: 0 | projectors: 0
qml: [verify] multiview grid 2 tiles: 1x2 | tile: 200x167
qml: [verify] multiview grid 4 tiles: 1x4 | tile: 200x81
qml: [verify] multiview tile count changed grid: true
qml: [verify] multiview geometry: {"tiles":4,"canvas":"414x733","overlap":0,
              "outside":0,"sameSize":true,"destInside":true,"labelInside":true}
qml: [verify] multiview invalid accepted: false
qml: [verify] multiview invalid errors: [{"code":"unknown_field",…},
              {"code":"out_of_range","path":"gap_px"},
              {"code":"missing_source","path":"tiles[0].scene"}]
qml: [verify] multiview invalid kept: true | tiles: 4 | projectors: 2
qml: [verify] multiview remove projector: true | projectors: 1
qml: [verify] multiview dock closed: true | panel visible: false
qml: [verify] multiview dock reopened: true | panel visible: true
```

Screenshots (`ui-qt\build\verify\`):

| File | Shows |
|---|---|
| `88-multiview-graphite.png` | Floating Multiview dock (760×860): 4 tiles from the geometry JSON, cover fit on tile 2, label override, safe-area guides, tile/projector editors, CONFIG PREVIEW banner |
| `88b-multiview-graphite-root.png` | The same dock in the workspace |
| `89-multiview-glass.png` / `89b-…-root.png` | Studio Glass |
| `90-multiview-broadcast.png` / `90b-…-root.png` | Broadcast |

The geometry check is computed from the bridge projection (not from QML
layout): pairwise non-overlap, every tile inside the canvas, equal tile sizes,
`dest_rect`/`label_rect` inside their tile. Tile pixel sizes follow the preview
canvas, so the `200x…` numbers above change with the dock size; the invariants
do not. `--verify-restore` logs the restored `multiview` dock state from the
schema-v10 envelope.

The config document lives in memory for this pass (reloaded from
`ferrous_multiview_config_json` at startup); persisting it to a user file lands
with the P1-6 renderer, which is the first consumer that needs it across runs.

### What the P1-6 renderer still needs

- The auxiliary composition pass that consumes the **same** config JSON and
  geometry JSON: draw `dest_rect` with `uv` per tile and never recompute the
  grid. The crate README calls this the renderer contract.
- Real scene textures per tile (one composed frame per scene), a canvas/ring at
  the projector's output size, and a `multiview` projector fed by
  `geometry_json(config, projector_w, projector_h)`.
- Projector window lifecycle: pick the display, fullscreen vs windowed, Esc /
  double-click behaviour, and per-monitor DPI. Those are the egui shell's
  projector semantics (`app.rs`), not part of this configuration panel.
- GPU-budget evidence: `GPU-BUDGET.md` classifies an extra composition pass as
  needs-proof, so P1-6 lands with render-bench and `gpu-probe` numbers before
  the panel's "renderer available" state can be turned on.

## Vertical canvas editor

The **`vertical`** dock (title **Vertical**, objectName `dw-vertical`) is a
closed tab beside Multiview in the bottom-right Stats/Performance group,
reopened from **View → Vertical canvas dock**. It is a pure QML panel: no native
child HWND, no KDDW dock of its own beyond the tab, no engine handle of its own.

> **The canvas is a schematic preview.** It draws each source's placement box
> (x/y/scale/rotation, crop-aware) and the advisory safe-area bands, labelled per
> source. The shell does not draw or open a live vertical frame. The engine is
> the renderer and reads the same `vertical` placements after Apply, so the
> preview and the output cannot disagree about geometry; nothing here claims a
> live vertical render.

`VerticalPanel.qml` is the dock; `verticalbridge.{h,cpp}` is the data layer over
`crates/ferrous-vertical-ffi` (header `crates/ferrous-vertical-ffi/include/ferrous_vertical.h`).
The library is pure data and integer math, so the panel plans and validates
without a running engine; Apply needs the engine.

| File | Role |
|---|---|
| `verticalbridge.h/.cpp` | loads `ferrous_vertical_ffi.dll`, owns presets, the plan, the edited placements, validation, Apply and the read-back |
| `VerticalPanel.qml` | 9:16 canvas preview, preset/mode selectors, safe-area toggle, per-source list (canvas drag, x/y/scale/rotation/crop, visibility, per-source default), validation list, Apply/Revert |

### Build and payload

```powershell
cargo build --release -p ferrous-vertical-ffi   # ferrous_vertical_ffi.dll
cmake --build ui-qt\build                       # copies it next to the exe
pwsh -File tools/package-qt.ps1                 # stages + asserts it
```

CMake copies `target\release\ferrous_vertical_ffi.dll` next to `ferrous_qt.exe`.
`package-qt.ps1` requires, stages and asserts the DLL (present and non-empty),
asserts the staged process loaded it **from the staging folder**, and asserts the
Qt log names the staged path — the same pattern as the other FFI DLLs. The
bridge loads it at startup even while the dock is closed, so the packaged-process
check sees it.

### DLL lookup, ABI and exports

Lookup order: `FERROUS_VERTICAL_DLL` (file or directory),
`<exe>\ferrous_vertical_ffi.dll`,
`<exe>\..\..\target\release\ferrous_vertical_ffi.dll`, the debug tree, then
`<cwd>\target\release`. The ABI must be `0x00010000`. A missing or incomplete DLL
is not fatal: `available` is false, the panel shows the tried paths and the cargo
command, and the rest of the shell is unchanged.

| Export | Use |
|---|---|
| `ferrous_vertical_abi_version` / `_version_string` | load check and header |
| `ferrous_vertical_presets_json` | canvas presets and their advisory safe areas; the preset selector |
| `ferrous_vertical_plan_json(scene, w, h)` | the editor's starting point: existing placements kept, the rest defaulted |
| `ferrous_vertical_defaults_json(scene, w, h, mode)` | **Reset to mode** and the per-source **Default** |
| `ferrous_vertical_validate_json(scene, w, h)` | `{ok, errors[{path,code,message}], warnings[…,source]}` after every edit |
| `ferrous_vertical_last_error` / `_string_free` | FFI failures and release of every Rust string |

### Persistence (verified)

`ferrous_core::scene::Scene` owns `vertical: Vec<VerticalPlacement>` — a
**per-scene** array of `{ item_id, visible, transform }`
(`crates/ferrous-core/src/scene.rs`, `#[serde(default, skip_serializing_if =
"Vec::is_empty")]`). There is no per-item vertical setter in the FFI; the array
is a scene field, so Apply:

1. reads the engine's authoritative collection
   (`ferrous_engine_collection_json`, the same document `EngineBridge` holds);
2. replaces the active scene's `vertical` array with the edited placements
   (empty → the key is removed, which restores the automatic layout);
3. writes the whole collection once through
   `ferrous_engine_set_collection` (`EngineBridge::setCollectionJson`);
4. **re-reads** the collection and compares every placement (`item_id`,
   `visible`, `x`, `y`, `scale_x`, `scale_y`, `rotation`, `opacity`, `crop`)
   with an f32-aware tolerance before reporting success.

Apply is refused when validation reports an error, when the active scene changed
since the plan was built, and when the engine or the export is missing. A write
the engine queues is reported as queued (the edits stay dirty). A read-back that
disagrees is reported as **not saved**; the local edits are kept and the scene is
not claimed to be updated.

Dirty tracking compares the current array with the array the editor opened with;
the panel's chip, each row's accent border and the Apply button follow it.
Revert re-plans from the collection (the local edits are discarded); Reset to
mode re-runs `defaults_json` and deliberately marks the editor dirty.

### Canvas, mode and safe area

- Presets come from `ferrous_vertical_presets_json`: 9:16 at 1080×1920 and
  720×1280, 1:1 at 1080×1080, 4:5 at 1080×1350. A custom size is clamped to
  144…16384 and rounded to even. **The preset is the canvas the editor plans
  for**; the output canvas size is the shell's Settings → Video (the crate does
  not store it), and the panel says so.
- The mode (`fit`, `fill`, `stretch`, `centre`) is the crate's mapping for
  sources without a placement; switching it re-plans (placements the scene
  already has are kept).
- The safe-area bands are `safe_area.top/bottom` from the plan, straight from
  the crate (advisory: 220 px top / 420 px bottom at 1080×1920, scaled with the
  height, none on non-portrait canvases). The overlay is a toggle.
- Per source: drag on the canvas (committed on release), x/y, uniform scale,
  rotation, crop (left/top/right/bottom, source pixels), visibility and
  **Default** (that source's `defaults_json` placement).

### Offline evidence

`--verify` cases 184–192 create a two-source scene (`Vertical Bars` test pattern
under `Vertical Screen` display capture), plan, edit, validate and apply, then
capture the dock in three themes. Exit 0, zero QML warnings:

```text
qml: [verify] vertical bridge: true | {"abi":"0x00010000","available":true,
      "canvas":[1080,1920],"placements":0,…,"valid":true}
qml: [verify] vertical presets: 9x16-1080=1080x1920, 9x16-720=720x1280,
      1x1-1080=1080x1080, 4x5-1080=1080x1350
qml: [verify] vertical rows: Vertical Bars 3413x1920 @-1167,0 graphic/covered ;
      Vertical Screen 1080x608 @0,656 capture/contained
qml: [verify] vertical move: true | dirty: true | dirty rows: 1 | canApply: true
qml: [verify] vertical outside warnings: [{"code":"outside_canvas",
      "message":"\"Vertical Screen\" is entirely outside the 1080x1920 canvas",
      "path":"scene.items[1]","source":"Vertical Screen"}]
qml: [verify] vertical invalid errors: [{"code":"scale","message":"\"Vertical
      Screen\" has a zero or non-finite scale",
      "path":"scene.vertical[1].transform.scale_x"}]
qml: [verify] vertical invalid apply: false | apply blocked: fix the 1 validation error(s) first
qml: [verify] vertical preset square: true | 1080x1080 | safe: 0/0
qml: [verify] vertical preset portrait: true | 1080x1920 | safe: 220/420
qml: [verify] vertical mode fill: fill | Vertical Bars/covered ; Vertical Screen/covered
qml: [verify] vertical reset to mode: true | {"item_id":8,…,"x":0,"y":656.25}
qml: [verify] vertical reset source: true | {"item_id":8,…,"x":0,"y":656.25}
qml: [verify] vertical apply: true | applied 2 placement(s) to scene 'Vertical Verify'
qml: [verify] vertical persisted: {"item_id":8,"transform":{"crop":[0,0,0,0],
      "opacity":1,"scale_x":0.5,"scale_y":0.5,"x":40,"y":220},"visible":true}
qml: [verify] vertical scene array: Vertical Verify | entries: 2 | ids: [7,8]
qml: [verify] vertical revert dirty: true | reverted: true | dirty after: false
qml: [verify] vertical dock closed: true | panel visible: false
qml: [verify] vertical dock reopened: true | panel visible: true
```

Screenshots (`ui-qt\build\verify\`):

| File | Shows |
|---|---|
| `91-vertical-graphite.png` | Floating Vertical dock (900×900): schematic 9:16 canvas, safe-area bands, placement boxes/labels, dirty row (`Vertical Screen` moved), preset/mode selectors, per-source fields, Apply live |
| `91b-vertical-graphite-root.png` | The same dock in the workspace |
| `92-vertical-glass.png` / `92b-…-root.png` | Studio Glass |
| `93-vertical-broadcast.png` / `93b-…-root.png` | Broadcast |

`--verify-restore` (schema-v10 envelope) logs the restored workspace containing
the closed `vertical` panel and re-plans the restored scene:

```text
qml: [verify-restore] vertical: false | preset: 9x16-1080 | canvas: 1080x1920
      | placements: 1 | {"available":true,…,"valid":true}
```

### What a real vertical render still needs

- A live vertical preview texture. The engine already composes a vertical
  canvas (`Engine::window_vertical_preview`, `ferrous_preview_set_config`'s
  `vertical` flag), but the shell's shared-preview ring
  (`ferrous_preview_shared_*`) publishes the program canvas only, and
  `SharedPreviewController` requests one ring. Wiring a second ring or a vertical
  slot would let the panel show pixels instead of boxes; until then the panel
  stays labelled schematic.
- The vertical canvas size is Settings → Video (`video.vertical`); the editor's
  preset is not written back to it. A product decision is needed on whether
  choosing a preset should also change the output canvas.
- Per-source handles (8-point resize, rotate, snap, modifiers) matching the egui
  canvas editor; this pass edits the same fields numerically and by drag.
- The crate names the remaining gaps: per-item native sizes for images, text,
  nested scenes and clones (the panel passes what `ferrous_source_info` reports
  and the plan marks the rest `assumed_size`), and a per-item "fit" mode that
  survives later edits (a core field, not invented here).

## Preview paths

The shell selects a preview path at runtime, in order:

1. **Engine shared texture** — the compositor's D3D12 preview ring, published by
   `ferrous_preview_shared_*` and imported into Qt's D3D11 RHI. This is the
   production path and the only one that follows a floating Preview dock.
2. **Local gradient** — `VideoProducer`'s own D3D11 device/thread, started at
   boot and kept warm. It paints immediately while the engine starts, and stays
   as the fallback if the ring is unsupported, the adapter LUID differs, or no
   engine frame has arrived for 3 s.
3. **Native child HWND** — `PreviewController`'s swap chain. `Main.qml` flips to
   it automatically (`nativeFallbackRequested`) only if neither GPU texture path
   produced a frame after 6 s; the toolbar toggle selects it manually.

The active path is visible in the Preview header chip and the status bar, e.g.
`preview: engine shared texture · 61 fps`, `preview: local gradient (engine
shared starting)` or `preview: native child`.

### Engine shared preview (primary)

`EngineBridge` resolves `ferrous_preview_shared_supported`, `_enable`,
`_disable`, `_acquire` and `_release` as optional exports and wraps them in a
mutex, so the scene-graph render thread can call acquire/release while a
Re-scan destroys the engine handle. `EnginePreviewSource` is the GUI-thread
state machine:

1. Wait for `FERROUS_EV_ENGINE_STARTED` (`EngineBridge::ready`).
2. Call `ferrous_preview_shared_supported()`. A `0` before the render thread has
   built the compositor is not final: call `ferrous_preview_shared_enable()` with
   `format = FERROUS_PREVIEW_FORMAT_BGRA8`, `width/height = 0` (hints only; the
   ring is allocated at `video.base_width × video.base_height`). Only
   `FERROUS_E_UNSUPPORTED` marks the ring unusable.
3. `TextureItem` then acquires one slot per rendered frame and imports it.

The per-frame FFI/fence protocol is:

```text
GUI/render thread                         engine render thread
-----------------                         --------------------
ferrous_preview_shared_acquire(&p)  ->    publishes newest slot, lease on p.generation
check p.adapter_luid == Qt D3D11 LUID
OpenSharedResource1(p.texture_handle)     (borrowed NT handle; never CloseHandle)
OpenSharedFence(p.fence_handle)           (borrowed NT handle; never CloseHandle)
ID3D11DeviceContext4::Wait(fence, p.signal_value)   before Qt records its draw
... Qt samples the texture ...
afterFrameEnd:
  Signal(fence, p.free_value); Flush()
  ferrous_preview_shared_release(handle, p.generation)
```

Key details:

- **One opened texture/fence/QSGTexture per `(generation, slot)`.** The ring is
  3 BGRA8 slots; each slot has its own shared fence. A frame from a new slot
  reuses its cached `QSGTexture` wrapper, so no per-frame allocation.
- **BGRA8** is imported with `QRhiTexture::createFrom({native, 0})` +
  `QQuickWindow::createTextureFromRhiTexture()`; `RGBA16F` is rejected by the
  engine today (`FERROUS_E_UNSUPPORTED`) and the shell never requests it.
- **LUID check.** The Qt device's `IDXGIAdapter::GetDesc().AdapterLuid` is
  compared to `FerrousSharedPreview::adapter_luid` (encoded
  `(HighPart << 32) | LowPart`). A mismatch releases the lease, reports
  `engine shared: LUID mismatch`, and keeps the local gradient.
- **Wait before sampling, signal after submission.** `Wait` runs from
  `beforeRendering` (after `updatePaintNode` acquired the slot, before Qt
  records its draws). `Signal(free_value)` + `Flush()` run from
  `afterFrameEnd`, after submission; doing it in `afterRendering` would let the
  producer overwrite a texture Qt is about to read. Each slot publishes
  `free_value = signal_value + 1`, so the signal is always a strict advance;
  the consumer always signals once per lease and the producer waits for `free`
  before reusing a slot.
- **Release once per acquire.** The CPU lease is released in `afterFrameEnd`
  together with the fence signal. A skipped `afterFrameEnd` is repaired at the
  next acquire and in the node destructor, so the engine is never left holding a
  generation.
- **Generation changes** (video resize, settings apply, shared mode
  re-enabled): a new `generation` arrives with the next acquire. The consumer
  opens the first slot of the new generation *before* retiring the old slots,
  keeps the previous `QSGTexture` alive for 8 frames, and keeps drawing the last
  engine frame during the short `FERROUS_E_AGAIN` window. There is no black
  frame and no stale-handle use. The `--verify` run exercises this by applying a
  1280×720 settings document and capturing `28-generation-change.png`.
- **Fallback is per frame.** `TextureItem` tries the engine ring first; if
  acquire returns `FERROUS_E_AGAIN` and no engine frame has succeeded for
  1.5 s, it draws the local producer for that frame. When the ring recovers it
  switches back automatically. The local producer therefore also provides the
  first paint (no black startup) and survives engine restarts.

> **Fixed in `6280c58`.** The shared ring now advertises `COPY_DST`, so the
> damage-tile hand-off and a direct texel copy are both legal, and the fence
> publishes `free_value = signal_value + 1`. The `FERROUS_NO_DAMAGE=1`
> workaround was removed; `--verify` runs with damage enabled and the preview
> holds ~60 fps through a generation change. Remaining limit: a consumer that
> acquires a slot and dies without signalling `free_value` can stall the ring
> once all three slots are held (there is no reclaim timeout yet).

### GPU device reset — banner and preview re-open (M2 stage 5)

The engine's device epoch (`docs/DEVICE-OWNERSHIP.md` §3/§6) is consumed from the
`gpu` object of `ferrous_engine_stats_json`:

```json
"gpu": { "epoch": 2, "resets": 1, "recovering": false,
         "cpu_fallback": false, "reason": "DXGI_ERROR_DEVICE_REMOVED" }
```

**State.** `EngineBridge::ingestStatsJson()` is the one parser. It is fed by the
existing 1 Hz `refreshStatus` timer (`pollGpuStats()`; it skips the FFI call when
StatsBridge's 250 ms sample is younger than ~900 ms) and by StatsBridge's own
stats document, so there is no new timer and no duplicate call. A document
without `gpu` (an engine older than the field) clears `gpuAvailable` and the
recovering flag, so the UI stays quiet instead of showing a permanent banner. A
`starting`/`applying`/`busy` document reports `EngineStatus::default()`; it is
ignored so a try_lock miss cannot clear a real banner.

| Object | Properties |
|---|---|
| `EngineBridge` | `gpuAvailable`, `gpuEpoch`, `gpuResets`, `gpuRecovering`, `gpuCpuFallback`, `gpuReason` (NOTIFY `gpuChanged`) |
| `SharedPreviewController` | the same six (forwarded), plus `gpuBannerVisible`, `gpuBannerText`, `gpuBannerDetail`, `gpuReopenPending`, `gpuReopenCount`, `gpuOpenGeneration` (NOTIFY `gpuStateChanged`) |

**Banner.** There is exactly one strip: `mediaBanner` in `Main.qml`, the same
`Rectangle` the FFmpeg/encoders gate uses. Its second row (`gpuBanner`,
`objectName: "gpuBanner"`) is visible while `recovering` (or while a re-open is
still pending) with the tag `GPU`, the text `GPU reset — recovering` and the
reason/epoch on the right (`DXGI_ERROR_DEVICE_REMOVED · epoch 2`). It is a
non-blocking layout row: no modal, no focus grab, Start stays enabled (an output
may keep running through the engine's repeat path), and the preview keeps
drawing the last engine texture. The rows and the strip height read
`mediaBanner.mediaShown`/`gpuShown` — a parent `visible` bound to a child's
`visible` is not re-evaluated reliably and collapsed the strip.

**Re-open.** `SharedPreviewController::foldGpuState()` calls
`EnginePreviewSource::noteGpuState(epoch, recovering)` on every preview tick and
on `gpuChanged`:

1. an epoch change records the generation the consumer was drawing (dead with the
   old device) and marks a re-open pending;
2. while `recovering` nothing is acquired (the rebuild has not published the
   ring) and `TextureItem` keeps the last texture for the recovery window (5 s
   instead of the normal 1.5 s stall window);
3. once `recovering` is false, the source `acquire()`s the newest generation once
   and releases that probe lease immediately (the render thread owns the lease it
   draws from, released in `afterFrameEnd`; an unbalanced release from the GUI
   thread would corrupt the engine's hold count);
4. `TextureItem` then opens the new generation's slot (`ensureEngineSlot`), which
   releases the old generation and reports a frame; that report clears
   `gpuReopenPending` and sets `gpuOpenGeneration`. The banner hides when
   `recovering` is false and the new generation has been opened;
5. `FERROUS_E_AGAIN` is retried at the 250 ms preview cadence for 30 s, then the
   ordinary stalled-ring re-request owns it. `FERROUS_E_UNSUPPORTED` (a recovery
   that fell back to the CPU compositor) clears the pending state and stays on the
   local producer.

`cpu_fallback` after recovery is the existing "using CPU" notice: the Preview
header chip reads `CPU COMPOSITOR (FALLBACK)` and the footer shows
`using CPU compositor` (the toolbar/status renderer readout already turns to
`engine: CPU`), for the rest of the session. The UI never restarts an output
because of a reset — the engine owns that (M3).

**Evidence.** The Release Qt build compiles out `FERROUS_FORCE_DEVICE_LOSS`, so
the state machine is driven through a verify-only injection:
`SharedPreviewController::verifyInjectGpuStats(epoch, recovering, cpuFallback,
reason, resets)` builds a full synthetic stats document and feeds it through
`EngineBridge::injectStatsJsonForVerify()`, the same parser as the live fold
(`setGpuStatsVerifyHold(true)` keeps the live 1 Hz sample from overwriting it
between verify ticks). `verifyNoteEngineFrame(generation)` makes the report the
render thread makes after opening a texture (`EnginePreviewSource::noteFrame`).
`--verify` cases 250–256 log and assert:

```text
[verify] gpu reset banner: true | visible: true | text: GPU reset — recovering | detail: DXGI_ERROR_DEVICE_REMOVED · epoch 2 | start blocked: false
[verify] gpu reset cleared: true | banner: false | reopens: 1 | pending: false | generation opened: 5
[verify] gpu cpu fallback notice: true | cpu_fallback: true | banner: false
[verify] gpu older engine quiet: true | parsed: false | available: false | banner: false
```

Screenshots: `117-gpu-reset-graphite.png`, `118-gpu-reset-glass.png`,
`119-gpu-reset-broadcast.png` (banner over the live last frame in all three
themes) and `120-gpu-reset-cleared-graphite.png` (banner gone, engine texture
still live). `--verify-restore` repeats the older-engine and
raise/clear injection in the fresh process (cases 9–10). The injection cannot
prove the engine actually rebuilt the device: a real loss (debug engine with
`FERROUS_FORCE_DEVICE_LOSS`, or a TDR) is still needed to see a *different* ring
generation arrive through `acquire()`; the injection proves the UI state machine,
the banner and the release+acquire contract.

### Local fallback: synthetic D3D11 gradient

`SharedPreviewController` owns the local `VideoProducer` used for first paint and
fallback. The producer runs a `std::thread` with its own
`ID3D11Device`/context and a 60 Hz target. It creates a `B8G8R8A8_UNORM` texture
with:

```cpp
desc.BindFlags = D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE;
desc.MiscFlags = D3D11_RESOURCE_MISC_SHARED_NTHANDLE |
                 D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX;
```

It draws a moving gradient (plus orientation bars and a moving sweep) and
publishes a duplicated NT handle. `TextureItem::updatePaintNode()` runs on the
scene-graph render thread, opens that handle on Qt's D3D11 RHI device with
`OpenSharedResource1()`, wraps it with `QRhiTexture::createFrom({native, 0})`
and `QQuickWindow::createTextureFromRhiTexture()`, and draws it in a
`QSGSimpleTextureNode` with `setOwnsTexture(false)` and linear filtering.

Synchronisation is a DXGI keyed mutex:

```text
producer: AcquireSync(0) -> draw -> ReleaseSync(1)
consumer: AcquireSync(1) -> sample -> ReleaseSync(0)
```

The consumer acquires in `QQuickWindow::beforeRendering` and releases in
**`afterFrameEnd`**, not `afterRendering`. `afterRendering` fires after command
recording but before submission; releasing there lets the producer overwrite
the texture before Qt's GPU samples it and produced black frames in the spike.
`afterFrameEnd` is after submission.

The item also calls `window()->update()` from its 16 ms precise timer while
visible. Qt Quick's render loop can idle when nothing animates, which would
starve both sides. The producer has a watchdog that reclaims key 0 when no
consumer is attached, so a hidden window cannot wedge it.

Sizing is physical pixels:

```cpp
pixelSize = round(item.width() * window()->effectiveDevicePixelRatio()),
            round(item.height() * window()->effectiveDevicePixelRatio())
```

`TextureItem::geometryChange()` reacts to dock splitter and window resizes;
the producer recreates its shared texture, increments the generation, and the
item imports the new handle. Old native textures stay in a retired list for the
node lifetime so an in-flight GPU frame cannot sample freed memory.

### Floating the Preview dock (guest reparenting)

KDDW reparents the dock's guest item into a separate `QQuickWindow` when the
Preview floats. Each floating window has its own scene graph/RHI, so a
`QSGTexture` wrapper created for the main window's RHI cannot be reused. On
`QQuickItem::windowChanged` the item resets its render-signal hookup, and
`updatePaintNode()` creates a fresh `TextureNode` for the new window. The old
node stays owned by the old scene graph (it is not deleted from the wrong
thread). `beforeRendering`/`afterFrameEnd` callbacks capture their window and
only touch the node when it belongs to that window.

Verify evidence: `18-preview-floating.png` is the Preview floating in its own
native KDDW window with the live shared texture still drawing; the run log
shows the item's `windowChanged` to the floating window followed by a new
texture generation and `imported 340 x 191 BGRA8`. Re-docking the Preview
(`19-preview-redocked.png`) brings the texture back without restarting the
producer.

Rounded corners are done in QML, not with `SetWindowRgn`, and without an
offscreen layer: `TextureItem` draws straight into the window, and one `Shape`
(`cornerOverlay`) paints the four corner slivers over the picture in
`previewArea.color` (`Theme.bg`). Each sliver is the straight-corner polygon
closed by the quarter arc of the radius, so the geometry is the rounded rect
rather than an approximation; `antialiasing: true` feathers the arc like the
effect's sampling did. The radius is `previewArea.radius` = `Theme.radiusControl`
(the active palette's `radiusSm`: 8 Graphite, 10 Studio Glass, 4 Broadcast,
DPI-scaled and clamped to half the smaller side). There is no `layer.enabled`,
no mask read/write and no `layer.smooth` resample. The QML preview item
therefore composes like any other scene-graph content, with anti-aliased corners
and normal popup/overlay composition. The vertical canvas and the native child
fallback keep their own (square) corners, untouched. The per-phase `gpu-probe`
before/after for C3 is still owed.

UV orientation needs no flip: D3D's `v=0` is the top row, and
`QSGSimpleTextureNode` uses top-left window coordinates. The green top edge,
red bottom edge, yellow top-left corner, white left edge and black right edge
are visible in every texture screenshot.

### Last resort: native child HWND (toolbar toggle)

`PreviewController` parents a hidden `WS_CHILD | WS_CLIPSIBLINGS` HWND to the Qt
window, maps `previewArea`'s scene rect × effective DPR to physical pixels,
clips it with `SetWindowRgn`, shows it only after the first D3D11 Present, and
tracks window and dock-split resizes. `D3DRenderer` owns a flip-discard
swapchain on its own render thread.

The child HWND is parented to the main window, so it cannot follow the Preview
dock into a floating KDDW window. When `previewArea`'s window differs from the
attached main window, `PreviewController::updateGeometry()` hides the child and
reports `preview floating (use shared texture)`. That is intentional: the
shared texture is the only preview path that follows guest reparenting.

The toolbar button **Child HWND fallback** toggles this path
(`root.nativeFallback`). The default is unchecked: shared texture. When it is
enabled, the shared path is paused and the QML texture layer is hidden; when it
is disabled, the child is hidden and the shared producer resumes. The preview
header shows a matching **ENGINE SHARED TEXTURE** / **LOCAL GRADIENT
(FALLBACK)** / **NATIVE CHILD (FALLBACK)** chip.

### Overlays over the texture

`PreviewPanel.qml` adds both a QML `Popup` and an in-scene `ComboBox` on top of
`previewArea`. The ComboBox sets `popup.popupType = Popup.Item`, so its
dropdown is part of the same window and scene graph rather than a separate
top-level. Both are covered by `--verify` screenshots.

## Custom/Browser dock (WebView2 child HWND)

The egui app's **Custom Browser Docks** (`View → Docks → Custom Browser
Docks…`) correspond to the single `browser` dock in this shell, titled
**Browser**. It is declared in `Main.qml`, added as a closed tab in the
Controls group during `buildDefaultLayout()`, and opened from **View →
Browser** (the toolbar `View` menu). It is deliberately absent from the
default layout; opening it the first time starts WebView2 lazily.

`BrowserPanel.qml` owns the chrome (Back / Fwd / Reload, address bar, Go,
status dot) and the `browserArea` placeholder. `WebViewHost` positions a
windowed `ICoreWebView2Controller` over that item. This is a direct port of
`qt-webview-spike/webviewhost.*`; all evidence/automation code was removed.

### Host lifetime

1. `Main.qml::Component.onCompleted` calls
   `browserBridge.attach(root, browserPanel.browserItem)`. `attach()` only
   stores the window/item; the 16 ms geometry watchdog runs while the dock is
   visible.
2. `ensureStarted()` runs when `browserArea` first becomes visible (or from an
   explicit call). It resolves the Evergreen runtime, reads the profile path and
   calls `CreateCoreWebView2EnvironmentWithOptions` /
   `CreateCoreWebView2Controller(parentHwnd)`. The QML window stays responsive
   during the ~0.2–0.5 s creation.
3. Normal runs use
   `%APPDATA%\Ferrous\Ferrous Studio Qt Shell\webview2-profile` (via
   `QStandardPaths::AppDataLocation`); `--verify`, `--verify-restore` and
   `--bench` use `<verify-dir>/webview2-profile` so evidence never touches a
   real profile.
4. On main-window `Close` / `aboutToQuit`, `shutdown()` sets the controller
   invisible, calls `ICoreWebView2Controller::Close()`, releases every COM
   reference, removes the event filters and nulls the HWNDs **before** Qt
   destroys the top-level. The process exits 0 with no leftover WebView2
   process for that profile.
5. The controller is not destroyed when the dock closes; the page, history and
   sign-ins survive. It is only closed at app shutdown (or if the host is
   explicitly shut down).
6. A missing Evergreen runtime is non-fatal: the dock shows
   `WebView2 Runtime not found (Evergreen)` and the rest of the shell works.
   `WebView2Loader.dll` is a link-time/build payload and is staged next to the
   exe.

### Geometry, clip and DPI

```cpp
sceneRect = browserArea->mapRectToScene(QRectF(0, 0, w, h));
dpr       = window->effectiveDevicePixelRatio();
pixelRect = round(sceneRect * dpr);                    // physical, client-relative
controller->put_Bounds({x, y, right + 1, bottom + 1});
```

- `effectiveDevicePixelRatio()` is the multiplier; QML scene units are logical,
  the child HWND uses physical pixels. The 16 ms `QTimer` (active while the dock
  is visible) plus `x/y/width/height/visible` signals, window
  resize/screen/visibility signals and `QQuickItem::windowChanged` keep it in
  sync with window resizes, KDDW splitters and layout animations.
- `ICoreWebView2Controller3::put_RasterizationScale(dpr)` is updated when DPR
  changes; `ShouldDetectMonitorScaleChanges(FALSE)` stops WebView2 from
  independently scaling against Qt. The page sees `devicePixelRatio = 1.25`
  under a forced 125% scale.
- The WebView2 host child (`Chrome_WidgetWin_0`, found with
  `EnumChildWindows`) is clipped with
  `SetWindowRgn(CreateRoundRectRgn(...))` using
  `browserArea.cornerRadius × dpr`. Nested renderer windows are inside that
  host, so the region clips the whole page. Edges are hard/aliased; there is no
  per-pixel alpha.
- Target and applied rects are separate, so the first `put_Bounds` is forced
  when the asynchronous controller appears (the spike's first integration bug).
- `WS_CLIPCHILDREN` is added to each parent top-level so Qt does not paint over
  the native child.

### Focus bridge

Qt focus and Win32 focus are independent. The host bridges both directions:

- A QML `MouseButtonPress` on the window returns OS keyboard focus with
  `SetFocus(Qt top-level)` if the WebView2 child currently owns it. Otherwise
  clicking a QML field leaves keystrokes going to the page.
- WebView2 `GotFocus` clears the stale QML `activeFocusItem` so a QML text
  field does not keep its focus ring while the page receives keys.
- `browserBridge.focusWeb()` calls `MoveFocus(PROGRAMMATIC)` for automation.
- When the dock closes or an overlay hides the page, focus returns to the Qt
  top-level before the child is hidden.

IME, clipboard, drag/drop, accessibility and accelerator routing are not
implemented in this pass.

### White-flash avoidance

The WebView2 host surface is white before the first paint; changing
`DefaultBackgroundColor` did not fix it in the spike. The controller starts
invisible (`put_IsVisible(FALSE)`) and is revealed **180 ms after
`NavigationCompleted`**. The dark QML placeholder (page title/status) is what
the user sees during startup. Reloads keep the already-painted page visible.

### Floating and re-docking

KDDW reparents the dock guest into a separate `QQuickWindow` when it floats.
`QQuickItem::windowChanged` triggers `onDockWindowChanged()`:

1. bind event filters/signals to the new window;
2. call `ICoreWebView2Controller::put_ParentWindow(newHwnd)` (the page is hidden
   first);
3. reset the applied rect/radius, re-find `Chrome_WidgetWin_0`, re-apply
   `SetWindowRgn`, update `RasterizationScale` and bounds.

This was exercised by `--verify`: the page followed the Browser dock into its
own 440×300 native window (`31-browser-floating.png`) and came back on redock
(`32-browser-redocked.png`). If `put_ParentWindow` fails, the host logs it,
sets `floatingBlocked`, hides the page and shows the placeholder message; the
rest of the dock still works.

### Airspace rule (hard Win32 limit)

The native child composites **above every in-scene QML item**, regardless of
`z`. Therefore:

- Keep all QML chrome (toolbar, address bar, buttons, status) outside
  `browserArea`.
- Never place an in-scene `Popup.Item`, tooltip, toast or card over the page:
  it will be hidden behind it.
- The shell sets `browserBridge.covered` while root-level overlays (engine
  toast, collection JSON card), the View menu, or the Preview panel's Item
  popups are visible; this hides the controller and returns focus to Qt.
  `33-browser-airspace-guard.png` shows the real View menu above the QML
  chrome while the page is hidden; `34-browser-airspace-restored.png` shows it
  back after the menu closes.
- Native popup windows (`Menu`, `Dialog`, `ToolTip` on the default
  `Popup.Window` path) are separate HWNDs and can overlap the page normally.
  The View menu is additionally reported through `menuOpenChanged`, so the
  conservative guard hides the page while it is open.
- Clicks inside the page go to WebView2, never to QML underneath. There is no
  way to draw QML over the page without a composited WebView2
  (`CompositionController`) or Qt WebEngine.

### JS bridge scope

For this pass the page has **no page→host messaging**. The host only exposes
load/navigate/reload/back/forward through the controller; the bundled page's
JavaScript is display-only (clock, DPR, viewport). Do not add
`window.chrome.webview.postMessage` handlers or `ExecuteScript` calls until the
wry/FFI bridge defines the contract.

### Production path: keep wry

Per `docs/QT-DECISIONS.md`, production stays on **`wry` parented to the Qt
top-level HWND**. This C++ host duplicates only the Win32 edge helpers that wry
does not expose:

- `SetWindowRgn` on the WebView2 host child (wry does not return the controller
  HWND);
- the explicit two-way focus bridge (`GotFocus` is not exposed by wry);
- hide-until-`NavigationCompleted` + 180 ms;
- reparent-on-float (`put_ParentWindow`).

WebView2 lifecycle, user-data profile, new-window policy, downloads, context
menus and the browser-dock policy remain wry's job. The planned follow-up is a
small GUI-thread-only C ABI (`ferrous_webdock_create(parent_hwnd, url, …)`,
`set_bounds`, `set_visible`, `focus`, `load_url`, `destroy`) implemented behind
`ferrous-ffi` or a dedicated cdylib, with `HasWindowHandle` for the HWND and
the same C++ helpers used as the Win32 reference. See
`qt-webview-spike/README.md` § “Keeping the existing Rust `wry` WebView2”.

Current browser limits: no IME/clipboard/drag-drop/accessibility, no new-window
handling, no page-context menus (disabled), no per-pixel rounded corners, no
mixed-DPI monitor-move test, and the airspace constraint above. The View menu
path (`Toolbar.openViewMenu()` → native Menu → `menuOpenChanged`) is covered by
the `--verify` airspace cases; the menu item itself calls the same
`browserToggleRequested` handler used by the dock.

## Soundboard dock (real playback)

The egui **Soundboard** dock (`app.rs:4456-4793`) is ported as
`SoundboardPanel`, `SoundboardPad` and `PadEditor` (behaviour/API in
`SOUNDBOARD.md`). The dock id is `soundboard` (objectName `dw-soundboard`), the
title is **Soundboard**. It is declared in `Main.qml`, added as a closed tab in
the bottom-right Stats/Performance group during `buildDefaultLayout()`, and
opened from **View → Soundboard**. It is deliberately absent from the default
layout, matching the egui presets.

The dock hosts a 4-column / 4-row grid with `seedDemoPads: false`; production
pads come from the persisted model. `SoundboardPanel`'s public API is
unchanged.

### Playback

`SoundboardStore` (`soundboardstore.h/.cpp`, context property `soundboardStore`)
keeps the persisted pad document and drives the engine's own soundboard
(`crates/ferrous-audio/src/soundboard.rs`: decode once to 48 kHz stereo, LRU clip
cache, bounded voices, mixed into the permanent **SNDBRD** mixer channel) through
the FFI added in `ferrous-ffi/src/soundboard.rs`:

| Component signal | Store action |
|---|---|
| `padTriggered(pad)` | `ferrous_soundboard_play` with the pad's id, resolved file, volume, mode and retrigger |
| `padReleased(padId)` | `ferrous_soundboard_release` (Hold pads) |
| `stopAllRequested()` | `ferrous_soundboard_stop_all` |
| `padAdded` / `padRemoved` / `padPatched` | rewrite the whole pad model to JSON (`QSaveFile`, atomic) |
| `browseRequested(padId)` | opens the file picker; the chosen path is persisted in the pad document |

The pad lamps come from `ferrous_soundboard_playing_json` (4 Hz while something
sounds, idle otherwise), not from a local fake timer. Ducking is live-only
(`ferrous_soundboard_set_ducking`, clamped -60..0 dB, up to 64 channel ids). The
engine has no per-pad "stop" call: a latch stop re-issues the play with
`STOP_IF_PLAYING` once the poll confirms the pad is sounding (a sub-250 ms double
press lands one poll late; stated in the lane doc). The status bar line sits next
to the engine chips and is hidden while no action has happened.
`settings.soundboard.pads[].hotkey` is registered by the global hotkey bridge
(see “Global hotkeys”); a press calls `SoundboardPanel.triggerPad()` through that
path, but `RegisterHotKey` has no release event, so a momentary pad is treated as
a one-shot and Hold-pad release stays with the pad/editor.

Audible verification (the strip meter, ducking and format support) needs a real
audio device and is the one open item of
`docs/wip/ui-parity/SOUNDBOARD-PLAYBACK.md` §5.

The document is `ferrous.soundboard-pads` schema 1:

```json
{ "schema": "ferrous.soundboard-pads", "schemaVersion": 1,
  "padCount": 2,
  "pads": [ { "padId": "pad-1", "label": "Air Horn", "soundName": "airhorn.wav",
              "soundSlot": "1", "hotkey": "1", "color": "#f2c04a",
              "holdMode": "momentary", "retrigger": "restart",
              "volume": 1.0, "playing": false } ] }
```

- Normal runs use `%TEMP%\ferrous-qt-soundboard.json`; the shell does not read
  or write the user profile yet.
- `--verify` / `--verify-restore` / `--bench` use
  `<verify-dir>/soundboard-pads.json`, so evidence is self-contained.
- The model is loaded once at startup and pushed through `setPads()`;
  `--verify` starts empty so its fixture is deterministic.

### Follow-up: real audio backend

Wire the same signals to the FFI when it exists: `onPadTriggered` starts
`soundName` with `holdMode`/`retrigger`/`volume`; `onPadReleased` releases the
momentary voice; `onStopAllRequested` calls the engine stop-all;
`onBrowseRequested` opens the native picker and then
`applyPatch({ padId, soundName: path })`; engine playback calls
`setPadPlaying(id, playing)`; and `SoundboardStore::persist()` becomes the
`SoundboardSettings.pads` write. The component API and the dock manifest do not
change.

Automation helper: `dockLayout.floatPanel(name, width, height)` (default
440×300) floats a dock at a chosen size; the soundboard evidence uses
640×420 so the 4-column grid and the inline editor fit.

## TikTok LIVE docks

Two docks port the egui **TikTok** and **TikTok LIVE Chat** panels onto the
headless service from `crates/ferrous-tiktok-ffi` (C ABI, header
`crates/ferrous-tiktok-ffi/include/ferrous_tiktok.h`):

| Dock id | Title | Content |
|---|---|---|
| `tiktok` | TikTok LIVE | `TikTokDock.qml` — Streamlabs sign-in/URL, account badge, enabled/mature, title, category search + results, Go Live / Cancel / End Live, room/status/errors |
| `tiktok-chat` | TikTok LIVE Chat | `TikTokChatDock.qml` — `@handle` connect, viewer/peak/likes/diamonds/follows/gifts counters, bounded room feed (chat/gifts/follows/likes/joins/shares/viewers) |

Both are added as **closed tabs** in `buildDefaultLayout()` (TikTok LIVE in the
Controls group, the chat in the bottom-right group) and are opened from **View**
in the toolbar. Closing them records `"open": false` in the schema-v6 envelope;
`--verify-restore` proves the entries come back and reopen.

### Bridge and DLL lookup

`TikTokBridge` (C++/QObject, context property `tiktokBridge`; the chat model is
`tiktokChat`) loads `ferrous_tiktok_ffi.dll` with `QLibrary` in this order:

1. `FERROUS_TIKTOK_DLL` (an explicit file)
2. `<exe dir>\ferrous_tiktok_ffi.dll` (the packaged/deployed layout)
3. `<exe dir>\..\..\target\release\ferrous_tiktok_ffi.dll` (the build tree)
4. `<exe dir>\..\..\target\debug\ferrous_tiktok_ffi.dll`, then
   `target\release\ferrous_tiktok_ffi.dll` from the working directory

Every entry point is resolved explicitly and `ft_tiktok_abi_version()` is
compared with `FT_TIKTOK_ABI_VERSION` (`0x00010000`). The DLL is loaded with
`QLibrary::PreventUnloadHint`, so a late queued wake-up can never jump into an
unloaded module. A missing or incomplete DLL is **not fatal**: `available` is
false, `detail` lists every path that was tried plus the build command, and the
dock renders “TikTok bridge unavailable”. The engine, browser and other docks
behave exactly as before.

Build the DLL before the shell so CMake stages it next to the exe:

```powershell
cargo build --release -p ferrous-tiktok-ffi
cargo build --release -p ferrous-ffi
pwsh -File tools/package-qt.ps1        # now requires and stages all three FFI DLLs
```

### Handle, settings and events

`main.cpp` calls `setSettingsPath()`, `setEphemeralStore()` and `start()` before
QML loads, so the persisted `DockSettings` are part of the initial config.
Normal runs use `%APPDATA%\Ferrous\dock-layout.json`'s sibling
`tiktok.json` (`QStandardPaths::AppDataLocation`), and the session file is
`tiktok.session` in the same directory. Evidence runs (`--verify`,
`--verify-restore`, `--bench`) use `<verify-dir>/tiktok.json` and an in-memory
token store, so they never read or write the keyring or the user profile.

`tiktok.json` is the same document the egui shell writes (serde `DockSettings`):

```json
{
  "enabled": true,
  "title": "Ferrous Qt shell verify",
  "category_name": "Software",
  "category_id": "24412",
  "mature": false
}
```

It is written with `QSaveFile` ~400 ms after a change and again on shutdown.
The config passed to `ft_tiktok_new` adds `session_file` and a
`{"kind":"keyring"}` store (or `{"kind":"memory"}` for evidence runs).

The notify hook is a static thunk that only posts the queued `wake()` signal;
the GUI-thread slot drains up to 16 events. A 33 ms timer also polls, so a
missed wake-up cannot stall the dock. Event mapping:

| Service event | Dock effect |
|---|---|
| `FT_TIKTOK_EVENT_STATE` | mirrors `FtTikTokSnapshot`: account/live/chat state, flags, title/category, viewers/peak/likes/diamonds/follows/shares/gifts, elapsed, dropped |
| `FT_TIKTOK_EVENT_LOGIN_URL` | fills the read-only URL field; “Open page” calls `Qt.openUrlExternally` |
| `FT_TIKTOK_EVENT_CATEGORIES` | category list (`name`/`id`); `detail` is logged as the search error |
| `FT_TIKTOK_EVENT_LIVE_STARTED` | room id, `LIVE` state, then `take_start_result` (below) |
| `FT_TIKTOK_EVENT_LIVE_START_FAILED` / `LIVE_ENDED` | error/status text; an external room end also stops the local stream |
| `FT_TIKTOK_EVENT_START_CANCELLED` / `RECOVERED` | system row in the chat model |
| `FT_TIKTOK_EVENT_ROOM` | one bounded `TikTokChatModel` row (see below) |

Room rows keep the newest 400 (`maxRows`), dropping the oldest in one batch.
Formatting is done in C++ so the QML delegate only colours the row:

| `room_kind` | Row kind | Summary |
|---|---|---|
| `CHAT` | chat | `@user: text` (plain text, never rich text) |
| `GIFT` | gift | `@user sent Rose ×3 · 30 diamonds`, plus “combo finished” on the streak flag |
| `LIKE` | like | `@user liked the LIVE ×12 · 1,240 total` |
| `JOIN` / `FOLLOW` / `SHARE` | join/follow/share | `@user joined/followed/shared the LIVE` |
| `VIEWERS` | viewers | `1,842 watching · 9,075 total` |
| `WAITING` / `RECONNECTING` / `BLOCKED` / `ERROR` / `CONNECTED` / `LIVE_ENDED` | system/error | retry attempt/delay, block reason or room state |

Gift image URLs are carried as a role for a future delegate, but no network
image is loaded (offline evidence stays deterministic).

### Go Live and the output hand-off

1. `Go Live` calls `ft_tiktok_go_live` with the current title/category/mature.
2. `FT_TIKTOK_EVENT_LIVE_STARTED` arrives; `ft_tiktok_take_start_result` returns
   `server` + `key`.
3. The bridge frees the Rust result (which wipes its key), copies the key into a
   local `QByteArray`, and calls the shell's output hook.
4. `EngineBridge::startStreamWithCredentials()` builds the ABI session JSON
   `{"main":[server,key],"destinations":{}}` on raw UTF-8 bytes, calls
   `ferrous_stream_start`, then zero-fills the session buffer.
5. The bridge wipes its key copy immediately after the hook returns. The key is
   never a QML property, never in the chat model, never in `tiktok.json`, and
   never logged (only “key N bytes (not logged)” and the server host).
6. When the engine reports `FERROUS_EV_OUTPUT_STOPPED` / `_FAILED` with
   `subject_id == FERROUS_OUTPUT_STREAM`, `EngineBridge::streamOutputStopped`
   fires and the bridge calls `ft_tiktok_stream_stopped`, disconnects the feed
   and marks the output stopped. `End Live` stops the stream first and lets the
   same signal end the room.
7. If the loaded `ferrous_ffi.dll` has no `ferrous_stream_start` (an older
   build), the hook fails, the dock shows **`output FFI not wired: credentials
   discarded`**, and the just-created room is ended with
   `ft_tiktok_stream_stopped`. No key is shown or saved.

`End Live` in the panel calls `EngineBridge::stopStream()`; `Cancel` abandons an
in-flight room creation with `ft_tiktok_cancel_start`; `Sign out` forgets the
stored Streamlabs token.

### Offline evidence and shutdown

`--verify` exercises the full dock without a login: it sets the title,
enabled, category and mature flag through the panel setters, persists
`tiktok.json`, and injects five category results plus nine room-feed rows with
`injectDemoFeed()` / `injectDemoCategories()` (guarded to `--verify`; they feed
the same formatting path, never the service). No Streamlabs request is made and
no key is created. The live numbers stay 0, because the bridge does not invent
viewer counts.

At exit `main.cpp` calls `tiktok.shutdown()` after the event loop: the poll and
persist timers stop, the notify hook is cleared, and `ft_tiktok_shutdown(1500)`
+ `ft_tiktok_free` run on a worker thread before the object (and the library
handle) go away. The GUI thread never runs the blocking ABI wait.

Missing-DLL evidence: renaming `ferrous_tiktok_ffi.dll` in the exe directory and
both build-tree copies, then running `--verify --verify-dir
ui-qt\build\verify\missing-dll`, still exits 0 and writes
`missing-dll/40-tiktok-dock.png` with “TikTok bridge unavailable”, the three
attempted paths and “Build it with: cargo build --release -p
ferrous-tiktok-ffi”. The chat dock stays usable for its (empty) model and the
engine/browser evidence is unaffected.

Current limits: a public @handle is required to watch a room; the room feed
needs the account to be live; gift art is not downloaded; title/category/mature
edits during an open room are sent to the service but TikTok/Streamlabs decide
whether they show in the already-created room.

## VST3 plugin dock

The egui app's Properties panel has no VST3 surface, so the Qt shell adds a
dedicated **`vst3`** panel (title **VST3**, objectName `dw-vst3`) as the second
tab of the **Properties** group. The default layout keeps Properties current;
**View → VST3 plugin dock** closes/reopens it. Adding this panel bumped the dock
envelope to **schema v6** (thirteen panels); the engine-backed Controls/Mixer
step bumped it again to **schema v7** (same manifest, new generation), the
Filters tab to **schema v8** (fourteen panels), the Multiview dock to
**schema v9** (fifteen panels), the Vertical canvas dock to **schema v10**
(sixteen panels), and the Ferrous Link dock to **schema v11** (seventeen panels).

`Vst3Panel.qml` owns the picker/scan UI, the parameter list, the program
selector, state save/load and the editor placeholder. The C++ side is split in
three files:

| File | Role |
|---|---|
| `vst3bridge.h/.cpp` | loads `ferrous_vst3_ffi.dll`, resolves the ABI, worker-thread scan, plugin lifetime, params/programs/state, editor orchestration |
| `vst3models.h/.cpp` | bounded `Vst3PluginModel` (400 rows) and `Vst3ParamModel` (1024 rows) |
| `vst3editorhost.h/.cpp` | the Win32 child HWND that hosts the plugin's own editor |

### Build and payload

```powershell
cargo build --release -p ferrous-vst3-ffi   # ferrous_vst3_ffi.dll
cargo build -p vst3-test-gain               # test bundle payload (debug)
cmake --build ui-qt\build                   # copies both next to the exe
pwsh -File tools/package-qt.ps1             # stages ferrous_vst3_ffi.dll
```

CMake copies `target\release\ferrous_vst3_ffi.dll` next to `ferrous_qt.exe` and
stages the workspace test effect as a real bundle at
`<exe>\vst3-plugins\FerrousTestGain.vst3\Contents\x86_64-win\`. `package-qt.ps1`
requires that staged bundle, copies `ui-qt\build\vst3-plugins\` into the package
with the same layout and asserts the `.vst3` payload, so the packaged dock finds
it offline through its `<exe>\vst3-plugins` scan path (no `./vst3-plugins`
folder is guessed). It also asserts that the staged process loaded
`ferrous_vst3_ffi.dll` from the staging directory and that the Qt log references
it.

### DLL lookup, ABI and scan paths

`Vst3Bridge` loads the DLL with `QLibrary` (PreventUnloadHint) in this order:

1. `FERROUS_VST3_DLL` (file or directory)
2. `<exe dir>\ferrous_vst3_ffi.dll`
3. `<exe dir>\..\..\target\release\ferrous_vst3_ffi.dll`
4. `<exe dir>\..\..\target\debug\ferrous_vst3_ffi.dll`
5. `<cwd>\target\release\ferrous_vst3_ffi.dll`

Every entry point is resolved explicitly and `ferrous_vst3_abi_version()` must
equal `0x00010000`. A missing or incomplete DLL is **not fatal**: `available`
is false, `detail` lists the candidates and the build command, and the rest of
the shell is unchanged (verified by renaming the DLL: the process still exits
0 and the dock reports "VST3 bridge unavailable").

Search paths are `ferrous_vst3_default_search_paths_json()`, plus
`FERROUS_VST3_PATHS` (semicolon-separated, optional), plus
`<exe dir>\vst3-plugins` when it exists. `rescan()` builds the JSON array and
runs `ferrous_vst3_scan_json` on the **Qt thread pool**; the GUI thread only
parses the returned JSON and fills `Vst3PluginModel`. A bad bundle is reported
in `errors` and never fails the scan. Every returned `char*` is released with
`ferrous_vst3_string_free`; strings are never `free()`d.

### Bridge API (QML context property `vst3Bridge`)

| Area | Surface |
|---|---|
| Availability | `available`, `loaded`, `libraryPath`, `abiVersion`, `detail`, `lastError` |
| Scan | `scanning`, `scanStatus`, `pluginCount`, `plugins` (model), `selectedIndex`, `selectedLabel`, `searchPathText`, `rescan()`, `scanPaths(list)`, `selectIndex(i)`, `findPlugin(text)` |
| Load | `loadSelected()`, `loadPluginAt(i)`, `unload()`, `pluginName`, `pluginVendor`, `pluginCategory`, `pluginPath`, `pluginCid`, `hasEditor`, `editorAvailable`, `editorError` |
| Parameters | `paramCount`, `params` (model), `param(row)`, `setParam(id, value)`, `refreshParams()` |
| Programs | `programCount`, `programs`, `currentProgram`, `programListName`, `hasPrograms()`, `setProgram(i)` |
| State | `statePath`, `stateStatus`, `saveState()`, `loadState()`, `saveStateTo(path)`, `loadStateFrom(path)` |
| Editor | `attachEditor(window, item)`, `openEditor()`, `closeEditor()`, `editorOpen`, `editorCovered`, `editorFloating`, `editorResizable`, `editorStatus`, `editorSizeText`, `editorDpiText`, `editorMappingText`, `captureEditor(file)`, `captureWindow(file)` |

The models cap their rows so a plugin with thousands of parameters or a folder
with hundreds of bundles cannot grow the QML model without bound. Parameter
`value`/`default` are normalised 0..1, exactly as the ABI returns them.

`Vst3Panel` renders:

- a slider per parameter; `steps == 0` is continuous, `steps == 1` is a
  two-position toggle, `steps = n` snaps to `n + 1` positions;
- `read_only` parameters stay visible but disabled;
- the plugin's `display` string (dB, %, Off/On) next to the slider;
- a **PROGRAM** selector; the installed plugins here expose no factory
  programs, so it shows `no factory programs` (the code path is the same one a
  program-bearing plugin uses, and `ferrous_vst3_plugin_set_program` is wired);
- **Save state** / **Load state**, which write `ferrous.vst3-state` schema 1:

```json
{ "schema": "ferrous.vst3-state", "schemaVersion": 1,
  "plugin": { "name": "MJUCjr", "vendor": "Klanghelm",
              "path": "C:\\Program Files\\Common Files\\VST3\\MJUCjr.vst3",
              "cid": "4D45366554A6D6A6A75636A72800000" },
  "state": "…" }
```

Loading state uses the ABI's only restore path: close the editor, destroy the
handle, call `ferrous_vst3_plugin_load(..., state, ...)` again. Normal runs
use `%APPDATA%\Ferrous\Ferrous Studio Qt Shell\vst3-state.json`; evidence runs
use `<verify-dir>\vst3-state.json`. A parameter round-trip is asserted by
`--verify` (saved 0.75 → changed 0.25 → restored 0.75).

### Editor host: lifetime, geometry, DPI, focus

`Vst3EditorHost` creates one plain Win32 child window
(`FerrousVst3EditorHost`, `WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS`) and
makes it the parent passed to `ferrous_vst3_editor_open`. The plugin's view is
a child of *our* window, not of Qt's top-level, which is why the guest can be
floated and re-docked without invalidating the view.

Rules:

- **GUI thread only.** `editor_open/close/is_open/get_size/can_resize/set_size/
  set_dpi_scale` are called from QML slots/timers/event filters on the GUI
  thread. The plugin resize callback only posts a queued move/resize, so no
  window (and never `editor_close`/`plugin_destroy`) is touched from inside the
  plugin's call.
- **Never destroy an open editor.** `loadInternal`, `unload`, state load,
  `shutdown()` and the destructor all call `editor_close` before
  `ferrous_vst3_plugin_destroy`.
- **Physical pixels.** The placeholder scene rect is mapped with
  `QQuickItem::mapRectToScene()` and multiplied by
  `QQuickWindow::effectiveDevicePixelRatio()`; the HWND position/size and the
  `editor_set_size` arguments are device pixels.
- **Clipping.** `SetWindowRgn` clips the editor HWND to the placeholder rect, so
  a fixed-size editor narrower than the plugin cannot paint over neighbouring
  QML. The plugin keeps its own size; the extra area is clipped, not squashed.
- **Resize.** A resizable editor receives `editor_set_size` whenever the
  placeholder's physical size changes; the `applied` size becomes the HWND
  size. Fixed-size editors ignore it and keep their initial size.
- **DPI.** DPR changes (screen change or window move) call
  `editor_set_dpi_scale`, then `editor_get_size`; `E_UNSUPPORTED` keeps the
  existing size. `editor_open` also receives the current DPR.
- **Focus.** Clicking a QML item while the plugin owns Win32 focus calls
  `SetFocus(Qt top-level)`. Closing/hiding the editor returns focus to Qt. IME,
  clipboard, drag/drop and accessibility routing are not implemented.
- **Airspace.** The child HWND composites above every in-scene QML item. The
  `editorCovered` binding hides it while the engine toast, the collection
  evidence card, the View menu or a Preview item popup is open, and returns
  focus to Qt. Native popup windows (Menu/Dialog) are separate HWNDs and may
  overlap normally. All chrome stays outside `editorItem`.
- **Float / re-dock.** On `QQuickItem::windowChanged` the host calls `SetParent`
  on its own HWND, rebinds the window signals and re-applies the physical-pixel
  rect. `--verify` floats the VST3 dock (editor 721×296 at 798×459 placeholder),
  resizes the float to 1000×620, then tabs it into the Preview group while the
  editor is open (`49-vst3-editor-docked.png`). No view is recreated.
- **Small placeholder.** If **Open editor** is pressed while the placeholder is
  under 520×320 logical px, the panel floats the dock at 1180×700 (or resizes
  an existing float) before calling `editor_open`, so a fixed-size plugin is not
  attached to a 160×26 sliver.
- **No editor.** A plugin can report `hasEditor == 1` (it has an edit
  controller) and still return a null view from `createView`. `editor_open`
  then fails with `FERROUS_VST3_E_EDITOR`; the bridge keeps the plugin loaded,
  clears `editorAvailable`, shows the reason and leaves no HWND behind. The
  workspace test gain exercises exactly that path. A controller-less plugin
  reports `hasEditor == 0` and the action is disabled.

### Verification

The `--verify` run (this build) scans the default VST3 folders plus the staged
test bundle on the worker thread and logs:

```text
[vst3] loaded …\ferrous_vst3_ffi.dll | ABI 0x00010000 | ferrous-vst3-ffi 1.1.6
[vst3] search paths: C:/Program Files/Common Files/VST3; …; …/vst3-plugins
[vst3] scan finished: 2 plugin(s) · 0 error(s)
qml: [verify] vst3 plugin 0 | MJUCjr | Klanghelm | Fx|Dynamics
qml: [verify] vst3 plugin 1 | Ferrous Studio Test Gain | Ferrous Studio |
qml: [verify] vst3 test load: true | params: 2 | programs: 0 | hasEditor: true
qml: [verify] vst3 no-view editor: false | editor_open returned -4: the plugin has no editor
qml: [verify] vst3 real load: true | MJUCjr | params: 6 | programs: 0 | hasEditor: true
qml: [verify] vst3 state: true true | Compress saved: 0.75 changed: 0.25 restored: 0.75
[vst3] editor opened 721x296 device px | DPR 1.00 | resizable no | HWND …
qml: [verify] vst3 editor: editor 721×296 px | mapping: 798×459 px @ (365,207) · DPR 1.00
qml: [verify] vst3 editor resized: 618×379 px @ (365,207) · DPR 1.00 | editor 721×296 px
qml: [verify] vst3 editor docked: 372×232 px @ (588,297) · DPR 1.00 | floating: false | open: true
[vst3] editor_close returned 0
qml: [verify] vst3 closed: true | layout: saved ferrous-dock-layout.json layout v5
```

Evidence screenshots in `ui-qt\build\verify\`:

| File | Shows |
|---|---|
| `45-vst3-panel.png` / `45b-…-root.png` | VST3 dock floated at 1180×700; the workspace test effect selected and loaded, 2 parameters, no programs, "Open editor" enabled |
| `46-vst3-no-editor.png` | The no-view case: `editor_open -4`, plugin still loaded, no child window left behind |
| `47-vst3-editor.png` | **Key image**: Klanghelm MJUCjr's own editor embedded in the floating VST3 dock, full 721×296 device-pixel view; parameters beside it |
| `47b-vst3-editor-host.png` | `PrintWindow` of the owned editor HWND alone (the plugin's view) |
| `47c-vst3-editor-dock.png` | The floating dock (QML side) while the native editor is embedded |
| `48-vst3-editor-resized.png` | After resizing the float to 1000×620: mapping follows (618×379), fixed-size editor keeps 721×296 |
| `49-vst3-editor-docked.png` | **Re-dock evidence**: VST3 tabbed into the Preview group; `SetParent` moved the owned HWND to the main window, editor still open |
| `50-vst3-editor-closed.png` | Editor closed (airspace restored, no native window) |
| `51-vst3-closed.png` | VST3 dock closed before the schema-v6 envelope save |
| `52-vst3-reopened.png` | Close/reopen evidence: View → VST3 plugin dock reopens the tab in Properties (KDDW keeps the previous tab highlight; see Known limits) |
| `52-vst3-restored.png` / `52b-…-root.png` | **Persistence**: fresh `--verify-restore` process reopens the dock and restores `vst3-state.json` (MJUCjr, 6 parameters) |

The restore run loads the state document without scanning:

```text
qml: [verify-restore] vst3 state: true | plugin: MJUCjr | params: 6
                    | editor: true | restored 498 chars from vst3-state.json
qml: [verify-restore] vst3 dock: true floating: true loaded: true params: 6
```

### Current limits

- **Mixed DPI.** `set_dpi_scale` is driven by the containing `QQuickWindow`'s
  effective DPR and exercised only at 100% in this run. Per-monitor DPI changes
  while a plugin editor is open, and plugins that refuse rescaling, are logged
  but need a real two-monitor check.
- **Crash isolation.** Plugin code runs in-process. A crashing plugin takes the
  shell with it (the README recommends a helper process for hostile bundles).
  Scanning is off the GUI thread, but a scan that crashes still crashes the
  process.
- **Programs.** None of the plugins present on this machine expose factory
  programs; the selector path (`programs_json` → `set_program`) is wired but
  only its empty state is shown.
- **Fixed-size editors** keep the size the plugin asked for and are clipped to
  the placeholder when the dock is smaller. There is no automatically scaled
  host; resize or float the dock.
- **Focus/input edge cases.** IME, clipboard, drag/drop, accessibility and
  plugins that expect every `WM_KEYDOWN` before the shell still need per-plugin
  validation (risk #7 in `docs/QT-UI-INVENTORY.md`).
- **No editor view.** A plugin whose `createView` returns null is treated as
  "no editor" even if `has_editor` reports a controller; the reason is shown and
  nothing is leaked.
- **Programs/state are per plugin instance.** Restoring state reloads the
  plugin (the ABI has no separate `set_state`); this is intentional, and the
  editor is closed first.

## Filters panel (generated from the filter schema)

The egui app edits filters in two 440 px source windows and inside Properties;
the Qt shell gives them a **`filters`** panel (title **Filters**, objectName
`dw-filters`), the third tab of the **Properties** group. It is open by default,
**Properties → Filters…** switches to it, and **View → Filters dock** closes or
reopens it. Adding the panel bumped the dock envelope to **schema v8** (fourteen
panels).

`FiltersPanel.qml` is the panel; `FilterParamRow.qml` renders one schema
parameter; `filtersbridge.{h,cpp}` is the data layer binding. There is **no
hand-written parameter table**: labels, help, ranges, steps, units, defaults and
the advanced flag all come from `ferrous_filters_schema_json()`.

| File | Role |
|---|---|
| `filtersbridge.h/.cpp` | loads `ferrous_filters_ffi.dll`, parses the schema, owns the local chains, chain ops, validation, Apply, presets |
| `FiltersPanel.qml` | source header, media switch, ordered list, Add menu, inline errors, Apply/Revert, preset bar |
| `FilterParamRow.qml` | the generated editor for bool / int / float / text / path / color / enum / rgb |

### Build and payload

```powershell
cargo build --release -p ferrous-filters-ffi   # ferrous_filters_ffi.dll
cmake --build ui-qt\build                      # copies it next to the exe
pwsh -File tools/package-qt.ps1                # stages + asserts it
```

CMake copies `target\release\ferrous_filters_ffi.dll` next to `ferrous_qt.exe`.
`package-qt.ps1` fails with the cargo command when the DLL is missing, asserts
the staged file is non-empty, asserts the staged process loaded
`ferrous_filters_ffi.dll` **from the staging folder**, and requires the Qt log to
reference the staged path (same pattern as the other FFI DLLs). The bridge loads
the DLL at startup even when the panel is a background tab, so the packaged
process check sees it.

### DLL lookup, ABI and schema

Lookup order: `FERROUS_FILTERS_DLL` (file or directory), `<exe>\ferrous_filters_ffi.dll`,
`<exe>\..\..\target\release\ferrous_filters_ffi.dll`, the debug tree, then
`<cwd>\target\release`. Every entry point is resolved explicitly and the ABI must
be `0x00010000`. A missing/incomplete DLL is not fatal: `available` is false, the
panel shows the candidates and the build command, and the rest of the shell is
unchanged.

The schema is parsed once and split into the two media. The panel reads
`schema.kinds` **only**: entries are offered when `implemented: true` and the
schema lists that `media`. `schema.planned` is never inserted into the menu (the
menu can show a disabled "N planned filter(s) hidden" row and the bridge's
`planned` list is available for a tooltip). Today the table is complete for both
media, so `planned` is empty: 6 video kinds and 7 audio kinds. The tests in the
crate keep that honest by reading `ferrous-render/src/filters.rs` and
`ferrous-audio/src/filters.rs`; the panel inherits the guarantee.

### Chain editing and Apply (binding behaviour)

* Selecting a source reads its item from `EngineBridge.collectionJson()` and
  copies `video_filters` / `audio_filters`. The panel keeps **one local chain per
  media** and the last chain read from the engine.
* `add`, `remove`, `move`, `setEnabled` and `setParam` call the crate's chain
  operation, which returns the new chain **and validates the whole result**. A
  refused edit keeps the old chain and shows `ferrous_filters_last_error()`
  (path + message). `setParam` coerces `int` and `rgb` channels before the patch.
* `validate` (the crate) decides `valid`, the inline error list and the warning
  list. Errors are mapped back from `[row].param` paths, so the offending filter
  row and parameter carry the message. Apply is disabled while invalid or when
  the local chains equal the engine's.
* `dirty` is a comparison, not a flag: a chain that is edited back to the engine
  value is clean again. A collection refresh that leaves both chains untouched
  follows the engine; a dirty chain wins until Revert/Apply.
* `apply()` validates **both** chains once more, then sends **one**
  `ferrous_source_update_json` item with `video_filters` and `audio_filters`. It
  never writes a filter at a time.
* The result is confirmed by re-reading the collection, not by the call's return
  code. See the limitation below.
* `revert()` reloads both chains from the scene item and clears the advanced
  toggles.

> **Float round-trip.** `ferrous_source_update_json` stores filter parameters as
> `f32`; the collection JSON widens them back to `f64`, so `opacity: 0.9` reads
> back as `0.9000000357627869`. Apply confirms the write by re-reading the
> collection and comparing numeric leaves at float precision (strings, bools,
> nulls and object keys compare exactly). A confirmed write re-adopts the
> engine's exact chains, so `dirty` clears; a genuine no-op still reports
> **"not saved: the collection kept the previous filter chains"** and keeps the
> local chain. A loaded `ferrous_ffi.dll` that predates filter persistence takes
> that same path (no state is faked).

### Parameter editors

| Schema `kind` | Editor |
|---|---|
| `bool` | check box (On/Off) |
| `int` / `float` | `SettingsDragSpin` with `min`/`max`/`step`, unit suffix, decimals from `step`, reset-to-default |
| `text` | themed single-line field, `max_length`/`required` shown by the crate's errors |
| `path` | field + **Browse…** (`QtQuick.Dialogs`), used by Apply LUT |
| `color` | `#RRGGBB` field + swatch opening `ColorDialog` |
| `enum` | combo box built from `options` |
| `rgb` | R/G/B drag-spins + live swatch |
| `advanced: true` | hidden behind a per-row **More** toggle (the flag is kept in the bridge, so a chain refresh does not close it) |

A schema default is applied by **↺** when the value differs from it. The drag
grip commits **on release** (`SettingsDragSpin.commitOnRelease`), because a
parameter commit rebuilds the row model; this deliberately gives no live filter
preview while dragging (see Left for filters).

### Presets

The bar is a combo (filtered to the current media), **Load**, **Delete**, a name
field + **Save as**, **Import…** and **Export…**. All of it goes through the
crate's store (`filter-presets.json` in `ferrous_core::paths::config_dir()`, so
`FERROUS_CONFIG_DIR` keeps evidence runs inside their verify folder). Duplicate
names (case-insensitive) surface the crate's `E_EXISTS` message; a preset saved
for the other media is refused with "switch the panel"; a preset whose LUT is
missing loads with a `missing_file` warning (it is editable, not refused). Load
puts the chain in the local list and marks it dirty; **Apply** still decides when
the engine sees it.

### Verification

The `--verify` run drives the panel through the crate (schema → add → edit →
reorder → disable → rejected patch → recovery → three themes → Apply/reload →
preset round-trip). Filters lines from this build:

```text
[filters] loaded …\ferrous_filters_ffi.dll | ABI 0x00010000 | ferrous-filters-ffi 1.1.6
          | schema ferrous.filters.schema/1 | video kinds 6 | audio kinds 7 | planned 0
qml: [verify] filters schema: ferrous.filters.schema/1 | available: true | max chain: 64
qml: [verify] filters video kinds: chroma_key, color_correction, scroll, lut,
                background_removal, plugin
qml: [verify] filters audio kinds: gain, noise_suppression, noise_gate, compressor,
                limiter, plugin, vst3
qml: [verify] filters planned (never offered): none
qml: [verify] filters offered-but-planned: 0 | categories: 4
qml: [verify] filters add menu entries: 6 | categories: Keying / Color / Motion / Plugin
qml: [verify] filters source: 2 | Webcam | rows: 0
qml: [verify] filters add chroma_key: true | rows: 1
qml: [verify] filters add color_correction: true | rows: 2
qml: [verify] filters add scroll: true | rows: 3
qml: [verify] filters set similarity=520: true | chain: [{"enabled":true,
                "key_rgb":[0,255,0],"kind":"chroma_key","similarity":520,…},…]
qml: [verify] filters set scroll speed_x=40: true
qml: [verify] filters move 2->0: true | order: ["scroll","chroma_key","color_correction"]
qml: [verify] filters disable row 1: true | enabled: false
qml: [verify] filters invalid patch (speed_x=9999): false
qml: [verify] filters invalid path: [0].speed_x: Horizontal must be from -500 to 500 px/s
qml: [verify] filters invalid kept the chain: […] | still valid: true | dirty: true
qml: [verify] filters recover speed_x=40: true | status: Scroll Horizontal = 40
qml: [verify] filters float compare 0.9 vs f32-widened: true
qml: [verify] filters apply: true | status: applied 3 video · 0 audio filter(s) | error:
qml: [verify] filters reloaded video_filters: 3 | local: 3 | persisted: true
                | persisted vs pre-apply: true | dirty: false
qml: [verify] filters opacity round-trip: local 0.9 | engine 0.9 | equal: true
qml: [verify] filters add-with-filters: true | scene: 0 | rows: 1 | chains equal: true
qml: [verify] filters preset save: true | saved preset 'verify-filters'
qml: [verify] filters preset duplicate: false | a preset named 'Verify-Filters'
                already exists (names ignore case)
qml: [verify] filters preset export: true | exported 'verify-filters' to …\filters-preset-export.json
qml: [verify] filters preset load: true | rows: 3
qml: [verify] filters preset delete: true | presets: 0
qml: [verify] filters preset import: true | imported 1 preset(s): verify-filters
qml: [verify] filters preset cleanup: true | presets: 0
```

`persisted vs pre-apply: true` is the float-round-trip proof: the chain kept
before Apply (`opacity: 0.9`) and the engine's copy compare equal, so a
successful write is not reported as unsaved. The self-test
`filters float compare 0.9 vs f32-widened: true` exercises the exact f32/f64
pair (`0.9` vs `0.9000000357627869`) through the same comparison, and
`add-with-filters` proves `ferrous_source_add_json` keeps a chain on a newly
added source. With a `ferrous_ffi.dll` older than the persistence change the
run logs `apply: false | status: not saved: the collection kept the previous
filter chains` and keeps the local chain — deliberately, never hidden.

The separate restore process accepts the v9 envelope with the new dock:

```text
[layout] restored …\ferrous-dock-layout.json version 5
qml: [verify-restore] status: restored layout v5
qml: [verify-restore] error:
qml: [verify-restore] open: 9 floating: 0 tabbed: 4 windows: 0
… "tabGroup":["properties","filters"] … "name":"filters","open":true,"tabIndex":1
```

Screenshots (`ui-qt\build\verify\`):

| File | Shows |
|---|---|
| `85-filters-graphite.png` | The floated Filters panel (560×780) in Graphite: Webcam source, 3 filters, Scroll first with 40 px/s, Chroma Key disabled at 520, Color Correction; Add menu chip, unsaved marker, Apply/Revert, preset bar |
| `85b-filters-graphite-root.png` | The same state docked/tabbed in the Properties group (full workspace) |
| `86-filters-glass.png` / `86b-…-root.png` | Studio Glass |
| `87-filters-broadcast.png` / `87b-…-root.png` | Broadcast |

The `--verify` process exits 0 and the run logs **zero** QML warnings, binding
loops or `qrc:` errors (checked over the whole stderr log).

### Left for filters

- **Live preview while dragging.** A drag commits on release because a commit
  rebuilds the row model; a live preview needs either a preview chain the FFI
  can push without marking the source dirty, or a model that updates one cell
  (`QAbstractListModel`) so delegates survive a drag. Today the picture follows
  the next Apply.
- **The engine write.** Until `ItemPatch` carries `video_filters` /
  `audio_filters`, Apply reports "not saved" and keeps the local chain. The
  panel is ready for the two-field change; nothing else needs to move.
- **Plugin / VST3 filters** need the plugin host's list to add
  (`{"kind":"plugin","plugin":…}` or the VST3 scan fields). The editors exist,
  but the panel has no picker for them yet, so those kinds are only reachable
  through a chain that already contains one.
- **Reorder is buttons only** (↑/↓). Drag-and-drop in the list is not wired
  (KDDW/KDDW QML has no tab reordering either); KDDW's drag would conflict with
  the chain drag.
- **Undo/redo and copy/paste of a filter** between sources is not implemented.
- **Path checks** run when a preset is loaded (`check_paths_json`), not on every
  edit, so a deleted LUT is only flagged at Apply (the crate's `missing_file`
  check) or at preset load.
- **Enum/color editors** are implemented from the schema but no current filter
  uses those kinds; they need a real filter to exercise.

### Packaging

`package-qt.ps1` stages the DLL, asserts it is present and non-empty, asserts the
staged process loaded it from the staging directory, and asserts the log
references the staged path. A missing source DLL fails with
`ferrous_filters_ffi.dll (run cargo build --release -p ferrous-filters-ffi)`.

## Setup & Benchmark (Auto-tune this PC)

`SetupDialog.qml` is the dialog and `autotunebridge.{h,cpp}` is the C++ side
(context property `autotuneBridge`). It is not a dock. It runs the bounded sweep
from `crates/ferrous-autotune-ffi` — the **recommendation** step of the Setup
wizard — shows progress, and applies the chosen `EncoderSettings` only when the
user presses Apply.

### Dialog

A QML `Popup` in the main window's `Overlay.overlay` layer (modal, Esc closes).
Being in-scene, `--verify`'s root-window capture includes it, and the Browser
page / VST3 editor are hidden while it is visible (`setupDialog.visible` is part
of the two airspace guard bindings in `Main.qml`). It is deliberately absent
from `Main.qml`'s KDDW panel manifest and from `DockLayoutController`, so the
`ferrous.dock-layout` schema stays at v7.

| Region | Content |
|---|---|
| header | “Setup & Benchmark”, subtitle, ABI chip, Close |
| system summary | renderer string, engine version, auto-tune version, DLL name |
| sweep | one-line config summary + **Advanced** expander |
| advanced | resolution, frame rate, clip length, headroom, time budget, rate control, quality |
| actions | Start sweep / Cancel, apply result text |
| progress | phase chip, status line, elapsed, determinate bar or indeterminate sweep |
| results | chosen card (label, encoder, resolution, fps, bitrate, quality, speed, headroom, rationale), candidate table (encoder/resolution/fps/bitrate/quality/status), notes/skipped warnings |
| footer | policy note, run state, **Apply**, **Discard** |

The dialog shows no stream keys (the auto-tune config/result contain only
encoder settings and measurements). Type sizes are integers: Qt 6.8.3 `qml.exe`
rejects fractional `font.pixelSize` at load time.

### ABI and threading

Every entry point is resolved explicitly with `QLibrary`
(`QLibrary::PreventUnloadHint`) from:

1. `FERROUS_AUTOTUNE_DLL` (file or directory);
2. `<exe dir>\ferrous_autotune_ffi.dll`;
3. `<exe dir>\..\..\target\{release,debug}\ferrous_autotune_ffi.dll`;
4. `target\release\ferrous_autotune_ffi.dll` from the working directory.

`ferrous_autotune_abi_version() >> 16 == 1` (exactly `0x00010000`) is required;
a missing/incomplete DLL leaves `available == false` and `detail` lists the
paths tried plus the `cargo build` line. The dialog reports “Auto-tune bridge
unavailable” and the rest of the shell is unchanged.

| Export | Use |
|---|---|
| `ferrous_autotune_abi_version`, `_version_string` | availability, ABI check, header line |
| `ferrous_autotune_default_config_json` | initial advanced-form values and the `base` template |
| `ferrous_autotune_start`, `_cancel`, `_free`, `_state` | run lifecycle |
| `ferrous_autotune_poll_event` | bounded event drain (16 per poll) |
| `ferrous_autotune_result_json` | fallback when the DONE event text is unusable |
| `ferrous_autotune_last_error`, `_string_free` | error text / release every Rust string |

Threading: the sweep runs on the library's own `ferrous-autotune` worker. The
notify callback is a static thunk that does **one** queued
`QMetaObject::invokeMethod(self, &AutotuneBridge::wake, Qt::QueuedConnection)`
and returns; it never touches a QObject, never blocks and never calls `free`.
`wake()` is connected to `poll()` with a queued connection, so it only wakes the
poller. Qt removes a queued call whose receiver was destroyed, and the callback
cannot run after `ferrous_autotune_free` returns — which happens before QObject
teardown.

Polling is **one** `QTimer` at 33 ms (~30 Hz), started by `start()` and stopped
by the terminal event. There is no second event pump and no `start`-time
blocking: `ferrous_autotune_start` validates the config on the caller's thread
and returns at once.

The handle is released by `releaseHandle()` on DONE, FAILED and CANCELLED (so
the one-enabled-run-per-process slot is free again), and in the destructor
(`free` cancels and waits up to ~3 s). Closing the dialog while a run is in
flight calls `cancel()`; the fixed result stays readable.

### Event mapping

| Event | `phase` | `progress` | `statusText` |
|---|---|---|---|
| `EV_PROBING` | `PROBING` | -1 (indeterminate) | locating FFmpeg / testing encoders |
| `EV_PREPARING` | `PREPARING` | -1 | building the lossless reference clip |
| `EV_ENCODING` | `ENCODING` | `(done + 0.5) / total` | `Encoding <label> (<done+1> of <total>)` |
| `EV_MEASURING` | `MEASURING` | `(done + 0.5) / total` | `Measuring quality (<n> of <total>)` |
| `EV_VERIFYING` | `VERIFYING` | -1 | verifying finalists at real time |
| `EV_DONE` | `DONE` | 1.0 | recommendation ready in `<elapsed>` s |
| `EV_FAILED` | `FAILED` | -1 | sweep failed, `errorText` = message |
| `EV_CANCELLED` | `CANCELLED` | -1 | cancelled after `<elapsed>` s |

`phaseText` adds the candidate detail (`ENCODING 3/8 - NVENC H.264 p5`) and
`phaseLabel`/`phaseDone`/`phaseTotal` expose the raw fields. `elapsedMs` is the
wall clock of the run; `droppedEvents` counts progress events the bounded queue
lost (the bridge drains 16 per poll at 30 Hz, so a normal run loses none).

### Config JSON

`start()` sends the advanced values merged into the library's default `base`:

```json
{ "enabled": true, "width": 1920, "height": 1080, "fps": 60,
  "clip_secs": 2.0, "headroom": 1.2, "time_budget_secs": 75.0,
  "base": { "encoder": "libx264", "rate_control": "Quality", "bitrate_kbps": 40000,
            "quality": 20, "preset": "veryfast", "keyframe_interval_secs": 2,
            "b_frames": 2, "custom_args": "" } }
```

`base.rate_control`/`base.quality` come from the dialog; the rest of `base` is
the library default (the sweep overwrites encoder/preset per candidate). The
properties clamp to the documented ranges (320x180 minimum clip, 1–240 fps,
0.5–60 s clip, 10–300 s budget, 1–51 quality); a config the library rejects is
reported by `ferrous_autotune_last_error` and `startWithConfig()` returns false
**without** starting a handle or clearing the previous result.

### Result mapping

`result` is the parsed `ferrous.autotune/1` document (non-destructive; it is
captured from the DONE event, with `result_json` as fallback). On top of it:

- `chosen` — formatted map: `label`, `encoder`, `codec`, `vendor`,
  `rateControl`, `qualitySetting`, `width`, `height`, `resolution`, `fps`,
  `achievedFps`, `speedX`, `headroom`, `firstPacketMs`, `droppedFrames`,
  `bitrate`, `quality`, `qualityMetric`, `rationale`, `settings`;
- `rows` — one formatted row per candidate (`label`, `encoder`, `resolution`,
  `fps`, `bitrate`, `quality`, `status`, `meets`, `reason`, `chosen`);
- `warnings` — `skipped[]` entries, failed candidate reasons, `notes[]`, and
  “no candidate met the target” when `chosen` is null;
- `runtimeSecs`.

`quality` reads `VMAF 95.2 / 93.0` (or `SSIM … dB`, or `-` when neither was
measured); `bitrate` prefers `measured_bitrate_kbps` over `bitrate_kbps`.

### Apply

`applyRecommended()` is refused while a sweep is running, without a result, or
when the engine is not running (`EngineBridge::running() && ready()`). It never
blocks the GUI thread:

1. read the engine's current document with `ferrous_engine_settings_json`;
2. set `stream.encoder` and `record.encoder` (plus `record.same_as_stream =
   false`) to `chosen.settings`, and `video.output_width/height/fps` from
   `chosen` when present — the same fields the egui Setup wizard applies;
3. queue the whole document with `ferrous_engine_apply_settings_async` and
   report `applyState = applying`;
4. `EngineBridge::eventLogged` turns `settings_applied` / `settings_failed` into
   `applyState = applied/failed` + `applyText`.

The document is based on the engine's own settings, never a bare patch, so
unrelated settings are not reset to serde defaults.

### Offline evidence

`--verify` (cases 98–108) covers the bridge without a 30–95 s sweep:

- `57-setup-autotune-graphite.png` — the dialog open in Graphite, advanced
  collapsed, idle state.
- `58-setup-autotune-disabled.png` — after a real `{"enabled": false}` run: DONE
  in ~1 ms, `chosen = null`, one note, no FFmpeg, handle freed.
- `59-setup-autotune-glass.png` — a `ferrous.autotune/1` **fixture** through the
  real parser (labels end in `(fixture)`), chosen card + three-row table +
  notes, Studio Glass.
- `60-setup-autotune-broadcast.png` — the same document under Broadcast.

The run also logs the event mapping (PROBING/ENCODING 3/8/MEASURING/VERIFYING),
the composed config, the disabled result, an invalid-config rejection that keeps
the previous result, `cancel()` before start (no-op), Apply refused with the
engine reported not running, and the handle state after the dialog closes
(`handle=freed`, result kept). The verify-only helpers
(`injectPhaseForVerify`, `verifySetEngineReady`, `loadResultForVerify`) only act
with `setVerifyMode(true)`, so a normal run cannot use them. No encoder session
or temp clip is created by a verify run.

### Left for the rest of Setup

- **Benchmark** tab (Setup & Benchmark in the egui shell): the render/encode
  benchmark and the storage/network measurements, so the dialog can show
  measured numbers next to the auto-tune recommendation.
- **Audio devices and hotkey conflicts** are not checks in the pre-flight ABI
  yet; the dialog shows the five checks the service exposes (FFmpeg, encoders,
  ingest, recording folder, OBS host).
- **Wizard flow**: platform/service selection, stream key entry (masked, never
  logged), the `ui.setup_done` flag so Setup runs once on first launch, and a
  first-run redirect to the dialog.
- **Apply scope**: per-output choice (stream only / record only) and surfacing
  the chosen `rationale` during review; today Apply updates both encoders and
  the output size in one step.
- **OBS import extras**: several collections in one pass (the crate previews and
  confirms one at a time here), and applying a profile's encoder choice (the
  crate deliberately leaves the encoder as set in Ferrous Studio).
- **Diagnostics extras**: a per-field redaction viewer inside the .zip and a
  log file to include (this shell does not write one yet).

## Settings window (generated from the config schema)

`SettingsDialog.qml` is the 8-tab Settings window (720×560), generated at
runtime from `ferrous.config.schema/1`; its Hotkeys tab carries the chord
editor (Record/Clear/Add binding) and a shell-owned read-only
registration/conflict panel (see “Global hotkeys”). It is an in-window QML `Popup` in the
main window's overlay layer: no KDDW dock, no native child HWND and no schema
bump. **View → Settings…** or **Ctrl+,** opens it; **Setup & Benchmark…** sits
next to it in the same menu.

`configbridge.{h,cpp}` (`ferrous_config_ffi.dll`, loaded with `QLibrary`,
context property `configBridge`) is the only consumer of the config service:

| Piece | Role |
|---|---|
| `ConfigBridge` | schema → `tabs`/`allFields`, dotted-path `value`/`setValue`, `dirty`/`revert`/`resetDefaults`, full-document `validate`/`apply`, preset CRUD on a one-thread pool |
| `SettingsDialog.qml` | tab rail, cross-tab search, groups, advanced disclosure, footer errors + presets |
| `SettingsField.qml` | one field row; widget by schema `kind`; `visible_when`; secret masking |
| `SettingsListField.qml` | list records (destinations / hotkeys / links), loaded by URL so the two components do not form a QML type cycle |
| `SettingsDragSpin.qml` | integer/float editor with min/max/step/unit (Qt Quick `SpinBox` is integer-only) |

The schema is the source of truth: labels, help, ranges, steps, units,
defaults, enum options, keyword search text, `advanced`, `affects`, `visible_when`
and `secret` all come from the service. QML never duplicates a range or an
option list. `fields(tabId)` returns a tab's fields; `allFields` carries
`tabId`/`tabLabel`/`groupId`/`groupLabel` for the search results and the error
jump. `searchQuery`/`filteredFields` filter on path, label, help and keywords.

### Document, validation and apply (binding)

1. The base document is `EngineBridge::settingsJson()`
   (`ferrous_engine_settings_json`), read when the bridge starts (if the engine
   is ready), when Settings opens without local edits, and when the engine
   becomes ready. Without a running engine the window shows a document built
   **only** from schema defaults and marks it `defaults (engine not running)`.
2. Edits mutate a copy through `setValue(path, value)`. The value is coerced by
   the schema `kind` but is not clamped or enum-checked: `validate()` is what
   reports a bad value, so an out-of-range or non-option value is visible and
   blocks Apply with the field's own path.
3. Every edit runs `ferrous_config_validate_json` on the **whole document**
   (never a bare patch) and exposes `errors`/`warnings`; `errorAt(path)` marks
   the row and the footer chips jump to the field. `$context` is not sent: a
   missing stream key or recording folder is therefore a warning until the user
   actually starts something.
4. `apply()` is refused while the config service is unavailable, while an apply
   is in flight, while the document is not live, while the engine is not
   running, or while any error exists. On success it queues the full document
   with `ferrous_engine_apply_settings_async` and surfaces
   `settings_applied` / `settings_failed`; a successful apply snapshots the
   document as the new base. Fields with `affects: restart` only produce a
   footer warning (`restartNotice`), never a block.
5. `Revert` restores the base; `Restore defaults` overwrites every schema field
   with its schema `default` and leaves leaves outside the schema (mixer, dock
   layout, soundboard) untouched, so Apply cannot silently reset unrelated
   state.

### Presets

Presets are full settings documents stored by the config service. The bridge
uses `ferrous_config_presets_json`, `_preset_save`, `_preset_load`,
`_preset_delete`, `_preset_import` and `_preset_export`, and frees every returned
string with `ferrous_config_string_free`.

- The calls rewrite one bounded file, so they run on a one-thread `QThreadPool`
  and report back through `presetResult(operation, ok, detail)`. A failed call
  reads `ferrous_config_last_error()` immediately (success does not clear it).
- **Load only replaces the in-memory document and marks it dirty; it never
  applies.** Apply stays a separate, explicit press.
- The service stores presets **without secrets**. Loading merges the current
  document's secret values back (stream key, destination keys, PINs, remote
  password), so a preset cannot blank a live credential.
- Save as…, Load, Delete, Import… and Export… are in the footer; the native
  pickers are Qt Quick `FileDialog`s. Evidence runs point `FERROUS_CONFIG_DIR`
  at `<verify-dir>/config`, never at the user profile.

### Secrets

Fields with `secret: true` (`stream.key`, `remote.password`, destination keys,
Link PINs) render as `TextField` with `TextInput.Password` and a `KEY` chip. The
bridge never logs a value: `report()` has counts and paths only, and
`secretReport()` states `masked (set|empty)` plus a leak check that searches the
diagnostics for the value. `--verify` sets a sentinel, proves it is masked and
absent from the log, then reverts it.

### Widgets by schema kind

| `kind` | Widget |
|---|---|
| `bool` | `CheckBox` (On/Off) |
| `int` / `float` | `SettingsDragSpin` with `min`/`max`/`step`/`unit` |
| `text` / `path` | `TextField`; `path` adds **Browse…** (`FolderDialog` for folder-like paths, `FileDialog` otherwise) |
| `enum` | `ComboBox` from `options`; an `options_source` enum is an editable field because the service does not enumerate devices/encoders |
| `multiselect` | one checkable row per bit mask option |
| `color` | swatch + `ColorDialog` + hex field |
| `size` | enabled switch + two spins (min/max are `[w,h]` pairs) |
| `list` | `SettingsListField`: record cards, add/remove, per-record `SettingsField` |
| `object` | JSON text area with an **Apply JSON** button (the service validates the tagged union) |

Advanced fields are collapsed behind the tab's **Show N advanced** toggle;
`visible_when` conditions re-evaluate against the document (or the record inside
a list). Type sizes are integers: Qt 6.8.3 `qml.exe` rejects fractional
`font.pixelSize`.

### Build and packaging

The config service is a release cdylib like the other FFI crates:

```bat
cargo build --release -p ferrous-config-ffi
copy /Y target\release\ferrous_config_ffi.dll ui-qt\build\
```

CMake also copies it post-build when present; `tools/package-qt.ps1` requires,
stages and asserts `ferrous_config_ffi.dll`, and the staged smoke launch checks
that the process loaded it from the staging folder (same pattern as the other
four DLLs). The Settings window imports `QtQuick.Dialogs` (native Browse/Import/
Export pickers), so the package check also asserts
`qml\QtQuick\Dialogs\qmldir`. A build-tree run adds the compile-time
`QT_QML_IMPORT_DIR` (`<Qt prefix>/qml`) because `QmlImportsPath` resolves to the
build folder and only has a partial copy; `windeployqt --qmldir ui-qt` deploys
the real module.

### Offline evidence

`--verify` cases 109–123 cover the window:

- `61-settings-graphite.png`, `62-settings-glass.png`,
  `63-settings-broadcast.png` — the dialog open in each theme (closed and
  reopened between shots).
- `64-settings-search.png` — `bitrate` across tabs (7 matches), then a jump to
  the first hit with the query cleared and the field highlighted.
- `64b-settings-search-jump.png` — the Stream tab after the jump, with the
  matching rate-control row highlighted.
- `65-settings-secret-masked.png` — the Stream tab with a sentinel stream key
  shown as bullets; the log proves it is not in the diagnostics.
- `66-settings-preset-loaded.png` — a saved preset loaded back into the
  document (`ui.max_fps` 30 restored), dirty, Apply still un-pressed.
- `67-settings-recording-advanced.png` — the Recording tab with the advanced
  disclosure open (encoder preset, keyframe, B-frames, custom FFmpeg args).
- `68-settings-link-list.png` — the generated Ferrous Link list editor with one
  record (target/codec objects, PIN secret, add/remove).
- `94-settings-hotkeys.png` — the schema-generated Hotkeys tab with the chord
  editor (Record / Clear / Delete / Add binding) plus the shell-owned read-only
  Registration & conflicts panel: parsed bindings, source/registration state,
  conflict and OS-failure text.

The log also records: 8 tabs / 64 fields / schema id / ABI; the live document
source; a value edit making the window dirty followed by Revert restoring it;
`video.base_width=99999` rejected with the field's path and Apply refused; Apply
refused with the engine reported not running; preset save → mutate → load
round-trip with `applyState=idle`; and preset delete returning the store to
zero. A final `apply()` of the unchanged, validated document completes through
`ferrous_engine_apply_settings_async` (`settings_applied`, `applyState=applied`,
`dirty=false`), so both the refusal and the success paths are covered. The
`verifySetEngineReady`/`verifySetValue` helpers only act with
`setVerifyMode(true)`.

### What Settings still lacks (schema gaps)

- **`options_source` choices are not exposed.** `stream.encoder.encoder`,
  `stream.encoder.preset`, `audio.desktop_device`, `audio.mic_device`,
  `audio.monitor_device` and the hotkey scene/source/channel fields name a
  source (`probe.encoders`, `audio.input_devices`, `scenes`, …) but the config
  service has no call that lists the values. The window therefore shows an
  editable field with the current value instead of inventing a list; wiring
  those lists needs an FFI surface (engine probe/audio enumeration) or a
  schema-provided option query.
- **`kind: path` does not say file vs folder.** The window uses a folder picker
  for names ending in folder/dir (`record.folder`) and a file picker otherwise
  (`ffmpeg_path`); a schema `path` role would remove the heuristic.
- **`kind: object` has no sub-schema.** Link `target`/`codec` are tagged unions
  documented only in the field `help`, so they are edited as validated JSON
  rather than a structured editor.
- **Optional `enum` null meaning is not described.** For the audio device
  fields the schema says `optional` but not that null means “follow Windows”;
  the UI shows an empty editable value.
- **No per-field `depends_on` for a reset** and no unit for some counts (e.g.
  Link port 0 = automatic is in `help`). No color field exists yet in the
  schema, so the `color` branch is implemented but unexercised.
- Not in this pass: the uninstaller manifest (`ferrous_config_cleanup_json`),
  redaction preview, profile switching, and a “reload from engine” button
  separate from Revert. The preset store is a single file and is shared with
  any other window by the service.

## Remote control (obs-websocket v5)

`remotebridge.{h,cpp}` is the Qt shell's host for the obs-websocket v5 server.
The transport, the 5 s reply budget and the request semantics live in Rust:

| Library | Role |
|---|---|
| `ferrous_remote_ffi.dll` | listener, clients (max 8), bounded request table, `ferrous_remote_emit`, status |
| `ferrous_remote_dispatch_ffi.dll` | `{requestType, requestData}` → `{ok,data}` / `{ok,false,code,comment}`, the change tracker, one host callback |

Both are loaded with `QLibrary` (`PreventUnloadHint`) in the same order as the
other bridges:

1. `FERROUS_REMOTE_DLL` / `FERROUS_REMOTE_DISPATCH_DLL` (file or directory)
2. `<exe>\ferrous_remote_ffi.dll` / `<exe>\ferrous_remote_dispatch_ffi.dll`
3. `<exe>\..\..\target\release\…`, then `target\debug`, then `<cwd>\target\release`

The ABI must be `0x00010000`. A missing or incomplete DLL is **not fatal**:
`available` is false, the Remote tab lists every path it tried and the build
command, and the rest of the shell is unchanged.

### Settings → Remote control

The Settings window has a **Remote control** entry in its tab rail (it is not a
schema tab). The schema's `remote` group is rendered by this card, not as plain
rows, so there is one control surface:

- **Enable remote control server** — starts/stops the listener immediately and
  writes `remote.enabled`. A failed start leaves the toggle off and shows the
  reason.
- **Port** — 1024–65535 in the UI, default 4455. `0` means “let the OS pick a
  free port” and is used by the evidence run; it is not written back to the
  settings document. Changing it restarts a running server.
- **Password** — a `TextField` with `TextInput.Password`. It is **never
  pre-filled**: an empty field means “keep the stored password”. `Set` applies
  and clears the field; `Clear` removes it (refused while network access is on).
  The password is only ever reported as `password: set|empty`; it is never
  logged, never a QML property and never part of the status text.
- **Let other PCs on my network connect** — turning it on without a password is
  refused, the checkbox snaps back and focus moves to the password field. The
  Rust library enforces the same rule with its own message.
- **Status** — `SERVER · running · this PC:4455 · 0 clients`, answered calls,
  dropped calls, emitted events, the library state and the last error.
- **Warning** — always says that remote control with network access is
  password-protected; while network access is on it turns into the stronger
  “every PC that can reach this port can control the studio” warning.
- **Restart server** / **Stop server** — explicit lifecycle buttons.

The card is driven by the settings document (`remote.enabled`, `remote.port`,
`remote.password`, `remote.allow_network`), so Apply still carries the values in
the document and any `remote.*` change made elsewhere (a preset load, the
schema rows, the engine's applied document) restarts or stops the live server.
A budget-free 30 Hz `QTimer` (plus the Rust wake callback) polls calls, state,
status and the tracker while a handle exists; it stops as soon as the handle is
freed.

### Export coverage

| Export | Use |
|---|---|
| `ferrous_remote_abi_version` / `_version_string` / `_last_error` / `_string_free` | load check, ABI, thread-local errors |
| `ferrous_remote_start` / `_free` | one handle; `free` stops the listener, answers every pending call, joins the wake worker and releases the handle (also in `~RemoteBridge`) |
| `ferrous_remote_poll_state` / `_status_json` | state, bound port, clients, `has_password`, `last_error`, dropped calls |
| `ferrous_remote_poll_call` / `_reply` | drain up to 16 per tick; replies use the dispatcher's JSON unchanged |
| `ferrous_remote_emit` | tracker events + `CustomEvent` |
| `ferrous_remote_dispatch_json` | one request through the host callback |
| `ferrous_remote_dispatch_last_error` / `_string_free` | dispatch failures / freeing every returned string |
| `ferrous_remote_tracker_new` / `_poll` / `_reset` / `_free` | one poll per tick; reset on start/stop |

### Host operations

The callback is a static member function (`hostCallThunk`) so the dispatcher
calls straight into C++ with no glue allocation. Reads:

| Op | Source in this shell |
|---|---|
| `app_version` | `QCoreApplication::applicationVersion()` (`0.2.0`) |
| `stats` | `ferrous_engine_stats_json`: `fps`, `render_ms`, `lagged_frames` |
| `scenes` | `EngineBridge::collectionJson()` (`ferrous_engine_collection_json`) |
| `program_scene` | the collection's `current` scene name, or null |
| `studio` | constant `{enabled:false, preview:null}` — there is no studio mode |
| `audio_inputs` | `ferrous_audio_state_json` (non-destructive; `MixerBridge` keeps the only meter `snapshot`) |
| `outputs` | `ferrous_outputs_get_json` (cached 250 ms; `record`/`stream`/`replay`/`vcam`) |

Actions use the same calls as the panels:

| Op | Engine path |
|---|---|
| `set_program_scene` | `ferrous_scene_set_current` |
| `set_scene_item_enabled` | `ferrous_source_set_visible` |
| `set_input_source` | `ferrous_source_update_json(id, {"source": …})` for the first item with that name |
| `set_input_muted` / `set_input_volume` | `ferrous_audio_set_muted` / `_volume` by mixer channel id |
| `set_recording` / `set_streaming` / `set_replay_buffer` | the Controls dock's start/stop calls; `FERROUS_OK` means **accepted**, not running |
| `save_replay` | `ferrous_replay_save` |
| `broadcast_custom_event` | `ferrous_remote_emit("CustomEvent", General 1, eventData)` |

Unsupported ops are answered with a **205** and the exact reason, never a fake
success:

| Request | Reply |
|---|---|
| `GetStudioModeEnabled` | `{ok:true,data:{studioModeEnabled:false}}` — a true read |
| `SetStudioModeEnabled` | `205 "studio mode is not available in the Ferrous Qt shell (there is no preview/program scene pair yet), so set_studio_mode cannot be performed"` |
| `SetCurrentPreviewScene`, `TriggerStudioModeTransition` | `506` - the dispatcher's studio gate runs before the host callback, so these never reach the bridge |
| any other request type | the dispatcher's `204 "<type> isn't supported by Ferrous Studio"` |

The dispatcher owns 300 (missing/wrong field), 400 (invalid), 500 (output
already running), 501 (not running), 506 (studio off), 600 (not found) and 204;
this bridge only supplies data/actions and the messages above. A reply over the
dispatcher's 64 KiB host buffer is reported as an error, never truncated.

### Events

`ferrous_remote_tracker_poll` runs once per tick while the server is `RUNNING`.
Each `{eventType, eventIntent, eventData}` is forwarded through
`ferrous_remote_emit` with exactly one `EventSubscription` bit. The tracker
builds a snapshot for program scene, record, stream, replay-buffer active,
virtual-camera active and studio mode, so those changes (for example
`CurrentProgramSceneChanged`, Scenes 4) are emitted. Mute, volume and
replay-saved have **no** emit site in this bridge: `InputMuteStateChanged`,
`InputVolumeChanged` and `ReplayBufferSaved` never arrive, and a client that
needs them must poll the matching request. The first poll after `start`
establishes the baseline and emits nothing. Events are best-effort per client (a
slow client drops them), as the transport documents.

### Offline evidence (`--verify`)

Cases 194–203 run after the mixer/vertical evidence:

```text
qml: [verify] remote fixture scene: true | scenes: 1 | add scene 'Remote Verify' OK
qml: [verify] remote start (port 0): true | state: starting | port: 0 | {…}
qml: [verify] remote running: state running | requested: 0 | bound: 50732 | clients: 0 | password: empty | network: false
qml: [verify] remote dispatch GetVersion: ok: true | rpc: 1 | platform: Ferrous Studio 0.2.0 | requests: 36
qml: [verify] remote unsupported op: ok: false | code: 204 | comment: NoSuchRemoteRequest isn't supported by Ferrous Studio
qml: [verify] remote studio op: ok: false | code: 205 | comment: studio mode is not available in the Ferrous Qt shell …
qml: [verify] remote network guard: refused: true | allowNetwork: false | error: Network access needs a remote password. Set a password first, then enable network access.
qml: [verify] remote set program scene: ok: true | now: Remote Verify
qml: [verify] remote tracker: events: 1 | last: CurrentProgramSceneChanged | calls answered: 0
qml: [verify] remote settings report: {"open":true,"tab":"remote","available":true,"state":"running","enabled":true,"toggle":true,…}
qml: [verify] remote stopped: state stopped | bound: 0 | port: 50732
qml: [verify] remote rebind on the released port: true | state: starting | bound: 50732 | same port: true
qml: [verify] remote shutdown: state stopped | clients: 0 | ports released: true
qml: [verify] remote fixture removed: true
```

`dispatchForVerify()` runs `GetVersion`, an unsupported type, a studio action
and `SetCurrentProgramScene` through the **same** `ferrous_remote_dispatch_json`
+ host callback path a client uses, without a socket. The rebind on the exact
port proves `stop` released the listener; the scene-change tracker event is
emitted after the synthetic program change and is visible in the dock.

Screenshots (`ui-qt\build\verify\`):

| File | Shows |
|---|---|
| `94-remote-graphite.png` | Settings → Remote control, server running on a picked port, toggle on, status/counters, warning |
| `95-remote-glass.png` | The same in Studio Glass |
| `96-remote-broadcast.png` | The same in Broadcast |

No screenshot contains a password (the field is empty/masked, and the evidence
run uses a loopback, password-free server).

### Packaging

```powershell
cargo build --release -p ferrous-remote-ffi -p ferrous-remote-dispatch-ffi
cmake --build ui-qt\build
pwsh -File tools/package-qt.ps1
```

CMake copies both DLLs next to `ferrous_qt.exe`; `package-qt.ps1` requires,
stages and asserts them, asserts the staged process loaded both **from the
staging folder**, and asserts the Qt log names the staged paths.

### What a real obs-websocket client still needs

- **TLS.** `ferrous-remote` speaks plain `ws://` only; there is no certificate
  or `wss://` listener yet. A client configured for secure WebSocket must be
  pointed at `ws://127.0.0.1:4455` (or the LAN address) until the transport
  grows TLS.
- **Studio mode.** There is no preview/program pair, so `SetCurrentPreviewScene` and
  `TriggerStudioModeTransition` are refused with **506** by the dispatcher's studio gate (they never
  reach the host callback); only `SetStudioModeEnabled(true)` reaches the bridge and returns 205.
  `GetStudioModeEnabled` is always false.
- **Virtual-camera requests.** `GetVirtualCamStatus`/`StartVirtualCam` are not
  in the dispatcher's 36-type table; the tracker can still emit
  `VirtualcamStateChanged` when the camera is switched from the Controls dock.
- **Hotkeys, source transforms, filters, media transport, scene-item order,
  input kinds and per-source audio** are not request types in the dispatcher
  yet. Use the Qt panels (or the egui shell) for them.
- **Scene UUIDs are synthetic** (`ferrous-scene-<index>`), `outputBytes` is 0,
  timecodes are whole seconds, and `GetStats` constants are the dispatcher's
  documented compatibility values — do not present them as measurements.
- **Client cap and budget.** At most 8 clients; each waits at most 5 s for the
  shell. The UI thread answers synchronously, so a stalled engine call shows up
  as a 500 “the app did not handle the request”, not a hung client.
- **Authentication.** The Rust library implements obs-websocket v5 Identify
  authentication; the password is only needed when one is configured, and
  `allow_network` requires one. Non-loopback listeners are plain HTTP/WS on
  every IPv4 interface — firewall it accordingly.

## Global hotkeys (Windows registration)


`hotkeysbridge.{h,cpp}` makes the Qt shell own the OS side of global hotkeys.
The chord model (parsing, normalisation, validation, conflicts, matching) stays
in `ferrous-hotkeys-ffi`, a pure Rust library that never touches Win32; the
bridge is the half the crate README assigns to the shell.

| Piece | Role |
|---|---|
| `ferrous_hotkeys_validate` | one chord: errors and warnings, normalised canonical |
| `ferrous_hotkeys_conflicts_json` | duplicates, repeated actions, reserved chords, Soundboard collisions |
| `HotkeysBridge` | loads `settings.hotkeys` + `settings.soundboard.pads[].hotkey`, checks them, calls `RegisterHotKey` on the main window, handles `WM_HOTKEY`, runs the action |

### Sources and registration policy (binding)

1. `EngineBridge` exposes the live settings document (`ferrous_engine_settings_json`).
   On `ENGINE_STARTED`, and again on every `settings_applied`, the bridge reads
   `hotkeys` and the pads' `hotkey`/`mode`, and calls `validate` +
   `conflicts_json` for the whole set.
2. Every valid, conflict-free row gets one `RegisterHotKey` id on the main
   window. `MOD_NOREPEAT` is always set, and a per-id 250 ms guard drops a
   repeated `WM_HOTKEY` (a synthetic send, or a driver that ignores the flag) so
   a held key is never a stream of toggles. A repeat is counted in
   `repeatsIgnored`.
3. A duplicate chord registers its **first** row only; the later rows are
   reported as `duplicate_chord` (the crate) and stay visible in Settings. A row
   with an invalid, reserved or unsupported chord is never registered.
4. If `RegisterHotKey` fails because another application already holds the
   chord, the binding shows `UNAVAILABLE` with the Win32 error (usually
   `1409: Hot key is already registered.`), the failure is logged, and the
   remaining bindings are still registered.
5. Re-registering unregisters the previous ids first, so a removed, edited or
   disabled binding never keeps firing. Shutdown unregisters everything while
   the window still exists. The bridge keeps firing while the shell is
   minimised or in the background; that is the point of a global hotkey.

The id-to-binding map is the dispatch path: a `WM_HOTKEY` resolves to the row
that registered it, and the row's action object is executed. The crate's
`match` is for chord events (`pressed`/`released`); Win32 delivers only
`WM_HOTKEY` (press), so the bridge maps by id and never invents a release.

### Default chord (A/V soak)

`tools/soak-av.ps1` starts and stops recording with a global hotkey, whose
default is **`Ctrl+Alt+Shift+F12`** (`-Hotkey`). The Qt shell now owns that
chord: on a first run, when `settings.hotkeys` contains no
`toggle_recording` binding at all, the bridge registers

```text
Ctrl+Alt+Shift+F12  ->  toggle_recording
```

The crate normalises modifier order, so the Settings list shows the canonical
spelling **`Ctrl+Shift+Alt+F12`**; it is the same Win32 modifiers
(`MOD_CONTROL | MOD_SHIFT | MOD_ALT`) and the same physical chord the soak
sends. The built-in is **not** written back to settings. A user binding for
`toggle_recording` always wins, and if the chord is unavailable (another app
holds it, or a user binding uses it) it is reported instead of replacing
anything.

Evidence runs can disable the built-in with `setDefaultsEnabled(false)`, which
is how the "zero registrations for empty `settings.hotkeys`" case is proved.

### Actions executed

| Action | Path |
|---|---|
| `toggle_recording`, `toggle_streaming`, `toggle_replay_buffer` | `ControlsBridge`: start when stopped/failed, stop when starting/running, a new request while stopping is reported |
| `save_replay` | `ControlsBridge::saveReplay()` (needs the buffer running) |
| `switch_scene` | collection JSON → scene name lookup → `ferrous_scene_set_current`; the already-current scene is a no-op success |
| `toggle_source_visibility` | collection JSON → scene/source lookup → `ferrous_source_set_visible` |
| `play_sound` | forwarded to QML (`soundboardPadRequested`) → `SoundboardPanel.triggerPad(padId)`; a momentary pad is released immediately (one-shot, no key-up) |
| `stop_all_sounds` | forwarded to QML (`stopAllSoundsRequested`) → `SoundboardPanel.stopAll()` |
| `toggle_mute`, `transition` | **not executed**: the shell has no mixer mute-by-name path and the FFI has no transition export; the log/last-trigger line says so instead of pretending |

There is no `HotkeyAction` variant for the virtual camera, so "toggle vcam"
cannot be bound through this model yet (the crate owns the action enum).

### Failure modes at a glance

- FFI missing/incomplete/ABI mismatch: `available` is false, the log names the
  DLL and the cargo command, and no hotkey is registered.
- Malformed settings document: rejected with `ferrous_hotkeys_last_error`;
  previous registrations are kept.
- Conflict: reported as data (`conflictsJson`), first chord wins.
- Chord another app holds: per-row `registrationError`, other rows unaffected.
- Engine action refused (not running, replay not started, scene missing): the
  trigger line reads `not run` with the reason; nothing is swallowed.

### Settings window: the chord editor + registration panel

The Hotkeys tab renders `settings.hotkeys` with `HotkeyListField.qml`
(`SettingsField` picks it for the `hotkeys` list; every other list keeps the
generic record cards). Each row has:

- **Record** — starts a capture in `HotkeysBridge`. The bridge installs an
  application event filter for the duration, so the next key press anywhere in
  the window is the chord:
  - modifier-only presses (`Ctrl`, `Shift`, `Alt`, `Meta`, `AltGr`) are ignored
    and capture keeps waiting;
  - `Escape` cancels; a mouse press or window deactivation also cancels;
  - the Qt key plus `Qt::KeypadModifier` are mapped to the crate's key name
    (`Key_F1..F24`, `A..Z`, `0..9`, numpad, navigation, media/volume, browser,
    punctuation including the shifted spellings such as `Key_Colon` →
    `Semicolon`), then `ferrous_hotkeys_format` produces the canonical text;
  - `ferrous_hotkeys_validate` must accept it (reserved chords, unsupported
    keys and malformed text are refused), and `ferrous_hotkeys_conflicts_json`
    runs over the *candidate* array (the current document with the row's keys
    replaced), so a chord another row or a pad already holds is refused with
    the crate's message before anything is stored;
  - a rejection stays inline on the row and capture keeps listening; a
    modifier-only key or an invalid chord never reaches the document.
- **Clear** — unbinds the row by removing it (Apply then unregisters it). The
  config schema requires a chord on every hotkey row (`keys_required`), so
  "clear" removes the row: the document stays valid and Apply is never blocked
  by an empty keys field.
- **Delete** — the same row removal with the generic wording.
- **+ Add binding** — a popup whose action list comes from
  `ferrous_hotkeys_actions_json` (`listed_in_settings` plus the Soundboard
  `play_sound` row). The popup renders the parameter pickers the catalog
  declares (`scene`, `source`, `mixer_channel`, `soundboard_pad`) and has its
  own Record button, so a new row is only appended with a canonical chord.

The action/scene/source/channel fields still render through `SettingsField`, so
enum options and visibility stay schema-driven. Every change writes the whole
array through `configBridge.setValue`; **Apply** is the only path to the engine,
and the next `settings_applied` re-registers the set (old ids first). The
**Registration & conflicts** panel below is read-only and shows the parsed,
validated, conflict-checked and registered result, including pad hotkeys and
the built-in default.

### Verify evidence

```text
hotkeys: available | path: ...\ferrous_hotkeys_ffi.dll | ABI: 0x00010000 | default: Ctrl+Alt+Shift+F12
[hotkeys] registered id= 1 | Ctrl+Shift+Alt+F12 -> toggle_recording (built-in default)
qml: [verify] hotkeys empty: 0 registrations | bindings: 0 | conflicts: 0 | invalid: 0
qml: [verify] hotkeys default: 1 registration(s) | chord: Ctrl+Alt+Shift+F12
qml: [verify] hotkeys capture modifier-only: ignore | capturing: true
qml: [verify] hotkeys capture escape: cancel | capturing: false
qml: [verify] hotkeys capture chord: accept | Ctrl+Shift+Alt+F8 | capturing: false
qml: [verify] hotkeys capture stored: Ctrl+Shift+Alt+F8 | action kept: toggle_replay_buffer
qml: [verify] hotkeys capture duplicate: reject | Ctrl+Shift+Alt+F9 is bound more than once. Only the first binding will work. | capturing: true
qml: [verify] hotkeys capture numpad: accept | Ctrl+Numpad5
qml: [verify] hotkeys capture media: accept | MediaPlayPause
qml: [verify] hotkeys capture f24: accept | Ctrl+F24
[hotkeys] (verify) reserved Ctrl+Shift+Alt+F11 for another application
[hotkeys] registered id= 3 | Ctrl+Shift+Alt+F9 -> switch_scene
[hotkeys] registered id= 4 | Ctrl+Shift+Alt+F10 -> toggle_replay_buffer
[hotkeys] RegisterHotKey failed for Ctrl+Shift+Alt+F11 (error 1409: Hot key is already registered.)
qml: [verify] hotkeys document: 4 bindings | 2 registered | 1 conflict(s) | 0 invalid
qml: [verify] hotkeys rows: Ctrl+Shift+Alt+F9 error id=3 ; Ctrl+Shift+Alt+F9 error ;
                            Ctrl+Shift+Alt+F10 ok id=4 ; Ctrl+Shift+Alt+F11 unavailable
[hotkeys] ignored repeated WM_HOTKEY id= 3 after 2 ms
qml: [verify] hotkeys dispatch result: Main -> Hotkey Verify | match: true | repeats ignored: 1
qml: [verify] hotkeys reload: 1 registered | scene switch id 3 still registered: false
qml: [verify] hotkeys empty after reload: 0 registrations
qml: [verify] hotkeys apply row: Ctrl+Shift+Alt+F8 | set: true | errors: 0 | canApply: true
qml: [verify] hotkeys apply queued: true | state: applying
qml: [verify] hotkeys apply persisted: applied | dirty: false | registered: 1 | chord: Ctrl+Shift+Alt+F8 | id: 7
qml: [verify] hotkeys clear row: [] | set: true | errors: 0
qml: [verify] hotkeys clear applied: applied | registered: 0 | old id 7 still registered: false
qml: [verify] hotkeys restore: [] | set: true
qml: [verify] hotkeys restore applied: applied | dirty: false
qml: [verify] hotkeys release: true
qml: [verify] hotkeys reload from engine: true | 1 registered
qml: [verify] hotkeys settings: true | tab: hotkeys | rows: 1 | registered: 1
```

The `94-settings-hotkeys.png` screenshot is captured after the restore, with the
registration panel showing the built-in binding (`registered: 1`) and the chord
editor above it. Both `--verify` and `--verify-restore` exit 0 with zero QML
warnings.

`94-settings-hotkeys.png` shows the chord editor (Record / Clear / Delete /
Add binding) and the registration panel in the Settings window.
`--verify-restore` exercises the same first-run default because the reloaded
engine document still has no recording binding.

### What remains for hotkeys

- **Per-release actions (Soundboard Hold pads).** `RegisterHotKey` has no
  key-up. A Hold pad pressed by a global hotkey is a one-shot today; true
  press/release needs a low-level keyboard hook (or `GetAsyncKeyState` polling
  for the registered chord), which is deliberately not in this pass.
- **Actions without a shell path.** `toggle_mute` needs a mixer channel
  lookup/mute invokable; `transition` needs an engine transition export. The
  bridge reports both as `not run` instead of ignoring them.
- **Virtual camera.** `HotkeyAction` has no vcam variant; adding one is a crate
  change (out of scope for `ui-qt/**`).
- **Packaging.** CMake stages `ferrous_hotkeys_ffi.dll` next to the exe, and
  `tools/package-qt.ps1` requires, stages, load-asserts and log-checks it like the
  other FFI DLLs (`tools/check-payload-parity.ps1` keeps the four lists in sync).
- **Pad model source.** The bridge registers `settings.soundboard.pads[].hotkey`
  (the engine/egui model), while the Qt Soundboard dock still persists its own
  local `soundboard-pads.json`. A pad hotkey reaches the dock only when the pad
  ids match; the follow-up that makes the dock read `SoundboardSettings` closes
  that gap.
- **`ferrous_hotkeys_match`** is not used for dispatch (the id map is exact and
  carries the action); it is resolved for a future in-app `QShortcut` path.

## Import from OBS (wizard)

`ObsImportDialog.qml` is the wizard and `obsimportbridge.{h,cpp}` is the C++ side
(context property `obsImportBridge`, DLL `ferrous_obsimport_ffi.dll`). **View →
Import from OBS…** opens it. It is a QML `Popup` in the overlay layer, like Setup
and Settings: not a KDDW dock, no schema bump, no native child HWND.

### Flow (binding)

1. **Detect.** `openDialog()` calls `ferrous_obs_detect_json` on the bridge's
   worker. The dialog lists `install.scenes` (collections) and `install.profiles`
   (profiles). When OBS is not installed it says so and offers **Scan folder…**
   (`ferrous_obs_scan_json`, for portable installs) and **Browse file…**
   (`FileDialog`, one scene collection `.json`). Nothing is written to the OBS
   folders.
2. **Pick.** Clicking a collection imports it **as a preview** on the worker
   (`ferrous_obs_import_file`). A browsed file also becomes the selected list
   entry, so the list always matches the report on screen.
3. **Review.** The right pane shows the collection name, the count chips
   (`scenes`, `items`, `mapped`, `unsupported`, `skipped`, `warnings`), the
   per-source mapping table (`OBS name`, `OBS kind`, Ferrous kind or
   `unsupported`), the skipped list behind **Show skipped**, and every warning.
   Unsupported rows carry the importer's `reason`; `bridged: true` is labelled
   "runs in OBS" (the item is kept as an `obs_plugin` source and needs OBS Studio
   and the plugin installed), `bridged: false` means the item is **not** in the
   collection.
4. **Confirm.** **Import collection** is disabled until a preview exists and is
   the **only** call that changes the live workspace:
   `obsImportBridge.confirmImport()` → `EngineBridge::setCollectionJson()` →
   `ferrous_engine_set_collection`. The engine's collection model is re-read
   immediately, so Scenes/Sources refresh. A busy/again answer is retried on a
   150 ms single-shot timer (40 attempts) rather than reported as a failure.
5. **Profile (separate).** The profile picker and **Apply profile (separate)**
   button are a distinct choice, labelled as such. It calls
   `ferrous_obs_apply_profile_onto` with the engine's current settings document,
   then queues the returned document through
   `ferrous_engine_apply_settings_async`. It shows the `applied` lines and
   `warnings`, and points to Settings → Stream for the key. The profile reader
   never reads OBS's stream key; the only key in the result is the one already
   in the engine document, and it is never logged.

### Threading and errors

Detection, import and profile merge are file I/O plus JSON, so they run on a
dedicated one-thread `QThreadPool`; results are posted back with a queued invoke
on the bridge (discarded if the bridge is gone). The destructor clears the queue
and waits for the worker before the library is released. The bridge reports
`busy` while a task runs, so the dialog disables the controls instead of
queueing two imports.

`ferrous_obsimport_last_error()` is read on the worker that made the failing
call and shown as `reportError`; a bad file never leaves a partial preview. The
`ferrous.obsimport/1` document is kept in memory until Confirm, so **the live
collection is unchanged by detection and preview** (the `--verify` run asserts
the scene count is identical before and after the preview).

### Offline evidence

`--verify` cases 142–148:

- `76-obs-import-graphite.png` — fixture collection previewed: 1 scene, 4 items,
  2 mapped, 2 unsupported (`spectralizer`, `slideshow`) with reasons, 2 warnings;
  the live engine still has its original 3 scenes.
- `77-obs-import-glass.png`, `78-obs-import-broadcast.png` — the same dialog
  closed and reopened in Studio Glass and Broadcast.
- After `confirmImport()`: the log shows `set_collection (import) -> OK`,
  `scenes before: 3 after: 1`, and the active scene re-read from the engine.

The fixture is written into `<verify-dir>` by the bridge (verify mode only); the
normal wizard never creates a file.

## Pre-flight checks

`PreflightDialog.qml` + `preflightbridge.{h,cpp}` (`ferrous_preflight_ffi.dll`,
context property `preflightBridge`). **View → Pre-flight checks…** opens it.
Opening starts one run; **Re-run** is the explicit restart.

### Rows and verdict

One 15 Hz `QTimer` polls `ferrous_preflight_poll_event` (8 events per tick). The
Rust worker runs the checks in parallel; CHECK events update five fixed rows in
completion order, and DONE fetches `ferrous_preflight_result_json` once and
renders it:

| Row | What it reports |
|---|---|
| `ffmpeg` | located FFmpeg (setting, exe dir, `ffmpeg/bin`, PATH), version, first stderr line |
| `encoders` | `libx264`, `aac`, NVENC list; warns when only CPU encoding will work |
| `ingest` | scheme/host/port only, TCP connect (SRT resolves the name only) |
| `disk` | folder exists/created/writable, free space, estimated hours at the bitrate |
| `obs_host` | whether `ferrous-obs-host` is next to the exe (optional) |

Each row shows a status dot/word (`PENDING`, `OK`, `WARN`, `FAIL`), its
one-line `detail` and the `fix` text. The header carries the overall verdict
(`READY`, `READY WITH WARNINGS`, `BLOCKED`), the summary counts and elapsed time.
The footer states the config that was sent. The server is reduced to
`scheme://host:port` by the bridge before it is displayed, so a key in the URL
can never appear in the dialog or a log line.

The config is built from the current Settings document (ConfigBridge's document,
or the engine's own `settings_json` when the config service is unavailable):
`ffmpeg_path`, `record.folder` → `record_folder`, `stream.server`,
`video.output_*`/`fps` (falling back to the base canvas) and
`stream.encoder.bitrate_kbps` → `encoder.bitrate_kbps`. The service validates
every field itself; an empty document is rejected with the library's own error.

### Fix actions (safe only)

`applyFix(row)` never writes anything: `open_settings` opens Settings on the
named tab, `browse_file` opens **Advanced** and focuses `ffmpeg_path`. Rows the
service gives no action for use an explicit destination (Stream → server,
Recording → folder, Advanced → FFmpeg). `openFolderForRow(row)` opens the
recording folder with `QDesktopServices`. The dialog closes itself before
Settings opens, so two modal popups are never stacked. **No** fix installs
FFmpeg, changes the network, frees disk space or starts the OBS host; those rows
only say what is wrong.

The handle is freed on DONE/FAILED/CANCELLED and in the destructor/`stop()`; a
run in flight when the dialog closes is cancelled (bounded ~3 s).

### Offline evidence

`--verify` cases 149–154:

- An empty config is rejected (`startWithConfig("")` returns false, state stays
  idle, no handle).
- A config with a non-existent `ffmpeg_path` runs all checks and reports
  `ffmpeg = warn` with the configured path named in the detail (FFmpeg is found
  elsewhere on this PC), `encoders = ok`, `disk = warn` (no folder),
  `obs_host = warn`; verdict `READY WITH WARNINGS`.
- `79-preflight-graphite.png`, `80-preflight-glass.png`,
  `81-preflight-broadcast.png` — open/close/open in each theme with the result.
- The log proves the safe fix: `applyFix(0)` opens Settings on `advanced` with
  `ffmpeg_path` highlighted, then closes it.

## Start gate: FFmpeg before Record

A missing FFmpeg used to be discovered only when the user pressed Record: the
card went `STARTING` -> `FAILED` with `couldn't launch FFmpeg (ffmpeg.exe): The
system cannot find the file specified. (os error 2)`. The shell now runs the
FFmpeg check at launch, shows a non-blocking banner while it fails, and refuses
the start instead of queueing an output that cannot open.

### State model

`PreflightBridge` owns a second, independent run of the Pre-flight library that
only lists `ffmpeg` + `encoders` (the config's `checks` array). It uses its own
handle and its own 66 ms poll timer, so the dialog's five-check run and the gate
never share rows or an event queue. `ControlsBridge` (context property
`controlsBridge`) mirrors the cached result for QML:

| Property | Meaning |
|---|---|
| `mediaChecked` | A run completed and produced a verdict. False when the library is missing: the gate then stays open. |
| `mediaChecking` | A run is in flight. The previous verdict stays in force, so an apply cannot briefly open the gate. |
| `mediaReady` | True unless the cached verdict is blocking. A WARN is ready (no NVENC still records on libx264). |
| `mediaProblem` | The exact actionable text: the check's own `detail`, or "The FFmpeg path in Settings (…) does not exist…". Empty when ready. |
| `mediaDetail` | The passing detail (FFmpeg version/path plus the encoder note). |
| `mediaFfmpegPath` / `mediaResolvedPath` | The configured path the run used (`(auto)` when empty) and the binary the checker actually ran. |
| `mediaCheckId` / `mediaRuns` | Monotone counters: one per completed verdict / one per started run. |
| `mediaBannerVisible` | `mediaChecked && !mediaReady` for a check id the user has not dismissed. |

The check runs on the library's worker (a Rust thread); the GUI thread only
starts it and polls its bounded event queue. No external process runs on the GUI
thread and nothing waits for FFmpeg.

### When it runs

- once after the engine is ready (`ControlsBridge` requests it from the ready
  transition or from `setPreflight()`), never blocking the first frame;
- when `settings_applied` arrives and the live `ffmpeg_path` differs from the
  path the last check used (300 ms later, so the engine's document has settled);
- whenever Pre-flight is opened (`PreflightDialog.openDialog()` calls
  `recheckMedia()`), so a fixed path clears the state without a relaunch;
- on demand (`controlsBridge.recheckMedia()`, and the verify cases).

The config is built from the **live** engine document (`settings_json`), with
the Settings draft only as a fallback, so the answer is "what will Record run".
`checks: ["ffmpeg","encoders"]` keeps the startup check to two commands; ingest,
disk and the OBS host stay in the dialog.

### Where Start is refused

`ControlsBridge::startRecord()`, `startStream()`,
`startStreamWithCredentials()` and `startReplay()` call `refuseStart()`
immediately after the output-FFI availability check (stream JSON is still
validated first). With a blocking verdict it:

- returns false before any `ferrous_*_start` call, so **no output is queued**;
- never calls `beginPending()`, so the card and toolbar stay `IDLE` /
  `● Record` and never show `STARTING`;
- sets `lastError` to `<op>_start: <mediaProblem>` (the status bar and the
  Controls footer show it) and emits `startRefused(operation, problem)`, which
  `Main.qml` turns into the existing toast with the same text.

The gate is on the cached verdict, not on NVENC: `encoders = warn` (no
`h264_nvenc`, or no HEVC/AV1 NVENC) is ready. Only `ffmpeg = fail`,
`encoders = fail` (no libx264/AAC) or a configured path that does not exist
block. The third rule is deliberately stricter than `locate`, which falls back
to the exe directory and PATH: the user pointed Settings at a file that is not
there, so Start says so instead of silently ignoring the setting. A bare name
(`ffmpeg`) is a PATH lookup and is not treated as a missing path.

### Banner

A 42 px strip between the toolbar and the docking area (`mediaBanner` in
`Main.qml`): warning dot, `FFMPEG`, the full `mediaProblem` (elided; the tooltip
holds all of it plus the passing detail), **Pre-flight**, **Fix** and
**Dismiss**. It is not a Popup, not a dock and not a native window; the docking
area simply loses 42 px, which keeps the WebView2/VST3 airspace rules
unchanged. **Fix** reuses the Pre-flight fix path (`applyMediaFix()` emits
`openSettingsRequested("advanced")` + `focusSettingRequested("ffmpeg_path")`,
the same action as the `ffmpeg` row). **Dismiss** hides it for one check id; the
next completed check (still bad) has a new id, so the banner returns. It hides
by itself as soon as a check is ready.

### Offline evidence

`--verify` cases 241–250 (after the migration cases), all through the same
Settings document and `apply()` the dialog uses:

- set `ffmpeg_path` to `<verify-dir>/no-such-ffmpeg.exe` and `record.folder` to
  `<verify-dir>/recordings`; apply; wait for `settings_applied`, the re-check
  and `mediaCheckId` to advance. The log shows `mediaReady=false`, the banner
  visible, the problem text, `startRecord()` false, `record.state=stopped`,
  `record.pending=false`, and the unchanged outputs snapshot
  (`media gate block ok: true`).
- `113-media-gate-graphite.png`, `114-media-gate-glass.png`,
  `115-media-gate-broadcast.png` — the banner in the three themes.
- the banner's **Fix** runs `applyMediaFix()`: the log shows Settings open on
  `advanced` with `ffmpeg_path` highlighted (the same action as the row).
- dismiss -> hidden; `recheckMedia()` with the path still bad -> the new check
  id brings the banner back (`media gate banner returned: true`).
- restore `ffmpeg_path` to `""` (autodetect) and apply; wait; the log shows
  `mediaReady=true`, the banner hidden (`media gate cleared ok: true`),
  `startRecord()` accepted, then a queued stop and the settled output state
  (`media gate output settled: stopped | pending: false`).
  `116-media-gate-cleared-graphite.png`.
- `--verify-restore` logs the gate in the fresh process from the saved settings
  (`media gate: … banner=hidden`).

The run does not depend on this machine's PATH: the missing path is absolute,
and the restore step resolves `ui-qt\build\ffmpeg.exe` beside the dev exe (the
same place `package-qt.ps1` stages the bundled binary). `ui-qt/CMakeLists.txt`
does not copy the bundle for a dev build yet; the evidence run staged it by
copying `dist\ffmpeg.exe` beside the exe. The strategy's §6 item 3 (post-build
copy) is still a packaging task.

A real missing-FFmpeg launch: with no `ffmpeg.exe` beside the exe, none in
`ffmpeg\bin`, and no `ffmpeg` on PATH, the startup check reports `ffmpeg = fail`
("FFmpeg was not found: not in Settings, next to Ferrous Studio, or on PATH."),
the banner shows that text, and Record/Stream/Replay refuse with
`record_start: FFmpeg was not found: …` instead of `STARTING` and the engine's
`couldn't launch FFmpeg (ffmpeg.exe): The system cannot find the file specified.
(os error 2)`. The evidence run simulates it with a deliberately missing
configured path; the bundled binary was not renamed.

## Save diagnostics (support bundle)

`DiagnosticsDialog.qml` + `diagnosticsbridge.{h,cpp}`
(`ferrous_diagnostics_ffi.dll`, context property `diagnosticsBridge`).
**View → Save diagnostics…** opens it. It is local only: the crate has no
network code and the shell never uploads, mails or attaches the file.

### Consent flow (binding)

1. **Preview.** Opening calls `ferrous_diag_preview_json` through the bridge. The
   dialog shows every member (`manifest.json`, `README.txt`,
   `settings.redacted.json`, `state.redacted.json`, `env.json`,
   `logs/<name>.tail.txt`), its uncompressed size and kind, the destination
   path, the redacted field names and every warning. A preview writes nothing
   and creates no folder.
2. **Save.** **Save bundle** is enabled only with a preview. The bridge rebuilds
   the config and refuses if it differs from the previewed one (the notes are
   part of the config; editing them marks the preview stale and asks for a
   refresh). Then it calls `ferrous_diag_write_bundle` with the SAME document.
   `E_EXISTS` (one-second file-name resolution) retries once after 1.1 s.
3. **Reveal.** The returned absolute path is shown and **Show in folder** runs
   `explorer.exe /select,<path>`. Nothing else happens.

The config is `output_dir` (Documents/Ferrous Studio/Diagnostics normally,
`<verify-dir>/diagnostics` in evidence runs), the live Settings document (as
`settings_json`, never a log line), `gpu`, `engine_running`, an `app_state`
block (`engine_state`, scene count, last error), the version map, the notes and
**`log_path`**.

`log_path` is `EngineBridge::logPath()` → `ferrous_engine_log_path`: the engine
installs its own rotating file logger on the first start (the Qt shell has
none), so this is the real
`%LOCALAPPDATA%\Ferrous\logs\ferrous-studio.log` (or
`FERROUS_LOG_DIR\ferrous-studio.log`). Evidence runs set `FERROUS_LOG_DIR` to
`<verify-dir>\logs` before the engine is created. The crate writes the last
`max_log_bytes` as `logs/<name>.tail.txt`; a missing file is a warning, never a
failed write. `--verify` asserts the bundle lists that member and that its first
engine line matches the engine's `<UTC> LEVEL target: message` format (Qt's own
`qInfo` never writes to that file).

### Redaction

The settings and app state go through the config service's own redaction: any
field named `key`, `pin`, `password`, `token`, `secret` or `passphrase` becomes
`<redacted>`, a `server` URL loses credentials and query, free text is scanned
for the known secret values, and the crate refuses to write (`E_UNSAFE`) if a
known secret is still in a member. The dialog lists the redacted field names
only, never values. The privacy banner tells the person to open the .zip before
sharing because paths and log lines can contain their Windows user name.

### Offline evidence

`--verify` cases 155–159 use a settings fixture with the known fake key
`FIXTURE-KEY-verify-8b1c0f4e-not-a-secret`:

- `82-diagnostics-graphite.png`, `83-diagnostics-glass.png`,
  `84-diagnostics-broadcast.png` — the consent preview in each theme; 6 files
  (including `logs/ferrous-studio.log.tail.txt`), `settings.stream.key` listed
  as hidden, the privacy warning.
- The bundle is written after a fresh preview of the same config. The log prints
  `members=6 | preview=6 | match=yes | missing=- | extra=- | … |
  log_members=1 | log_engine_lines=1 |
  log_member=logs/ferrous-studio.log.tail.txt | log_first_line=2026-…
  INFO ferrous_engine::logging: engine: log file …`; `verifyBundleScan()`
  lists the archive with `tar -tf`, compares it with the previewed member list,
  extracts every member with `tar -xf` and scans the decompressed bytes (plus
  the preview JSON) for the fixture key. The key is in none of them.

## Engine DLL lookup order

`EngineBridge` checks, in order:

1. **`FERROUS_FFI_DLL`** (or the `FERRROUS_FFI_DLL` spelling from the task
   brief): a full DLL path or a directory; a directory gets
   `\ferrous_ffi.dll` appended;
2. `<directory of ferrous_qt.exe>\ferrous_ffi.dll`;
3. `<exe dir>\..\..\target\release\ferrous_ffi.dll` (Cargo output when running
   from `ui-qt/build`).

It loads at most the first existing candidate. The DLL must export
`ferrous_abi_version`; a value other than `0x00010000` is refused. A missing or
incomplete DLL is never fatal. Toolbar and status bar report one of:

| Status | Meaning |
|---|---|
| `engine: not built` | No DLL found. The shell is fully usable. |
| `engine: ABI missing` | A DLL loaded but `ferrous_abi_version` is absent. |
| `engine: ABI invalid` | `ferrous_abi_version()` returned 0. |
| `engine: ABI mismatch` | The DLL ABI is not this shell's `0x00010000`. |
| `engine: ABI incomplete` | ABI matches but a required entry point is missing. |
| `engine: create failed` | `ferrous_engine_create()` / `start_async()` returned null. |
| `engine: starting…` | Async start is in flight; waiting for `FERROUS_EV_ENGINE_STARTED`. |
| `engine: applying…` | Async settings apply is queued/in flight; waiting for `FERROUS_EV_SETTINGS_APPLIED`. |
| `engine: start failed` | The completion event reported a failed async start. |
| `engine: GPU · v1.1.6 · N scene(s)` | The engine is live; renderer family, version and scene count. |

`ready` is only set by the `FERROUS_EV_ENGINE_STARTED` completion event (or by
the synchronous fallback after `ferrous_engine_create`). `state` is one of
`absent`, `loaded`, `starting`, `running`, `applying`, `busy` or `failed`.

The full tooltip/status bar adds the engine version, ABI, full renderer string,
lifecycle state, scene count, settings/collection apply results, event counts,
last event, last error and DLL path.

## Engine lifecycle in this slice

On startup `EngineBridge::probe()`:

1. resolves `ferrous_abi_version`, `ferrous_version_string`,
   `ferrous_engine_create`/`_destroy`, `_apply_settings`,
   `_apply_settings_async`, `_settings_json`, `_set_collection`,
   `_collection_json`, `_scene_count`, `_status_json`, `_last_error`,
   `_renderer`, `_poll_event`, `ferrous_string_free`, `ferrous_last_error`.
   `start_async`, `apply_settings_async` and `poll_event` are optional; a
   pre-async DLL falls back to the blocking `create`/`apply_settings` path;
2. checks the ABI against `FERROUS_ABI_VERSION` (`0x00010000`);
3. calls `ferrous_engine_start_async()`, which returns immediately. The status
   chip reads `engine: starting…`, `ready` stays false, and no engine-dependent
   call is made until the completion event arrives;
4. polls `ferrous_engine_poll_event()` every 20 ms (50 Hz) on the GUI thread,
   up to 64 events per tick. `FERROUS_EV_ENGINE_STARTED` sets `ready`/`running`
   and logs the startup timeline; `..._ENGINE_START_FAILED` records the payload
   as `lastError` and leaves the shell usable;
5. on `ENGINE_STARTED`, reads `ferrous_engine_settings_json()`, writes that
   document to `%TEMP%\ferrous-qt-shell-settings.json`, and queues the same
   complete JSON with `ferrous_engine_apply_settings_async()`. The status chip
   reads `engine: applying…` until `FERROUS_EV_SETTINGS_APPLIED` or
   `..._SETTINGS_FAILED`. It never reads or writes the user's live profile;
6. after the settings completion, reads `ferrous_engine_collection_json()` and
   re-applies it through `ferrous_engine_set_collection()` as an idempotent
   smoke test. `FERROUS_E_BUSY`/`FERROUS_E_AGAIN` schedule a short retry instead
   of failing the UI;
7. polls `status_json` at 1 Hz for renderer/fps/scene count and the `state` /
   `ready` fields. Polling is non-blocking: `state:"busy"` is reported rather
   than waiting, and the state machine never flips `ready` before the start
   event;
8. on shutdown (or Re-scan) stops both timers first, then calls
   `ferrous_engine_destroy()` before the `QLibrary` is released. `destroy`
   joins an in-flight async start/apply, so Re-scan and close are safe during
   `starting`/`applying`; the join is synchronous and is logged with its
   elapsed time.

### Events

Each polled `FerrousEvent` is copied into the bounded in-memory log (last 100
lines). Info events are emitted as `qInfo` + a toast; errors, failed starts and
failed settings are `qWarning` and keep the toast red. The status bar shows the
current `state`, total event count, dropped count and the last event, e.g.:

```text
engine: GPU · v1.1.6 · 1 scene · state: running · ready · events: 2
event: settings_applied · settings applied
```

Handled event codes: `INFO`, `ERROR`, `ENGINE_STARTED`, `ENGINE_START_FAILED`,
`SETTINGS_APPLIED`, `SETTINGS_FAILED`, `EVENTS_DROPPED`, plus the reserved
`OUTPUT_*`, `SOURCE_ERROR`, `PREVIEW_READY` and `DEVICE_LOST` kinds (the latter
records `lastError`). `EVENTS_DROPPED` parses the payload's `dropped` count,
adds it to the status-bar counter and logs one coalesced warning. Other error
codes handled gracefully: `FERROUS_E_BUSY` (-3) and `FERROUS_E_AGAIN` (-8)
retry settings/collection work; `FERROUS_E_NOT_RUNNING` (-2) is shown as a
sticky start failure; `FERROUS_E_INVALID` (-1) rejects malformed settings JSON
before it is queued.

`ferrous_engine_last_error()` is polled every second. It is sticky by design,
so a cleared error does not disappear from the engine; the UI simply shows the
current message (empty in the normal run).

## Scenes, Sources and Properties (engine-backed)

`EngineBridge` keeps a structured copy of the engine's authoritative
`SceneCollection`. `refreshCollection()` calls
`ferrous_engine_collection_json()`, parses `scenes[].name/items` and
`current`, and publishes:

- `scenes`: `{id, index, name, active, sourceCount}`. Scenes have no stable id
  in the model, so `id` is the list position;
- `sources`: the **active scene's** items in engine order with
  `{id, index, scene, name, kind, kindLabel, visible, locked, x, y, scaleX,
  scaleY, opacity}`;
- `activeScene`, `activeSceneName`, `collectionJson` and `collectionStatus`.

The list is refreshed on `ENGINE_STARTED`, every event handled while the engine
is ready (except overflow notices), after every successful mutation, and when a
busy/again read is retried. Mutations that return `FERROUS_E_BUSY` or
`FERROUS_E_AGAIN` are queued in submission order and retried on a 120 ms timer
(up to 40 attempts) instead of failing the panel. The shell invents no ids: source ids
are the model's stable `u64` `SceneItem::id` values; scene ids in the QML model
are their current list positions because the collection has no stable scene id.

| UI action | FFI call |
|---|---|
| Scene selection / go live | `ferrous_scene_set_current(handle, index)` |
| Add scene | `ferrous_scene_add(handle, name, &index)` |
| Remove scene | `ferrous_scene_remove(handle, index)` |
| Rename scene (dialog, `✎`, F2) | `ferrous_scene_rename(handle, index, name)` |
| Drag-reorder scenes | `ferrous_scene_move(handle, from, to)` |
| Add source (menu: Color, Test Pattern, Display Capture, Application Audio) | `ferrous_source_add_json(handle, scene, item_json, &id)` |
| Rename source (dialog, `✎`, F2) | `ferrous_source_update_json(handle, id, {"name":…})` |
| Remove source | `ferrous_source_remove(handle, id)` |
| Eye toggle | `ferrous_source_set_visible(handle, id, visible)` |
| Drag-reorder sources | `ferrous_source_move(handle, id, scene, index)` |
| Property sliders / DragHandlers | `ferrous_source_update_json(handle, id, {"transform":{…}})` |
| Source size/error readout | `ferrous_source_info(handle, id, &w, &h, &error)` |
| Whole collection read / save | `ferrous_engine_collection_json`, then `QSaveFile` in the shell (`ferrous_scene_save` is unsupported) |

Panel behaviour:

- **ScenesPanel** lists the real collection, marks the active scene `LIVE`, and
  selects/goes live on click. `+` / `−` / `✎` and the bottom **Add Scene** button
  are wired to the calls above. Double click (or F2) opens a modal rename
  `Dialog`; Delete removes the selected scene (the last scene is protected).
  The row grip is a `DragHandler`; releasing it over another row computes the
  destination and calls `ferrous_scene_move`.
- **SourcesPanel** shows the active scene only, with eye toggles, kind badges,
  lock markers and a selection highlight. The **+ Add Source** menu offers
  Color, Test Pattern, Display Capture and Application Audio; each builds the
  minimal `item_json` and calls `ferrous_source_add_json` on the active scene.
  Rename/remove work like Scenes; the grip reorders within the active scene.
- **PropertiesPanel** reads the selected source from `sources` (name, kind,
  visibility, id) and shows `ferrous_source_info`'s native size or last error.
  X, Y, Scale and Opacity use `TransformRow`: a slider plus a value chip that is
  itself a `DragHandler` (1 px = one step). Edits are debounced 140 ms and
  committed through a partial `transform` patch, so unrelated transform fields
  (crop, rotation, filters) are preserved. **Reset** restores
  `x=0 y=0 scale=1 opacity=1`; **Apply** commits immediately.

The panels never read or write `collections/*.json` or the user profile. A
`--verify` run builds its fixture entirely through the FFI and saves the
resulting document to `<verify-dir>/collection.json`.

## OBS plugin sources (Add Source, settings form, host state)

`docs/PLAN-OBS-PLUGIN-HOST.md` is the plan; this is the slice that landed in the shell
(`feat/obs-ui`). Two ABI calls drive it, both of which **block** — 10 s for the tree, up to 20 s
for a click, up to the host's 30 s start plus 10 s for the first type scan — so both run on the
existing `QThreadPool` worker, serialised against `EngineBridge::reset()` by `m_engineCallMutex`
(the same guard the capture enumeration and the audio device switch use). Nothing is fetched at
launch and there is no new repeating timer.

| Call | Used for | Shape |
|---|---|---|
| `ferrous_obs_source_types_json` / `..._refresh` | the Add Source type picker | `{state,reason,message,host:{path,present},obs:{dir,found,version},count,limit,truncated,types:[{id,name,video,audio,output_flags,duplicate_name}],age_ms}` |
| `ferrous_obs_properties_json(handle,id,&out)` | the Source tab form | `{ok,state:"running"\|"not_running"\|"error",properties:[…],settings:{},error,timed_out,host_pid}` |
| `ferrous_obs_click_property(handle,id,name,&out)` | a plugin button | the same object plus `updated` |
| `ferrous_source_retry(handle,id)` | the banner's Retry | a request, not a state change; any known id returns OK |

What the ABI actually reports, and what the shell therefore does:

- **The type list has no plugin/category field.** The ABI reports `video` and `audio` per type, so
  the picker groups by that (Video sources / Audio sources) and shows `id · video|audio` per row.
  The plan's "group by category" has no data behind it; nothing is invented.
- **`duplicate_name`** appends the id to the row label.
- **`settings` is a JSON string in the model** (`SourceConfig::ObsPlugin { settings: String }`), so
  the ready document a pick creates is `{"kind":"obs_plugin","type_id":…,"name":…,"settings":"{}"}`.
  An object there is refused by serde.
- **`not_running`** means "no live host": still starting, restarting, gave up, hidden, or an id
  that does not exist. The form shows a banner with the engine's own row text and **Retry**, never
  an empty form.
- **`error`** carries the host's text; `timed_out` separates silence (Retry offered) from a
  refusal.

### Add Source

The `plugins` section is no longer hidden. A pick-first kind whose address list this build cannot
fill is shown **disabled with the reason** instead of vanishing; that is the native `plugin` kind,
whose `ferrous_plugin_sources_json` enumeration still does not exist. Choosing *OBS Plugin Source*
opens the editor in create mode and immediately opens the type picker; picking a type writes that
row's ready document into the draft (`type_id` + display name), and **Create** adds the item. A
second picker open while a scan runs is answered `starting` by the ABI and never starts a second
host.

### The settings form (`ObsPropertyForm.qml`)

The Source tab body for an `obs_plugin` item that is not being created. It draws every node of the
lossless tree and nothing else:

| `kind` | Widget |
|---|---|
| `bool` | checkbox |
| `int`/`float` | `TransformRow` (slider + scrub chip) when `range` is present, a validated field otherwise; `suffix` shown |
| `text` | field; `multiline` → `TextArea`; `password` → masked; `info` → a label (the ABI marks it `readonly`) |
| `path` | field + **Browse…** (Qt `FileDialog`, `filter`/`save` honoured) |
| `list` | `ComboBox` over `items` (string, number and `null` values kept) |
| `color` | swatch + picker; libobs `0xAABBGGRR` ↔ Qt ARGB converted once |
| `button` | a button that calls `ferrous_obs_click_property` |
| `group` | a section header, children indented by depth |
| `font` | the setting and its OBS type, read-only: the ABI reports no family/size/style |
| `other` | `obs_type N` and the value, read-only |

`visible:false` is not drawn; `enabled:false` and `readonly` disable the control; `description` is
the second line. Writes go through `ferrous_source_update_json` with **one changed key** as the
`settings` patch — the OBS source merges a patch onto the settings it holds, so a hidden property
is never overwritten — and the form then re-renders from the host's next answer (one 320 ms single
shot after the write, the source worker's own tick), never from a guess.

One request in flight per item: a second request (or a click) while one runs **supersedes** the
first — its reply is dropped and exactly one fresh request follows — so an edit can never paint a
tree that predates it.

### Status

| State | Row chip | Form banner |
|---|---|---|
| host missing / OBS missing | `error` | the engine's text + Retry |
| OBS outside 30–32 | `failed` after one start (M1) | the host's text + Retry (it starts the budget over) |
| restarting | `restarting N/5` | the engine's text |
| host alive, silent | `silent` | the engine's text |
| gave up | `failed` | the engine's text + Retry |
| `not_running` from the tree | its own chip | "the OBS plugin host is not running" + Retry |

The classification is the prefix table in `docs/PLAN-OBS-PLUGIN-HOST.md` §2.4, applied in
`EngineBridge::sourceStateFor`; the verify case pins those literal strings.

### Not done in this slice

- There is no push from the host: plugin-driven `visible`/`enabled` changes appear on the next
  tree the shell asks for (which is why the click answer carries one).
- A `font` property cannot be edited; the ABI has no font shape.
- The native `plugin` kind stays disabled (no enumeration).
- Patch-only writes mean the *stored* `settings` string holds the last patch, not the merged
  object; the live host merges it, so hidden keys survive while the source runs (`KI-32`).

### Offline evidence

`--verify` cases **312–329** (the run ends once, at 329) and `--verify-restore` both exit **0**, with
**zero** QML warnings (`.qml:N`, `TypeError`, `ReferenceError`, `Cannot assign`). The type list and
the property tree come from fixtures: this machine has OBS Studio installed outside the supported
range and **no** `ferrous-obs-host.exe` beside the shell, which the run's own banner states
(`ferrous-obs-host is missing next to Ferrous Studio`). Nothing here proves a live host.

```text
qml: [verify] obs types: true | state: ready | version: 30.2.3 | sections: Video sources/Audio sources | rows: Color Source | Browser (browser_source) | Browser (browser_source_alt) | Audio Monitor
qml: [verify] obs list availability: true | native plugin list: false
qml: [verify] obs add row: true | enabled: true | state: choose…
qml: [verify] obs type picker: entries: 6 | filtered: 6 | sections: 2 | status: OBS 30.2.3
qml: [verify] obs create: true | id: 9 | {"kind":"obs_plugin","type_id":"color_source_v3","name":"Color Source","settings":"{}"}
qml: [verify] obs form rows: 15 | kinds: bool,int,float,text,path,list,color,button,font,group,other | group section: true | nested depth: 1 | hidden skipped: true | disabled node: true | state: running | host: 4242
qml: [verify] obs click: true | report: {"applied":2,"clickNames":["reload"],"clicks":1,"inFlight":false,"lastPatch":"","requests":3,"superseded":1} | updated: true | gain: 0.75 | flag: false
qml: [verify] obs not running: true | banner: true | row status: ferrous-obs-host is missing next to Ferrous Studio | retry code: 0
qml: [verify] obs coalesced: true | {"applied":1,"clickNames":[],"clicks":0,"inFlight":false,"lastPatch":"","requests":2,"superseded":1}
qml: [verify] obs edit: true | patch: {"gain":0.75} | wrote: true | settings: {"kind":"obs_plugin","type_id":"color_source_v3","name":"Color Source","settings":"{\"gain\":0.75}"}
qml: [verify] OBS plugin cases done | ready | injected catalog: 17 kind(s)
```

| Case | Proves |
|---|---|
| 312–314 | the injected type list is grouped (Video/Audio), duplicate names carry their id, the Add Source row is enabled and the native `plugin` row is unavailable; three themes |
| 315–317 | the picker renders both sections with the host version in its status block; three themes |
| 318 | a pick creates `obs_plugin` with the picked `type_id` and `settings` as the string `"{}"` |
| 319–322 | the form renders 15 rows covering all 11 kinds, skips `visible:false`, marks the disabled node, shows the group as a section with its child at depth 1; three themes |
| 323–324 | the click sends `reload` once and its reply replaces the tree (`updated:true`, the new values) |
| 325–328 | `not_running` shows the banner and Retry calls the export (code 0); three themes |
| 329 | a superseding request drops the older reply (`requests:2 superseded:1 applied:1`, only `marker B` applied); an edit sends exactly `{"gain":0.75}` |

Screenshots (`ui-qt/build-obsui/verify`): `obs-01-add-source-graphite/glass/broadcast`,
`obs-04-type-picker-…`, `obs-07-property-form-…`, `obs-10-not-running-…` in Graphite, Glass and
Broadcast each.

## Verification (this run)

Built with MSVC 19.52 (VS 18) / Qt 6.8.3 / CMake 4.5.1 / Ninja at Release; the
`/W4 /WX` build is warning-clean. `windeployqt --release --qmldir ui-qt`
deployed the runtime into `ui-qt\build`, including `Qt6QuickEffects.dll`.
CMake staged `WebView2Loader.dll`, `web/browser-home.html`, the KDDW runtime
and `com/kdab/dockwidgets`; the FFI DLL was copied from `target\release`.
WebView2 used the installed Evergreen runtime **158.0.4370.45**.

Command used for the evidence runs (each process exits 0):

```bat
set QT_ASSUME_STDERR_HAS_CONSOLE=1
ui-qt\build\ferrous_qt.exe --verify --verify-dir ui-qt\build\verify
ui-qt\build\ferrous_qt.exe --verify-restore --verify-dir ui-qt\build\verify
ui-qt\build\ferrous_qt.exe --verify-bad --verify-dir ui-qt\build\verify ^
      --layout-file ui-qt\build\verify\ferrous-dock-layout-bad.json
ui-qt\build\ferrous_qt.exe --verify-bad --verify-dir ui-qt\build\verify\rollback ^
      --layout-file ui-qt\build\verify\ferrous-dock-layout-rollback.json
```

`--verify-dir <path>` selects the screenshot/log directory (the default is
`<exe dir>\verify`). `--tiktok-settings <path>` overrides `tiktok.json` and
makes the bridge use an in-memory token store; `package-qt.ps1` passes it a temp
path so the staged smoke test never reads the user profile. `--verify` captures
the preview and docking sequence, then
builds a three-scene/five-source collection through the FFI, captures the
Scenes/Sources/Properties sequence, writes `<verify-dir>/collection.json`,
saves the envelope with the tab group + floating group present, opens the
Browser dock (page loaded + URL bar, a window resize, float into its own native
window, re-dock, airspace guard), opens the Soundboard dock as a 640×420 float
(six pads through `addPad()`, each `padAdded` rewrites
`<verify-dir>/soundboard-pads.json`; a momentary pad is held, the inline editor
is opened, a pad is patched), then opens the TikTok LIVE dock as a 560×620
float (title/enabled/category/mature set through the same setters the panel
uses, persisted to `<verify-dir>/tiktok.json`, category results injected
offline) and the TikTok LIVE Chat dock as a 680×540 float with an injected
room feed. It then opens the VST3 tab as a 1180×700 float, scans on the worker
thread (system VST3 folders + the staged test bundle), loads the test effect
(no-view editor path), loads a real plugin with an editor (MJUCjr here), saves
and restores a plugin state document, opens the embedded editor, resizes the
float, tabs the dock into the Preview group while the editor is open, closes the
editor, closes/reopens the VST3 dock and saves the schema-v6 envelope. It then
covers Controls/Mixer (panel captures, replay pending transition, invalid stream
JSON rejection, fader round-trip) and Setup & Benchmark: bridge availability and
config, the event-kind mapping, a real disabled auto-tune run, an invalid config
rejection, a fixture result through the parser, Apply refused while the engine
is not running, and the dialog open in the three themes. It finally covers the
Settings window (schema availability, search across tabs, edit/dirty/Revert,
invalid-value rejection, Apply refused while invalid and while the engine is not
running, masked secret, preset save → mutate → load without Apply) and captures
it in all three themes. It then covers the three new wizard dialogs: OBS import
(fixture preview with unsupported reasons, live collection unchanged, Confirm
changes it, dialog in all three themes), Pre-flight (empty config rejected,
missing FFmpeg path reported, all five rows and the safe Settings fix) and Save
diagnostics (consent preview, files/sizes/hidden fields, bundle written after a
fresh preview, archive member list equals the preview, fixture key absent from
every decompressed member, dialog in all three themes). The Settings and new
dialog details are in their own sections.
`--verify-restore` is a **fresh process** that loads that envelope and captures
the restored workspace, then reopens Soundboard, both TikTok docks and VST3 to
show the pads, `tiktok.json` and `vst3-state.json` loaded from disk. `--verify-bad` loads a
deliberately invalid envelope and captures the default-layout fallback; the
second invocation uses a fixture that passes preflight but lies about a
panel's floating state, exercising the snapshot/rollback path. `--bench` is a
no-capture cadence run: it logs for 8 s and quits. Two lifecycle stress hooks
are available for the shutdown checks below: `--rescan-after <ms>` calls
`EngineBridge::probe()` at that time (including while an async start/apply is
in flight) and `--quit-after <ms>` quits the event loop at that time. Both are
ignored unless present.

The engine status shown in the toolbar/status bar was:

```text
engine: GPU · v1.1.6 · 1 scene
state: running · ready · events: 2
event: settings_applied · settings applied
```

(The chip grows to `3 scenes` once the verify fixture adds Interview and
Gameplay; see `21-scenes-populated.png`.)

Engine and event calls in `ui-qt\build\verify\run-dock.log` (none returned an error):

```text
[engine] async entry points: start_async | apply_settings_async | poll_event
[engine] start_async returned in 0 ms; waiting for FERROUS_EV_ENGINE_STARTED
[startup] ENGINE_STARTED observed at 238 ms from app start (start_async requested at 2 ms; completion within 236 ms) | 3 ms after window show (window shown at 235 ms)
[startup] first frame after 19 ms from window show | 256 ms from app start
[engine] settings document: ...\Temp\ferrous-qt-shell-settings.json 2150 bytes
[engine] apply_settings_async queued ( 2150 bytes)
[event] engine_started · engine started
[engine] apply_settings_async completed (SETTINGS_APPLIED)
[engine] set_collection (defaults) -> OK
[event] settings_applied · settings applied
```

CRUD evidence in `collection-verify.log` (every call returned `OK`):

```text
qml: [verify] fixture scenes: 3 sources in Scene: 5 status: add source to scene 0 OK
qml: [verify] selected source: 2 properties: native 1280 x 720
qml: [verify] renamed source: 5 status: rename source 2 OK
qml: [verify] visibility toggled: set source 2 visible=0 OK
qml: [verify] transform: transform source 2 OK
qml: [verify] reorder: move source 2 -> 1 OK scenes: 3 sources: 5
[collection] saved ...\ui-qt\build\verify\collection.json 2043 bytes
```

The connected run used the CRUD-capable `ferrous_ffi.dll` built from this
branch. If the deployed DLL is an older Phase 1 stub, the panels still render
the collection JSON but every mutation reports
`unsupported (-6) - <entry point> is not implemented in this Phase 1 ABI slice`;
check the exports with `dumpbin /exports`.

For this evidence run `cargo build --release -p ferrous-ffi` failed in the
unrelated `ferrous-capture` crate (`ColorFormat` / `DrawBorderSettings` not
found with the current Windows bindings), while the CRUD-capable debug DLL
already existed at
`target/debug/build/ferrous-ffi/1e9628a709c3156c/out/ferrous_ffi.dll`. That DLL
was copied to `ui-qt\build\ferrous_ffi.dll` for the run. Rebuilding the shell
would make CMake copy the older release DLL again, so re-copy the CRUD build
after a shell rebuild until the release build is fixed.

### Setup & Benchmark (auto-tune) evidence

`--verify` cases 98–108; the lines below are from the run that produced
screenshots 57–60 (the sweep is disabled or a fixture, never a real encode):

```text
qml: [verify] autotune: available=yes | ... | ABI=0x00010000 | poll=30 Hz | phase=IDLE | running=no | progress=-1.00 | handle=freed
qml: [verify] autotune config: {"base":{...,"rate_control":"Quality",...},"clip_secs":2,"enabled":true,"fps":60,"headroom":1.2,...}
qml: [verify] autotune phase mapping: PROBING -1 | ENCODING 0.3125 ENCODING 3/8 - NVENC H.264 p5 | MEASURING 0.3125 | VERIFYING -1
[autotune] start {"enabled": false}
[autotune] done in 1 ms | chosen:  | runtime: 0.00 s | rows: 0 | warnings: 1
qml: [verify] autotune disabled result: ... | enabled=no | handle: false
[autotune] start rejected: invalid config: clip must be at least 320x180
qml: [verify] autotune invalid config rejected: true | running before: false | running after: false | handle: false | result kept: true
[autotune] (verify) fixture result loaded: chosen NVENC H.264 p5 (fixture) | rows 3 | warnings 2 - parser/table check, not a measurement
qml: [verify] autotune apply patch: {"record":{"encoder":{...,"encoder":"h264_nvenc",...},"same_as_stream":false},"stream":{"encoder":{...}},"video":{"fps":60,"output_height":1080,"output_width":1920}}
qml: [verify] setup dialog glass: true | rows: 3 | warnings: 2 | canApply: true
[autotune] cancel ignored: no run in flight
[autotune] apply refused: engine not running
qml: [verify] autotune cancel before start: false | override: true | apply refused: true | state: refused | text: Refused: the engine is not running
[autotune] dialog closed; no run in flight (handle live: false )
qml: [verify] autotune after dialog close: ... | running: false | handle: false | result kept: true
```

The `apply refused` case forces the bridge's engine-ready guard to report “not
running” (`verifySetEngineReady(false)`, verify mode only) because `--verify` runs
with a live engine; every other case uses the real code path. `--verify-restore`
does not reopen the dialog (it is not part of the saved workspace) and exits 0.

### Engine shared preview evidence

The production run (`engine-shared-final.log`) confirms the engine ring is the
active path, not the local gradient:

```text
[engine] shared preview entry points: supported/enable/disable/acquire/release
[texture] engine consumer on Qt adapter LUID f393
[texture] engine shared frame 1920 x 1080 BGRA8 gen 1 slot 2 signal 20
qml: [verify] preview path: engine shared texture | status: engine shared texture · BGRA8 · 1920×1080 · 60 fps
qml: [verify] generation change: 2 -> 3 size: 1280x720 path: engine shared texture
[texture] engine shared frame 1280 x 720 BGRA8 gen 3 slot 2 signal 3
```

The `--verify` sequence adds a Test Pattern source through
`ferrous_source_add_json` (never a profile file), so the ring has moving engine
content: the SMPTE bars and their moving white sweep are the engine compositor,
not the local gradient. `01-default-texture.png` shows the status bar reading
`preview: engine shared texture · 61 fps`; `02-popup-over-texture.png` shows the
QML popup over it; `18-preview-floating.png` / `19-preview-redocked.png` show
the same ring in a floating KDDW window and after re-docking;
`28-generation-change.png` is captured after the 1280×720 settings apply
recreates the ring (generation 2 → 3).



`EngineBridge` starts its app clock in the constructor, logs the point where the
QML root is shown, the first `frameSwapped`, and the `ENGINE_STARTED` event on
the same timeline (`run-dock.log`, this run):

```text
[startup] window shown at 235 ms from app start
[startup] ENGINE_STARTED observed at 238 ms from app start (start_async requested at 2 ms; completion within 236 ms) | 3 ms after window show (window shown at 235 ms)
[startup] first frame after 19 ms from window show | 256 ms from app start
```

The window is visible after ~0.24 s and presents its first frame 19 ms later; the
engine completion was already queued when the window was shown (upper bound
236 ms after the request, including the ~0.24 s QML load). The async settings
apply then runs without blocking the GUI. Compare the previous slice, where
`ferrous_engine_create()` ran on the GUI thread and pushed the first window out
by roughly a second.

### Async lifecycle / shutdown stress

`--quit-after 50` (quit just after the first frame) and
`--rescan-after 5 --quit-after 600` (destroy and re-create while the async start
was in flight) both exited 0. Re-scan stopped the poll timer, called
`ferrous_engine_destroy()`, and logged the join before loading/resolving the
DLL again:

```text
[test] re-scan after 5 ms (async work may be in flight)
[engine] destroying handle 0x... (destroy joins any in-flight async start/apply)
[engine] destroy/join returned in 4959 ms
[engine] loaded ...\ui-qt\build\ferrous_ffi.dll
[engine] start_async returned in 0 ms; waiting for FERROUS_EV_ENGINE_STARTED
```

The join is inherently synchronous (the DLL stops render/audio/Link and joins
its worker), so Re-scan and process exit can pause for several seconds when it
lands mid-start; correctness is preserved and no call touches the handle after
destroy. The normal `--verify` exit (engine already running, no work in flight)
joined in 53 ms and exited 0.

### Screenshots

Current run (DPR 1.0), `ui-qt\build\verify\` (earlier `dpr100\`/`dpr125\`
directories keep the same capture set for reference):

| File | Shows |
|---|---|
| `01-default-texture.png` | Default **engine shared texture** preview: SMPTE test-pattern bars + desktop capture from the engine, Graphite, engine chip, ComboBox/Popup overlays, and the status bar reading `preview: engine shared texture · 61 fps` |
| `02-popup-over-texture.png` | **Key image**: QML `Popup` fully visible over the imported BGRA8 texture |
| `03-combobox-over-texture.png` | **Key image**: in-scene ComboBox dropdown covering the texture |
| `04-studio-glass-texture.png` | Studio Glass palette, glass levels S/L/F, shared texture still live |
| `05-broadcast-texture.png` | Broadcast red-tally shell, shared texture |
| `06-window-resize.png` | Window resized to 1280 × 760; texture recreated |
| `07-dock-area-resize.png` | Window widened to 1560 px; dock split resized and texture recreated |
| `08-texture-restored.png` | Restored 1440 × 860 shell; texture back to 810 × 456 |
| `09-native-child-fallback.png` | Toolbar fallback: native child HWND + swapchain, QML overlay hidden |
| `10-native-child-only.png` | Fallback child HWND only, rounded `SetWindowRgn` corners |
| `11-engine-loaded.png` | Restored shared texture after switching back; engine status loaded |
| `12-engine-ready-events.png` | **Async/event evidence**: toolbar engine chip, status bar `state: running · ready`, `events: 2`, `event: settings_applied · settings applied` (the toast shows the same text live) |
| `13-docked-default.png` | **Default docked layout**: Scenes + Sources left, Preview centre with live texture, Controls + Properties right, Mixer bottom, Stats + Performance tabbed bottom-right |
| `14-two-panels-tabbed.png` | **Two panels tabbed**: Controls + Stats as one KDDW tab group on the right |
| `15-floating-group.png` | **Floating group**: Mixer in its own native KDDW window, grabbed directly |
| `15-floating-group-root.png` / `15b-floating-desktop.png` | Root-window and desktop context for the floating group |
| `17-redocked-after-float.png` | Mixer re-docked into the main window; tab group still present |
| `18-preview-floating.png` | **Preview-inside-dock / reparenting evidence**: Preview floating in a native KDDW window with the shared texture live |
| `18b-preview-floating-desktop.png` | Desktop context for the floating Preview |
| `19-preview-redocked.png` | Preview re-docked; texture continues without a producer restart |
| `16-restored-after-relaunch.png` | **Persistence evidence**: fresh `--verify-restore` process, tab group + floating Mixer restored |
| `16b-restored-floating.png` | The restored floating Mixer window |
| `20-bad-restore-default.png` | Unknown dock id (`ghost-panel`) refused before restore; default layout remains |
| `21-scenes-populated.png` | **Scene CRUD**: three real scenes (`Scene` LIVE, `Interview`, `Gameplay`) with source counts, plus the five-source active scene below |
| `22-source-selected.png` | **Source selection**: `Hero Color` selected in Sources; Properties shows name, kind, visibility, id and native `1280 × 720` |
| `23-rename-dialog.png` | **Rename**: modal dialog prefilled with `Hero Color`, name selected for typing |
| `24-renamed.png` | Rename applied through `ferrous_source_update_json`; row and Properties both read `Hero Color Main` |
| `25-visibility-off.png` | Eye toggle applied through `ferrous_source_set_visible`; row dimmed, eye hollow, Properties reads `Hidden` |
| `26-transform-change.png` | **Transform**: X 120 px, Y 80 px, Scale 1.35, Opacity 0.55 on the sliders/chips, persisted through the partial transform patch |
| `27-collection-json.png` | **Collection evidence**: the exact `collection.json` written to the verify dir, shown in a scrollable overlay over the live workspace |
| `28-generation-change.png` | **Generation change**: after applying a 1280×720 settings document, the engine ring recreates (generation 2 → 3); the consumer opens the new handles and the preview keeps drawing |
| `29-browser-page.png` | **Browser dock**: View → Browser opened; live WebView2 page in the right-hand tab group with Back/Fwd/Reload, address bar, URL and runtime status |
| `29b-browser-window.png` | `WebViewHost` `PrintWindow` of the same main window (native child included) |
| `30-browser-resize.png` | Shell resized to 1280 × 760 with the page following the dock's physical-pixel rect |
| `30b-browser-resize-window.png` | Host capture after the resize; mapping logged as `300×303 px @ (979,163) · DPR 1.00 · r12` |
| `31-browser-floating.png` | **Floating reparent**: Browser in its own 440×300 native KDDW window, page reparented with `put_ParentWindow` and still live |
| `31b-browser-floating-desktop.png` | Desktop context for the floating Browser |
| `32-browser-redocked.png` | Browser re-docked into the main window; page still loaded without a WebView2 restart |
| `32b-browser-redocked-root.png` | Root-window capture of the re-docked state |
| `33-browser-airspace-guard.png` | **Airspace evidence**: the real View menu is open; `browserBridge.covered` hid the native page instead of letting the page paint over QML |
| `33b-browser-airspace-menu-desktop.png` | Desktop context while the guard is active; the page stays hidden until the menu closes |
| `34-browser-airspace-restored.png` | Page restored after the menu closes (`covered:false`, `pageVisible:true`) |
| `35-soundboard-dock.png` | **Soundboard dock**: View → Soundboard opened as a 640×420 float; six pads in the 4-column grid, header (+ / ✎ / ■) and footer |
| `35b-soundboard-dock-root.png` | Root context for the floating Soundboard; the status bar reads `soundboard: saved 6 pad(s)` |
| `36-soundboard-pressed.png` | **Pressed pad**: Air Horn held in momentary mode — bright fill, green border, level bars, footer `1 playing` |
| `37-soundboard-editor.png` | Inline `PadEditor` for Applause (label, sound, hotkey, slot, hold mode, retrigger, volume) |
| `38-soundboard-closed.png` | Both closed-by-default docks closed again before the schema-v6 envelope is saved |
| `39-soundboard-restored.png` | **Persistence**: fresh `--verify-restore` process reopens Soundboard; six pads loaded from `soundboard-pads.json`, including the patched `Applause (Big)` red pad |
| `39b-soundboard-restored-root.png` | Restored root workspace (`layout v54`, open 8, floating 0) with the reopened Soundboard floating |
| `40-tiktok-dock.png` | **TikTok LIVE dock**: View → TikTok LIVE opened as a 560×620 float. Sign-in panel (no stored token), account badge “Not signed in”, enabled On, title, category field with five injected results, mature Off, Go Live, room/status and `output FFI ready` |
| `40b-tiktok-dock-root.png` | Root context for the floating TikTok LIVE dock |
| `41-tiktok-chat-dock.png` | **TikTok LIVE Chat dock**: 680×540 float, viewer/peak/likes/diamonds/follows/gifts counters and nine injected room rows (chat, join, follow, like, gift ×2, share, viewers), footer `9 rows · bounded to 400` |
| `41b-tiktok-chat-dock-root.png` | Root context for the floating TikTok LIVE Chat dock |
| `42-tiktok-closed.png` | Both TikTok docks closed again before the schema-v6 envelope is saved |
| `43-tiktok-restored.png` | **Persistence**: fresh `--verify-restore` process reopens TikTok LIVE; title `Ferrous Qt shell verify`, category `Software`, enabled On loaded from `tiktok.json` |
| `43b-tiktok-restored-root.png` | Restored root workspace with the reopened TikTok LIVE dock floating |
| `44-tiktok-chat-restored.png` | Restored TikTok LIVE Chat dock (`layout v54`, no feed without a live room) |
| `44b-tiktok-chat-restored-root.png` | Root context for the restored chat dock |
| `45-vst3-panel.png` / `45b-vst3-panel-root.png` | **VST3 dock**: floated at 1180×700; test effect loaded, 2 parameters, no programs |
| `46-vst3-no-editor.png` | Plugin whose `createView` returns null: `editor_open -4`, plugin stays loaded |
| `47-vst3-editor.png` | **Embedded editor**: MJUCjr's own 721×296 view in the VST3 dock |
| `47b-vst3-editor-host.png` | `PrintWindow` of the owned editor HWND |
| `47c-vst3-editor-dock.png` | QML side of the floating dock while the native editor is embedded |
| `48-vst3-editor-resized.png` | Float resized to 1000×620; editor mapping follows |
| `49-vst3-editor-docked.png` | **Reparent**: VST3 tabbed into the Preview group with the editor still open |
| `50-vst3-editor-closed.png` | Editor closed (no native window over the QML) |
| `51-vst3-closed.png` | VST3 dock closed before the schema-v6 save |
| `52-vst3-reopened.png` | View → VST3 plugin dock reopens the tab in Properties |
| `52-vst3-restored.png` / `52b-vst3-restored-root.png` | **Persistence**: fresh process restores `vst3-state.json` (MJUCjr, 6 params) |
| `57-setup-autotune-graphite.png` | **Setup & Benchmark**: auto-tune dialog, Graphite, idle (advanced collapsed) |
| `58-setup-autotune-disabled.png` | Real `{"enabled": false}` run: pending → DONE in ~1 ms, no candidate, documented note |
| `59-setup-autotune-glass.png` | Fixture `ferrous.autotune/1`: chosen card, three-row candidate table, notes, Studio Glass |
| `60-setup-autotune-broadcast.png` | Same result document under Broadcast |

The 21–27 sequence is generated entirely through the FFI in `--verify` cases
35–42; cases 43–45 apply a 1280×720 settings document to force a ring generation
change and capture `28-generation-change.png`; cases 45–56 cover the Browser
dock. Cases 57–65 build the Soundboard fixture through `addPad()` (six pads,
persisted per `padAdded`), capture the floating dock, a held pad and the inline
editor, and patch a pad through `applyPatch()`. Cases 66–72 set the TikTok
title/enabled/category/mature through the panel setters and persist
`tiktok.json`, inject category results and float the TikTok LIVE dock, inject
nine room rows and float the chat dock. Cases 72–88 cover VST3: float the tab,
scan on the worker thread, load the test effect and exercise the null-view editor
path, load MJUCjr, round-trip `vst3-state.json` (0.75 → 0.25 → 0.75), open the
embedded editor, resize the float, tab the dock into the Preview group with the
editor open, close the editor, close/reopen the dock, and save the schema-v6
envelope. No profile, `collections/*.json`,
or `active.json` is read or written;
the resulting document is `<verify-dir>/collection.json` (2,401 bytes in this
run). Its active scene contains the default `Display Capture` plus `Hero Color
Main` (color, `visible:false`, `x:120`, `y:80`, `scale_x/scale_y:1.35`,
`opacity:0.55`), `Bars` (test_pattern), `Screen` (display_capture) and
`Game Audio` (application_audio), while `Interview` and `Gameplay` are empty.

Restore/validation logs live beside the screenshots: `run-dock.log`,
`restore-dock.log`, `bad-restore.log`, `rollback/rollback.log`,
`run-tiktok.log` / `restore-tiktok.log`, and the collection run's
`collection-verify.log` / `collection-restore.log`. Key lines:

```text
[layout] restored ...\ferrous-dock-layout.json version 10
qml: [verify-restore] status: restored layout v10
qml: [verify-restore] open: 8 floating: 1 tabbed: 2 windows: 1

[layout] refused ...\ferrous-dock-layout-bad.json - workspace manifest contains unknown panel 'ghost-panel'
qml: [verify-bad] status: restore refused

[layout] restore rejected: panel 'mixer' floating=1, expected 0 rollback= true
qml: [verify-bad] status: restore failed; previous layout restored

[tiktok] loaded ...\ferrous_tiktok_ffi.dll | ABI 0x00010000
[tiktok] service handle created | settings ...\tiktok.json | store memory (evidence run)
[tiktok] injected 5 test category results (offline evidence; no service call)
[tiktok] injected 9 test room rows (offline evidence; no service call)
qml: [verify] tiktok chat rows: 9 | last: 1,842 watching · 9,075 total | max: 400
qml: [verify-restore] tiktok: true | title: Ferrous Qt shell verify | category: Software | enabled: true
[tiktok] shutting down the service on a worker thread
[tiktok] service freed
```

Preview reparenting appears in `run-dock.log` as `[texture] item windowChanged
to <null>`, then `to Ferrous Studio Qt Shell` when the Preview floats, followed
by a new texture generation and `[texture] imported 340 x 191 BGRA8`.

DPR 1.25 (run with `QT_SCALE_FACTOR=1.25`), `ui-qt\build\verify\dpr125\`:
the original eleven states, captured at full physical resolution (1816 × 1114
for the full frame). Logs confirm exact physical sizes:

```text
item 810 x 455.625 @ DPR 1.25  -> texture 1013 x 570
item 816 x 459     @ DPR 1.25  -> texture 1020 x 574   (window resize)
item 814 x 457.875 @ DPR 1.25  -> texture 1018 x 572   (dock resize)
```

Browser evidence is in `ui-qt\build\verify\run-browser.log`:

```text
[browser] Evergreen runtime: 158.0.4370.45
[browser] environment ready (profile ui-qt/build/verify/webview2-profile)
[browser] page ready: https://ferrous.local/browser-home.html
[browser] geometry 338x365 px @ (1101,163) | DPR 1.00 | radius 12
qml: [verify] browser page: page ready ... runtime: 158.0.4370.45
[browser] geometry 300x303 px @ (979,163) | DPR 1.00 | radius 12   (resize)
[browser] dock moved to another window; reparenting native page
[browser] geometry 430x222 px @ (5,73) | DPR 1.00 | radius 12      (floating)
qml: [verify] browser floating: true blocked: false
[browser] dock moved to another window; reparenting native page
[browser] geometry 300x303 px @ (979,163) | DPR 1.00 | radius 12   (redocked)
qml: [verify] browser redocked: false
qml: [verify] view menu open: true browser covered: true pageVisible: false (airspace)
qml: [verify] browser restored after menu: covered: false pageVisible: true
[browser] controller closed
[browser] shutdown complete (COM references released)
```

DPR 1.25 (`QT_SCALE_FACTOR=1.25`, `verify/dpr125-browser/`) repeats the browser
sequence and confirms physical-pixel mapping and page scaling:

```text
[browser] geometry 423x456 px @ (1376,204) | DPR 1.25 | radius 15   (loaded)
[browser] geometry 375x379 px @ (1224,204) | DPR 1.25 | radius 15   (resize)
[browser] geometry 538x278 px @ (6,91)     | DPR 1.25 | radius 15   (floating)
[browser] geometry 375x379 px @ (1224,204) | DPR 1.25 | radius 15   (redocked)
```

`29-browser-page.png` in that directory shows the WebView2 page at
`devicePixelRatio` 1.25 with the same logical layout.

Restore was re-run against the v6 envelope (thirteen panels; Browser, Soundboard,
TikTok LIVE and TikTok LIVE Chat closed) in a fresh process: `[layout]
restored ... version 54`, `open: 8 floating: 0 tabbed: 2 windows: 0`, no error,
`[soundboard] loaded 6 pad(s)` and `[tiktok] settings ... enabled true | title
23 chars | category Software`. None of the closed-by-default docks is part of
the visible default layout; reopening them from View shows the persisted pads
(`39-soundboard-restored.png`) and room settings (`43-tiktok-restored.png`).

### Measured frame cadence

No-capture run, `ui-qt\build\verify\bench.log` (`--bench`, 8 s):

```text
producerFPS = 59.95 .. 60.95
qtFPS       = 60 .. 77     (frames present per 1 s window)
frames      = 484 in 8 s   (~60.5 fps)
texture     = 810 x 456 BGRA8 (item 810 x 455.625 @ DPR 1.0)
skipped     = 0
exit code   = 0
```

Engine shared ring, same `--bench` shape with a moving Test Pattern source
(`verify/engine-bench.log`, 8 s, no captures):

```text
path        = engine shared texture
ring        = 1920 x 1080 BGRA8, generation 1, 3 slots
engineFPS   = 59.70 .. 60.80  (serial deltas, 250 ms windows)
frames      = 492 in 8 s      (~61.5 acquires/s)
exit code   = 0
```

The serial can briefly read higher (up to ~99) during `--verify` captures because
the engine may publish a nested composition as well as the final program
picture; the steady-state ring cadence is 60 fps.

During the scripted `--verify` run, producer FPS is `59.0 .. 61.1` at DPR 1.0
and `55.5 .. 64.6` at DPR 1.25; the spread comes from `PrintWindow` readbacks,
not the preview loop. The native fallback measures `60.0 .. 61.0` fps once its
stats tick catches up.

### Clean shutdown

Both `--verify` and `--bench` exit with code 0. The sequence is:

```text
[browser] main window closing: shutting WebView2 down first
[browser] controller closed
[browser] shutdown complete (COM references released)
[preview] window Close event: tearing down before Qt destroys the parent
[preview-d3d] render thread stopped after N frames
[preview] destroyed child HWND
[preview] shutdown complete (child and swap chain gone)
[texture] ~TextureNode ...
[texture] node clear: detach QSGTexture (leak at exit)
[texture] ~TextureNode done
[texture] sceneGraphInvalidated
[texture] releaseResources called
[texture] ~TextureItem
[producer] render thread stopped after M frames (0 skipped)
[engine] destroying handle ... (destroy joins any in-flight async start/apply)
[engine] destroy/join returned in 53 ms
```

Exit is 0 in both modes. The WebView2 controller is closed and all COM
references are released before Qt destroys the top-level; no
`msedgewebview2.exe` process for the verify profile remains. The engine join
took 53 ms with the engine idle in `--verify` and up to ~5 s in the
`--rescan-after`/`--quit-after` stress runs where the handle was destroyed
mid-start; `destroy` is the only call allowed after shutdown starts, and the
handle pointer is nulled immediately afterwards.

The `ReleaseSync(0)` happens in `afterFrameEnd` for every frame. At process
exit Qt 6.8 deletes the item's QSG node before `releaseResources()` and before
`sceneGraphInvalidated`; deleting the `QSGTexture` in `~TextureNode` would call
into a destroyed QRhi and crash, so the node detaches the wrapper without
deleting it (one small CPU wrapper leaked at process exit). The opened
`ID3D11Texture2D` and keyed mutex are released. This is the same deliberate
trade-off as `qt-texture-spike/`; production should release the wrapper from a
render-thread job scheduled before RHI teardown.

## Source layout

```
ui-qt/
  CMakeLists.txt           qt_add_executable + qt_add_qml_module (URI FerrousShell)
  main.cpp                 D3D11 RHI, KDDW init/import paths, EngineBridge, controllers,
                           --verify/--verify-restore/--verify-bad/--bench, shutdown hooks
  docklayoutcontroller.*   ferrous.dock-layout envelope, validation, snapshot/rollback,
                           storage path, capture helpers, tab/float/dock automation
  enginebridge.h/.cpp      explicit FFI resolution, ABI check, async lifecycle, 50 Hz event poll,
                           log, thread-safe shared-preview acquire/release wrappers
  hotkeysbridge.h/.cpp     global hotkeys: settings.hotkeys + pad hotkeys through
                           ferrous_hotkeys_ffi, RegisterHotKey/WM_HOTKEY, action dispatch
  enginepreviewsource.*    engine ring probe/enable/status, cadence and fallback state machine
  sharedpreviewcontroller.* chooses engine vs local producer, exposes preview stats/path to QML
  videoproducer.*          local fallback: off-Qt D3D11 gradient, NT handle + keyed mutex
  textureitem.*            QQuickItem + QSGSimpleTextureNode; engine slot cache (generation, slot),
                           fence wait/signal, RHI import, per-frame local fallback, resize/DPR,
                           per-window wrapper recreation when a dock floats
  previewcontroller.*      optional child-HWND lifecycle, DPI mapping, region
  d3drenderer.*            D3D11 flip-discard gradient render thread (fallback)
  webviewhost.h/.cpp       WebView2 environment/controller, physical-pixel bounds,
                           rounded region, focus bridge, hide-until-painted,
                           float reparenting, clean shutdown
  soundboardstore.h/.cpp   stub audio hooks + pad-model JSON persistence (QSaveFile)
  tiktokbridge.h/.cpp      QLibrary load + ABI check, 30 Hz event poll + notify wake,
                           snapshot/tiktok.json persistence, chat row mapping, start-result
                           hand-off (key wiped), worker-thread shutdown
  tiktokchatmodel.h/.cpp   bounded QAbstractListModel (400 rows) for the room feed
  Theme.qml                pragma Singleton, three palettes, glass levels, tokens
  GlassBackdrop.qml        cached Canvas bg + 3 static Glass blobs
  Main.qml                 1440x860 window, KDDW DockingArea + seventeen docks, default layout,
                           save/restore/reset, preview-mode switch, verify runs
  Toolbar.qml              brand, scene, theme/glass, layout save/restore/reset, chips
  ScenesPanel.qml          engine scene list, add/remove/rename/drag-reorder
  SceneRow.qml             scene row with LIVE marker, rename and drag grip
  SourcesPanel.qml         active-scene source list, add menu, visibility, rename, reorder
  SourceRow.qml            source row with eye toggle, kind badge, lock, drag grip
  PropertiesPanel.qml      selected source name/kind/visibility + transform, source_info
  TransformRow.qml         label + scrub chip (DragHandler) + slider
  RenameDialog.qml         shared modal rename dialog
  PreviewPanel.qml         previewArea + TextureItem + C3 corner Shape + overlays
  BrowserPanel.qml         Browser dock chrome + browserArea WebView2 placeholder
  web/browser-home.html    bundled virtual-host page for the Browser dock
  SoundboardPanel.qml      Soundboard dock: pad grid, header, editor host, hotkeys
  SoundboardPad.qml        one pad: label/slot/hotkey/colour, hold modes, animation
  PadEditor.qml            inline pad editor (label, sound, hotkey, mode, volume, colour)
  SOUNDBOARD.md            component API, hold modes and integration notes
  TikTokDock.qml           TikTok LIVE dock: sign-in/URL, account badge, title, category
                           search, mature/enabled, Go Live/Cancel/End, status/output line
  TikTokChatDock.qml       TikTok LIVE Chat dock: connect field, live counters, room feed
  Vst3Panel.qml            VST3 tab: scan/picker, parameter list, programs, state, editor host
  vst3bridge.h/.cpp        ferrous_vst3_ffi.dll binding: scan worker, load, params, state, editor
  vst3models.h/.cpp        bounded plugin (400) and parameter (1024) list models
  vst3editorhost.h/.cpp    Win32 child-HWND plugin editor: geometry, DPI, clip, reparent
  FiltersPanel.qml         Filters tab: source header, media switch, chain list, Add
                           menu from the schema, inline errors, Apply/Revert, presets
  FilterParamRow.qml       one schema parameter editor (bool/int/float/text/path/
                           color/enum/rgb, min/max/step/unit, advanced)
  filtersbridge.h/.cpp     ferrous_filters_ffi.dll binding: schema, local chains,
                           chain ops, validation, one-update Apply, preset store
  VerticalPanel.qml        Vertical dock: schematic 9:16 canvas, preset/mode,
                           safe-area bands, per-source placement list, Apply/Revert
  verticalbridge.h/.cpp    ferrous_vertical_ffi.dll binding: presets, plan, local
                           placements + dirty, validation, collection Apply + read-back
  ControlsPanel.qml        right dock: record/stream/replay/vcam, pending chips,
                           masked stream session; ParamRow/TabBtn are unused now
  controlsbridge.h/.cpp    output ABI state machine, 4 Hz snapshot, event pump
                           consumer, keys never retained
  ParamRow.qml             label + value + slider row
  MixerPanel.qml           bottom mixer: engine channels, master fader, Ebu R128 readouts,
                           device popup (live switch on a worker thread)
  ChannelStrip.qml         engine channel strip: fader, peak/RMS/held meter, M/S/MON,
                           integrated LUFS + loudness bar, solo dimming
  mixerbridge.h/.cpp       QAbstractListModel over ferrous_audio_snapshot; the single
                           meter consumer (30 Hz/10 Hz); 2 Hz state JSON (solo,
                           master_volume, devices); 4 Hz non-destructive loudness
  SetupDialog.qml          Setup & Benchmark popup: config, progress, results, apply
  autotunebridge.h/.cpp    ferrous_autotune_ffi.dll binding: 30 Hz poll + queued
                           notify wake, phase/progress mapping, result table,
                           settings patch through apply_settings_async
  configbridge.h/.cpp      ferrous_config_ffi.dll binding: schema/index, document
                           value/setValue, full-document validate/apply, preset pool
  obsimportbridge.h/.cpp   ferrous_obsimport_ffi.dll binding: detect/scan, one-collection
                           preview worker, confirm through engine set_collection,
                           separate profile merge through apply_settings_async
  preflightbridge.h/.cpp   ferrous_preflight_ffi.dll binding: Settings → preflight
                           config, 15 Hz event poll, five rows, result/fix JSON,
                           safe Settings/folder actions
  diagnosticsbridge.h/.cpp ferrous_diagnostics_ffi.dll binding: consent preview,
                           same-config write guard, Explorer reveal, verify-only
                           member/key scan
  ObsImportDialog.qml      Import from OBS popup: detect, collection list, mapping
                           table, unsupported reasons, warnings, confirm, profile
  PreflightDialog.qml      Pre-flight popup: five checks, verdict, fix buttons
  DiagnosticsDialog.qml    Save diagnostics popup: files/sizes, hidden fields,
                           warnings, notes, save + reveal
  SettingsDialog.qml       Settings popup: tab rail, cross-tab search, groups,
                           advanced disclosure, footer errors + preset controls
  SettingsField.qml        one schema field row; widget by kind, visible_when,
                           secret masking, Browse, object JSON
  SettingsListField.qml    generated list records (destinations/hotkeys/links)
  SettingsDragSpin.qml     int/float editor with min/max/step/unit
  StatsPanel.qml           Stats dock: grouped engine readouts, bars, output table
  LinkPanel.qml            Ferrous Link dock: senders (target/codec/fps/bitrate/state),
                           running receiver quality (‰, no-data), per-receiver Reset
  PerformancePanel.qml     Performance dock: 30 s graphs, stage costs, encoder card
  FerrousButton.qml        flat button with HoverHandler + 90 ms animation
  TabBtn.qml               underline tab delegate
  StatusBar.qml            engine/state/events/error/path/preview/dock/theme/size
```

## Known limits

- **KDDW tab highlight after programmatic activation.** `Group::setCurrentTabIndex`
  / `setCurrentDockWidget` switches the content and reports the right
  `currentIndex`/`tabIndex`, but KDDW 2.5.1's Qt Quick tab bar can keep the
  previous tab's highlight until the user clicks it. This affects the
  `52-vst3-reopened.png` evidence (VST3 content, Properties highlight); the
  layout model is correct. Tab reordering has the same upstream limitation.
- **KDDW QML gaps (2.5.1).** The Qt Quick frontend has no working tab
  reordering (`TabBar::moveTabTo()` is a no-op), no side bars/auto-hide
  (`Flag_TitleBarShowAutoHide`/`Flag_AutoHideSupport` crash at QML load), and no
  segmented drop indicator (the Classic indicator is used). Tab order is stored
  in the envelope but cannot be repaired; group membership is verified instead.
- **`LayoutSaver::restoreLayout()` is not transactional.** Unknown ids can
  return `true` while mutating the layout. This shell preflights the projection
  and snapshots/rolls back; see the persistence section. Do not treat raw
  `LayoutSaver` JSON as a durable format.
- **KDDW QML module packaging.** `cmake --install` of a shared QtQuick build
  omits `com/kdab/dockwidgets`. The build stages the build-tree module next to
  the exe and `main.cpp` also accepts `KDDW_QML_IMPORT`; a release that copies
  only the exe + `windeployqt` output will fail to import the module.
- **Stock KDDW chrome.** Title bars and tabs use KDDW's stock Qt Quick
  components, darkened through the application palette. Product-quality chrome
  needs custom `TitleBar.qml`/`TabBar.qml` components (KDDW examples
  `customtitlebar`/`customtabbar`).
- **Floating windows have separate scene graphs.** Cross-window QML effects
  cannot span a main-window panel and a floating panel. The shared texture path
  is per-window and recreates its QSG wrapper on reparent; the child-HWND
  fallback is main-window-only and hides when the Preview floats.
- **Local fallback: one texture, one keyed mutex.** Correct and simple, but the
  render thread can block up to 16 ms for the producer and a paused producer can
  starve the consumer for one frame. The engine ring is the 3-slot fenced path;
  this limit only applies while the local gradient is visible.
- **Same adapter required.** `OpenSharedResource1` fails if the engine/ring and
  Qt pick different adapters. The consumer compares LUIDs and falls back to the
  local gradient; device-lost/adapter recovery is not implemented.
- **Engine ring `free_value == signal_value`.** The producer already signals
  that value, so the consumer's post-sample signal has nothing newer to publish
  and D3D11 rejects an equal-value `Signal` (E_INVALIDARG). The consumer waits,
  skips the redundant signal when the fence has already reached `free_value`,
  and still releases the CPU lease. The producer therefore considers a slot free
  as soon as its own submit is signalled; the 3-slot rotation leaves ~2 frames
  of slack for Qt's sampling. A future engine change should publish
  `free_value = signal_value + 1` (or a separate consumer fence) so the
  producer can wait for the consumer explicitly.
- **Engine ring depends on a temporary damage-tile workaround.** `f49f2c9`'s
  shared D3D12 canvas lacks `COPY_DST`, so the damage-tile path makes wgpu panic
  the render thread. The shell sets `FERROUS_NO_DAMAGE=1` before engine creation;
  see the note in Preview paths. Once `ferrous-render` adds `COPY_DST`, remove
  the workaround and re-enable damage tiles.
- **RGBA16F is reserved, not imported.** The engine only publishes BGRA8 today;
  `ferrous_preview_shared_enable(RGBA16F)` returns `FERROUS_E_UNSUPPORTED`. The
  local producer can still switch formats for diagnostics, but the Qt swapchain
  remains SDR.
- **Exit wrapper detach.** One `QSGTexture` wrapper is intentionally not
  deleted at process exit (see Clean shutdown). The native texture and mutex
  are released.
- **Child-HWND fallback airspace** (hard Win32 limitation): when the fallback is
  active, the native preview sits above all QML siblings. Popups, tooltips, drag
  handles and hover effects over `previewArea` are hidden behind it, and clicks
  inside it bypass QML. Rounded corners come from `SetWindowRgn` and are
  hard-aliased; there is no per-pixel alpha. The fallback is therefore a
  diagnostic/bring-up path, not the production preview.
- **Browser airspace** (same Win32 limitation). The WebView2 page sits above all
  in-scene QML. The address bar/buttons stay outside `browserArea`; root-level
  overlays and Item popups set `browserBridge.covered` to hide the page. QML
  cannot be drawn over the page, and clicks inside it bypass QML. The C++ host
  is a temporary integration slice; production moves to wry + HWND (see the
  Custom/Browser dock section).
- **Fallback gradient differs.** `D3DRenderer` draws a smooth two-colour
  gradient without the shared path's orientation bars or sweep, so the two
  paths are not pixel-identical by design.
- **Re-scan/exit join is synchronous.** `ferrous_engine_destroy()` joins the
  async worker and stops render/audio/Link. When Re-scan or close lands during
  `starting`/`applying`, the GUI thread can pause for several seconds (measured
  ~5 s mid-start in this environment; 53 ms when idle). Correctness is
  preserved; a background destroy plus a "restarting" placeholder would keep
  the UI animating during that join.
- Settings: the window reads and writes the **live engine document**
  (`ferrous_engine_settings_json`) and applies the whole document through the
  async path. Presets are stored by the config service in
  `%APPDATA%\Ferrous Studio\settings-presets.json` (or `FERROUS_CONFIG_DIR`);
  the Qt shell still does not load the live `settings.json` file or a profile
  itself, so the egui and Qt shells must not share a live profile once real
  profile loading lands. The remaining schema gaps (options sources, file vs
  folder paths, object sub-schemas) are listed in “What Settings still lacks”.
- **Soundboard has no audio backend yet.** `padTriggered` / `padReleased` /
  `stopAllRequested` only log and update the status bar; pad edits persist to
  `%TEMP%\ferrous-qt-soundboard.json` (or the verify dir). No sound is played,
  the pad visual is local. The pad hotkey is now registered by the global
  hotkey bridge and triggers the same pad path, but `RegisterHotKey` has no
  release event, so a Hold pad cannot stop on key release yet; there is still
  no file picker. See “Soundboard dock (stub audio)” for the FFI hook. The dock
  is closed by default and reopened from View → Soundboard.
- **Ferrous Link reset and receiver lifetime.** The Link dock's Reset clears the
  receiver's quality window, not its lifetime counters or the sender's; a reset
  receiver reads "waiting for frames" until the next window fills. Receiver rows
  exist only while the engine has a running receiver, and `LinkQuality` has no
  RTT/latency field, so there is no selected-receiver RTT line (KI-31). Sender
  codec/fps come from the saved settings document, not the runtime snapshot.
- **TikTok needs both DLLs.** `TikTokBridge` loads `ferrous_tiktok_ffi.dll`
  dynamically; without it the two docks show “TikTok bridge unavailable” and
  nothing else changes. Sign-in needs Streamlabs in the browser, the room feed
  needs a public @handle and an actually live account, and the key hand-off
  needs a `ferrous_ffi.dll` with `ferrous_stream_start` — otherwise the dock
  reports “output FFI not wired” and discards the credentials. Gift images are
  not downloaded, and settings edited during an open room are subject to what
  TikTok accepts after creation. No real login is possible (or attempted) in an
  offline evidence run.
- The Mixer and Controls panels are engine-backed (audio mixer ABI with
  solo/master/device/loudness, output ABI with the pending-state contract);
  Scenes, Sources, Properties, the engine lifecycle/status, the preview paths,
  the Soundboard pad model and the TikTok LIVE/chat docks are wired. The
  remaining placeholders are the auxiliary P1-6 multiview renderer and the
  soundboard's audio backend.
- Screenshots are SDR `PrintWindow` captures at DPR 1.0 and forced DPR 1.25;
  mixed-DPI multi-monitor moves were not exercised in this slice.
- The engine status renderer string is populated by the engine's render thread
  shortly after create; the first chip text can read
  `engine: running · v1.1.6 · 1 scene` for under a second before it becomes
  `engine: GPU · v1.1.6 · 1 scene`.

No `app/`, `crates/`, `docs/`, `dist/`, `release/`, `Cargo.*`, other spike
directory or git history was modified. All changes are under `ui-qt/`; no commit
was made.
