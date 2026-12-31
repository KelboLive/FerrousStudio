//! Audio resampling.
//!
//! Streaming windowed-sinc resampler for interleaved stereo, used for device
//! rate conversion (44.1 -> 48 kHz and back). A symmetric Blackman-windowed
//! sinc kernel keeps the passband flat and pushes aliasing well below what
//! linear interpolation leaves behind; the price is a fixed lookahead of
//! [`TAPS`] input frames (about half a millisecond), so a block's last few
//! outputs arrive with the next block.

/// Half-width of the sinc kernel, in input frames. 48 taps each side keeps the
/// transition band narrow enough that tones just above the output Nyquist are
/// still attenuated below -40 dB on the 48 -> 44.1 kHz conversion.
const TAPS: usize = 48;

fn sinc(x: f32) -> f32 {
    if x == 0.0 {
        1.0
    } else {
        let px = std::f32::consts::PI * x;
        px.sin() / px
    }
}

/// Blackman window over `[-TAPS, TAPS]`: peak 1.0 at the centre, 0 at the edges.
fn window(x: f32) -> f32 {
    if x.abs() > TAPS as f32 {
        0.0
    } else {
        let u = (x + TAPS as f32) / (2.0 * TAPS as f32);
        0.42 - 0.5 * (2.0 * std::f32::consts::PI * u).cos()
            + 0.08 * (4.0 * std::f32::consts::PI * u).cos()
    }
}

/// Streaming windowed-sinc resampler for interleaved stereo.
///
/// The output lags the input by [`TAPS`] input frames: an output at position
/// `p` needs input frames up to `floor(p) + TAPS`, so the last few outputs of
/// a block are produced once the next block arrives. The lag is constant, so
/// long-term output counts still track the rate ratio exactly.
pub struct SincResampler {
    step: f64,
    /// Kernel width in input frames. Downsampling widens the kernel by `step`
    /// so its cutoff lands at the output Nyquist, not the input one.
    taps: i64,
    /// Kernel argument divisor: 1 when upsampling, `step` when downsampling.
    scale: f32,
    /// Absolute input-frame coordinate of the next output.
    pos: f64,
    /// Retained input frames; `history[0]` is absolute frame `base`.
    history: Vec<[f32; 2]>,
    base: u64,
    passthrough: bool,
}

impl SincResampler {
    /// A resampler converting `from_hz` to `to_hz`. When the two rates are equal it passes the
    /// buffer through untouched.
    pub fn new(from_hz: u32, to_hz: u32) -> Self {
        let step = from_hz as f64 / to_hz as f64;
        let scale = if step > 1.0 { step as f32 } else { 1.0 };
        let taps = ((TAPS as f64) * scale as f64).ceil() as i64;
        Self {
            step,
            taps,
            scale,
            pos: 0.0,
            history: Vec::new(),
            base: 0,
            passthrough: from_hz == to_hz,
        }
    }

    /// Resamples `input` (interleaved stereo) into `out`, appending the converted samples.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.passthrough {
            out.extend_from_slice(input);
            return;
        }
        let frames = input.len() / 2;
        if frames == 0 {
            return;
        }
        for i in 0..frames {
            self.history.push([input[i * 2], input[i * 2 + 1]]);
        }
        // Generate every output whose kernel fits inside the retained history.
        let available = self.base + self.history.len() as u64;
        while (self.pos as u64) + (self.taps as u64) < available {
            self.emit(out);
            self.pos += self.step;
        }
        // Drop frames no future output can reach: future positions are >= pos,
        // so frames below floor(pos) - taps are dead.
        let keep_from = self.pos.floor() as u64;
        let drop = keep_from
            .saturating_sub(self.taps as u64)
            .saturating_sub(self.base);
        if drop > 0 {
            self.history.drain(..drop as usize);
            self.base += drop;
        }
    }

    fn emit(&mut self, out: &mut Vec<f32>) {
        let centre = self.pos as f32;
        let first = self.pos.floor() as i64 - self.taps;
        let mut sum = [0.0f32; 2];
        let mut weights = 0.0f32;
        for n in first..=first + 2 * self.taps {
            let x = (centre - n as f32) / self.scale;
            let w = sinc(x) * window(x);
            if w == 0.0 || n < 0 || n < self.base as i64 {
                // Before the first frame there is silence; the weight still
                // counts toward the normaliser so DC stays exact.
                weights += w;
                continue;
            }
            let idx = (n - self.base as i64) as usize;
            let frame = self.history[idx];
            sum[0] += frame[0] * w;
            sum[1] += frame[1] * w;
            weights += w;
        }
        // Normalise so a constant input passes through unchanged.
        out.push(sum[0] / weights);
        out.push(sum[1] / weights);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f64, from_hz: u32, frames: usize, phase: f64) -> Vec<f32> {
        (0..frames)
            .flat_map(|i| {
                let v = ((i as f64 + phase) * hz * 2.0 * std::f64::consts::PI / from_hz as f64)
                    .sin() as f32;
                [v, v]
            })
            .collect()
    }

    fn rms(samples: &[f32]) -> f64 {
        (samples.iter().map(|s| *s as f64 * *s as f64).sum::<f64>() / samples.len() as f64).sqrt()
    }

    #[test]
    fn ratio_is_right_over_time() {
        let mut r = SincResampler::new(44_100, 48_000);
        let mut out = Vec::new();
        let block = vec![0.5f32; 441 * 2];
        for _ in 0..100 {
            r.process(&block, &mut out);
        }
        let frames = out.len() / 2;
        // The lookahead withholds at most TAPS/step outputs, so allow that slack.
        assert!((frames as i64 - 48_000).abs() <= 60, "{frames}");
        // DC is preserved once the kernel has settled.
        assert!(out[1000..].iter().all(|s| (s - 0.5).abs() < 1e-4));
    }

    #[test]
    fn passthrough() {
        let mut r = SincResampler::new(48_000, 48_000);
        let mut out = Vec::new();
        r.process(&[1.0, 2.0], &mut out);
        assert_eq!(out, vec![1.0, 2.0]);
    }

    #[test]
    fn high_frequency_amplitude_is_flat() {
        // Linear interpolation droops ~8% at 10 kHz on a 44.1 kHz source; the
        // sinc kernel should stay within 2%.
        let mut r = SincResampler::new(44_100, 48_000);
        let mut out = Vec::new();
        let mut phase = 0.0;
        for _ in 0..10 {
            let block = sine(10_000.0, 44_100, 441, phase);
            phase += 441.0;
            r.process(&block, &mut out);
        }
        let settled = &out[2000..];
        let in_rms = rms(&sine(10_000.0, 44_100, 4410, 0.0));
        let out_rms = rms(settled);
        let ratio = out_rms / in_rms;
        assert!((ratio - 1.0).abs() < 0.02, "10 kHz amplitude ratio {ratio}");
    }

    #[test]
    fn downsampling_suppresses_aliasing() {
        // A 23 kHz tone is above the 44.1 kHz output Nyquist and must be
        // attenuated, not folded back into the passband.
        let mut r = SincResampler::new(48_000, 44_100);
        let mut out = Vec::new();
        let mut phase = 0.0;
        for _ in 0..10 {
            let block = sine(23_000.0, 48_000, 480, phase);
            phase += 480.0;
            r.process(&block, &mut out);
        }
        let settled = &out[2000..];
        let in_rms = rms(&sine(23_000.0, 48_000, 4800, 0.0));
        let out_rms = rms(settled);
        assert!(
            out_rms < in_rms * 0.01,
            "23 kHz aliasing: in {in_rms}, out {out_rms} (need < -40 dB)"
        );
    }
}
