//! The filters, written out so every number can be audited.
//!
//! * K-weighting (ITU-R BS.1770-4, Annex 1): a high-shelf "pre-filter" followed by a second-order
//!   high-pass (the "RLB" weighting), each a biquad. Coefficients are derived from the sample rate
//!   with the bilinear transform; at 48 kHz they reproduce the standard's published table (the
//!   tests compare them to 1e-9).
//! * True peak (ITU-R BS.1770-4, Annex 2): 4x oversampling with a polyphase FIR.
//!
//! Everything is `f64`.

use std::f64::consts::PI;

/// A biquad in transposed direct form II: `y = b0 x + s1; s1 = b1 x - a1 y + s2; s2 = b2 x - a2 y`
/// (`a0` is 1).
#[derive(Clone, Copy, Debug)]
pub struct Biquad {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
    s1: f64,
    s2: f64,
}

impl Biquad {
    pub fn new(b: [f64; 3], a: [f64; 2]) -> Self {
        Self {
            b0: b[0],
            b1: b[1],
            b2: b[2],
            a1: a[0],
            a2: a[1],
            s1: 0.0,
            s2: 0.0,
        }
    }

    #[inline]
    pub fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.s1;
        self.s1 = self.b1 * x - self.a1 * y + self.s2;
        self.s2 = self.b2 * x - self.a2 * y;
        y
    }

    /// `|H(e^{jw})|` at `freq` Hz for sample rate `fs` (used by the tests and by audits).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn gain_at(&self, freq: f64, fs: f64) -> f64 {
        let w = 2.0 * PI * freq / fs;
        let (c1, s1) = (w.cos(), w.sin());
        let (c2, s2) = ((2.0 * w).cos(), (2.0 * w).sin());
        let num_re = self.b0 + self.b1 * c1 + self.b2 * c2;
        let num_im = -(self.b1 * s1 + self.b2 * s2);
        let den_re = 1.0 + self.a1 * c1 + self.a2 * c2;
        let den_im = -(self.a1 * s1 + self.a2 * s2);
        ((num_re * num_re + num_im * num_im) / (den_re * den_re + den_im * den_im)).sqrt()
    }
}

/// Stage 1, the high shelf. With `K = tan(pi f0 / fs)`, `Vh = 10^(G/20)`, `Vb = Vh^0.4996667741545416`
/// and `a0 = 1 + K/Q + K^2`:
/// `b0 = (Vh + Vb K/Q + K^2)/a0`, `b1 = 2 (K^2 - Vh)/a0`, `b2 = (Vh - Vb K/Q + K^2)/a0`,
/// `a1 = 2 (K^2 - 1)/a0`, `a2 = (1 - K/Q + K^2)/a0`,
/// with `f0 = 1681.974450955533 Hz`, `G = 3.999843853973347 dB`, `Q = 0.7071752369554196`.
pub fn shelf(fs: f64) -> Biquad {
    let (f0, g, q) = (1681.974450955533, 3.999843853973347, 0.7071752369554196);
    let k = (PI * f0 / fs).tan();
    let vh = 10f64.powf(g / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0 = 1.0 + k / q + k * k;
    Biquad::new(
        [
            (vh + vb * k / q + k * k) / a0,
            2.0 * (k * k - vh) / a0,
            (vh - vb * k / q + k * k) / a0,
        ],
        [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
    )
}

/// Stage 2, the RLB high-pass. With `K = tan(pi f0 / fs)` and `a0 = 1 + K/Q + K^2`:
/// `b = [1, -2, 1]`, `a1 = 2 (K^2 - 1)/a0`, `a2 = (1 - K/Q + K^2)/a0`,
/// with `f0 = 38.13547087602444 Hz` and `Q = 0.5003270373238773`.
pub fn highpass(fs: f64) -> Biquad {
    let (f0, q) = (38.13547087602444, 0.5003270373238773);
    let k = (PI * f0 / fs).tan();
    let a0 = 1.0 + k / q + k * k;
    Biquad::new(
        [1.0, -2.0, 1.0],
        [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
    )
}

/// The K-weighting filter of one channel: shelf, then high-pass.
#[derive(Clone, Copy, Debug)]
pub struct KWeight {
    pub shelf: Biquad,
    pub hp: Biquad,
}

impl KWeight {
    pub fn new(fs: f64) -> Self {
        Self {
            shelf: shelf(fs),
            hp: highpass(fs),
        }
    }

    #[inline]
    pub fn process(&mut self, x: f64) -> f64 {
        self.hp.process(self.shelf.process(x))
    }
}

// ---- true peak -------------------------------------------------------------------------------

/// Oversampling factor and taps per polyphase branch (BS.1770-4 Annex 2 uses 4x with 12 taps).
pub(crate) const OVERSAMPLE: usize = 4;
pub(crate) const TAPS_PER_PHASE: usize = 12;
const KAISER_BETA: f64 = 8.0;

fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    let q = x * x / 4.0;
    for k in 1..60 {
        term *= q / (k as f64 * k as f64);
        sum += term;
        if term < sum * 1e-18 {
            break;
        }
    }
    sum
}

/// The polyphase interpolation filter: `h[j] = sinc((j - 24)/4) * kaiser(j - 24)` for `j = 0..48`
/// (a 48-tap Kaiser-windowed sinc, beta 8, centred on tap 24), split into four branches
/// `c[q][k] = h[4k + q]`. Branches 1 to 3 are normalised to unity DC gain; branch 0 is the
/// identity (`h[24] = 1`, the other taps are exact zeros of the sinc), so the original samples are
/// reproduced exactly.
pub fn interpolator() -> [[f64; TAPS_PER_PHASE]; OVERSAMPLE] {
    let n = OVERSAMPLE * TAPS_PER_PHASE; // 48
    let centre = (n / 2) as f64; // 24
    let i0b = bessel_i0(KAISER_BETA);
    let mut c = [[0.0; TAPS_PER_PHASE]; OVERSAMPLE];
    for (q, branch) in c.iter_mut().enumerate() {
        for (k, tap) in branch.iter_mut().enumerate() {
            let m = (OVERSAMPLE * k + q) as f64 - centre;
            let x = m / OVERSAMPLE as f64;
            let sinc = if m == 0.0 {
                1.0
            } else {
                (PI * x).sin() / (PI * x)
            };
            let r = m / centre;
            let w = bessel_i0(KAISER_BETA * (1.0 - r * r).max(0.0).sqrt()) / i0b;
            *tap = if q == 0 {
                if m == 0.0 {
                    1.0
                } else {
                    0.0
                }
            } else {
                sinc * w
            };
        }
        if q != 0 {
            let sum: f64 = branch.iter().sum();
            for tap in branch.iter_mut() {
                *tap /= sum;
            }
        }
    }
    c
}

/// Per-channel true-peak tracker. Each pushed sample `x[n]` yields the interpolated values at
/// `n - 6 + q/4` for `q = 1, 2, 3` (the `q = 0` value is the sample `x[n - 6]` itself, tracked
/// directly), so every point between consecutive samples is examined once.
#[derive(Clone, Debug)]
pub struct TruePeak {
    coeff: [[f64; TAPS_PER_PHASE]; OVERSAMPLE],
    /// `hist[0]` is the newest sample.
    hist: [f64; TAPS_PER_PHASE],
    pub peak: f64,
}

impl TruePeak {
    pub fn new() -> Self {
        Self {
            coeff: interpolator(),
            hist: [0.0; TAPS_PER_PHASE],
            peak: 0.0,
        }
    }

    #[inline]
    pub fn push(&mut self, x: f64) {
        self.hist.copy_within(0..TAPS_PER_PHASE - 1, 1);
        self.hist[0] = x;
        let a = x.abs();
        if a > self.peak {
            self.peak = a;
        }
        for q in 1..OVERSAMPLE {
            let mut acc = 0.0;
            for k in 0..TAPS_PER_PHASE {
                acc += self.coeff[q][k] * self.hist[k];
            }
            let a = acc.abs();
            if a > self.peak {
                self.peak = a;
            }
        }
    }

    /// The peak including the interpolated points up to the last sample, found by running six
    /// zeros through a copy (the state is not changed).
    pub fn peak_with_tail(&self) -> f64 {
        let mut copy = self.clone();
        for _ in 0..TAPS_PER_PHASE / 2 {
            copy.push(0.0);
        }
        copy.peak
    }
}

impl Default for TruePeak {
    fn default() -> Self {
        Self::new()
    }
}
