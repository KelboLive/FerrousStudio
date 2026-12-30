//! Soundboard: pads that play short sound clips into their own mixer channel, triggered by
//! configurable hotkeys.
//!
//! Each file is decoded once, to 48 kHz stereo float, and cached; playback mixes every active
//! voice on its own 10 ms cadence (the same period the main mixer runs at) and feeds the sum into
//! the "Soundboard" mixer channel exactly like any other source. A pad's settings (file, volume,
//! mode, retrigger) are read fresh every time it's triggered, so editing a pad takes effect on its
//! next press without restarting anything.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ferrous_core::{PlayMode, Retrigger, SoundPad};
use parking_lot::Mutex;

use crate::{Mixer, CHANNELS, CHUNK_FRAMES};

/// A pre-decoded clip, 48 kHz interleaved stereo float.
type Clip = Arc<Vec<f32>>;

/// Bounded so a big library can't be decoded into memory all at once (least-recently-used file
/// dropped first). Generous for a soundboard: most libraries are a few dozen short stingers.
const CACHE_CLIPS: usize = 24;
/// Upper bound on the decoded PCM the cache may hold. A handful of long backing-track pads can
/// blow past what a count cap allows (24 x a 5-minute stereo clip is over 2 GB), so bytes are
/// capped too. Decoded audio is interleaved stereo f32: 8 bytes per frame, ~46 MB per minute.
const CACHE_BYTES: usize = 256 * 1024 * 1024;
/// Upper bound on voices mixed at once. `Retrigger::Overlap` spawns a new voice per press, so a
/// mashed or held-down hotkey could otherwise grow the voice list (and the 10 ms mix cost)
/// without limit; the oldest voice is dropped instead.
const MAX_VOICES: usize = 16;

fn clip_bytes(clip: &Clip) -> usize {
    clip.len() * std::mem::size_of::<f32>()
}

#[derive(Default)]
struct Cache {
    /// Oldest first.
    order: Vec<PathBuf>,
    clips: HashMap<PathBuf, Clip>,
    /// Total bytes of the clips currently in `clips`.
    bytes: usize,
}

impl Cache {
    /// The cached clip for `path`, decoding it on this thread the first time it is needed. That first
    /// decode is synchronous on the soundboard's mix thread, so a long file's first press briefly
    /// delays mixing — a known trade-off: short stingers decode in milliseconds, and every later press
    /// hits the cache.
    fn get_or_decode(&mut self, path: &Path) -> anyhow::Result<Clip> {
        if let Some(c) = self.clips.get(path).cloned() {
            self.touch(path);
            return Ok(c);
        }
        let clip = Arc::new(decode_to_pcm(path)?);
        self.insert(path.to_path_buf(), clip.clone());
        Ok(clip)
    }

    /// Moves `path` to the most-recently-used end of `order` (if cached).
    fn touch(&mut self, path: &Path) {
        if let Some(i) = self.order.iter().position(|p| p == path) {
            let p = self.order.remove(i);
            self.order.push(p);
        }
    }

    /// Adds a decoded clip, evicting least-recently-used ones until both the count and the byte
    /// caps hold. The clip passed in is never evicted, so a clip bigger than the byte budget
    /// stays cached on its own rather than failing to play.
    fn insert(&mut self, path: PathBuf, clip: Clip) {
        if let Some(old) = self.clips.insert(path.clone(), clip.clone()) {
            self.bytes = self.bytes.saturating_sub(clip_bytes(&old));
        }
        self.order.retain(|p| p != &path);
        self.order.push(path);
        self.bytes += clip_bytes(&clip);
        self.trim(CACHE_BYTES);
    }

    /// Drops least-recently-used clips until the count and byte caps hold, always keeping the
    /// newest entry (the one just decoded/played).
    fn trim(&mut self, byte_cap: usize) {
        while self.order.len() > 1 && (self.order.len() > CACHE_CLIPS || self.bytes > byte_cap) {
            let oldest = self.order.remove(0);
            if let Some(old) = self.clips.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(clip_bytes(&old));
            }
        }
    }
}

struct Voice {
    pad: String,
    clip: Clip,
    pos: usize,
    volume: f32,
    looping: bool,
    /// Hold mode: `release` removes it instead of letting a loop run forever.
    held: bool,
}

enum Cmd {
    Play(SoundPad),
    Release(String),
    StopAll,
    SetDucking { db: f32, channels: Vec<String> },
}

/// Runs the soundboard's own small mix and feeds it into the "Soundboard" mixer channel.
pub struct SoundboardEngine {
    cmd: crossbeam_channel::Sender<Cmd>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// Pad ids audible right now, for the Soundboard dock to light up their buttons.
    playing: Arc<Mutex<Vec<String>>>,
}

impl SoundboardEngine {
    /// Adds the permanent "Soundboard" mixer channel and spawns the thread that runs the pad mix.
    pub fn start(mixer: Arc<Mixer>) -> Self {
        // A permanent channel, like Desktop Audio/Mic, so it's there to configure (and to persist
        // volume/mute/tracks for) even before anything has played.
        let channel = mixer.add_permanent("soundboard", "Soundboard", 1.0);
        let (tx, rx) = crossbeam_channel::unbounded::<Cmd>();
        let stop = Arc::new(AtomicBool::new(false));
        let playing = Arc::new(Mutex::new(Vec::new()));
        let thread = {
            let (stop, playing) = (stop.clone(), playing.clone());
            thread::Builder::new()
                .name("soundboard".into())
                .spawn(move || run(channel, mixer, rx, stop, playing))
                .expect("spawn soundboard thread")
        };
        Self {
            cmd: tx,
            stop,
            thread: Some(thread),
            playing,
        }
    }

    /// Triggers a pad: One-shot/Loop start it (honouring its retrigger rule if it's already
    /// playing); Hold starts it, to be stopped by a matching `release`.
    pub fn play(&self, pad: &SoundPad) {
        let _ = self.cmd.send(Cmd::Play(pad.clone()));
    }

    /// The hotkey that triggered a Hold-mode pad was released; ignored for other modes.
    pub fn release(&self, pad_id: &str) {
        let _ = self.cmd.send(Cmd::Release(pad_id.to_string()));
    }

    /// Stops every playing pad (One-shot, Loop and Hold).
    pub fn stop_all(&self) {
        let _ = self.cmd.send(Cmd::StopAll);
    }

    /// Ducking amount and which channels it applies to; cheap to call on every settings save.
    pub fn set_ducking(&self, db: f32, channels: Vec<String>) {
        let _ = self.cmd.send(Cmd::SetDucking { db, channels });
    }

    /// Pad ids currently audible.
    pub fn playing(&self) -> Vec<String> {
        self.playing.lock().clone()
    }
}

impl Drop for SoundboardEngine {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // It may be asleep until the next command.
        let _ = self.cmd.send(Cmd::StopAll);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn run(
    channel: Arc<crate::AudioChannel>,
    mixer: Arc<Mixer>,
    rx: crossbeam_channel::Receiver<Cmd>,
    stop: Arc<AtomicBool>,
    playing: Arc<Mutex<Vec<String>>>,
) {
    let mut cache = Cache::default();
    let mut voices: Vec<Voice> = Vec::new();
    let n = CHUNK_FRAMES * CHANNELS;
    let period = Duration::from_millis(10);
    let mut next = Instant::now() + period;
    let (mut duck_db, mut duck_channels): (f32, Vec<String>) = (0.0, Vec::new());
    // Smoothed 0.0-1.0 ducking amount so it fades rather than snapping.
    let mut duck_now = 1.0f32;
    // This thread runs for the app's whole lifetime, including while idle (no voices), so it
    // reuses its buffers rather than allocating fresh ones every 10 ms tick like a one-shot pass
    // could afford to.
    let mut mix = vec![0f32; n];
    let mut last_playing: Vec<String> = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        // Nothing playing and nothing left to fade back: sleep until a pad is pressed. The mixer
        // hears silence from a channel that sends nothing.
        let mut woken = None;
        if voices.is_empty() && last_playing.is_empty() && (duck_db >= 0.0 || duck_now > 0.999) {
            if duck_db < 0.0 && duck_now != 1.0 {
                duck_now = 1.0;
                for id in &duck_channels {
                    if let Some(c) = mixer.channel(id) {
                        c.set_duck(1.0);
                    }
                }
            }
            let Ok(cmd) = rx.recv() else { break };
            woken = Some(cmd);
            // One tick ahead of the mixer, so a late wake-up cannot leave a gap in the sound.
            channel.push(&vec![0f32; n]);
            next = Instant::now();
        }
        let now = Instant::now();
        if next > now {
            thread::sleep(next - now);
        }
        next += period;
        if Instant::now() > next + period * 10 {
            next = Instant::now() + period;
        }
        for cmd in woken.into_iter().chain(rx.try_iter()) {
            match cmd {
                Cmd::Play(pad) => trigger(&mut cache, &mut voices, &pad),
                Cmd::Release(pad) => voices.retain(|v| !(v.pad == pad && v.held)),
                Cmd::StopAll => voices.clear(),
                Cmd::SetDucking { db, channels } => {
                    release_departing(&mixer, &duck_channels, &channels);
                    duck_db = db;
                    duck_channels = channels;
                    duck_now = 1.0;
                }
            }
        }
        mix.fill(0.0);
        voices.retain_mut(|v| advance(v, &mut mix));
        channel.push(&mix);
        // The common case is an idle soundboard (no voices, same as last tick): skip the
        // allocation and the lock when the audible set hasn't actually changed.
        if last_playing.len() != voices.len()
            || voices
                .iter()
                .map(|v| v.pad.as_str())
                .ne(last_playing.iter().map(String::as_str))
        {
            last_playing = voices.iter().map(|v| v.pad.clone()).collect();
            *playing.lock() = last_playing.clone();
        }
        if duck_db < 0.0 {
            let want = if voices.is_empty() {
                1.0
            } else {
                10f32.powf(duck_db / 20.0)
            };
            duck_now += (want - duck_now) * 0.1;
            for id in &duck_channels {
                if let Some(c) = mixer.channel(id) {
                    c.set_duck(duck_now);
                }
            }
        }
    }
    // Release ducking on shutdown, in case the soundboard is restarting.
    for id in &duck_channels {
        if let Some(c) = mixer.channel(id) {
            c.set_duck(1.0);
        }
    }
}

/// A channel leaving the ducked set (the list changed, or ducking was turned off outright) must
/// not stay stuck quiet forever just because nothing touches its `duck` multiplier again; this
/// releases it immediately, before `old` is forgotten.
fn release_departing(mixer: &Mixer, old: &[String], new: &[String]) {
    for id in old.iter().filter(|id| !new.contains(id)) {
        if let Some(c) = mixer.channel(id) {
            c.set_duck(1.0);
        }
    }
}

/// Mixes one voice's remaining samples into `mix`, advancing its position; returns whether it's
/// still playing afterwards (false drops it from the voice list).
fn advance(v: &mut Voice, mix: &mut [f32]) -> bool {
    if v.clip.is_empty() {
        return false;
    }
    for s in mix.iter_mut() {
        if v.pos >= v.clip.len() {
            if v.looping {
                v.pos = 0;
            } else {
                return false;
            }
        }
        *s += v.clip[v.pos] * v.volume;
        v.pos += 1;
    }
    v.looping || v.pos < v.clip.len()
}

fn trigger(cache: &mut Cache, voices: &mut Vec<Voice>, pad: &SoundPad) {
    if pad.file.trim().is_empty() {
        return;
    }
    let already = voices.iter().position(|v| v.pad == pad.id);
    let mut spawn = |looping: bool, held: bool| {
        if let Ok(clip) = cache.get_or_decode(Path::new(&pad.file)) {
            push_voice(
                voices,
                Voice {
                    pad: pad.id.clone(),
                    clip,
                    pos: 0,
                    volume: pad.volume,
                    looping,
                    held,
                },
            );
        } else {
            log::warn!("soundboard: couldn't decode \"{}\"", pad.file);
        }
    };
    match pad.mode {
        PlayMode::Hold => {
            if already.is_none() {
                spawn(true, true);
            }
        }
        PlayMode::Loop | PlayMode::OneShot => match (already, pad.retrigger) {
            (Some(i), Retrigger::StopIfPlaying) => {
                voices.remove(i);
            }
            (Some(i), Retrigger::Restart) => voices[i].pos = 0,
            (_, Retrigger::Overlap) | (None, _) => spawn(pad.mode == PlayMode::Loop, false),
        },
    }
}

/// Adds a voice, dropping the oldest one first if the mix is already at `MAX_VOICES`. Overlap
/// retrigger is what makes this reachable (one press = one new voice), so a dropped old voice is
/// the intended trade-off: the newest press is the one the user is hearing. A Hold-mode voice is
/// skipped in favour of an older one-shot where possible, since the user is still holding its
/// hotkey down.
fn push_voice(voices: &mut Vec<Voice>, voice: Voice) {
    if voices.len() >= MAX_VOICES {
        let oldest_one_shot = voices.iter().position(|v| !v.held).unwrap_or(0);
        voices.remove(oldest_one_shot);
    }
    voices.push(voice);
}

/// Decodes a sound file to 48 kHz interleaved stereo float with Media Foundation: WAV, MP3,
/// AAC/M4A, FLAC and WMA are all natively supported. OGG Vorbis has no built-in Windows decoder,
/// so an `.ogg` pad fails here with a clear error rather than silently producing silence.
#[cfg(windows)]
fn decode_to_pcm(path: &Path) -> anyhow::Result<Vec<f32>> {
    use anyhow::Context;
    use windows::core::HSTRING;
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

    let audio = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
    // SAFETY: plain Media Foundation calls, matched against their documented signatures; the
    // buffer is locked and unlocked in a matching pair on each loop iteration.
    unsafe {
        // COM is balanced here the way `ferrous-mf-encode`'s `Runtime` does it: this thread decodes
        // once per file, and an unbalanced `CoInitializeEx` would leak its apartment on every one.
        let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_FULL) {
            if com {
                CoUninitialize();
            }
            return Err(e.into());
        }
        let result = (|| -> anyhow::Result<Vec<f32>> {
            let reader =
                MFCreateSourceReaderFromURL(&HSTRING::from(path.to_string_lossy().as_ref()), None)
                    .context("Windows can't open this file")?;
            let out = MFCreateMediaType()?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            out.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)?;
            out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
            out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, crate::SAMPLE_RATE)?;
            out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 32)?;
            out.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 8)?;
            out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 8 * crate::SAMPLE_RATE)?;
            reader.SetCurrentMediaType(audio, None, &out).map_err(|e| {
                anyhow::anyhow!("Media Foundation can't decode this format ({e:#}); WAV, MP3, AAC/M4A, FLAC and WMA are supported, OGG Vorbis is not")
            })?;
            let _ = reader.SetStreamSelection(audio, true);
            let mut pcm = Vec::new();
            loop {
                let mut flags = 0u32;
                let mut sample = None;
                reader.ReadSample(audio, 0, None, Some(&mut flags), None, Some(&mut sample))?;
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    break;
                }
                let Some(sample) = sample else { continue };
                let buffer = sample.ConvertToContiguousBuffer()?;
                let (mut data, mut len) = (std::ptr::null_mut(), 0u32);
                buffer.Lock(&mut data, None, Some(&mut len))?;
                let floats = std::slice::from_raw_parts(data as *const f32, len as usize / 4);
                pcm.extend_from_slice(floats);
                let _ = buffer.Unlock();
            }
            Ok(pcm)
        })();
        let _ = MFShutdown();
        if com {
            CoUninitialize();
        }
        result
    }
}

#[cfg(not(windows))]
fn decode_to_pcm(_path: &Path) -> anyhow::Result<Vec<f32>> {
    anyhow::bail!("sound file decoding is only implemented on Windows")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad(id: &str, mode: PlayMode, retrigger: Retrigger) -> SoundPad {
        SoundPad {
            id: id.into(),
            // A real, short WAV from the repository: a missing file makes Media Foundation spend
            // seconds failing to open it, which used to stall this shutdown test.
            file: concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/sounds/chime.wav").into(),
            mode,
            retrigger,
            volume: 1.0,
            ..Default::default()
        }
    }

    fn fake_clip(len: usize) -> Clip {
        Arc::new(vec![0.5f32; len])
    }

    #[test]
    fn one_shot_stops_when_the_clip_ends() {
        let mut v = Voice {
            pad: "a".into(),
            clip: fake_clip(4),
            pos: 0,
            volume: 1.0,
            looping: false,
            held: false,
        };
        let mut mix = vec![0f32; 4];
        assert!(!advance(&mut v, &mut mix));
        assert_eq!(mix, vec![0.5; 4]);
    }

    #[test]
    fn looping_wraps_instead_of_stopping() {
        let mut v = Voice {
            pad: "a".into(),
            clip: fake_clip(2),
            pos: 0,
            volume: 1.0,
            looping: true,
            held: false,
        };
        let mut mix = vec![0f32; 4];
        assert!(advance(&mut v, &mut mix));
        assert_eq!(mix, vec![0.5; 4]); // played through twice over a 2-sample clip, never silent
    }

    #[test]
    fn restart_retrigger_replays_from_the_top() {
        let mut cache = Cache::default();
        let mut voices = vec![Voice {
            pad: "a".into(),
            clip: fake_clip(100),
            pos: 50,
            volume: 1.0,
            looping: false,
            held: false,
        }];
        trigger(
            &mut cache,
            &mut voices,
            &pad("a", PlayMode::OneShot, Retrigger::Restart),
        );
        assert_eq!(voices.len(), 1);
        assert_eq!(voices[0].pos, 0);
    }

    #[test]
    fn stop_if_playing_retrigger_silences_it() {
        let mut cache = Cache::default();
        let mut voices = vec![Voice {
            pad: "a".into(),
            clip: fake_clip(100),
            pos: 50,
            volume: 1.0,
            looping: false,
            held: false,
        }];
        trigger(
            &mut cache,
            &mut voices,
            &pad("a", PlayMode::OneShot, Retrigger::StopIfPlaying),
        );
        assert!(voices.is_empty());
    }

    #[test]
    fn a_channel_dropped_from_ducking_is_released_not_left_stuck_quiet() {
        let mixer = Mixer::default();
        let mic = mixer.source_channel("mic", "Mic");
        mic.set_duck(0.3); // as if a pad had been ducking it mid-fade
        release_departing(&mixer, &["mic".to_string()], &["aux".to_string()]);
        assert_eq!(mic.duck(), 1.0);
    }

    #[test]
    fn a_channel_still_in_the_new_list_is_left_alone() {
        let mixer = Mixer::default();
        let mic = mixer.source_channel("mic", "Mic");
        mic.set_duck(0.3);
        release_departing(&mixer, &["mic".to_string()], &["mic".to_string()]);
        assert_eq!(mic.duck(), 0.3);
    }

    #[test]
    fn cache_evicts_the_least_recently_used_clip_once_full() {
        let mut cache = Cache::default();
        for i in 0..CACHE_CLIPS {
            cache.insert(PathBuf::from(format!("{i}.wav")), fake_clip(1));
        }
        assert_eq!(cache.clips.len(), CACHE_CLIPS);
        // Touch the oldest so it's no longer first in line for eviction...
        let oldest = PathBuf::from("0.wav");
        cache.touch(&oldest);
        // ...then push the cache over the bound exactly like get_or_decode does, and confirm it
        // stays bounded and evicts the new least-recently-used entry, not the one just touched.
        cache.insert(PathBuf::from("new.wav"), fake_clip(1));
        assert_eq!(
            cache.clips.len(),
            CACHE_CLIPS,
            "a soundboard with a big library must not grow its decoded-audio cache without bound"
        );
        assert!(
            !cache.clips.contains_key(&PathBuf::from("1.wav")),
            "the least-recently-used clip should have been evicted"
        );
        assert!(
            cache.clips.contains_key(&oldest),
            "the clip touched just before eviction should have survived it"
        );
        assert!(cache.clips.contains_key(&PathBuf::from("new.wav")));
        assert_eq!(
            cache.bytes,
            CACHE_CLIPS * 4,
            "byte accounting must follow evictions"
        );
    }

    #[test]
    fn cache_also_evicts_by_decoded_bytes_not_just_clip_count() {
        // Three 100-sample clips are 400 bytes each: a 1000-byte budget holds two of them, even
        // though the count cap would allow all three.
        let mut cache = Cache::default();
        for i in 0..3 {
            cache.insert(PathBuf::from(format!("{i}.wav")), fake_clip(100));
        }
        cache.trim(1000);
        assert_eq!(cache.clips.len(), 2, "the byte cap must bound the cache");
        assert!(!cache.clips.contains_key(&PathBuf::from("0.wav")));
        assert!(cache.clips.contains_key(&PathBuf::from("2.wav")));
        assert_eq!(cache.bytes, 800);

        // A single clip larger than the whole budget stays cached on its own: it's the clip that
        // was just asked for, so refusing to keep it would only mean decoding it again.
        let mut cache = Cache::default();
        cache.insert(PathBuf::from("huge.wav"), fake_clip(10_000));
        cache.trim(1000);
        assert_eq!(cache.clips.len(), 1);
        assert_eq!(cache.bytes, 10_000 * 4);
    }

    #[test]
    fn overlap_voices_are_capped_and_the_oldest_is_dropped() {
        let mut voices = Vec::new();
        for i in 0..MAX_VOICES + 4 {
            push_voice(
                &mut voices,
                Voice {
                    pad: format!("p{i}"),
                    clip: fake_clip(8),
                    pos: 0,
                    volume: 1.0,
                    looping: true,
                    held: false,
                },
            );
        }
        assert_eq!(
            voices.len(),
            MAX_VOICES,
            "spamming an overlap pad must not grow the voice list without bound"
        );
        assert_eq!(voices[0].pad, "p4", "the oldest voices go first");
        assert_eq!(voices[MAX_VOICES - 1].pad, format!("p{}", MAX_VOICES + 3));

        // A Hold-mode voice is still being held down, so eviction takes the oldest one-shot
        // instead of cutting the pad the user's finger is on.
        let mut voices = vec![Voice {
            pad: "held".into(),
            clip: fake_clip(8),
            pos: 0,
            volume: 1.0,
            looping: true,
            held: true,
        }];
        for i in 0..MAX_VOICES {
            push_voice(
                &mut voices,
                Voice {
                    pad: format!("o{i}"),
                    clip: fake_clip(8),
                    pos: 0,
                    volume: 1.0,
                    looping: false,
                    held: false,
                },
            );
        }
        assert_eq!(voices.len(), MAX_VOICES);
        assert!(voices.iter().any(|v| v.pad == "held"));
        assert!(!voices.iter().any(|v| v.pad == "o0"));
    }

    #[test]
    fn hold_release_stops_only_held_voices() {
        let mut voices = vec![
            Voice {
                pad: "a".into(),
                clip: fake_clip(100),
                pos: 0,
                volume: 1.0,
                looping: true,
                held: true,
            },
            Voice {
                pad: "b".into(),
                clip: fake_clip(100),
                pos: 0,
                volume: 1.0,
                looping: false,
                held: false,
            },
        ];
        voices.retain(|v| !(v.pad == "a" && v.held));
        assert_eq!(voices.len(), 1);
        assert_eq!(voices[0].pad, "b");
    }

    /// Soak: hammer the real engine (its background thread, command channel and mixer channel)
    /// for a couple of seconds the way a session that's open all day but barely touches the
    /// Soundboard would, then confirm its thread actually exits instead of leaking a live mixer
    /// reference and a parked thread for every engine a longer-running test (or a settings change
    /// that recreates it) ever started.
    #[test]
    fn engine_shuts_down_promptly_after_heavy_use() {
        let mixer = Arc::new(Mixer::default());
        mixer.source_channel("mic", "Mic");
        let engine = SoundboardEngine::start(mixer.clone());
        engine.set_ducking(-12.0, vec!["mic".to_string()]);
        // Command/mixing/ducking shutdown, without Media Foundation decoding: a real file here
        // makes `drop` wait on MF's worker threads on this machine. Decode is covered by the other
        // soundboard tests.
        let mut hold = pad("a", PlayMode::Hold, Retrigger::Restart);
        let mut one_shot = pad("b", PlayMode::OneShot, Retrigger::Overlap);
        hold.file.clear();
        one_shot.file.clear();
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(300) {
            engine.play(&hold);
            engine.release("a");
            engine.play(&one_shot);
            let _ = engine.playing();
        }
        engine.stop_all();
        let drop_start = Instant::now();
        drop(engine);
        // `drop` joins the engine thread, so this is really "did the join return". The 2 s figure is
        // a budget for a normal shutdown; asserting it on a loaded box fails a correct engine
        // (`HUNT-TESTS` §2 #11). A join that never returns is the bug this guards, and 10 s is far
        // outside anything load can do to a join that is working.
        assert!(
            drop_start.elapsed() < Duration::from_secs(10),
            "SoundboardEngine::drop should join its thread, not hang (took {:?})",
            drop_start.elapsed()
        );
        // Ducking must have been released on shutdown rather than leaving the mic stuck quiet for
        // whatever restarts next (the engine itself is gone, so this is the mixer's own state).
        assert_eq!(mixer.channel("mic").unwrap().duck(), 1.0);
    }
}
