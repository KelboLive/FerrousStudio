//! Soundboard: pads that play short clips through the permanent "Soundboard" mixer channel.
//!
//! The engine already owns the whole playback path (`ferrous_audio::soundboard::SoundboardEngine`,
//! created by `Engine::start` and owned by the engine for its lifetime): a pad's file is decoded
//! once to 48 kHz interleaved stereo float and cached (LRU, 24 clips / 256 MiB), every playing voice
//! is mixed on its own 10 ms cadence, and the sum is pushed into the "Soundboard" [`Mixer`] channel
//! exactly like a captured source. That channel keeps its own fader/mute/tracks and goes through
//! the same master bus and brickwall limiter as every other channel. This module only marshals
//! calls into that engine; it mixes nothing and owns no state.
//!
//! ## Play is queued, not synchronous
//! [`ferrous_soundboard_play`] validates its arguments and posts a command to the soundboard
//! thread, then returns. `FERROUS_OK` means **queued**, not "decoded and audible": decoding happens
//! on that thread, and a file it cannot decode (wrong format, unreadable, missing) simply never
//! produces a voice and is logged by the engine. The shell should resolve a pad's file before
//! calling (see `docs/wip/ui-parity/SOUNDBOARD-PLAYBACK.md` for the search order), so a missing
//! file is reported as a UI reason instead of an audible silence.
//!
//! ## Pad modes and retrigger rules
//! [`FERROUS_SOUND_MODE_HOLD`] plays while the pad is held and stops on
//! [`ferrous_soundboard_release`]; the retrigger field is ignored (a second press while it is held
//! does nothing). [`FERROUS_SOUND_MODE_ONE_SHOT`] plays through once, and
//! [`FERROUS_SOUND_MODE_LOOP`] repeats until stopped. For those two the retrigger rule decides what
//! a repeated press does: restart from the top, start an overlapping voice, or stop the copy that
//! is already playing (`FERROUS_SOUND_RETRIGGER_STOP_IF_PLAYING`). The overlap rule is bounded: at
//! most 16 voices are mixed, and the oldest one-shot is dropped when the bound is reached.
//!
//! ## "Stop this pad" is a play with the stop rule
//! The engine has release (Hold voices only) and stop-all; it has no separate "stop pad X". For a
//! OneShot/Loop voice, pressing the pad again with `STOP_IF_PLAYING` removes it, which is exactly
//! the soundboard's stop toggle. Call `play` again with that rule rather than `release` for a
//! toggle/latch pad. `release` on a non-held voice is a harmless no-op.
//!
//! ## Ducking
//! [`ferrous_soundboard_set_ducking`] changes the live ducking only: while any pad sounds, the
//! named mixer channels are turned down by `db` (smoothed, never snapped), and they return to
//! unity as the last voice ends. 0 dB means off. This is not written to the engine's settings
//! snapshot; the document's `soundboard.duck_db` / `soundboard.duck_channels` remain the save
//! format, and an apply that actually changes them re-sends the live value.
//!
//! ## Threading and strings
//! Every call here is cheap and non-blocking, safe on the GUI thread: play/release/stop/ducking
//! post on an unbounded channel, and `playing` clones a small `Vec<String>` under a short mutex.
//! Fixed `char` arrays are NUL-terminated UTF-8, truncated on a character boundary by the caller's
//! copy; on input they must be NUL-terminated within the array or the call is
//! `FERROUS_E_INVALID`. The handle is taken with `try_lock`, so a synchronous settings apply
//! returns `FERROUS_E_BUSY` instead of waiting.

use std::ffi::c_char;
use std::sync::Arc;

use ferrous_audio::soundboard::SoundboardEngine;
use ferrous_core::{PlayMode, Retrigger, SoundPad};
use serde::Serialize;

use crate::engine::{as_ref, FerrousEngine};
use crate::error::{
    begin, guard, set_last_error, FerrousCode, FERROUS_E_ENGINE, FERROUS_E_INVALID, FERROUS_OK,
};
use crate::strings::{input_str, write_string};

/// A pad that plays once and stops by itself (`FerrousSoundPad::mode`).
pub const FERROUS_SOUND_MODE_ONE_SHOT: u8 = 0;
/// A pad that repeats until stopped or released.
pub const FERROUS_SOUND_MODE_LOOP: u8 = 1;
/// A pad that plays only while held; [`ferrous_soundboard_release`] stops it.
pub const FERROUS_SOUND_MODE_HOLD: u8 = 2;

/// Pressing an already-playing pad starts it over from the beginning.
pub const FERROUS_SOUND_RETRIGGER_RESTART: u8 = 0;
/// Pressing an already-playing pad starts a second, overlapping voice (bounded at 16).
pub const FERROUS_SOUND_RETRIGGER_OVERLAP: u8 = 1;
/// Pressing an already-playing pad stops it instead of starting another (the toggle rule); the
/// same call, on a pad that is not playing, starts it.
pub const FERROUS_SOUND_RETRIGGER_STOP_IF_PLAYING: u8 = 2;

/// Capacity of `FerrousSoundPad::id`, including the NUL.
pub const FERROUS_SOUND_ID_LEN: usize = 64;
/// Capacity of `FerrousSoundPad::file`, including the NUL. Windows paths can exceed `MAX_PATH`;
/// this bounds the copy without making the struct unwieldy.
pub const FERROUS_SOUND_PATH_LEN: usize = 1024;

/// The loudest ducking attenuation accepted, in dB. Values below it are clamped; 0 = off.
pub const FERROUS_SOUND_MAX_DUCK_DB: f32 = -60.0;
/// Upper bound on the channel list in [`ferrous_soundboard_set_ducking`].
pub const FERROUS_SOUND_MAX_DUCK_CHANNELS: usize = 64;

/// One pad to play. Set `struct_size` to `sizeof(FerrousSoundPad)` before the call.
///
/// `id` is the caller's stable pad id (the engine keys its voices and the playing list by it);
/// `file` is the sound file, normally an absolute path. `volume` is a linear gain on top of the
/// Soundboard channel's own fader (0.0..=2.0, 1.0 = 0 dB; clamped, NaN rejected).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FerrousSoundPad {
    pub struct_size: u32,
    /// `FERROUS_SOUND_MODE_*`.
    pub mode: u8,
    /// `FERROUS_SOUND_RETRIGGER_*`; ignored for `FERROUS_SOUND_MODE_HOLD`.
    pub retrigger: u8,
    /// Linear gain, 0.0..=2.0 (1.0 = 0 dB).
    pub volume: f32,
    /// Stable pad id, NUL-terminated UTF-8 (empty is rejected).
    pub id: [c_char; FERROUS_SOUND_ID_LEN],
    /// Sound file, NUL-terminated UTF-8 (empty is rejected; absolute is recommended).
    pub file: [c_char; FERROUS_SOUND_PATH_LEN],
}

fn pad_size() -> u32 {
    std::mem::size_of::<FerrousSoundPad>() as u32
}

/// Accepts `struct_size == 0` (legacy "unset") or at least our size; rejects older, smaller ones.
fn size_ok(struct_size: u32, ours: u32) -> bool {
    struct_size == 0 || struct_size >= ours
}

/// Reads a NUL-terminated UTF-8 string out of a fixed `char` array.
///
/// An array with no NUL is rejected rather than read past its end, and invalid UTF-8 is rejected
/// like [`input_str`] does for a `const char*`.
fn fixed_str<const N: usize>(field: &[c_char; N], what: &str) -> Result<String, FerrousCode> {
    let Some(len) = field.iter().position(|c| *c == 0) else {
        set_last_error(format!("{what} is not NUL-terminated within {N} bytes"));
        return Err(FERROUS_E_INVALID);
    };
    let bytes: Vec<u8> = field[..len].iter().map(|c| *c as u8).collect();
    match String::from_utf8(bytes) {
        Ok(text) => Ok(text),
        Err(_) => {
            set_last_error(format!("{what} is not valid UTF-8"));
            Err(FERROUS_E_INVALID)
        }
    }
}

/// Maps the ABI mode byte to the engine's enum.
fn mode_of(mode: u8) -> Result<PlayMode, FerrousCode> {
    match mode {
        FERROUS_SOUND_MODE_ONE_SHOT => Ok(PlayMode::OneShot),
        FERROUS_SOUND_MODE_LOOP => Ok(PlayMode::Loop),
        FERROUS_SOUND_MODE_HOLD => Ok(PlayMode::Hold),
        other => {
            set_last_error(format!(
                "sound pad mode {other} is not 0 (one-shot), 1 (loop) or 2 (hold)"
            ));
            Err(FERROUS_E_INVALID)
        }
    }
}

/// Maps the ABI retrigger byte to the engine's enum.
fn retrigger_of(retrigger: u8) -> Result<Retrigger, FerrousCode> {
    match retrigger {
        FERROUS_SOUND_RETRIGGER_RESTART => Ok(Retrigger::Restart),
        FERROUS_SOUND_RETRIGGER_OVERLAP => Ok(Retrigger::Overlap),
        FERROUS_SOUND_RETRIGGER_STOP_IF_PLAYING => Ok(Retrigger::StopIfPlaying),
        other => {
            set_last_error(format!(
                "sound pad retrigger {other} is not 0 (restart), 1 (overlap) or 2 (stop if playing)"
            ));
            Err(FERROUS_E_INVALID)
        }
    }
}

/// Validates a [`FerrousSoundPad`] and builds the engine's own value.
fn sound_pad_of(pad: &FerrousSoundPad) -> Result<SoundPad, FerrousCode> {
    if !size_ok(pad.struct_size, pad_size()) {
        set_last_error("struct_size is smaller than FerrousSoundPad");
        return Err(FERROUS_E_INVALID);
    }
    let mode = mode_of(pad.mode)?;
    let retrigger = retrigger_of(pad.retrigger)?;
    let id = fixed_str(&pad.id, "pad id")?;
    if id.trim().is_empty() {
        set_last_error("pad id is empty");
        return Err(FERROUS_E_INVALID);
    }
    let file = fixed_str(&pad.file, "pad file")?;
    if file.trim().is_empty() {
        set_last_error("pad file is empty: a pad needs a sound file to play");
        return Err(FERROUS_E_INVALID);
    }
    if !pad.volume.is_finite() {
        set_last_error("pad volume must be a number");
        return Err(FERROUS_E_INVALID);
    }
    Ok(SoundPad {
        id,
        name: String::new(),
        file,
        hotkey: String::new(),
        mode,
        retrigger,
        // The engine plays `volume` as a linear gain; the document's own range is 0..=2.
        volume: pad.volume.clamp(0.0, 2.0),
        color: String::new(),
    })
}

/// The live soundboard, or why it is unavailable.
fn soundboard_of(handle: *mut FerrousEngine) -> Result<Arc<SoundboardEngine>, FerrousCode> {
    // SAFETY: the caller passes the handle it received; null is reported by `as_ref`.
    let handle = unsafe { as_ref(handle) }?;
    handle.inner.try_with_running(|engine| engine.soundboard())
}

// ---------------------------------------------------------------- controls

/// Plays (or, with the stop rule, stops) one pad. `FERROUS_OK` means the command was queued.
///
/// `pad.mode` decides whether it plays once, loops, or plays while held; `pad.retrigger` decides
/// what a press does to a copy that is already playing (see the module notes). The clip is decoded
/// on the soundboard thread the first time it is used and cached after that, so a second press of
/// the same file costs no decode.
///
/// Returns `FERROUS_E_INVALID` for a null `pad`, a too-small `struct_size`, an empty id or file, a
/// non-finite volume, or an unknown mode/retrigger; `FERROUS_E_NOT_RUNNING`/`FERROUS_E_BUSY` while
/// the engine is starting, applying settings or stopped.
///
/// # Safety
/// `handle` must be live; `pad` must point to one readable `FerrousSoundPad`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_soundboard_play(
    handle: *mut FerrousEngine,
    pad: *const FerrousSoundPad,
) -> FerrousCode {
    begin();
    guard(|| {
        if pad.is_null() {
            set_last_error("null sound pad pointer");
            return FERROUS_E_INVALID;
        }
        // SAFETY: readable for one struct per the contract; null was handled above.
        let pad = unsafe { &*pad };
        let sound = match sound_pad_of(pad) {
            Ok(sound) => sound,
            Err(code) => return code,
        };
        match soundboard_of(handle) {
            Ok(soundboard) => {
                soundboard.play(&sound);
                FERROUS_OK
            }
            Err(code) => code,
        }
    })
}

/// Releases a Hold-mode pad: the voice a [`ferrous_soundboard_play`] with `FERROUS_SOUND_MODE_HOLD`
/// started stops. It is a no-op for a OneShot/Loop voice (use the stop rule there) and for an id
/// that is not sounding.
///
/// # Safety
/// `handle` must be live; `id` NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn ferrous_soundboard_release(
    handle: *mut FerrousEngine,
    id: *const c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: NUL-terminated UTF-8 per the contract; null/invalid is reported.
        let id = match unsafe { input_str(id) } {
            Ok(id) => id,
            Err(code) => return code,
        };
        if id.trim().is_empty() {
            set_last_error("pad id is empty");
            return FERROUS_E_INVALID;
        }
        match soundboard_of(handle) {
            Ok(soundboard) => {
                soundboard.release(id);
                FERROUS_OK
            }
            Err(code) => code,
        }
    })
}

/// Silences every pad, immediately.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_soundboard_stop_all(handle: *mut FerrousEngine) -> FerrousCode {
    begin();
    guard(|| match soundboard_of(handle) {
        Ok(soundboard) => {
            soundboard.stop_all();
            FERROUS_OK
        }
        Err(code) => code,
    })
}

#[derive(Serialize)]
struct PlayingJson<'a> {
    /// Pad ids audible right now, in the order the engine holds their voices.
    ids: &'a [String],
}

/// The pads that are audible right now, as `{"ids":["pad-1","pad-2"]}`.
///
/// Non-destructive and cheap (one clone of a small list under a short mutex), so it can be polled
/// at 2-4 Hz by the dock that lights the pads. Pad ids are the caller's own, untruncated.
///
/// # Safety
/// `handle` must be live; `out` writable for one `char*` (free with `ferrous_string_free`).
#[no_mangle]
pub unsafe extern "C" fn ferrous_soundboard_playing_json(
    handle: *mut FerrousEngine,
    out: *mut *mut c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        let playing = match soundboard_of(handle) {
            Ok(soundboard) => soundboard.playing(),
            Err(code) => return code,
        };
        match serde_json::to_string(&PlayingJson { ids: &playing }) {
            // SAFETY: `out` is writable per the contract.
            Ok(json) => unsafe { write_string(out, &json) },
            Err(e) => {
                set_last_error(format!("could not serialise the playing pads: {e}"));
                FERROUS_E_ENGINE
            }
        }
    })
}

/// Sets live ducking: while any pad sounds, `channels` are attenuated by `db`.
///
/// `db` is in dB, clamped to `-60..=0` (0 = off; a positive value is treated as 0). `channels` is
/// a JSON array of mixer channel ids (`["mic"]`); null is accepted as an empty list, which clears
/// the ducked set. Unknown ids are kept (a channel may appear later) but have no effect until one
/// exists. At most [`FERROUS_SOUND_MAX_DUCK_CHANNELS`] ids are accepted; duplicates are collapsed.
/// The mix fades rather than snapping, and a channel that leaves the set is released to unity
/// immediately so it cannot stay stuck quiet.
///
/// Returns `FERROUS_E_INVALID` for a NaN/infinite `db` or malformed channel JSON.
///
/// # Safety
/// `handle` must be live; `channels` null or NUL-terminated UTF-8 JSON.
#[no_mangle]
pub unsafe extern "C" fn ferrous_soundboard_set_ducking(
    handle: *mut FerrousEngine,
    db: f32,
    channels: *const c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        if !db.is_finite() {
            set_last_error("ducking must be a finite number of dB");
            return FERROUS_E_INVALID;
        }
        let mut ids: Vec<String> = Vec::new();
        if !channels.is_null() {
            // SAFETY: NUL-terminated UTF-8 per the contract; null was handled above.
            let text = match unsafe { input_str(channels) } {
                Ok(text) => text,
                Err(code) => return code,
            };
            let parsed: Vec<String> = match serde_json::from_str(text) {
                Ok(list) => list,
                Err(e) => {
                    set_last_error(format!(
                        "ducking channels must be a JSON array of channel ids: {e}"
                    ));
                    return FERROUS_E_INVALID;
                }
            };
            if parsed.len() > FERROUS_SOUND_MAX_DUCK_CHANNELS {
                set_last_error(format!(
                    "ducking accepts at most {FERROUS_SOUND_MAX_DUCK_CHANNELS} channels"
                ));
                return FERROUS_E_INVALID;
            }
            for id in parsed {
                if id.trim().is_empty() {
                    set_last_error("ducking channel id is empty");
                    return FERROUS_E_INVALID;
                }
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        match soundboard_of(handle) {
            Ok(soundboard) => {
                soundboard.set_ducking(db.clamp(FERROUS_SOUND_MAX_DUCK_DB, 0.0), ids);
                FERROUS_OK
            }
            Err(code) => code,
        }
    })
}

#[cfg(test)]
mod tests {
    use std::ffi::CStr;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use super::*;

    /// Destroys the engine even when an assertion fails.
    struct Engine(*mut FerrousEngine);

    impl Engine {
        fn new() -> Self {
            let pointer = crate::ferrous_engine_create();
            assert!(!pointer.is_null(), "engine failed to start");
            Self(pointer)
        }
    }

    impl Drop for Engine {
        fn drop(&mut self) {
            // SAFETY: created by `ferrous_engine_create` above and not destroyed yet.
            unsafe { crate::ferrous_engine_destroy(self.0) };
        }
    }

    fn pad(id: &str, file: &str, mode: u8, retrigger: u8) -> FerrousSoundPad {
        let mut pad = FerrousSoundPad {
            struct_size: pad_size(),
            mode,
            retrigger,
            volume: 1.0,
            id: [0; FERROUS_SOUND_ID_LEN],
            file: [0; FERROUS_SOUND_PATH_LEN],
        };
        for (slot, byte) in pad.id.iter_mut().zip(id.as_bytes()) {
            *slot = *byte as c_char;
        }
        for (slot, byte) in pad.file.iter_mut().zip(file.as_bytes()) {
            *slot = *byte as c_char;
        }
        pad
    }

    /// Copies an ABI string and frees it (the lenient form: null becomes an empty string).
    unsafe fn take_string(pointer: *mut c_char) -> String {
        if pointer.is_null() {
            return String::new();
        }
        // SAFETY: the ABI returns a NUL-terminated string the test owns.
        let text = unsafe { CStr::from_ptr(pointer) }
            .to_str()
            .expect("ABI strings are UTF-8")
            .to_owned();
        // SAFETY: not freed yet and came from this ABI.
        unsafe { crate::ferrous_string_free(pointer) };
        text
    }

    /// The playing list, parsed.
    unsafe fn playing(handle: *mut FerrousEngine) -> Vec<String> {
        let mut out: *mut c_char = std::ptr::null_mut();
        // SAFETY: live handle, writable out pointer.
        assert_eq!(
            unsafe { ferrous_soundboard_playing_json(handle, &mut out) },
            FERROUS_OK
        );
        // SAFETY: owned NUL-terminated JSON from the ABI.
        let value: serde_json::Value =
            serde_json::from_str(&unsafe { take_string(out) }).expect("playing JSON");
        value["ids"]
            .as_array()
            .expect("ids array")
            .iter()
            .map(|id| id.as_str().expect("id string").to_owned())
            .collect()
    }

    /// Polls until `id` is (or is not) in the playing list, or the deadline passes.
    unsafe fn wait_playing(
        handle: *mut FerrousEngine,
        id: &str,
        want: bool,
        timeout: Duration,
    ) -> bool {
        let start = Instant::now();
        loop {
            // SAFETY: live handle until the `Engine` guard drops.
            let ids = unsafe { playing(handle) };
            if ids.iter().any(|playing| playing == id) == want {
                return true;
            }
            if start.elapsed() >= timeout {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Writes a tiny 48 kHz / 16-bit / stereo PCM WAV: a 20 % 440 Hz tone, long enough for the
    /// decoder to produce samples and short enough to decode in a test.
    fn write_wav(path: &Path, milliseconds: u32) {
        const RATE: u32 = 48_000;
        let frames = RATE / 1000 * milliseconds;
        let data_len = frames * 4; // 2 channels x 16-bit
        let mut bytes = Vec::with_capacity(44 + data_len as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
        bytes.extend_from_slice(&2u16.to_le_bytes()); // stereo
        bytes.extend_from_slice(&RATE.to_le_bytes());
        bytes.extend_from_slice(&(RATE * 4).to_le_bytes()); // byte rate
        bytes.extend_from_slice(&4u16.to_le_bytes()); // block align
        bytes.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for frame in 0..frames {
            let t = frame as f32 / RATE as f32;
            let sample = (t * 440.0 * std::f32::consts::TAU).sin() * 0.2;
            let value = (sample * f32::from(i16::MAX)) as i16;
            bytes.extend_from_slice(&value.to_le_bytes());
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        std::fs::write(path, bytes).expect("write the WAV fixture");
    }

    /// A private directory for this test run's fixtures.
    fn fixture_dir() -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ferrous-ffi-soundboard-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create the fixture directory");
        dir
    }

    #[test]
    fn struct_layout_is_pinned() {
        // 4 (struct_size) + 1 (mode) + 1 (retrigger) + 2 (padding) + 4 (volume) + 64 + 1024.
        assert_eq!(std::mem::size_of::<FerrousSoundPad>(), 1100);
        assert_eq!(std::mem::align_of::<FerrousSoundPad>(), 4);
        assert_eq!(pad_size(), 1100);
        assert_eq!(FERROUS_SOUND_ID_LEN, 64);
        assert_eq!(FERROUS_SOUND_PATH_LEN, 1024);
    }

    #[test]
    fn null_arguments_and_bad_fields_are_rejected_without_touching_an_engine() {
        let good = pad("a", "C:\\sounds\\a.wav", FERROUS_SOUND_MODE_ONE_SHOT, 0);
        // Null handle: reported before anything is queued.
        assert_eq!(
            // SAFETY: a null handle is explicitly part of the contract.
            unsafe { ferrous_soundboard_play(std::ptr::null_mut(), &good) },
            FERROUS_E_INVALID
        );
        assert_eq!(
            // SAFETY: a null handle is explicitly part of the contract.
            unsafe { ferrous_soundboard_stop_all(std::ptr::null_mut()) },
            FERROUS_E_INVALID
        );
        assert_eq!(
            // SAFETY: a null id pointer is part of the contract.
            unsafe { ferrous_soundboard_release(std::ptr::null_mut(), std::ptr::null()) },
            FERROUS_E_INVALID
        );
        assert_eq!(
            // SAFETY: a null out pointer is part of the contract.
            unsafe { ferrous_soundboard_playing_json(std::ptr::null_mut(), std::ptr::null_mut()) },
            FERROUS_E_INVALID
        );

        // Field validation, still without an engine: the pad is checked before the handle.
        let mut bad = good;
        bad.file = [0; FERROUS_SOUND_PATH_LEN];
        assert_eq!(
            // SAFETY: a null handle is fine, the pad is validated first.
            unsafe { ferrous_soundboard_play(std::ptr::null_mut(), &bad) },
            FERROUS_E_INVALID
        );
        let mut bad = good;
        bad.id = [0; FERROUS_SOUND_ID_LEN];
        assert_eq!(
            // SAFETY: as above.
            unsafe { ferrous_soundboard_play(std::ptr::null_mut(), &bad) },
            FERROUS_E_INVALID
        );
        let mut bad = good;
        bad.mode = 9;
        assert_eq!(
            // SAFETY: as above.
            unsafe { ferrous_soundboard_play(std::ptr::null_mut(), &bad) },
            FERROUS_E_INVALID
        );
        let mut bad = good;
        bad.retrigger = 9;
        assert_eq!(
            // SAFETY: as above.
            unsafe { ferrous_soundboard_play(std::ptr::null_mut(), &bad) },
            FERROUS_E_INVALID
        );
        let mut bad = good;
        bad.volume = f32::NAN;
        assert_eq!(
            // SAFETY: as above.
            unsafe { ferrous_soundboard_play(std::ptr::null_mut(), &bad) },
            FERROUS_E_INVALID
        );
        let mut bad = good;
        bad.struct_size = 8;
        assert_eq!(
            // SAFETY: as above.
            unsafe { ferrous_soundboard_play(std::ptr::null_mut(), &bad) },
            FERROUS_E_INVALID
        );
    }

    #[test]
    fn a_pad_plays_releases_and_stops_against_the_engine() {
        let _guard = crate::test_engine_lock();
        let engine = Engine::new();

        // Idle: the board starts with nothing audible.
        assert!(
            // SAFETY: live handle until the guard drops.
            unsafe { playing(engine.0) }.is_empty(),
            "a fresh engine must not report a playing pad"
        );

        let dir = fixture_dir();
        let wav = dir.join("pad.wav");
        write_wav(&wav, 250);
        let file = wav.display().to_string();

        // Hold: it sounds while held and stops on release.
        let hold = pad("pad-hold", &file, FERROUS_SOUND_MODE_HOLD, 0);
        assert_eq!(
            // SAFETY: live handle, valid pad.
            unsafe { ferrous_soundboard_play(engine.0, &hold) },
            FERROUS_OK
        );
        assert!(
            // SAFETY: live handle until the guard drops.
            unsafe { wait_playing(engine.0, "pad-hold", true, Duration::from_secs(5)) },
            "a Hold pad should start sounding: {:?}",
            // SAFETY: live handle.
            unsafe { playing(engine.0) }
        );
        assert_eq!(
            // SAFETY: live handle, NUL-terminated id.
            unsafe {
                ferrous_soundboard_release(
                    engine.0,
                    std::ffi::CString::new("pad-hold").unwrap().as_ptr(),
                )
            },
            FERROUS_OK
        );
        assert!(
            // SAFETY: live handle until the guard drops.
            unsafe { wait_playing(engine.0, "pad-hold", false, Duration::from_secs(3)) },
            "release must stop a Hold voice"
        );

        // Loop: it keeps sounding until stop-all.
        let looping = pad("pad-loop", &file, FERROUS_SOUND_MODE_LOOP, 0);
        assert_eq!(
            // SAFETY: live handle, valid pad.
            unsafe { ferrous_soundboard_play(engine.0, &looping) },
            FERROUS_OK
        );
        assert!(
            // SAFETY: live handle until the guard drops.
            unsafe { wait_playing(engine.0, "pad-loop", true, Duration::from_secs(5)) },
            "a Loop pad should start sounding"
        );
        assert_eq!(
            // SAFETY: live handle.
            unsafe { ferrous_soundboard_stop_all(engine.0) },
            FERROUS_OK
        );
        assert!(
            // SAFETY: live handle until the guard drops.
            unsafe { wait_playing(engine.0, "pad-loop", false, Duration::from_secs(3)) },
            "stop_all must silence every pad"
        );

        // The stop rule silences a one-shot copy the same way the toggle pad uses it.
        let oneshot = pad(
            "pad-stop",
            &file,
            FERROUS_SOUND_MODE_ONE_SHOT,
            FERROUS_SOUND_RETRIGGER_OVERLAP,
        );
        assert_eq!(
            // SAFETY: live handle, valid pad.
            unsafe { ferrous_soundboard_play(engine.0, &oneshot) },
            FERROUS_OK
        );
        assert!(
            // SAFETY: live handle until the guard drops.
            unsafe { wait_playing(engine.0, "pad-stop", true, Duration::from_secs(5)) }
        );
        let mut stop = oneshot;
        stop.retrigger = FERROUS_SOUND_RETRIGGER_STOP_IF_PLAYING;
        assert_eq!(
            // SAFETY: live handle, valid pad.
            unsafe { ferrous_soundboard_play(engine.0, &stop) },
            FERROUS_OK
        );
        assert!(
            // SAFETY: live handle until the guard drops.
            unsafe { wait_playing(engine.0, "pad-stop", false, Duration::from_secs(3)) },
            "the stop-if-playing rule must remove the voice it is already playing"
        );

        // Ducking: validated live control. (The audible attenuation needs a device and a playing
        // pad; the shape and the range checks are what this test can assert without one.)
        assert_eq!(
            // SAFETY: live handle, valid JSON.
            unsafe {
                ferrous_soundboard_set_ducking(
                    engine.0,
                    -12.0,
                    std::ffi::CString::new(r#"["mic","desktop","mic"]"#)
                        .unwrap()
                        .as_ptr(),
                )
            },
            FERROUS_OK
        );
        assert_eq!(
            // SAFETY: null channels clears the list.
            unsafe { ferrous_soundboard_set_ducking(engine.0, 0.0, std::ptr::null()) },
            FERROUS_OK
        );
        assert_eq!(
            // SAFETY: NaN is rejected.
            unsafe { ferrous_soundboard_set_ducking(engine.0, f32::NAN, std::ptr::null()) },
            FERROUS_E_INVALID
        );
        assert_eq!(
            // SAFETY: malformed JSON is rejected.
            unsafe {
                ferrous_soundboard_set_ducking(
                    engine.0,
                    -6.0,
                    std::ffi::CString::new("not json").unwrap().as_ptr(),
                )
            },
            FERROUS_E_INVALID
        );

        let _ = std::fs::remove_file(&wav);
        let _ = std::fs::remove_dir(&dir);
    }
}
