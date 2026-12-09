# OBS plugin host (Rust side)

What the engine and `tools/obs-host` do today, extracted from the removed Qt design note
(`DESIGN-OBS-PLUGIN-HOST-QT.md`, recoverable at tag `qt-dogfood-2026-12-08-b2`). The Qt UI plan is
gone with the Qt shell; this page keeps the engine-side behaviour and invariants.

## Source model

- `SourceConfig::ObsPlugin { type_id, #[serde(default)] name, #[serde(default)] settings: String }`
  (`crates/ferrous-core/src/scene.rs`), labelled "OBS Plugin Source". `settings` is a **JSON string**,
  not an object.
- `ferrous_capture::create_source` maps it to `obs::ObsPluginSource::start(type_id, settings, audio,
  item_id, notice)` (`crates/ferrous-capture/src/lib.rs`). The OBS import produces the same shape and
  copies the OBS source's JSON into `settings` (`crates/ferrous-core/src/import_obs.rs`).
- It is not a "starts instantly" source, so the engine builds it on a helper thread; the render thread
  never waits for libobs (`crates/ferrous-engine/src/lib.rs`).
- It may carry audio: `may_have_audio` includes `ObsPlugin`, so the item gets a mixer channel and the
  host's audio callback feeds it.
- Settings changes apply **live**, not by restart: `ObsPluginSource::update` parses the JSON and posts
  it to the worker's mailbox, returning `true`, which is the contract the engine relies on to skip
  recreation.
- A source that is neither visible nor `keep_running` stops after a 10 s grace (`IDLE_GRACE`). For an
  OBS source that means the host process exits.

## Restart and status

One long-lived worker thread per source holds `State::{Starting, Running, Backoff{attempt,until},
Failed, Stopped}`. Constants: `MAX_ATTEMPTS = 5`, backoff `0.5/1/2/4/8 s`, `RESET_AFTER = 30 s`,
`HOLD = 5 s`, tick `250 ms` (`crates/ferrous-capture/src/obs.rs`). While a host restarts, the last
`VideoFrame` is repeated for 5 s and then replaced by a generated slate. A crash produces an
`EngineEvent` through the notice sink.

The per-source status string is the UI contract (measured in `PLUGIN-ISOLATION.md`):

| State | `Source::status()` text |
|---|---|
| first start | `None` (a slow source is silent) |
| restarting | `OBS plugin host starting (attempt N/5)` |
| backoff | `OBS plugin {type_id}: host restarting (attempt N/5), next in X.X s` |
| gave up | `…host failed 5 times (error) — retry the source when the plugin is fixed` |

The engine folds that into `source_info` in place of the error. Manual retry is a request: any known
id returns `FERROUS_OK`, a healthy source ignores it, and when no source object exists (a failed
*start*) the engine's 2 s start loop is the retry (`crates/ferrous-engine/src/lib.rs`).

## The host process

The binary is the package `ferrous-obs-host` under `tools/obs-host`; there is no
`crates/ferrous-obs-host`.

- **Launch.** `ferrous_obs::host_path()` = `FERROUS_OBS_HOST`, else
  `<dir of the shell exe>\ferrous-obs-host.exe`. `obs_dir()` = `FERROUS_OBS_DIR`, else
  `%ProgramFiles%\obs-studio` if `bin\64bit\obs.dll` exists. `Host::spawn` refuses without an OBS
  install and passes `--obs-dir`/`--media-port`, with stderr to `%TEMP%\ferrous-obs-host.log`; a
  missing host exe fails at `Command::spawn`, and `ObsPluginSource::start` checks it first with a
  clean message.
- **Protocol.** JSON lines: `Command_::{List, Create{id,settings,epoch}, Properties, Update{settings},
  Click{property}, Quit}` and `Reply::{Ready{version}, Types{inputs,filters}, Created{width,height,
  source_id}, Properties{properties,settings}, Ok, Error}` (`crates/ferrous-obs/src/protocol.rs`).
  `TypeInfo` carries `id/name/video/audio`; `Property` is `name/description/visible/enabled` plus a
  tagged `PropertyKind` (`bool/int/float/text/path/list/color/button/font/group/other`).
- **One host per source, one source per host.** `Create` fails if a source already exists. Starting
  is expensive: libobs startup, OBS version gate 30–32, a throwaway config dir
  `%TEMP%\ferrous-obs-host-config`, then every module in `<obs_dir>\obs-plugins\64bit` opened and
  initialised.
- **UI plugins are skipped, not loaded.** Each uncached module is probed in a child process (15 s cap)
  and cached by path+mtime in `modules.json`; a binary that imports `obs_frontend_get_main_window` is
  treated as a UI plugin and skipped. This is why the *first* host start on a machine with many
  plugins is slow (seconds to tens of seconds); later ones are fast.
- **Frames are CPU copies over loopback TCP**, not shared memory: the host renders into a texrender,
  stages/maps it, unpremultiplies, and writes `(MediaHeader, Vec<u8>)` to the socket
  (`tools/obs-host/src/main.rs`, `crates/ferrous-obs/src/lib.rs`). Labelled "shared-memory" in older
  notes; it is a socket. `PLUGIN-ISOLATION.md` (M4) is where a shared-memory ring or shared texture
  would come from — neither is built.
- **Teardown.** `Host::drop` sends `quit`, waits 2 s, then kills; the source drops its host on a
  helper thread the engine owns, so remove never blocks the render thread. M1 measured 0 orphan hosts.
- **Request timeout.** 10 s per request; 30 s for the initial `Ready`.

See [`PLUGIN-ISOLATION.md`](PLUGIN-ISOLATION.md) for crash recovery and device-loss milestones, and
[`OBS_PLUGIN_BRIDGE.md`](OBS_PLUGIN_BRIDGE.md) for what the bridge does and does not support.
