# ferrous-loudness-ffi

EBU R 128 / ITU-R BS.1770-4 loudness analysis and gain advice for Ferrous Studio, as a portable C ABI.

Pure DSP on caller-supplied PCM: no audio devices, no files, no clock, no resampling, no limiting.
It builds and tests on Linux and Windows alike. Dependencies are `serde`, `serde_json`, `anyhow`
and `log` only. **There is no DSP crate: the filters, the gating, the percentiles and the
oversampler are in `src/dsp.rs` and `src/analyzer.rs`, about 600 lines, so that any measurement can
be audited in the math and not in a dependency.**

## Exports (`include/ferrous_loudness.h`)

| Function | Purpose |
| --- | --- |
| `ferrous_loudness_abi_version()` | `0x0001_0000`. The shell refuses a mismatch. |
| `ferrous_loudness_version_string()` | Static string; do not free. |
| `ferrous_loudness_last_error()` | Thread-local message of the last failure; do not free. |
| `ferrous_loudness_string_free(s)` | Frees any string this library returned. Null allowed. |
| `ferrous_loudness_new(sample_rate, channels)` | 8000 to 192000 Hz, 1 to 8 channels. Null on failure. |
| `ferrous_loudness_push(h, interleaved, frames)` | Feeds interleaved `f32`. At most one second of frames per call. |
| `ferrous_loudness_finish_json(h, &out)` | The measurement so far. Non-destructive: pushing may continue. |
| `ferrous_loudness_advice_json(h, target_lufs, ceiling_dbtp, &out)` | Gain advice. Advisory only. |
| `ferrous_loudness_reset(h)` | Back to a fresh state; also clears the refusal after a caught panic. |
| `ferrous_loudness_free(h)` | Releases the analyzer. Null allowed. |

Codes: `OK 0`, `E_INVALID -1` (null handle or pointer, non-finite argument), `E_RANGE -3`,
`E_TOO_LARGE -7` (push over one second; nothing analysed), `E_PANIC -8` (caught panic; the analyzer
refuses calls until reset), `E_NO_DATA -9`, `E_LIMIT -10` (history full, about 58 hours).

Every export is wrapped in `catch_unwind`, null-checked, and bounded. Samples that are not finite
(NaN, +/-inf) are treated as 0 and counted in `non_finite_samples`. No NaN or infinity ever leaves
the library: a measurement that is undefined is JSON `null`.

### `finish_json`

```json
{"integrated_lufs":-22.993297,"lra_lu":0.0,"true_peak_dbtp":-23.0,
 "short_term_max_lufs":-22.99,"momentary_max_lufs":-22.99,
 "momentary_lufs":-22.99,"short_term_lufs":-22.99,
 "frames":960000,"non_finite_samples":0,"gated_blocks":197}
```

`momentary_lufs` and `short_term_lufs` are the live values of the most recent 400 ms and 3 s windows
(extras for a meter; the brief's eight fields are all present). Numbers are rounded to 1e-6.
`null` means: no gated block yet (integrated), under 3 s of audio (short term, LRA), under 400 ms
(momentary), nothing above -70 LUFS, or digital silence (true peak).

### `advice_json`

```json
{"gain_db":9.0,"predicted_lufs":-14.0,"predicted_true_peak_dbtp":-14.0,"limiter_needed":false,
 "warning":null,"integrated_lufs":-23.0,"true_peak_dbtp":-23.0,"target_lufs":-14.0,"ceiling_dbtp":-1.0}
```

With `wanted = target - integrated` and `peak` the measured true peak:

* `peak + wanted <= ceiling`: `gain_db = wanted`, `limiter_needed = false`.
* otherwise: `gain_db = ceiling - peak` (the peak lands on the ceiling),
  `predicted_lufs = integrated + gain_db` (below the target), `limiter_needed = true`, and `warning`
  says so. Reaching the target would need a limiter, which this crate does not provide.

Targets are the caller's. Typical values are **-14 LUFS (streaming), -16 LUFS (podcast) and -23 LUFS
(EBU R 128 broadcast)**, with a ceiling around -1 dBTP; they are **advisory only**, platforms
differ and change, and nothing here applies them. Accepted: target -70 to 0 LUFS, ceiling -40 to
+6 dBTP (`E_RANGE` outside, `E_INVALID` if not finite). `E_NO_DATA` until one gated block exists.

## Standard clauses implemented

| Part | Clause |
| --- | --- |
| K-weighting: pre-filter (high shelf) and RLB high-pass | ITU-R BS.1770-4, Annex 1, section 2, Tables 1 and 2 (the filters), with coefficients derived for any sample rate |
| Mean square, channel weights G_i, `L_K = -0.691 + 10 log10(sum G_i z_i)` | BS.1770-4 Annex 1, equation (1) and (2) (the `-0.691` is applied to the sum, so block loudness is in LKFS = LUFS) |
| 400 ms gating blocks, 75 % overlap | BS.1770-4 Annex 1, section 5 (the gating of "Algorithms to measure audio programme loudness") |
| Absolute gate -70 LUFS, relative gate -10 LU | BS.1770-4 Annex 1, section 5, equations (4) and (5); EBU R 128 |
| Momentary (400 ms) and short-term (3 s) | EBU R 128 and Tech 3341 (the definitions and the maxima) |
| Loudness range | EBU Tech 3342 (short-term values every 100 ms, -70 LUFS absolute gate, -20 LU relative gate, 10th to 95th percentile) |
| True peak, 4x oversampling | BS.1770-4 Annex 2 (4x for 48 kHz and below; the same factor is used at every rate here) |

## Filters, as formulas

Sample rate `fs`. Both stages are second-order sections evaluated in Transposed Direct Form II in
`f64`. The constants are the exact analogue-prototype parameters (to 15 digits) that reproduce the
published 48 kHz coefficients; the unit test `k_weighting_coefficients_at_48k_match_the_published_table`
compares every coefficient to 1e-9.

**Stage 1, pre-filter (high shelf).** `f0 = 1681.974450955533 Hz`, `G = 3.999843853973347 dB`,
`Q = 0.7071752369554196`.

```
K  = tan(pi * f0 / fs)
Vh = 10^(G / 20)
Vb = Vh^0.4996667741545416
a0 = 1 + K/Q + K^2
b0 = (Vh + Vb*K/Q + K^2) / a0
b1 = 2 * (K^2 - Vh)      / a0
b2 = (Vh - Vb*K/Q + K^2) / a0
a1 = 2 * (K^2 - 1)       / a0
a2 = (1 - K/Q + K^2)     / a0
```

At 48 kHz: `b = 1.53512485958697, -2.69169618940638, 1.19839281085285`,
`a = 1, -1.69065929318241, 0.73248077421585`.

**Stage 2, RLB weighting (high-pass).** `f0 = 38.13547087602444 Hz`, `Q = 0.5003270373238773`.

```
K  = tan(pi * f0 / fs)
a0 = 1 + K/Q + K^2
b  = 1, -2, 1                       (not scaled by a0)
a1 = 2 * (K^2 - 1) / a0
a2 = (1 - K/Q + K^2) / a0
```

At 48 kHz: `a = 1, -1.99004745483398, 0.99007225036621`.

Combined gain of the two stages at 1 kHz (computed from the formulas above):

| fs | 44.1 kHz | 48 kHz | 96 kHz |
| --- | --- | --- | --- |
| gain at 1 kHz | +0.7005 dB | +0.6977 dB | +0.6804 dB |

The `-0.691` offset is the nominal value of this gain, which is why a 1 kHz sine of mean square P
reads about `10 log10 P` LUFS. The difference is where the 0.007 LU at 48 kHz in the results below
comes from, and it is why the readings at 44.1 and 96 kHz differ by 0.003 and 0.017 LU: the
standard defines the filters at 48 kHz and says to derive them for other rates, and the derived
filters follow the same analogue prototype, so the digital gain at 1 kHz drifts slightly with the
rate (bilinear-transform warping). It is an audit-able consequence of the formulas, not a defect.

## Blocks, gating and loudness range

Per channel `i` the K-weighted signal `y_i` is squared and accumulated per **hop** of
`round(fs / 10)` samples (100 ms). A **gating block** is 4 consecutive hops: 400 ms with 75 % overlap,
one block per hop once 4 hops exist.

```
z_i  = mean over the block of y_i^2
L_b  = -0.691 + 10 log10( sum_i G_i * z_i )
```

Channel weights `G_i`: L, R, centre 1.0; surround channels 1.41 (+1.49 dB); LFE 0 (excluded).
Channels are interleaved in WAVE order by count: 1 mono; 2 L R; 3 L R C; 4 L R Ls Rs;
5 L R C Ls Rs; 6 L R C LFE Ls Rs; 7 L R C LFE Cs Ls Rs; 8 L R C LFE Ls Rs Lss Rss. One mono channel
reads 3.01 dB below the same signal on both of a stereo pair, as the standard implies.

**Integrated loudness.** Keep blocks with `L_b > -70`. Let `Gamma_r = -0.691 + 10 log10(mean of the
block energies kept) - 10`. Keep blocks with `L_b > Gamma_r` as well. Integrated loudness is
`-0.691 + 10 log10(mean energy of the doubly kept blocks)`; `gated_blocks` is their count.

**Short-term and momentary.** Momentary is the last block (400 ms). Short-term is the mean energy of
the last 30 hops (3 s), evaluated every hop. `*_max` are the maxima over the stream, ungated.

**Loudness range (Tech 3342).** Take the short-term values (every 100 ms from 3 s on). Drop those at or
below -70 LUFS. Take the mean energy of the rest, `-20 LU` below it is the relative gate; drop values at
or below that. LRA is the 95th minus the 10th percentile of the remaining values, in LU, with linear
interpolation between order statistics (Hyndman-Fan type 7). Tech 3342 does not fix the interpolation;
this choice matters only for a few hundredths of a LU on real programme material.

Note (checked by the tests, and as the specification says): short-term windows that straddle a level
change are real values and are kept. A step from loud to silence therefore contributes about 3 s of
intermediate values to LRA, which a short programme can show as a few LU.

## True peak

For each channel, a polyphase 4x interpolator, taps `h[j]`, `j = 0..47`, centre `j = 24`:

```
x = (j - 24) / 4
h[j] = sinc(x) * I0(beta * sqrt(1 - ((j - 24)/24)^2)) / I0(beta)      beta = 8
c[q][k] = h[4k + q]        q = 0..3 (phase), k = 0..11 (tap)
```

Phase 0 is the identity (`h[24] = 1`, the other taps are exact zeros of the sinc), so the original
samples are reproduced exactly. Phases 1 to 3 are normalised to unity DC gain. For each input sample
`x[n]` the value at `n - 6 + q/4`, `q = 1..3`, is `sum_k c[q][k] x[n-k]`; the peak is the largest
absolute value over all of them and over the samples. The 6-sample tail at the end of the stream is
included by running zeros through a copy (the live state is not changed). Result: `20 log10(peak)`
dBTP, `null` for silence. The peak is over all channels, including the LFE, unweighted.

The interpolation filter is the design choice that BS.1770-4 leaves open (Annex 2 gives the
structure, not the taps). Measured accuracy: a full-scale sine reads within 0.02 dB of 0 dBTP at every
phase tested up to 0.31 fs (15 kHz at 48 kHz); the sweep test holds +/-0.2 dB to 0.35 fs. Above
about 0.4 fs the 48-tap filter droops (-0.44 dB at 0.4 fs, 19.2 kHz at 48 kHz): the reading is then
low, never high. A signal that **starts** at full scale mid-cycle is a step, and any band-limited
interpolator overshoots a step (Gibbs); real material is not affected, the tests fade their tones in.

## Chunking semantics

* The analyzer processes **sample by sample**, so the result is **bit-identical for any cutting of the
  stream into pushes**: 1 frame, 7, 480, 19201 (longer than 400 ms), 48000 frames, or irregular
  sizes (tested: identical JSON text, not just within tolerance).
* A single push is at most `sample_rate` frames (one second). More returns `E_TOO_LARGE` and **no
  sample of that push is analysed**; split it and push again.
* `frames == 0` is a no-op. `finish_json` and `advice_json` never change the analysis.
* The odd sample rates (44.1 kHz and the like) use `round(fs / 10)` samples per hop, so a block is
  within 0.2 ms of 400 ms; the effect on a reading is far below 0.01 LU (tested: 44.1, 48 and 96 kHz
  agree within 0.05 LU).
* History is 10 values per second (blocks and short-term values) up to 2^21 each, about 58 hours.
  Beyond that `push` returns `E_LIMIT` and the caller reads the result and resets.

## What it deliberately does not do

* **No limiting.** `limiter_needed` reports; nothing is clipped or attenuated.
* **No resampling.** Any rate 8 to 192 kHz is analysed at its own rate; the caller converts if needed.
* **No file or device IO**, no clock, no threads. It measures the samples it is given.
* **No application of gain.** Advice is a number for a person to read.
* Not a certified meter: no Tech 3341 conformance suite files (they are not redistributed here), so
  the reference cases below are rebuilt synthetically.

## Measured results (from the test suite)

| Case | Expected | Measured |
| --- | --- | --- |
| 1 kHz stereo sine, -23 dBFS, 20 s (Tech 3341 case 1) | -23.0 +/- 0.1 LUFS | -22.9933 |
| same at -33 dBFS (case 2) | -33.0 +/- 0.1 | -32.9933 |
| 44.1 / 48 / 96 kHz, -23 dBFS | equal within 0.05 | -22.9905 / -22.9933 / -23.0106 |
| -72 dBFS signal | gated out | integrated `null`, `gated_blocks` 0 |
| 30 s at -23, then 30 s at -45 | -23 (quiet half gated) | -23.0149 over 300 blocks |
| 10 s -36, 60 s -23, 10 s -36 (case 3 style) | -23.0 +/- 0.1 | within tolerance |
| mono vs same level duplicated on stereo | 3.01 dB lower | 3.01 dB (+/- 0.01) |
| 5.1: surround vs front channel | +1.49 dB; LFE excluded | passes (+/- 0.01) |
| LRA, 30 s at -30 LUFS then 30 s at -20 LUFS | 10 LU | 10.0 |
| LRA, steady tone | 0 | < 0.05 |
| full-scale sine, true peak, phases and rates | 0 dBTP +/- 0.2 | worst -0.019 dB (15 kHz at 48 kHz) |
| 12 kHz at 45 degrees (sample peak -3.01 dBFS) | about 0 dBTP | -0.001 dBTP |

The 0.0067 LU offset at 48 kHz is exactly the filter's 1 kHz gain, 0.6977 dB, against the
nominal 0.691 (see "Filters, as formulas"); at 44.1 kHz the same arithmetic gives
`-23 + 0.7005 - 0.691 = -22.9905` and at 96 kHz `-23 + 0.6804 - 0.691 = -23.0106`, which are the
measured values. The coefficients themselves match the published 48 kHz table to 1e-9.

## Qt / engine recipe

The engine mixer produces interleaved stereo `f32` at 48 kHz in **10 ms chunks (480 frames)**; that is
the natural push size.

1. Create one analyzer per measured bus: `ferrous_loudness_new(48000, 2)`.
2. **Feed it from one place.** The mixer's `subscribe_track` feed (or the master bus) calls
   `ferrous_loudness_push` per chunk, on the audio-adjacent thread; the call takes a mutex, is
   allocation-free after warm-up, and costs a few microseconds per chunk.
3. **The meter-consumer rule still applies.** Level taps in the engine are destructive reads, so the
   Qt shell reads meters from **one** consumer, once per UI timer tick, through the single snapshot
   (`ferrous_audio_snapshot`). Do the same here: one component owns the analyzer handle and calls
   `finish_json` **once per UI tick** (for example 10 to 20 Hz) and fans the parsed values out to the
   widgets. Widgets do not call into the library.
4. `finish_json` is a non-destructive snapshot, so a UI tick never disturbs the measurement.
5. **Advice is only shown, never applied.** A "suggest gain" button calls `advice_json` with the
   user's chosen target and ceiling and shows `gain_db`, the predicted values and `warning`. Any
   change to a fader or a limiter happens only after the user accepts it.
6. `ferrous_loudness_reset` when the user starts a new measurement (new take, new programme).

## Header and tests

Regenerate the header (from this crate's directory):

```
cbindgen --config cbindgen.toml --crate ferrous-loudness-ffi --output include/ferrous_loudness.h
```

Run, from the workspace root:

```
cargo test   -p ferrous-loudness-ffi
cargo clippy -p ferrous-loudness-ffi --all-targets -- -D warnings
cargo fmt    -p ferrous-loudness-ffi -- --check
```

The unit tests (`src/tests.rs`, 28 including the error module) run in about 30 s in a debug build
because they analyse minutes of synthetic audio at several rates. `tests/header.rs` compiles
`tests/header/smoke.c` as C11 and `smoke.cpp` as C++17 (`-Wall -Wextra -Wpedantic -Werror`),
links the library and runs them; both print `smoke test ok`. On Windows run `tests\header\check.bat`
from a Developer Command Prompt (MSVC equivalent).

## Packaging note

The crate builds `ferrous_loudness_ffi.dll` (cdylib), a static library and an rlib. To ship it, the
Qt packaging script needs `-p ferrous-loudness-ffi` in its cargo build line and the DLL copied and
asserted next to the others, as for the other FFI DLLs. This change does not touch `tools/`.
