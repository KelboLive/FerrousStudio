//! Sound for a rehearsal: what the stream would have carried, kept as two parts (the voice, and all
//! the rest), and played back afterwards where only the user hears it.
//!
//! With the parts apart the same half minute can be mixed again with the game turned down, so the
//! difference is heard without rehearsing a second time.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use parking_lot::Mutex;

use crate::{master_limiter_ceiling, MasterLimiter, CHANNELS, CHUNK_FRAMES, SAMPLE_RATE};

/// The two parts of the stream's sound, 48 kHz interleaved stereo after the faders. Both are as long.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stems {
    pub voice: Vec<f32>,
    pub rest: Vec<f32>,
}

/// Collects [`Stems`] from the mix thread, up to a length fixed when it is made.
#[derive(Debug)]
pub struct StemTap {
    voices: HashSet<String>,
    /// The mixer track the stream carries (0-based).
    track: usize,
    limit: usize,
    stems: Mutex<Stems>,
    /// The loudest sample of each channel.
    peaks: Mutex<HashMap<String, f32>>,
}

impl StemTap {
    /// `voices` are the ids of the channels somebody speaks on. All memory is taken here, not on the
    /// mix thread.
    pub fn new(voices: HashSet<String>, track: usize, seconds: usize) -> Self {
        let limit = seconds * SAMPLE_RATE as usize * CHANNELS;
        Self {
            voices,
            track,
            limit,
            stems: Mutex::new(Stems {
                voice: Vec::with_capacity(limit),
                rest: Vec::with_capacity(limit),
            }),
            peaks: Mutex::default(),
        }
    }

    /// Opens the next 10 ms with silence. False when it is full.
    pub(crate) fn begin(&self) -> bool {
        let n = CHUNK_FRAMES * CHANNELS;
        let mut s = self.stems.lock();
        if s.voice.len() + n > self.limit {
            return false;
        }
        let len = s.voice.len() + n;
        s.voice.resize(len, 0.0);
        s.rest.resize(len, 0.0);
        true
    }

    /// Adds one channel's share of the 10 ms opened last, at the master's `gain`.
    pub(crate) fn add(&self, id: &str, tracks: u32, samples: &[f32], gain: f32) {
        if tracks & (1 << self.track) == 0 {
            return;
        }
        let peak = samples.iter().fold(0f32, |m, s| m.max(s.abs())) * gain;
        let mut peaks = self.peaks.lock();
        match peaks.get_mut(id) {
            Some(p) => *p = p.max(peak),
            None => {
                peaks.insert(id.to_string(), peak);
            }
        }
        drop(peaks);
        let mut s = self.stems.lock();
        let part = if self.voices.contains(id) {
            &mut s.voice
        } else {
            &mut s.rest
        };
        let at = part.len().saturating_sub(samples.len());
        for (m, s) in part[at..].iter_mut().zip(samples) {
            *m += *s * gain;
        }
    }

    /// How many seconds are in it.
    pub fn seconds(&self) -> f32 {
        self.stems.lock().voice.len() as f32 / (SAMPLE_RATE as usize * CHANNELS) as f32
    }

    /// How loud each channel got, by its id.
    pub fn peaks(&self) -> HashMap<String, f32> {
        self.peaks.lock().clone()
    }

    /// Everything heard so far; the tap is empty afterwards.
    pub fn take(&self) -> Stems {
        std::mem::take(&mut *self.stems.lock())
    }
}

/// How loud 48 kHz interleaved stereo is, in LUFS with the pauses left out: the same measure as the
/// stream volume in the mixer. `None` for silence.
pub fn loudness(sound: &[f32]) -> Option<f32> {
    let mut meter = ferrous_loudness_ffi::Analyzer::new(SAMPLE_RATE, CHANNELS as u32).ok()?;
    for part in sound.chunks(CHUNK_FRAMES * CHANNELS) {
        meter.push(part).ok()?;
    }
    meter.integrated().0.map(|lufs| lufs as f32)
}

/// Both parts as one, the rest at `rest_gain` and then both at `gain`, through the limiter the stream goes through.
pub fn mix_down(stems: &Stems, rest_gain: f32, gain: f32) -> Vec<f32> {
    let mut out: Vec<f32> = stems
        .voice
        .iter()
        .zip(&stems.rest)
        .map(|(v, r)| (v + r * rest_gain) * gain)
        .collect();
    let (mut limiter, ceiling) = (MasterLimiter::new(), master_limiter_ceiling());
    for chunk in out.chunks_mut(CHUNK_FRAMES * CHANNELS) {
        limiter.process(chunk, ceiling);
    }
    out
}

/// A finished rehearsal played into the monitor device. It is never part of any track, so it cannot
/// reach a stream or a recording.
#[derive(Debug)]
pub struct Playback {
    /// What viewers would have heard, and the same with the fixes.
    takes: [Vec<f32>; 2],
    second: AtomicBool,
    playing: AtomicBool,
    /// In samples of one take.
    at: AtomicU64,
}

impl Playback {
    /// `first` is heard until [`Self::use_second`] says otherwise. It starts paused.
    pub fn new(first: Vec<f32>, second: Vec<f32>) -> Self {
        Self {
            takes: [first, second],
            second: AtomicBool::new(false),
            playing: AtomicBool::new(false),
            at: AtomicU64::new(0),
        }
    }

    pub fn use_second(&self, on: bool) {
        self.second.store(on, Ordering::Relaxed);
    }

    pub fn set_playing(&self, on: bool) {
        self.playing.store(on, Ordering::Relaxed);
    }

    pub fn playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed)
    }

    /// Where it is, in seconds.
    pub fn seconds(&self) -> f64 {
        self.at.load(Ordering::Relaxed) as f64 / (SAMPLE_RATE as usize * CHANNELS) as f64
    }

    pub fn seek(&self, seconds: f64) {
        let frame = (seconds.max(0.0) * f64::from(SAMPLE_RATE)) as u64;
        self.at.store(frame * CHANNELS as u64, Ordering::Relaxed);
    }

    /// Adds the next piece to `out` and moves on. Time passes in silence too, so a take that is
    /// shorter than the picture does not stop it.
    pub(crate) fn add_to(&self, out: &mut [f32]) {
        let at = self.at.fetch_add(out.len() as u64, Ordering::Relaxed) as usize;
        let take = &self.takes[usize::from(self.second.load(Ordering::Relaxed))];
        if let Some(rest) = take.get(at..) {
            for (o, s) in out.iter_mut().zip(rest) {
                *o = (*o + *s).clamp(-1.0, 1.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const N: usize = CHUNK_FRAMES * CHANNELS;

    fn tap(seconds: usize) -> StemTap {
        StemTap::new(HashSet::from(["mic".to_string()]), 0, seconds)
    }

    #[test]
    fn the_voice_and_the_rest_are_kept_apart() {
        let tap = tap(1);
        assert!(tap.begin());
        tap.add("mic", 1, &[0.25; N], 1.0);
        tap.add("desktop", 1, &[0.5; N], 0.5);
        tap.add("source", 1, &[0.1; N], 1.0);
        tap.add("other track", 2, &[0.9; N], 1.0);
        let s = tap.take();
        assert_eq!(s.voice, vec![0.25; N]);
        assert!(s.rest.iter().all(|v| (v - 0.35).abs() < 1e-6));
        assert_eq!(tap.seconds(), 0.0, "taken");
        let peaks = tap.peaks();
        assert_eq!((peaks["mic"], peaks["desktop"]), (0.25, 0.25));
        assert!(!peaks.contains_key("other track"));
    }

    #[test]
    fn it_stops_at_its_length() {
        let tap = tap(1);
        for i in 0..150 {
            assert_eq!(tap.begin(), i < 100);
        }
        assert_eq!(tap.seconds(), 1.0);
    }

    #[test]
    fn the_rest_can_be_turned_down_and_nothing_clips() {
        let stems = Stems {
            voice: vec![0.2; N],
            rest: vec![0.4; N],
        };
        assert!(mix_down(&stems, 0.25, 1.0)
            .iter()
            .all(|s| (s - 0.3).abs() < 1e-6));
        let loud = Stems {
            voice: vec![0.9; N * 4],
            rest: vec![0.9; N * 4],
        };
        let ceiling = master_limiter_ceiling() + 1e-4;
        assert!(mix_down(&loud, 1.0, 1.0).iter().all(|s| s.abs() <= ceiling));
    }

    #[test]
    fn it_plays_seeks_and_switches() {
        let p = Playback::new(vec![0.1; N * 2], vec![0.2; N * 2]);
        let mut out = vec![0.0; N];
        p.add_to(&mut out);
        assert_eq!(out, vec![0.1; N]);
        assert!((p.seconds() - 0.01).abs() < 1e-9);
        p.use_second(true);
        out.fill(0.0);
        p.add_to(&mut out);
        assert_eq!(out, vec![0.2; N]);
        out.fill(0.0);
        p.add_to(&mut out);
        assert_eq!(out, vec![0.0; N], "past the end is silence");
        p.seek(0.01);
        out.fill(0.0);
        p.add_to(&mut out);
        assert_eq!(out, vec![0.2; N]);
    }
}
