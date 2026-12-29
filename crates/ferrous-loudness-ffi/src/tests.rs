//! Loudness FFI tests: loudness measurement and normalization.
//!
//! These tests verify the loudness measurement system: ITU-R BS.1770 loudness,
//! true peak detection, and normalization. Agents working on audio loudness
//! should read this first.

use std::f64::consts::PI;
use std::ffi::{c_char, CStr};

use serde_json::Value;

use crate::analyzer::{Analyzer, MAX_HISTORY};
use crate::dsp::{highpass, interpolator, shelf, TruePeak};
use crate::*;

// ---- helpers ---------------------------------------------------------------------------------

fn take(out: *mut c_char) -> String {
    assert!(!out.is_null());
    // SAFETY: produced by the library under test.
    let s = unsafe { CStr::from_ptr(out) }.to_str().unwrap().to_string();
    unsafe { ferrous_loudness_string_free(out) };
    s
}

fn last_error() -> String {
    let p = ferrous_loudness_last_error();
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

/// An analyzer behind the C ABI, freed on drop.
struct Meter(*mut FerrousLoudness, u32, usize);

impl Meter {
    fn new(fs: u32, ch: u32) -> Self {
        let h = ferrous_loudness_new(fs, ch);
        assert!(!h.is_null(), "{}", last_error());
        Meter(h, fs, ch as usize)
    }

    /// Pushes in pieces of at most `piece` frames.
    fn push_in(&self, pcm: &[f32], piece: usize) -> i32 {
        for chunk in pcm.chunks(piece * self.2) {
            let code = unsafe {
                ferrous_loudness_push(self.0, chunk.as_ptr(), (chunk.len() / self.2) as u32)
            };
            if code != 0 {
                return code;
            }
        }
        0
    }

    /// Pushes as the mixer does: 10 ms chunks.
    fn push(&self, pcm: &[f32]) {
        assert_eq!(
            self.push_in(pcm, self.1 as usize / 100),
            0,
            "{}",
            last_error()
        );
    }

    fn json(&self) -> Value {
        let mut out = std::ptr::null_mut();
        assert_eq!(unsafe { ferrous_loudness_finish_json(self.0, &mut out) }, 0);
        serde_json::from_str(&take(out)).unwrap()
    }

    fn text(&self) -> String {
        let mut out = std::ptr::null_mut();
        assert_eq!(unsafe { ferrous_loudness_finish_json(self.0, &mut out) }, 0);
        take(out)
    }

    fn advice(&self, target: f64, ceiling: f64) -> (i32, Option<Value>) {
        let mut out = std::ptr::null_mut();
        let code = unsafe { ferrous_loudness_advice_json(self.0, target, ceiling, &mut out) };
        (
            code,
            (!out.is_null()).then(|| serde_json::from_str(&take(out)).unwrap()),
        )
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        unsafe { ferrous_loudness_free(self.0) };
    }
}

fn db(x: f64) -> f64 {
    10f64.powf(x / 20.0)
}

/// `secs` of a sine of `freq` Hz, peak `level_dbfs`, on every one of `ch` channels (dual mono when
/// `ch` is 2), starting at phase `phase` radians.
fn sine(fs: u32, ch: usize, freq: f64, level_dbfs: f64, secs: f64, phase: f64) -> Vec<f32> {
    let n = (secs * fs as f64).round() as usize;
    let a = db(level_dbfs);
    let mut v = Vec::with_capacity(n * ch);
    for i in 0..n {
        let s = (a * (2.0 * PI * freq * i as f64 / fs as f64 + phase).sin()) as f32;
        for _ in 0..ch {
            v.push(s);
        }
    }
    v
}

/// Raised-cosine fade over the first and last 20 ms. A tone that starts at full scale mid-cycle is
/// a step, and any band-limited interpolator overshoots a step (Gibbs); the peak tests measure the
/// tone, not the click.
fn faded(mut pcm: Vec<f32>, fs: u32, ch: usize) -> Vec<f32> {
    let n = fs as usize / 50;
    let frames = pcm.len() / ch;
    for i in 0..n {
        let g = (0.5 - 0.5 * (PI * i as f64 / n as f64).cos()) as f32;
        for c in 0..ch {
            pcm[i * ch + c] *= g;
            pcm[(frames - 1 - i) * ch + c] *= g;
        }
    }
    pcm
}

fn f(v: &Value, k: &str) -> f64 {
    v[k].as_f64()
        .unwrap_or_else(|| panic!("{k} is not a number: {v}"))
}

fn near(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol, "{a} vs {b} (tol {tol})");
}

fn measure(fs: u32, ch: u32, pcm: &[f32]) -> Value {
    let m = Meter::new(fs, ch);
    m.push(pcm);
    m.json()
}

// ---- the filters, against the standard -------------------------------------------------------

#[test]
fn k_weighting_coefficients_at_48k_match_the_published_table() {
    let (s, h) = (shelf(48000.0), highpass(48000.0));
    // ITU-R BS.1770-4 Table 1 (pre-filter) and Table 2 (RLB), 48 kHz.
    near(s.b0, 1.53512485958697, 1e-9);
    near(s.b1, -2.69169618940638, 1e-9);
    near(s.b2, 1.19839281085285, 1e-9);
    near(s.a1, -1.69065929318241, 1e-9);
    near(s.a2, 0.73248077421585, 1e-9);
    assert_eq!((h.b0, h.b1, h.b2), (1.0, -2.0, 1.0));
    near(h.a1, -1.99004745483398, 1e-9);
    near(h.a2, 0.99007225036621, 1e-9);
}

#[test]
fn k_weighting_gain_is_what_the_standard_implies() {
    // At 1 kHz the combined gain is about +0.69 dB (0.7005, 0.6977, 0.6804 at 44.1/48/96 kHz): the
    // -0.691 offset of the loudness formula cancels it to within 0.02 dB. The README tabulates it.
    for fs in [44100.0, 48000.0, 96000.0] {
        let (s, h) = (shelf(fs), highpass(fs));
        let g = |hz: f64| 20.0 * (s.gain_at(hz, fs) * h.gain_at(hz, fs)).log10();
        near(g(1000.0), 0.691, 0.02);
        // The shelf adds about +4 dB at high frequencies, and the high-pass removes the lows.
        near(g(10000.0), 4.0, 0.3);
        assert!(g(20.0) < -8.0, "{}", g(20.0));
    }
}

#[test]
fn the_interpolator_is_an_identity_on_original_samples_and_unity_at_dc() {
    let c = interpolator();
    assert_eq!(c[0].iter().filter(|x| **x != 0.0).count(), 1);
    assert_eq!(c[0][6], 1.0);
    for (q, branch) in c.iter().enumerate() {
        near(branch.iter().sum::<f64>(), 1.0, 1e-12);
        assert!(q == 0 || branch.iter().all(|x| x.abs() < 1.0));
    }
}

// ---- the EBU Tech 3341 cases that can be built in pure Rust ----------------------------------

#[test]
fn case_1_a_stereo_1khz_sine_at_minus_23_dbfs_reads_minus_23() {
    let r = measure(48000, 2, &sine(48000, 2, 1000.0, -23.0, 20.0, 0.0));
    println!(
        "case 1: integrated {} LUFS, gated blocks {}",
        r["integrated_lufs"], r["gated_blocks"]
    );
    near(f(&r, "integrated_lufs"), -23.0, 0.1);
    near(f(&r, "momentary_max_lufs"), -23.0, 0.1);
    near(f(&r, "short_term_max_lufs"), -23.0, 0.1);
    assert!(f(&r, "lra_lu") < 0.1);
    assert_eq!(r["non_finite_samples"], 0);
    assert_eq!(r["frames"], 48000 * 20);
}

#[test]
fn case_2_the_same_sine_at_minus_33_dbfs_reads_minus_33() {
    let r = measure(48000, 2, &sine(48000, 2, 1000.0, -33.0, 20.0, 0.0));
    println!("case 2: integrated {} LUFS", r["integrated_lufs"]);
    near(f(&r, "integrated_lufs"), -33.0, 0.1);
}

#[test]
fn the_absolute_gate_removes_a_signal_below_minus_70_lufs() {
    let r = measure(48000, 2, &sine(48000, 2, 1000.0, -72.0, 10.0, 0.0));
    assert_eq!(r["integrated_lufs"], Value::Null);
    assert_eq!(r["gated_blocks"], 0);
    // It was measured, just not integrated: the ungated maxima still see it.
    near(f(&r, "momentary_max_lufs"), -72.0, 0.1);
    // A signal just above the gate is kept.
    let r = measure(48000, 2, &sine(48000, 2, 1000.0, -69.0, 10.0, 0.0));
    near(f(&r, "integrated_lufs"), -69.0, 0.1);
}

#[test]
fn the_relative_gate_drops_the_quiet_part_of_a_programme() {
    // 30 s at -23 then 30 s at -45: the mean of the blocks is about -26, the gate -36, so -45 goes.
    let mut pcm = sine(48000, 2, 1000.0, -23.0, 30.0, 0.0);
    pcm.extend(sine(48000, 2, 1000.0, -45.0, 30.0, 0.0));
    let r = measure(48000, 2, &pcm);
    println!(
        "relative gate: integrated {} LUFS over {} blocks",
        r["integrated_lufs"], r["gated_blocks"]
    );
    near(f(&r, "integrated_lufs"), -23.0, 0.1);
    // Roughly the loud half of the 10 Hz blocks.
    let kept = r["gated_blocks"].as_u64().unwrap();
    assert!((290..=300).contains(&kept), "{kept}");
    // A 10 s quiet lead-in and tail around a loud middle: Tech 3341 case 3.
    let mut pcm = sine(48000, 2, 1000.0, -36.0, 10.0, 0.0);
    pcm.extend(sine(48000, 2, 1000.0, -23.0, 60.0, 0.0));
    pcm.extend(sine(48000, 2, 1000.0, -36.0, 10.0, 0.0));
    near(f(&measure(48000, 2, &pcm), "integrated_lufs"), -23.0, 0.1);
}

#[test]
fn a_single_channel_reads_3db_lower_than_the_same_level_duplicated() {
    let mono = measure(48000, 1, &sine(48000, 1, 1000.0, -23.0, 10.0, 0.0));
    let dual = measure(48000, 2, &sine(48000, 2, 1000.0, -23.0, 10.0, 0.0));
    near(
        f(&dual, "integrated_lufs") - f(&mono, "integrated_lufs"),
        3.0103,
        0.01,
    );
    near(f(&mono, "integrated_lufs"), -26.0, 0.1);
}

#[test]
fn surround_weighting_follows_the_standard() {
    // 5.1 (L R C LFE Ls Rs): a sine on one channel at a time, -23 dBFS.
    let one = |ch: usize| {
        let mono = sine(48000, 1, 1000.0, -23.0, 10.0, 0.0);
        let mut pcm = Vec::with_capacity(mono.len() * 6);
        for s in mono {
            for c in 0..6 {
                pcm.push(if c == ch { s } else { 0.0 });
            }
        }
        measure(48000, 6, &pcm)
    };
    let (l, c, lfe, ls) = (one(0), one(2), one(3), one(4));
    near(f(&l, "integrated_lufs"), f(&c, "integrated_lufs"), 1e-9);
    near(
        f(&ls, "integrated_lufs") - f(&l, "integrated_lufs"),
        1.4922,
        0.01,
    ); // 10 log10(1.41)
    assert_eq!(
        lfe["integrated_lufs"],
        Value::Null,
        "the LFE channel is excluded"
    );
    assert_eq!(lfe["momentary_max_lufs"], Value::Null);
    assert!(
        f(&lfe, "true_peak_dbtp") < -22.0,
        "but its peak is still measured"
    );
}

#[test]
fn sample_rates_agree() {
    let at = |fs| {
        f(
            &measure(fs, 2, &sine(fs, 2, 1000.0, -23.0, 20.0, 0.0)),
            "integrated_lufs",
        )
    };
    let (a, b, c) = (at(44100), at(48000), at(96000));
    println!("44.1 kHz {a}, 48 kHz {b}, 96 kHz {c}");
    near(a, b, 0.05);
    near(c, b, 0.05);
    near(a, -23.0, 0.1);
    // Programme material at the edges of the range.
    for fs in [8000, 16000, 22050, 32000, 88200, 176400, 192000] {
        near(at(fs), -23.0, 0.1);
    }
    // Pink-ish content (two tones) agrees across rates too.
    let two = |fs: u32| {
        let a = sine(fs, 2, 440.0, -26.0, 20.0, 0.0);
        let b = sine(fs, 2, 3000.0, -29.0, 20.0, 1.0);
        let pcm: Vec<f32> = a.iter().zip(&b).map(|(x, y)| x + y).collect();
        f(&measure(fs, 2, &pcm), "integrated_lufs")
    };
    near(two(44100), two(48000), 0.05);
    near(two(96000), two(48000), 0.05);
}

// ---- chunking --------------------------------------------------------------------------------

fn programme() -> Vec<f32> {
    // 12 s: noise-like (deterministic) stereo with a loud middle and a 1 s gap.
    let fs = 48000;
    let mut x: u32 = 12345;
    let mut v = Vec::new();
    for i in 0..12 * fs {
        let t = i as f64 / fs as f64;
        let env = if (5.0..6.0).contains(&t) {
            0.0
        } else if (6.0..9.0).contains(&t) {
            0.5
        } else {
            0.1
        };
        for ch in 0..2 {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            let n = (x >> 8) as f64 / (1u32 << 24) as f64 - 0.5;
            v.push(
                (env * (0.8 * n + 0.4 * (2.0 * PI * (200.0 + 300.0 * ch as f64) * t).sin())) as f32,
            );
        }
    }
    v
}

#[test]
fn chunking_never_changes_the_result() {
    let pcm = programme();
    let whole = {
        let m = Meter::new(48000, 2);
        assert_eq!(m.push_in(&pcm, 48000), 0); // as large as a push may be: one second
        m.text()
    };
    for piece in [480, 1, 7, 333, 4800, 19201, 24000, 48000] {
        let m = Meter::new(48000, 2);
        assert_eq!(m.push_in(&pcm, piece), 0);
        assert_eq!(m.text(), whole, "pieces of {piece} frames");
    }
    // Irregular sizes, including 1 frame and more than 400 ms (19200 frames).
    let m = Meter::new(48000, 2);
    let mut rest = &pcm[..];
    for (k, size) in [1usize, 2, 3, 47999, 1, 480, 19300, 5, 960, 30001, 1, 24000]
        .iter()
        .cycle()
        .enumerate()
    {
        if rest.is_empty() {
            break;
        }
        let n = (*size + k % 3).min(rest.len() / 2);
        assert_eq!(m.push_in(&rest[..n * 2], n.max(1)), 0);
        rest = &rest[n * 2..];
    }
    assert_eq!(m.text(), whole);
    let r: Value = serde_json::from_str(&whole).unwrap();
    println!("programme: {r}");
    assert!(f(&r, "lra_lu") > 1.0);
}

#[test]
fn finishing_does_not_stop_the_analysis() {
    let pcm = programme();
    let (a, b) = pcm.split_at(pcm.len() / 2);
    let m = Meter::new(48000, 2);
    m.push(a);
    let mid = m.text();
    assert_eq!(m.text(), mid, "reading is repeatable");
    m.push(b);
    let whole = Meter::new(48000, 2);
    whole.push(&pcm);
    assert_eq!(m.text(), whole.text());
}

// ---- true peak -------------------------------------------------------------------------------

#[test]
fn true_peak_of_a_full_scale_sine_is_the_analytic_value() {
    // The analytic peak of a full-scale sine is exactly 0 dBTP whatever its phase.
    let mut worst: f64 = 0.0;
    for (fs, freq, phase) in [
        (48000, 1000.0, 0.0),
        (48000, 1000.0, 1.0),
        (48000, 12000.0, PI / 4.0), // every sample at +-0.7071: the sample peak is -3.01 dBFS
        (48000, 15000.0, 0.3),
        (48000, 997.0, 0.5),
        (44100, 11025.0, PI / 4.0),
        (96000, 24000.0, PI / 4.0),
        (96000, 1000.0, 0.7),
    ] {
        let r = measure(fs, 2, &faded(sine(fs, 2, freq, 0.0, 2.0, phase), fs, 2));
        let tp = f(&r, "true_peak_dbtp");
        println!("true peak {freq} Hz @ {fs} phase {phase:.2}: {tp:+.4} dBTP");
        worst = worst.max(tp.abs());
        near(tp, 0.0, 0.2);
    }
    println!("worst deviation {worst:.4} dB");
    // And at other levels the peak tracks the level.
    for level in [-1.0, -6.0, -20.0, -40.0] {
        let tp = f(
            &measure(48000, 1, &sine(48000, 1, 12000.0, level, 1.0, PI / 4.0)),
            "true_peak_dbtp",
        );
        near(tp, level, 0.2);
    }
}

#[test]
fn true_peak_sees_what_the_samples_miss() {
    // 12 kHz at 45 degrees: all samples are +-0.7071, so the sample peak is -3.01 dBFS.
    let pcm = sine(48000, 1, 12000.0, 0.0, 1.0, PI / 4.0);
    let sample_peak = pcm.iter().fold(0f32, |m, s| m.max(s.abs()));
    near(20.0 * (sample_peak as f64).log10(), -3.01, 0.01);
    let tp = f(&measure(48000, 1, &faded(pcm, 48000, 1)), "true_peak_dbtp");
    assert!(tp > -0.2 && tp < 0.2, "{tp}");
    // The channel with the larger peak wins.
    let mut st = Vec::new();
    for s in sine(48000, 1, 1000.0, -20.0, 1.0, 0.0) {
        st.push(s);
        st.push(s * 0.1);
    }
    near(f(&measure(48000, 2, &st), "true_peak_dbtp"), -20.0, 0.2);
    // Silence has no peak (null, never -inf).
    assert_eq!(
        measure(48000, 2, &vec![0.0; 96000])["true_peak_dbtp"],
        Value::Null
    );
    // A lone full-scale sample is its own peak, at the very end of the stream too.
    let mut tail = vec![0.0f32; 4800];
    *tail.last_mut().unwrap() = 1.0;
    let tp = f(&measure(48000, 1, &tail), "true_peak_dbtp");
    assert!(tp >= -0.001, "{tp}");
    // The interpolation tail is included but does not change the state.
    let mut t = TruePeak::new();
    t.push(1.0);
    assert_eq!(t.peak, 1.0);
    assert!(t.peak_with_tail() >= 1.0);
    assert_eq!(t.peak, 1.0);
}

#[test]
fn the_interpolator_is_flat_across_the_audio_band() {
    // The oversampled peak of a full-scale sine, over eight phases, never reads more than 0.2 dB
    // low up to 0.35 fs (16.8 kHz at 48 kHz) and never more than 0.2 dB high anywhere in the band.
    // Above that the 48-tap filter droops (about -0.4 dB at 0.4 fs); the README says so.
    for k in 1..=35 {
        let hz = 48000.0 * 0.01 * k as f64;
        let mut worst = 0.0f64;
        for p in 0..8 {
            let phase = p as f64 * PI / 8.0;
            let r = measure(
                48000,
                1,
                &faded(sine(48000, 1, hz, 0.0, 0.3, phase), 48000, 1),
            );
            worst = worst.min(f(&r, "true_peak_dbtp"));
        }
        assert!(worst > -0.2, "{hz} Hz: {worst}");
        assert!(worst < 0.2, "{hz} Hz: {worst}");
    }
}

// ---- loudness range --------------------------------------------------------------------------

#[test]
fn loudness_range_of_a_two_level_signal_is_the_spread() {
    // 30 s at -30 LUFS, 30 s at -20 LUFS: the 10th percentile sits in the first level, the 95th in
    // the second, so LRA is the 10 LU between them (the transition windows lie between).
    let mut pcm = sine(48000, 2, 1000.0, -30.0, 30.0, 0.0);
    pcm.extend(sine(48000, 2, 1000.0, -20.0, 30.0, 0.0));
    let r = measure(48000, 2, &pcm);
    println!(
        "two levels: LRA {} LU, integrated {} LUFS",
        r["lra_lu"], r["integrated_lufs"]
    );
    near(f(&r, "lra_lu"), 10.0, 0.2);
    // Steady signal: no range. Three levels 6 LU apart: 12 LU.
    near(
        f(
            &measure(48000, 2, &sine(48000, 2, 1000.0, -23.0, 30.0, 0.0)),
            "lra_lu",
        ),
        0.0,
        0.05,
    );
    let mut pcm = sine(48000, 2, 1000.0, -35.0, 20.0, 0.0);
    pcm.extend(sine(48000, 2, 1000.0, -29.0, 20.0, 0.0));
    pcm.extend(sine(48000, 2, 1000.0, -23.0, 20.0, 0.0));
    near(f(&measure(48000, 2, &pcm), "lra_lu"), 12.0, 0.3);
}

#[test]
fn loudness_range_gates_silence_and_needs_three_seconds() {
    // A quiet section 25 LU under the loud one is cut by the -20 LU relative gate.
    let mut pcm = sine(48000, 2, 1000.0, -20.0, 120.0, 0.0);
    pcm.extend(sine(48000, 2, 1000.0, -45.0, 30.0, 0.0));
    near(f(&measure(48000, 2, &pcm), "lra_lu"), 0.0, 0.3);
    // Silence is gated out absolutely. (The 3 s windows straddling the edge are real short-term
    // values, so the tone must be long enough that they stay under the 10 % the percentile skips.)
    let mut pcm = sine(48000, 2, 1000.0, -23.0, 120.0, 0.0);
    pcm.extend(vec![0.0; 2 * 48000 * 20]);
    near(f(&measure(48000, 2, &pcm), "lra_lu"), 0.0, 0.3);
    // Under 3 s there is no short-term value at all.
    let r = measure(48000, 2, &sine(48000, 2, 1000.0, -23.0, 2.9, 0.0));
    assert_eq!(r["lra_lu"], Value::Null);
    assert_eq!(r["short_term_max_lufs"], Value::Null);
    assert_eq!(r["short_term_lufs"], Value::Null);
    assert!(r["integrated_lufs"].is_number());
}

// ---- momentary and short-term ----------------------------------------------------------------

#[test]
fn momentary_and_short_term_follow_a_step() {
    // 5 s at -33, then 5 s at -23: after the step the 400 ms window reaches -23 quickly and the 3 s
    // window slowly; the maxima are the loud level, the live values at the end too.
    let mut pcm = sine(48000, 2, 1000.0, -33.0, 5.0, 0.0);
    pcm.extend(sine(48000, 2, 1000.0, -23.0, 5.0, 0.0));
    let r = measure(48000, 2, &pcm);
    near(f(&r, "momentary_max_lufs"), -23.0, 0.1);
    near(f(&r, "short_term_max_lufs"), -23.0, 0.1);
    near(f(&r, "momentary_lufs"), -23.0, 0.1);
    near(f(&r, "short_term_lufs"), -23.0, 0.1);
    // Mid-step the short-term value is still between the levels.
    let m = Meter::new(48000, 2);
    m.push(&pcm[..2 * 48000 * 6]);
    let s = f(&m.json(), "short_term_lufs");
    assert!(s > -33.0 && s < -23.0, "{s}");
    near(f(&m.json(), "momentary_lufs"), -23.0, 0.1);
    // Before 400 ms there is nothing to report.
    let short = measure(48000, 2, &sine(48000, 2, 1000.0, -23.0, 0.39, 0.0));
    assert_eq!(short["momentary_lufs"], Value::Null);
    assert_eq!(short["integrated_lufs"], Value::Null);
}

// ---- non-finite input, reset, errors -----------------------------------------------------------

#[test]
fn non_finite_samples_are_counted_and_do_not_poison_the_result() {
    let clean = sine(48000, 2, 1000.0, -23.0, 10.0, 0.0);
    let mut dirty = clean.clone();
    let bad = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::from_bits(0x7fc0_0001),
        -f32::NAN,
    ];
    let mut n = 0;
    for (i, s) in dirty.iter_mut().enumerate() {
        if i % 1000 == 7 {
            *s = bad[n % bad.len()];
            n += 1;
        }
    }
    let m = Meter::new(48000, 2);
    m.push(&dirty);
    let r = m.json();
    assert_eq!(r["non_finite_samples"], n as u64);
    // The same as if those samples had been zeros.
    let mut zeroed = clean;
    for (i, s) in zeroed.iter_mut().enumerate() {
        if i % 1000 == 7 {
            *s = 0.0;
        }
    }
    assert_eq!(
        r.to_string(),
        measure(48000, 2, &zeroed).to_string().replace(
            "\"non_finite_samples\":0",
            &format!("\"non_finite_samples\":{n}")
        )
    );
    // Nothing non-finite comes out, and the text is valid JSON.
    let text = m.text();
    assert!(
        !text.contains("NaN") && !text.contains("inf") && !text.contains("Infinity"),
        "{text}"
    );
    near(f(&r, "integrated_lufs"), -23.0, 0.1);
    // All-NaN input is silence.
    let all = measure(48000, 2, &vec![f32::NAN; 96000]);
    assert_eq!(all["non_finite_samples"], 96000);
    assert_eq!(all["integrated_lufs"], Value::Null);
    assert_eq!(all["true_peak_dbtp"], Value::Null);
    // Huge finite samples stay finite.
    let loud = measure(48000, 2, &vec![f32::MAX; 96000]);
    for k in ["integrated_lufs", "true_peak_dbtp", "momentary_max_lufs"] {
        assert!(loud[k].is_number(), "{k}: {loud}");
    }
}

#[test]
fn reset_returns_to_a_fresh_state() {
    let fresh = Meter::new(48000, 2).text();
    let m = Meter::new(48000, 2);
    m.push(&programme());
    assert_ne!(m.text(), fresh);
    assert_eq!(unsafe { ferrous_loudness_reset(m.0) }, 0);
    assert_eq!(m.text(), fresh);
    // And it measures the next programme as if new.
    m.push(&sine(48000, 2, 1000.0, -23.0, 10.0, 0.0));
    assert_eq!(
        m.text(),
        measure(48000, 2, &sine(48000, 2, 1000.0, -23.0, 10.0, 0.0))
            .to_string()
            .as_str()
            .to_owned()
            .replace(' ', "")
    );
}

#[test]
fn bad_arguments_are_errors_not_crashes() {
    // new
    for (fs, ch) in [
        (7999, 2),
        (192001, 2),
        (48000, 0),
        (48000, 9),
        (0, 0),
        (u32::MAX, u32::MAX),
    ] {
        assert!(ferrous_loudness_new(fs, ch).is_null(), "{fs} Hz {ch} ch");
        assert!(last_error().contains("outside"), "{}", last_error());
    }
    for (fs, ch) in [(8000, 1), (192000, 8), (48000, 2)] {
        let h = ferrous_loudness_new(fs, ch);
        assert!(!h.is_null());
        unsafe { ferrous_loudness_free(h) };
    }
    let m = Meter::new(48000, 2);
    let one = [0.0f32; 2];
    unsafe {
        let np: *const FerrousLoudness = std::ptr::null();
        assert_eq!(
            ferrous_loudness_push(np, one.as_ptr(), 1),
            FERROUS_LOUDNESS_E_INVALID
        );
        assert_eq!(
            ferrous_loudness_push(m.0, std::ptr::null(), 1),
            FERROUS_LOUDNESS_E_INVALID
        );
        assert_eq!(
            ferrous_loudness_push(m.0, std::ptr::null(), 0),
            0,
            "no frames is a no-op"
        );
        // One second is the most a push may carry.
        let big = vec![0.0f32; 2 * 48001];
        assert_eq!(
            ferrous_loudness_push(m.0, big.as_ptr(), 48001),
            FERROUS_LOUDNESS_E_TOO_LARGE
        );
        assert!(last_error().contains("one second"));
        assert_eq!(m.json()["frames"], 0, "nothing was analysed");
        assert_eq!(ferrous_loudness_push(m.0, big.as_ptr(), 48000), 0);
        assert_eq!(
            ferrous_loudness_push(m.0, big.as_ptr(), u32::MAX),
            FERROUS_LOUDNESS_E_TOO_LARGE
        );
        let mut out = std::ptr::null_mut();
        assert_eq!(
            ferrous_loudness_finish_json(np, &mut out),
            FERROUS_LOUDNESS_E_INVALID
        );
        assert_eq!(
            ferrous_loudness_finish_json(m.0, std::ptr::null_mut()),
            FERROUS_LOUDNESS_E_INVALID
        );
        assert_eq!(
            ferrous_loudness_advice_json(np, -23.0, -1.0, &mut out),
            FERROUS_LOUDNESS_E_INVALID
        );
        assert_eq!(
            ferrous_loudness_advice_json(m.0, -23.0, -1.0, std::ptr::null_mut()),
            FERROUS_LOUDNESS_E_INVALID
        );
        assert_eq!(ferrous_loudness_reset(np), FERROUS_LOUDNESS_E_INVALID);
        ferrous_loudness_free(std::ptr::null_mut());
        ferrous_loudness_string_free(std::ptr::null_mut());
        assert!(out.is_null());
    }
    assert_eq!(ferrous_loudness_abi_version(), FERROUS_LOUDNESS_ABI_VERSION);
    let v = unsafe { CStr::from_ptr(ferrous_loudness_version_string()) }
        .to_str()
        .unwrap();
    assert!(v.starts_with("ferrous-loudness-ffi "));
}

#[test]
fn the_history_is_bounded() {
    // Not by pushing 58 hours: fill the analyzer's vectors through its own API with silence.
    let mut a = Analyzer::new(8000, 1).unwrap();
    let hop = a.hop_frames();
    let second = vec![0.0f32; 8000];
    let mut stopped = false;
    for _ in 0..(MAX_HISTORY / 10 + 100) {
        if a.push(&second).is_err() {
            stopped = true;
            break;
        }
    }
    assert!(
        stopped,
        "the analyzer must refuse to grow without bound (hop {hop})"
    );
}

// ---- advice ----------------------------------------------------------------------------------

#[test]
fn advice_reaches_the_target_when_the_peak_allows() {
    let m = Meter::new(48000, 2);
    m.push(&sine(48000, 2, 1000.0, -23.0, 20.0, 0.0));
    let (code, v) = m.advice(-14.0, -1.0);
    assert_eq!(code, 0);
    let v = v.unwrap();
    near(f(&v, "gain_db"), 9.0, 0.1);
    near(f(&v, "predicted_lufs"), -14.0, 1e-6);
    near(
        f(&v, "predicted_true_peak_dbtp"),
        -23.0 + f(&v, "gain_db"),
        0.2,
    );
    assert_eq!(v["limiter_needed"], false);
    assert_eq!(v["warning"], Value::Null);
    // Cutting is always possible.
    let (_, v) = m.advice(-30.0, -1.0);
    near(f(&v.unwrap(), "gain_db"), -7.0, 0.1);
    for target in [-14.0, -16.0, -23.0] {
        let (code, v) = m.advice(target, -1.0);
        assert_eq!(code, 0);
        near(f(&v.unwrap(), "predicted_lufs"), target, 1e-6);
    }
}

#[test]
fn advice_limits_the_gain_and_says_a_limiter_is_needed() {
    // A quiet bed with one full-scale click: loudness -33, true peak 0 dBTP.
    let mut pcm = sine(48000, 2, 1000.0, -33.0, 20.0, 0.0);
    for c in 0..2 {
        pcm[2 * 48000 * 10 + c] = 1.0;
    }
    let m = Meter::new(48000, 2);
    m.push(&pcm);
    let r = m.json();
    assert!(f(&r, "true_peak_dbtp") > -0.5);
    let (code, v) = m.advice(-14.0, -1.0);
    assert_eq!(code, 0);
    let v = v.unwrap();
    assert_eq!(v["limiter_needed"], true);
    let gain = f(&v, "gain_db");
    near(f(&v, "predicted_true_peak_dbtp"), -1.0, 1e-5);
    near(gain, -1.0 - f(&r, "true_peak_dbtp"), 1e-5);
    assert!(f(&v, "predicted_lufs") < -14.0);
    let w = v["warning"].as_str().unwrap();
    assert!(w.contains("limiter") && w.contains("-14.0"), "{w}");
    // A higher ceiling lets more gain through.
    let (_, v2) = m.advice(-14.0, 3.0);
    assert!(f(&v2.unwrap(), "gain_db") > gain);
}

#[test]
fn advice_rejects_bad_targets_and_empty_analyzers() {
    let m = Meter::new(48000, 2);
    assert_eq!(
        m.advice(-14.0, -1.0).0,
        FERROUS_LOUDNESS_E_NO_DATA,
        "nothing measured yet"
    );
    m.push(&sine(48000, 2, 1000.0, -23.0, 2.0, 0.0));
    assert_eq!(m.advice(-14.0, -1.0).0, 0);
    for (t, c, code) in [
        (f64::NAN, -1.0, FERROUS_LOUDNESS_E_INVALID),
        (-14.0, f64::INFINITY, FERROUS_LOUDNESS_E_INVALID),
        (-14.0, f64::NAN, FERROUS_LOUDNESS_E_INVALID),
        (-71.0, -1.0, FERROUS_LOUDNESS_E_RANGE),
        (0.5, -1.0, FERROUS_LOUDNESS_E_RANGE),
        (-14.0, -41.0, FERROUS_LOUDNESS_E_RANGE),
        (-14.0, 7.0, FERROUS_LOUDNESS_E_RANGE),
    ] {
        let (got, out) = m.advice(t, c);
        assert_eq!(got, code, "{t} {c}");
        assert!(out.is_none());
    }
    // A signal under the gate gives no advice either.
    let quiet = Meter::new(48000, 2);
    quiet.push(&sine(48000, 2, 1000.0, -80.0, 5.0, 0.0));
    assert_eq!(quiet.advice(-14.0, -1.0).0, FERROUS_LOUDNESS_E_NO_DATA);
}

#[test]
fn output_is_deterministic_and_always_valid_json() {
    let a = measure(48000, 2, &programme()).to_string();
    let b = measure(48000, 2, &programme()).to_string();
    assert_eq!(a, b);
    for fs in [8000u32, 44100, 192000] {
        for ch in [1u32, 2, 6, 8] {
            let m = Meter::new(fs, ch);
            m.push(&vec![0.25; fs as usize / 50 * ch as usize]);
            let t = m.text();
            serde_json::from_str::<Value>(&t).unwrap();
            assert!(!t.contains("NaN") && !t.contains("inf"));
        }
    }
}
