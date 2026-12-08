# Link soak artifacts, 2026-12-08 evening

Archived 2026-12-08 from `%TEMP%\opencode\` (the runs' own `artifacts:` path in each report) so the
gates and the plane-source A/B are provable from the repository. Docs only: nothing here is a new
run. **Read `SUPERSEDED.md` first**: every run below except `nv12-postfix-60s` predates the
static-rate rework.

| file | run | verdict |
|---|---|---|
| `dev-120s-report.txt` / `.json` | 120 s, 1920x1080@60, `jpeg85`, open link, kill+restart at 24 s (`link-soak-dev-20261208-171101`, 2026-12-08 17:13:06) | **RESULT=PASS** - 22 static windows; `receiver end state` live at t=119.04 s. Its `state flips on a dead transport` line reads **UNMEASURED** (`the harness reports no state field`), i.e. the pre-fix gate: this file is the "before" for that row. Its static rate is the pre-fix doubled 2.00/s |
| `dev-final-60s-report.txt` / `.json` | 60 s, same shape (`link-soak-dev-final-20261208-171618`, 2026-12-08 17:17:23) | **RESULT=PASS** - includes `state flips on a dead transport` PASS at 0.01 s. Static rate is the pre-fix doubled 2.00/s |
| `plane-source-nv12-report.txt` / `.json` | 60 s, `--nv12` plane source (`link-soak-nv12-20261208-172553`, 2026-12-08 17:28:03) | **RESULT=FAIL**, one red line: `static encode rate` under the **pre-rework** rule (mean 2.00/s, max 2.00/s in the report, `maxPerSec 2.002` in the JSON, against a 2.00/s ceiling). Every other **enforced** check passes, including `encode plane source`; the two `UNMEASURED` lines are `receiver memory` (60 s run) and `A/V offset` (no audio timestamp) |
| `plane-source-bgra-report.txt` / `.json` | 60 s, BGRA negative control (`link-soak-bgra-20261208-172553`, 2026-12-08 17:26:58) | **RESULT=PASS**, including `encode plane source` (0 from YCbCr, 1575 from BGRA). Static rate is the pre-fix doubled 2.00/s |
| `nv12-postfix-60s-report.txt` / `.json` | 60 s, `--nv12`, after the static-identity fix and the target-1/s gate (`link-soak-nv12-target2-20261208-173816`, 2026-12-08 17:38) | **RESULT=PASS** - `static encode rate` mean **1.00/s**, total 11 frames / 11.00 s (target 1/s => <= 12), no window over target + one frame; `encode plane source` **1546 YCbCr / 0 BGRA**. This is the current static-rate evidence |
| `throttle-normal-report.txt` / `.json` | 180 s scheduled, 20 Mbps from 20-80 s, all-animated `--nv12` (`link-soak-throttle-20261208-175442`, 2026-12-08 17:54) | **RESULT=FAIL** from the deliberate throttle's side effects; the four gates: `encode shed` **PASS 0**, `quality recovery` **PASS 7 down/16 up** (effective 85, floor 60), `quality flapping` **PASS 3 reversals/19 steps**, `write stall` **FAIL 209 ms > 100** (a real finding). Receiver externally terminated at 142.7 s; the phase table and climb are in `THROTTLE.md` |
| `throttle-tightened-report.txt` / `.json` | 120 s, same throttle 20-65 s, `-MaxWriteStallMs 1` (`link-soak-throttle-fail-20261208-175930`, 2026-12-08 17:59) | **RESULT=FAIL** - deliberate-failure proof: `write stall` **210 ms vs limit 1**; `encode shed` 0, `quality recovery` 4 down/5 up, `quality flapping` 1 reversal/5 steps. Receiver externally terminated at 86.1 s |

`THROTTLE.md` describes the token-bucket phase and the four-gate exercise. Both throttle reports end
with `receiver alive` FAIL because another lane terminated the receiver (`exit code -1`, no panic,
last state `live`), so their tables are truncated; every gate above was evaluated before the kill.

The binary and date are printed in each report; the tree is `ui/modern-shell` with the 2026-12-08
Link batch uncommitted. The runner was `tools/soak-link.ps1`; the NV12/BGRA reports predate the
working tree's static-rate rework (their `report.json` carries `limitPerSec` and no
`targetPerSec`), which is why that one line is red - see `SUPERSEDED.md`, `POLISH-LEDGER.md` and
`REBUILD-PROGRESS.md` (batch of 2026-12-08 evening). The replacement static-rate run is
`nv12-postfix-60s-report.txt` / `.json` (1.00/s, PASS).

## Plane-source A/B

Same content, codec, size and duration; only the sender's plane source differs:

| run | `frames_from_gpu_yuv` | `frames_from_bgra` | offered bytes per sent picture |
|---|---:|---:|---:|
| `--nv12` | 1577 | 0 | 378,703 |
| BGRA control | 0 | 1575 | 378,285 |

`frames_from_gpu_yuv` is a **plane-source** counter, not a GPU-residency one: the soak builds the
JFIF NV12 planes on the CPU (`link_soak.rs`), so this pair proves the sender's plane-selection rule
and prices the chroma path (**+418 bytes per picture, +0.11 %**), not L3's zero-copy. That is why
`LINK-PAIR-MATRIX.md` row 2 is back in scope for a real engine run.

## What was trimmed

Not copied, all reproducible from the same runs and none of them a gate input after the fact:
the 1 Hz receiver/sender state streams (`receiver.jsonl` ~151 KB, `sender-*.jsonl` 30-46 KB), the
empty `.err.log`s, `run.log`, and the load-sampling CSVs. Each archived run keeps its own
`report.txt` (`checks` table + summary) and `report.json` (`numbers`, `thresholds`, `version`); no
number was edited. The NV12 run's `run.log` and the four JSONLs are the only inputs not here - the
report carries every counter the gates read.
