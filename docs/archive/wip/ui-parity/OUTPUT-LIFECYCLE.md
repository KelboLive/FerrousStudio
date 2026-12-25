# Output lifecycle: ABI keys, shell states and the stop bound

Status: implemented on `ui/modern-shell` (2026-12-08). This is the shell half of the lifecycle the
output crate reports: final size/status/drift after a stop, the muxed byte counter, the replay ring
and the 17 s stop bound. No GPU work, no new poll, no timer while idle.

## 1. ABI (`ferrous_outputs_get_json`)

Top level:

| Key | Meaning |
| --- | --- |
| `engine_state` | `running` / `starting` / `applying` / `failed` / `busy` (unchanged). |
| `stop_bound_secs` | Worst case for a queued stop, from the engine's `STOP_BOUND`: **17 s** in a release build (15 s FFmpeg flush grace + 2 s writer-join grace). The shell shows it in the "stopping…" tooltip and uses it as its own deadline. |
| `record`, `record_vertical`, `stream`, `replay`, `vcam` | One entry each (below). |
| `link` | Unchanged sender/receiver entries. |

Per output entry (`record`, `stream`, `replay`, `vcam`; `record_vertical` has the subset noted
below):

| Key | Meaning |
| --- | --- |
| `state` | FFI slot state: `stopped` / `starting` / `running` / `stopping` / `failed`. Kept for compatibility. |
| `phase` | Engine lifecycle: `starting` / `running` / `stopping` / `stopped` / `failed` / `cancelled`. Adds `cancelled`; a stopped-with-error is `failed` here, with the nuance in `last_stop.status`. |
| `active` | `true` while the slot is running. |
| `target`, `path`, `elapsed_secs`, `frames`, `frames_skipped`, `bitrate_kbps`, `speed`, `reconnecting`, `connected`, `error` | Unchanged. |
| `bytes` | Historical counter: while running, bytes handed to FFmpeg's input (raw BGRA/YUV or compressed packets; the camera's NV12 bytes for vcam); after a stop, the final file size when known. |
| `bytes_output` | **Muxed** bytes from FFmpeg's `size=` progress, monotonic, 0 until the first progress line. This is the number the shell shows as "written". |
| `replay` | `null` unless this is a running replay output; then `{segments, segments_retained, segment_secs, bytes, seconds}` (`seconds` = whole held history). |
| `last_stop` | `null` until the output stops; then `{status, outcome, bytes, frames, elapsed_secs, drift_ms, audio_drops, packets_dropped, gap_note, error}`. `outcome`, `audio_drops`, `packets_dropped` and `gap_note` are additive since 2026-12-08 (E4); older consumers can keep reading `status` alone. |
| `stop_seq` | Increments exactly once per completed stop. A second stop on an already-stopped output does not change it, so the shell can raise one completion notification per stop. |

`last_stop.status` is `stopped`, `stopped-with-error` or `cancelled`. `last_stop.outcome` adds
`stopped-with-gaps`: encoded packets were lost on the way to the muxer (the disk, or the network for a
stream, could not keep up), so the file is valid but has a gap from each loss until the next keyframe.
`packets_dropped` counts them, `gap_note` is the user-facing sentence (null when nothing was lost),
and a gapped stop is **never** reported as a clean one — it is still a stopped output that nothing
retries.

- `last_stop.audio_drops` is the number of 10 ms audio chunks the mixer discarded for this output
  (more than ~2 s behind). The file keeps time because the gap is silence, so this is the only field
  that shows the *output* was overloaded. A different failure from `packets_dropped`, which loses
  video.

- `last_stop.bytes` is the final file/ring/stream byte count (authoritative; `bytes_output` is the
  live counter).
- `last_stop.drift_ms` is `null` until both an audio and a video timeline reached the muxer; then
  it is video timeline minus audio position in ms (positive = video ahead). A video-only output
  reports `null`, never its duration.
- A full disk is **`status: "stopped-with-error"` with the disk text in `error`** (e.g.
  `No space left on device`). The engine's recovery policy does not retry it; the shell must not
  offer a retry for it.
- A start cancelled by a stop is `status: "cancelled"` (with `bytes` if a file existed), not a
  clean `stopped`.

`record_vertical` (`RecordSettings::vertical_too`) is additive and simpler:
`state` (`running`/`stopped`), `phase`, `active`, `path`, `elapsed_secs`, `frames`,
`frames_skipped`, `bytes`, `bytes_output`, `last_stop`. It has no `target`, `reconnecting`,
`connected`, `replay`, `stop_seq` or `error`; a vertical-only failure still reaches the client as a
generic `FERROUS_EV_ERROR`.

## 2. Shell states

`ui-qt/controlsbridge.*` exposes the new fields per slot (`OutputState`):
`phase`, `bytesOutput`, `driftMs` (invalid/undefined when null), `lastStop` (`QVariantMap`),
`lastStopText` (display-ready), and the replay facts (`replaySegments`, `replaySegmentsRetained`,
`replaySegmentSecs`, `replayBytes`, `replaySeconds`). `ControlsBridge.stopBoundSecs` carries the
bound from the ABI (default 17).

| Lifecycle | `state` / `phase` | Where it shows |
| --- | --- | --- |
| Start accepted | `starting` / `starting` | Slot chip; status bar `REC starting` |
| Running | `running` / `running` | Status bar `REC 12.4 MB` (or `REP 24 s` held, `CAM running`) |
| Stop requested | `stopping` / `stopping` | Status bar `REC stopping…`, tooltip names the bound (17 s) |
| Clean stop | `stopped` / `stopped` | Toast `RECORD stopped · 12.4 MB · drift +0.0 ms` |
| Stopped with error | `stopped` / `failed` | Toast `RECORD stopped with error · 12.4 MB · …`; a disk/permission error is labelled **not retried** |
| Cancelled start | `stopped` / `cancelled` | Toast `RECORD cancelled · nothing written` |
| Failed start | `failed` / `failed` | Existing failure toast and card |

The `stateLabel` vocabulary gains `CANCELLED`, and a terminal failed phase shows `FAILED` even
though the FFI slot state is `stopped`.

The completion toast is raised from `ControlsBridge::outputStopped(id, summary, ok)` when the poll
sees `stop_seq` advance. It is event-driven from the existing 4 Hz outputs poll: no timer is added,
and the poll is the one that already runs only while an engine is ready. The engine event toast for
"Recording saved"/"Stream ended"/a stop-finalise "Recording failed" is suppressed in `Main.qml` so
the richer completion line does not stack a second toast; other info/error events are unchanged.

## 3. Accessibility

- The status-bar output line is a non-focusable `Text` (`Accessible.StaticText`) with its own name
  and a tooltip/description carrying the per-output detail and the 17 s bound.
- **0 new Tab stops**: the focus chain stays at the expected **140 stops** (the probe at
  `VerifyHarness.qml` case 331). This was not re-measured here (no `ferrous_qt` run by
  instruction); verify the count when the shell next runs case 331.
- The stop toast reuses `ToastHost`'s existing `AlertMessage` + dismiss button; no new stop.
- A disk failure is announced as a warning toast with the error and "not retried" in its text.

## 4. Still for the Session panel lane

`ui-qt/SessionPanel.qml` does not exist; the Session dock is `ControlsPanel.qml`, outside this
lane. The bridge already carries every field it needs (`phase`, `bytesOutput`, `lastStopText`,
`lastStop`, the replay facts and `stopBoundSecs`); the panel can add a bytes/phase row next to the
existing per-output summary.
