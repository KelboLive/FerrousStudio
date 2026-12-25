# Ferrous Link — the 3900X / 2070S pair run (runbook)

**No Link number in this repository comes from a real network, so every number below is a plan to
produce one, not a result.** The proof is cheap to re-check: the 30-minute app soak seeded
`"links": []` (`D:\soak\b2-30m\seed-settings.json:100`), its collection has no `LinkReceiver` item,
and every engine perf line reads `Ferrous Link 0.00 ms` (`D:\soak\b2-30m\engine\ferrous-studio.log:72`)
— which means no Link output existed, not that a Link ran in no time. The other two app soaks are the
same (`AUDIT-LINK-FULL.md` §0.2), and each soak report says so in its own words: "**No second
machine.** Link over a real network, a second PC's ingest and multi-PC timing are not exercised"
(`D:\soak\b2-30m\soak.md:89`). `D:\link` — the default output folder of the pair script — is empty on
this tree. So the Link's latency, its Wi-Fi behaviour, its memory and its decode cost on the 3900X are
**arithmetic and loopback** until the nine rows in §1 have run and §8 has been filled in.

Status: docs plus the script fixes in §1.4 (2026-12-08). `tools/link-pair.ps1` is written, its
orchestration was rehearsed, and the D1–D8 gates below are fixed and exercised against synthetic
JSONL values — but it has never run on the pair (no artefacts in `D:\link`), so **nothing in this file
is a measurement**. Owner of this file: whoever runs the matrix. The audit it serves is
`AUDIT-LINK-FULL.md` (L1–L17, §11 run sheet, §14 implementation log); the loopback companion is
`tools/soak-link.ps1`.

Topology these commands assume (`RELEASE-CHECKLIST.md:752-771`, `AUDIT-LINK-FULL.md` §0.3):

| role | machine | what it does in the run |
|---|---|---|
| **sender** | 7950X3D + RTX 4070 Ti SUPER | captures/encodes; 14 JPEG workers on the frequency CCD (`ferrous-core/src/cpu.rs:105-107`); writes `plan.json`, drives the matrix |
| **receiver** | Ryzen 9 3900X + RTX 2070 SUPER | decodes and (for L17) encodes at the same time; 8 JPEG decode workers at 24 logical CPUs (`receiver.rs:3208-3210`); writes the JSONL the verdicts come from |

---

## 1. The nine configurations

The nine are what `Get-Matrix` builds (`tools/link-pair.ps1`), not what the audit's run sheet
(§11) implies; the differences that matter are in §1.4. One full pass on one link, `-Repeat 1`:

| # | key | link | codec | size @ fps | seconds | fault injected | decides (the matrix's own text) |
|---|---|---|---|---|---|---|---|
| 1 | `baseline` | `1gbe` | `jpeg85` | 1920x1080 @ 60 | 600 | — | the honest baseline; L1 kernel capacity; the adaptive ring; the 1.5 s stall threshold on the Wi-Fi row |
| 2 | `scaled-720p` | `1gbe` | `jpeg85` | 1280x720 @ 60 | 600 | — | L3: a scaled JPEG link losing the zero-copy YCbCr path (`frames_from_gpu_yuv` / `frames_from_bgra`) |
| 3 | `nvenc` | `1gbe` | `nvenc:20000` | 1920x1080 @ 60 | 600 | — | L9/L10 and the 2070S decode capability; the receiver now runs `--gpu-frames`, so the GPU-resident half is measured |
| 4 | `wifi-jpeg85` | `wifi` | `jpeg85` | 1920x1080 @ 60 | 600 | sender **suspended 2 s at t=60 s** (`NtSuspendProcess`, no FIN/RST) | L1 post-stall loss, loss recovery, L15 rtt/2, the 1.5 s stall threshold |
| 5 | `wifi-nvenc` | `wifi` | `nvenc:20000` | 1920x1080 @ 60 | 600 | — | the product claim "on Wi-Fi use Hardware"; hardware decode on the 2070S |
| 6 | `pin` | `either` | `jpeg85` | 1920x1080 @ 60 | 600 | `--pin 1234` on both sides | L2's AEAD cost at the real rate |
| 7 | `kill` | `either` | `jpeg85` | 1920x1080 @ 60 | `-Seconds`, else 360 = 600 | sender **killed at t=300 s**, restarted 2 s later on the same port | C10's 250 ms reconnect step and the state timeline on a real network |
| 8 | `2h` | `1gbe` | `jpeg85` | 1920x1080 @ 60 | `-LongSeconds` = 7200 | — | L8: memory slope, no plateau |
| 9 | `av` | `either` | recorded clip | — | manual | — | the only real A/V offset check (`docs/archive/wip/link-soak/CHECKLIST.md` §4) |

Row ids 6, 7 and 9 have `link = either` and run in **both** link passes (`Test-LinkMatch`).
`-Quick` keeps rows 1–3 at 90 s on any link and drops row 4's fault.

Run it, per link, from the sender PC; the receiver PC runs the matching role. `-State` must be a
folder both PCs can read and write:

```powershell
# sender PC (7950X3D) - coordinator; writes plan.json, then one go-marker per row
pwsh -NoProfile -File tools/link-pair.ps1 -Role sender -Peer 192.168.1.42 `
  -State \\nas\evidence\link-pair-2026-12-08 -Link 1gbe -Keep
# receiver PC (3900X) - adopts the sender's run id from plan.json
pwsh -NoProfile -File tools/link-pair.ps1 -Role receiver -Peer 192.168.1.10 `
  -State \\nas\evidence\link-pair-2026-12-08 -Link 1gbe
```

Either order is accepted (the receiver waits up to 600 s for `plan.json`). `-Link 1gbe` and `-Link wifi` are two separate runs; the 1 GbE pass is
≈ 2 h 51 min of rows plus overhead, the Wi-Fi pass ≈ 41 min, so budget **≈ 4 h for both** at
`-Repeat 1`, and twice that at `-Repeat 2`.

### 1.1 What each row must look like to pass

Gates are the script's, quoted with the number; "expect" is the loopback-informed value from
`RESULTS-PERF-BATCH.md:41-47`, treated as an expectation only. §1.4 records what changed in the script
and why; row 2's and row 3's gates below are the fixed ones.

| # | question | pass (script gate) | expect on the pair | **stop and fix if** |
|---|---|---|---|---|
| 1 | what does 1 GbE cost per picture? | p95 ≤ 150 ms **and** max ≤ 250 ms; 0 stale polls; 0 orderer stalls; 0 decode errors; drops ≤ 1 % | p50 29–50, p95 ≤ 70 ms; ~70–120 Mbps wire; audio cut 0 | p95 > 150 ms, max > 250 ms, or drops > 10 %: the baseline is broken and every later delta is meaningless |
| 2 | is a scaled link still zero-copy? | `frames_from_gpu_yuv > 0` **and** `frames_from_bgra == 0`; sender CPU ≤ −10 % vs row 1. When the sender reports no GPU YCbCr on *any* row (row 1 is the probe), this check is OUT-OF-SCOPE, because `link_soak`'s frames are CPU BGRA (`link_soak.rs:349-366`) and L3 is then only provable from the engine (§14.16) | `bgra 0`, `gpu_yuv` ≈ 600/s, sender CPU −15 % | `bgra > 0` **while row 1 shows `gpu_yuv > 0`**: the sender can do it and this row did not — check `FERROUS_LINK_GPU_YUV`, a non-Program target, a video consumer winning the pass, a mixed 4:2:0/4:4:4 set. A split (`gpu_yuv > 0 && bgra > 0`) is also a FAIL |
| 3 | does the 2070S decode hardware and keep pictures on the GPU? | `frames_displayed > 0`, `decode_errors == 0`, and with `--gpu-frames` (the default): `gpu_state != gave-up`, `gpu_direct > 0`, `gpu_slot_copies == 0` | 60 fps displayed; `direct` ≈ frames, `copies` 0, `failures` 0; decode p50 below the JPEG row on the 2070S `[unverified]` | `decode_errors > 0` (a real decode failure, not backlog — L7), `gave-up`, or any slot copy (L10's old path) |
| 4 | what does one Wi-Fi hiccup cost? | first `stalled` ≤ 2.5 s of silence; **0** disconnects and 0 reconnects in the phase; `frames_dropped` delta ≤ 2; `live` again ≤ 3 s | stalled at 1.5–1.7 s, delta 0–2, no reconnect | delta > 2 (the L1 kernel buffer), or a disconnect/reconnect (C10 does not cover a 2 s drop), or `stalled` never appears |
| 5 | is "on Wi-Fi use Hardware" true? | `frames_displayed > 0`, `decode_errors == 0`; p95 ≤ row 4 + 20 ms; effective kbps ≤ 0.5 × row 4 | ~22 Mbps wire (`nvenc:20000` + 1.54 Mbps PCM); p95 ≤ row 4 | `frames_displayed == 0` (the ffmpeg/MF decode path on the 2070S is broken), p95 worse than row 4 by > 20 ms, or the wire rate not at least halved |
| 6 | what does the record layer cost? | p95 delta vs row 1 ≤ 20 ms; effective kbps within ~10 % of row 1 | +0–5 ms | delta > 20 ms: the record layer, not the cipher — but L2's per-frame copies and per-message flush were removed on 2026-12-08, so a delta here is now a CPU/network question, not the old copies |
| 7 | does a killed sender recover in 3 s? | first non-live ≤ 2 s after the last `live`; live again < 3 s; `retry_in_ms` ≤ 300 | flip ≤ 2 s, live in 0.3–1.5 s (§14.9) | `retry_in_ms` > 300 or a `too many pairing attempts` line (L4), or no live line at all (`reconnectSec = 999`) |
| 8 | does memory plateau over 2 h? | settled working-set slope ≤ `-MaxMemorySlopeMbPerMin` (default **1.0 MB/min = 60 MB/h**); ring peak ≤ cap + 1 | slope ≈ 0 after 20 min; ring 4–9 pictures (§3) | slope > the limit, or the ring sits at 32 (§3.3) |
| 9 | what is the real A/V offset? | a `RESULT=PASS` report from `CHECKLIST.md` §4, passed as `-AvReport` | \|offset\| p95 ≤ 40 ms, no event > 80 ms | any event > 80 ms, or drift across the clip |

### 1.2 The one failure that invalidates the whole run

**The declared link not being the link that carried the traffic.** Every row's meaning is attached to
its link, and the script records the link from the `-Link` parameter, not from the adapter: with
`-Link auto` (the default) `Test-LinkMatch` returns true for *every* row, so a
Wi-Fi-only machine runs rows 1, 3 and 8 and labels the results "1 GbE, jpeg85, 1080p60". With
`-Link 1gbe` and the cable out, `Get-LinkAddress` falls through to `Get-LocalIPv4`, which returns
whatever adapter owns the default route — Wi-Fi — and the 1 GbE rows run over Wi-Fi under a 1 GbE
heading. That silently answers L1, L15 and the Wi-Fi claim with the wrong link, and no gate can catch
it.

Detection and rule:

| check | where | pass |
|---|---|---|
| declared vs measured link | report header, `## The pair` table (`Write-Report`): `link`, `speed` | `-Link 1gbe` → the Ethernet adapter is Up at **1000 Mbps**; `-Link wifi` → the 802.11 adapter and its negotiated rate (record 866 / 1200 / 2401) |
| never use `-Link auto` for evidence | `-Link auto` is for a dry run | two runs, one per link, merged by hand |

Contained failures (a row, not the run): the clock exchange failing (§6) costs cross-side wall-time
attribution only; a missing `ffmpeg` kills rows 3 and 5 only. A build mismatch is **not** contained:
since D8's fix the script refuses to run the matrix when the two PCs are not one build (see §1.4).

### 1.3 The suite verdict, and what PASS now requires

`Get-RowVerdict` returns **PASS** only if every check is PASS; **SKIP**, **WARN** and **UNMEASURED**
all make the row INCOMPLETE. The suite (`Write-Report`) is:

| suite | when |
|---|---|
| **FAIL** | a row in scope is FAIL, **or** the two PCs are not one build (D8) |
| **INCOMPLETE** | every row that ran is PASS, but a row in scope is INCOMPLETE, **or** the build identity was never provable (the receiver never reported) |
| **PASS** | every in-scope row is PASS and the build identity is proven |
| (rows) **OUT-OF-SCOPE** | the row declares the other link; displayed with its reason, excluded from the verdict — not a pass, not a gap |

So a correct pair can now reach **RESULT=PASS**, and there is no wiring left that forces a row
INCOMPLETE. What PASS actually requires, per link run:

| requirement | 1 GbE run | Wi-Fi run |
|---|---|---|
| every in-scope row PASS | rows 1, 2, 3, 6, 7, 8 | rows 4, 5, 6, 7 |
| row 9 | `-AvReport <CHECKLIST report with RESULT=PASS>` (a genuine gap without it) | same |
| build identity | same `git HEAD`, same change hash, same `link_soak.exe` SHA-256 on both PCs | same |
| row 2's L3 check | PASS if the sender shows a GPU YCbCr path; OUT-OF-SCOPE in a `link_soak` run, because the harness frames are CPU BGRA (§1.4 D1) | n/a |

The remaining ways a row is INCOMPLETE are genuine: no `-AvReport`, `NtSuspendProcess` refused, a
receiver that reports no `gpu_*` fields (old exe), or a run too short for the memory slope. The report's
`## Verdicts` section lists every row with the exact check and status that kept it off PASS, and the
console summary prints the same before the exit code.

### 1.4 The eight deltas — all fixed in `tools/link-pair.ps1` (2026-12-08)

| # | finding (as filed) | fix, and where |
|---|---|---|
| D1 | **Row 2's L3 gate was inverted** — PASS on `frames_from_bgra > 0 && gpu_yuv == 0` | `Add-RowChecks` case 2: PASS only on `gpu_yuv > 0 && bgra == 0`; FAIL on the CPU path **when row 1 proves the sender can produce GPU YCbCr** (row 1 is the capability probe) or on a split; OUT-OF-SCOPE with the reason when no row produced GPU YCbCr, because `link_soak`'s frames are CPU BGRA (`link_soak.rs:349-366`) and no pair run can exercise the compositor. The failure text names the path and the counters. |
| D2 | **Row 3 never ran `--gpu-frames`** and hard-SKIPped the check | `Get-Matrix` marks row 3 `gpuFrames = $true` (name now "(GPU frames on)"); `Build-Args` passes `--gpu-frames` on the receiver only; `Get-GoDoc`/`Invoke-ReceiverRole` carry it to the far side; `Measure-Run` reads `gpu_state/gpu_direct/gpu_slot_copies/gpu_failures`; case 3 gates on state ≠ `gave-up`, `direct > 0`, `copies == 0`. `-NoGpuFrames` runs the same row on the memory path for the L9/L10 A/B and says so instead of pretending. |
| D3 | two L8 gates, 3.0 vs 1.0 MB/min | `tools/link-pair.ps1` is the pair's authority: `-MaxMemorySlopeMbPerMin`, default **1.0** (60 MB/h). `soak-link.ps1` keeps 3.0 for its 30 min run; the reason is the run length (2 h at 3 MB/min would allow 360 MB of growth and call it a plateau). The gate prints its number and MB/h, and the report header repeats it. `soak-link.ps1` is another lane's file and was not touched — its comment should cite this one. |
| D4 | the firewall instruction missed the clock port | `.NOTES`, `Show-DryRun`'s Firewall block and a startup line now name TCP 47900, TCP **47951** (`-ClockPort`) and UDP 47777; a failed exchange also prints the port it needed. |
| D5 | row 4 silently deleted its own stimulus on a short `-Seconds` | `Get-Matrix` now **extends the row** to `suspendAt + suspendSec + 20 s`, keeps the fault, logs the change, stores it in the row's notes and prints it in the report. A fault is never dropped. |
| D6 | row 5 had no gate | `Add-RowChecks` case 5: pictures delivered, no decode errors, hand-off p95 ≤ row 4 + **20 ms**, effective kbps ≤ **0.5 ×** row 4; UNMEASURED when row 4 is not in the run. |
| D7 | `statusHash` hashed names+status, not the diff | `Get-GitFact` hashes the porcelain text **plus `git diff --binary HEAD` plus the untracked list** (`--no-color`, `--binary` so line-ending settings cannot make two trees hash equal). Untracked file *contents* are still not covered — commit or stash for an evidence run, and the header still says "dirty". |
| D8 | build identity recorded, never compared | `Get-BuildIdentity` compares `git HEAD`, the change hash and `link_soak.exe` SHA-256 and names which differs. The sender **refuses the matrix** (30 s in, not 4 h) when they differ; `Write-Report` carries a `## Build identity` section, fails the suite on a mismatch, and treats "the peer never reported" as INCOMPLETE rather than PASS. `-Role both` is one build by construction and says so. |

---

## 2. L17 — decode-worker priority

**The question.** On the 3900X the receiver is *also* the encoder. The sender already lowers its
encode workers (`sender.rs:732`, `:855`, `:1013` → `ferrous-core/src/cpu.rs:110-118`); the receiver's
decode/presenter threads now do the same **by default** (owner decision 2026-12-08): below-normal,
applied per thread at the top of `link-decode-{i}`,
`link-present`, `link-stream-dec` and `link-native-dec` (`receiver.rs:2857-2863`, called at
`:3248-3249`; the full thread list is in `AUDIT-LINK-FULL.md` §14.13). The escape hatch is
`FERROUS_LINK_DECODE_PRIORITY=normal` (or `0`/`off`); any other value keeps the default. The audit
is explicit that loopback cannot attribute the change: the decoder and the encoder share cores, so
lowering the decode threads starves the encoder too and the hand-off p95 moves for the wrong reason
(`AUDIT-LINK-FULL.md` §L17, §14.13). The pair therefore **confirms or reverts the default**; it does
not decide whether to add a switch.

**What to run.** Two pairs of receiver runs, 120 s each, on the 3900X, with the encode load that the
answer is *about*: the app capturing + encoding (or a game filling the other cores). Same link, same
row-1 config, same SMT state.

```powershell
# receiver PC, A: the default (env unset) - below-normal decode/orderer.
target\release\examples\link_soak.exe --role receiver --target <sender-ip>:47900 `
  --state D:\link\l17-a.jsonl --codec jpeg85 --width 1920 --height 1080 --fps 60 `
  --display-fps 60 --seconds 120
# receiver PC, B: the escape hatch - normal priority.
$env:FERROUS_LINK_DECODE_PRIORITY = "normal"
target\release\examples\link_soak.exe --role receiver --target <sender-ip>:47900 `
  --state D:\link\l17-b.jsonl --codec jpeg85 --width 1920 --height 1080 --fps 60 `
  --display-fps 60 --seconds 120
Remove-Item Env:FERROUS_LINK_DECODE_PRIORITY
```

`-L17` on a `-Role sender` run does B automatically against row 1 (`Invoke-L17`) - but
row 1 runs with no encoder, so the script's own comparison is **harness-only**, its "encoder frame rate
kept" check is always UNMEASURED, and it requires row 1 in the same run (`:1486`). Use it for the
decode numbers, then repeat by hand with the app encoding for the decision.

**What to watch on the 3900X.**

| counter | where it comes from | why it is the one that matters |
|---|---|---|
| `decode_p50/p95/p99_ms` | receiver JSONL `quality` (`link_soak.rs:882`), loopback 11.04 / 12.35 / 13.72 ms | the tail is the hypothesis: 8 workers at normal priority against the encoder's feed threads |
| `handoff_ms_p50/p95/max` | receiver JSONL, per-picture series | the user-visible number; it must not lose to a `p99` win |
| `frames_dropped`, `decode_backlog_drops` | receiver JSONL | priority must not turn a backlog into a drop; backlog ≠ decode error (L7) |
| `link_soak` CPU seconds / s | `receiver-cpu.csv` (`t_s`, `cpu_s`), 1 s samples | if CPU is unchanged, the threads were not the contention |
| thread base priority | `Get-CimInstance Win32_Thread -Filter "ProcessHandle='<pid>'" \| Select PriorityBase` — expect 7 under `below`, 8 under normal `[unverified]` for the exact query semantics; the code's own test reads `GetThreadPriority` back (`receiver.rs:4069-4086`) | proves the env actually took effect; otherwise B is a repeat of A |
| the app's encode rate | `ferrous-studio.log` perf lines with `FERROUS_PERF_LOG=1` (`outputs`, `fps`) | the half the trade is for |
| the game's fps | PresentMon invocation in `RUN-HANDOFF.md:244`; avg and 1 % low over the same 120 s | "a starved game is a stutter the user feels" |

**Decision rule (numbers).** Revert to `normal` — the escape hatch is already a one-line env change —
only if B (the `=normal` round) beats A (the below-normal default) on all of:

| must hold | threshold | why this number |
|---|---|---|
| the normal round's decode p99 beats the default | ≥ **1.0 ms** (≥ 7 % of the 13.72 ms loopback p99) | below that it is inside the window's noise on a 512-picture series |
| decode p50 unchanged | within **±0.5 ms** (4.5 % of 11.04 ms) | the common case must not pay; note the script's own gate is ±2 ms (`Invoke-L17`), which is 18 % of the loopback p50 - too loose to be the decision |
| hand-off p95 not worse | ≤ A's p95 **+ 2 ms** | one consumer tick of slack, no more |
| drops not up | 0 additional `frames_dropped` and `decode_backlog_drops` | a priority win that sheds pictures is a loss |
| encode/game kept | app encode `fps` and game avg fps within **1 %**, 1 % low within **2 %** | the whole point of the trade |

**What keeps the default** (record the answer and close L17):

* p50 and p99 both unchanged → the contention is not priority but the `Timeline` mutex taken on the
  render thread (L17's secondary note), and a thread priority cannot help;
* the normal round's p99 is not ≥ 1.0 ms better → the tail is inside the noise, so the default stands;
* p99 better on the normal round but hand-off p95 up by more than 2 ms — the tail moved into the display;
* p99 better on the normal round but the game/encoder loses more than the thresholds above — the receiver's job is the stream,
  but the 3900X's job is also the encode;
* p99 better and everything else flat: only a ≥ 1.0 ms win that repeats on a second pair of runs
  justifies reverting (one 120 s pair is a sample, not a result).

---

## 3. The adaptive ring's constants

`Timeline`'s cap is no longer 32; it is re-derived once a second from the measured hand-off p95 and the
link's own frame period (`receiver.rs:857-866`, §14.12):

```
target = clamp( ceil(p95_us × 1.5 / period_us) + 2,  4 ..= 32 )
         TIMELINE_FLOOR 4   TIMELINE_COVER 1.5   TIMELINE_SLACK 2   TIMELINE_CEILING 32
```

Raise at once, lower one frame per adapt tick (`timeline_cap_step`), never per picture. What that
produces at 60 fps (period 16.667 ms), with the frame count and the 1080p BGRA bytes it can hold:

| measured p95 | cap | 1080p BGRA held (cap + 1 shown) |
|---|---|---|
| ≤ 22.2 ms | **4** (floor) | 41 MB |
| 29 ms (loopback) | 5 | 50 MB |
| 50 ms | 7 | 66 MB |
| 100 ms | 11 | 100 MB |
| 150 ms (pacer max) | 16 | 141 MB |
| > 322 ms | **32** (ceiling) | 273 MB |

### 3.1 What a Wi-Fi burst would have to look like to make the floor wrong

The floor is 4 frames = **66.7 ms** at 60 fps. The p95 is the 95th percentile of the newest 512
pictures ≈ **8.5 s** at 60 fps, so a burst only enters the p95 if it covers more than 5 % of pictures
(> 26 pictures, > 433 ms of every 8.5 s). That gives the shape that breaks the rule:

| burst | fraction of pictures | visible to p95? | what happens |
|---|---|---|---|
| 300 ms, once per 10 s | 3.0 % | **no** | cap stays at the quiet value (4–5); each burst sheds ~18 pictures |
| 300 ms, once per 4 s | 7.5 % | yes | p95 moves into the burst; cap rises to 29 (27 + 2) = 249 MB held, to cover a burst every 4 s |
| 1000 ms, once per 30 s | 3.3 % averaged | only the windows containing it | ~28 % of 8.5 s windows hold the whole burst; the cap sawtooths 4 → 32 → 4, and the p95 rule never sees it in the other 72 % |
| 2 s, once | 23.5 % of the window while the burst is in it | yes, strongly | cap jumps to 32 for ~8.5 s, then falls one frame per second; it also crosses `STALL_AFTER` (1.5 s), so §4 owns it |

So: **a burst deeper than 66.7 ms and periodic enough to stay under the 5 % tail is invisible to both
the floor and the cover, and is the exact case the four constants get wrong.** The deeper the burst, the
longer the period that can hide it — 300 ms hides above once per 6 s, 1000 ms above once per 20 s,
2000 ms above once per 40 s — and every burst deeper than 32 frames (534 ms) is out of reach of every
setting anyway: that is `TIMELINE_CEILING`, and raising it only trades memory for a buffer the network
will overrun.

### 3.2 What to record — the ring depth series

The whole receiver JSONL *is* the series (1 Hz, `link_soak.rs:945-955`); keep it and summarise:

| field | meaning | what it tells you |
|---|---|---|
| `timeline_frames` | pictures retained right now | the depth series itself |
| `timeline_cap` | the enforced cap | whether the rule is at the floor (4) or the ceiling (32) |
| `timeline_cap_p95_ms` | the p95 behind the cap | whether the p95 saw the burst |
| `timeline_cap_reason` | `p95 X ms, display Y ms -> N frames` | the sentence to quote in the result log |
| `frames_dropped`, `decode_backlog_drops` | cumulative | the cost per second, to line up against the depth |
| sender `frames_encode_shed`, `frames_skipped_in_flight` | cumulative | whether the picture ever left the sender (§3.3) |

```powershell
Get-Content D:\link\receiver.jsonl | ForEach-Object { $_ | ConvertFrom-Json } |
  Where-Object { $null -ne $_.timeline_frames } |
  Select-Object t_ms, timeline_frames, timeline_cap, timeline_cap_p95_ms, frames_dropped, decode_backlog_drops |
  Export-Csv D:\link\ring-series.csv -NoTypeInformation
```

`link-pair.ps1` already keeps `ringFramesMax`, `ringCapMax`, `ringMB` and `capReason`
(`Measure-Run:477-520`); a raw series is what distinguishes "too small" from "too slow" below.

### 3.3 "Ring too small" vs "network too slow"

| observation at the second a drop appears | verdict | action |
|---|---|---|
| `timeline_frames` == `timeline_cap`, cap at the **floor 4** | ring too small | raise `TIMELINE_COVER` 1.5 → 2.0 or `TIMELINE_SLACK` 2 → 3; never the ceiling (§14.12) |
| `timeline_frames` == cap, cap **not** at the floor | the cap tracked the p95 and still overflowed | the burst is deeper than 1.5 × the p95 — same levers, and record the burst shape |
| `timeline_frames` **<** cap | arrivals are late or missing | network (or the sender): read `handoff_ms_p95` in the same second |
| sender `frames_encode_shed` / `frames_skipped_in_flight` rising | the picture never arrived | not the ring: sender-side newest-wins, C4/L13 |
| `decode_backlog_drops` rising | the decoder queue is full (`workers × 2` = 16 on the 3900X) | the 3900X is behind: L17, not the ring |
| `frames_dropped` flat, `timeline_frames` saw-toothing 1→cap | normal: the pacer trims what is past due | nothing |

Timeline framing for the run: the cap starts at the **ceiling** and walks down (`a_quiet_link_tightens_
the_ring_from_the_ceiling`), so the first ~30 s of every row are not evidence of the settled cap. Ignore
the first 60 s when reading the cap and the drop rate.

---

## 4. The 1.5 s stall threshold

**What it is.** `STALL_AFTER = 1_500 ms` (`receiver.rs:1402`): 1.5 s without a byte publishes
`stalled` and clears `connected` without ending the session; `SESSION_SILENCE = 3_000 ms`
(`:1405`) is the session deadline. The receiver PINGs once a second even on a static scene
(`:3170-3173`, `:1400-1401`), so 1.5 s is "one missed round trip plus scheduling slack" — the audit's
own words, and its own doubt: "whether `stalled` at 1.5 s is too eager on a Wi-Fi link that bursts …
a 2 s Wi-Fi power-save stall would flip the UI to `stalled` briefly" (§14.9, "What still needs the
3900X pair" (c)).

**What to measure.** Two numbers, both from the receiver JSONL, both over a **30-minute quiet run on
the target link with no induced fault** (row 1 for wired; row 4 with its 2 s suspend set aside, and
row 5, for Wi-Fi):

| number | how to compute it | pass | what it means |
|---|---|---|---|
| **false stall count** | count `state == "stalled"` transitions with no `disconnected` event and no drop in `frames_received` in that second | **0** on wired; 0 on Wi-Fi with the radio's power save off | any false stall is the UI showing "dead" on a live link — the S1-shaped complaint |
| **time to recover after a burst** | from the last `live` line before the stall to the first `live` line after it (receiver clock; row 4's suspend is the controlled burst) | ≤ 3.0 s, and **0** `disconnected`/`connected` pairs | the 3 s session budget is doing its job; a reconnect means the burst outlived it |
| **picture gap** | `frames_displayed` at the second before the stall against the second after the recovery: the difference in pictures | ≤ 1 picture | a stall that also freezes the picture is a different bug (L16) |

`link-pair.ps1` already reports the row-4 version (`stallDelaySec`, `stallRecoverSec`, `stallDrops`,
`stallReconnects`, `:452-476`) and gates them at 2.5 s / 3.0 s / 0 / 0. The false-stall count is the
number it does *not* compute — read it off `stateTimeline` (`:403-410`) or the raw JSONL.

**What would move the threshold.** Only a non-zero false-stall count. The only safe direction is up,
and only as far as the session deadline allows:

| change | from → to | margin to `SESSION_SILENCE` | cost |
|---|---|---|---|
| do nothing | 1.5 s | 1.5 s | the current behaviour, if false stalls are 0 |
| one notch | **2.5 s** | 0.5 s | the UI shows "live" for 1 s longer on a genuinely dead socket; the 3 s session end still fires |
| with a session change | 2.5 s **and** `SESSION_SILENCE` 4 s | 1.5 s | a real drop takes 4 s to reconnect instead of 3, which breaks row 7's `< 3 s` gate (§1.1) — do not do both without re-cutting that gate |

Do **not** lower it: 1.5 s is already one missed PING, and the failure it protects against (a dead
socket reported as healthy) is the one the audit ranks S3. If false stalls are 0, close the item with
"1.5 s survives a 30 min pair run on <link>" and leave the constant alone.

---

## 5. The 2-hour memory slope

**The question.** L8: receiver memory with a Link has never been measured, and the bounded worst case
is ~400–660 MB on top of an app that already averages ~900 MB (L8's arithmetic: timeline 265–273 MB,
`FramePool` ceiling 398 MB, one cached BGRA 8 MB). The ring cap went adaptive (§3) so a quiet link no
longer sits at the ceiling; the slope is the part nobody has measured.

**Exact command** (row 8; it needs `-LongSeconds`, not `-Seconds`):

```powershell
# sender PC
pwsh -NoProfile -File tools/link-pair.ps1 -Role sender -Peer <receiver-ip> `
  -State \\nas\evidence\link-pair-2026-12-08 -Link 1gbe -Configs 8 -Keep
# receiver PC
pwsh -NoProfile -File tools/link-pair.ps1 -Role receiver -Peer <sender-ip> `
  -State \\nas\evidence\link-pair-2026-12-08 -Link 1gbe
```

**What to sample, and how often.** `link-pair.ps1` samples the receiver `link_soak` process once a
second — `WorkingSet64` and `TotalProcessorTime`, into `receiver-cpu.csv` (`t_s`, `cpu_s`, `ws_mb`,
`Wait-Sampled:567-678`), 7 200 rows for 2 h — and copies the CSV back from the receiver
(`Invoke-ReceiverRole:1602-1610`). `Get-CpuStats` drops the first 20 s and fits a least-squares slope
over the rest (`:371-388`). That is the whole measurement; nothing else is needed for the harness run.

For the **app** path (which is the number L8 is actually about — the app's ~900 MB plus the receiver),
sample the app instead, once a minute, into a CSV of your own:

```powershell
Get-Process ferrous*,link_soak -ErrorAction SilentlyContinue |
  Select-Object ProcessName, Id, @{n='MB';e={[math]::Round($_.WorkingSet64/1MB,1)}},
    @{n='PrivateMB';e={[math]::Round($_.PrivateMemorySize64/1MB,1)}}, @{n='CPU_s';e={[math]::Round($_.CPU,1)}} |
  Export-Csv D:\link\app-mem-$(Get-Date -f HHmm).csv -Append -NoTypeInformation
```

**Pass criterion, in MB/hour.** The pair's gate is **1.0 MB/min = 60 MB/h** over the settled span, and
it is now a parameter (`-MaxMemorySlopeMbPerMin`, default 1.0) that the report repeats, so the number
is stated once. `tools/soak-link.ps1` gates 3.0 MB/min = 180 MB/h for its 30 min run — a different
instrument with a different run length, not a second opinion on the pair: at 3 MB/min a 2 h run could
grow 360 MB and still "pass". `tools/link-pair.ps1` is the pair's authority; the soak's comment should
cite it (that file belongs to another lane and was not edited here). One rule for the pair:

| reading | number | verdict |
|---|---|---|
| settled slope, whole 2 h | ≤ **1.0 MB/min** (**60 MB/h**) | the script's gate — necessary, not sufficient |
| second-hour slope (t ≥ 3 600 s) | ≤ **0.1 MB/min** (**6 MB/h**) | the plateau test; a leak of 60 MB/h is a leak, not a plateau |
| end − start over the second hour | ≤ **10 MB** | the same statement in absolute terms |
| ring peak | ≤ `timeline_cap + 1` pictures (≤ 82 MB at 1080p BGRA, cap 9) | §3.3; the ring is the only part that is *supposed* to hold memory |

If the script's 1.0 MB/min passes and the second-hour reading does not, **L8 stays open** — report both
numbers, do not average them. Then the levers in order are: the ring cap (§3), `FramePool` capped by
bytes (≤ 2 buffers per worker for BGRA, up to 250 MB), and only then the pools' buffer count.

---

## 6. Clock offset

**How it is measured.** `Measure-ClockOffset` (`link-pair.ps1`) does one TCP round trip each way
on `-ClockPort` (default **47951**) and reports `offsetMs` (positive = the peer's clock is ahead) and
`rttMs`. It is reported, never corrected (the note under the `## The pair` table); `-SkipClock` bypasses
it. It is measured **once
per run**, at start (`:1775`, `:1570`).

**Why it matters — and what it does not touch.** Every hand-off number is a difference of timestamps
taken on the receiver's own monotonic clock (`receiver.rs:3218-3219`, "all receive-path stamps use the
timeline's monotonic clock, never the sender's wall clock"), so an offset between the PCs **cannot move
`handoff_ms_*`**. What it does move:

| number | does the offset enter? | why |
|---|---|---|
| `handoff_ms_p50/p95/max` | **no** | both ends are receiver-clock instants (the script says so, `:116-117`) |
| `latency_ms` | **yes** | it converts the sender's stamp with the PING offset estimate (`receiver.rs:3689`); a wrong estimate shifts it by the error |
| joining the two JSONL by `wall_ms` | **yes** | the only way to attribute a receiver burst to a sender-side event (`queue_bytes_max`, a suspend, a kill) |
| A/V row 9 | **no** | it is measured outside both clocks, from the clip |

**What offset invalidates what.**

| \|offset\| | status |
|---|---|
| ≤ 100 ms | fine: smaller than the 1 s state cadence, so wall-time joins are exact to the line |
| 100 ms – 1 s | rows still pass; cross-side joins are coarse (±1 line). Record it and join on `t_ms` within a window |
| > 1 s | **the wall-time join is void** → row 4's burst attribution and any sender/receiver correlation are INCOMPLETE; the hand-off rows stand |
| \|offset\| > rtt + 100 ms, or `rtt` > 50 ms on 1 GbE | the exchange itself is wrong or the path is wrong (proxy, VLAN, VPN): stop, fix the network, re-run the exchange |

Two further traps: the offset is sampled once, so a 2 h run on machines without a working NTP client
has an *unknown* offset at the end (check `w32tm /query /status` before and after, §7); and a **clock
step during the run** invalidates `latency_ms` for that window even though the receiver re-anchors
(`CLOCK_STEP_US` = 500 ms, `receiver.rs:2663-2667`, `:2750-2759`; the step is logged at `:3493` and
counted as a reorder in `quality.rs:23-26`). Hand-off is unaffected
either way — which is the honest answer to "why does the offset matter for the hand-off numbers": it
does not, and a run must not be thrown away because the exchange failed.

---

## 7. Pre-flight checklist

Run every line on both PCs before the first row. Any FAIL here means a row will be wasted, not that the
Link is broken.

| # | check | command | pass |
|---|---|---|---|
| 1 | same commit, same build — **the script now refuses a mismatch** | `git -C <tree> rev-parse HEAD`; `git status --porcelain`; `Get-FileHash target\release\examples\link_soak.exe -Algorithm SHA256` | both sides same HEAD, same change hash and same exe hash; clean tree (§1.4 D7/D8). A mismatch aborts the run ~30 s in, with the reason in the report |
| 2 | the harness exists and is current | `cargo build --release -p ferrous-link --example link_soak` | exit 0; `target\release\examples\link_soak.exe` newer than the last `crates\ferrous-link\src` change (the main block refuses a missing exe) |
| 3 | the app, if L17/A-V will use it | `cargo build --release -p ferrous` (or the Qt build) | the exe the receiver will run exists and is the same commit |
| 4 | ffmpeg reachable on **both** PCs (rows 3, 5) | `ffmpeg -version`, or `ffmpeg.exe` beside `link_soak.exe` | prints a version; `ferrous_encode::ffmpeg::locate("")` falls back to PATH (`ffmpeg.rs:11-32`), and both roles need it (`link_soak.rs:462`, `:684`, `receiver.rs:3396-3397`) |
| 5 | firewall, both directions | sender: inbound TCP **47900** (link) and TCP **47951** (clock); UDP **47777** (discovery) on both. `Test-NetConnection <sender-ip> -Port 47900` from the receiver | `TcpTestSucceeded : True`; no prompt waiting on a desktop nobody is watching |
| 6 | one run at a time | `Get-Process link_soak,ferrous* -ErrorAction SilentlyContinue`; `Get-ChildItem <State> -Filter running-*.json` | no `link_soak` here; no peer heartbeat younger than 90 s (`Assert-NoSoak:1106-1127`). `-Force` only for a dead heartbeat |
| 7 | shared state folder, writable from both | `New-Item \\nas\evidence\link-pair-2026-12-08\_probe -ItemType File` on each PC | the file appears on both; `-State` must not be inside the repo (`Initialize-Directories:1708-1712`) |
| 8 | output folder, space | `Get-PSDrive D`; default `OutDir` is `D:\link\pair\<runId>` (`:1705`) | ≥ 1 GB free (JSONL + CSVs + logs; the app soaks are the big ones) |
| 9 | which side is sender | sender = 7950X3D/4070 Ti SUPER, receiver = 3900X/2070S | `-Role sender` on the sender; it writes `plan.json` and must stay up for the whole matrix |
| 10 | the link is the link | `Get-NetAdapter -Physical \| Select Name,Status,LinkSpeed,MediaType`; `Get-LinkFacts:199-223` in the report header | `-Link 1gbe` → Ethernet Up at 1000 Mbps; `-Link wifi` → 802.11 at the rate you meant (5 GHz; 866/1200/2401). **Never `-Link auto` for evidence** (§1.2) |
| 11 | Link settings, for the app rows | sender: a Link **output** enabled (JPEG q85, 1080p60, audio on, PIN set); receiver: a Link **source** to the same name/PIN. `links: []` means nothing runs | one picture visible before the clock starts (`CHECKLIST.md` §1); for an L9/L10 A/B, `gpu_link_frames` on and `FERROUS_LINK_GPU_YUV` not `0` |
| 12 | display poll rate | the script passes `--display-fps 60` (`Build-Args`); hand runs must too | 60. A 30 fps poll adds ~8 ms to p50 by construction (L5's arithmetic) |
| 13 | no sleep, no screensaver | `powercfg /change standby-timeout-ac 0`; `powercfg /change monitor-timeout-ac 0` on both | the 2 h row dies at the first sleep otherwise |
| 14 | clock | `w32tm /query /status \| Select-String 'Last Successful Sync\|Poll Interval'` on both | NTP synced, offset ≤ 100 ms (§6); re-check after the 2 h row |
| 15 | SMT, for L17 | `Get-CimInstance Win32_Processor \| Select NumberOfCores,NumberOfLogicalProcessors` | record 12/24 (→ 8 decode workers, `receiver.rs:3208-3210`) or 12/12 (→ 6). The A/B must hold it constant |
| 16 | load, for rows 1–8 | close the game, the encoder and anything CPU-heavy on both PCs | quiet machines; only L17's second pair runs with the encode load on purpose |

---

## 8. Result-recording template

Three tables and a header block, filled from the run's `link-pair.json`/`link-pair.md` plus the raw
JSONL. Every number the audit needs to close a finding has a column; a blank is `UNMEASURED`, never 0.

### 8.1 Header (once per run)

| field | value |
|---|---|
| run id / date | |
| link pass | `1gbe` / `wifi` — and the adapter + negotiated Mbps actually used |
| sender build | machine, `git HEAD`, `exe.sha256`, dirty count |
| receiver build | machine, `git HEAD`, `exe.sha256`, dirty count |
| clock | `offsetMs`, `rttMs`, port, and whether NTP was synced before/after |
| commit / SMT / driver | `git rev-parse HEAD`, cores/logical, 2070S driver version |
| repeat, seconds | `-Repeat`, `-Seconds`, `-LongSeconds` |

### 8.2 Per-run row (latency and health)

| # | config | link declared / measured Mbps | codec / size @ fps | s | p50 / p95 / max ms | drops / backlog | decode p50 / p95 / p99 ms | audio cut / ratio | stalls / false stalls | verdict | artefact dir |
|---|---|---|---|---|---|---|---|---|---|---|---|
| 1 | baseline | | | | | | | | | | |
| 2 | scaled-720p | | | | | | | | | | |
| 3 | nvenc | | | | | | | | | | |
| 4 | wifi-jpeg85 | | | | | | | | | | |
| 5 | wifi-nvenc | | | | | | | | | | |
| 6 | pin | | | | | | | | | | |
| 7 | kill | | | | | | | | | | |
| 8 | 2h | | | | | | | | | | |
| 9 | av (manual) | | | | | | | | | | |

### 8.3 Per-run row (resources and identity)

| # | ring max / cap (cap reason) | ring MB | kernel KB snd+rcv | wire kbps (effective / sender) | sender CPU s / s | receiver CPU s / s | receiver WS start → end, slope MB/min | offset / rtt ms | state timeline | notes |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | | | | | | | | | | |
| … | | | | | | | | | | |

### 8.4 Finding closure (the table the audit is updated from)

| finding | the question this run answers | evidence cells from §8.2/§8.3 | closes if | measured | verdict | next |
|---|---|---|---|---|---|---|
| **L1** socket buffers / post-stall backlog | is the post-hiccup drop ≤ 2 or ~30? | row 4 `drops`, row 4 `kernel KB`, row 4 `p95` | row-4 drop delta ≤ 2 and p95 ≤ 150 ms | | | close, or reopen with the kernel bytes |
| **L2** record layer / AEAD | does the PIN cost latency at the real rate? | row 6 `p95` − row 1 `p95`, row 6 `effective kbps` | delta ≤ 20 ms, kbps within 10 % | | | close, or the copies are the cost |
| **L3** scaled/mixed JPEG zero-copy | is a 720p link still zero-copy on the pair? | row 2 `frames_from_bgra` / `frames_from_gpu_yuv`, sender CPU vs row 1 | PASS only if `gpu_yuv > 0 && bgra == 0`; in a `link_soak` run the check is OUT-OF-SCOPE (harness frames are CPU BGRA) and L3's evidence stays the engine run (§14.16) | | | the gate is fixed (§1.4 D1); the harness cannot exercise the compositor |
| **L6** audio batch cut | is a post-stall cut visible and equal to the gap? | row 4 `audio cut`, row 4 `audio ratio` | cut ≥ 0 and `audio_chunks_dropped` = 0 in quiet rows | | | mixer counter still owed (L6's half (2)) |
| **L8** receiver memory | does it plateau over 2 h? | row 8 `WS slope`, `WS start → end`, `ring max / cap` | ≤ 60 MB/h and ≤ 6 MB/h in hour 2 (§5) | | | close, or the pool cap by bytes |
| **L9/L10** GPU-resident pictures on the 2070S | does the GPU path work and pay on Turing? | row 3 (runs `--gpu-frames` by default): `gpu_state`, `gpu_direct`, `gpu_slot_copies`, receiver CPU s/s | state ≠ `gave-up`, direct > 0, copies 0, failures 0 | | | a CPU/working-set A/B is the same row with `-NoGpuFrames` |
| **L16** orderer freeze | did any worker die on the pair? | all rows `orderer_stalls`, `orderer_stall_ms` | 0 stalls | | | 0 is the expected value; non-zero is a new bug |
| **L17** decode priority | does below-normal help the 3900X while it encodes? | §2's A/B: decode p50/p95/p99, hand-off p95, drops, encode fps | §2's decision rule | | | one-line default change, or close as "not worth it" |
| **C10 / §14.9** reconnect | does the 250 ms step survive a real kill? | row 7 `stateFlip`, `reconnect`, `retry_in_ms` | ≤ 2 s flip, < 3 s live, ≤ 300 ms retry | | | also (c) the 1.5 s stall count, §4 |
| **§14.12** ring constants | are 1.5 / +2 / 4 / 32 right on this link? | §3.2's series, row 4 `ring`, `cap reason` | cap at the p95 formula, drops not increased | | | raise COVER/SLACK, never the ceiling, if §3.3 says "too small" |
| **§14.14** audio drift | what is the real `audio_drift_ppm`? | row 1 and row 8 `audio_drift_ppm` | record it: 50 ppm fills the 400 ms queue in 8 000 s (2 h 13 min), 100 ppm in 4 000 s | | | the pair is the only place this number exists |
| **A/V offset** | is lip sync inside 40 ms? | row 9 report | \|offset\| p95 ≤ 40 ms, no event > 80 ms, no drift | | | `-AvReport` |

---

## 9. If it fails — triage

Symptom → the number to read first → the finding. Nothing here is a fix: it is the shortest path from a
red row to the L-number that owns it.

| symptom | first number | likely owner | then |
|---|---|---|---|
| p95 > 150 ms on 1 GbE with `queue_bytes_max` small | `kernel_sndbuf_bytes` + `socket_recv_bytes`; row-4 post-hiccup drop delta | **L1** (kernel buffer, outside every counter) | if the delta is > 2, the buffer is still holding stale video; re-read §L1's acceptance |
| p95 > 150 ms and sender `queue_bytes_max` / `queue_cuts` non-zero | `queue_bytes_max`, `frames_encode_shed` | L1 vs C4 — sender-side backlog | the sender is the bottleneck: CPU, worker count, or the encoder |
| a fast-forward of old pictures and a `frames_dropped` spike after a stall, `queue_bytes` 0 KB | row 4 `drops`, `kernel KB` | **L1** | `queue_bytes` 0 KB is *not* evidence nothing buffered |
| row 4 `stalled` never appears, or appears after 3 s | `stateTimeline` | C10 / §14.9 #4 (the reader timeout bug is fixed; a regression looks like this) | check the stall deadline in the JSONL, then `receiver.rs:1402` |
| row 7 reconnect ≥ 3 s, or "too many pairing attempts" | `retry_in_ms`, `attempts` | **L4** (limiter counts successes) | L4 was fixed; a recurrence is a new bug in the limiter |
| row 7 `reconnectSec` = 999 | receiver JSONL after the kill | C10 | it never reconnected; read `error` in the last lines |
| row 2 `frames_from_bgra` > 0 **and row 1 `frames_from_gpu_yuv` > 0** | both counters, both rows | **L3** | a non-Program link target, a video consumer winning the single pass, a mixed 4:2:0/4:4:4 set, or `FERROUS_LINK_GPU_YUV=0` |
| row 2 OUT-OF-SCOPE with `gpu_yuv 0` on every row | `frames_from_gpu_yuv` row 1 and row 2 | not a finding | `link_soak`'s frames are CPU BGRA (`link_soak.rs:349-366`); L3 is decided by the engine run (§14.16) |
| row 2 sender CPU not lower than row 1 | sender `cpu_s`/s both rows | **L3** | the BGRA fallback plus downscale is dominating: say so with the two CPU rates |
| row 3 `gpu_state` = `gave-up` | `gpu_failures`, `gpu_last_error`, `rebuilds` | **C8/L9** | six failed publications; read the last error, and check VRAM pressure on the 2070S |
| row 3 `gpu_slot_copies` > 0 | `gpu_direct`, `gpu_slot_copies` | **L10** | the video processor blitted into a scratch texture instead of the ring slot |
| row 3 `gpu_*` absent though the flag was passed | receiver JSONL `gpu_state` | stale exe | rebuild `link_soak` on the receiver; `--gpu-frames` has been in since §14.17 |
| `decode_errors` > 0 | `decode_errors` vs `decode_backlog_drops` | **L7** if they are equal; a real decode failure otherwise | a full decoder queue is backlog, not an error |
| `decode_backlog_drops` > 0 at 1080p60 | `decode_backlog_drops`, `quality.decode_*` | the 3900X is behind: **L17**/worker count | run §2's A/B; if p99 is fine, the queue is too shallow |
| `orderer_stalls` > 0 | `orderer_stall_ms` | **L16** (a worker died) | a skipped sequence; the picture skipped instead of freezing — a bug, not a tuning issue |
| an audio gap with `audio_chunks_dropped` = 0 | `audio_samples_cut`, `audio_hold_ms`, `audio_underruns` | **L6** | the cut counter is the one that makes it attributable; if it is 0 too, the gap is upstream |
| `audio_drift_ppm` large, or underruns climbing late in the 2 h run | `audio_drift_ppm`, `audio_underruns` | §14.14 (drift), not L6 | 100 ppm fills the 400 ms queue in 67 min; the pair is the only place to see it |
| row 8 slope > 1.0 MB/min, or the ring pinned at 32 | `WS slope`, `timeline_cap`, `cap reason` | **L8** (+ §3.3) | if the cap is at the ceiling, the p95 is over ~322 ms — that is a latency problem first |
| drops with `timeline_frames` < cap | `handoff_ms_p95` in the same second | network, not the ring | §3.3's table; read the sender's `frames_encode_shed` |
| false `stalled` on a quiet Wi-Fi link | §4's two numbers | §4 (the 1.5 s threshold) | raise to 2.5 s only if the count is > 0; keep it under 3 s |
| the clock exchange failed | header `offsetMs` = unmeasured | not a finding (§6) | rows stand; hand joins only |
| a row reports INCOMPLETE with no FAIL | the `## Verdicts` table | a genuine gap: row 9 without `-AvReport`, a refused suspend, a stale receiver exe, a run too short for the slope | the report names the check and the status; do not read INCOMPLETE as a Link failure |
| rows labelled 1 GbE on a Wi-Fi machine | header `speed` vs the row name | §1.2 — the run is void | re-run with an explicit `-Link` per link |

---

## 10. What this run does not close

* **Lossless, 4K and 4:4:4 rows are not in the nine.** The matrix is JPEG q85, one scaled JPEG, and
  hardware H.264 — so L8's lossless 265 MB worst case, C5's lossless residual and L3's mixed
  4:2:0/4:4:4 case stay unmeasured on the pair after this run. They need their own rows (the hand
  commands exist in `AUDIT-LINK-FULL.md` §C5/L3).
* **The app's own receiver, not the harness.** `link_soak` is a real `LinkSender`/`LinkReceiver`
  (`link_soak.rs:1-2`), but it is not the app: the app adds its ~900 MB, its compositor and its
  render-thread `Timeline` polls. L8's "on top of the app" and L17's "while the app encodes" need the
  §5 app sampling and §2's second pair, not the matrix alone.
* **A/V offset** is only ever the recorded clip (§1 row 9); nothing in the API carries a timestamp to
  the sink (`receiver.rs:24`).
* **GPU frames on the 2070S**: row 3 now runs `--gpu-frames` (§1.4 D2), so this run decides whether the
  path works and whether the blit goes straight to the slot. What it does **not** decide is the CPU and
  working-set saving: that needs the same row with `-NoGpuFrames` (the A/B), which is a second 10 min.
  The loopback evidence remains `nvenc:6000` (§14.17).
* **Packet loss** is not measurable: the transport is TCP, so every "dropped" here is an app backlog or
  a decoder backlog, never a lost datagram.
* **Any Link number for a lossy WAN, a VPN, or a link that roams** — none of that is in the nine.
