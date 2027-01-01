//! The streaming analyzer: BS.1770-4 K-weighted blocks, EBU R128 gating, EBU Tech 3342 loudness
//! range and 4x true peak. See the README for the clauses implemented.
//!
//! Processing is strictly sample by sample, so the result does not depend on how the input is cut
//! into pushes: the same samples in any chunking give bit-identical results.

use serde_json::{json, Value};

use crate::dsp::{KWeight, TruePeak};

/// The `-0.691` of BS.1770-4 equation (2): `L_K = -0.691 + 10 log10(sum_i G_i z_i)`.
pub(crate) const LUFS_OFFSET: f64 = -0.691;
/// Absolute gate, LUFS (BS.1770-4 clause 5.1, EBU R 128).
pub(crate) const ABSOLUTE_GATE_LUFS: f64 = -70.0;
/// Relative gate for integrated loudness, LU below the absolute-gated mean.
pub(crate) const RELATIVE_GATE_LU: f64 = -10.0;
/// Relative gate for loudness range, LU below the absolute-gated mean (EBU Tech 3342).
pub(crate) const LRA_RELATIVE_GATE_LU: f64 = -20.0;
/// Hops per 400 ms block (75 % overlap) and per 3 s short-term window.
const BLOCK_HOPS: usize = 4;
const SHORT_HOPS: usize = 30;
/// History cap, in blocks or short-term values (10 per second): about 58 hours.
pub(crate) const MAX_HISTORY: usize = 1 << 21;

pub(crate) const MIN_RATE: u32 = 8_000;
pub(crate) const MAX_RATE: u32 = 192_000;
pub(crate) const MAX_CHANNELS: u32 = 8;

/// Channel weights `G_i` (BS.1770-4 Table 3) by channel count, in WAVE channel order:
/// 1 mono (centre); 2 L R; 3 L R C; 4 L R Ls Rs; 5 L R C Ls Rs; 6 L R C LFE Ls Rs;
/// 7 L R C LFE Cs Ls Rs; 8 L R C LFE Ls Rs Lss Rss. Left, right and centre 1.0, surrounds
/// 1.41 (+1.5 dB), LFE 0 (excluded).
pub fn channel_weights(channels: usize) -> Vec<f64> {
    let s = 1.41;
    match channels {
        1 => vec![1.0],
        2 => vec![1.0, 1.0],
        3 => vec![1.0, 1.0, 1.0],
        4 => vec![1.0, 1.0, s, s],
        5 => vec![1.0, 1.0, 1.0, s, s],
        6 => vec![1.0, 1.0, 1.0, 0.0, s, s],
        7 => vec![1.0, 1.0, 1.0, 0.0, s, s, s],
        _ => vec![1.0, 1.0, 1.0, 0.0, s, s, s, s],
    }
}

/// Loudness of a mean-square energy: `-0.691 + 10 log10(e)`; `None` for zero energy.
pub fn lufs(energy: f64) -> Option<f64> {
    (energy > 0.0 && energy.is_finite()).then(|| LUFS_OFFSET + 10.0 * energy.log10())
}

/// The energy whose loudness is `l` LUFS.
pub fn energy_of(l: f64) -> f64 {
    10f64.powf((l - LUFS_OFFSET) / 10.0)
}

#[derive(Clone)]
pub struct Analyzer {
    fs: u32,
    channels: usize,
    hop: usize,
    weights: Vec<f64>,
    filters: Vec<KWeight>,
    peaks: Vec<TruePeak>,
    hop_fill: usize,
    hop_acc: f64,
    /// Weighted sum of squares of the last 30 hops, as a ring.
    ring: [f64; SHORT_HOPS],
    hops: u64,
    /// Mean-square energy of every 400 ms block, and of every 3 s window (one per hop).
    blocks: Vec<f64>,
    shorts: Vec<f64>,
    momentary_max: f64,
    short_max: f64,
    momentary: f64,
    short_term: f64,
    frames: u64,
    non_finite: u64,
}

/// What `finish` measured; `None` where a measurement is undefined.
#[derive(Clone, Debug, Default)]
pub struct Measurement {
    pub integrated_lufs: Option<f64>,
    pub lra_lu: Option<f64>,
    pub true_peak_dbtp: Option<f64>,
    pub short_term_max_lufs: Option<f64>,
    pub momentary_max_lufs: Option<f64>,
    pub momentary_lufs: Option<f64>,
    pub short_term_lufs: Option<f64>,
    pub frames: u64,
    pub non_finite_samples: u64,
    pub gated_blocks: u64,
}

fn finite(v: Option<f64>) -> Value {
    match v {
        Some(x) if x.is_finite() => json!((x * 1e6).round() / 1e6),
        _ => Value::Null,
    }
}

impl Measurement {
    pub fn to_json(&self) -> Value {
        json!({
            "integrated_lufs": finite(self.integrated_lufs),
            "lra_lu": finite(self.lra_lu),
            "true_peak_dbtp": finite(self.true_peak_dbtp),
            "short_term_max_lufs": finite(self.short_term_max_lufs),
            "momentary_max_lufs": finite(self.momentary_max_lufs),
            "momentary_lufs": finite(self.momentary_lufs),
            "short_term_lufs": finite(self.short_term_lufs),
            "frames": self.frames,
            "non_finite_samples": self.non_finite_samples,
            "gated_blocks": self.gated_blocks,
        })
    }
}

/// Why a push stopped early.
#[derive(Debug, PartialEq, Eq)]
pub enum PushError {
    HistoryFull,
}

impl Analyzer {
    pub fn new(fs: u32, channels: u32) -> anyhow::Result<Self> {
        anyhow::ensure!(
            (MIN_RATE..=MAX_RATE).contains(&fs),
            "sample rate {fs} Hz is outside {MIN_RATE} to {MAX_RATE}"
        );
        anyhow::ensure!(
            (1..=MAX_CHANNELS).contains(&channels),
            "{channels} channels is outside 1 to {MAX_CHANNELS}"
        );
        let ch = channels as usize;
        Ok(Self {
            fs,
            channels: ch,
            hop: ((fs as f64 / 10.0).round() as usize).max(1),
            weights: channel_weights(ch),
            filters: vec![KWeight::new(fs as f64); ch],
            peaks: vec![TruePeak::new(); ch],
            hop_fill: 0,
            hop_acc: 0.0,
            ring: [0.0; SHORT_HOPS],
            hops: 0,
            blocks: Vec::new(),
            shorts: Vec::new(),
            momentary_max: 0.0,
            short_max: 0.0,
            momentary: 0.0,
            short_term: 0.0,
            frames: 0,
            non_finite: 0,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.fs
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Frames in a hop (100 ms, rounded).
    #[cfg(test)]
    pub fn hop_frames(&self) -> usize {
        self.hop
    }

    pub fn reset(&mut self) {
        *self = Self::new(self.fs, self.channels as u32).expect("the same valid parameters");
    }

    /// Feeds interleaved frames. Non-finite samples are replaced by 0 and counted.
    pub fn push(&mut self, interleaved: &[f32]) -> Result<(), PushError> {
        let ch = self.channels;
        for frame in interleaved.chunks_exact(ch) {
            if self.hop_fill == 0
                && (self.blocks.len() >= MAX_HISTORY || self.shorts.len() >= MAX_HISTORY)
            {
                return Err(PushError::HistoryFull);
            }
            for (c, &s) in frame.iter().enumerate() {
                let x = if s.is_finite() {
                    s as f64
                } else {
                    self.non_finite += 1;
                    0.0
                };
                let w = self.weights[c];
                if w > 0.0 {
                    let y = self.filters[c].process(x);
                    self.hop_acc += w * y * y;
                }
                self.peaks[c].push(x);
            }
            self.frames += 1;
            self.hop_fill += 1;
            if self.hop_fill == self.hop {
                self.end_hop();
            }
        }
        Ok(())
    }

    fn end_hop(&mut self) {
        let slot = (self.hops % SHORT_HOPS as u64) as usize;
        self.ring[slot] = self.hop_acc;
        self.hops += 1;
        self.hop_acc = 0.0;
        self.hop_fill = 0;
        let hop = self.hop as f64;
        let sum_last = |n: usize, ring: &[f64; SHORT_HOPS], hops: u64| -> f64 {
            (0..n)
                .map(|i| ring[((hops - 1 - i as u64) % SHORT_HOPS as u64) as usize])
                .sum()
        };
        if self.hops >= BLOCK_HOPS as u64 {
            let e = sum_last(BLOCK_HOPS, &self.ring, self.hops) / (BLOCK_HOPS as f64 * hop);
            self.momentary = e;
            self.momentary_max = self.momentary_max.max(e);
            self.blocks.push(e);
        }
        if self.hops >= SHORT_HOPS as u64 {
            let e = sum_last(SHORT_HOPS, &self.ring, self.hops) / (SHORT_HOPS as f64 * hop);
            self.short_term = e;
            self.short_max = self.short_max.max(e);
            self.shorts.push(e);
        }
    }

    /// Integrated loudness (BS.1770-4 clause 5.1 with the EBU R 128 gates) and the number of
    /// blocks that took part.
    pub fn integrated(&self) -> (Option<f64>, u64) {
        let abs = energy_of(ABSOLUTE_GATE_LUFS);
        let above: Vec<f64> = self.blocks.iter().copied().filter(|e| *e > abs).collect();
        if above.is_empty() {
            return (None, 0);
        }
        let rel = energy_of(lufs(mean(&above)).unwrap_or(ABSOLUTE_GATE_LUFS) + RELATIVE_GATE_LU);
        let kept: Vec<f64> = above.into_iter().filter(|e| *e > rel).collect();
        if kept.is_empty() {
            return (None, 0);
        }
        (lufs(mean(&kept)), kept.len() as u64)
    }

    /// Loudness of the newest `blocks` 400 ms blocks (one per 100 ms) louder than `floor_lufs`, with
    /// the same relative gate as [`Self::integrated`]. Pauses do not count, so it is the level of
    /// what was last heard, however long ago that was.
    pub fn recent(&self, blocks: usize, floor_lufs: f64) -> Option<f64> {
        let floor = energy_of(floor_lufs.max(ABSOLUTE_GATE_LUFS));
        let heard = || self.blocks.iter().rev().copied().filter(|e| *e > floor);
        let newest: Vec<f64> = heard().take(blocks).collect();
        if newest.is_empty() {
            return None;
        }
        let rel = energy_of(lufs(mean(&newest))? + RELATIVE_GATE_LU);
        let kept: Vec<f64> = newest.into_iter().filter(|e| *e > rel).collect();
        lufs(mean(&kept))
    }

    /// Loudness range (EBU Tech 3342): the 95th minus the 10th percentile of the 3 s short-term
    /// loudness values above the absolute gate and 20 LU below their mean.
    pub fn loudness_range(&self) -> Option<f64> {
        let abs = energy_of(ABSOLUTE_GATE_LUFS);
        let above: Vec<f64> = self.shorts.iter().copied().filter(|e| *e > abs).collect();
        if above.is_empty() {
            return None;
        }
        let rel = energy_of(lufs(mean(&above))? + LRA_RELATIVE_GATE_LU);
        let mut kept: Vec<f64> = above
            .into_iter()
            .filter(|e| *e > rel)
            .map(|e| LUFS_OFFSET + 10.0 * e.log10())
            .collect();
        if kept.is_empty() {
            return None;
        }
        kept.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        Some(percentile(&kept, 0.95) - percentile(&kept, 0.10))
    }

    /// The highest true peak over all channels, dBTP (`None` for digital silence).
    pub fn true_peak_dbtp(&self) -> Option<f64> {
        let p = self
            .peaks
            .iter()
            .map(TruePeak::peak_with_tail)
            .fold(0.0, f64::max);
        (p > 0.0).then(|| 20.0 * p.log10())
    }

    /// Everything measured so far. Does not change the analyzer.
    pub fn measure(&self) -> Measurement {
        let (integrated, gated) = self.integrated();
        Measurement {
            integrated_lufs: integrated,
            lra_lu: self.loudness_range(),
            true_peak_dbtp: self.true_peak_dbtp(),
            short_term_max_lufs: lufs(self.short_max),
            momentary_max_lufs: lufs(self.momentary_max),
            momentary_lufs: if self.hops >= BLOCK_HOPS as u64 {
                lufs(self.momentary)
            } else {
                None
            },
            short_term_lufs: if self.hops >= SHORT_HOPS as u64 {
                lufs(self.short_term)
            } else {
                None
            },
            frames: self.frames,
            non_finite_samples: self.non_finite,
            gated_blocks: gated,
        }
    }
}

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len() as f64
}

/// Linear-interpolated percentile of a sorted slice (Hyndman and Fan type 7), `p` in 0..=1.
fn percentile(sorted: &[f64], p: f64) -> f64 {
    let pos = p * (sorted.len() - 1) as f64;
    let (lo, hi) = (pos.floor() as usize, pos.ceil() as usize);
    sorted[lo] + (sorted[hi] - sorted[lo]) * (pos - lo as f64)
}

/// Gain advice for a measurement. `None` if there is no integrated loudness to work from.
pub struct Advice {
    pub gain_db: f64,
    pub predicted_lufs: f64,
    pub predicted_true_peak_dbtp: f64,
    pub limiter_needed: bool,
    pub warning: Option<String>,
    pub integrated_lufs: f64,
    pub true_peak_dbtp: f64,
}

pub fn advise(m: &Measurement, target_lufs: f64, ceiling_dbtp: f64) -> Option<Advice> {
    let integrated = m.integrated_lufs?;
    let peak = m.true_peak_dbtp?;
    let wanted = target_lufs - integrated;
    let predicted_peak = peak + wanted;
    if predicted_peak <= ceiling_dbtp {
        return Some(Advice {
            gain_db: wanted,
            predicted_lufs: integrated + wanted,
            predicted_true_peak_dbtp: predicted_peak,
            limiter_needed: false,
            warning: None,
            integrated_lufs: integrated,
            true_peak_dbtp: peak,
        });
    }
    let gain = ceiling_dbtp - peak;
    Some(Advice {
        gain_db: gain,
        predicted_lufs: integrated + gain,
        predicted_true_peak_dbtp: peak + gain,
        limiter_needed: true,
        warning: Some(format!(
            "reaching {target_lufs:.1} LUFS needs {wanted:+.1} dB, which would put the true peak at {predicted_peak:+.1} dBTP, over the {ceiling_dbtp:+.1} dBTP ceiling. The gain is limited to {gain:+.1} dB (about {:.1} LUFS); a limiter is needed to go further.",
            integrated + gain
        )),
        integrated_lufs: integrated,
        true_peak_dbtp: peak,
    })
}

impl Advice {
    pub fn to_json(&self, target: f64, ceiling: f64) -> Value {
        json!({
            "gain_db": finite(Some(self.gain_db)),
            "predicted_lufs": finite(Some(self.predicted_lufs)),
            "predicted_true_peak_dbtp": finite(Some(self.predicted_true_peak_dbtp)),
            "limiter_needed": self.limiter_needed,
            "warning": self.warning,
            "integrated_lufs": finite(Some(self.integrated_lufs)),
            "true_peak_dbtp": finite(Some(self.true_peak_dbtp)),
            "target_lufs": target,
            "ceiling_dbtp": ceiling,
        })
    }
}
