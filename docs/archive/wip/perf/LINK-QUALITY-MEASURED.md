# Link quality measured: q92 vs q85 (loopback, 1080p60)

**Status: measurement, 2026-12-08. Loopback only. This is not a real-network result.**
Purpose: close Phase-0 item "S" of `AUDIT-LINK-FULL.md` — the product default is **q92**, but every
Link run in this repository was **q85**. These are the first q92 numbers.

The harness is `crates/ferrous-link/examples/link_bench.rs` (the quality rows and the CPU column
were added for this run). Product defaults, `SenderConfig`, the wire format and `PROTO_VERSION`
were not changed. No app build, no app launch, no GPU.

## Method

- **Profile:** this workspace's `dev` profile is `[optimized + debuginfo]`, so the dev binary is a
  real measurement. A release build was **not** made.
- **Loopback only:** sender and receiver are two processes' worth of threads in one process on
  `127.0.0.1`. The bench's 1080p source is deliberately textured, noisy and moving, i.e. a
  worst-case stand-in for game footage. Absolute KB/Mbps are therefore an **upper bound**; the
  q92/q85 ratio is the transferable number.
- **Quality rows:** q92, q85 and q75, 1920x1080, 60 fps target, 30 s per row, adaptation on and off,
  each configuration run twice. Because the hand-off p95 was load-dominated, q92 and q85 were also
  run for 75 s with adaptation off, twice.
- **CPU column:** total process CPU (sender encode + receiver decode + the 60 Hz consumer) as a
  percentage of one core. Encode and decode cannot be separated without per-thread timers; the
  audit's question is their sum. Values above 100% are multiple threads.
- **Bytes per picture** is wire bytes ÷ pictures enqueued. `estimate_kbps` is the sender's
  per-client EWMA; `wire_kbps` is the last one-second window (so it can differ slightly from the
  whole-run Mbps).
- **Adaptation knob:** `--adapt 0` sets `FERROUS_LINK_ADAPT=0` for that process; it is the same
  escape hatch the product exposes.

### Commands

```powershell
# dev profile, no release build
cargo build -p ferrous-link --example link_bench

# 1. product behaviour (adaptive controller on)
target\debug\examples\link_bench.exe --quality 92,85,75 --secs 30 --size 1920x1080 --fps 60
# 2. isolate "q92 is too big" from "the controller reacted"
target\debug\examples\link_bench.exe --quality 92,85,75 --adapt 0 --secs 30 --size 1920x1080 --fps 60
# 3. longer control because the p95 spread was load-dominated
target\debug\examples\link_bench.exe --quality 92,85 --adapt 0 --secs 75 --size 1920x1080 --fps 60
```

Each command above was run twice (A1/A2, B1/B2, C1/C2). The already-built dev binary was invoked
directly so this run did not wait on the cargo build lock held by other lanes; the equivalent
`cargo run -p ferrous-link --example link_bench -- <same args>` executes exactly this binary.

## Load caveat

The box is **loaded**: other lanes were compiling throughout. `cargo`/`rustc` process counts were
sampled every 2 s while each benchmark ran (32 logical cores; Ryzen 9 7950X3D). Absolute CPU and
p95 figures below are marked **[contended]**. The relative q92-vs-q85 comparison is the result.

| run | benchmark | samples | cargo min/avg/max | rustc min/avg/max |
|---|---|---|---:|---:|
| A1 | 30 s, adapt on | 46 | 2 / 2.83 / 4 | 0 / 0.48 / 4 |
| B1 | 30 s, adapt off | 46 | 0 / 4.43 / 8 | 0 / 1.00 / 2 |
| A2 | 30 s, adapt on | 46 | 2 / 5.35 / 8 | 0 / 0.87 / 6 |
| B2 | 30 s, adapt off | 46 | 2 / 4.13 / 8 | 0 / 0.70 / 3 |
| C1 | 75 s, adapt off | 75 | 0 / 3.07 / 10 | 0 / 0.45 / 4 |
| C2 | 75 s, adapt off | 76 | 0 / 1.93 / 7 | 0 / 0.33 / 3 |

The rows inside a run are sequential (q92, then q85, then q75), so a load change between rows is
part of the spread. The two repeats are what make the spread visible.

## Results

`steps` is `quality_down_steps / quality_up_steps`. `quality` reached its target and `quality_min`
equalled the target in every row below; no adaptive step happened in any run. `quality_target` was
92/85/75 and `quality_floor` 67/60/55 respectively (the floor is the adaptive band's bound and is
published even with `--adapt 0`).

### 30 s, adaptation on (product behaviour)

| run | quality | KB/pic | Mbps | recv fps | new pic % | hand-off p50 / p95 / max ms **[contended]** | steps | estimate / wire kbps | stall ms | CPU % of one core **[contended]** |
|---|---|---:|---:|---:|---:|---|---:|---:|---:|---:|
| A1 | q92 | 1039.9 | 511.1 | 60.0 | 99.8 | 50.08 / 66.85 / 67.07 | 0/0 | 513146 / 511132 | 0 | 167 |
| A1 | q85 | 807.2 | 396.8 | 60.0 | 99.9 | 50.02 / 50.37 / 50.66 | 0/0 | 398991 / 403368 | 0 | 123 |
| A1 | q75 | 612.0 | 300.3 | 59.9 | 99.0 | 66.69 / 67.03 / 67.23 | 0/0 | 301648 / 300799 | 0 | 98 |
| A2 | q92 | 1034.1 | 503.2 | 59.0 | 96.8 | 83.26 / 83.78 / 330.92 | 0/0 | 501886 / 502618 | 0 | 167 |
| A2 | q85 | 806.3 | 394.1 | 59.6 | 97.9 | 50.04 / 50.41 / 267.40 | 0/0 | 395917 / 403372 | 0 | 129 |
| A2 | q75 | 612.0 | 300.6 | 60.0 | 98.8 | 49.94 / 50.36 / 50.55 | 0/0 | 301400 / 300800 | 0 | 95 |

### 30 s, adaptation off (`--adapt 0`)

| run | quality | KB/pic | Mbps | recv fps | new pic % | hand-off p50 / p95 / max ms **[contended]** | steps | estimate / wire kbps | stall ms | CPU % of one core **[contended]** |
|---|---|---:|---:|---:|---:|---|---:|---:|---:|---:|
| B1 | q92 | 1039.3 | 510.8 | 59.9 | 98.8 | 50.10 / 66.69 / 67.19 | 0/0 | 511590 / 511132 | 0 | 168 |
| B1 | q85 | 804.5 | 394.5 | 59.6 | 97.2 | 83.34 / 83.69 / 83.84 | 0/0 | 398696 / 403367 | 0 | 128 |
| B1 | q75 | 611.3 | 300.5 | 59.9 | 99.0 | 66.73 / 67.09 / 67.27 | 0/0 | 301979 / 300798 | 0 | 102 |
| B2 | q92 | 1038.2 | 508.3 | 59.6 | 95.7 | 50.11 / 66.89 / 112.17 | 0/0 | 496143 / 460022 | 21 | 169 |
| B2 | q85 | 806.8 | 396.5 | 59.9 | 99.4 | 50.06 / 50.36 / 50.57 | 0/0 | 397810 / 396755 | 0 | 130 |
| B2 | q75 | 611.3 | 299.5 | 59.7 | 98.5 | 66.69 / 67.06 / 67.93 | 0/0 | 300988 / 300798 | 0 | 102 |

### 75 s, adaptation off (long control)

| run | quality | KB/pic | Mbps | recv fps | new pic % | hand-off p50 / p95 / max ms **[contended]** | steps | estimate / wire kbps | stall ms | CPU % of one core **[contended]** |
|---|---|---:|---:|---:|---:|---|---:|---:|---:|---:|
| C1 | q92 | 1039.9 | 510.9 | 60.0 | 98.9 | 83.76 / 100.37 / 119.86 | 0/0 | 513202 / 511137 | 0 | 167 |
| C1 | q85 | 806.7 | 395.9 | 59.9 | 97.7 | 50.09 / 50.24 / 66.22 | 0/0 | 396380 / 396756 | 0 | 129 |
| C2 | q92 | 1039.9 | 511.1 | 60.0 | 98.9 | 66.64 / 67.11 / 67.43 | 0/0 | 514023 / 519654 | 0 | 172 |
| C2 | q85 | 807.2 | 396.8 | 60.0 | 99.2 | 50.08 / 50.21 / 50.49 | 0/0 | 397504 / 396758 | 0 | 130 |

## Derived comparison

Bytes, Mbps and the q92/q85 ratio are load-independent. CPU and p95 are contended; their ratios are
what repeats support.

| metric | q92 | q85 | q92 vs q85 |
|---|---:|---:|---:|
| bytes per picture (30 s mean of 4) | 1037.9 KB | 806.2 KB | **+28.7%** |
| bytes per picture (75 s mean of 2) | 1039.9 KB | 807.0 KB | +28.9% |
| wire rate (30 s mean) | 508.3 Mbps | 395.5 Mbps | +28.5% |
| CPU, 30 s mean of 4 **[contended]** | 167.8% | 127.5% | **+31.6%** |
| CPU, 75 s mean of 2 **[contended]** | 169.5% | 129.5% | +30.9% |
| recv→decode p95, all 6 runs **[contended]** | 22.08 ms | 16.42 ms | +5.7 ms (+35%) |
| hand-off p95, 30 s median **[contended]** | 66.8 ms | 50.4 ms | +16.4 ms |
| hand-off p95, 75 s runs **[contended]** | 67.1, 100.4 ms | 50.2, 50.2 ms | +16.9, +50.2 ms |
| receiver fps, 75 s | 60.0 | 60.0 | parity |
| new picture, 75 s | 98.9% | 98.5% | ~parity |

q75 lands where the byte curve says it should: 611.6 KB/picture, 300.2 Mbps, 99.2% CPU.

## What adaptation did

**Nothing.** Every q92 row with adaptation on ended at `quality 92`, `quality_min 92`, **0 down
steps / 0 up steps**, and `write_stall_ms 0`. On loopback the socket absorbs ~511 Mbps without
pushing back, so the controller never sees congestion and never steps. The `--adapt 0` rows are
within noise of the adapt-on rows, so the q92 costs below are **not** an adaptation artefact.

This matters for the default: the adaptive band protects against a saturated socket, not against
CPU use or decode latency. On a fast link q92 can keep its full CPU and p95 cost indefinitely.

One 21 ms write stall appeared at the end of B2/q92 with adaptation off (hence no step); every
other row ended with `write_stall_ms 0`. `write_stall_ms` is the last one-second window, so this is
evidence of no sustained back-pressure, not a lifetime maximum. Loopback is not a bandwidth-limited
path.

## Verdict

**Bytes — loopback answers this. Yes, q92 costs meaningfully more.** +28.7% bytes per picture and
+28.5% wire rate over q85 (q75 is a further 24% below q85). The bench's synthetic content makes the
absolute KB an upper bound, but the quality ratio is consistent to well under a percent across
runs. This is the real wire question, and q92 is bigger by roughly the audit's predicted margin
(the audit guessed +35%; measured +29%).

**CPU — loopback answers the ratio, with a caveat. Yes, q92 costs meaningfully more.** +31% total
process CPU and +35% recv→decode p95 versus q85, repeatable across six runs. The absolute values
are `[contended]`; the ratio is not an artefact of load. The bench measures the CPU JPEG path
(BGRA → turbojpeg) on one machine, so the product's GPU-YUV path may pay a different absolute cost,
but a 7-point quality step costing ~30% more encode/decode work is the expected shape.

**FPS / hand-off — loopback cannot settle the 1 GbE claim.** q92 holds 60 fps in the 75 s runs and
loses only ~0–1% of display ticks under heavier load, so it does **not** fall over. But it does not
hold hand-off parity: q92's p95 is 67–100 ms against q85's 50 ms in the long runs, and its decode
p95 alone is 21–24 ms, i.e. above a 16.7 ms frame at times. Those absolutes are `[contended]`; the
relative gap is consistent in five of six paired comparisons (one q85 row caught a load spike at
83.7 ms). A quiet machine could close some of the decode-p95 gap, so this is **not** evidence that
q92 breaks 60 fps; it is evidence that q92 has less latency headroom than q85.

**Not answerable here:** whether q92 fits a real 1 GbE link with real game content, and what
real-network jitter/loss does to either quality. At the bench's synthetic worst case q92 is
~511 Mbps (about 54% of a practical 1 GbE link), but that number is content-inflated; the real
content rate, the NIC, the second machine's decode and the jitter are pair questions. They belong
to `docs/archive/wip/perf/LINK-PAIR-MATRIX.md` (owned by another lane; not edited here).

**Verdict on the default:** on performance evidence q92 is the more expensive setting, not a
free quality step — +29% bytes, +31% CPU, and a consistently worse (contended) hand-off p95 than
q85, with no adaptive back-off on a link fast enough to carry it. **q85 is the defensible
performance default; q92 should be justified by a visual-quality gain the product is willing to
pay that cost for, and the 1 GbE fit must be confirmed by the pair run.** No product default was
changed by this measurement.

---

# Addendum (2026-12-08): PSNR/SSIM — the quality half

The lane above measured cost. This addendum adds the missing quality number with the same bench,
which now prints luma PSNR/SSIM per row and has a representative photographic content in addition
to the historical noise case. It does **not** rewrite the numbers above; the 30 s cost table and
its `[contended]` caveat stand.

## What was measured

- **Metric:** luma PSNR (dB) and luma SSIM of the first picture the receiver hands over, against
  the source frame that was pushed. SSIM is **8×8 non-overlapping blocks, box window**
  (C1 = 6.5025, C2 = 58.5225). **Chroma is not included.** Both are deterministic for a fixed
  content/quality pair; the two runs below produced identical dB/SSIM.
  `ferrous-bench`'s `compare.rs` measures through FFmpeg's `ssim`/`psnr` filters on encoded files
  (a subprocess per clip), and `ferrous-render` has only a test-local global SSIM, so neither is
  reusable per delivered frame; the 8×8 box implementation lives in the bench only.
- **Content:**
  - **`photo`** — a photographic-ish scene: smooth sky and ground gradients, hard building and HUD
    edges, window texture, moving towers and low-amplitude sensor grain (≈±1.9). This is the row the
    product decision uses.
  - **`noise`** — the historical worst case (per-pixel noise, moving box). It makes every quality
    look bad and its SSIM is inflated by variance, so it is the lower bound, not the decision row.
  Both are generated deterministically by the bench; no camera/game asset exists in the repo that
  can be decoded without adding a dependency to this example.
- **Watch:** the receiver-side `latest_frame` is taken before the timed loop; all pushes before
  that point are source frame 0, so the probe has a known source. The `--content both` run groups
  photo rows first, then noise.

### Commands

```powershell
cargo build -p ferrous-link --example link_bench
target\debug\examples\link_bench.exe --quality 92,85,75 --content both --secs 30 --size 1920x1080 --fps 60
```

Run twice (D1, D2), dev profile (`[optimized + debuginfo]`; no release build). Adaptation was on
(product behaviour); no row stepped, so quality stayed at its target.

### Load

Sampled every 2 s, same method as the lane above.

| run | benchmark | samples | cargo min/avg/max | rustc min/avg/max |
|---|---|---|---:|---:|
| D1 | 30 s/row, 6 rows, adapt on | 91 | 2 / 6.73 / 13 | 0 / 0.91 / 5 |
| D2 | 30 s/row, 6 rows, adapt on | 91 | 0 / 4.97 / 10 | 0 / 0.69 / 4 |

All CPU and hand-off p95 absolute values below are **[contended]**. PSNR/SSIM, KB/picture and Mbps
are deterministic for this content and are not affected by load.

## Results

Steps were `0 down / 0 up` in every row. `quality` and `quality_min` equalled the target.

| run | content | q | KB/pic | Mbps | recv fps | new pic % | PSNR dB | SSIM | CPU% of one core **[c]** | hand-off p95 ms **[c]** |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| D1 | photo | 92 | 294.7 | 144.1 | 59.7 | 96.7 | **44.96** | **0.9817** | 67 | 50.18 |
| D1 | photo | 85 | 188.7 | 92.7 | 59.9 | 96.2 | 41.87 | 0.9791 | 52 | 17.14 |
| D1 | photo | 75 | 134.6 | 66.0 | 59.9 | 97.1 | 39.43 | 0.9776 | 49 | 33.79 |
| D2 | photo | 92 | 294.9 | 144.9 | 60.0 | 97.3 | 44.96 | 0.9817 | 68 | 50.38 |
| D2 | photo | 85 | 188.7 | 92.7 | 60.0 | 96.1 | 41.87 | 0.9791 | 53 | 33.65 |
| D2 | photo | 75 | 134.6 | 66.1 | 60.0 | 95.8 | 39.43 | 0.9776 | 44 | 33.77 |
| D1 | noise | 92 | 1039.3 | 510.8 | 60.0 | 97.1 | 38.19 | 0.9864 | 166 | 66.91 |
| D1 | noise | 85 | 806.8 | 396.5 | 60.0 | 98.4 | 32.81 | 0.9544 | 127 | 50.33 |
| D1 | noise | 75 | 611.6 | 300.6 | 60.0 | 96.9 | 28.68 | 0.8850 | 104 | 50.38 |
| D2 | noise | 92 | 1039.3 | 509.1 | 59.8 | 97.4 | 38.19 | 0.9864 | 175 | 66.88 |
| D2 | noise | 85 | 805.4 | 394.6 | 59.7 | 96.8 | 32.81 | 0.9544 | 130 | 83.52 |
| D2 | noise | 75 | 611.6 | 300.6 | 60.0 | 96.6 | 28.68 | 0.8850 | 109 | 50.19 |

### Derived

Photo row, both runs (KB/Mbps/CPU are means, dB/SSIM identical):

| metric | q92 | q85 | q75 | q92 − q85 | q75 − q85 |
|---|---:|---:|---:|---:|---:|
| KB/picture | 294.8 | 188.7 | 134.6 | **+56.2%** | −28.7% |
| Mbps | 144.5 | 92.7 | 66.1 | +55.9% | −28.7% |
| PSNR | 44.96 | 41.87 | 39.43 | **+3.09 dB** | **−2.44 dB** |
| SSIM | 0.9817 | 0.9791 | 0.9776 | **+0.0026** | −0.0015 |
| CPU **[c]** | 67.5% | 52.5% | 46.5% | +15.0 pts (≈+28.6%) | −6.0 pts |
| hand-off p95 **[c]** | 50.3 ms | 25.4 ms | 33.8 ms | +24.9 ms | +8.4 ms |

Noise row, both runs: q92 is +28.9% KB/Mbps over q85, **+5.38 dB**, **+0.0320 SSIM**, +42 CPU
points; q75 is −24.1% KB, −4.13 dB, −0.0694 SSIM versus q85. Its SSIM is variance-inflated; use
PSNR there.

**How much does q92 buy over q85?** On the photographic row, **+3.09 dB PSNR and +0.0026 SSIM**.
The PSNR gain is clearly above the 0.5 dB visibility line; the SSIM gain is exactly at the 0.002
line. The noise row overstates the SSIM gain (0.032) because noise variance hides structure.

**Does q75 give most of it back?** In **SSIM**, yes: q75 is 0.0015 below q85, under the 0.002
threshold, so it is indistinguishable from q85 by this metric and gives back all of q92's SSIM
gain. In **PSNR**, no: q75 is **2.44 dB below q85** (and 5.53 dB below q92), which is a visible
step down by the same rule. So the metrics disagree at the high-SSIM end; the honest answer is
"q75 gives back the SSIM gain but not the PSNR gain."

## Decision rule

**A quality step earns its bytes only if the photographic row gains at least ~0.5 dB PSNR or
~0.002 SSIM. A row below ~35 dB PSNR or ~0.98 SSIM is treated as visibly short.** On this content
q85 sits just under the SSIM line (0.9791) and q92 just over it (0.9817), while q75 is lower still.
The 0.5 dB / 0.002 / 0.98 thresholds are **a judgement call, not a measurement**; they are the
place where a 7-point JPEG quality step stops being visually free.

By that rule, q92 does buy a visible quality step over q85 (+3.09 dB, +0.0026 SSIM), but the cost
is not the 29% from the noise lane: on photographic content it is **+56.2% bytes** and +28.6% CPU.

## Verdict on q92's 29%

**The 29% is a noise-content number; on the photographic row q92 actually costs +56% bytes for
+3.1 dB and +0.0026 SSIM.** It earns the *quality* threshold (the PSNR gain is visible, the SSIM
gain is at the line), but it does not earn the "29%" framing. q75 saves 29% versus q85 and gives
back the SSIM gain, but loses a visible 2.4 dB. The choice is therefore:
quality-first → q92; value → q85 (or q75 if SSIM is the only criterion). Whether ~3 dB is worth
+56% bytes and +29% CPU is a product judgement, not something this loopback run can decide. No
product default was changed.

---

# Addendum 2 (2026-12-08): 4:4:4 versus 4:2:0 at q85

## Why this needed new metrics

Luma PSNR/SSIM cannot see chroma subsampling: a 4:2:0 picture can have the same luma and lose the
red/blue detail. Addendum 1's metric was therefore structurally unable to answer this. The bench now
also prints **Cb and Cr PSNR** (BT.601 full range, peak 255) of the delivered picture against the
source, and has a **`text`** content row made for the question.

## What the content does and does not contain

- **`photo`** (the row used for q92): smooth sky/ground gradients, a sun glow, hard building and HUD
  edges, window texture and low-amplitude grain. It has moderate chroma (blue sky, warm glow, green
  ground) but **no fine coloured text or 1-pixel chroma detail**, so it **understates** what 4:4:4
  buys. That is itself a result: photographic content is the friendly case for 4:2:0.
- **`text`** (the chroma row): a white field with small red body glyphs and a blue line, a black
  heading, a saturated red→green→blue gradient bar with thin green stripes, a 1-pixel
  red/blue/green/yellow checker, and 1-pixel red/blue rules; text scrolls with the frame. This is
  synthetic and deliberately adversarial, not a real screenshot: the +Cb/Cr gain below is an upper
  bound for real coloured text, but it is the use case 4:4:4 exists for. The repo has no decodable
  photo/game asset without adding an image dependency to this example.
- **No real camera frame was used.** Both rows are generated deterministically by the bench, so
  another machine reproduces the same dB/SSIM.

## Commands

```powershell
cargo build -p ferrous-link --example link_bench
target\debug\examples\link_bench.exe --codecs jpeg85,jpeg85-444 --content photo,text --secs 30 --size 1920x1080 --fps 60
```

Run twice (E1, E2), dev profile, adaptation on. Both qualities are q85; the only difference is
`full_chroma` (4:2:0 versus 4:4:4). Steps were 0/0 in every row. The bench encodes BGRA with
turbojpeg (`Subsamp::Sub2x2` vs `Subsamp::None`); the engine's GPU-JFIF path uses the same 4:4:4
layout, so the chroma result transfers, while the absolute CPU and bytes are this CPU-encoder
path's.

### Load

| run | benchmark | samples | cargo min/avg/max | rustc min/avg/max |
|---|---|---|---:|---:|
| E1 | 4 rows × 30 s, adapt on | 61 | 0 / 2.77 / 9 | 0 / 0.61 / 4 |
| E2 | 4 rows × 30 s, adapt on | 61 | 0 / 3.56 / 7 | 0 / 0.79 / 3 |

CPU and hand-off p95 absolutes are **[contended]**. Bytes, Mbps and PSNR/SSIM are deterministic.

## Results

| run | content | chroma | KB/pic | Mbps | fps | new % | luma PSNR | SSIM | Cb PSNR | Cr PSNR | CPU% **[c]** | p95 ms **[c]** |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| E1 | photo | 4:2:0 | 188.7 | 92.7 | 60.0 | 96.6 | 41.90 | 0.9791 | 43.72 | 48.63 | 58 | 33.70 |
| E1 | photo | 4:4:4 | 225.9 | 111.0 | 60.0 | 99.4 | 41.89 | 0.9792 | **47.65** | **51.62** | 101 | 33.79 |
| E1 | text | 4:2:0 | 193.0 | 94.9 | 60.0 | 96.7 | 45.21 | 0.9891 | 28.62 | 27.30 | 50 | 33.61 |
| E1 | text | 4:4:4 | 310.7 | 152.7 | 60.0 | 98.3 | 46.58 | **0.9989** | **45.11** | **44.15** | 84 | 33.63 |
| E2 | photo | 4:2:0 | 188.7 | 92.7 | 60.0 | 95.9 | 41.90 | 0.9791 | 43.72 | 48.63 | 51 | 33.57 |
| E2 | photo | 4:4:4 | 225.9 | 111.0 | 60.0 | 97.9 | 41.89 | 0.9792 | **47.65** | **51.62** | 86 | 33.72 |
| E2 | text | 4:2:0 | 193.0 | 94.9 | 60.0 | 95.2 | 45.21 | 0.9891 | 28.62 | 27.30 | 44 | 33.55 |
| E2 | text | 4:4:4 | 310.5 | 152.5 | 59.9 | 95.9 | 46.58 | **0.9989** | **45.11** | **44.15** | 92 | 67.00 |

### Deltas (4:4:4 minus 4:2:0, means of both runs)

| row | bytes | Mbps | luma PSNR | SSIM | Cb PSNR | Cr PSNR | CPU **[c]** | p95 **[c]** |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| **photo** | +19.7% | +19.7% | −0.01 dB | +0.0001 | **+3.93 dB** | **+2.99 dB** | +39 pts (≈+72%) | +0.1 ms |
| **text** | **+60.9%** | +60.8% | +1.37 dB | **+0.0098** | **+16.49 dB** | **+16.85 dB** | +41 pts (≈+87%) | +16.7 ms (one spike) |

4:4:4 doubles-ish encode/decode CPU in both rows, and the photographic row gets **no luma gain at
all** — the +3–4 dB is chroma only, exactly what luma metrics could not see. The text row is where
the chroma gain is huge: +16.5/+16.9 dB Cb/Cr, and even luma/SSIM improve (+1.37 dB / +0.0098)
because reconstructing RGB from better chroma changes the RGB luma the metric reads.

## The audit's 3.57 dB / +32% claim

**L3's +3.57 dB is not a 4:4:4-vs-4:2:0 number.** `AUDIT-LINK-FULL.md` §L3 uses it for the GPU
full-chroma pass against the old CPU box-scaled BGRA path at 4:4:4, 1080p→720p. The audit's own
4:4:4-vs-4:2:0 comparison in that section is +7.71 dB (33.83 vs 26.12 dB against a Lanczos
reference) at **+35.3%** bytes (137 223 vs 101 419), not +32%; the +32% in the same section belongs
to the bicubic experiment. None of those numbers are a direct 1080p→1080p q85 A/B, which is what
this bench now measures. The direction of the claim survives; the specific 3.57 dB / +32% pair does
not transfer to this question.

## Verdict on 4:4:4

**4:4:4 earns its bytes only where chroma detail actually lives.** On red/blue text and fine colour
it buys **+16.5/+16.9 dB Cb/Cr** (luma +1.37 dB, SSIM +0.0098) for **+61% bytes** and roughly double
the CPU; on photographic content it buys only **+3.9/+3.0 dB Cb/Cr**, no luma gain, for +20% bytes
and +72% CPU. The measured premium is not the audit's +32% either way: +20% on photos, +61% on the
text row where it matters.

**Recommendation:** offer `full_chroma` (4:4:4) as an explicit option with the use case named —
coloured text, HUD/UI, chroma-critical overlays — and a warning that it costs roughly +60% bytes and
~2× CPU on that content. **Keep 4:2:0 as the default.** It is not a general-purpose win: on ordinary
photographic content the extra bytes buy chroma the eye mostly cannot see, and the CPU cost is real.
No product default was changed.

---

# Addendum 3 (2026-12-08): the adaptive controller under real congestion

Loopback never pushes back, so every earlier run ended at `0 down / 0 up` and L11's controller was
only exercised by a fake `SocketSample` in a unit test. This addendum runs it against a real
bottleneck and records the quality series.

## The throttled path

- A **local TCP proxy** sits between sender and receiver. The sender→receiver direction goes through
  a byte **token bucket**; the reverse (receiver→sender PING/PONG) is unthrottled.
- Rate is set in kbps, burst is **100 ms of the rate (minimum 256 KB)**. When the bucket is dry the
  relay stops reading upstream, so the sender's kernel send buffer fills and its writes genuinely
  block (`write_stall_ms` reaches 36–209 ms in the runs below).
- **Cost:** one `read` and one `write` per 64 KB chunk plus token arithmetic per chunk; there is no
  per-byte processing. At 145 Mbps that is ~275 chunks/s of copy. The unlimited phase carries the
  same 144.5 Mbps as the direct runs (144.1 Mbps in D1), so it does not become the bottleneck. The
  proxy shares this process' CPU, so the row's CPU includes it.
- Phases: unlimited for `--throttle-after` seconds, limited for `--throttle-for`, then released.
  The bench prints a 1 Hz series of `quality`, `estimate_kbps`, `wire_kbps`, `write_stall_ms`,
  receiver fps, new-picture % and cumulative down/up steps.

```powershell
cargo build -p ferrous-link --example link_bench
# 58 Mbps: floor q67 (57.3 Mbps) fits; boundary case
target\debug\examples\link_bench.exe --quality 92 --content photo --secs 70 --size 1920x1080 --fps 60 --throttle 58000 --throttle-after 10 --throttle-for 30
# 45 Mbps: even the floor does not fit; floor-clamp case
target\debug\examples\link_bench.exe --quality 92 --content photo --secs 70 --size 1920x1080 --fps 60 --throttle 45000 --throttle-after 10 --throttle-for 30
# 62 Mbps: another boundary (q71 fits, q74 does not)
target\debug\examples\link_bench.exe --quality 92 --content photo --secs 70 --size 1920x1080 --fps 60 --throttle 62000 --throttle-after 10 --throttle-for 30
```

Audio is **not enabled** in `link_bench` (`audio: false`); this run cannot answer the audio half.
The video result is below. The controller itself is unchanged by the harness.

### Load

| run | scenario | samples | cargo min/avg/max | rustc min/avg/max |
|---|---|---|---:|---:|
| F1 | 58 Mbps, **pre-fix**, 85 s | 43 | 4 / 7.88 / 11 | 0 / 1.53 / 4 |
| F2 | 58 Mbps, post-fix, 70 s | 36 | 0 / 4.94 / 9 | 0 / 0.75 / 3 |
| G1 | 45 Mbps, post-fix, 70 s | 36 | 2 / 5.53 / 9 | 0 / 0.44 / 3 |
| H1 | 62 Mbps, post-fix, 70 s | 36 | 4 / 5.92 / 10 | 0 / 0.14 / 1 |

CPU and p95 absolutes are **[contended]**. The proxy rate and the sender's own counters are not.

## Results

### The bug the run found (pre-fix)

At 58 Mbps with the pre-fix controller, quality stepped `92 → 85 → 78` and then **parked at q78 for
31 s** while the receiver got only **48.2 fps / 78.9 % new pictures**. `write_stall_ms` was 36 ms and
the video deque was saturated (`frames_dropped` ~8.8/s), but `classify` treated `video_saturated`
as a *soft* signal only. Two such seconds produced `Neutral`, which reset both streaks, so the
controller never reached the hard `Congested` state despite the documented rule (“a saturated video
deque *while* writes are slow” is hard). The picture kept moving, but at 48 fps while q71 would
have fitted.

**Fix (additive, `crates/ferrous-link/src/sender.rs`):**

```rust
let saturated_slow = s.video_saturated && s.blocked_ms >= BLOCK_SOFT_MS;
let hard = s.blocked_ms >= BLOCK_HARD_MS || s.queue_frac >= 0.50 || saturated_slow || behind;
```

A unit test (`the_estimate_classifies_idle_clean_and_blocked`) now pins the conjunction: saturated
alone is soft, saturated with >25 ms writes is congested. No default, wire format or
`PROTO_VERSION` changed.

### Steady state at each throttle (post-fix)

| run | rate | settled q | throttle-window fps min/avg/max | new-picture min/avg | wire avg | stall max | steps |
|---|---:|---:|---|---:|---:|---:|---:|
| F1 pre-fix | 58 Mbps | 78 | 46.9 / 48.2 / 49.3 | 60.0 / 78.9 % | 58.4 Mbps | 56 ms | 2/0 in hold |
| F2 post-fix | 58 Mbps | 71 | 54.4 / 56.5 / 58.8 | 77.0 / 91.4 % | 58.2 Mbps | 42 ms | 3/0 in hold |
| G1 post-fix | 45 Mbps | **67 (floor)** | 46.0 / 46.8 / 47.2 | 72.1 / 77.1 % | 45.1 Mbps | 53 ms | 4/0 in hold |
| H1 post-fix | 62 Mbps | 71 (after 10 s at 78) | 51.1 / 58.1 / 61.0 | 77.0 / 95.0 % | ~62 Mbps | — | 3/0 in hold |

The first 2–7 s of every throttle are a transient: receiver fps dips to 18–24 and new-picture to
30–43 % while the encoder queue drains, then the controller steps and the picture recovers. No
bin is zero (except F1's late reconnect, below).

### Phase series (F2, 58 Mbps; 1 Hz excerpt)

| t | phase | q | estimate kbps | wire kbps | stall ms | recv fps | new % | steps d/u |
|---:|---|---:|---:|---:|---:|---:|---:|---:|
| 9.1 | unlimited | 92 | 139346 | 145221 | 0 | 60.0 | 100.0 | 0/0 |
| 10.1 | throttle | 92 | 141030 | 144959 | 0 | 59.0 | 100.0 | 0/0 |
| 11.1 | throttle | 92 | 120397 | 72253 | 72 | 24.6 | 41.9 | 0/0 |
| 12.1 | throttle | 85 | 101688 | 58035 | 72 | 24.0 | 39.0 | 1/0 |
| 13.1 | throttle | 85 | 89177 | 59985 | 36 | 36.4 | 61.3 | 1/0 |
| 15.1 | throttle | 78 | 73279 | 58645 | 36 | 37.4 | 62.3 | 2/0 |
| 17.1 | throttle | 71 | 65715 | 59163 | 36 | 48.0 | 80.0 | 3/0 |
| 18.2 | throttle | 71 | 62723 | 55744 | 36 | 56.1 | 91.8 | 3/0 |
| 25.2 | throttle | 71 | 58450 | 56691 | 37 | 56.0 | 77.0 | 3/0 |
| 35.3 | throttle | 71 | 58045 | 57414 | 36 | 57.1 | 93.4 | 3/0 |
| 40.3 | release | 71 | 59138 | 61640 | 36 | 67.0 | 95.0 | 3/0 |
| 51.4 | release | 74 | — | — | 0 | 60.0 | 100.0 | 3/1 |
| 57.5 | release | 92 | 92362 | 117340 | 0 | 60.0 | 100.0 | 3/7 |
| 69.6 | release | 92 | 144888 | 145014 | 0 | 60.0 | 100.0 | 3/7 |

G1 (45 Mbps) is the floor case: q92 until t=10, `85@13.1`, `78@15.2`, `71@17.2`, **`67@19.2`**,
then q67 for 21 s with stable 46–47 fps / ~77 % new pictures; release at 40, first up `70@51.5`,
`92@59.6`.

## The four questions

**1. Down within 2 s, and does it stop at the floor?** The first step came **2.08 s** (F2, 58 Mbps)
and **3.12 s** (G1, 45 Mbps) after the throttle, i.e. the first two 1 Hz congested samples plus the
sampler's phase — the design's unit is two 1 Hz samples, so 2–3 s wall time is expected. The pre-fix
run took **4.1 s** because the soft saturated queue took longer to become hard. At 45 Mbps it reached
**q67 after 9.18 s / 4 steps** and stayed there for the rest of the hold, **never below 67**. At 58
and 62 Mbps it stopped at **q71** because q71 fits; that is the highest fitting quality, not a floor
failure.

**2. Recovery after release.** G1: first up step at **11.5 s** after release, back to **92 at
19.6 s** — the design is 10 clean seconds + 9 steps of 3 points from 67 ≈ 19 s. F2: 11.4 s and
17.5 s from 71 (7 steps ≈ 17 s). H1: 1.5 s / 7.5 s because the clean hold had already elapsed at
q71 while still throttled; release let the existing climb continue. The recovery matches the design.

**3. Flapping at the boundary.** None. With the fix, quality held **q71 for 23 s** at 58 Mbps and
**q67 for 21 s** at 45 Mbps, with **zero reversals inside either throttle hold**; at 62 Mbps it held
q78 for 10 s (58–61 fps, 95 % new) and then stepped once to q71, again no up/down hunting. The dead
band works: at 58 Mbps the remaining ~5 % shortfall is tolerated rather than climbed into and backed
out of. That tolerance is the cost: q71 gives 56.5 fps, not 60, on that path. The pre-fix run also
did not flap — it simply parked one step too high.

**4. What the user sees.** The picture keeps moving at a lower quality:
- 58 Mbps → q71, **56.5 fps avg / 91.4 % new pictures** after the transient;
- 45 Mbps → q67 floor, **46.8 fps / 77.1 %** — moving, but the floor (57.3 Mbps) is still bigger
  than the path, so 60 fps is impossible;
- the first 2–7 s of throttling dip to 18–24 fps / 30–43 % while the backlog drains;
- no stall in the steady throttled state. The pre-fix park was the bad case: 48.2 fps / 78.9 % at
  q78 for 31 s.

Audio was not enabled, so “audio kept flowing” is not measured here.

## Late reconnect in F1

The pre-fix 85 s run recorded `joins 2` and a receiver reconnect at ~78.8 s, 28.8 s after release;
the quality fell again and the run ended at q78. It is under the highest load of the set (cargo
avg 7.88, max 11). The step-down/recovery timings above use the valid 0–65.7 s segment; the
post-fix 70 s runs had **0 disconnects**. Treat the reconnect as a contended artifact, not a
controller step, but it is the one loose end a quiet-machine repeat should clear.

## Verdict

**The controller works under real congestion after the one-line hard-signal fix.** It steps down in
the first two 1 Hz samples (2–3 s wall), clamps at the q67 floor, recovers in the designed
10 s + 3 points/s (19.6 s from 67), does not flap at the boundary, and keeps the picture moving at a
lower quality. The measured cost of the dead band is ~5 % of frames at a rate where q71 is the best
fit; below the floor's own rate it still moves (47 fps at 45 Mbps) but cannot reach 60. L11's
"unmeasured under congestion" half is now measured; the remaining gap is audio and a quiet-machine
repeat. No product default, wire format or `PROTO_VERSION` changed.
