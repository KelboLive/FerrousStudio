# Hunt: panics and silently dropped failures

**Read-only except one trivial fix (marked UNVERIFIED). No build, test, clippy or fmt was run after
the owner's stop order.** Sites are production code unless noted. “Thread” is where the failure
lands; a capture-thread panic freezes that source, a render-thread panic freezes every output, a UI
panic closes the app.

The hunt was source-level (`rg` over `crates/*/src` and `app/src`, tests/examples excluded). Counts
at the bottom. The one edit is in `app/src/app/soundboard.rs` (a user-controlled string slice).

## Table

Ranked by consequence (lost data → frozen picture → crash → wrong output → cosmetic), then
reachability.

| # | Site | Kind | What can reach it | Consequence / thread | Fix |
|---:|---|---|---|---|---|
| 1 | `app/src/app/library.rs:30,33,45,48,71,108,148` | swallowed | Clicking Save profile/scene, switching profile, or closing with a full/bad disk | **Lost save**; UI shows the action as done; user loses settings/scenes. UI thread | Return/propagate the `Result`; show an error notice and keep the old profile. Not changed. |
| 2 | `app/src/crash.rs:61-62,129-134` | swallowed | A panic/abort while the crash log is unwritable | **Lost crash report**; nothing to attach later. Crash handler thread | Log the write error to stderr (best effort); mark the report as unsaved. Not changed. |
| 3 | `crates/ferrous-capture/src/wgc.rs:969` | silent fallback | WGC item without cursor-capture support, or `SetIsCursorCaptureEnabled` fails | Cursor absent from a window/game capture; user sees “capture has no mouse”. Capture thread | Log once with the HRESULT and count `cursor_disabled`. Not changed. |
| 4 | `crates/ferrous-capture/src/mfmedia.rs:610,629,634` | silent fallback | Media Foundation camera/capture card rejects stream selection | No video or no audio from a device that otherwise opened; source looks live but silent/black. Capture thread | Log once per stream and report `SourceNotice::Error`. Not changed. |
| 5 | `crates/ferrous-capture/src/text.rs:204` | swallowed | Text-from-file source, file deleted/unreadable/ACL-denied while running | Overlay keeps stale text; user edits the file and nothing changes. Capture thread | Log once and publish an error notice; keep the last frame. Not changed. |
| 6 | `app/src/preflight.rs:826` | swallowed | `thread::Builder::spawn` fails (handle/thread exhaustion) | Preflight job never starts; UI waits forever. UI/helper thread | Return an `Err` probe result; show “could not start probe”. Not changed. |
| 7 | `app/src/webdock.rs:219,223,227,235` | swallowed | WebView2 `load_url`/`set_bounds`/`set_visible` fails (host restart, disposed view) | Blank or misplaced web dock, no error. UI thread | Collect the first failure and show it once in the dock. Not changed. |
| 8 | `crates/ferrous-capture/src/wgc.rs:390,500,536,559,570,586,628` | panic | Driver/device error or a state mismatch between `ensure_*` and the use (`expect("made above")`) | **Capture thread panic**; source freezes, no event. Capture thread | Return `Err` from the helper instead of `expect`; the caller already has a `Result` path. Not changed (invariants look sound, but this is the capture thread). |
| 9 | `crates/ferrous-engine/src/lib.rs:4728` | panic | A destination/mode combination that reaches output start without a primary plan | **Output-start panic** on the engine/UI start path; recording/stream fails. Engine thread | Return the existing `Err`/event instead of `expect`. Not changed. |
| 10 | `crates/ferrous-engine/src/lib.rs:5728` | panic | OS refuses the render thread at startup | **App cannot start**, panic on the caller; rare resource exhaustion | `anyhow`/event and a clean “engine failed to start”. Not changed. |
| 11 | `crates/ferrous-core/src/settings.rs:1410`/`1424-1456` | silent fallback | Corrupt/truncated `settings.json` | Loads defaults or `.json.bak`; the user sees settings reset. Logs a warning only to the file. | Already logs; surface “settings recovered/defaulted” in UI. No code change. |
| 12 | `app/src/app/mod.rs:886` | panic | A layout is taken while an item edit/undo removed it | UI panic during scene/layout edit. UI thread | `.take()` then handle `None` (skip/repair). Not changed. |
| 13 | `app/src/app/mod.rs:2256` | panic | Output pick changes between the enabled check and use | UI panic while starting an output. UI thread | `if let Some` and a notice. Not changed. |
| 14 | `app/src/vst3_ui.rs:92` | panic | A cache path with no parent (root/volume path) | UI panic while loading VST3 cache. UI thread | `if let Some(parent)`; skip the write with a log. Not changed. |
| 15 | `crates/ferrous-webdock/src/strings.rs:113,122` | panic | Host passes a non-UTF-8 string through the FFI | Webdock/FFI panic; dock dies. FFI thread | `CStr::to_str()` error → return the existing null/error code. Not changed. |
| 16 | `app/src/app/soundboard.rs:20` | panic / unchecked input | User types a 6-byte non-ASCII colour (e.g. three 2-byte or two 3-byte chars); `s[i..i+2]` splits a UTF-8 boundary | **UI panic while editing a pad**. UI thread | **FIXED (UNVERIFIED):** use `s.get(i..i+2).and_then(...)`; returns `None` for a non-boundary. |
| 17 | `crates/ferrous-capture/src/wgc.rs:973,982` | silent fallback | Border setting or minimum-update interval unsupported | Capture border remains / capture runs at full refresh instead of the cap; extra GPU/power with no log. Capture thread | Log once (“minimum interval unsupported”); the interval is a performance promise. Not changed. |
| 18 | `crates/ferrous-capture/src/browser.rs:1032,1248` | swallowed | CDP socket closes or target disappears while stopping screencast/closing target | Stale browser frames or a leaked target; no error. Capture thread | Log at debug/warn once; count. Not changed. |
| 19 | `crates/ferrous-audio/src/soundboard.rs:146,151,155,160` | swallowed | Audio worker thread died or its channel is full | Pad click/hold/stop is silently lost; user hears nothing. UI → audio thread | Return a bool and show “audio engine unavailable”. Not changed. |
| 20 | `crates/ferrous-engine/src/lib.rs:2005,2663,3410` | swallowed | Bounded engine-event channel is full (burst of errors) | Error/info events are dropped; the UI never sees the failure. Render thread (try_send) | Count drops; surface a single “events lost” warning. Existing `try_send` is deliberate (never block). Not changed. |
| 21 | `crates/ferrous-output/src/stats.rs:481,494` | swallowed | FFmpeg prints an unexpected bitrate/speed token | Stats show the previous value; “why is bitrate 0?” mystery. Output thread | Debug log the unparsed token; keep last good value. Not changed. |
| 22 | `crates/ferrous-capture/src/resolve.rs:308` | panic | Monitor enumeration races removal (monitor unplugged between open and resolve) | Capture start panic/failure instead of `Missing`. UI/engine start | Use the existing `Missing` error. Not changed. |
| 23 | `crates/ferrous-capture/src/wgc.rs:694` | unchecked input | Minimized/zero-size captured window reports `ContentSize` 0 | Readback/pool at 0×0; error or frozen frame. Capture thread | Guard `content.Width/Height == 0` and wait/retry. Not changed. |
| 24 | `crates/ferrous-core/src/frame.rs:61` | unchecked input (debug-only assert) | A capture path builds a `VideoFrame` whose data length ≠ w×h×4 | Release build accepts a short frame; downstream slicing/compose reads garbage or panics. Capture thread | Keep the assert in debug; add a checked constructor on capture boundaries. Not changed. |
| 25 | `crates/ferrous-capture/src/dxgi.rs:1354,1358,1442` | swallowed | `ReleaseFrame`/session release fails during cleanup | Duplication left holding a frame; next `AcquireNextFrame` stalls or ACCESS_LOST. Capture thread | Log and mark the session for recreate. Not changed. |

## Counts by kind

- **Panic / direct-index / expect:** 8 sites (WGC expects, engine primary, engine render-thread
  spawn, app layout take, app output pick, VST3 parent, webdock UTF-8, soundboard slice). One fixed.
- **Swallowed (`let _ =` / `if let Ok`):** 11 sites (profile saves, crash report, text file, preflight
  spawn, webdock commands, browser CDP, soundboard commands, engine events, output stats,
  DXGI release).
- **Silent fallback:** 4 sites (WGC cursor, WGC min-update interval, MF stream selection, webdock
  command failure). The WGC held→copy and shared-preview→private fallbacks are *not* silent: they
  log and increment counters.
- **Unchecked external input / error path returns no signal:** 4 sites (settings recovery, WGC
  ContentSize, VideoFrame length, `Output::send`-shaped bools). The E3 `publish -> false` shape is
  already fixed; no new `publish`-style silent bool was found.
- **Fixed unverified: 1** (`app/src/app/soundboard.rs:20`).

## Worst three

1. **Profile/scene save failures are discarded** (`app/src/app/library.rs`). A full disk, read-only
   folder or failed atomic rename gives the user a “saved” experience and loses the document.
2. **Crash-report write failures are discarded** (`app/src/crash.rs`). The next crash has no artifact,
   which is exactly when the evidence matters.
3. **Capture fallbacks are silent** (`wgc.rs` cursor/interval and `mfmedia.rs` stream selection). The
   source opens and looks alive but the picture is missing the cursor, runs hotter, or has no
   audio/video; the user sees a broken capture with no error.

## Measured, no action / not a bug

- WGC held-frame → copy fallback logs and increments `fallbacks`; the statistics line exposes it.
- Shared preview → private canvas fallback logs (`ferrous-render/src/gpu.rs:1941`) with the error.
- GPU compositor loss → CPU fallback publishes `gpu_cpu_fallback` in `EngineStatus` and an event.
- `write_silence`’s `bool` is checked at both call sites.
- The engine’s bounded event `try_send` is intentionally lossy on a full queue; it should be counted,
  not made blocking.

## Verification status

**No build, test, clippy or fmt has been run since the stop order.** The only edit is the soundboard
UTF-8 slice guard. It has not been compiled; a build should run
`cargo test -p ferrous` (and the soundboard UI test if one exists) before trusting it. All other rows
are findings only, not changes.
