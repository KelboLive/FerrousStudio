# Two-machine Ferrous Link validation (`tools/link-pair.ps1`)

This is the `[2PC]` gate the Link audit keeps asking for: the nine configurations from
`docs/archive/wip/perf/AUDIT-LINK-FULL.md` §11, run on the real sender/receiver pair through the existing
`link_soak` harness, with both sides' JSONL collected and one verdict per configuration.

It does not reimplement the protocol. Each role is a `link_soak` process, exactly the binary
`tools/soak-link.ps1` already drives on one machine; the only new thing is the pair orchestration,
the cross-machine file hand-back and the report.

```
docs/LINK-PAIR.md         this file
tools/link-pair.ps1       the orchestrator
target/release/examples/link_soak.exe   the harness (built on both PCs)
```

A `-Role both` run on one PC is a rehearsal of the orchestration only. It shares one CPU, one clock
and one NIC, so it can never decide a Wi-Fi, L1, L15 or L17 question; the report says so too.

---

## 1. What the pair has to be

- **The same commit on both PCs, and the same binary.** Link protocol v4 refuses a version mismatch,
  and that refusal is correct — but a version match is not a build match. `link-pair` records
  `git rev-parse HEAD`, the change hash (porcelain + tracked diff) and the exe's SHA-256, and
  **refuses to run the matrix when they differ**; the report's `## Build identity` section shows the
  three side by side.
- **`cargo build --release -p ferrous-link --example link_soak` on both.** A debug build measures the
  debug build.
- **Firewall:** allow `link_soak.exe` on the sender, TCP `47900` (video/audio) and TCP `47951` (the
  clock exchange; `-ClockPort`). Discovery is not used: the receiver dials the sender's address on
  the row's port, so a firewall that blocks beacons is fine as long as TCP works.
- **One run per shared folder.** Both roles take the same `-State` folder; the sender writes
  `plan.json` and the per-round `go-*.json` markers, the receiver copies its JSONL and CPU CSV into
  `runs\`, and the sender writes `link-pair.md`/`json` there. The folder is also the lock: a
  heartbeat less than 90 s old from another machine refuses a second pair unless `-Force`.

A UNC path (`\\nas\evidence\...`) works; a folder shared with `net use` mapped to a drive letter is
easier to type. The harness writes its own JSONL locally and the pair copies it, so a slow share
does not enter the timing path.

---

## 2. The two commands

Run one on each PC, in either order. The receiver waits up to 10 minutes for the sender's plan.

```powershell
# both PCs, once
cargo build --release -p ferrous-link --example link_soak
```

```powershell
# --- sender PC (7950X3D / 4070 Ti SUPER in the audit) ---
pwsh -NoProfile -File tools\link-pair.ps1 -Role sender `
  -Peer 192.168.1.42 `                       # the receiver's address
  -State \\nas\evidence\link-pair-2026-12-08 `
  -OutDir D:\link\pair\2026-12-08 `
  -Link 1gbe
```

```powershell
# --- receiver PC (3900X / 2070S in the audit) ---
pwsh -NoProfile -File tools\link-pair.ps1 -Role receiver `
  -Peer 192.168.1.10 `                       # the sender's address
  -State \\nas\evidence\link-pair-2026-12-08 `
  -OutDir D:\link\pair\2026-12-08 `
  -Link 1gbe
```

`-Peer` is the other machine. The receiver also learns the sender's dial address from the plan;
`-Peer` is the fallback and the clock-exchange address.

Run the matrix once per real link:

| run | both sides | rows that run |
|---|---|---|
| wired | `-Link 1gbe` | 1, 2, 3, 6, 7, 8 (4 and 5 are OUT-OF-SCOPE: they declare Wi-Fi) |
| wireless | `-Link wifi` | 4, 5, 6, 7 (1, 2, 3, 8 are OUT-OF-SCOPE) |
| quick | `-Quick` | 1, 2, 3 at 90 s; a sanity check, not the release matrix |

`-Link auto` (the default) skips nothing. Use it only when you accept that the row labels then
describe a configuration you did not isolate.

Useful switches:

```powershell
-Configs 1,2,3        # subset of the nine ids
-Seconds 600          # rows 1-7 (row 7 is at least 360 s)
-LongSeconds 7200     # row 8
-MaxMemorySlopeMbPerMin 1.0   # row 8's gate; the report prints the number it used
-Repeat 3             # median of three; the audit's bounds are single-run, so this is for variance
-AvReport <path>      # row 9: a CHECKLIST report that contains RESULT=PASS
-NoGpuFrames          # row 3 on the memory path instead of --gpu-frames (the L9/L10 A/B)
-SkipClock            # a firewall blocks 47951; the header says unmeasured, timings still stand
-Keep                 # keep the go/done markers, not just the results
-Force                # a previous heartbeat looks alive, or a same-box rehearsal
-DryRun               # print the matrix, both commands per row, the firewall ports, the gates and the artefacts
```

Validate without running anything:

```powershell
pwsh -NoProfile -File tools\link-pair.ps1 -DryRun
Get-Command .\tools\link-pair.ps1 -Syntax
```

---

## 3. The nine configurations and what each decides

`docs/archive/wip/perf/AUDIT-LINK-FULL.md` §11, in its order. Every row runs the normal `link_soak` sender
and receiver; `--width/--height/--fps` are passed, so the scaled row really is 720p.

| # | configuration | harness command shape | decides |
|---|---|---|---|
| 1 | 1 GbE, `jpeg85`, 1080p60, 10 min | `--codec jpeg85 --width 1920 --height 1080 --fps 60` | the honest baseline; L1 kernel buffers; the adaptive ring |
| 2 | 1 GbE, `jpeg85`, 720p60 | `--width 1280 --height 720`; the L3 counters are the sender's, and `link_soak`'s frames are CPU BGRA, so L3 itself is reported OUT-OF-SCOPE here (the engine run is its evidence, §14.16) | L3: the scaled JPEG link takes the GPU YCbCr at the Link size (fixed, §14.16) |
| 3 | 1 GbE, `nvenc:20000`, 1080p60 | `--codec nvenc:20000`, and the receiver runs `--gpu-frames` (default) | L9/L10 and the 2070S hardware-decode capability, including the GPU-resident path |
| 4 | Wi-Fi, `jpeg85`, 1080p60 + a 2 s silent drop at t=60 s | row 1 + `NtSuspendProcess` on the sender; a short `-Seconds` extends the row rather than dropping the fault | L1 post-stall loss, loss recovery, L15 `rtt/2`, the 1.5 s stalled threshold |
| 5 | Wi-Fi, `nvenc:20000` | row 3, compared against row 4 | the product claim "on Wi-Fi use Hardware" |
| 6 | 1 GbE, `jpeg85`, 1080p60, `--pin 1234` | row 1 + `--pin 1234` on both | L2's AEAD cost at the real rate |
| 7 | 1 GbE, `jpeg85`, 1080p60, kill sender at 300 s | row 1 + a hard kill and restart after 2 s | C10's 250 ms reconnect step and the state timeline |
| 8 | 1 GbE, `jpeg85`, 1080p60, 2 h | row 1, 7200 s | L8: memory slope, then a plateau |
| 9 | recorded clip, both PCs, soundboard/lip-sync | **manual** | the only real A/V offset check (`docs/archive/wip/link-soak/CHECKLIST.md`) |

Row 4's stall is induced with `NtSuspendProcess` (the same mechanism `soak-link.ps1 -SuspendSec`
uses): every sender thread stops, the socket stays open, no FIN/RST/PING is sent. That is the Wi-Fi
drop shape the loopback cannot produce. If the call is refused, the stall checks are
**UNMEASURED**, never failed.

Row 7 kills the sender process at 300 s and starts a second one on the same port 2 s later, so the
receiver's fast-retry budget is the thing being measured, not a clean shutdown.

---

## 4. Gates, quoted

The report prints each number with the sentence it is judged against. The sources are
`AUDIT-LINK-FULL` (the acceptance text in each finding), `soak-link.ps1` (the enforced bounds) and
`CHECKLIST.md`.

Common to every row:

| check | pass when | source |
|---|---|---|
| picture hand-off p95 | worst window `handoff_ms_p95 <= 150 ms` | L1 acceptance: "`handoff_ms_p95 <= 150 ms` at 40 Mbps" |
| picture hand-off max | `handoff_ms_max <= 250 ms` | `tools/soak-link.ps1:119` hard bound |
| no stale picture | `stale_frame_polls == 0` | receiver audit T1: the last picture must not outlive the session |
| orderer did not freeze | `orderer_stalls == 0` | L16: 1 s + up to 100 ms tick |
| no decode failures | `decode_errors == 0` | L7: `decode_backlog_drops` is not a decode error |
| ring within its cap | retained `timeline_frames <= timeline_cap`, cap in 4..32 | L8 |
| ring cap covers the formula | `timeline_cap >= ceil(cap_p95 x 1.5 / period) + 2` | 14.12: raise at once, lower one frame per second |
| audio batch not cut | `audio_samples_cut == 0` on a quiet row | L6 |
| drops stay small | `<= 1 %` of received pictures | newest-wins may shed under overload; latency is the real bound |

Row-specific:

| row | check | pass when | source |
|---|---|---|---|
| 2 | scaled link encoded from the GPU YCbCr | `frames_from_gpu_yuv > 0` and `frames_from_bgra == 0`; FAIL if `bgra > 0` while row 1 shows `gpu_yuv > 0`; OUT-OF-SCOPE when no row shows GPU YCbCr (the harness frames are CPU BGRA, `link_soak.rs:349-366`) | L3, §14.16 |
| 2 | sender CPU below row 1 | process CPU seconds/second lower by >= 10 % | L3 cost, §14.16 (~-70 % measured) |
| 3 | hardware decode delivered pictures | `frames_displayed > 0`, `decode_errors == 0` | L9/L10, 2070S |
| 3 | GPU frames on the decoder | `gpu_state != gave-up`, `gpu_direct > 0`, `gpu_slot_copies == 0` (with `-NoGpuFrames`: UNMEASURED, the memory path is the measurement) | L9/L10, §14.17 |
| 4 | silent drop reached `stalled` | first `stalled` <= 2.5 s into the silence | C10: 1.5 s + one 200 ms socket timeout |
| 4 | session survived the stall | 0 disconnect, 0 reconnect in the phase | C10: 3 s session silence |
| 4 | recovery burst sheds <= 2 | `frames_dropped` delta <= 2 | L1 acceptance |
| 4 | stall recovered within 3 s | `stalled -> live` <= 3 s | C10 |
| 5 | hardware delivered, not slower | `frames_displayed > 0`, `decode_errors == 0`, p95 <= row 4 + 20 ms | the "on Wi-Fi use Hardware" claim |
| 5 | hardware is the bandwidth win | effective kbps <= 0.5 x row 4 | `nvenc:20000` + PCM is ~22 Mbps; q85 JPEG at 1080p60 is ~70-120 Mbps |
| 6 | AEAD cost vs the no-PIN baseline | p95 delta <= 20 ms | L2 (the record layer's copies/flush were removed on 2026-12-08; a delta now is the cipher and the tag, not copies) |
| 7 | state leaves live within 2 s | first non-live <= 2 s after the last live line | 14.9 |
| 7 | reconnect well under 3 s | live again < 3 s | `soak-link` reconnect gate |
| 7 | fast retry step | `retry_in_ms <= 300` | 14.9: 250 ms + <= 20 % jitter |
| 8 | working set plateaus | slope <= `-MaxMemorySlopeMbPerMin` (default 1.0 MB/min = 60 MB/h) after 20 s of settling | L8; `soak-link.ps1`'s 3.0 MB/min is its 30 min instrument |
| 9 | A/V offset | `-AvReport` contains `RESULT=PASS` | `CHECKLIST.md` §4: p95 <= 40 ms, no event > 80 ms |
| `-L17` | decode priority A/B: **default (below-normal) vs `=normal`** | the normal round must not beat the default's p99 by >= 1.0 ms, p50 within 2 ms, drops not up | L17 |

`-L17` adds a 120 s round on the receiver with the escape hatch,
`FERROUS_LINK_DECODE_PRIORITY=normal` (the default is below-normal, so leaving it unset is the
other side of the A/B), then compares it with row 1. `link_soak` alone is a
harness-only comparison: to decide L17 as the audit writes it, the app's encoder must be running on
the receiver PC during both rounds. That check stays **UNMEASURED** because the harness cannot start
it.

---

## 5. Reading the result

`link-pair.md` and `link-pair.json` carry one row per configuration and a suite verdict:

- **PASS** — every row in scope passed **and** the two PCs are one build.
- **FAIL** — a quoted check failed, or the pair is two different builds.
- **INCOMPLETE** — a row in scope could not be measured (row 9 without `-AvReport`, a refused
  `NtSuspendProcess`, a receiver without the `gpu_*` fields, a run too short for the memory slope), or
  the build identity was never provable. WARN/UNMEASURED/SKIP never count as PASS, the same rule as
  `tools/evidence.ps1`.
- **OUT-OF-SCOPE** (rows only) — the row declares the other link and this run did not include it. It is
  shown with its reason and excluded from the verdict: not a pass, not a gap in this run.

The suite covers the rows **in scope for the run**, so one link per run: `-Link 1gbe` judges 1, 2, 3,
6, 7, 8 (+ 9 with `-AvReport`); `-Link wifi` judges 4, 5, 6, 7 (+ 9). `RESULT=PASS` requires all of
those, which is why the two runs together are the nine.

Genuine gaps that keep a row INCOMPLETE even on a perfect pair:

1. **Row 9, A/V offset** — nothing in `ReceiverStats`/FFI has a presentation timestamp, so it can only
   come from the recorded clip. Pass `-AvReport <CHECKLIST report>` to attach it.
2. **Row 2's L3 counters in a `link_soak` run** — the harness's frames are CPU BGRA, so no pair run can
   exercise the compositor's YCbCr pass. The check is OUT-OF-SCOPE there and says so; the engine run
   (`render_bench heavy`, §14.16) is the evidence.
3. **True packet loss** — the link is TCP. "Dropped" here is an app backlog, not a lost datagram;
   a router-level loss test needs a shaper and is not this tool.

The report has a `## Build identity` section (HEAD, change hash and exe SHA-256, side by side), a
`## Verdicts` table naming the exact check and status that kept each row off PASS, and a `Rows:`
counts line under the matrix. The console prints the same summary before the exit code.

Each row's verdict line names the finding it decides (C10 250 ms, L1 buffers, L3 zero-copy loss,
adaptive ring, the 1.5 s stall on Wi-Fi, and so on). The per-row tables quote the criterion next to
the measurement.

Exit codes: `0` PASS, `1` FAIL, `2` INCOMPLETE, `3` setup/refusal or no report. Ctrl+C stops the
children and writes the partial `link-pair.md`/`json` with the rows that finished.

---

## 6. Safety and determinism

- **Refusal.** At start it refuses if a `link_soak` is already running on the local PC, or if another
  machine's `running-*.json` in the shared folder is less than 90 s old. `-Force` is for a previous
  run that died, or for a same-box rehearsal (where the two roles legitimately share the PC).
- **One build or no run.** When the receiver's host facts are available (it writes them at start), the
  sender compares `git HEAD`, the change hash (porcelain + the tracked diff) and `link_soak.exe`
  SHA-256. A mismatch marks every row "not run: the pair is not one build" and aborts before the
  matrix; the report's `## Build identity` section names which field differs. If the receiver has not
  started yet, the identity is "not provable", which makes the suite INCOMPLETE rather than PASS.
- **The header records both machines**: CPU, GPU and driver, every physical adapter with its speed,
  the link kind, `git HEAD`, dirty count and the exe SHA-256. A run whose header does not name the
  pair is not evidence.
- **The clock offset is measured, reported and never corrected.** The exchange is two TCP lines
  each way on `-ClockPort` (47951); the report shows the offset and RTT. Every receiver timing is a
  line-to-line difference on the receiver's own clock, so an offset cannot change a hand-off number.
  It matters only for lining the two JSONL files up by wall time, and the report says which offset
  that alignment used.
- **No thresholds are invented.** Each gate prints its source. Where the audit gives a number in a
  finding's acceptance paragraph (150 ms, 2 pictures, 2 s, 3 s, 250 ms, 1 s + 100 ms, 40 ms), that
  is the gate.

---

## 7. Attaching it to the release evidence

`tools/evidence.ps1` has a two-machine Link row that is SKIPPED without a report. Attach the sender's
report (it is copied to the receiver too):

```powershell
pwsh -NoProfile -File tools\evidence.ps1 -TwoMachineLink D:\link\pair\2026-12-08\link-pair.md
```

The row passes only when that file says `RESULT=PASS`. A `-Role both` rehearsal is never `RESULT=PASS`
(the script downgrades a clean rehearsal to INCOMPLETE with a "Rehearsal" note), and a matrix with a
row INCOMPLETE cannot be attached as a release PASS: either way `evidence.ps1` sees no PASS token.

For the **loopback** half, `tools/evidence.ps1` has a one-minute `link` stage that needs no GPU, no
desktop and no second PC (`-Stages gate,link,summary` is the merge subset; `-LinkMinutes` changes its
length). It runs the same soak gates as the `soak` stage's link row and reports `SKIPPED (reason)` —
never PASS — when the example cannot be built or the run cannot start. It proves the sender/receiver
pair on one machine, not the network: the two-machine row above is still the pair's evidence.
