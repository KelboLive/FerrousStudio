# ENC-PROBE — encode acceptance on real hardware

`tools/encode-probe.ps1` is the hardware proof `docs/wip/perf/AUDIT-ENCODE-OUTPUT.md` owes: it runs
**one short zero-copy NVENC recording through the real Qt shell**, then compares the file, the
muxer's own stop report and the encoder's own teardown counters, and runs **one 4K row through
`render_bench`** (never a reimplementation of it). It is a probe, not a soak: 20 s of video by
default, ~2 minutes wall clock, one PASS/FAIL, no product change.

```powershell
pwsh -NoProfile -File tools/encode-probe.ps1 -DryRun      # plan + tool validation, launches nothing
pwsh -NoProfile -File tools/encode-probe.ps1 -SelfTest    # write a synthetic report (no app/GPU/ffprobe)
pwsh -NoProfile -File tools/encode-probe.ps1 -Keep        # the real run, ~2 min
pwsh -NoProfile -File tools/encode-probe.ps1 -Seconds 30 -Encoder h264_nvenc -Skip4k
```

The later sections of this document are the contract: what each gate asserts, where its threshold
comes from, and — importantly — **what the probe has already told us about E1 before its first run**
(§3), which is a correction to the audit rather than a restatement of it.

---

## 1. What it does

1. Refuses to start while another `ferrous_qt` or `ferrous` is live (the app holds a
   single-instance lock), exit 3.
2. Writes a throwaway profile under `OutDir` — the operator's `%APPDATA%\Ferrous Studio` is never
   read or written — seeding:
   * `video.zero_copy_encoding = true` and `record.encoder = <Encoder>` so the recording reaches the
     **in-process** NVENC path;
   * a recording folder inside `OutDir`, 1080p60, `Quality(20)`, GOP 2 s, 2 B-frames (the record
     profile: look-ahead 8 + 3 B-frames → 12 in-flight pictures);
   * one scene with a moving test pattern and a label, so the encoder produces a real stream;
   * the global hotkey `Ctrl+Alt+Shift+F12 → toggle_recording` (the same chord `tools/soak-app.ps1`
     sends) and **no** remote server, so a port clash with a concurrent soak cannot silently stop the
     record from starting.
3. Launches the shell, foregrounds it, waits for the engine (`engine starting:`/`ENGINE_STARTED` in
   the engine log), then **records the log offset** — everything parsed afterwards is this run's.
4. Sends the hotkey to start, and asserts the engine's own statement that the output is in process:
   `encoding on the GPU inside Ferrous Studio (zero copy)`. If that never appears, the probe fails at
   setup (exit 1) and prints the reason the engine gave (`GPU encoder not used (...)`). Every other
   gate is meaningless on the FFmpeg path.
5. Waits `-Seconds`, sends the hotkey again, and waits for **both**:
   * the muxer's stop report (`output stop: file … status=… outcome=… bytes=… frames=… skipped=…
     elapsed=… drift=… audio_drops=… packets_dropped=…`), which is what finalises the file. The probe's
     parser still expects the pre-2026-12-08 order — see the note under the sample in §4;
   * the encoder's teardown line (`GPU encoder session … stopped (N frames, …)`) while the app is
     still alive (`-SettleAfterStopSec`, default 5 s). That line is the encoder-side half of E3.
6. Closes the app with `WM_CLOSE` (30 s, then a forced stop, which is a FAIL), and sweeps
   `ffmpeg.exe`: any process that did not exist before the run and whose command line names this
   run's recording folder is killed and reported. A new muxer that survives is a FAIL.
7. Probes the file (`ffprobe`), runs the 4K row (`render_bench -- <n> gpu encode4k --json …`), and
   writes the table, the Markdown summary and `encode.json`.

If the build predates the `output stop:` line (it is newer than some releases), the probe degrades
instead of failing: the file is still probed, the report-only gates become `UNMEASURED` with the
reason, and E3 compares the encoder's count with the file directly.

Nothing is invented: every command the probe runs is recorded and echoed in the report, so the
evidence can be reproduced by hand (§8).

---

## 2. The gates

| gate | asserts | threshold | where it comes from |
|---|---|---|---|
| `zero-copy encoder` | the output reached in-process NVENC | the engine log's own line | `AUDIT-ENCODE-OUTPUT` §0 (the whole path is zero-copy) |
| `E1 first video pts` | first video **packet** pts is 0 | exact, 1e-6 s | §E1 (the ES muxer's presentation time) |
| `E1 first audio pts` | first audio packet pts is within one AAC frame of 0 | ±1 AAC frame = 1024/48 000 s = 21.33 ms | AAC priming; measured −0.021 s on every container the engine writes |
| `E1 A/V start offset` | video and audio start together | ±1 AAC frame | the container-level truth: two inputs re-based to 0 |
| `E3 encoder - muxer frames` | every picture the encoder produced reached the muxer | **0 frames** | §E3: `pool − 1` = 12 were lost before the fix |
| `E3 muxer - file packets` | the file holds every packet the muxer wrote | **0 packets** | the report and the file must agree |
| `E3b video duration` | the video timeline covers the recorded window (hotkey to hotkey, not the requested seconds) | ±5 % of that window | `soak-app.ps1`'s `MaxRecordDurationDeviationPct`, applied to the **video** timeline (the S2 finding: a container duration is whichever stream is longest) |
| `E3b stop-report drift` | the engine's own video-minus-audio figure | \|drift\| ≤ 150 ms | `soak-app.ps1`'s `MaxRecordDriftMs` (one 60 fps frame plus a couple of AAC frames) |
| `drops audio_drops` | no audio chunk the mixer dropped for this output | 0 | §5: a dropped chunk is audible |
| `drops packets_dropped` | no encoded packet dropped by a full queue | 0 — read from the stop line's `packets_dropped` (E4, 2026-12-08). `UNMEASURED` (with the reason printed) only when the line or the field is absent, e.g. a pre-E4 build | §E4 |
| `4K compose` | the compose size of the 4K row | 3840×2160 (**pre-E2**) *or* 1920×1080 (**post-E2**) | §E2: an in-process encoder pins the canvas to base today |
| `4K sessions` | one NVENC session for one output | 1 | §1 (P0-1/B1) |
| `4K slot copies/frame` | one canvas→slot copy per group per frame | 1.000 ± 0.05 | §2.1 (`feed_encoders`) |
| `4K vram encoder` | the three canvas slots | 94.95 MiB at 4K **or** 23.73 MiB at 1080p, ±10 % | §E2 (3 × width × height × 4) |

`4K vram nv12` is recorded but not gated: it is the live profile's 4-picture pool, and the audit
does not claim a number for it.

The 4K row is deliberately *not* a new implementation: it runs `render_bench`'s `encode4k` scene and
reads the `encode` section of its `--json` (with the `pipe` section as a fallback), echoing the
printed `pipe/frame:` and `encode:` lines so the reader sees exactly what was asserted.

---

## 3. What the probe already settled about E1 (a correction, 2026-12-08)

The audit originally called E1 a High-severity, user-visible bug: *"every zero-copy recording has its
video 0.5 s late"*. The code fact is right — `EsMux::ts` wrote `pts = 45 000 + n·90 000/fps`, i.e. the
elementary stream's presentation time started at 0.5 s — but the **conclusion about the file was
wrong**, and this was settled with hardware before the probe's first full run:

* Four real zero-copy recordings (the 00:39Z session of `D:\soak\b2-12m-nvenc`, made **before** the
  fix; the engine log for that session says `encoding on the GPU inside Ferrous Studio (zero copy)`
  with 12 NV12 inputs) all probe as:

  ```
  19-39-22            video 0.000000 | audio -0.021000
  19-40-22            video 0.000000 | audio -0.021000
  19-39-22-vertical   video 0.000000 | audio -0.021000
  19-40-22-vertical   video 0.000000 | audio -0.021000
  ```

* The reason is in the muxer, not in us: the shipped bundled FFmpeg subtracts **each input's own
  `start_time`** when `-copyts` is off. Our video input is an MPEG-TS whose first PTS is 0.5 s, so its
  `start_time` is 0.5 s and FFmpeg re-bases it to 0. Measured A/B with `ui-qt\build\ffmpeg.exe` and
  the engine's exact arguments (minus `-thread_queue_size`, which this FFmpeg build rejects on
  inputs — the same reason the engine probes for it):

  | input shape | first video pts in the output |
  |---|---|
  | a TS whose own `start_time` is 1.9 s (what our ES looks like) | **0.000000** |
  | the same TS with `-itsoffset 0.5` on the input | **0.500000** |

  The audit's original reproduction used the second shape. `-itsoffset` shifts packets but **not**
  the demuxer's `start_time`, so it simulated a case the pipeline never produces. That is how the
  wrong severity got attached.

**So what does the fix buy?** The emitted timeline is now honest (a zero-based PTS, a clamped DTS
that keeps B-frames legal), and the file no longer *depends* on FFmpeg re-basing it: any `-copyts`
change, any consumer that reads the ES itself (the TS is also what a future SRT/UDP path could hand
on), or any muxer that preserves per-input start times would have exposed the 0.5 s offset. The
unit tests in `crates/ferrous-output/src/es_mux.rs` are the discriminator (they assert the PES
timestamps: first pts 0, `dts >= 0`, `dts <= pts`, non-decreasing).

**What that means for this probe's E1 gates:** on the shipped FFmpeg, both the pre-fix and the
post-fix build read `video 0.000000` — the gates are the container-level acceptance the audit asks
for (and they catch a muxer/flag change that stops re-basing), **not** a discriminator for the ES
offset. The report prints the raw numbers and says so.

The audio side is a genuine, measured threshold: the first audio packet is at **−0.021 s** in every
container here (AAC encoder priming, 1024 samples = 21.33 ms), so the gate is one AAC frame, not 0.
Matroska reports the *stream* `start_time` as 0.000 while the first *packet* is negative; the probe
prints both.

---

## 4. Output

| file | contents |
|---|---|
| `encode.json` | `ferrous.encode-probe` v1: verdict, exit code, exe + sha prefix, run parameters, **thresholds with their derivation**, every gate, the file facts, the engine's report facts, the 4K row, notes, the exact commands run, and `notTested` |
| `encode.md` | the same as one PASS/FAIL table, the file facts, the engine's numbers, the 4K row's printed lines, the hand re-run commands, notes |
| `seed-settings.json`, `seed-collection.json` | what the run was seeded with (so a bad seed is reproducible) |
| `recordings\`, `engine\`, `bench\` | the recording, the engine log, the bench output — kept on FAIL or with `-Keep`; on PASS they are deleted after the report is written (the numbers live in `encode.json`) |

Example of the table a healthy run prints (numbers from the hardware measurements above):

```
PASS        zero-copy encoder        h264_nvenc … 1920x1080 -> 1920x1080 at 60 fps
PASS        E1 first video pts       0.000000 s     |pts| <= 0.000001 s   the picture starts at 0
PASS        E1 first audio pts       -0.021000 s    |pts| <= 0.021333 s   apart from the AAC priming
PASS        E1 A/V start offset      0.021000 s     |offset| <= 0.021333 s
PASS        E3 encoder - muxer frames 0 (encoder 1207, muxed 1207)
PASS        E3 muxer - file packets  0 (muxed 1207, file 1207)
PASS        E3b video duration       20.02 s vs 20.1 s window (0.4 %)
PASS        E3b stop-report drift    3.4 ms         |drift| <= 150 ms
PASS        drops audio_drops        0 chunk(s)
UNMEASURED  drops packets_dropped    the stop report has no packets_dropped field yet (E4 not landed)  [that run: pre-E4, 2026-12-07]
PASS        4K compose               3840x2160      3840x2160 (pre-E2) or 1920x1080 (post-E2)
PASS        4K sessions              1              1
PASS        4K slot copies/frame     1.000          1.000 (+-0.05)
PASS        4K vram encoder          94.9 MiB       94.95 MiB +-10 %
```

**The stop line moved on 2026-12-08, and the probe parses both shapes.** E4/E7 landed: the engine's
line is now `output stop: … status=… outcome=… ended=… bytes=… frames=… skipped=… elapsed=… drift=…
audio_drops=… packets_dropped=…` (`ferrous-output/src/lib.rs:987-1026`, the `stop_log_line` format),
and `StopReport` carries `packets_dropped` and `gap_note`. The probe's regex now accepts
`outcome`/`ended` between `status` and `bytes`, and treats `skipped`, `audio_drops` and
`packets_dropped` as optional, so a pre-E4 line (e.g. the 2026-12-07 app soaks) still parses.

Proof, run without the app: `-SelfTest` asserts the parser against three lines — a post-E4 line and a
pre-E4 line copied verbatim from real engine logs, plus a shortened line with the optional fields
absent — and fails if any field mismatches or a missing counter comes back as 0 instead of `$null`
(`RESULT=PASS (self-test)`). A genuinely absent field is reported as `UNMEASURED` with the reason
("the stop line carries no packets_dropped field (a pre-E4 build; the file is probed directly)"), never
as a silent zero. The sample above is left as the pre-E4 output it was.

---

## 5. Exit codes

| code | meaning |
|---|---|
| 0 | PASS (every gate passed; `UNMEASURED` does not fail) |
| 1 | setup/launch (missing exe/ffprobe, seed rejected, no window, app died at startup, **not** zero-copy) |
| 2 | lifecycle (the app survived the close, needed a kill, or left a muxer behind) |
| 3 | refused (another `ferrous_qt`/`ferrous` is live, or `-DryRun` found one) |
| 4 | E1 (packet timestamps) |
| 5 | E3 (tail, or the timeline gates) |
| 6 | dropped work |
| 7 | the 4K row |
| 8 | internal (the report could not be written) |

The first failing gate sets the exit code; later failures are listed in `RESULT=FAIL (gate; gate)`.

---

## 6. Proving the tool itself

Three checks need no GPU, no app and no ffprobe:

```powershell
pwsh -NoProfile -Command "Get-Command -Syntax .\tools\encode-probe.ps1"   # every parameter
pwsh -NoProfile -File tools/encode-probe.ps1 -DryRun                       # plan + tools + lock check
pwsh -NoProfile -File tools/encode-probe.ps1 -SelfTest -OutDir $env:TEMP\enc-selftest
```

`-SelfTest` fills the report with synthetic facts, runs the real writer, asserts the three table
sections and the JSON fields exist, and asserts the stop-line parser against three real/short lines
(post-E4, pre-E4, optional fields absent) — it fails on a field mismatch or on a missing counter read as
0 instead of `$null` (`RESULT=PASS (self-test)`). It is the only way to exercise the report path
without a two-minute run, and it caught a Markdown table bug (`|pts| <= …` splitting the gate table)
before this shipped.

The parsers were checked against real artefacts: a real `output stop:` line from a hardware run, a
real `GPU encoder session … stopped (N frames, …)` line, real `ffprobe -count_packets` JSON from a
zero-copy recording, and a synthetic `encode4k` JSON. On 2026-12-08 the stop-line parser was also
checked against a **post-E4** line that a real recording wrote
(`status=stopped outcome=stopped ended=exited … packets_dropped=0`, in
`%TEMP%\ferrous-ffi-logs-*\ferrous-studio.log`) and against a **pre-E4** line from the 2026-12-07 app
soaks, both parsed field for field; `-SelfTest` now pins those two shapes. A missing `-Exe` writes the
report and exits 1, which was also exercised.

---

## 7. Safety and limits

* **One instance.** The app holds a single-instance lock; the probe refuses (exit 3) rather than
  racing it, in `-DryRun` too.
* **It owns the app's lifetime.** `WM_CLOSE` first, force only after 30 s (and that is a FAIL). A
  surviving `ferrous_qt` is a FAIL.
* **No orphan muxers.** `ffmpeg.exe` is snapshotted before launch; any new process naming this run's
  folder is killed in the main flow *and* again in `finally`, and reported.
* **No `%APPDATA%`.** The profile, config and log dirs all live under `OutDir`.
* **It does not** measure a real RTMP/CDN ingest, a second machine, a different GPU, or long-run
  drift (that is `tools/soak-app.ps1`'s job). `encode.json` lists these under `notTested`.

---

## 8. Re-running the evidence by hand

Everything the probe ran is in `encode.json` → `commands`. The core three:

```powershell
# E1: the first packet of each stream (the raw timestamps, not the container's start_time)
ffprobe -v error -select_streams v:0 -show_entries packet=pts_time -of csv=p=0 `
  -read_intervals "%+#1" "C:\...\probe-*.mkv"
ffprobe -v error -select_streams a:0 -show_entries packet=pts_time -of csv=p=0 `
  -read_intervals "%+#1" "C:\...\probe-*.mkv"

# E3: the file's own packet count, to compare with the report's `frames=` and the encoder's line
ffprobe -v error -count_packets -select_streams v:0 `
  -show_entries stream=nb_read_packets -of csv=p=0 "C:\...\probe-*.mkv"

# the engine's two lines for this run
Select-String -Path "C:\...\engine\ferrous-studio.log" -Pattern 'output stop: file|GPU encoder session .* stopped'
```

The 4K row, verbatim (`-Keep` keeps the JSON):

```powershell
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu encode4k --json D:\perf\encode4k.json
```

---

## 9. First-run checklist

1. Close any running Ferrous Studio (`-DryRun` tells you if one is; it exits 3).
2. The GPU must be free to open an NVENC session — no other recording/stream on this box.
3. `pwsh -NoProfile -File tools/encode-probe.ps1 -DryRun` → `RESULT=DRYRUN`.
4. `pwsh -NoProfile -File tools/encode-probe.ps1 -Keep` → ~2 minutes, then the table and
   `RESULT=PASS`.
5. Report back: `encode.json`, and the four numbers the audit is waiting on — `first video pts`,
   `first audio pts`, `E3 encoder - muxer frames`, and the 4K row's `compose`/`vram encoder`.

A run that fails at `zero-copy encoder` is a build/settings problem, not a probe problem: read the
engine's `GPU encoder not used (...)` line, which the probe prints.
