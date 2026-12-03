# ferrous-autotune-ffi

A C ABI over [`ferrous_bench::autotune`](../ferrous-bench/src/autotune.rs) for the Qt shell
(`ui-qt/`): the **"find the best encoder settings for this PC"** step of the Setup wizard. It runs
a worker thread, reports progress as events and hands back the finished
`ferrous.autotune/1` JSON. The routine only *recommends*; it never changes a live stream or
recording. The checked-in header is [`include/ferrous_autotune.h`](include/ferrous_autotune.h), so
the shell needs no Rust toolchain to compile against it.

| | |
|---|---|
| Library | `ferrous_autotune_ffi.dll` (+ import lib `ferrous_autotune_ffi.dll.lib`); also `staticlib` and `rlib` |
| Header | `include/ferrous_autotune.h` (C11 and C++17 clean, `extern "C"` guarded) |
| ABI version | `ferrous_autotune_abi_version() == 0x00010000` (`major << 16 \| minor`) |
| Run time | tens of seconds (default budget 75 s); one encode or measurement at a time |

## API at a glance

| Area | Functions |
|---|---|
| Meta | `ferrous_autotune_abi_version`, `ferrous_autotune_version_string` (static, do not free), `ferrous_autotune_last_error` (Rust-owned), `ferrous_autotune_string_free` |
| Config | `ferrous_autotune_default_config_json` |
| Lifecycle | `ferrous_autotune_start`, `ferrous_autotune_cancel`, `ferrous_autotune_free`, `ferrous_autotune_state` |
| Progress | `ferrous_autotune_poll_event` |
| Result | `ferrous_autotune_result_json` |

Return codes: `FERROUS_AUTOTUNE_OK = 0`, `_E_INVALID = -1` (null, bad UTF-8, bad argument),
`_E_STATE = -2` (result not available), `_E_PANIC = -3` (a Rust panic was caught). `start`
returns a null handle on failure and puts the reason in `ferrous_autotune_last_error`.

## Threading

- Every function may be called from any thread.
- **One worker thread per run**, named `ferrous-autotune`. `start` validates the config on the
  caller's thread and returns immediately.
- The **notify callback runs on the worker thread**, after the event is queued and with no lock
  held. It must be *post-only*: for Qt, queue a signal or `QCoreApplication::postEvent` and
  return. It must not block, must not do GUI work, and **must not call `ferrous_autotune_free`**.
  The callback is optional; polling on a timer works without it.
- `ferrous_autotune_free` cancels, then waits up to about **3 seconds** for the worker. After it
  returns the callback is never called again. If an encode is still running past the timeout the
  worker is detached: it finishes by itself, deletes its temporary files and stays silent.
- Only **one enabled run at a time per process** (its temp directory is named after the process
  id). A second `start` fails with "an auto-tune is already running in this process". Disabled
  runs are exempt.
- Cancellation is checked **between steps**. The encode or measurement in flight finishes first,
  so a cancel can take up to `per_trial_timeout_secs` (25 s default) to show up as CANCELLED.

## Events

`ferrous_autotune_poll_event(handle, out, max)` copies up to `max` events into your array and
returns how many it wrote (never blocks, `0` = nothing waiting, negative = error).

```c
typedef struct FerrousAutotuneEvent {
    uint32_t struct_size;  /* sizeof, written by the library; checked on input   */
    uint32_t kind;         /* FERROUS_AUTOTUNE_EV_*                              */
    uint32_t done;         /* ENCODING / MEASURING: 0-based candidate in flight  */
    uint32_t total;        /* ENCODING / MEASURING: number of candidates         */
    uint32_t dropped;      /* progress events lost since your previous event     */
    uint32_t reserved;     /* 0                                                  */
    char    *text;         /* Rust-owned, free with ferrous_autotune_string_free */
} FerrousAutotuneEvent;
```

| `kind` | Value | `done` / `total` | `text` |
|---|---|---|---|
| `EV_PROBING` | 1 | 0 / 0 | null (locating FFmpeg, testing which encoders work) |
| `EV_PREPARING` | 2 | 0 / 0 | null (building the lossless reference clip) |
| `EV_ENCODING` | 3 | candidate index / count | candidate label, e.g. `NVENC H.264 p5` |
| `EV_MEASURING` | 4 | candidate index / count | null (SSIM / VMAF for that candidate) |
| `EV_VERIFYING` | 5 | 0 / 0 | null (real-time feed of the finalists) |
| `EV_DONE` | 6 | 0 / 0 | the result JSON (`ferrous.autotune/1`) |
| `EV_FAILED` | 7 | 0 / 0 | the error message |
| `EV_CANCELLED` | 8 | 0 / 0 | null |

Rules:

- **Order** is the order the run produced them. A run emits PROBING first, then PREPARING, then
  ENCODING for each candidate, then MEASURING / VERIFYING, then exactly **one** terminal event
  (DONE, FAILED or CANCELLED) and nothing after it. A disabled config emits only DONE.
- **Bounded queue of 64.** When it is full the *oldest progress event* is dropped and counted;
  the count arrives in `dropped` on the first event of your next poll. The terminal event is
  **never** dropped. The wizard only needs the newest progress, so a UI that polls at 30 Hz will
  not see drops in practice.
- Set `struct_size = sizeof(FerrousAutotuneEvent)` (or zero the array) before polling. A non-zero
  value smaller than the library's struct is rejected with `E_INVALID`, so a shell built against
  an older header cannot be overrun by a newer library. Free every non-null `text`.

## Config JSON

`start` takes a JSON object that mirrors `ferrous_bench::autotune::AutotuneConfig`. Every field
is optional (`{}` is the default config); unknown top-level fields are rejected so a typo cannot
silently use the default. `ferrous_autotune_default_config_json` returns the full default object.

| Field | Default | Meaning |
|---|---|---|
| `enabled` | `true` | `false`: finish at once with the "disabled" result, FFmpeg untouched. Also forced off by the env var `FERROUS_AUTOTUNE=0\|false\|off` |
| `ffmpeg` | `"ffmpeg"` | FFmpeg binary (path or name on `PATH`) |
| `width`, `height` | `1920`, `1080` | clip size, even, at least 320x180 |
| `fps` | `60` | the frame rate the live output runs at (1 to 240) |
| `clip_secs` | `2.0` | length of the test clip (0.5 to 60) |
| `time_budget_secs` | `75.0` | ceiling for the whole run (at least 10) |
| `per_trial_timeout_secs` | `25.0` | ceiling for one candidate encode |
| `headroom` | `1.2` | required multiple of real time (at least 1.0) |
| `quality_target_vmaf` | `93.0` | target when VMAF is available |
| `quality_target_ssim_db` | `23.0` | target when only SSIM is available |
| `quality_tolerance` | `1.0` | a faster candidate this close to the best quality wins |
| `presets_per_encoder` | `3` | 1 to 4 |
| `max_candidates` | `16` | at least 1 |
| `all_hardware_paths` | `false` | test every hardware path, not just the best per codec |
| `measure_vmaf` | `true` | use VMAF when this FFmpeg has `libvmaf` |
| `base` | recording default, `quality: 20` | `EncoderSettings` (see `ferrous-core`); encoder and preset are overwritten per candidate |
| `source` | `"Synthetic"` | `"Synthetic"` or `{"Clip": "C:\\path\\gameplay.mkv"}` |
| `verify_realtime` | `true` | re-feed the finalists at real time to count drops |
| `verify_secs` | `1.0` | length of that feed |

Values are validated by `AutotuneConfig::validate` before the thread starts (a disabled config is
not validated, because it never runs). A bad value fails `start` with the library's message,
for example `clip must be at least 320×180`.

## Result JSON

`ferrous_autotune_result_json` (and the DONE event) carry the library's `AutotuneResult`
serialised **as is**, with schema `"ferrous.autotune/1"`. Nothing is added or renamed here.

```text
schema, generated_unix_secs, enabled,
host { os, arch, cpu_threads, ffmpeg_version },
config { ...the config that ran... },
quality_metric, quality_target,
candidates [ { label, encoder, codec, vendor, preset, settings, width, height, target_fps,
               status ("ok"|"failed"), reason, achieved_fps, speed_x, realtime,
               first_packet_ms, encoded_frames, expected_frames, estimated_dropped_fps,
               dropped_frames_realtime, realtime_note, vmaf, ssim, measured_bitrate_kbps,
               quality_metric, quality_target, quality_value, meets_quality, quality_note } ],
skipped [ { encoder, reason } ],
chosen { label, encoder, codec, vendor, preset, rate_control, quality_setting, quality_metric,
         quality_value, quality_target, achieved_fps, speed_x, headroom, first_packet_ms,
         dropped_frames_realtime, measured_bitrate_kbps, settings, rationale [..] }  | null,
notes [..], runtime_secs
```

`chosen.settings` is the exact `EncoderSettings` the shell can apply **after asking the user**.
`chosen` is `null` when nothing met the target (read `notes`). `result_json` is non-destructive
and may be called repeatedly after DONE. Before DONE, and after FAILED or CANCELLED, it returns
`FERROUS_AUTOTUNE_E_STATE` with a message saying which.

## Ownership and errors

- The handle comes from `start` and is released **once** by `ferrous_autotune_free` (null is
  accepted; safe if the run already finished).
- Every `char*` the library returns, including every event `text`, is Rust-allocated: release it
  with `ferrous_autotune_string_free`, never `free()`. Strings you pass in are borrowed for the
  call.
- Messages come from `ferrous_autotune_last_error` (thread-local, cleared by the next fallible
  call).
- No panic crosses the boundary: entry points return `E_PANIC`; a panic on the worker becomes a
  FAILED event. The library handles no RTMP keys or other secrets: config and result contain only
  encoder settings and measurements.

## Qt recipe (worker + 30 Hz poll + queued notify)

```cpp
#include "ferrous_autotune.h"
#include <QObject>
#include <QTimer>
#include <QPointer>
#include <QJsonDocument>

class AutotuneRunner : public QObject {
    Q_OBJECT
public:
    explicit AutotuneRunner(QObject *parent = nullptr) : QObject(parent) {
        m_poll.setInterval(33);                              // ~30 Hz
        connect(&m_poll, &QTimer::timeout, this, &AutotuneRunner::drain);
    }
    ~AutotuneRunner() override { ferrous_autotune_free(m_h); }   // cancel + join (<= ~3 s)

    bool start(const QByteArray &configJson = "{}") {
        m_h = ferrous_autotune_start(configJson.constData(), &AutotuneRunner::onNotify, this);
        if (!m_h) { emit failed(takeError()); return false; }
        m_poll.start();      // the timer is a safety net; notify makes it prompt
        return true;
    }
    void cancel() { ferrous_autotune_cancel(m_h); }          // CANCELLED event follows

signals:
    void progress(int phase, int done, int total, const QString &label);
    void finished(const QByteArray &resultJson);
    void failed(const QString &message);
    void cancelled();

private:
    // WORKER THREAD. Post only: no GUI work, no lock waits, no ferrous_autotune_free().
    static void onNotify(void *user) {
        auto *self = static_cast<AutotuneRunner *>(user);
        QMetaObject::invokeMethod(self, &AutotuneRunner::drain, Qt::QueuedConnection);
    }

    void drain() {                                           // GUI thread
        FerrousAutotuneEvent ev[16] = {};                    // zeroed: struct_size 0 is accepted
        int n;
        while (m_h && (n = ferrous_autotune_poll_event(m_h, ev, 16)) > 0) {
            for (int i = 0; i < n; ++i) {
                const QString text = ev[i].text ? QString::fromUtf8(ev[i].text) : QString();
                switch (ev[i].kind) {
                case FERROUS_AUTOTUNE_EV_DONE:
                    m_poll.stop(); emit finished(text.toUtf8()); break;
                case FERROUS_AUTOTUNE_EV_FAILED:
                    m_poll.stop(); emit failed(text); break;
                case FERROUS_AUTOTUNE_EV_CANCELLED:
                    m_poll.stop(); emit cancelled(); break;
                default:
                    emit progress(int(ev[i].kind), int(ev[i].done), int(ev[i].total), text);
                }
                ferrous_autotune_string_free(ev[i].text);
            }
            memset(ev, 0, sizeof ev);
        }
    }

    static QString takeError() {
        char *e = ferrous_autotune_last_error();
        const QString s = e ? QString::fromUtf8(e) : QString();
        ferrous_autotune_string_free(e);
        return s;
    }

    FerrousAutotune *m_h = nullptr;
    QTimer m_poll;
};
```

Wizard flow: show a progress bar from `done / total` while `ENCODING` and a label from `text`;
disable "Next" until `finished`; on `finished` parse `chosen` and show `rationale` plus a
"Use these settings" button that applies `chosen.settings` (the shell's decision, never the
library's); offer "Skip" = `cancel()`. Check `ferrous_autotune_abi_version() >> 16 == 1` at
start-up and refuse a mismatch.

## Staging in `tools/package-qt.ps1`

`package-qt.ps1` stages `ferrous_ffi.dll` and `ferrous_tiktok_ffi.dll`; this DLL needs the same
three additions, mirroring the TikTok lines (this crate's change does not touch the script):

```powershell
# 1) next to the ferrous_tiktok_ffi.dll existence check (about line 736):
$autotuneFfiDll = Join-Path $RepoRoot 'target\release\ferrous_autotune_ffi.dll'
Assert-PathExists $autotuneFfiDll 'ferrous_autotune_ffi.dll (run cargo build --release -p ferrous-autotune-ffi)'

# 2) next to the Copy-Item for ferrous_tiktok_ffi.dll (about line 805):
Copy-Item -LiteralPath $autotuneFfiDll -Destination (Join-Path $Staging 'ferrous_autotune_ffi.dll') -Force

# 3) next to the Assert-StagedFile for ferrous_tiktok_ffi.dll (about line 821):
Assert-StagedFile $Staging 'ferrous_autotune_ffi.dll' 'ferrous_autotune_ffi.dll'
```

Build it with `cargo build --release -p ferrous-autotune-ffi`. The shell's CMake links
`ferrous_autotune_ffi.dll.lib` and includes `crates/ferrous-autotune-ffi/include`. The DLL has no
runtime dependencies beyond the Windows CRT; FFmpeg is found by the library at run time (the
`ffmpeg` config field), as in the CLI.

## Relationship to `ferrous-bench`

The bench's `autotune::run` had no way to report progress or stop. This crate uses a small
**additive** API added to `ferrous-bench` for it: `Progress`, `Observer` (`progress`, `cancelled`),
`Cancelled`, `run_observed`, and `AutotuneConfig::validate` made `pub`. `run` is unchanged: it now
calls `run_observed` with a no-op observer. The result schema is untouched.

## Regenerating the header

```powershell
cargo install cbindgen --version 0.29.4 --locked      # once
cd crates\ferrous-autotune-ffi
cbindgen --config cbindgen.toml --crate ferrous-autotune-ffi --output include\ferrous_autotune.h
```

cbindgen prints three `WARN: Skip ...` lines (private statics and constants); they are expected.
Commit the regenerated header. `tests/header.rs` fails if it no longer compiles.

## Tests

```powershell
cargo test  -p ferrous-autotune-ffi                    # unit + ABI tests, no FFmpeg or GPU needed
cargo test  -p ferrous-bench autotune                  # includes the new observer / cancel tests
cargo clippy -p ferrous-autotune-ffi -p ferrous-bench --all-targets --no-deps -- -D warnings
cargo fmt   -p ferrous-autotune-ffi -p ferrous-bench -- --check
crates\ferrous-autotune-ffi\tests\header\check.bat     # MSVC: header as C11 and C++17, link, run
```

- `src/session.rs` (unit): event order, queue overflow and the `dropped` count, the terminal
  event surviving a flood, cancel before / during / after the run, worker panic to FAILED, notify
  and close, join timeout.
- `src/lib.rs` (unit): the state rules of `result_json`, events across the C structs, overflow
  through the ABI, cancel semantics, `free` joining and detaching, the one-run slot, struct sizes.
- `tests/abi.rs`: version, constants and layout, default config, the **disabled config returning
  a fast DONE with the disabled JSON**, notify, bad config and null / error paths, many handles.
  Everything runs the disabled path or is rejected up front, so no FFmpeg, encoder or GPU is used.
- `tests/header.rs` (unix only) and `tests/header/check.bat` (MSVC): compile
  `include/ferrous_autotune.h` as C and C++ with warnings as errors, link and run `smoke.c` /
  `smoke.cpp`.
- A **full encode** is the `#[ignore]`d `real_run_on_this_pc`; run it on a machine with FFmpeg:
  `cargo test -p ferrous-autotune-ffi -- --ignored --nocapture`.
