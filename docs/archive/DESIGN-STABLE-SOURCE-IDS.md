# Design: stable ids for saved sources

**Status:** design note, no code changed. Written against `ui/modern-shell`, now at `f6050e5`
(the capture probe) on top of `4947bb5` (nested scenes). The probe is committed; the scene-groups
changes in `crates/ferrous-core/src/scene.rs`, `crates/ferrous-ffi/src/scenes.rs` and
`crates/ferrous-engine/src/lib.rs` are committed too, but the engine still has uncommitted edits
from another agent. Line numbers were re-checked against the working tree while writing; engine
lines can move again until that work lands.

> **Status (2026-12-09): landed for displays and windows; the camera arm is written but not wired.**
> The stored identity is `DisplayId`/`WindowId` in `crates/ferrous-core/src/source_id.rs`, the
> resolution order and refusal rule are `pick_display`/`pick_window` in
> `crates/ferrous-capture/src/resolve.rs` (called from `screen.rs` and `wgc.rs`), and the round trip
> is covered by `stable_source_ids_round_trip_and_legacy_documents_still_load` in
> `crates/ferrous-core/src/scene.rs`. `pick_camera` exists but has no caller outside its own tests,
> so camera identity is not yet used by the live path.

**Scope:** KI-27 — a saved display, window, camera or audio source identifies its device by position
or by a display name, so a monitor reorder, a window retitle or a camera rename can silently point a
source at a different device. This note records today's resolution paths, the identity to store,
the resolution order and refusal rule, the compatibility/migration decision, the failure surface,
the cases that cannot be stable, the acceptance tests and the effort.
**Read with:** [`KNOWN-ISSUES.md`](qt/KNOWN-ISSUES.md) KI-27 (the *sources* row, line 75 — the page
currently uses `KI-27` twice, the second time for the virtual camera at line 77) and KI-28 (line 76),
[`DESIGN-SOURCE-EDITOR.md`](DESIGN-SOURCE-EDITOR.md) §2.3/§3.4 (the defect this note expands),
[`DESIGN-SCENE-GROUPS.md`](DESIGN-SCENE-GROUPS.md) §3.3 (the `schema_version` proposal),
[`DESIGN-PERSISTENCE.md`](DESIGN-PERSISTENCE.md) §1.5 (unknown fields are dropped),
[`PLUGIN-ISOLATION.md`](../PLUGIN-ISOLATION.md) §M1 (the source notice channel),
[`STARTUP-UI-BUDGET.md`](STARTUP-UI-BUDGET.md) (enumeration is lazy and off the UI thread),
[`GPU-BUDGET.md`](../GPU-BUDGET.md) (this work adds no GPU pass).

---

## 0. Premise corrections (verified in this tree)

Three statements in the task brief and in KI-27 are not true of the current tree. They change the
plan, so they come first.

1. **`SceneCollection` has no `schema_version`.** The struct is
   `{ scenes, current, next_id, transition }` with no version field
   (`crates/ferrous-core/src/scene.rs:1011-1022`), and `load` is a plain
   `serde_json::from_str` + repairs (`:1366-1384`). The same negative is recorded in
   `docs/archive/DESIGN-PERSISTENCE.md:145-149`. A version field is a *proposal* in
   `docs/archive/DESIGN-SCENE-GROUPS.md:372-376`, not code. §3 therefore gives the decision for both cases
   ("no version exists" and "the groups version lands").
2. **KI-27's workaround "Pre-flight confirms the capture opens" is false.** The pre-flight request
   carries settings only — `ffmpeg_path`, `record_folder`, `server`, `video`, `encoder`, `checks`
   (`crates/ferrous-preflight-ffi/src/config.rs:119-175`) — and its checks are
   `ffmpeg`, `encoders`, `ingest`, `disk`, `obs_host` (`:10`). It never reads a scene collection, so
   it cannot confirm a source's device. The truthful surfaces are `ferrous_source_info`
   (`crates/ferrous-ffi/src/scenes.rs:778-838`) and the scene doctor
   (`crates/ferrous-scenecheck-ffi`), neither of which lists a missing capture device today (§4.3).
3. **Application Audio is resolved by a window's process name, not by a WASAPI session.**
   `pid_for` enumerates top-level windows and takes the first whose process image name matches
   (`crates/ferrous-capture/src/appaudio.rs:17-23`); the loopback client is then opened on that pid
   (`:109`). There is no session enumeration and no session id to store. §1.5 and §5.4 treat it
   accordingly.

---

## 1. Current resolution paths (every one verified)

### 1.1 Summary

| Kind | Stored address | Resolved by | Selection when several match | Miss today | Reorder today |
|---|---|---|---|---|---|
| `display_capture` | `monitor_index: usize` (`scene.rs:12-18`) | `Monitor::enumerate()[index]` (`wgc.rs:1229-1234`) | position only | **primary display, silently** (`wgc.rs:1230-1234`) | **another monitor, silently** |
| `dxgi_display_capture` | `monitor_index` (`scene.rs:21-29`) | `Monitor::enumerate()[index]` (`dxgi.rs:362-368`) | position only | **primary display, silently** (`dxgi.rs:363-367`) | **another monitor, silently** |
| `window_capture` | `title_contains: String` (`scene.rs:31-37`) | `Window::from_contains_name`, first `contains` match in `EnumWindows` z-order (`wgc.rs:1256-1257`; crate `src/window.rs:123-135`) | first in z-order, substring, case-sensitive | visible error `window "X" not found` (`wgc.rs:1257`) | **another window whose title contains the text, silently** |
| `game_capture` | `program: String`, empty = foreground (`scene.rs:42-52`) | named exe → its biggest window; empty → foreground, else first full-screen app (`wgc.rs:1395-1421`), re-searched when nothing is captured (`:1575-1607`) | biggest window of that image name | visible (no frames) | by design: follows the program across restarts; two instances of one exe resolve to its biggest window |
| `video_device` | `device: String` = MF friendly name (`scene.rs:64-73`) | MF activate by case-insensitive exact name (`mfcam.rs:279-283`), else FFmpeg `dshow` (`lib.rs:300-319`, `ffsource.rs:169-204`) | first device with that name | visible (`camera 'X' isn't a Media Foundation device`, `mfcam.rs:283`; then FFmpeg's dshow error) | **another camera with the same friendly name, silently**; a rename fails visibly |
| `application_audio` | `process: String` = image name (`scene.rs:137`) | first window whose process image matches (`appaudio.rs:17-23`) | first window's pid | visible `"X" isn't running` (`appaudio.rs:71`) | **another instance of the same exe, silently** |
| audio endpoint (`Settings`) | `desktop_device` / `mic_device` / `monitor_device` / `ExtraAudioInput.device` = cpal label (`settings.rs:303-308`, `:339-341`, `:353-361`) | first device whose label is exactly equal (`ferrous-audio/src/lib.rs:1030`, `:1042`, `:1110`) | first in cpal enumeration | live switch: `could not open … (still using …)`, previous stream stays (`:1083-1100`); at startup: a log line and a silent channel (`:611-631`) | **another device with the same label, silently** |

"Silently" means the source starts and shows a picture or audio from a *different* device. Only the
window/name misses surface an error; a display index does not, because the out-of-range case is
caught by a primary-display fallback before it can fail.

### 1.2 Display: position, then a silent primary fallback

`SourceConfig::DisplayCapture` stores only `monitor_index` (`scene.rs:12-18`); DXGI does the same
(`:21-29`). `create_source` forwards the index unchanged (`ferrous-capture/src/lib.rs:330-351`).

- **WGC**: `WgcSource::monitor` enumerates and takes `monitors.get(index)`; when the index is out of
  range it falls back to `Monitor::primary()` (`wgc.rs:1229-1234`). It is not an error path.
- **DXGI**: `Session::open` does the same `.get(index) … .or_else(|| Monitor::primary())`
  (`dxgi.rs:363-367`). The "no DXGI output is attached to monitor index N" error at `:399-401` is
  only reached when the *chosen* monitor (the indexed one or the primary fallback) has no DXGI
  output on any adapter; a wrong-but-present index never errors.
- **Order**: `list_monitors` fills indices from `EnumDisplayMonitors` order
  (`wgc.rs:1805-1815`, index assigned at `:1827-1828`), while the capture path indexes
  `Monitor::enumerate()` (`wgc.rs:1229`), which is also `EnumDisplayMonitors`
  (crate `windows-capture 2.0.1 src/monitor.rs:404-408`). They agree for one snapshot, but nothing
  in the type system ties a saved index to a physical display.
- **The id the picker already has**: `MonitorInfo.id` / `device_name` is
  `MONITORINFOEXW.szDevice` (`\\.\DISPLAY1`, `wgc.rs:1744-1762`, `lib.rs:392-400`) and is exposed as
  `id`/`device_name` in `ferrous_capture_monitors_json` (`ferrous-ffi/src/capture.rs:78-108`,
  `:136-155`). `lib.rs:388-391` calls it "the stable key for a saved layout". It is a *source*
  name assigned to a display path, not a property of the monitor, and nothing guarantees it stays
  with the same panel across a re-plug, a driver update or a topology change. It is a weak third
  tier, not the identity (§2.1).
- **What is already available**: `hdr.rs` already walks `QueryDisplayConfig` and maps a GDI source
  name to `DISPLAYCONFIG_PATH_INFO.sourceInfo.adapterId/id` (`hdr.rs:53-90`), and reads the target
  info (`:92-120`). `windows-rs 0.62.2` exposes `DISPLAYCONFIG_TARGET_DEVICE_NAME` with
  `edidManufactureId`, `edidProductCodeId`, `connectorInstance`, `monitorFriendlyDeviceName` and
  `monitorDevicePath`, plus `DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME`
  (`windows-0.62.2 src/Windows/Win32/Devices/Display/mod.rs:1600-1609`, `:1213`). The strong key is
  one `DisplayConfigGetDeviceInfo` call away from code this crate already runs.

### 1.3 Window: a substring, first match, in z-order

`WindowCapture` stores `title_contains` (`scene.rs:31-37`). `WgcSource::window` refuses an empty
string (`wgc.rs:1253-1255`) and otherwise calls `Window::from_contains_name`, mapping any failure to
`window "X" not found` (`:1256-1257`). In `windows-capture 2.0.1`, that function enumerates every
top-level window and returns the **first** whose title `.contains(title)` — case-sensitive, no
ranking, no capturability filter (`src/window.rs:123-135`); the enumeration is `EnumWindows`
(`:306-314`). Two consequences, both real today:

- A saved title that is a *prefix or fragment* can match a different window (a browser whose tab
  title contains the saved text, a dialog titled after the source app). That is the silent
  retarget: the error path only exists when **nothing** contains the text.
- Two windows with the same title (two "Untitled - Notepad", two browser windows on one page) are
  indistinguishable; which one is captured depends on z-order at start time. This is E4 in
  `DESIGN-SOURCE-EDITOR.md:137`.

The picker already has everything needed: `WindowInfo` carries `hwnd`, `class`, `process`,
`process_id` and `title` (`ferrous-capture/src/lib.rs:414-430`), and the probe exports them
(`ferrous-ffi/src/capture.rs:160-209`). Only persistence is missing — the probe's ready `source`
still writes `title_contains` alone (`capture.rs:202-206`).

### 1.4 Camera: a friendly name, first exact match

`VideoDevice` stores `device` = the MF friendly name (`scene.rs:64-73`). `create_source` tries the
in-process MF path first (`lib.rs:300-307`) and falls back to FFmpeg when MF fails or audio is
requested (`:309-319`). MF matches the *first* enumerated device whose friendly name trims and
case-folds equal (`mfcam.rs:279-283`); the list itself deduplicates by name, so a second identical
camera is not even offered (`mfcam.rs:236-239`). FFmpeg is handed `video={device}`
(`ffsource.rs:193`) and its dshow input resolves that name itself (exactness across FFmpeg versions
not verified here).

- **Rename** (user or driver): the name misses → MF error → FFmpeg fallback error. Visible, because
  the engine stores the error text (§4).
- **Two identical cameras** (common: two "USB Video Device" or two identical capture cards): the
  picker collapses them and open takes the first → silent ambiguity, with no way for the user to
  choose the second.
- **Rename camera A to the name camera B had**: the source now opens B, silently.
- **The stable key already exists**: `CameraInfo.device_path` is the MF symbolic link
  (`mfcam.rs:183-197`, `:243`), exported as `device_path` (`ferrous-ffi/src/capture.rs:255-280`).
  It is documented as "informational: the engine and FFmpeg both address the device by id"
  (`ferrous-capture/src/lib.rs:438-440`) — which is exactly the defect.

### 1.5 Application audio, and the audio endpoints

- **Application Audio** resolves an image name to the first window's pid (`appaudio.rs:17-23`) and
  opens `new_application_loopback_client(pid)` (`:109`). A tray-only player with an audio session
  but no window cannot be resolved at all; two instances of `discord.exe` are one name; a process
  with a window but no audio session starts a silent capture. This is the crate's documented
  "window-derived" limit (`DESIGN-SOURCE-EDITOR.md:202`).
- **Audio endpoints** (Desktop Audio, Mic/Aux, Monitor, extra GoXLR channels) are selected by cpal's
  display label: `host.output_devices()?.find(|d| device_label(d) == n)`
  (`ferrous-audio/src/lib.rs:1024-1038`, `:1040-1049`, `:1104-1113`). A live switch that misses is
  visible: the switch fails and the previous stream keeps running (`:1083-1100`). At **startup** the
  device thread opens each saved device directly and a miss is only a log line
  (`desktop audio unavailable: …`, `:611-631`; extras at `:633-651`; monitor at `:661-667`), leaving
  the channel silent with nothing in the UI. Two devices with the same label resolve to the first.
  Note that `ferrous_audio_devices_json` exports **names only**
  (`ferrous-ffi/src/audio.rs:959-989`), so the shell has no id to store today.
- **cpal 0.18.2 already provides the stable key**: `DeviceTrait::id() -> DeviceId`,
  `HostTrait::device_by_id()`, and `DeviceId` implements `Display`/`FromStr` explicitly "so callers
  can persist them" (`cpal-0.18.2 src/traits.rs:64-67`, `:165`; `src/lib.rs:268-300`). On WASAPI the
  id is the IMMDevice endpoint id (`src/host/wasapi/device.rs:500-507`).

### 1.6 What is already stable, and must not be regressed

- Scene items are keyed by `id: u64` (`scene.rs:578-584`); clones store that id (`:102`), and
  `SceneCollection::rename_scene` rewrites nested-scene references *and refuses a duplicate name*
  because nested scenes are keyed by name (`scene.rs:1092-1141`). So scenes/clones do not share
  KI-27's defect and need no new field.
- The engine caches a source by item id and restarts it only when the whole `SourceConfig` compares
  unequal (`ferrous-engine/src/lib.rs:6161-6172`). Any new identity field participates in that
  `PartialEq`: writing it is a deliberate, visible restart (KI-28), and a resolver must never write
  it behind the user's back or the source would restart on every device change.

---

## 2. Proposed identity

### 2.1 Fields (additive, optional, `serde(default)`)

Put the identity **in the source config**, next to the legacy field it shadows (option A of
`DESIGN-SOURCE-EDITOR.md:223-239`). Option B (a shell-side sidecar) is still rejected for the same
reason: the authoritative collection is the engine's (`ferrous-ffi/src/engine.rs:632-667`), and a
sidecar would be the only copy of the identity and would desync on the first import or classic-app
save.

```rust
// crates/ferrous-core/src/scene.rs — new, plain serde data; no Windows types in core.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayId {
    /// DISPLAYCONFIG_TARGET_DEVICE_NAME.monitorDevicePath. Strongest: the monitor's own
    /// device-interface path (EDID + instance).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The adapter LUID and target id of the output ("which port"). Stable across arrangement,
    /// not across a GPU/driver change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter_luid: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_id: Option<u32>,
    /// \\.\DISPLAYn at pick time. Weakest tier; kept for display, logging and legacy matching.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowId {
    /// HWND at pick time. Only trusted after class + process are re-validated (§5.1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hwnd: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    /// Image name, not pid: a restarted app has a new pid but the same image name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    /// GetProcessTimes creation time (100 ns units). Optional generation marker; unavailable on
    /// protected/elevated processes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_started: Option<u64>,
    /// Exact title at pick time, for disambiguation only. Not a match key on its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}
```

Variant changes (only these three; the rest of `scene.rs:9-145` is untouched):

```rust
DisplayCapture {
    monitor_index: usize,                    // legacy mirror, kept and written at pick time
    #[serde(default, skip_serializing_if = "Option::is_none")]
    display_id: Option<DisplayId>,           // new
    capture_cursor: bool,
    #[serde(default)] max_fps: u32,
},
DxgiDisplayCapture { /* same two changes */ },
WindowCapture {
    title_contains: String,                  // legacy mirror
    #[serde(default, skip_serializing_if = "Option::is_none")]
    window_id: Option<WindowId>,             // new
    capture_cursor: bool,
    #[serde(default)] max_fps: u32,
},
VideoDevice {
    device: String,                          // legacy mirror = friendly name
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device_path: Option<String>,             // new: MF symbolic link
    #[serde(default)] resolution: Option<[u32; 2]>,
    #[serde(default)] fps: Option<u32>,
    #[serde(default)] audio_device: Option<String>,
},
```

Notes on the shape:

- **`skip_serializing_if`** keeps old documents byte-identical when re-saved by a build that has no
  id for the source (an unpinned legacy item writes nothing new). It also keeps the `.json.bak`
  diffs small.
- **The catalog does not need new fields.** `ferrous_source_kinds_json` describes the *visible*
  fields (`ferrous-ffi/src/capture.rs:495-731`); the ids are written by the picker as part of the
  whole `SourceConfig` (the picker writes the whole object, `DESIGN-SOURCE-EDITOR.md:419-434`), and
  `monitor_index`/`title_contains`/`device` stay the editable field. No `type:"id"` field is needed
  for these three kinds.
- **`DisplayId` and `WindowId` live in core, the resolvers in capture.** Core has no Win32
  dependency; `ferrous-capture` already owns `MonitorInfo`/`WindowInfo`/`CameraInfo` and the single
  creation path (`lib.rs:167-383`), and the FFI enumerations call it directly
  (`ferrous-ffi/src/capture.rs:145`, `:232`, `:303`). One place to enumerate, one place to resolve.
- **No `primary: bool` id.** "The primary display" is policy that changes with a checkbox; storing
  it as an identity would defeat the whole exercise.
- **Coordinate the shape with `DESIGN-SOURCE-EDITOR.md` before either lands.**
  `DESIGN-SOURCE-EDITOR.md:230-234` sketches `display_id: Option<String>` and flat `hwnd`/`class`
  fields. A string `display_id` cannot later become this object without a breaking migration (an old
  build would fail to deserialise the object into a string), so the two designs must agree first.
  If a flat shape is preferred, keep the same semantics and name the fields
  `display_path`/`display_luid`/`display_target`/`display_name` and
  `window_hwnd`/`window_class`/`window_process`/`window_started`/`window_title` — never add a nested
  object to a field an earlier build typed as a string. The object is recommended because
  `Option<DisplayId>` is an unambiguous "pinned or not" signal.

### 2.2 Resolution order: id → legacy → refuse, and a present id never falls through

The resolver is a pure function over a snapshot, so it is testable without hardware:

```rust
// ferrous-capture
#[derive(Debug, PartialEq, Eq)]
pub enum Pick { One(usize), Missing, Ambiguous }

pub fn pick_display(id: &DisplayId, keys: &[DisplayKey]) -> Pick;      // DisplayKey = the four fields
pub fn pick_window(id: &WindowId, windows: &[WindowKey]) -> Pick;      // WindowKey = hwnd + the rest
pub fn pick_camera(path: Option<&str>, name: &str, cams: &[(String, Option<String>)]) -> Pick;
// `name` is consulted only when `path` is None: a stored path that misses is Missing, not a
// reason to match a different camera by name.

// create_source (worker thread) asks for the snapshot once, picks, then opens that exact entry
// (Monitor/Window/IMFActivate by value). No second enumeration between pick and open;
// a validated HWND is opened with Window::from_raw_hwnd (windows-capture 2.0.1 src/window.rs:337-341).
```

Algorithm, in order:

1. **A stable id is present.** Resolve by the id only.
   - Display: compare every tier that the stored id has *and* the current topology can answer
     (`path`, then `(adapter_luid, target_id)`, then `device_name`). If more than one tier matches
     but they point at **different** entries, the id is internally inconsistent → `Ambiguous`
     (refuse); do not let a lower tier override a higher one.
   - Window: `hwnd` if `IsWindow` and class and process still agree; else class + process (+
     `process_started`) and, when several match, the exact `title`; else `Ambiguous`. A validated
     `hwnd` is accepted even when the window is minimized or DWM-cloaked (§5.1).
   - Camera: the `device_path` compared case-insensitively against the enumerated symbolic links.
   - If the id misses → **`Missing`, and stop. Do not try the legacy field.**
2. **No stable id (a legacy document).** Resolve exactly as today: display by index, window by title
   substring, camera by friendly name — with one deliberate exception: an out-of-range display index
   is now `Missing`, not "the primary display" (§4.1).
3. **Neither** → `Missing`, with a message that names the stored device.

The rule in one line: **a present id that misses is a failure, never a reason to substitute.**
Falling through from a missed id to the legacy field is precisely the silent retarget KI-27
describes, because the legacy field is the value that is wrong after a reorder.

### 2.3 Where resolution runs (and why the render thread is untouched)

Resolution happens inside `ferrous_capture::create_source` (`lib.rs:167-383`), which the engine
calls either inline for colour/test/text (`starts_instantly`,
`ferrous-engine/src/lib.rs:714-719`) or, for every capture kind, on a worker thread with a
one-slot reply channel (`:6230-6252`). So:

- `QueryDisplayConfig`, `EnumWindows`, MF enumeration and cpal enumeration never run on the render
  thread. This is the same class as GPU-BUDGET S7 "defer monitor/GoXLR enumeration — CPU only"
  (`docs/GPU-BUDGET.md:57`).
- No pass, texture, readback or draw call is added. Classification: **no GPU change**, by code path.
  The CPU cost is one extra `QueryDisplayConfig` per display source start *and* per monitor
  enumeration (the probe and the picker; the same query HDR already pays, `hdr.rs:53-90`) and one
  window enumeration only when the HWND tier fails. The probe documents itself as worker-thread-only
  (`ferrous-ffi/src/capture.rs:17-21`), which is where that cost belongs.
- The engine's 2 s retry (`lib.rs:6206-6212`) means a refused source is re-resolved every 2 s; that
  is the existing behaviour for any failed open, not new work.

### 2.4 UI on a miss: keep the config, say "device not found", offer a re-pick

This builds on `DESIGN-SOURCE-EDITOR.md` §3.4 (`:364-392`); the parts that become possible only with
this note are marked.

- **The config is never cleared or "fixed".** The item stays in the collection; the engine keeps
  `entry.config` and retries (`ferrous-engine/src/lib.rs:6118-6172`, `:6206-6212`); the error is
  stored (`:6297-6302`) and returned by `ferrous_source_info` (`scenes.rs:812-836`).
- **The row shows `device not found` *before* the engine errors**, because the shell can compare the
  stored id against the enumeration it fetches for the pickers (the `stale` row in
  `DESIGN-SOURCE-EDITOR.md:380`). That comparison must use the ids, not the index: "index 1 is
  present" is exactly the false positive that hides the reorder.
- **Properties** shows the stored description (monitor friendly name + `\\.\DISPLAYn`, window title +
  class/process, camera name + path) and the engine's error text
  (`PropertiesPanel.qml:55-61`, `enginebridge.cpp:2240-2268`), with **Pick another…**. The picker
  opens with the stored entry selected when it still resolves, otherwise nothing pre-selected and
  the stored value still visible.
- **Re-pick writes the whole `SourceConfig`** (one restart, which the UI says; `DESIGN-SOURCE-EDITOR.md:419-434`,
  KI-28) including the new id. It never writes a partial patch.
- **No Retry button for capture sources.** There is no bounded budget and no give-up for capture —
  the engine retries every 2 s indefinitely (`lib.rs:6206-6212`); the M1 Retry is for
  plugin/OBS-plugin hosts only (`PLUGIN-ISOLATION.md:26-29`).
- **Never auto-select the first device.** If a miss led the UI to silently pick entry 0, the defect
  would simply move from the resolver to the picker.
- **Create paths must not use the static default.** `kind.default` for a display is
  `monitor_index: 0` with no id (`ferrous-ffi/src/capture.rs:525-529`), and the Qt bridge hard-wires
  that object (`ui-qt/enginebridge.cpp:1849-1853`); the egui app creates a window from
  `windows.first()` and a camera from `video_devices.first()` (`app/src/app/sources.rs:930-940`,
  `:2030-2041`) without their ids. Add Source must take the enumeration entry's ready `source`
  (which will carry the id after §7 step 3), not the static default.

### 2.5 Audio endpoints (adjacent, same defect class)

These are `Settings` fields, not source configs (`settings.rs:300-348`), so they get their own
additive fields rather than a `SourceConfig` change:

```rust
// AudioSettings / ExtraAudioInput, beside each label
#[serde(default, skip_serializing_if = "Option::is_none")]
pub desktop_device_id: Option<String>,   // cpal DeviceId Display form
// … mic_device_id, monitor_device_id, ExtraAudioInput.device_id
```

Resolution: `host.device_by_id(&id)` (`cpal-0.18.2 src/traits.rs:64-67`) → exact label (today's
path) → **refuse**; never fall back to the system default when an id was stored. Today `None` means
"default" (`ferrous-audio/src/lib.rs:1029-1032`); `non_empty` treats a blank name as default for the
selected-device record and extra channels (`:595-599`, `:1051-1054`), but the startup open at
`:611-631` passes the raw value, so a stored empty string fails to open rather than using the
default. That inconsistency is another reason to make "default" an explicit state beside the id
rather than an absent value. The FFI's device list becomes
`{"outputs":[{"id":…,"name":…}],"inputs":[…]}`; because the Qt bridge reads strings today
(`ferrous-ffi/src/audio.rs:959-989`), add a new key (`outputs_detail`) or a versioned call rather
than changing the existing arrays.

One coordination point, visible in the working tree while this note was written: another change adds
`Engine::set_audio_device_setting` so a live device switch is recorded in the settings snapshot. That
call must write the endpoint id beside the label in the same step; otherwise a switch followed by a
save stores a label the next open cannot verify, and the id disappears on the first live switch.

---

## 3. Compatibility and migration

### 3.1 Decision: the ids do **not** bump a schema version

There is no version to bump (`scene.rs:1011-1022`), and the change is additive on both sides:

| Direction | Result |
|---|---|
| New build reads an old file | `display_id`/`window_id`/`device_path` are `None`; resolution uses the legacy fields exactly as today. **Unchanged behaviour** (the one exception is the out-of-range display index, §4.1, which is the defect being fixed). |
| Old build reads a new file | Deserialises: neither `SceneCollection` nor `SourceConfig` uses `deny_unknown_fields` (`scene.rs:9-145`, `:1011-1022`; `DESIGN-PERSISTENCE.md:150-154`). The ids are **ignored**, resolution uses the legacy mirrors, and **the ids are dropped on that build's next save** (the typed model has no field for them). It does not fail. |
| New build reads a file with `schema_version` (if groups lands) | Ignores the ids it does not need, validates the version as §3.4 says. |

So a version number would buy nothing for the ids: it cannot protect a build that predates the
check (the field is simply ignored), and it would collide with the number the groups work proposes
to use for a *breaking* addition. **Use field presence, not a version, to tell "pinned" from
"legacy".**

What *would* justify a bump later: removing the legacy fields, or changing what `monitor_index`
means (e.g. redefining it as a stable slot). Neither is proposed.

### 3.2 How an old collection loads (the migration is a no-op)

`serde(default)` on the options means the old JSON parses with `None`, and step 2 of §2.2 runs.
There is no data migration, no rewrite on load, and no "repair" that invents an id: inventing one
from the current index would *bake in* the wrong device and make the first reorder permanent. The
`Library::load_collection` path is unchanged (`ferrous-core/src/library.rs:149-168`).

For a user who wants to pin an existing source, the editor's **Pick another…** (or a "Pin this
device" action on the current selection) writes the id; that is the migration, one source at a
time, under the user's control.

### 3.3 The save path: write both at pick time, not at save

**Recommendation: write both fields when the device is chosen (create/apply/re-pick), and never
rewrite them at save.**

- The pick is the only moment the user has identified a device, and it already restarts the source
  (KI-28; engine `:6161-6172`), so writing two fields instead of one costs nothing extra.
- The save path cannot do it safely: `SceneCollection::save(&self)` serialises `self` directly
  (`scene.rs:1386-1391`), so a "normalise on save" would need a derived clone; and if that clone
  were published back to the engine, the rewritten `monitor_index` would restart every affected
  source at save time. Not acceptable.
- Consequently the legacy mirror is a **snapshot taken at pick time**. That is exactly today's
  semantics, so an old build reading the file behaves as it always did; after a reorder it is wrong
  in the same way it is wrong today.
- The FFI's authoritative collection is in memory (`ferrous-ffi/src/engine.rs:632-667`,
  `:739-761`), and the Qt shell now persists collections itself (KNOWN-ISSUES F-09), so this rule
  works for both shells.

### 3.4 If the groups `schema_version` lands

`DESIGN-SCENE-GROUPS.md:372-376` proposes `#[serde(default = "schema_v1")] schema_version: u32`,
1 for today's documents, 2 once groups can be saved, and `load` refusing `> CURRENT`.

- The ids ride **1**: they do not force 2, and a v1 file with ids is still a v1 document.
- Two conditions before that gate can ship, both verified behaviours today:
  1. `Library::load_collection` turns **any** load error into `SceneCollection::default()` after
     copying the file to `.json.bad` (`library.rs:149-168`). A "this was written by a newer
     Ferrous" refusal would therefore silently become an empty collection in the app. The gate must
     land with a distinguishable error that the library and both shells surface, not fall back.
  2. `ferrous_engine_set_collection` parses into the typed model and rejects a parse failure with
     `FERROUS_E_INVALID` (`ferrous-ffi/src/engine.rs:648-654`); it must carry the same distinct
     version message, or the shell reports a generic "invalid collection JSON".
- Do **not** use the version to make a new file unreadable by an old build: old builds ignore the
  field and read it anyway (§3.1). The honest protection is a release note plus the legacy mirrors.

### 3.5 Imported and generated collections

- **OBS import** maps `monitor_capture.monitor` to `monitor_index` (`ferrous-core/src/import_obs.rs:44-48`)
  and `window_capture.window` to `title_contains` (`:70-79`). OBS's own address is also positional,
  so no id can be recovered; imported sources stay legacy until re-picked. Say so in the import
  report (`ImportReport.skipped`, `import_obs.rs:20-26`) rather than pretend.
- **Templates** treat `monitor_index` as a "device" substitution slot
  (`ferrous-templates-ffi/src/template.rs:466-470`). Add `display_id`/`device_path`/`window_id` to
  the slot list only when the template is applied on the same machine; otherwise a template's
  positional slot is still the honest answer (P1).
- **Remote/FFI** carry the collection as JSON (`ferrous-ffi/src/engine.rs:739-761`), so the fields
  round-trip with no protocol change. `SourceConfig` derives serde; no header change is needed.

---

## 4. Failure semantics

### 4.1 Never substitute: the fallbacks to remove

| Today | Change |
|---|---|
| WGC out-of-range index → primary (`wgc.rs:1230-1234`) | error `monitor index N is gone; re-pick the display` |
| DXGI out-of-range index → primary (`dxgi.rs:363-367`) | same |
| Window title substring → first containing window | only when **no** `window_id` exists; a present id that misses is an error |
| Camera name → first exact name | only when no `device_path`; a present path that misses is an error |
| Audio: exact label, first match; a miss fails only a live switch (previous stream stays) and is a log line at startup (`ferrous-audio/src/lib.rs:1083-1100`, `:611-631`) | when an id exists: refuse and keep the previous stream / mark the channel; never substitute the default |

The first two are user-visible behaviour changes for legacy collections and belong in the release
note. They are the defect: a source that quietly captures the laptop screen because a monitor was
unplugged is worse than one that says "the display this source was saved for is not connected".

### 4.2 Error text contract

Free text through `ferrous_source_info`'s `out_error` (`scenes.rs:830-835`), with a stable leading
word so the UI and logs can classify without a new ABI:

```
device not found: display \\.\DISPLAY2 (path \\?\DISPLAY#GSM5B7F#5&…#{…})
device not found: window 0x00000000001A2B3C (class Notepad, process notepad.exe)
device not found: camera "Logitech BRIO" (path \\?\usb#vid_046d&pid_085e…)
device ambiguous: 2 windows match class Chrome_WidgetWin_1 + chrome.exe; re-pick
```

The structured form is the scene-doctor code, not a parsed prefix (§4.3).

### 4.3 Which existing path carries it

- **`ferrous_source_info`** is the per-source surface: native size + the last error
  (`scenes.rs:778-838`), published every frame from the source cache's `error`/`size`
  (`ferrous-engine/src/lib.rs:4869-4885`) and rendered in Properties
  (`PropertiesPanel.qml:55-61`). This works today and
  needs no change; the message is better because the resolver produced it. Before the source has a
  result it returns 0×0 and **no error** (`scenes.rs:819-821`), and while the engine itself is
  starting it answers `FERROUS_E_AGAIN` (`:769-771`), so the "device not found" banner appears when
  the start worker reports, not on the click.
- **The M1 source notice channel** is the event path: `SourceContext.notice`
  (`ferrous-capture/src/lib.rs:105-107`) → `notice_sink`
  (`ferrous-engine/src/lib.rs:5999-6009`) → `EngineEvent::Error` (`:525-527`). **Gap:** today only
  the plugin host calls it (`ferrous-capture/src/obs.rs:499`, `:538`, `:569-570`); `create_source`
  errors are returned to `finish_start`, which logs and stores the error but has no event sender in
  scope (`:6281-6304`). So a device miss is currently *not* an engine event. Fix: give `finish_start`
  the events sender and emit an `Error` only when the error text changes (the same dedupe the log
  already uses at `:6298`), using the bounded `try_send` so the render thread never waits
  (`:5999-6001`).
- **The scene doctor** is where a whole collection is checked: `ferrous-scenecheck-ffi` already
  walks each item's source JSON (`check.rs:600-686`) and has stable codes (`nested_scene_missing`,
  `clone_source_missing`, `path_missing`). Add `source_device_missing` (Error) and
  `source_device_ambiguous` (Warn), with a path `<scene>.items[i].source`. It has **no**
  `ferrous-capture` dependency (`Cargo.toml:18-22`) and must stay Windows-free, so pass an
  enumeration snapshot in `Options` (`check.rs:89-136`) under a `check_devices` flag, exactly like
  `check_paths` (`:750-790`). The shell fills the snapshot from the same probe calls it already
  uses.
- **Pre-flight is not the place** (§0.2): it takes settings, not a collection. Do not add a capture
  check there; a "source opens" check is a collection check.
- **Audio endpoints have no error surface today.** At startup a missing saved device is a log line
  and an inactive channel (`ferrous-audio/src/lib.rs:611-631`, `:633-651`, `:661-667`); the Settings
  panel shows the stored name as if it were working. With an endpoint id, Settings should mark it
  "device not found" from the same enumeration it already calls (and the engine should raise the
  live-switch message, `:1083-1100`) instead of leaving a silent channel.
- **Caveat for the Qt beta:** the scene-doctor panel is not staged (KI-09, `KNOWN-ISSUES.md:57`;
  `PARITY-MATRIX.md` P-07), so in the beta the visible path is the source's `source_info` error and
  the row chip. That is enough to stop silent retargeting; the doctor adds the pre-flight listing
  when its panel lands.

### 4.4 Retry and event noise

A refused source is retried every 2 s (`ferrous-engine/src/lib.rs:6206-6212`) and each retry
re-resolves. Because `finish_start` only logs when the text changes (`:6297-6301`), the event must
use the same rule; otherwise a monitor unplugged overnight fills the event queue with one error per
2 s. The queue is bounded and `try_send` drops rather than blocks (`:5999-6009`), but the UI would
still receive a flood.

---

## 5. Cases that cannot be stable (and what to do)

### 5.1 A window that is recreated: same title, new HWND

Common for Notepad, Explorer and anything that closes its window on "quit" but stays running.

- **Fallback:** class + process (+ optional `process_started`) must identify exactly one live
  window; the stored exact title disambiguates when several do. That covers the single-window
  recreation case.
- **Risk:** applications that use one window class for all windows (browsers: every top-level
  Chrome window is `Chrome_WidgetWin_1` + `chrome.exe`). Then class+process is ambiguous, the exact
  title is the only key — i.e. the fallback degrades to today's title matching, but with an
  explicit "ambiguous, re-pick" instead of picking the first. A *retitled* browser window is
  therefore still a re-pick; that is honest.
- **HWND reuse is the dangerous case.** Windows recycles handles. A saved `hwnd` must be trusted
  only after `IsWindow` + class + process agree; if they disagree, treat it as a **miss**, never as
  a match. Without that check, a saved source could attach to an unrelated (possibly sensitive)
  window that inherited the number.
- **Minimized/cloaked windows must not read as missing.** The resolver's HWND tier uses
  `IsWindow` + class + process, not the picker's capturable filter, so a window minimized after the
  source was saved still resolves; the capture then behaves as it does today (WGC may show a frozen
  or blank picture while minimized — that is not a device miss). The class+process *fallback* may
  use the visible enumeration; if the window is not enumerated it is `Missing`.
- **Elevated/anti-cheat windows** may refuse the process name (`ferrous-capture/src/lib.rs:421-422`)
  and the creation time. The id then has class + title only; treat class-only as insufficient
  (ambiguous) rather than guessing.

### 5.2 A monitor rearranged, replaced, or virtual

- **Stable:** the monitor's device-interface path (`monitorDevicePath`, EDID/instance based); the
  adapter LUID + target id (the port). Neither depends on the desktop arrangement or which display
  is primary.
- **Not stable:** `monitor_index` (position), `\\.\DISPLAYn` (the GDI source name assigned to a
  display path), desktop coordinates and `primary`. The current comment at
  `ferrous-capture/src/lib.rs:388-391` calls `device_name` stable; it is the best key the code has
  *today*, but it is weaker than the target identity that `hdr.rs` already queries.
- **Replacing a monitor with an identical model** may resolve to the same `monitorDevicePath` (same
  EDID/instance pattern), so the source follows the new unit. That is arguably correct ("the
  display in that position/model"), but it must be stated as a possibility, not a guarantee.
- **Virtual/RDP/indirect displays** may report no target name and no path. The id then falls back
  to LUID+target or `device_name`; if none can be compared, the source is `Missing` and says so.
- **A GPU/driver change** can change the LUID and target id while the monitor path survives; the
  path tier keeps the source working. A monitor moved to another GPU should still match the path
  (design assumption; validate in AC-1 on hardware with two GPUs if available — otherwise mark it
  unverified).

### 5.3 A camera whose path changes

- `device_path` (the symbolic link) follows the *device instance*, so a friendly-name rename is
  handled and a USB re-enumeration that creates a new instance is a miss → re-pick. A driver
  reinstall usually creates a new instance → re-pick.
- The **same physical camera moved to another USB port** may keep or change the instance path; if
  it changes, it is a miss. This is the trade-off against silently following a *different* camera.
- Identical cameras: their paths differ, so keying the picker on `device_path` finally lets the
  user choose the second one. The FFI list already carries both (`capture.rs:255-280`); the dedupe
  by friendly name (`mfcam.rs:236-239`) must move to the path (falling back to name when the path
  is absent).
- The egui shell lists cameras through FFmpeg's dshow names (`app/src/app/mod.rs:2070`,
  `ffsource.rs:496-497`), while the FFI lists MF friendly names; the two name sets are not
  guaranteed identical. The egui path must either switch to `ferrous_capture::list_cameras()` (MF)
  or resolve the chosen dshow name to an MF path before writing the id. Do not assume they match.

### 5.4 Application audio

The identity is the image name by design; a restarted app keeps it (the useful part), two instances
share it (ambiguous), a tray-only app cannot be found at all (no window). A `pid` is per-run and
must not be persisted. A proper fix is a session-based pickup inside the capture crate (the WASAPI
loopback API is opened *with* a pid, `appaudio.rs:109`), which needs the session's process at
runtime — an engine/capture feature, not a stored field. Out of scope here; the honest UI label is
"app (all windows)" (`DESIGN-SOURCE-EDITOR.md:584-586`).

### 5.5 Audio endpoints

`DeviceId` survives a rename (that is its point) but changes if the device is uninstalled/reinstalled
or moved to a different audio endpoint instance. If it misses, refuse rather than fall back to the
system default: silently recording the speakers instead of the headset is the same class of defect.

---

## 6. Acceptance tests

Convention: unit tests carry the topology/reorder proofs (no second monitor required); the Qt
`--verify` cases carry the end-to-end evidence and must take case ids from `ui-qt/main.cpp` at
implementation time (`DESIGN-SOURCE-EDITOR.md` appendix). Every unit test uses the pure pickers and a
synthetic snapshot, so it runs in CI on a headless agent.

**AC-1 — a reordered monitor keeps its source.**
Unit: two snapshots of one topology, `A=[M1,M2]` then `B=[M2,M1]` (same `monitorDevicePath`,
swapped indices/devices); a source saved with `display_id.path = M1` picks **index 1** in B and
**index 0** in A. A source with only `monitor_index: 0` picks 0 in both (today's semantics). Assert
that `pick_display` returns `Missing` when none of the stored tiers is present — even though the
saved index still names a monitor — and never `One`. Hardware:
`--verify` creates a source on the non-primary display, the operator swaps the arrangement in
Windows Settings, and the source's `source_info` still reports the same native size and the same
monitor name; screenshot + log line. If only one display is available, record that and rely on the
unit test (state it in the evidence line).

**AC-2 — a retitled window survives; a reused handle does not retarget.**
Unit: same `hwnd`, changed title → `One`. `hwnd` gone, one window with the saved class+process →
`One`. Two candidates with the same class+process and different exact titles → the exact title wins;
two with the same title → `Ambiguous`. A recycled `hwnd` whose class or process differs → `Missing`
(never `One`). Manual: create a Window Capture on Notepad, retitle the document, restart the source;
the picture is still Notepad. Then close it and let an unrelated window take the handle (or fake the
snapshot in the unit test); the source reports `device not found`, it does not capture the other
window.

**AC-3 — a renamed camera resolves by path.**
Unit: snapshot `[(friendly "BRIO", path P)]` with stored `device_path = P` and `device = "BRIO"` →
`One`; rename friendly to "Logitech BRIO" in the snapshot → still `One`; remove P and keep the name →
`Missing` (the present path must not fall back to the name). Two identical friendly names with
different paths → both offered and individually resolvable. Manual with a webcam: rename it in
Device Manager (or OBS), restart the source; it still opens. Remove it; the row says
`device not found` and the collection still contains the original `device`/`device_path`.

**AC-4 — an old collection behaves as before.**
Unit: a fixture JSON for each of display/window/camera **without** the new fields loads; the ids are
`None`; the legacy resolution picks the same entry as the old code on a snapshot with no reorder.
`serde_json::to_string` of the loaded collection contains no new keys (the `skip_serializing_if`
guarantee). Assert the one intentional difference: a legacy display source with an out-of-range
index now errors instead of returning the primary (it is the defect; the test names it).

**AC-5 — save, load, ids round-trip.**
Unit: build a collection with `display_id` (all four tiers), `window_id` (all five fields) and
`device_path`; `SceneCollection::save`/`load` (`scene.rs:1386-1391`, `:1366-1384`); assert
`PartialEq` equality and that the JSON keeps the keys. Also assert `SceneCollection::default()`
still round-trips and that an item whose id is `None` serialises without the key.

**AC-6 — a missing device never substitutes.**
Unit, one case per resolver: a stored id that is absent → `Missing`, and the code path never falls
through to the legacy field (the test passes a legacy field that *would* match something else and
asserts it is still `Missing`). Audio: a stored `DeviceId` absent from the snapshot → refuse, not
`default_output_device`. This is the test that keeps KI-27 closed.

**AC-7 — the probe's ready `source` carries the id.**
`ferrous-ffi/tests/abi.rs` style: `ferrous_capture_monitors_json` returns `monitor_path`,
`adapter_luid`, `target_id` on each monitor and `source.display_id` in the ready config;
`..._windows_json` returns `source.window_id` with `hwnd`/`class`/`process`; `..._cameras_json`
returns `source.device_path`. Add that `source` verbatim through `ferrous_source_add_json`
(`scenes.rs:480-552`) and read it back through `ferrous_engine_collection_json`
(`engine.rs:739-761`) — the ids survived. `--verify`: Add Display Capture from the picker, read the
collection JSON, assert the id is present and equals the picked monitor's.

**AC-8 — the miss is visible without inspecting Properties, and the doctor lists it.**
Unit: the engine's `finish_start` emits exactly one `EngineEvent::Error` for a new error text and
none for an identical repeat (drive it with a fake start result, as the idle/obs tests do). Scene
doctor: a collection with a display id absent from a supplied snapshot yields
`source_device_missing` at `<scene>.items[i].source`; an ambiguous window yields
`source_device_ambiguous`; both disappear when the snapshot contains the device. Manual:
`--verify` shows the source row's warning chip and Properties' banner before the engine has
produced a frame.

---

## 7. Effort and order

Agent-hours for the minimum credible version, excluding review and release packaging. P0 closes
KI-27 for display, window and camera (the three kinds the current shells expose). P1 is the
adjacent audio/scene-doctor work.

| Area | P0 | P1 | Notes |
|---|---|---|---|
| Core (`DisplayId`, `WindowId`, `device_path`, serde/equality/round-trip tests, `schema` note) | 6–8 | — | additive; includes the mechanical `None` sweep of ~15 construction sites (app, core tests, templates, remote tests, the probe) |
| Capture — display (`QueryDisplayConfig` target name + pure picker + remove the primary fallback) | 5–7 | — | `hdr.rs` already does the query; extend, don't duplicate |
| Capture — window (HWND validation, class/process/creation time, pure picker, exact-title disambiguation) | 5–7 | — | the process-creation-time tier is optional; protected processes can refuse it |
| Capture — camera (path-first open, dedupe by path, path→friendly-name for FFmpeg) | 2–3 | — | MF enumeration already returns the link |
| Engine (thread the id through `create_source`; emit the error event on a text change) | 2–3 | — | no render-thread work, no GPU change |
| FFI (ids in the three ready `source` objects; new monitor fields; header/README/abi tests) | 5–7 | — | the pickers' `source` is the one place a shell should have to read |
| UI — Qt (write both on create/apply/re-pick, stale from ids, banner + re-pick, no default substitution) | 9–13 | — | rides the QML/bridge work `DESIGN-SOURCE-EDITOR.md` lands; same probe calls |
| UI — egui, shipping (same writes; camera list MF/path; keep the classic app honest) | 3–4 | — | `app/src/app/sources.rs`, `:2003-2041` |
| Docs/release note (including the removed primary fallback) | 1–2 | — | |
| Audio endpoint ids (settings + `ferrous-audio` + FFI + both shells) | — | 8–12 | cpal `DeviceId` already supports persistence |
| Scene doctor (`source_device_missing`/`source_device_ambiguous`, `check_devices`, tests) | — | 5–8 | snapshot in, no `ferrous-capture` dependency |
| Templates/import id mapping | — | 3–5 | OBS import cannot recover an id; report it |
| **Total** | **38–54** | **16–25** | **54–79** |

**Re-price, not a new budget line.** `DESIGN-SOURCE-EDITOR.md` §6 package 1 priced "stable
addresses" at 12–20 h for `display_id` + window `hwnd`/`class` in core, engine resolve-with-fallback
and a round-trip test. That package did not include camera paths, audio endpoints, the
"present id never falls through" rule, the FFI ready-`source` changes, the stale/re-pick UI, the
scene-doctor codes or the egui shell. P0 (38–54 h) replaces the 12–20 h line; the combined editor
total rises by roughly 18–42 h (38–54 h against 12–20 h, not a sum) and
should be reflected in `PARITY-MATRIX` S-04 when the work is scheduled.

**Migration order (each step independently shippable):**

1. **Core types only.** No reader or writer uses them; nothing changes for anyone. Tests prove old
   documents still load and serialise byte-compatibly.
2. **Capture pickers + resolvers.** `pick_*` land with unit tests; `create_source` passes `None`
   ids, so the only behaviour change is the removed primary fallback. Ship that change with its
   release note in the same step (not deferred), so the resolver and the observable behaviour never
   disagree.
3. **FFI enumerations carry the ids in the ready `source`.** A shell can now store an id by copying
   the object it already receives. No UI change yet.
4. **UI writes both.** Qt create/apply/re-pick and the egui pickers; stale computation, banner,
   re-pick. **KI-27 is closed here** for display/window/camera.
5. **Engine event + scene doctor.** The miss becomes an `EngineEvent::Error` on change and a
   scene-doctor finding.
6. **Audio endpoints**, then templates/import, then remove the now-unused legacy-only helpers (do
   not delete the legacy fields).

Do not start step 4 before step 3: a UI that writes an id it cannot read back from the probe would
invent one from the index, which is the defect again. Do not remove the legacy fields in this
programme at all — they are the only thing an old build can resolve.

---

## 8. Risks and open questions

1. **Monitor-path availability.** `monitorDevicePath` may be empty for virtual/RDP/indirect displays.
   The tiered id handles it, but the UI must not call such a source "pinned" when only
   `device_name` was stored. Show the strength ("saved by monitor id" vs "saved by position").
2. **Stability assumptions need one hardware pass.** "The monitor path survives a port change" and
   "the path survives replacing the monitor with the same model" are design assumptions, not
   measurements in this tree. AC-1 must record what the machine actually did; if the path does not
   survive a port change, say so and keep LUID+target as the middle tier (still better than the
   index).
3. **The removed primary fallback is a visible regression for a careless user** ("my laptop screen
   recorded when the dock was unplugged"). It is the fix. Put it in the release note with the
   re-pick instruction.
4. **Scene-doctor snapshot freshness.** A doctor run with a stale snapshot could report a present
   device as missing. Take the snapshot at check time and include the enumeration timestamp in the
   report (each finding already carries an `id`, `check.rs:64-87`).
5. **Event flood** if the error-dedupe is missed (§4.4).
6. **The `SourceConfig` equality trap.** Any code that "normalises" ids into the config on every
   collection publish restarts the source (engine `:6161-6172`, KI-28). Resolve, do not rewrite.
7. **Two shells, two camera name spaces** (§5.3). Unify before shipping ids, or egui will write a
   path it cannot map back from its dshow list.
8. **Old-build save loses the ids** (§3.1). Accept and document; do not add a sidecar to work around
   it (`DESIGN-SOURCE-EDITOR.md:241-244`).

---

## Appendix — what I could not verify

- **No build, no run.** Every runtime claim is a code or registry-source read; I did not launch
  either shell, reorder a monitor, retitle a window, rename a camera or open an audio endpoint. The
  acceptance tests above are the plan to observe those.
- **OS stability of `\\.\DISPLAYn` and `monitorDevicePath`** is design reasoning from the APIs, not
  a measurement. `windows-rs 0.62.2` exposes the fields and `hdr.rs` already uses the query; what
  Windows does to them across a port change is unproven here.
- **FFmpeg's dshow name matching** is not inspected in this tree (the engine passes `video={device}`,
  `ffsource.rs:193`); "a rename fails visibly" relies on FFmpeg's own error, not on a test.
- **The working tree moves.** While this note was written the capture probe and the nested-scene
  work were committed (`f6050e5`, `4947bb5`) and `crates/ferrous-engine/src/lib.rs` kept receiving
  uncommitted edits; its line numbers are the volatile ones. If those files are revised again, the
  citations move, not the design.
- **GPU classification** is by code path (no pass/texture/readback), not `gpu-probe`; this design
  changes no frame.
