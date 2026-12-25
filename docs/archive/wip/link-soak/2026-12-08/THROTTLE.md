# Throttle exercise: the L11/L13 gates on a link that actually pushes back

The four quality/shed/stall gates were vacuous on loopback. `link_soak --throttle-kbps` now puts a
receiver-side token bucket on the sender→receiver path (`LinkThrottle` in `examples/link_soak.rs`,
duplicated from the private `link_bench` proxy because the examples are separate crates and
`link_bench.rs` is another lane's file). `tools/soak-link.ps1 -ThrottleKbps` schedules it and prints
the phase table. No product or wire change.

## Schedule and runs

| file | run |
|---|---|
| `throttle-normal-report.txt` / `.json` | 180 s scheduled, `jpeg85`, 1080p60, `--nv12`, all-animated; forced restart at 10 s; **20 000 kbps** from 20 s to 80 s, released at 80 s (`link-soak-throttle-20261208-175442`). The receiver was externally terminated at 142.7 s, so the report's own table ends at 90 s; the climb below is reconstructed from the same run's JSONL with the script's table rule |
| `throttle-tightened-report.txt` / `.json` | 120 s, same shape, throttle 20–65 s, **`-MaxWriteStallMs 1`** (`link-soak-throttle-fail-20261208-175930`). The deliberate-failure proof; the receiver was externally terminated at 86.1 s |

Both exits were `exit code -1` with only the throttle messages on stderr, no panic, and the last
state line `live` (142.0 s / 84.1 s). That is another lane's mass `link_soak` cleanup, not the
harness; the runs are truncated but every gate below was evaluated before the kill.

## Four gates, real numbers (normal run)

| gate | verdict | number |
|---|---|---|
| `encode shed` | **PASS** | **0** encode-shed, 0 in-flight, 0 old `frames_skipped` over both sender runs, even with **24 queue-budget cuts** and 13–22 reconnects. A blocked socket is not a shed (L13) |
| `quality recovery` | **PASS** | **7 down / 16 up** steps; effective **85** of target 85, floor **60**. It hit the floor at 23 s, climbed 60→81 by 102 s, a queue-cut episode took it 81→60 at 106–113 s, then 60→78 by 130 s and 85 by 142 s |
| `quality flapping` | **PASS** | **3 reversals / 19 raw steps** in the busiest 60 s window (limit 4); the recovery burst counts once |
| `write stall` | **FAIL** | peak **209 ms**, limit **100 ms** (`BLOCK_HARD_MS`). This is a real congestion result, not a threshold to raise: the 20 Mbps bucket is below what the synthetic 1080p60 content carries at the q60 floor, so the sender's writes block for ~0.2 s |

The tightened run repeats the exercise with `-MaxWriteStallMs 1`: **write stall FAIL, 210 ms vs
1 ms**; the same four gates otherwise (**encode shed 0**, **quality recovery 4 down / 5 up**
effective 75, **quality flapping 1 reversal / 5 steps**). The gate's failure line is the threshold,
not a coincidence of the 100 ms value.

## Phase table

`t` is the receiver clock (it runs the proxy). The sender's `quality`/`d/u`/`estimate`/`wire`/`stall`
are its 1 Hz state; `recv fps` is the delta of `frames_displayed` and `new%` is new pictures /
display-tick polls. Formatting follows the report.

```text
  t(s)  phase      q  d/u    est kbps  wire kbps  stall ms  recv fps  new%
   15.0  unlimited  78   1/ 0   49642  147309      0    27.0   45.0
   19.0  unlimited  64   3/ 0   72035  192895      0    59.9  100.0
   20.0  throttle   64   3/ 0  120862  234791      0    59.9  100.0
   21.0  throttle   60   4/ 0  130376  152574    104     6.0   10.0
   22.0  throttle   60   4/ 0   97899   22119    209     6.0   10.0
   30.0  throttle   60   4/ 0   22546   14443    209     4.0    6.7
   50.0  throttle   60   4/ 0   19474   18005    209     5.0    8.3
   70.0  throttle   60   4/ 0   19020   21538    209     6.0   10.0
   80.0  release    60   4/ 0   20180   21503    209     5.0    8.3
   83.0  release    60   4/ 0   12587       0      0    11.0   18.3
   84.0  release    60   4/ 0    8811       0      0    60.1  100.0
   85.0  release    60   4/ 0   58947  175931      0    59.9  100.0
   90.0  release    60   4/ 0  189868  215415      0    60.1  100.0
   95.0  release    60   4/ 0  211877  215422      0    60.0  100.0
   96.0  release    63   4/ 1  212938  215413      0    60.1  100.0
   99.0  release    72   4/ 4  238424  266554      0    49.0   81.7
  102.0  release    81   4/ 7  284480  327316      0     0.0    0.0
  106.0  release    74   5/ 7  107609   94536      0     0.0    0.0
  113.0  release    60   7/ 7   58811  154620      0    60.0  100.0
  120.0  release    60   7/ 7  202799  215422      0    59.9  100.0
  125.0  release    63   7/ 8  213673  215448      0    60.1  100.0
  130.0  release    78   7/13  266018  300840      0    59.0   98.3
```

What the product question asks: while throttled the picture **keeps moving** — ~3–6 new pictures/s
(5–10 % of the 60 Hz display ticks), at the q60 floor, ~19–20 Mbps estimate/wire and a 209 ms write
stall. It is not frozen; it is at ~5 fps. On release the link recovers to 60 fps / 100 % new by 85 s,
the 10 s clean hold passes at ~90 s, and the quality climbs one 3-point step per second (60→81). The
queue-budget cuts at ~102 s cause one more down/up cycle, which is why the run ends with 7 down/16 up
and 3 reversals.

## Expected side effects (not gate bugs)

The 20 Mbps bucket also produces: 24 sender queue-budget cuts / 13–22 receiver disconnects (`no
unexpected disconnect` FAIL), hand-off p95 670 ms, audio 0.542× nominal with 214 underruns and 1920
samples cut, and a 27-session receiver working-set slope (11.26 MB/min in the 142 s run). Those are
real consequences of a deliberate 20 Mbps cap on 1080p60 content, not harness artifacts; the gates
stay at their documented limits. The `animated encode rate` is the one existing gate changed: it is
a stimulus check, and a deliberate throttle sets the decoded rate, so a throttled run prints **N/A**
(the measured mean is still reported). `static encode rate` is UNMEASURED because the throttle run is
all-animated — the static target needs a separate run.
