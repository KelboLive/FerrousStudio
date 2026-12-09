# Qt UI Migration Inventory

Branch `ui/modern-shell` (HEAD `71eb427`, 2026-12-04). The survey of the egui/eframe shell in `app/src` (~29 files, 8,339 lines in `app.rs` alone) below was written to drive a C++/QML Qt Quick Controls shell; it is kept as the source inventory. **§1.1 is the status of what the Qt shell actually contains now** and supersedes the planned component names where they differ. §1–§4 are estimates from the egui tree; §5–§6 have been partly overtaken by the landed shell and say so where they have. Engine work is excluded.

The UI is immediate-mode: every panel paints itself each frame from `FerrousApp` state, and `egui_stack` owns dock geometry. Qt will be retained-mode, so the main work is (a) a model/command boundary to Rust, (b) one QML component per panel, (c) a docking host and persistence layer.

## 1. Docks and panels

All docks are `egui_stack` tabs with a 34/36 px header, close button, drag-to-split/float and per-tab persistence (`app/src/app.rs:5209-5256`, `7607-7695`). There are no explicit per-dock minimum sizes: constraints come from preset split ratios, content minimums, and floating defaults (`340x380` for normal docks, `640x380` for "wide" docks: Stats, Performance, Vertical, Soundboard — `app/src/layout.rs:402-421`). Main window: 1440x860, min 960x600 (`app/src/main.rs:76-84`).

The table is the **egui source** inventory. The last column is the port target; §1.1 lists which
component actually exists and what it does.

| Dock (`layout.rs:19-38`) | Content | Behaviour / size | QML component (planned name) |
|---|---|---|---|
| `Preview` | Program/preview texture, badges, transform handles, context menu (`app.rs:5450-5527`, `5714-6111`) | Canvas, no scroll; float 340x380; cannot close while it is the only canvas (`layout.rs:341-347`) | `PreviewDock` (Image/TextureItem) + `CanvasEditor` overlay |
| `Vertical` | 9:16 canvas with own placements (`app.rs:5417-5448`, `5718+`) | Canvas; wide, float 640x380; can replace Preview | `VerticalCanvasDock`, same editor with `vertical=true` |
| `Scenes` | Scene list, 26 px rows, rename inline, context menu, bottom toolbar (`app.rs:1387-1534`) | Own vertical scroll; float 340x380 | `ScenesDock` (`ListView` + `DockToolbar`) |
| `Sources` | 28 px rows, eye/lock/vertical toggles, inline rename, F2/Del/Ctrl+C/V, full OBS-style context menu (`app.rs:1546-1893`, `7770-8000`) | Own vertical scroll; float 340x380 | `SourcesDock` (`ListView` delegates, `Menu`, `RenameField`) |
| `Controls` | Start/Stop stream & record, replay, virtual camera, Studio Mode, Settings/Recordings (`app.rs:3683-3778`); Simple variant (`3781-3856`) | Fixed-height stack, compact below ≈316 px (5×40 + chrome rows); float 340x380 | `ControlsDock` (+`SimpleControls`) |
| `Mixer` | Horizontal/vertical channel strips: meter, fader, mute, monitor, groups, context menu (`app.rs:3961-4455`, `mixer.rs:334-721`, `1036+`) | 86 px strips, horizontal scroll in vertical mode; float 340x380; 33/100/250/500 ms repaint | `MixerDock` + `ChannelStrip` (custom painted item) |
| `Properties` | Selected source settings/transform/filters (`app.rs:4794-5183`, dispatch `3084-3097`) | Scrolls (dock default); float 340x380; normally closed, opened from source menu | `PropertiesDock` (`Loader` by source kind) |
| `Stats` | ~19 readouts, progress bars, output table, multi-column reflow, "Choose stats" (`docks.rs:630-967`) | Wide, float 640x380; 1-4 columns at 300 px; 250 ms refresh | `StatsDock` (`GridLayout`, `Repeater`) |
| `Performance` | CPU/GPU graph, per-source cards with sparklines, sort by cost (`docks.rs:986-1592`) | Wide, float 640x380; 1-4 cards at 330 px; samples 4 Hz | `PerformanceDock` (`Shape`/custom graph) |
| `TikTok` | Streamlabs sign-in, room title/category, go/end live (`app.rs:3016-3063`; UI in `crates/ferrous-tiktok/src/dock.rs:601+`) | Scroll; float 340x380; lazily built (tokio thread) | `TikTokDock` (UI rewrite; reuse service) |
| `TikTokChat` | Live chat, gifts, follows, viewer count (`app.rs:3065-3083`; `crates/ferrous-tiktok/src/live`) | Scroll; float 340x380 | `TikTokChatDock` |
| `Soundboard` | Configurable pad grid, hold modes, inline editor (`app.rs:4456-4793`) | Wide, float 640x380; pads 96 px wide, 44-64 px high; own scroll | `SoundboardDock` (`GridView`/`Repeater`) + `PadEditor` |
| `Custom(id)` | Web page (WebView2 child) or placeholder (`app.rs:5261-5326`) | Canvas, no scroll; float 340x380 | `BrowserDock` (`WebView`/`WebEngineView`) |

Layout mechanics to reproduce:

- Dock IDs are stable strings (`layout.rs:56-71`) — use them as QML object names / KDDockWidgets ids so settings and saved layouts map 1:1.
- Presets: Ferrous (19% left, 42% Sources split, 30/40% right, Mixer below), Classic, Analytics, Vertical, Simple (`layout.rs:107-176`).
- Close/reopen restores to the last panel-mate (`anchors`, `layout.rs:305-337`, `362-400`); float/dock-back (`402-433`); always keep one canvas (`437-447`).
- Persistence: RON tree in `UiSettings.layout`, named layouts in `saved_layouts` (`layout.rs:476-482`; `crates/ferrous-core/src/settings.rs:728-730`); dirty-revision write-back (`layout.rs:180-191`, `270-291`).
- Migrations: `layout_rev` 1 = Properties closed, 2 = simple mode (`layout.rs:241-258`); `advanced_layout` parks the full layout while Simple is on (`layout.rs:600-614`; `settings.rs:763-765`). Preserve this when moving to KDDockWidgets' JSON `LayoutSaver`.
- Lock layout disables dragging/closing; Simple mode also locks (`app.rs:5211`, `5234-5235`). Tab context menus, close-all/collapse buttons are disabled (`5233-5238`).

KDDockWidgets mapping: one `DockWidget` per variant with a QML guest item; `MainWindow` hosts the central dock area. Its tab bar needs a style delegate to reproduce the 2 px accent underline and hidden close-all buttons. Its `LayoutSaver` replaces the RON tree, but the Rust `Layout` model should remain the canonical migration/validation layer (see risks 1-2).

### 1.1 Landed Qt shell docks (HEAD `71eb427`)

The Qt shell has **16 KDDW dock ids** (`ui-qt/Main.qml:700-918`) and persists them in the
`ferrous.dock-layout` envelope at **schema v10** (`ui-qt/docklayoutcontroller.cpp`; v10 added
`vertical` in `776cd2a`). Ids are the stable strings from §1, so settings and saved layouts map
1:1. A v9-or-older envelope is refused before restore and the default layout is kept.

| id (schema v10) | Title | Default | State in the tree | Evidence |
|---|---|---|---|---|
| `scenes` | Scenes | left split, 250 px | **Engine-backed** list + CRUD; `ScenesPanel` | `c792658`, `e15de1b` |
| `sources` | Sources | left, below Scenes, 300 px | **Engine-backed** active-scene list, visibility, rename, move, keyboard reorder; `SourcesPanel`. Add Source is catalog-driven (18 kinds with pickers, F-10) | `c792658`, `e15de1b` |
| `preview` | Preview | centre | **Live**: engine shared D3D12 preview ring in `TextureItem`, local D3D11 gradient for first paint/fallback, native child-HWND swapchain as the diagnostic last resort; `PreviewPanel` | `f49f2c9`, `6280c58` |
| `controls` | Controls | right split, 340 px | **Engine-backed** record/stream/replay/vcam with the pending-state contract; `ControlsPanel` | `73b229f`, `34c0ad4` |
| `properties` | Properties | right, below Controls, 300 px | **Engine-backed** selected-source transform/filters; hosts `vst3` and `filters` as tabs; `PropertiesPanel` | `c792658`, `e15de1b`, `9251107` |
| `vst3` | VST3 | tab in the Properties group | Plugin picker/scan, parameters, programs, state, plugin-owned editor in a Win32 child HWND; `Vst3Panel` | `5377228`; scan-cache ABI `b23b901` |
| `filters` | Filters | tab in the Properties group | Schema-generated chain editor with Apply/Revert and presets; `FiltersPanel` | `9251107` (ABI `bb86d17`) |
| `mixer` | Mixer | bottom split | **Engine-backed** channel strips, meters, global solo, master fader + EBU R128 loudness, live device switch; `MixerPanel`/`ChannelStrip` | `6bcce9b` (audio ABI `1cb64a7`) |
| `stats` | Stats | tabbed bottom-right | Live engine readouts from a 250 ms sample, output/destination table, "Choose stats"; `StatsPanel` | `d9152ba` (ABI `07ea8b7`) |
| `performance` | Performance | tabbed bottom-right | 30 s CPU/GPU/frame/GPU-time graphs, stage costs, encoder card; per-source cost is **not exposed** (KI-24); `PerformancePanel` | `d9152ba` |
| `browser` | Browser | **closed** tab in Controls; View → Browser | WebView2 native child over `BrowserPanel.browserItem`, with the airspace guard | `cecc4e6`, `03bcfcb` |
| `soundboard` | Soundboard | **closed** tab in the bottom-right group; View → Soundboard | 4x4 pad grid + inline editor, persisted pad JSON, **engine-backed playback** through `soundboardstore` (`ferrous_soundboard_play/release/stop_all/playing_json/set_ducking`) | `a3363b7`, `47884ad` |
| `tiktok` | TikTok LIVE | **closed** tab in Controls; View → TikTok LIVE | Headless service through `ferrous_tiktok_ffi.dll`; stream key handed off without echoing | `0e3057c` |
| `tiktok-chat` | TikTok LIVE Chat | **closed** tab in the bottom-right group; View → TikTok LIVE Chat | Bounded room feed + live numbers | `3fd7f05` |
| `multiview` | Multiview | **closed** tab in the bottom-right group; View → Multiview / projectors dock | Config/geometry preview + presets (2x2/3x2/3x3/1+5), 27 px tile rows, real projector cards (CLOSED/OPEN/LIVE, screen, Open/Close/Close all) backed by the program shared ring; no CPU multiview grid compositor | `c584267` (ABI `1959504`), `10c2ca2` |
| `vertical` | Vertical | **closed** tab beside Multiview; View → Vertical canvas dock | 9:16 canvas with the live engine vertical target (shared texture, no read-back) over the placement boxes and safe areas; schematic when the target is not publishing. Apply replaces the scene's `Scene::vertical` array through `set_collection` and re-reads it | `776cd2a` + `10c2ca2` |

Not in the shell yet (do not describe these as present):

| Item | State | Reference |
|---|---|---|
| Preview canvas editing (drag/resize/8 handles/rotate/crop/snapping) | **Done** (`47884ad`): `CanvasEditor.qml` on both the program and vertical canvases; groups stay move-only | `docs/wip/ui-parity/CANVAS-EDITING.md` |
| Studio Mode / transitions / live vertical texture | **Done** (`10c2ca2`): 16:9 preview pane off by default, GPU transition mix, vertical target bound in the dock | `docs/wip/ui-parity/{STUDIO-MODE,TRANSITIONS-GPU}.md` |
| Multiview grid compositor (a rendered N-up program grid) | Absent; the panel edits `ferrous.multiview/1` and draws the geometry, and projector windows are live | `c584267`, P1-6 |
| Projector windows | **Done** (`10c2ca2`): program projector windows on the shared ring, per-scene targets refused with the engine reason | `docs/wip/ui-parity/PROJECTOR-OUTPUT.md` |
| Hotkey record-a-chord capture | **In progress in the working tree**: `ui-qt/hotkeysbridge.{h,cpp}` plus the Settings/Hotkeys QML (`SettingsDialog.qml`, `SettingsField.qml`, `Main.qml`, new `HotkeyListField.qml`) are modified at HEAD `71eb427` (capture object, `resolveChord`, row transforms). Committed state is the typed Keys field + read-only registration panel | `ff220f5`; `git status ui-qt` |
| Soundboard audio playback | **Done** (`47884ad`): engine soundboard over FFI, store + panel wiring; the audible-device pass is manual | `docs/wip/ui-parity/SOUNDBOARD-PLAYBACK.md` |
| Tray, update check, crash-reporter UI, OS file drop/drag-out, image clipboard | Absent from `ui-qt` (tree search at HEAD) | §4 rows below |

### 1.2 View menu and toolbar (actual entries)

`ui-qt/Toolbar.qml` is the whole chrome: a read-only SCENE label, the theme/glass buttons, the
View menu, LAYOUT Save/Restore/Reset, the child-HWND toggle, and Record/Stream buttons bound to
the Controls slots.

| Entry | Action | State / evidence |
|---|---|---|
| Settings… | Opens `SettingsDialog.qml`: 8 schema tabs + Hotkeys (with the registration panel) + Remote control | `42cb817`, `ff220f5`, `2d4deb3` |
| Setup & Benchmark… | `SetupDialog.qml`: bounded auto-tune sweep, recommendation, Apply | `34c0ad4` (ABI `65980b3`) |
| Pre-flight checks… | `PreflightDialog.qml`: five checks with safe fixes | `a6ece0a` |
| Import from OBS… | `ObsImportDialog.qml`: preview, confirm, separate profile apply | `a6ece0a` |
| Save diagnostics… | `DiagnosticsDialog.qml`: consent preview, one local zip, never uploads | `a6ece0a` |
| Browser dock / Soundboard dock / TikTok LIVE dock / TikTok LIVE Chat dock / VST3 plugin dock / Filters dock / Multiview / projectors dock / Vertical canvas dock | Open or focus the matching closed dock; the check state follows `isOpen` | `Main.qml:113-123`, `Main.qml:215-241` |
| Open in external browser | Disabled placeholder in the View menu; **no handler** | `Toolbar.qml:377-380` (`enabled: false`) |
| LAYOUT Save / Restore / Reset | `DockLayoutController` save, validated restore with rollback, reset to the startup default | `d52ac10`; "Persistence envelope" in `ui-qt/README.md` |
| Child HWND fallback | Switches the Preview to the native child-HWND swapchain (shared texture paused) | `PreviewController`; `ui-qt/README.md` "Preview paths" |
| Record / Stop record, Stream / End stream | Same `ControlsBridge` slots as the Controls dock | `73b229f`, `34c0ad4` |
| Graphite / Studio Glass / Broadcast; S / L / F | Theme and glass-level **buttons** (S/L/F are labels, not keyboard shortcuts) | `Toolbar.qml:202-252`; `1`/`2`/`3` and `Ctrl+,` are the shortcuts |

First-run migration is not a menu entry: `FirstRunDialog.qml` opens once when a legacy profile is
found, and Settings → "Migrate from the classic app…" re-runs it (`af60515`).

## 2. Widgets and interactions

Occurrences across `app/src/*.rs` (includes dialogs/tests): `on_hover_text` 94, `selectable_value` 61, `DragValue` 51, `TextEdit` 46, `ComboBox` 43, `Slider` 36, `menu_button` 25, `Grid` 23, `ScrollArea` 21, `rfd::FileDialog` 20, `egui::Window` 17, `Popup` 16, `context_menu` 11, `color_edit_button` 10, `CollapsingHeader` 9. No `TableBuilder`, no OS file drag-and-drop, no `egui::Modal`, no tray/OS notifications.

| egui construct | Where | Qt Quick replacement | Notes / gap |
|---|---|---|---|
| `ScrollArea` (vertical/horizontal, id-salt, auto-shrink, min-scrolled-height) | Scene/source/soundboard/stats/perf lists; mixer horizontal | `ScrollView`, `ListView`, `TableView` | egui's min-height/auto-shrink behaviour must be rebuilt; virtualise long lists (`ListView` with fixed delegate height) |
| `Grid` (striped, 2-6 col) | Settings forms, outputs table, OBS props, VST3 params | `GridLayout`, `TableView` | Outputs table (`docks.rs:860-894`) is a real table; others are form grids |
| `ComboBox` | Devices, scenes, services, filters, modes | `ComboBox` | Editable/filterable combos (window/game/VST3 search) need custom `Popup` + `TextField` |
| `DragValue` (drag, range, speed, suffix/prefix) | 51 numeric settings, canvas sizes, audio sync, color sizes | `SpinBox` + custom drag layer | **No direct equivalent**: SpinBox lacks click-drag; build `DragSpinBox` |
| `Slider` | Filter parameters, benchmark length, pad volume | `Slider` | Mixer fader is custom (`mixer.rs:516-721`), not `Slider` |
| `TextEdit` single/multi/password | Search, rename, keys, text source, JSON | `TextField`, `TextArea`, `EchoMode.Password` | IME/undo/menu differences; JSON validation stays in C++/Rust |
| `color_edit_button_srgb(_unmultiplied)` | Pad, source color/text/outline/background, OBS props | `ColorDialog` + custom swatch popup | Alpha and "Default/Reset" are app-specific; build `ColorField` |
| `context_menu` + nested `menu_button` + radio/checkbox items | Scenes, sources, mixer strips, pads, canvas, docks | `Menu`/`MenuItem`/`MenuSeparator`, `ButtonGroup` | 3-level menus, dynamic enable states, hover tooltips; keep `Menu` per row/panel |
| `egui::Window` (non-modal, `open`, default size) | Settings, Add Source, source props/filters, audio props, preflight, setup, wizard, OBS import, custom docks | `Window`/`Dialog`/`Popup` | App treats them as non-modal tool windows; QML `Dialog`/`Popup` modality and native window flags differ and must be set explicitly |
| `CollapsingHeader` | Controls "More", troubleshooting FAQ | custom `Expander` | **No Qt Quick Controls equivalent** (`Collapse` is not in Controls 2) |
| `on_hover_text` / `on_hover_ui` | 94 tooltips, branded logo tooltip | `ToolTip` attached / `HoverHandler` | Rich-content tooltips need `contentItem`; delay/dismiss parity |
| Pill / badge / `Frame` cards | Totals, status, dock titles | `Rectangle` + `Label` component | Trivial, but spacing/typography tokens matter |
| `checkbox`, `selectable_value`, `selectable_label`, `toggle_value` | Settings, tabs, sort toggles | `CheckBox`, `RadioButton`+`ButtonGroup`, `TabButton` | Segmented "Simple/Advanced" needs custom control |
| Toast overlay with Undo/Fix/Open actions | Bottom-right, `app.rs:6327-6375` | custom `ToastHost` overlay | **No toast/notification primitive**; model list + enter/exit transitions |
| Inline spinner/progress | Encoder probe, benchmarks, setup | `BusyIndicator`, `ProgressBar` | Formatting/text stays in C++ |
| Canvas drag: move/resize 8 handles/rotate/crop, snapping, Alt/Shift modifiers, cursor changes | `app.rs:5865-6110` (+`ferrous_core::Transform`) | `PointerHandler`/`DragHandler` on custom `CanvasEditor` item | egui coordinates/hit-testing must be ported; this is the largest custom interaction |
| Mixer fader drag, wheel, keyboard (arrows/Home), double-click reset | `mixer.rs:516-721` | custom `Fader` item | Needs pointer capture, keyboard role, accessibility value |
| Dock tab drag, split zones, floating windows | `egui_stack` (`layout.rs:493-592`) | KDDockWidgets drag/drop | Snap-guide styling (8 px radius, 30% edge band) must be themed in the library |
| OS file drop / drag-out / image clipboard | none found | `DropArea`/`QDrag`/`QMimeData` | Not present today; do not invent parity work unless requested |

Dialog/window inventory (all currently non-modal `egui::Window` unless noted):

- Settings: 720x560, 8 tabs + search; General merges Appearance/Accessibility/Helpers (`app/src/settings_ui.rs:42-51`, `341-483`, `1271-1410`).
- Add Source: type list + tile grid + existing-source reuse (`app/src/add_source.rs:211-370`).
- Source Properties / Filters: separate 440 px windows, one part each (`app/src/app.rs:3613-3668`); the same content feeds the Properties dock (`4803-5183`).
- Audio channel properties: tracks, sync offset, monitoring, filter chain (`app/src/app.rs:6115-6324`).
- Custom Browser Docks editor: name/URL table, common presets, apply/cancel (`app/src/app.rs:5330-5415`).
- Pre-flight: list of checks with one-click fixes (`app/src/app.rs:6494-6585`); Setup & Benchmark (`app/src/setup.rs:241-407`); auto-config wizard (`app/src/wizard.rs:39-121`); OBS import wizard (`app/src/obs_import.rs:79-330`).
- Benchmark presets (`app/src/presets_ui.rs:134-227`, `228-420`), troubleshooting/FAQ and first-run tour (`app/src/help.rs:28-135`), command palette (`app/src/palette.rs:55-259`), import report and session-key prompt (`app/src/app.rs:2826-2893`, `2975-3004`).

## 3. Theme

Three shells share one skin (`app/src/theme.rs:17-57`): Graphite (neutral, blue accent), Studio Glass (translucent violet/teal over a static glow), Broadcast (near-black, red tally, tighter corners).

| Token | Graphite | Glass | Broadcast |
|---|---|---|---|
| bg / panel / surface | `#08090c` / `#101318` / `#191e26` | `#05030c` / `#17112a` / `#241d42` | `#0a0a0b` / `#141416` / `#1e1e22` |
| border / text / muted / faint | `#242b36` / `#e9edf4` / `#8b95a7` / `#5d6879` | `rgba(185,167,255,43)` / `#f1ecff` / `#b4a7d1` / `#8b7aa9` | `#2d2d34` / white / `#9c9ca6` / `#6a6a74` |
| accent / accent2 / on-accent | `#6aa7ff` / `#a78bfa` / `#07101f` | `#c084fc` / `#5eead4` / `#170a2b` | `#ff3b30` / `#ff8a3d` / white |
| radius / radius-sm / tab / pad | 12 / 8 / 34 / 12 | 16 / 11 / 36 / 9 | 6 / 4 / 34 / 10 |

Data: `theme.rs:59-128`. Glass levels 0 solid / 1 frosted / 2 full (`131-132`, `175-195`); the three blobs are centre fraction, radius fraction, colour and alpha (`97-101`): violet `#8b5cf6` a77, teal `#2dd4bf` a41, pink `#ec4899` a36. High contrast replaces the palette and disables glass (`197-260`); `line_soft` is a 17% lavender hairline on Glass and 60% border elsewhere (`262-273`). Geometry/type tokens: `radius`, `radius_sm`, `tab_height`, `pad`, `gap` (8, 9 on Glass), uppercase headers on Broadcast (`286-324`). Live/rec/ok/warn are fixed (`354-365`).

- Fonts: Segoe UI Variable → Segoe UI, Segoe UI Semibold → bold, Consolas → Cascadia Mono (`app/src/fonts.rs:22-112`); scale: Small 10.5, Body/Button 12.5, Heading 16 (display face), Mono 12, display 26, caption 10.5, dock 10 (`theme.rs:489-502`).
- Chrome: `chrome()` is a 2-3% white film on Glass, else bg; `panel_fill()` is 4% white on Glass, else panel (`369-386`); `tint()` fades colours only when glassy (`388-399`).
- Shadows: window blur 40, popup blur 24, offset y=10, black a110 (a200 high contrast) (`435-442`). Window/corner radii r+4 / r (`430-431`); selection/focus 2 px accent (3 px high contrast) (`444-476`).
- Backdrop: static mesh, not animated (`511-564`). Full glass strength 1.0 / light 0.6; each blob is a 40-segment fan with 3 falloff rings.
- Glass bodies: top-to-bottom white film 6→0 plus 1 px top/left highlight a14 (`623-651`); sheen diagonal white a8 and edge a16 (`654-688`); gradients built from a 36-vertex rounded fan (`692-761`).
- Dock chrome: 3 px separators (6 px hit area), active tab = label + 2 px accent underline (no pill), hairline body tile, 1 px inner border, radius 12/16/6 (`layout.rs:493-592`). Snap guides use accent a18 fill / a35 selection / 2 px stroke, 8 px radius (`571-590`).

QML expression:

- A `Theme` singleton exposing the active palette, glass level, `highContrast`, radii, tab height, padding, gap, fonts and semantic colours; derive high-contrast values once, not per binding. Palette data can be generated from `theme.rs` or exposed by the Rust bridge; do not hand-edit three copies of QML colours.
- `GlassBackdrop`: render the three radial gradients once into a texture (or a `ShaderEffect` whose `layer.enabled` caches it) and repaint only on resize. Avoid live blur: the current glass is a fake white film over an in-app glow, not desktop blur. A full-screen blur (`MultiEffect`) every frame will cost more than the egui mesh.
- Panels: translucent `Rectangle` (`Theme.panelFill`, `Theme.lineSoft` border, `Theme.radius`) with a `LinearGradient` sheen; floating KDDockWidgets windows have no shared backdrop, so use the solid panel colour there (documented visual difference).
- Shadows: `MultiEffect`/`DropShadow` on primary buttons and floating windows only, never on list rows. Each effect allocates an FBO.
- Icons: the 13 icons are hand-painted geometry (`app/src/icons.rs:14-29`); port them to SVG/QPainter. Many labels also use emoji (`📁 ⚙ 🗑 ✏ ▶ ✔ ✖`), so ship Segoe UI Emoji coverage or replace with SVG.
- Performance-sensitive: full-window shader, transparent stacked layers, shadows, backdrop resize, per-frame meter/sparkline painting, and `ui_scale` 0.85-2.0 (theme.rs:479-502; settings_ui.rs:1385-1401). Disable effects when `motion == 0` or high contrast is on.

## 4. Platform features

| Feature | Current implementation (egui) | Qt plan / risk | Qt shell status (HEAD `71eb427`) |
|---|---|---|---|
| WebView2 docks | `wry` child HWND positioned over the dock; z-order handled by `covered()`; hidden when menus/floats overlap; one shared profile (`app/src/webdock.rs:22-43`, `142-238`) | Prefer `QtWebEngine` (composites in-process rather than a WebView2 child HWND; verify on the target Qt) or QtWebView/WebView2 (native child, same z-order problem). Packaging size, sign-in profile, DPI and focus are the risks | **Landed, not as planned:** C++ `WebViewHost` over WebView2 with the airspace guard (`cecc4e6`, `03bcfcb`); `wry` remains the production target (`QT-DECISIONS.md`, `ui-qt/README.md`) |
| Projector window | Immediate egui viewport, double-click fullscreen, cursor hidden, Esc exits (`app.rs:2150-2203`) | QML `Window` on chosen `Screen`, `visibility: FullScreen`; preview texture sharing (risk 3) | **Landed** (`10c2ca2`): program projector windows on the shared ring's fence lease, screen choice, fullscreen/close; per-scene targets refused with the engine reason |
| Source projector | Same pattern, one source at a time (`app.rs:2340-2409`) | `Window` + `Image`; engine source view already exists (`Engine::source_view`) | **Absent** |
| Multiview | Separate window, 2-4 column scene grid, click to switch, starts non-live sources (`app.rs:2411-2529`) | `Window` + `GridView` + per-scene textures; expensive (many previews) | **Config/geometry preview only** (`c584267`, ABI `1959504`); no compositor, no window (P1-6) |
| VST3 editor | Plugin creates its own native HWND on its own thread (`app/vst3_ui.rs:264-275`; `crates/ferrous-vst3/src/editor.rs:100-180`) | Keep as top-level native window; do not embed in QML; watch focus/z-order/DPI | **Landed** (`5377228`): plugin-owned editor in a Win32 child HWND clipped to the placeholder, reparented on float; scan-cache ABI `b23b901` is not yet resolved by `vst3bridge.cpp` (it still calls `ferrous_vst3_scan_json`) |
| TikTok LIVE + chat | App wrapper (`app/tiktok.rs:16-31`); panel UI lives inside `ferrous-tiktok` with egui (`dock.rs:601+`) | Rewrite panel/chat UI; keep auth/room service. Split the crate's `egui` feature before deleting it | **Landed:** service split `f1ebbd4`, docks `0e3057c`, `3fd7f05` |
| Remote control | obs-websocket-compatible server (`app/remote.rs:30-90`), UI in Settings (`settings_ui.rs:1436-1470`) | Reuse `ferrous-remote`; reimplement the adapter that calls `FerrousApp` methods (`remote.rs` is UI-coupled) | **Landed** (`2d4deb3`): `remotebridge` + dispatcher over the real FFI, Settings → Remote control; `ws://` only, studio ops 205, unknown types 204 |
| Global hotkeys | `global-hotkey` manager, press/release events, re-register on change (`app/hotkeys.rs:16-89`) | Reuse manager; replace egui repaint wake with a Qt signal/`invokeMethod`; hold-pad release semantics must survive | **Registration/dispatch landed** (`ff220f5`, staged `fa30342`); `RegisterHotKey` has no key-up, so a Hold pad is one-shot. Record-a-chord capture is **in progress in the working tree** |
| Tray | none found | Not a parity item; add `QSystemTrayIcon` only as a new feature | **Absent** (tree search) |
| Update check | GitHub API on a thread, result as toast (`app/update.rs:39-140`), Help menu entry (`app.rs:1258-1261`) | Reuse fetch logic; replace toast/presentation | **Absent** from `ui-qt` (tree search); `ferrous-update-ffi` exists but is not staged by `package-qt.ps1` |
| Crash/logging | Panic hook + native crash log, rotated `ferrous-studio.log` (`main.rs:60-90`, `app/crash.rs:9-145`) | Reuse unchanged in the Rust host process | **Log file landed** (`515c6c0`) and the diagnostics tail is wired (`6bcce9b`); no crash-reporter UI in `ui-qt` |
| Diagnostics | Zip of log, redacted settings, monitors/encoders (`app/diagnostics.rs:33+`; Help menu `app.rs:1250-1256`) | Reuse; expose via bridge command | **Landed** (`a6ece0a`): consent preview + one local zip, never uploads |
| Drag-out / drop-in | Not implemented (only dock-tab and in-app canvas/fader drags) | No port; if added, `QDrag`/`DropArea` | **Absent** (no `DropArea` in `ui-qt/*.qml`) |
| Clipboard images | Not implemented; `Event::Copy`/`Paste` only for source/filters (`app.rs:1831-1853`) | Text clipboard via Qt; images are new work | **Absent** |
| Accessibility / keyboard | eframe `accesskit` feature (root `Cargo.toml:68`); manual `WidgetInfo` for hand-painted rows (`app.rs:1600-1611`), focus rings (`widgets.rs:172-177`), source-list Enter/Space/arrows (`app.rs:1641-1670`), palette/settings shortcuts (`app.rs:7008-7013`) | QML `Accessible.name/role/description`, explicit focus chain, `Keys` handlers on custom items; audit with Narrator. Custom-painted canvas/fader/strip need accessible values | **Partial:** `Accessible.*` only in `SoundboardPad.qml` (5 uses); no Narrator/keyboard audit. **Unverified** beyond the tree search |

## 5. Effort and risk

Phases (S ≤ 1 week, M 2-4 weeks, L 6-10 weeks, one dev, excludes engine changes):

| Phase | Scope | Est. |
|---|---|---|
| 0. Bridge + shell | `ferrous-ffi` (C ABI or local IPC) for settings/engine/commands/events; CMake + Qt 6 app; theme singleton; CPU preview upload; profile load/save | M |
| 1. Dock host | KDDockWidgets host, top/status bars, View menu, presets, lock, tab styling, float/dock-back, persistence + RON migration | L |
| 2. Core docks | Scenes, Sources, Controls, Mixer, Properties; models, context menus, tooltips, toasts, keyboard shortcuts | L |
| 3. Canvas + windows | Preview/Vertical editor (drag, handles, rotate, crop, snapping), Studio Mode, projector/source projector/multiview | L |
| 4. Settings + dialogs | 8 settings tabs + search, Add Source, source props/filters, audio props, preflight, setup, auto-config wizard, OBS import, custom docks, hotkeys/color editors | M |
| 5. Extras | Stats/Performance charts, Soundboard, TikTok + chat rewrite, browser docks, VST3, remote, update, diagnostics, accessibility pass | M-L |
| 6. Polish/cutover | Glass shader/shadows, DPI/zoom, IME, table/list performance, parity QA, packaging, feature flag | M |

**Phase status at HEAD `71eb427` (updated 2026-12-08):** 0 and 1 are done (`c07e209` FFI, `d52ac10`
dock host + versioned persistence, now schema v10); 2 is done for Scenes/Sources/Controls/Mixer/
Properties (`c792658`, `73b229f`, `6bcce9b`); 3 is **partial** - Preview is live, canvas editing and
Studio Mode are implemented (row above), and Vertical is live through the shared ring; projector,
source-projector and multiview **output** are absent; 4 is done for Settings, Add Source, Filters,
Pre-flight, Setup/auto-tune, OBS import, migration and hotkey list with chord capture; 5 is done for
Stats/Performance, VST3, TikTok, browser, remote, diagnostics and Soundboard (engine-backed audio),
with the accessibility pass still open; 6 is partial - the parity theme/GlassBackdrop and packaging
exist (`3110309`), while DPI/IME and parity QA remain.

Top 10 risks:

1. **Rust↔C++ boundary (resolved).** The original risk was that no `cdylib`/C ABI existed. `crates/ferrous-ffi` now exposes it and the Qt shell loads the DLL (`c07e209`); 14 further panel/dialog cdylibs are staged by `package-qt.ps1` (`docs/QT-ENGINE-ABI.md`). The remaining boundary work is a Link/audio panel and the P1-6 renderer, not the ABI.
2. **Dock persistence/migration.** RON tree + anchors + named layouts + `layout_rev` + `advanced_layout` (`layout.rs:180-258`) do not map directly to KDDockWidgets JSON. Dropping saved user layouts is a visible regression; write converters and golden tests.
3. **Preview texture interop (resolved for the program canvas).** The shell imports the engine's shared D3D12 preview ring into the Qt D3D11 RHI (`f49f2c9`, consumer-fence fix `6280c58`); CPU readback is no longer the production path. A second ring/slot for vertical, projector and multiview is still open (risk 3's multiplication problem moved there, not away).
4. **List/table performance and live models.** Scenes/sources/stats/perf were immediate-mode lists; QML delegates must not rebuild models per frame. Use fixed-height virtualised views, role-based updates, and throttle stats/perf to 4 Hz/250 ms as today.
5. **Mixer painting/animation.** Meters, gradients, hatching and ballistics (`mixer.rs:191-510`, `928-982`) at 30 fps. QML `Canvas` will not hold up; use a custom `QQuickItem`/`QSGGeometryNode` or cached `QQuickPaintedItem`.
6. **WebView2/WebEngine z-order and packaging (decided).** The shell kept a native child HWND and implemented a C++ `WebViewHost` over WebView2 (`cecc4e6`, `03bcfcb`); `QT-DECISIONS.md` keeps `wry` as the production target. The airspace rule still holds: no QML overlay, tooltip or in-scene popup can cover the page, and the page is hidden behind root overlays.
7. **VST3 native editors (landed).** The plugin's editor is a Win32 child HWND clipped to the placeholder, reparented on float, with DPI/focus handled (`5377228`). It remains outside the Qt scene graph, so the documented clipping/focus limits stay.
8. **Menus, tooltips, popups across floating docks.** 94 tooltips, 25 menu buttons, 11 context menus; QML popups need the right transient parent and must close when a dock floats or a window loses focus. KDDockWidgets' window stack complicates this.
9. **IME, shortcuts and accessibility.** Global hotkeys registered and dispatched (`ff220f5`), with record-a-chord capture in progress in the working tree; `RegisterHotKey` has no key-up, so Soundboard Hold pads are one-shot. Text entry (search, keys, JSON, stream key), CJK IME and QML accessibility remain a design pass, not a port.
10. **Theme fidelity vs GPU cost.** Full-screen backdrop + translucent panels + shadows + gradients + 3 shells + zoom 0.85-2.0. Recursive blur/shadows can be slower than the egui meshes; cache the static backdrop, limit effects, and test at 125/150/200% DPI.

## 6. Reuse vs rewrite

Reuse unchanged (Rust):

- All engine-side crates: `ferrous-core`, `-engine`, `-render`, `-capture`, `-encode`, `-nvenc`, `-output`, `-audio`, `-link`, `-vst3`, `-vcam`, `-obs`, `-plugins`, `-sysmon`, `-bench`, `-remote`. Only `ferrous-tiktok` has an optional `egui` feature for its panel UI; the rest are UI-free.
- Settings schema and profiles: `crates/ferrous-core/src/settings.rs:712-802`, profile JSON (`crates/ferrous-core/src/library.rs:145`). Add new optional QML layout fields with serde defaults; keep `UiSettings.theme/glass/motion` values as the theme contract.
- Logic that only happens to live under `app/`: `crash.rs`, `update.rs` fetch, `diagnostics.rs`, `preflight.rs`, `history.rs`, `hotkeys.rs`, remote server wiring (the obs-websocket request adapter is UI-coupled and needs porting), palette command definitions, settings `INDEX` search data, benchmark runner, VST3 scan/cache.
- Assets: `app/assets/icon-128.rgba`, `icon-256.png`, `logo-48.rgba` (`brand.rs:7-8`), `docs/icon.png`; convert RGBA to PNG for QML. Fonts are system files, not embedded (`fonts.rs:22-36`) — configure the same families in Qt.

Rewrite in QML/C++:

- `app.rs` chrome, panels, canvas, overlays, toasts, source menu, wizards (`8,339` lines); `layout.rs` dock model/persistence adapter; `theme.rs` (data reused, rendering reimplemented); `docks.rs` Stats/Performance UI; `widgets.rs`; `mixer.rs` painting; `settings_ui.rs`; `add_source.rs`; `setup.rs`; `wizard.rs`; `help.rs`; `palette.rs`; `presets_ui.rs`; `obs_ui.rs`; `vst3_ui.rs` filter body; `tiktok.rs` panel glue.
- `webdock.rs`: replace the `wry` host with Qt's web view; keep URL normalisation/sign-in popup policy (`webdock.rs:45-104`).
- `icons.rs`: port the 13 vector glyphs to SVG or a `QQuickPaintedItem`; emoji labels need replacement or font coverage.
- `ferrous-tiktok`: split service/auth/room logic from `dock.rs` UI; rewrite `TikTokDock::ui` and `LiveChat::ui`.
- `layout::serialize/parse` RON: either keep a small Rust helper exposed over the bridge or port the schema; do not silently discard existing layouts.

**What actually happened:** the Rust reuse held (the engine crates and settings schema are unchanged); the
"rewrite" list is now mostly written — Scenes/Sources/Controls/Mixer/Properties/Stats/Performance,
VST3 (native editor rather than a QML body), TikTok, browser, Settings, Filters, Setup/auto-tune,
pre-flight, OBS import, diagnostics, migration, remote, hotkeys and Soundboard (engine-backed audio)
all exist in `ui-qt`, along with canvas editing and Studio Mode. Still unwritten from the list:
projector/source-projector/multiview output windows, and the accessibility/IME pass.
`layout::serialize/parse` was replaced by the KDDW envelope (`d52ac10`) with the migration plan
reporting the old layout rather than applying it (`af60515`).

Suggested port order for parity: shell/theme → Scenes/Sources/Controls → Mixer → Canvas → Properties + source windows → Settings → Stats/Performance → Soundboard → dialogs/wizards → browser docks → TikTok → accessibility/IME polish.
