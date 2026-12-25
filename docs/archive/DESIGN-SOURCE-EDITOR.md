# Design: the Qt source editor, built from data

**Status:** implemented on `feat/source-editor` (catalog v2 + FFI slice B, bridge bindings, generated
Add Source/editor/pickers, verify cases) — see the status log at the end of this note. The design
below was written before the code; §2.1's `creatable`/`needs_pick` shapes were superseded by
`docs/DESIGN-SOURCE-EDITOR-PLAN` §1 and the implementation follows the plan.
**Scope:** how the Qt shell stops offering four source kinds with one transform body, and renders
every kind the engine can create — Add Source, a per-kind settings editor, the pickers, the save
path, and what the UI does when a device disappears — without a QML edit per engine variant.
**Read with:** [`PARITY-MATRIX.md`](PARITY-MATRIX.md) rows S-03/S-04, `QT-ENGINE-ABI.md` (removed with the Qt shell)
§2.4, [`DESIGN-SCENE-GROUPS.md`](DESIGN-SCENE-GROUPS.md) (source semantics and the nested/clone
defects this note inherits), [`GPU-BUDGET.md`](../GPU-BUDGET.md) (binding),
[`STARTUP-UI-BUDGET.md`](STARTUP-UI-BUDGET.md) (enumeration is lazy, not at launch),
[`PLUGIN-ISOLATION.md`](../PLUGIN-ISOLATION.md) §M1 (the retry/backoff text).

---

## 1. What exists today (verified in this tree)

### 1.1 Every `SourceConfig` variant, and whether the engine runs it

`SourceConfig` has **17 variants** (`crates/ferrous-core/src/scene.rs:9-145`), labelled by
`kind_label` (`:152-172`). Fifteen are built by `ferrous_capture::create_source`; `scene` and
`clone` are composed by the engine and explicitly refused by the capture crate
(`crates/ferrous-capture/src/lib.rs:236-239`). Five of the fifteen are Windows-only
(`:330-382`).

| # | Kind (serde tag) | Label | Engine path | Stored address | Catalog fields (`crates/ferrous-ffi/src/capture.rs:524-687`) | Qt today |
|---|---|---|---|---|---|---|
| 1 | `display_capture` | Display Capture | WGC monitor, Windows (`capture:330-340`) | `monitor_index` (positional) | monitor_index · capture_cursor · max_fps | **yes**, hard-wired to monitor 0 (`enginebridge.cpp:1849-1853`) |
| 2 | `dxgi_display_capture` | Display Capture (DXGI) | DXGI Desktop Duplication, Windows; "prototype" (`scene.rs:19-20`, `capture:341-351`) | `monitor_index` | monitor_index · capture_cursor (inert, `scene.rs:23-24`) · max_fps | no |
| 3 | `window_capture` | Window Capture | WGC window, Windows; matched by **title substring** (`capture:352-362`, `wgc.rs:1253-1257`) | `title_contains` | title_contains · capture_cursor · max_fps | no |
| 4 | `game_capture` | Game Capture | WGC foreground/exe, Windows (`capture:363-375`) | `program` (empty = foreground) | program · capture_cursor · capture_audio · max_fps | no |
| 5 | `image` | Image | file, any OS (`capture:326`) | `path` | path | no |
| 6 | `color` | Color | synthetic, any OS (`capture:321-325`) | — | bgra · width · height | **yes** (`enginebridge.cpp:1838-1843`) |
| 7 | `test_pattern` | Test Pattern | synthetic, any OS (`capture:327-329`) | — | width · height | **yes** (`enginebridge.cpp:1844-1848`) |
| 8 | `video_device` | Video Capture Device | MF camera / FFmpeg (`capture:289-320`) | `device` (friendly name) | device · resolution · fps · audio_device | no |
| 9 | `text` | Text | CPU text render (`capture:172-194`) | `text`/`from_file`, `font` | text · from_file · font · size · bgra · outline · background · align · wrap_width | no |
| 10 | `scene` | Scene | **engine** composition (`capture:237-239`, engine `lib.rs:5566-5606`) | scene `name` | name (scenes) | imported rows only; cannot create (S-06) |
| 11 | `clone` | Source Clone | **engine** (`capture:237-239`, `lib.rs:5734-5756`) | item id | source (collection_items) | imported rows only; cannot create (S-05) |
| 12 | `browser` | Browser | WebView2/Edge (`capture:195-211`) | `url` | url · width · height · fps · css | no |
| 13 | `link_receiver` | Ferrous Link | network receiver (`capture:212-223`) | `sender` + `pin` | sender · pin | no |
| 14 | `plugin` | Plugin Source | plugin DLL (`capture:233-235`) | `plugin` | plugin · settings | no |
| 15 | `obs_plugin` | OBS Plugin Source | libobs helper process (`capture:224-232`) | `type_id` | type_id · name · settings | no |
| 16 | `application_audio` | Application Audio | WASAPI process loopback, Windows (`capture:277-288`) | `process` (image name) | process | **yes**, empty process (`enginebridge.cpp:1854-1856`) |
| 17 | `media` | Media Source | MF media / FFmpeg (`capture:240-276`) | `input` | input · looping · hw_decode | no |

**Counts.** 17 variants; **17 runnable on Windows**, 12 off Windows (the five Windows-only ones are
absent from the catalog there because the catalog filters on `cfg!(windows)` — `capture.rs:525-560`,
`:672-678`). The Qt shell **exposes 4** and has **no settings editor for any of them**. Of the 17,
**11 cannot be created meaningfully with their catalog default** (§2.2 `creatable`) — the FFI does
accept them (`crates/ferrous-ffi/src/scenes.rs:480-552`), but the capture crate then fails to open:
`"no device selected"` (`capture:295-297`), `"no window selected"` (`wgc.rs:1253-1255`), `"\"\"
isn't running"` (`appaudio.rs:70-71`), `"no media file selected"` (`capture:245-247`). A `scene`
with an empty name and a `clone` with id 0 pass the cycle check (`scene.rs:1153-1164` finds no scene
named `""`) and draw nothing — the D3/D5 family from `DESIGN-SCENE-GROUPS.md:119-121`.

### 1.2 The Qt shell today: four kinds, one body, one discarded field

- Add Source is a hand-written four-entry menu: Color, Test Pattern, Display Capture, Application
  Audio (`ui-qt/SourcesPanel.qml:330-338`), plus the same menu on the footer button (`:317-326`).
- `EngineBridge::itemJsonForKind` builds those four item documents and returns `{}` for anything
  else (`ui-qt/enginebridge.cpp:1834-1867`); the header states the limit (`enginebridge.h:157-159`).
- A **second label table** lives in the bridge (`enginebridge.cpp:1805-1832`) and duplicates
  `kind_label`, including variants the menu cannot create. Two tables, two sources of truth.
- Properties shows name, kind, visibility, native size/error and four transform fields
  (`ui-qt/PropertiesPanel.qml:23-45`, `:237-297`). Nothing per kind.
- The row model reads `item["source"]` (`enginebridge.cpp:1938`) and then **drops it**: the row
  carries `kind`/`kindLabel` and the transform, not the config (`:1941-1963`). A per-kind editor
  therefore cannot read its own values from `engineBridge.sources`. The Filters panel shows the
  precedent: it does not read the collection in QML either — it gets the selected item's chain from
  a dedicated `FiltersBridge` (`FiltersPanel.qml:19-22`, whose `filtersBridge` resolves the item
  server-side, `ui-qt/README.md:2136-2151`). The source editor needs the same kind of accessor.
- Native size and error already come from `ferrous_source_info`
  (`enginebridge.cpp:2240-2268`; `PropertiesPanel.qml:55-61`).

### 1.3 The ABI today: the catalog and three enumerations already exist

The sibling agent's work in the working tree (`crates/ferrous-ffi/src/capture.rs`, untracked; exports
wired in `crates/ferrous-ffi/src/lib.rs:59-60` and documented in `include/ferrous.h:704-751`):

| Call | Returns | Verified shape |
|---|---|---|
| `ferrous_capture_monitors_json` | `{monitors[],count}`: `index,id,device_name,friendly_name,x,y,width,height,dpi,scale,primary,refresh_hz,source` | `capture.rs:136-155`, tests `:882-904` |
| `ferrous_capture_windows_json` | `{windows[],count,limit:400,truncated}`: `hwnd` (hex), `title,class,process_id,process_name,capturable,rect,source` | `capture.rs:223-242`, tests `:906-925` |
| `ferrous_capture_cameras_json` | `{cameras[],count,limit:64,truncated}`: `id`(=friendly name), `name,device_path,source` | `capture.rs:294-318`, tests `:927-939` |
| `ferrous_source_kinds_json` | `{kinds[],count}`: `kind,label,default,engine_owned,note?,fields[]` | `capture.rs:731-742` |

`fields[]` entries carry `name,label,type,min,max,step,default,options,source,optional,note`
(`capture.rs:347-371`). `type` is one of `string,text,path,bool,int,float,color,choice,size,json,
outline,id` (`:431-493`). `source` names the list behind a choice: `monitors, windows, cameras,
audio_inputs, audio_outputs, scenes, collection_items, windows.process_name, files, plugins,
obs_plugins` (`QT-ENGINE-ABI.md:337-346`).

The catalog is generated from `ferrous_core::SourceConfig` by an exhaustive macro
(`capture.rs:495-522`): adding a variant fails to compile until it has an entry, and a test
deserialises every `default` back into `SourceConfig` (`:756-778`). **That is the load-bearing
property this design builds on.** The QML must not gain a kind table of its own.

Also already available and not yet bound in Qt: `ferrous_audio_devices_json` returns
`{outputs[],inputs[]}` (`crates/ferrous-ffi/src/audio.rs:959-989`), which fills the catalog's
`audio_inputs`/`audio_outputs`.

### 1.4 What the FFI cannot do today (the honest gap list)

"`ferrous_source_add_json` can create all 17" is true but not sufficient. What is missing:

1. **No metadata to build the menu or the create flow**: no `group`, no `synthetic`, no
   `creatable`/`needs_pick`, no per-kind `help`, no `secret`, no `accept` for path fields. The
   catalog distinguishes only `engine_owned` (`capture.rs:336-343`), which is not the same thing.
2. **No stable identity is stored.** Monitors are addressed by **position**
   (`scene.rs:13`, `:22`), windows by **title substring** (`scene.rs:31-32`, `wgc.rs:1256`),
   cameras by **friendly name** (`scene.rs:64-65`). The picker shows `device_name`/`hwnd`/`device_path`
   but there is nowhere to persist them, so a monitor reorder, a window retitle or a camera
   reinstall silently retargets or breaks a saved source.
3. **No validation without mutation.** A bad config can only be found by adding it and reading
   `ferrous_source_info` afterwards (`scenes.rs:762-838`). Nothing lets "Apply" reject an empty
   device before the collection changes.
4. **Five enumeration exports are missing**: audio *processes* (the data exists,
   `ferrous_capture::list_audio_apps`, `capture/src/lib.rs:457-467`, but has no C export and is
   window-derived), system fonts, native plugin sources (`ferrous_plugins::scan_report`,
   `crates/ferrous-plugins/src/lib.rs:328`), OBS source types (needs a helper round trip; egui
   queries it, `app/src/obs_ui.rs:45-52`), and discovered Link senders
   (`ferrous_link::discovered`, `crates/ferrous-link/src/discovery.rs:278`; the Link sender field
   is plain `string`, `capture.rs:648-654`, so it has no picker at all).
5. **No camera mode list**: `resolution` is a `size` with default `null` and `fps` a free int
   (`capture.rs:589-590`), so a camera cannot offer the modes it actually supports.
6. **A doc-count defect**: `QT-ENGINE-ABI.md:334` and the example say `count:17`; off Windows the
   catalog returns 12.

### 1.5 Defects found while verifying (they change the plan)

| ID | Defect | Evidence | Effect |
|---|---|---|---|
| E1 | **`outline` has two different shapes.** The field's default is `{"bgra":[…],"width":0}` but the model stores `([u8;4], u32)` — a JSON array of two elements. | field: `capture.rs:615-617`; model: `scene.rs:86-87`; test asserts the object shape `capture.rs:842-846` | Writing the field value straight into `source.outline` makes `ferrous_source_update_json` fail with `FERROUS_E_INVALID`. The editor must convert; add a `wire` flag or a test that catches this. |
| E2 | **Any `source` change re-opens a capture source.** The engine recreates unless the source's `update()` returns true; the default is false and no capture source overrides it. | `ferrous-engine/src/lib.rs:6153-6163`; `ferrous-capture/src/lib.rs:160-165` | Toggling "capture cursor" or `max_fps` restarts the device (a visible blink). Apply must be explicit, and the button should say so. |
| E3 | **The row model discards the config**, so there is no per-kind editor input today. | `enginebridge.cpp:1938` read, `:1941-1963` written without `source` | Bridge work, not just QML work (S-04 priced it as UI). |
| E4 | **Window capture is ambiguous by construction.** `Window::from_contains_name` takes the first match; the picker's `source` uses the full title. | `wgc.rs:1256`; `capture.rs:202-206` | Two windows with the same title (common: "Untitled - Notepad", browser tabs) can capture the wrong one. Needs a handle or class+process address (§2.3). |
| E5 | **`color` is BGRA in the model** while QML's `ColorDialog` is ARGB. | `scene.rs:56-59`; egui converts explicitly `app/src/app/mod.rs:3662-3667` | A naive binding shows blue where the user picked red. One conversion helper, tested. |
| E6 | **The catalog's `string` kind does not exist in `SettingsField`**, and `text` is single-line there. | `SettingsField.qml:378` (`text`/`path`), `:692-704` (only `object` gets a `TextArea`) | Reusing the settings widget needs three small cases (multiline, `choice`, `outline`), not zero. |
| E7 | **`source_kinds_json` cannot say "this default will not start"**, so a data-driven menu would happily create the four broken sources the shell creates today. | `capture.rs:334-343`; `capture:245-247`, `:295-297`; `appaudio.rs:70-71` | Without `creatable`, "drive the menu from data" reproduces S-03's defect at 17 kinds instead of 4. |

---

## 2. The contract

### 2.1 `ferrous_source_kinds_json`: what it must become

Keep the existing object and add seven keys. Nothing is removed, so a shell written against the
current shape keeps working.

```json
{"kinds":[{
  "kind":"display_capture",
  "label":"Display Capture",
  "group":"video",
  "synthetic":false,
  "creatable":"immediate",
  "needs_pick":[],
  "help":"Everything on one monitor.",
  "engine_owned":false,
  "note":null,
  "default":{"kind":"display_capture","monitor_index":0,"capture_cursor":true,"max_fps":0},
  "fields":[
    {"name":"monitor_index","label":"Monitor","type":"choice","source":"monitors",
     "address":true,"default":0,
     "help":"The monitor to capture. Stored as a position; the picker keeps the device name."},
    {"name":"capture_cursor","label":"Capture cursor","type":"bool","default":true,
     "address":false,"help":"Draw the mouse pointer into the capture."},
    {"name":"max_fps","label":"Max FPS","type":"int","min":0,"max":240,"step":1,
     "default":0,"address":false,"note":"0 = automatic (a little above the canvas rate)"}
  ]}],
 "count":17}
```

| Key | Where | Values | Why |
|---|---|---|---|
| `group` | kind | `video` · `audio` · `image_text_media` · `scene` · `plugins` · `network` | Add Source sections are data, not a QML switch. Declaration order inside the catalog is the menu order. |
| `synthetic` | kind | bool | `color`, `test_pattern` only: they cannot fail, need no permission and always report a size. Drives the "TEST" chip and the "prove an output without capture" hint. |
| `creatable` | kind | `immediate` · `pick-first` | `immediate`: the default starts (color, test_pattern, display_capture, dxgi, game_capture, text). `pick-first`: the default is an empty address or a missing target, so the shell opens the editor and creates only after a valid pick. `browser` is `pick-first` as a product choice, not because `https://` fails: it opens about:blank and navigates on a worker (`crates/ferrous-capture/src/browser.rs:926`, `:1002`), so its default would be a blank page. |
| `needs_pick` | kind | array of field names | Which fields must be non-empty: `["path"]`, `["device"]`, `["title_contains"]`, `["name"]`, `["source"]`, `["plugin"]`, `["type_id"]`, `["process"]`, `["input"]`, `["url"]`, `["sender"]`. |
| `help` | kind | one sentence | The menu row's second line and the empty-state text. egui already has a blurb per kind (`app/src/add_source.rs:92-111`); this is the same text from the engine. |
| `address` | field | bool | True for the fields whose change re-opens a capture (E2) and whose value names a device: monitor_index, title_contains, program, process, device, path, input, url, name, source, plugin, type_id, sender. The editor shows "changing this restarts the capture" and may batch. |
| `secret` | field | bool | `link_receiver.pin`. `SettingsField` already masks on `secret` (`SettingsField.qml:33`, `:387`), so the same widget works. |
| `accept` | field | array of extensions | `path` fields: image `["png","jpg","jpeg","bmp","gif","webp"]`, media `["mp4","mkv","mov","webm","mp3","wav","m4a"]` plus `url:true` for streams, text file `["txt"]`, font `["ttf","otf","ttc"]`. Without it the file dialog guesses (the same defect U-06 records for settings, `ui-qt/README.md:2656-2660`). |
| `wire` | field | `bgra4` · `size2` · `outline` (optional) | Only where the editor's shape differs from the stored JSON: colour order (E5), `resolution` as `[w,h]` or `null`, and `outline` as the `[bgra, width]` pair (E1). |
| `unit` | field | string | `px`, `fps`, `ms`. Optional; `SettingsField` already renders `unit` (`:38`). |

`count` must be the number of entries actually returned (12 off Windows; fix `QT-ENGINE-ABI.md:334`).

### 2.2 The enumeration exports and which field each fills

| `fields[].source` | Export | Status | Must return / must be added |
|---|---|---|---|
| `monitors` | `ferrous_capture_monitors_json` | **exists** | As-is. The editor stores `source` directly and keeps `device_name` for the stable check (§2.3). |
| `windows` | `ferrous_capture_windows_json` | **exists** | As-is for v1. Add a stable address (§2.3) for v2: `hwnd` alone is not enough after a window is recreated; `class + process_name` is the fallback. |
| `cameras` | `ferrous_capture_cameras_json` | **exists** | As-is; `resolution`/`fps` need the next row. |
| camera modes | **`ferrous_capture_camera_modes_json(handle, device, out)`** | **missing** | `{"device":"Logitech BRIO","modes":[{"width":1920,"height":1080,"fps":[30,60],"format":"NV12"}],"count":N,"error":null}`. Add `source:"camera_modes"` on `resolution`/`fps`. Until it exists, both stay free entry (current catalog). |
| `audio_inputs`, `audio_outputs` | `ferrous_audio_devices_json` | **exists** (`audio.rs:959-989`) | Bind it; no handle argument. |
| `scenes` | collection JSON | **exists** | No export. The picker must exclude the current scene and any scene `would_cycle` would close (`scene.rs:1153-1164`) and say why the current one is absent. |
| `collection_items` | collection JSON | **exists** | No export. The clone picker lists the active scene's items with their kind labels, excluding the item itself and other clones of itself. |
| `files` | Qt Quick Dialogs | **exists** | Add `accept`; a path may also be a URL for `media`. |
| `audio_processes` | **`ferrous_capture_audio_processes_json`** | **missing** | `{"processes":[{"process":"discord.exe","name":"Discord","pids":[4242],"sessions":2,"active":true}],"count":N,"partial":true}`. `list_audio_apps` (`capture/src/lib.rs:457-467`) only maps window process names; a tray-only player never appears, and a window with no audio session always does. `partial:true` says the list came from windows. Add `source:"audio_processes"` to `application_audio.process`; keep `windows.process_name` as the fallback name. |
| `fonts` | **`ferrous_fonts_json`** (optional) | **missing** | `{"fonts":[{"name":"Segoe UI","family":"Segoe UI","path":"C:\\Windows\\Fonts\\segoeui.ttf"}],"count":N}`. Optional: the file dialog covers it (egui uses one, `app/src/app/mod.rs`). Ship later. |
| `plugins` | **`ferrous_plugin_sources_json`** | **missing** | `{"plugins":[{"id":"com.example.source","name":"Example","version":"1.0.0","error":null}],"scanning":false,"count":N}`. Data exists: `ferrous_plugins::scan_report` (`crates/ferrous-plugins/src/lib.rs:328`) and `awaiting` for the in-progress state (`:323-325`). |
| `obs_plugins` | **`ferrous_obs_source_types_json`** | **missing, larger** | `{"types":[{"id":"game_capture","name":"Game Capture"}],"state":"ready|loading|host_missing|obs_missing","error":null}`. This is a round trip to `ferrous-obs-host` (egui does it in `app/src/obs_ui.rs:45-52`), not an enumeration. Until it lands, Add Source shows the entry disabled with the state ("OBS host not running"), not an empty list. |
| Link senders | **`ferrous_link_senders_json`** | **missing** | `{"senders":[{"name":"Gaming PC","computer":"STUDIO","width":1920,"height":1080,"codec":"h264","encrypted":true,"last_seen_ms":420}],"count":N}` from `ferrous_link::discovered()` (`crates/ferrous-link/src/discovery.rs:278`, `Announcement` at `:34`). Then `link_receiver.sender` becomes `type:"choice", source:"link_senders"` with a "type an address instead" fallback. |
| — | **`ferrous_source_validate_json(handle, item_json)`** | **missing** | `FERROUS_OK` when the `source` deserialises, the required addresses are non-empty, a `scene` name exists and does not cycle, a `clone` id exists, and (strict) an enumerated address is still present; `FERROUS_E_INVALID` + `ferrous_engine_last_error` otherwise. **No mutation.** This is what lets Apply refuse a bad config instead of creating a broken row. |

Nothing in this table needs a new engine pass, texture or draw call, so `GPU-BUDGET.md` classifies the
whole design as "no GPU change" (§7).

### 2.3 Stable ids: what has to be stored so a picker does not retarget

Today the collection stores only the resolvable string/number, never the identity the picker showed:

| Kind | Stored | Stable in the picker | Failure today |
|---|---|---|---|
| display | `monitor_index: usize` (`scene.rs:13`) | `id`/`device_name` (`\\.\DISPLAY1`) | Displays reorder on driver install / unplug → the same index means another monitor |
| window | `title_contains: String` (`:32`) | `hwnd`, `class`, `process_name` | Retitle or recreate the window → `window "X" not found` (`wgc.rs:1257`) |
| camera | `device: String` (friendly name, `:65`) | `device_path` | A reinstall or a renamed device changes it |
| app audio | `process: String` (`:137`) | pid set | The app restarts (harmless: the name still matches) |

Two options:

**A — store the stable key in the core model (recommended).** Additive, `serde(default)`, no
collection version bump needed for old readers (unknown optional fields are ignored; the groups note
already establishes the version policy, `DESIGN-SCENE-GROUPS.md:312-342`):

```rust
DisplayCapture { monitor_index: usize, #[serde(default)] display_id: Option<String>, ... }
DxgiDisplayCapture { monitor_index: usize, #[serde(default)] display_id: Option<String>, ... }
WindowCapture { title_contains: String, #[serde(default)] hwnd: Option<u64>,
                #[serde(default)] class: Option<String>, ... }
```

At open, resolve `display_id` → current index (falling back to `monitor_index` when the device is
gone) and `hwnd` → live window (falling back to `title_contains`). The editor writes both. Cost is
priced in §6 (package 1). This also fixes E4 (two windows with one title) and makes "the device
moved" detectable instead of silent.

**B - a shell-side sidecar** mapping item id → `{display_id, hwnd, device_path}`. Rejected as the
primary mechanism: Qt did not persist the collection when this was written (S-19; the store now ships,
KNOWN-ISSUES F-09), so the sidecar would have been the only copy of the identity and would desync the
first time egui or the importer wrote a collection. It is acceptable as a stopgap only for `--verify`
fixtures.

If A is deferred, the design still works, but §3.4's "stale" state can only be *computed by
position* for monitors (index ≥ count) and by title for windows — say so in the UI rather than
pretend.

---

## 3. UI

### 3.1 Add Source: a grouped list driven by the kind list

Replace the four `MenuItem`s (`SourcesPanel.qml:330-338`) with `AddSourceMenu.qml`, one popup used
by both the `+` button and the footer button:

- **Data**: `engineBridge.sourceKinds` (catalog), grouped by `kind.group`, in catalog order.
  Sections: **Video capture** (display, DXGI, window, game, camera), **Audio** (application audio),
  **Image, Text, Media** (image, media, text, color, test pattern), **Scene elements** (scene,
  clone), **Plugins** (only when `plugins`/`obs_plugins` are non-empty), **Network** (browser,
  Ferrous Link). Browser and Link sit under Network rather than Media because both depend on an
  external connected thing; the group key is data, so this can change without QML.
- **Row**: `label`, `help`, and a small state word: `ready` for `immediate`, `choose …` for
  `pick-first`, `unavailable` with the reason for a missing component (OBS host, plugin list
  scanning). e.g. "Display Capture — Everything on one monitor." / "Video Capture Device — choose
  a camera".
- **Search** at the top (type-to-filter, also consumes typed keys as a prefix search). This is what
  makes 17 entries usable without a submenu tree.
- **Recents**: last five kinds, stored in `QSettings` (UI state, not the collection, which is not
  persisted yet, S-19). egui's precedent is a stable key per kind (`app/src/add_source.rs:113-120`).
- **Activation**:
  - `immediate` → `addSourceKind(kind)`; the bridge builds the item from `default`, not from a
    hand-written object.
  - `pick-first` → opens the Source editor in **create** mode with a staged draft; **Create** is
    disabled until `needs_pick` fields validate (local checks + `ferrous_source_validate_json` when
    present). No row is added until then — this is the "no broken source" half of S-03.
  - Component missing (`obs_plugins` with `state != "ready"`, plugins still scanning) → the row is
    disabled with the reason; never create-and-fail.
- **Engine not running**: the whole menu is disabled with "Engine starting…" when
  `!engineBridge.loaded`, because `enqueueMutation` fails with `FERROUS_E_NOT_RUNNING`
  (`enginebridge.cpp:1987-1990`). The enumeration calls themselves work before the start
  (`capture.rs:17-21`), so the list can render while waiting.
- **Keyboard/a11y**: the popup owns focus, Up/Down/Home/End/Enter, Esc returns focus to `+`,
  `Accessible.role: List`, each row named by label + help. Integer font sizes only (Qt 6.8.3
  fractional `pixelSize` silently fails, `CLAUDE.md` gotchas).

Delete `EngineBridge::sourceKindLabel` (`enginebridge.cpp:1805-1832`) once the catalog is the
source; keep it only as the fallback for a kind the DLL does not describe (older payload), and log
that once.

### 3.2 Properties: a Source tab beside the existing Transform tab

The dock keeps its identity and gains a two-tab `TabBar` at the top (`ui-qt/Main.qml:1089-1104`):

- **Source** — generated per kind by `SourceEditor.qml`. Shown first when the kind has fields;
  for `scene`/`clone` it is the target picker; for an **unknown kind** (a collection from a newer
  build) it is the raw config JSON plus "This build cannot edit <kind>", so the user is never
  dead-ended.
- **Transform** — the existing four fields, moved unchanged (`PropertiesPanel.qml:237-297`), its
  140 ms debounce kept (`:99-104`). S-12 later adds rotation/crop/blend here; nothing in this
  design blocks that.
- The Filters/VST3 dock tabs in the same KDDW group are untouched (`ui-qt/README.md:438-440`).

Body construction:

- Read the catalog entry for `engineBridge.sources[i].kind`, and the current config from a new
  `engineBridge.sourceConfig(id)` (or a `source` field added to the row model). E3 makes this bridge
  work; QML alone cannot do it.
- One widget per `fields[]` entry, chosen by `type`, with `options`/`source` filling choices and
  `min`/`max`/`step`/`unit` driving the number rows:

| `type` | Widget | Notes |
|---|---|---|
| `string` | `TextField` | masked when `secret` |
| `text` | `TextArea` | new case: the settings widget is single-line today (E6) |
| `path` | `TextField` + **Browse…** | `FileDialog` with `accept`; a URL is allowed for `media` |
| `bool` | `CheckBox` | |
| `int`/`float` | the `TransformRow`/`SettingsField` number row | `min`/`max`/`step`/`unit` |
| `color` | `ColorDialog` | convert BGRA ↔ ARGB (E5) |
| `choice` | `ComboBox` | `options` inline, or the named list from §2.2; empty list → "nothing found" + Refresh |
| `size` | two spins or "Auto" (`null`) | camera `resolution` |
| `outline` | colour + width spins | serialize as `[bgra, width]` (E1) |
| `id` | `ComboBox` over the active scene's items | `clone.source` |
| `json` | `TextArea` + parse check | plugin settings |

- **Reuse the settings widget where it fits.** `SettingsField.qml` already renders `int`, `float`,
  `bool`, `text`, `path` (with Browse), `enum`, `size`, `color` and honours `secret`, `unit`,
  `label`, `min`/`max`/`step` (`:370-440`, `:530-580`). Extending it with a `valueOwner` (so the
  same field can edit a source object instead of `configBridge`), a multiline `text`, `choice`→
  `enum` aliasing and `outline` is ~80 lines and keeps one visual language. The alternative — a
  copy of the widget switch — is rejected: it duplicates validation and drifts.
  Risk: Settings regression. Guard with the existing Settings `--verify` cases plus the three-theme
  shots in AC-8.
- **Draft/Apply/Revert**, the Filters pattern (`ui-qt/README.md:2097`): edits go to a draft object;
  **Apply** writes the whole `source` once through `updateSourceJson` (`enginebridge.cpp:2227-2238`)
  and then re-reads the collection and compares; **Revert** reloads from the collection. No
  debounce on source fields: a debounce would restart the capture per keystroke (E2). Apply's
  tooltip says "re-opens the capture".
- **Read-back is the proof**: after Apply, the editor re-reads `collectionJson` and displays the
  stored value, so a rejected update (bad enum, bad `outline` shape) surfaces as text, not as a
  silent no-op.

### 3.3 Validation, defaults, and "test pattern vs live"

- **Defaults** come from `kind.default`; the item `name` from `label`. A default is never
  hand-written in QML or C++ again.
- **Validation** happens in three layers: field-local (range, JSON parse, required, non-empty),
  semantic (`scene` exists and `would_cycle` is clear, `clone` id exists, camera/monitor/window id
  still enumerated), and engine (`ferrous_source_validate_json` when it lands, or the add/update's
  `FERROUS_E_INVALID` message through `ferrous_engine_last_error`,
  `enginebridge.cpp:2051-2062`). Apply/Create is disabled while layers 1–2 fail.
- **Test pattern vs live** is a first-class distinction, not a note:
  - `synthetic: true` (color, test pattern) → "TEST" chip in the Sources row, no device state, no
    error surface, always a native size. The editor says "no capture permission needed; use this to
    prove an output or a recording".
  - live kinds → state chip `opening` / `live` / `error` / `stale` (§3.4). `ferrous_source_info`
    already distinguishes `0×0 + no error` (not produced a frame yet) from `error`
    (`scenes.rs:762-771`), and `PropertiesPanel.qml:55-61` already renders both.
  - The empty state of the Sources dock gains "Add a Test Pattern to check the picture without
    capture" — the same discovery path egui has (`scene.rs:61-62`).

### 3.4 When a device disappears

The requirement is: **the source stays, keeps its config, shows an error, and offers a re-pick.**

- **The config is never cleared.** The item lives in the collection; the engine keeps
  `entry.config` and re-attempts every 2 s (`ferrous-engine/src/lib.rs:6199-6204`); a failed open
  stores the error text (`:6289-6294`) and `ferrous_source_info` returns it (`scenes.rs:812-836`).
  Removing the device must not delete the source, and the editor must not "fix" the field by
  blanking it.
- **Four states**, computed per row:

| State | Signal | Row | Properties |
|---|---|---|---|
| `opening` | `source_info` 0×0, no error | dim chip | "Waiting for the first frame" |
| `live` | `source_info` size > 0, no error | normal | size line |
| `error` | `source_info.error` non-empty | warning chip + tooltip = the message | banner: the error, the stored value, **Pick another…**, **Retry** |
| `stale` | the stored address is absent from the current enumeration (computed by the shell) | warning chip "device not found" | banner before the engine even errors |

- **Re-pick**: the picker opens with the stored value selected when it is still present, otherwise
  the first entry; **Use** writes the whole `source` (address + tuning unchanged). The engine
  restarts within its 2 s throttle, and the banner clears when a size and no error come back. The
  stored value stays visible during the re-pick so the user can see what broke.
- **Retry** is offered for `plugin`/`obs_plugin`, where `ferrous_source_retry` is the M1 request
  (`scenes.rs:840-861`) and the error text carries "attempt N/5" (`PLUGIN-ISOLATION.md:25-29`).
  For a capture source there is no budget and no give-up: it retries every 2 s indefinitely, so the
  UI must not say "gave up" or offer a Retry that does nothing. If a bounded capture budget is
  wanted later, that is engine work (and it changes the 2 s path), not UI.
- **No toast-only reporting**: today a source error is only visible when Properties is selected
  for that source. The row chip makes it visible in the list.

### 3.5 Themes and accessibility

Three palettes only (Graphite, Glass, Broadcast — `Theme.qml:17-23`); `Broadcast` is the contrast
case. Requirements: `Accessible.name` on every generated row ("Monitor, 2 of 3, DELL U2720Q,
3840 × 2160"), the picker list keyboard-navigable, the secret field masked, no fractional font
sizes, focus returns to the control that opened a dialog, and a 125 % DPI pass on the editor
(the same tail U-12 tracks).

---

## 4. Flow

### 4.1 Create → configure → preview

1. **Add** (immediate): `addSourceKind(kind)` → bridge builds `{name: label, source: kind.default,
   visible: true}` → `addSourceJson(activeScene, item)` (`enginebridge.cpp:2138-2150`) → the
   collection changes → `refreshCollection` (`:2001-2004`) → the row appears and is selected.
2. **Add** (pick-first): the staged draft in the editor; **Create** validates then does the same
   call with the picked value; cancel leaves the collection untouched.
3. **Configure**: the Source tab edits a draft; Apply sends `{"source": <whole config>}` to
   `ferrous_source_update_json` (which also refuses a scene cycle, `scenes.rs:595-602`).
4. **Preview**: no shell preview work. The engine starts the source, publishes frames into the
   existing canvas, and `ferrous_source_info` reports the native size the Transform tab needs. The
   first frame also clears `opening`.

### 4.2 Why the picker's stable id keeps Apply from re-opening the device

- The engine restarts a source only when the **whole `SourceConfig` compares unequal**
  (`lib.rs:6153-6163`); an Apply that changes nothing is a no-op. So:
  - Apply sends the **whole source once**, never per-keystroke and never a field at a time.
  - The editor must round-trip canonical values: `resolution` stays `null` (not `[0,0]` or absent),
    `fps` stays `null` (not `0`), numbers keep their integer/float shape, `outline` keeps the tuple
    shape (E1). Otherwise equality fails and the camera re-opens on every Apply. A unit test on the
    bridge canonicaliser is part of the work.
  - A picker refresh (opening a ComboBox, pressing Refresh) must **not** write anything. It only
    changes the draft when the user picks a different entry.
- With §2.3 A, the picker resolves `display_id`/`hwnd` to the current index/handle **inside the
  draft** only when the user picks. Merely opening the editor never rewrites the address, so a
  driver reorder cannot silently retarget a source that the user is not editing.
- Without §2.3 A, the same rule applies to `monitor_index`/`title_contains`: show the stored value,
  resolve for display only, and write only on a pick.

### 4.3 What a failed capture open reports

- The capture crate's error chain is the message: `"no device selected"` (`capture:295-297`),
  `"no window selected"`/`window "X" not found` (`wgc.rs:1253-1257`), `"\"foo.exe\" isn't running"`
  (`appaudio.rs:70-71`), FFmpeg/MF text for a camera or media file.
- Path: source start fails → `CachedSource.error` (`lib.rs:6289-6294`) → `ferrous_source_info`'s
  `out_error` (`scenes.rs:830-835`) → `EngineBridge::sourceInfo` (`enginebridge.cpp:2240-2268`) →
  the row chip and the Properties banner. The mutation itself still returns `FERROUS_OK` (the
  collection accepted the item), so the editor must not treat "added" as "working".
- For `obs_plugin`/`plugin`, M1's bounded backoff is the existing path
  (0.5/1/2/4/8 s, 5 attempts, 30 s forgiveness, last frame then slate —
  `PLUGIN-ISOLATION.md:24-31`); for capture there is only the 2 s retry.

---

## 5. Acceptance

Evidence convention as in the sibling notes: `--verify` cases, `verify/*.png`, exit 0, zero QML
warnings. **AC-8** supplies the three-theme shots the current State requires (Graphite, Glass,
Broadcast).

**AC-1 — a monitor picker, end to end.** With two displays: Add Source → Video capture → Display
Capture → Source tab → Monitor shows both with friendly names, resolution, primary marker; pick the
**non-primary** one; Apply; assert the collection JSON's `monitor_index` equals that monitor's
`index` and the stored `display_id` its `device_name`; `source_info` reports that monitor's native
size; the picture shows the second desktop. On a one-display machine the picker still shows one
entry and the read-back proves the write; record the limitation in the evidence line.

**AC-2 — a window picker, end to end.** Add Source → Window Capture → the list shows only capturable
windows (no tool/cloaked/untitled), `process_name` visible; pick a Notepad window; Create; read back
`title_contains` == its title (and `hwnd`/`class` if §2.3 A lands); the source goes `live`.
Retitle the window: with §2.3 A the source survives (assert `live`); without it, assert the row goes
`error` with `window "…" not found` and the stored title is unchanged.

**AC-3 — a camera when present.** With a webcam: Add Source → Video Capture Device → the list shows
the friendly name; pick; Create; read back `device`; `source_info` reports a non-zero size.
Without a camera: the entry is present, opens a list that says "No cameras found" (not an error),
and **no row is created**.

**AC-4 — a missing device keeps its config and shows the error.** Build a collection with a camera
(or monitor) that does not exist on this machine, load it through `set_collection`, and assert:
the Sources row exists with a warning chip; the Properties banner names the error and shows the
stored value; the collection JSON still contains the original `device`/`monitor_index`; **Pick
another** succeeds against a present device and the banner clears without deleting and re-adding the
source (same item id). Repeat after an app restart via the collection round trip (`Qt does not
persist yet` — S-19 — so the evidence uses `set_collection`, not a restart).

**AC-5 — a new engine kind appears without editing QML.** Add a kind to the catalog fixture (e.g.
`{"kind":"mock_overlay","label":"Mock Overlay","group":"image_text_media","creatable":"immediate",
"default":{"kind":"color",…},"fields":[…]}`) through a
`EngineBridge::injectSourceCatalogForVerify(json)` hook — the same pattern as
`injectStatsJsonForVerify` (`enginebridge.h:260`) — and assert the Add Source list shows it in the
right section and the Source tab renders its fields, **with zero QML or C++ per-kind changes**.
Separately, the Rust side already guarantees the other direction: a new `SourceConfig` variant fails
the catalog build until it has an entry (`capture.rs:495-522`). As a cheap guard, the evidence run
greps `ui-qt/*.qml` for the catalog's 17 kind names and requires that the only hits are the fixture
in the verify case — nothing else may name a kind.

**AC-6 — a failed open reports, and the shell stays usable.** Add a Display Capture with an
out-of-range monitor index through the API (or unplug a display after creating one): assert the row
shows `error` within 2 s with the engine's text, the transform fields remain editable, the preview
and the other sources keep running, and the error clears when a valid index is picked. No panic, no
modal dialog.

**AC-7 — Apply-unchanged does not re-open the device.** With a camera or display source `live`,
press Apply with no edit: assert `source_info`'s native size never returns to 0×0 and no new capture
open is logged; then change only `max_fps` and assert the restart **does** happen (E2) and the UI
said it would. (Observable: the native size resets while re-opening, plus
`FERROUS_CAPTURE_STATS=1` counters; if neither is a reliable open counter, add a debug counter with
the change — do not weaken the test.)

**AC-8 — evidence in three themes.** `--verify` exit 0, zero QML warnings, and screenshots of
(a) the grouped Add Source with search, (b) the Source tab for a display capture, (c) the Source tab
for a camera with a mode list, (d) the error banner + row chip for a missing device — each in
Graphite, Glass and Broadcast. Also run the existing Settings `--verify` cases to prove
`SettingsField` was not regressed.

---

## 6. Effort and order

Agent-hours for the minimum credible version: all 17 kinds in the menu, editors for every field the
catalog describes, monitor/window/camera/process/scene/clone pickers, file dialogs, the four states,
three-theme evidence. Excludes review, release packaging and the OBS/plugin host work beyond the
type list.

| # | Work package | Core | FFI | UI | Total |
|---|---|---|---|---|---|
| 0 | Catalog metadata: `group`, `synthetic`, `creatable`, `needs_pick`, `help`, `secret`, `accept`, `address`, `wire`, `unit`; tests; `QT-ENGINE-ABI.md` fix (`count`) | — | 8-12 | — | **8-12** |
| 1 | Stable addresses: `display_id`, `window hwnd/class` in `SourceConfig`; engine resolve-with-fallback; round-trip tests | 8-12 | 2-4 | 2-4 | **12-20** |
| 2 | `ferrous_source_validate_json` + core shape checks (no open) | 4-6 | 3-5 | — | **7-11** |
| 3 | Missing enumerations: audio processes (real session list), fonts, plugin sources, Link senders; camera modes; OBS types via the helper | 6-10 | 8-14 | — | **14-24** |
| 4 | Bridge: bind the four probe calls + devices on workers, cache and refresh, `sourceKinds`/`monitors`/`windows`/`cameras`/`processes` properties, row `source` config / `sourceConfig(id)`, catalog fixture hook, delete the second label table | — | — | 8-12 | **8-12** |
| 5 | `AddSourceMenu.qml`: sections, search, recents, states, immediate/pick-first, disabled reasons | — | — | 10-16 | **10-16** |
| 6 | `SourceEditor.qml` + field widgets (`choice`, multiline `text`, `outline`, `id`, `json`, BGRA, size, path `accept`), draft/Apply/Revert, read-back, unknown kind, `SettingsField` `valueOwner` + regression cases | — | — | 16-24 | **16-24** |
| 7 | Pickers and device loss: monitor/window/camera/process/image/media/font/scene/clone/plugin/link, stale computation, error banner, re-pick, Retry rules | — | — | 14-22 | **14-22** |
| 8 | Evidence: `--verify` cases AC-1..AC-8, three themes, a11y pass, 125 % DPI | — | — | 8-12 | **8-12** |
| | **Total** | **18-28** | **21-35** | **56-86** | **95-149** |

That sits inside the 84–150 h the parity matrix already prices for S-03 + S-04
(`PARITY-MATRIX.md:135-136`); it does not double-count their rows. If package 1 is deferred, the
range is **83–129 h** and AC-2/AC-4 change as described.

**Order: ABI → bridge → Add Source → per-source editor → pickers.** Two shippable slices:

- **Slice A (≈45–65 h):** packages 0, 4, 5, 6, and the three pickers whose exports already exist
  (monitors, windows, cameras — `capture.rs:136/223/294`) plus audio devices
  (`audio.rs:973`). This alone closes S-03 and most of S-04: every kind appears, and the ones with
  a present device work end to end.
- **Slice B (≈50–84 h):** packages 1, 2, 3, 7, 8 — stable addresses, validation, the five remaining
  enumerations, the missing pickers, the full evidence.

Do not start package 5 before package 4: the menu's data has to be a bridge property first, or the
QML learns a shape the ABI then has to break. Do not start package 7 before package 0: the picker
lists have to be named by `fields[].source` in the catalog, or the QML gains a second table.

---

## 7. Risks

1. **A second table sneaks back.** The bridge's `sourceKindLabel` (`enginebridge.cpp:1805-1832`) and
   the hand-written `itemJsonForKind` (`:1834-1867`) are exactly what this design removes. If either
   survives "for a fallback", a new variant will be labelled or created by hand again. Delete both,
   keep a single unknown-kind fallback that logs.
2. **Every source edit restarts the capture (E2).** Applying "capture cursor" blinks the picture.
   Mitigation: explicit Apply, a tooltip that says so, and optionally implement `Source::update` for
   WGC/MF (4–8 h) so cursor/max-fps changes apply in place. That engine change touches no GPU pass
   (`GPU-BUDGET.md` §3 still says "no change"), but it needs a before/after frame-gap measurement.
3. **Round-trip equality is fragile (E1, §4.2).** `resolution: null` vs `[0,0]`, int vs float, and
   the `outline` tuple all cause silent re-opens or `FERROUS_E_INVALID`. A canonicaliser plus a test
   that updates a source with its own value and asserts the config is unchanged is mandatory, not
   optional polish.
4. **Stale addresses without package 1.** A monitor index survives a reorder and captures the wrong
   screen; a retitled window stops working. The UI cannot detect the first without the stored device
   name. Ship package 1 before calling S-04 done, or document the limitation in `KNOWN-ISSUES.md`.
5. **Enumeration on the UI thread.** Cameras start Media Foundation (`capture.rs:289`) and the window
   list is bounded at 400 (`capture/src/lib.rs:444`). All of it must run on a worker with an explicit
   Refresh, never at startup (`STARTUP-UI-BUDGET.md` target), or Add Source costs a launch hitch.
6. **OBS plugin types are a host round trip, not a list** (`app/src/obs_ui.rs:45-52`). Treating it as
   an enumeration will block the menu. Ship it as a state ("loading / host missing / OBS missing /
   ready") and keep the entry disabled otherwise.
7. **Unknown kinds.** A collection from a newer build has a `kind` the catalog lacks. The editor must
   show the raw config, not crash or hide the row, and must not rewrite it on a transform edit (the
   transform patch is source-agnostic — that path already works).
8. **SettingsField reuse.** Extending the settings widget is the cheap path, but it is the one widget
   every settings tab depends on. Keep the change additive and run the Settings verify cases in
   AC-8; if that is unacceptable, a sibling `SourceField.qml` costs ~4 h more and duplicates the
   widget switch (the drift risk this design is trying to remove).
9. **`ApplicationAudio` addresses a name, not a session.** Two instances of the same app
   (`discord.exe`) are indistinguishable (`appaudio.rs:70-73`). Accept it, label the field "app
   (all windows)", and leave pid selection for a later core change.

---

## 8. Open questions

1. **Owner decision:** do we adopt the stable `display_id`/`hwnd` core fields now (package 1), or
   accept the positional/title model for 1.2 and document it? Recommendation: adopt; it is 12–20 h
   and it is the difference between "a saved scene survives a monitor change" and "it quietly
   captures the wrong screen".
2. Should `dxgi_display_capture` be in Add Source at all? It is a prototype with no cursor
   (`scene.rs:19-28`), and offering two "Display Capture" entries needs a clear label difference.
   Recommendation: list it under Video capture as "Display Capture (DXGI) — prototype, lowest GPU
   cost", exactly as egui does (`app/src/add_source.rs:98`).
3. Do we allow creating a pick-first source with no device (OBS does), or refuse until picked?
   Recommendation: refuse; a row that cannot render is worse than a dialog that asks.
4. Where do recents live before the collection is persisted (S-19)? Recommendation: `QSettings` for
   UI state (recents, last Add Source section), never the collection.
5. Should the Source/Transform split be tabs or one scrolling body with two sections? Recommendation:
   tabs, because the transform fields are the ones users touch constantly and the source fields are
   the ones that restart capture — mixing them invites accidental devices restarts.
6. Do we want a "Duplicate this source with the same config" entry in Add Source before S-05 lands?
   Cheap (`addSourceJson` with the copied `source`), but it is S-05's scope; keep it out of v1 to
   avoid two duplicate paths.

---

## Appendix — what I could not verify

- **No build, no run.** Every runtime claim is a code/README/committed-evidence read; I did not
  launch the Qt shell, enumerate this machine's monitors/windows/cameras, or capture a screenshot.
  The catalog's `count:17` is code-read (Windows cfg), not observed.
- **No GPU measurement.** The design adds no pass, texture or draw call and removes no work; that
  classification is by code path, not `gpu-probe`. Package 1's optional `Source::update` would need
  a frame-gap measurement before it is claimed as a win.
- **Qt Quick Controls `Menu` has no sections**; I did not verify against the 6.8.3 build whether a
  grouped `Popup`+`ListView` is required, but the existing add menu is already a `Menu`
  (`SourcesPanel.qml:330`) and the design assumes the popup replacement. Verify first in package 5.
- **The `--verify` case number block for AC-1..AC-8** is not assigned here; the next free ids must be
  taken from `ui-qt/main.cpp`'s case list at implementation time (README evidence runs reach the
  190s).
- **OBS semantics** (drop-on-window by handle, source-level filters) are as stated in
  `DESIGN-SCENE-GROUPS.md`; I did not open OBS Studio.
- **`ApplicationAudio` / `GameCapture` audio behaviour** on this machine is code-read
  (`capture:277-288`, `:363-375`); no capture was run, so "captures the app's audio" is the crate's
  documented intent, not an observation.
- The sibling agent's `capture.rs` is **untracked**; line numbers are from the working tree at the
  time of writing and will shift when it is committed or revised. If the final ABI renames `type` to
  `kind`, §3.2's widget mapping changes in one place (the adapter), not in the design.

## Status log

- 2026-12-04, `feat/source-editor`: catalog v2 (`group`/`group_label`, `synthetic`,
  `creatable` = immediate|pick-first, `needs_pick` field names, `help`, per-field
  `address`/`id_field`/`secret`/`accept`; `unit` and `url` as additive extras), the monitor topology
  tiers and the camera `key`/`index`/`duplicate_name` so identical cameras stay distinct, and the
  device-missed `EngineEvent` (source-name prefix, suppressed for plugin kinds). Bridge binds the
  catalog, enumerates monitors/windows/cameras on a worker on demand, keeps each picker entry's raw
  `sourceText` (a 64-bit adapter LUID never passes through QML), and owns
  `sourceConfig`/`editSourceField`/`applySourceConfig`/`choicesFor`. QML: `AddSourceMenu` (grouped +
  search), `SourceEditor` + `SourceField` (generated per field), `SourcePicker`, `SourceRow` state
  chip, Properties Source/Transform tabs. The `plugins` section is hidden until its enumerations
  exist. Verify: cases 283-308 with fixture device lists and a fixture catalog kind (after the
  token pass's 257-264).
