//! Audio mixer: channel list, controls, meters and devices.
//!
//! The mixer belongs to the engine behind the handle, so this module only reads and writes
//! `ferrous_audio::Mixer` state. Nothing is copied or cached: volume/balance/mute/tracks/monitor/
//! delay are the engine's own atomics, and meters are the engine's own `LevelTap`s.
//!
//! ## Threading
//! Everything here is non-blocking and may be called from the GUI thread. The calls take the
//! engine lock only long enough to clone an `Arc<Mixer>` (`FERROUS_E_AGAIN` while the engine is
//! starting, `FERROUS_E_BUSY` while settings apply or a synchronous command holds it). The one
//! exception is [`ferrous_audio_devices_json`], which asks the OS for its device lists: call it
//! from a worker thread.
//!
//! ## Meters have exactly one consumer
//! `LevelTap::take()` is destructive: it returns the peak/RMS accumulated since the previous call//! and resets it. **The Qt shell must read meters from one place, once per timer tick**, through
//! [`ferrous_audio_snapshot`]. Do not also call [`ferrous_audio_levels`] or
//! [`ferrous_audio_master_levels`] for the same channels, or each reader sees only part of the
//! signal. Everything else (`get`, `state_json`) is non-destructive. The decaying peak-hold value
//! (`held_*`) is non-destructive and safe to read anywhere.
//!
//! `valid` means "this snapshot has a reading", not "audio arrived": every mixer tick (100 Hz)
//! feeds the meters, silence included, so a silent channel reports `valid = 1` with zero peaks and
//! its bar falls. Only a snapshot with **no tick between it and the previous read** reports
//! `valid = 0`. The pushed signal itself is returned to exactly one reader.
//!
//! ## Strings and ids
//! Fixed `char` arrays are NUL-terminated UTF-8, truncated on a character boundary. Channel ids
//! are at most 63 bytes in practice; a longer id would not round-trip through the struct, so use
//! [`ferrous_audio_state_json`] (untruncated) when in doubt.
//!
//! ## Solo and the master fader
//! Solo is **global (per channel, not per track)**: while any channel is soloed, the channels
//! that are not are silent in every track send *and* in the monitor mix, with their mute state
//! and fader untouched, so clearing the last solo restores exactly the previous audible set. A
//! muted channel stays silent even when soloed. Set it with [`ferrous_audio_set_solo`]; the state
//! is in [`ferrous_audio_state_json`] (`"solo"`).
//!
//! The master fader ([`ferrous_audio_set_master_volume`]) is a post-mix gain for every track and
//! the monitor mix, linear 0.0..=2.0 like a channel fader (1.0 = 0 dB); `"master_volume"` in the
//! JSON.
//!
//! ## Master monitor and the master limiter
//! [`ferrous_audio_set_master_monitor`] is a **master-bus tap on the monitor device**, not a
//! channel mode: `FERROUS_AUDIO_MONITOR_OFF`, `_ONLY` and `_AND_OUTPUT` decide what the monitor
//! device plays from the post-fader, post-limiter master bus (track 1). It never reads or writes a
//! channel's own monitor mode, so toggling it cannot move a per-channel ◉. `_ONLY` plays the
//! master *instead of* the per-channel monitor sum (the channel modes are kept and resume
//! unchanged); `_AND_OUTPUT` adds the master to that sum. Outputs are identical in every mode: the
//! master bus is what the stream and the recording carry. Reported as `"master_monitor"` (0, 1, 2,
//! the same encoding as a channel's `monitor`) in [`ferrous_audio_state_json`].
//!
//! A brickwall peak limiter holds the master bus at -0.8 dBFS, post-fader and post-mute. It has no
//! bypass and no threshold setter: the ceiling is the engine's constant
//! ([`ferrous_audio::MASTER_LIMITER_THRESHOLD_DB`]) and a mix below it passes through untouched.
//! [`ferrous_audio_master_limiter`] reads the ceiling and the measured gain reduction (dB, 0 = not
//! limiting) non-destructively, so it can be polled with the meters;
//! [`ferrous_audio_state_json`]'s `"master_limiter"` object carries the same values for a slow
//! poll. Keep the two out of step with nothing: they read the same atomics.
//!
//! ## Snapshots and struct size
//! `FerrousAudioChannel`, `FerrousAudioLevels` and `FerrousAudioStrip` are full to the last byte
//! and pinned by `tests/header/audio_smoke.c`; `struct_size` is validated as *at least* our size,
//! so a shorter struct is refused, not interpreted. Solo, balance and the master fader therefore
//! live in the setter/JSON surface above rather than in the per-frame snapshot: adding them there
//! needs a deliberate ABI change (new fields plus size-negotiating writes, and a new strip
//! stride).
//!
//! ## Devices
//! [`ferrous_audio_set_device`] switches the Desktop Audio (output/loopback) or Mic/Aux (input)
//! device at runtime. It blocks while the device thread opens the new stream, so call it from a
//! worker thread like [`ferrous_audio_devices_json`]. A failed switch keeps the previous device
//! running and returns `FERROUS_E_ENGINE` with a message naming it.
//!
//! A successful switch is also recorded in the engine's settings snapshot
//! (`audio.desktop_device` / `audio.mic_device`), so [`crate::ferrous_engine_settings_json`] and
//! the shell's next save carry the device that is actually open; a failed switch leaves both the
//! live device and the snapshot alone. That is bookkeeping only: nothing is reopened, and a later
//! apply of the same document no longer sees a device change and does not restart audio.

use std::ffi::c_char;
use std::sync::Arc;

use ferrous_audio::{
    AudioChannel, DeviceKind, DeviceSwitchError, Levels, Mixer, MonitorMode, MAX_DELAY_MS,
    MAX_TRACKS,
};
use serde::Serialize;

use crate::engine::{as_ref, FerrousEngine};
use crate::error::{
    begin, guard, set_last_error, FerrousCode, FERROUS_E_ENGINE, FERROUS_E_INVALID,
    FERROUS_E_NOT_RUNNING, FERROUS_E_TIMEOUT, FERROUS_OK,
};
use crate::strings::{input_str, write_string};

/// Channel kinds, in `FerrousAudioChannel::kind`.
pub const FERROUS_AUDIO_KIND_DESKTOP: u8 = 0;
/// The Mic/Aux input.
pub const FERROUS_AUDIO_KIND_MIC: u8 = 1;
/// The Soundboard channel.
pub const FERROUS_AUDIO_KIND_SOUNDBOARD: u8 = 2;
/// An extra device channel from the audio settings (for example a GoXLR channel).
pub const FERROUS_AUDIO_KIND_DEVICE: u8 = 3;
/// A channel fed by a source (media file, capture card); it disappears with its source.
pub const FERROUS_AUDIO_KIND_SOURCE: u8 = 4;

/// Monitoring modes accepted by [`ferrous_audio_set_monitor`] and [`ferrous_audio_set_master_monitor`].
pub const FERROUS_AUDIO_MONITOR_OFF: u8 = 0;
/// Play through the monitor device only (not into the outputs). For the master, play the master
/// bus on the monitor device instead of the per-channel monitor sum.
pub const FERROUS_AUDIO_MONITOR_ONLY: u8 = 1;
/// Play through the monitor device and into the outputs. For the master, add the limited master
/// bus to the per-channel monitor sum.
pub const FERROUS_AUDIO_MONITOR_AND_OUTPUT: u8 = 2;

/// Device kinds accepted by [`ferrous_audio_set_device`]: an input (Mic/Aux) device.
pub const FERROUS_AUDIO_DEVICE_INPUT: u8 = 0;
/// An output device, captured through WASAPI loopback for Desktop Audio.
pub const FERROUS_AUDIO_DEVICE_OUTPUT: u8 = 1;

/// Capacity of `FerrousAudioChannel::id`, including the NUL.
pub const FERROUS_AUDIO_ID_LEN: usize = 64;
/// Capacity of `FerrousAudioChannel::name`, including the NUL.
pub const FERROUS_AUDIO_NAME_LEN: usize = 128;

/// One mixer channel's state (non-destructive). Set `struct_size` to `sizeof` before the call.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FerrousAudioChannel {
    pub struct_size: u32,
    /// Bitmask of the tracks (bit 0 = track 1) the channel is mixed into.
    pub tracks: u32,
    /// Sync offset in milliseconds.
    pub delay_ms: u32,
    /// Fader, linear, 0.0..=2.0 (1.0 = 0 dB).
    pub volume: f32,
    /// Peak-hold of the last chunk after filters and gain (decays; non-destructive).
    pub peak: f32,
    /// `FERROUS_AUDIO_KIND_*`.
    pub kind: u8,
    pub muted: u8,
    /// Something is actually feeding the channel.
    pub active: u8,
    /// `FERROUS_AUDIO_MONITOR_*`.
    pub monitor: u8,
    /// Stable id, NUL-terminated UTF-8.
    pub id: [c_char; FERROUS_AUDIO_ID_LEN],
    /// Display name, NUL-terminated UTF-8.
    pub name: [c_char; FERROUS_AUDIO_NAME_LEN],
}

/// Peak/RMS since the previous read (destructive), plus the non-destructive peak-hold.
/// Set `struct_size` to `sizeof` before the call.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FerrousAudioLevels {
    pub struct_size: u32,
    /// 1 if audio arrived since the previous read; otherwise the peak/RMS fields are 0.
    pub valid: u32,
    /// Linear peak since the previous read, left and right.
    pub peak_l: f32,
    pub peak_r: f32,
    /// Linear RMS since the previous read, left and right.
    pub rms_l: f32,
    pub rms_r: f32,
    /// Decaying peak-hold for the meter's falling bar (non-destructive).
    pub held_l: f32,
    pub held_r: f32,
}

/// A channel and its levels, as filled by [`ferrous_audio_snapshot`].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FerrousAudioStrip {
    pub channel: FerrousAudioChannel,
    pub levels: FerrousAudioLevels,
}

fn levels_size() -> u32 {
    std::mem::size_of::<FerrousAudioLevels>() as u32
}

fn channel_size() -> u32 {
    std::mem::size_of::<FerrousAudioChannel>() as u32
}

/// Copies `s` into a NUL-terminated array, cutting on a character boundary.
fn copy_cstr<const N: usize>(dst: &mut [c_char; N], s: &str) {
    dst.fill(0);
    let mut end = s.len().min(N - 1);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    for (d, b) in dst.iter_mut().zip(s.as_bytes()[..end].iter()) {
        *d = *b as c_char;
    }
}

fn kind_of(id: &str, device_ids: &[String]) -> u8 {
    match id {
        "desktop" => FERROUS_AUDIO_KIND_DESKTOP,
        "mic" => FERROUS_AUDIO_KIND_MIC,
        "soundboard" => FERROUS_AUDIO_KIND_SOUNDBOARD,
        _ if device_ids.iter().any(|d| d == id) => FERROUS_AUDIO_KIND_DEVICE,
        _ => FERROUS_AUDIO_KIND_SOURCE,
    }
}

fn kind_name(kind: u8) -> &'static str {
    match kind {
        FERROUS_AUDIO_KIND_DESKTOP => "desktop",
        FERROUS_AUDIO_KIND_MIC => "mic",
        FERROUS_AUDIO_KIND_SOUNDBOARD => "soundboard",
        FERROUS_AUDIO_KIND_DEVICE => "device",
        _ => "source",
    }
}

fn fill_channel(out: &mut FerrousAudioChannel, ch: &AudioChannel, kind: u8) {
    out.struct_size = channel_size();
    out.tracks = ch.tracks();
    out.delay_ms = ch.delay_ms();
    out.volume = ch.volume();
    out.peak = ch.peak();
    out.kind = kind;
    out.muted = u8::from(ch.muted());
    out.active = u8::from(ch.active());
    out.monitor = ch.monitor() as u8;
    copy_cstr(&mut out.id, &ch.id);
    copy_cstr(&mut out.name, &ch.name.lock());
}

fn fill_levels(out: &mut FerrousAudioLevels, taken: Option<Levels>, held: [f32; 2]) {
    *out = FerrousAudioLevels {
        struct_size: levels_size(),
        held_l: held[0],
        held_r: held[1],
        ..Default::default()
    };
    if let Some(l) = taken {
        out.valid = 1;
        out.peak_l = l.peak[0];
        out.peak_r = l.peak[1];
        out.rms_l = l.rms[0];
        out.rms_r = l.rms[1];
    }
}

fn blank_channel() -> FerrousAudioChannel {
    FerrousAudioChannel {
        struct_size: channel_size(),
        tracks: 0,
        delay_ms: 0,
        volume: 0.0,
        peak: 0.0,
        kind: 0,
        muted: 0,
        active: 0,
        monitor: 0,
        id: [0; FERROUS_AUDIO_ID_LEN],
        name: [0; FERROUS_AUDIO_NAME_LEN],
    }
}

/// Accepts `struct_size == 0` (legacy "unset") or at least our size; rejects older, smaller ones.
fn size_ok(struct_size: u32, ours: u32) -> bool {
    struct_size == 0 || struct_size >= ours
}

/// The live mixer and the ids of the settings-defined device channels.
fn mixer_of(handle: *mut FerrousEngine) -> Result<(Arc<Mixer>, Vec<String>), FerrousCode> {
    // SAFETY: the caller passes the handle it received; null is handled in `as_ref`.
    let handle = unsafe { as_ref(handle) }?;
    handle.inner.try_with_running(|engine| {
        let devices = engine
            .settings()
            .audio
            .extra_inputs
            .iter()
            .map(|e| e.id.clone())
            .collect();
        (engine.mixer(), devices)
    })
}

fn channel_of(
    handle: *mut FerrousEngine,
    id: *const c_char,
) -> Result<Arc<AudioChannel>, FerrousCode> {
    // SAFETY: `id` is NUL-terminated UTF-8 per the contract; null/invalid is reported.
    let id = unsafe { input_str(id) }?;
    let (mixer, _) = mixer_of(handle)?;
    mixer.channel(id).ok_or_else(|| {
        set_last_error(format!("no audio channel \"{id}\""));
        FERROUS_E_INVALID
    })
}

// ---------------------------------------------------------------- reads

/// Number of mixer channels right now. 0 if the engine is not running. The list can change
/// (sources come and go), so re-read it each timer tick or use [`ferrous_audio_snapshot`].
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_audio_count(handle: *mut FerrousEngine) -> u32 {
    begin();
    let mut count = 0;
    let _ = guard(|| {
        if let Ok((mixer, _)) = mixer_of(handle) {
            count = mixer.channels().len() as u32;
        }
        FERROUS_OK
    });
    count
}

/// Fills `out` with channel `index` (display order). Non-destructive.
///
/// Returns `FERROUS_E_INVALID` for a null pointer, a too-small `struct_size` or an index out of
/// range.
///
/// # Safety
/// `handle` must be live; `out` writable for one `FerrousAudioChannel`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_audio_get(
    handle: *mut FerrousEngine,
    index: u32,
    out: *mut FerrousAudioChannel,
) -> FerrousCode {
    begin();
    guard(|| {
        if out.is_null() {
            set_last_error("null output pointer");
            return FERROUS_E_INVALID;
        }
        // SAFETY: writable per the contract.
        let out = unsafe { &mut *out };
        if !size_ok(out.struct_size, channel_size()) {
            set_last_error("struct_size is smaller than FerrousAudioChannel");
            return FERROUS_E_INVALID;
        }
        *out = blank_channel();
        let (mixer, devices) = match mixer_of(handle) {
            Ok(m) => m,
            Err(code) => return code,
        };
        let channels = mixer.channels();
        let Some(ch) = channels.get(index as usize) else {
            set_last_error(format!("no audio channel at index {index}"));
            return FERROUS_E_INVALID;
        };
        fill_channel(out, ch, kind_of(&ch.id, &devices));
        FERROUS_OK
    })
}

/// **Destructive** peak/RMS of one channel since the previous read. Prefer
/// [`ferrous_audio_snapshot`]; see the module notes on the single meter consumer.
///
/// # Safety
/// `handle` must be live; `id` NUL-terminated UTF-8; `out` writable.
#[no_mangle]
pub unsafe extern "C" fn ferrous_audio_levels(
    handle: *mut FerrousEngine,
    id: *const c_char,
    out: *mut FerrousAudioLevels,
) -> FerrousCode {
    begin();
    guard(|| {
        if out.is_null() {
            set_last_error("null output pointer");
            return FERROUS_E_INVALID;
        }
        // SAFETY: writable per the contract.
        let out = unsafe { &mut *out };
        if !size_ok(out.struct_size, levels_size()) {
            set_last_error("struct_size is smaller than FerrousAudioLevels");
            return FERROUS_E_INVALID;
        }
        let ch = match channel_of(handle, id) {
            Ok(c) => c,
            Err(code) => return code,
        };
        let held = ch.peak();
        fill_levels(out, ch.levels.take(), [held, held]);
        FERROUS_OK
    })
}

/// **Destructive** master (track 1) peak/RMS since the previous read, plus the master peak-hold.
///
/// # Safety
/// `handle` must be live; `out` writable.
#[no_mangle]
pub unsafe extern "C" fn ferrous_audio_master_levels(
    handle: *mut FerrousEngine,
    out: *mut FerrousAudioLevels,
) -> FerrousCode {
    begin();
    guard(|| {
        if out.is_null() {
            set_last_error("null output pointer");
            return FERROUS_E_INVALID;
        }
        // SAFETY: writable per the contract.
        let out = unsafe { &mut *out };
        if !size_ok(out.struct_size, levels_size()) {
            set_last_error("struct_size is smaller than FerrousAudioLevels");
            return FERROUS_E_INVALID;
        }
        let (mixer, _) = match mixer_of(handle) {
            Ok(m) => m,
            Err(code) => return code,
        };
        fill_levels(
            out,
            mixer.master_levels.take(),
            [mixer.master_peak[0].get(), mixer.master_peak[1].get()],
        );
        FERROUS_OK
    })
}

/// The master brickwall limiter's state (non-destructive). Set `struct_size` to `sizeof` before
/// the call.
///
/// The ceiling is fixed at -0.8 dBFS in this ABI generation and there is no bypass, so `enabled`
/// is always 1: a mix under the ceiling passes through the limiter untouched instead of being
/// switched in and out. `reduction_db` is the measured gain reduction for the last mix tick
/// (0.0 = not limiting), held with the meter ballistics so a poll cannot miss a transient.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FerrousAudioMasterLimiter {
    pub struct_size: u32,
    /// 1 while the limiter is engaged (always 1 in this generation).
    pub enabled: u32,
    /// Ceiling in dBFS (`ferrous_audio::MASTER_LIMITER_THRESHOLD_DB`, -0.8).
    pub threshold_db: f32,
    /// Gain reduction in dB, >= 0.0, decaying (0.0 = the mix is under the ceiling).
    pub reduction_db: f32,
}

fn limiter_size() -> u32 {
    std::mem::size_of::<FerrousAudioMasterLimiter>() as u32
}

/// Reads the master limiter's ceiling and measured gain reduction (non-destructive, safe to poll
/// at the meter rate). See [`FerrousAudioMasterLimiter`].
///
/// # Safety
/// `handle` must be live; `out` writable for one `FerrousAudioMasterLimiter`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_audio_master_limiter(
    handle: *mut FerrousEngine,
    out: *mut FerrousAudioMasterLimiter,
) -> FerrousCode {
    begin();
    guard(|| {
        if out.is_null() {
            set_last_error("null output pointer");
            return FERROUS_E_INVALID;
        }
        // SAFETY: writable per the contract.
        let out = unsafe { &mut *out };
        if !size_ok(out.struct_size, limiter_size()) {
            set_last_error("struct_size is smaller than FerrousAudioMasterLimiter");
            return FERROUS_E_INVALID;
        }
        let (mixer, _) = match mixer_of(handle) {
            Ok(m) => m,
            Err(code) => return code,
        };
        *out = FerrousAudioMasterLimiter {
            struct_size: limiter_size(),
            enabled: u32::from(mixer.master_limiter_enabled()),
            threshold_db: mixer.master_limiter_threshold_db(),
            reduction_db: mixer.limiter_reduction_db(),
        };
        FERROUS_OK
    })
}

/// EBU R128 readings for one track or the master (non-destructive). Set `struct_size` to
/// `sizeof` before the call; `valid` uses bit 0 integrated, 1 short-term, 2 true peak, 3 LRA.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FerrousAudioLoudness {
    pub struct_size: u32,
    pub valid: u32,
    pub integrated_lufs: f32,
    pub short_term_lufs: f32,
    pub true_peak_dbtp: f32,
    pub lra_lu: f32,
    /// Mixer loudness-clock milliseconds when the reading was published (0 = never).
    pub updated_ms: u64,
}

fn loudness_size() -> u32 {
    std::mem::size_of::<FerrousAudioLoudness>() as u32
}

fn fill_loudness(out: &mut FerrousAudioLoudness, s: &ferrous_audio::LoudnessSnapshot) {
    out.valid = 0;
    out.integrated_lufs = 0.0;
    out.short_term_lufs = 0.0;
    out.true_peak_dbtp = 0.0;
    out.lra_lu = 0.0;
    if let Some(v) = s.integrated_lufs {
        out.integrated_lufs = v;
        out.valid |= 1;
    }
    if let Some(v) = s.short_term_lufs {
        out.short_term_lufs = v;
        out.valid |= 2;
    }
    if let Some(v) = s.true_peak_dbtp {
        out.true_peak_dbtp = v;
        out.valid |= 4;
    }
    if let Some(v) = s.lra_lu {
        out.lra_lu = v;
        out.valid |= 8;
    }
    out.updated_ms = s.updated_ms;
}

/// Reads one track's loudness (0-based track index, `0..6`).
///
/// # Safety
/// `handle` must be live; `out` must be writable for one `FerrousAudioLoudness`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_audio_loudness(
    handle: *mut FerrousEngine,
    track: u32,
    out: *mut FerrousAudioLoudness,
) -> FerrousCode {
    begin();
    guard(|| {
        if out.is_null() {
            set_last_error("null output pointer");
            return FERROUS_E_INVALID;
        }
        // SAFETY: writable per the contract.
        let out = unsafe { &mut *out };
        if !size_ok(out.struct_size, loudness_size()) {
            set_last_error("struct_size is smaller than FerrousAudioLoudness");
            return FERROUS_E_INVALID;
        }
        if track as usize >= MAX_TRACKS {
            set_last_error("track must be smaller than the track count");
            return FERROUS_E_INVALID;
        }
        let (mixer, _) = match mixer_of(handle) {
            Ok(m) => m,
            Err(code) => return code,
        };
        fill_loudness(out, &mixer.track_loudness(track as usize));
        FERROUS_OK
    })
}

/// Reads the master loudness (track 1 after the master fader).
///
/// # Safety
/// `handle` must be live; `out` must be writable for one `FerrousAudioLoudness`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_audio_master_loudness(
    handle: *mut FerrousEngine,
    out: *mut FerrousAudioLoudness,
) -> FerrousCode {
    begin();
    guard(|| {
        if out.is_null() {
            set_last_error("null output pointer");
            return FERROUS_E_INVALID;
        }
        // SAFETY: writable per the contract.
        let out = unsafe { &mut *out };
        if !size_ok(out.struct_size, loudness_size()) {
            set_last_error("struct_size is smaller than FerrousAudioLoudness");
            return FERROUS_E_INVALID;
        }
        let (mixer, _) = match mixer_of(handle) {
            Ok(m) => m,
            Err(code) => return code,
        };
        fill_loudness(out, &mixer.master_loudness());
        FERROUS_OK
    })
}

/// Clears every loudness window. Takes effect on the analysis thread within one tick.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_audio_loudness_reset(handle: *mut FerrousEngine) -> FerrousCode {
    begin();
    guard(|| match mixer_of(handle) {
        Ok((mixer, _)) => {
            mixer.reset_loudness();
            FERROUS_OK
        }
        Err(code) => code,
    })
}

/// The mixer's loudness clock in milliseconds; compare with `updated_ms` to see how old a reading
/// is. Returns 0 when the engine is not running.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_audio_loudness_clock_ms(
    handle: *mut FerrousEngine,
    out: *mut u64,
) -> FerrousCode {
    begin();
    guard(|| {
        if out.is_null() {
            set_last_error("null output pointer");
            return FERROUS_E_INVALID;
        }
        let value = match mixer_of(handle) {
            Ok((mixer, _)) => mixer.loudness_clock_ms(),
            Err(_) => 0,
        };
        // SAFETY: writable per the contract.
        unsafe { *out = value };
        FERROUS_OK
    })
}
/// One-call mixer poll for the Qt timer: fills up to `capacity` strips (channel state plus
/// levels) and the master levels. **This is the sole meter reader**; it takes each channel's
/// levels (destructively) exactly once.
///
/// `strip_size` must equal `sizeof(FerrousAudioStrip)` (the array stride), else
/// `FERROUS_E_INVALID`. `*out_count` receives the number of channels; if it exceeds `capacity`,
/// only the first `capacity` strips were written and read (the rest keep their meters), so grow
/// the buffer and poll again. `master` may be null.
///
/// # Safety
/// `handle` must be live; `strips` writable for `capacity` elements (may be null when `capacity`
/// is 0); `out_count` writable; `master` null or writable.
#[no_mangle]
pub unsafe extern "C" fn ferrous_audio_snapshot(
    handle: *mut FerrousEngine,
    strips: *mut FerrousAudioStrip,
    strip_size: u32,
    capacity: u32,
    out_count: *mut u32,
    master: *mut FerrousAudioLevels,
) -> FerrousCode {
    begin();
    guard(|| {
        if out_count.is_null() || (strips.is_null() && capacity > 0) {
            set_last_error("null output pointer");
            return FERROUS_E_INVALID;
        }
        if strip_size as usize != std::mem::size_of::<FerrousAudioStrip>() {
            set_last_error("strip_size does not match sizeof(FerrousAudioStrip)");
            return FERROUS_E_INVALID;
        }
        // SAFETY: writable per the contract.
        unsafe { *out_count = 0 };
        if !master.is_null() {
            // SAFETY: writable per the contract.
            let master = unsafe { &mut *master };
            if !size_ok(master.struct_size, levels_size()) {
                set_last_error("struct_size is smaller than FerrousAudioLevels");
                return FERROUS_E_INVALID;
            }
        }
        let (mixer, devices) = match mixer_of(handle) {
            Ok(m) => m,
            Err(code) => return code,
        };
        let channels = mixer.channels();
        // SAFETY: writable per the contract.
        unsafe { *out_count = channels.len() as u32 };
        for (i, ch) in channels.iter().take(capacity as usize).enumerate() {
            // SAFETY: `i < capacity`, and the array is writable for `capacity` elements.
            let strip = unsafe { &mut *strips.add(i) };
            strip.channel = blank_channel();
            fill_channel(&mut strip.channel, ch, kind_of(&ch.id, &devices));
            let held = ch.peak();
            fill_levels(&mut strip.levels, ch.levels.take(), [held, held]);
        }
        if !master.is_null() {
            // SAFETY: writable per the contract.
            let master = unsafe { &mut *master };
            fill_levels(
                master,
                mixer.master_levels.take(),
                [mixer.master_peak[0].get(), mixer.master_peak[1].get()],
            );
        }
        FERROUS_OK
    })
}

// ---------------------------------------------------------------- controls

/// Sets a channel's fader (linear; clamped to 0.0..=2.0, 1.0 = 0 dB). NaN is rejected.
///
/// # Safety
/// `handle` must be live; `id` NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn ferrous_audio_set_volume(
    handle: *mut FerrousEngine,
    id: *const c_char,
    volume: f32,
) -> FerrousCode {
    begin();
    guard(|| {
        if volume.is_nan() {
            set_last_error("volume must be a number");
            return FERROUS_E_INVALID;
        }
        match channel_of(handle, id) {
            Ok(ch) => {
                ch.set_volume(volume);
                FERROUS_OK
            }
            Err(code) => code,
        }
    })
}

/// Sets a channel's stereo balance: -1.0 (hard left) … 1.0 (hard right), 0.0 = centre.
///
/// The law is linear and attenuate-only: the side the balance moves away from is scaled down,
/// the near side stays at unity, so balance never makes a channel louder than its fader. Values
/// outside -1.0..=1.0 are clamped (like the fader); NaN is rejected and changes nothing. This is
/// the live control for a source; persist the value with `ferrous_source_update_json`'s
/// `audio_balance`, which refuses out-of-range values instead of clamping.
///
/// # Safety
/// `handle` must be live; `id` NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn ferrous_audio_set_balance(
    handle: *mut FerrousEngine,
    id: *const c_char,
    balance: f32,
) -> FerrousCode {
    begin();
    guard(|| {
        if balance.is_nan() {
            set_last_error("balance must be a number");
            return FERROUS_E_INVALID;
        }
        match channel_of(handle, id) {
            Ok(ch) => {
                ch.set_balance(balance);
                FERROUS_OK
            }
            Err(code) => code,
        }
    })
}

/// Mutes (non-zero) or unmutes (0) a channel.
///
/// # Safety
/// `handle` must be live; `id` NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn ferrous_audio_set_muted(
    handle: *mut FerrousEngine,
    id: *const c_char,
    muted: u8,
) -> FerrousCode {
    begin();
    guard(|| match channel_of(handle, id) {
        Ok(ch) => {
            ch.set_muted(muted != 0);
            FERROUS_OK
        }
        Err(code) => code,
    })
}

/// Sets the tracks (bit 0 = track 1) a channel is mixed into. Bits above track 6 are dropped.
///
/// # Safety
/// `handle` must be live; `id` NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn ferrous_audio_set_tracks(
    handle: *mut FerrousEngine,
    id: *const c_char,
    mask: u32,
) -> FerrousCode {
    begin();
    guard(|| match channel_of(handle, id) {
        Ok(ch) => {
            ch.set_tracks(mask);
            FERROUS_OK
        }
        Err(code) => code,
    })
}

/// Sets the monitoring mode: `FERROUS_AUDIO_MONITOR_OFF`, `_ONLY` or `_AND_OUTPUT`. Anything else
/// is `FERROUS_E_INVALID`.
///
/// This is a **per-channel** mode (what that channel sends to the monitor device). The master bus
/// has its own, independent tap in [`ferrous_audio_set_master_monitor`]; neither call changes the
/// other's state.
///
/// # Safety
/// `handle` must be live; `id` NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn ferrous_audio_set_monitor(
    handle: *mut FerrousEngine,
    id: *const c_char,
    mode: u8,
) -> FerrousCode {
    begin();
    guard(|| {
        let mode = match mode {
            FERROUS_AUDIO_MONITOR_OFF => MonitorMode::Off,
            FERROUS_AUDIO_MONITOR_ONLY => MonitorMode::MonitorOnly,
            FERROUS_AUDIO_MONITOR_AND_OUTPUT => MonitorMode::MonitorAndOutput,
            other => {
                set_last_error(format!("monitor mode {other} is not 0, 1 or 2"));
                return FERROUS_E_INVALID;
            }
        };
        match channel_of(handle, id) {
            Ok(ch) => {
                ch.set_monitor(mode);
                FERROUS_OK
            }
            Err(code) => code,
        }
    })
}

/// Sets a channel's sync offset in milliseconds (clamped to the engine's maximum, 5000).
///
/// # Safety
/// `handle` must be live; `id` NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn ferrous_audio_set_delay_ms(
    handle: *mut FerrousEngine,
    id: *const c_char,
    delay_ms: u32,
) -> FerrousCode {
    begin();
    guard(|| match channel_of(handle, id) {
        Ok(ch) => {
            ch.set_delay_ms(delay_ms.min(MAX_DELAY_MS));
            FERROUS_OK
        }
        Err(code) => code,
    })
}

/// Solos (non-zero) or unsolos (0) a channel.
///
/// Solo is global: while any channel is soloed, the channels that are not are silent in every
/// track send and in monitoring. Mute state and the fader are untouched, so clearing the last
/// solo restores exactly the previous audible set (a muted channel stays silent).
///
/// # Safety
/// `handle` must be live; `id` NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn ferrous_audio_set_solo(
    handle: *mut FerrousEngine,
    id: *const c_char,
    solo: u8,
) -> FerrousCode {
    begin();
    guard(|| match channel_of(handle, id) {
        Ok(ch) => {
            ch.set_solo(solo != 0);
            FERROUS_OK
        }
        Err(code) => code,
    })
}

/// Sets the master gain applied after the per-channel mix (linear, clamped to 0.0..=2.0,
/// 1.0 = 0 dB). NaN is rejected and changes nothing.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_audio_set_master_volume(
    handle: *mut FerrousEngine,
    volume: f32,
) -> FerrousCode {
    begin();
    guard(|| {
        if volume.is_nan() {
            set_last_error("master volume must be a number");
            return FERROUS_E_INVALID;
        }
        match mixer_of(handle) {
            Ok((mixer, _)) => {
                mixer.set_master_volume(volume);
                FERROUS_OK
            }
            Err(code) => code,
        }
    })
}

/// Mutes or unmutes the post-mix master. The fader keeps its position, so
/// unmuting restores exactly the gain it showed; `"master_muted"` in the state
/// JSON reports the flag.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_audio_set_master_mute(
    handle: *mut FerrousEngine,
    muted: bool,
) -> FerrousCode {
    begin();
    guard(|| match mixer_of(handle) {
        Ok((mixer, _)) => {
            mixer.set_master_muted(muted);
            FERROUS_OK
        }
        Err(code) => code,
    })
}

/// Sets the **master monitor** mode: what the monitor device plays from the post-fader,
/// post-limiter master bus. `FERROUS_AUDIO_MONITOR_OFF` (0), `_ONLY` (1) or `_AND_OUTPUT` (2);
/// anything else is `FERROUS_E_INVALID`.
///
/// This is a master-bus tap, not a channel mode: it never reads or writes any channel's
/// `ferrous_audio_set_monitor` state, so a per-channel ◉ does not move. `_ONLY` plays the master
/// instead of the per-channel monitor sum (the channels keep their modes and resume unchanged when
/// the master monitor is switched off); `_AND_OUTPUT` adds the master to that sum. Track outputs
/// are unaffected by all three modes.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_audio_set_master_monitor(
    handle: *mut FerrousEngine,
    mode: u8,
) -> FerrousCode {
    begin();
    guard(|| {
        let mode = match mode {
            FERROUS_AUDIO_MONITOR_OFF => MonitorMode::Off,
            FERROUS_AUDIO_MONITOR_ONLY => MonitorMode::MonitorOnly,
            FERROUS_AUDIO_MONITOR_AND_OUTPUT => MonitorMode::MonitorAndOutput,
            other => {
                set_last_error(format!("master monitor mode {other} is not 0, 1 or 2"));
                return FERROUS_E_INVALID;
            }
        };
        match mixer_of(handle) {
            Ok((mixer, _)) => {
                mixer.set_master_monitor(mode);
                FERROUS_OK
            }
            Err(code) => code,
        }
    })
}

/// Records a successful live switch in the engine's settings snapshot.
///
/// The switch has already happened; this only makes the engine's `Settings` say the same thing,
/// so [`crate::ferrous_engine_settings_json`] and the shell's next save carry the device the mixer
/// is using. Nothing is reopened. If the engine is busy with a settings apply, that apply owns the
/// document and the live switch still stands, so a bookkeeping failure is logged rather than
/// reported: the call returns `FERROUS_OK`, and the stale thread-local error is cleared so the
/// caller does not see a failure that did not happen.
fn record_selected_device(handle: *mut FerrousEngine, kind: DeviceKind, device: Option<&str>) {
    let recorded = (|| {
        // SAFETY: `handle` was validated by `mixer_of` in the caller.
        let handle = unsafe { as_ref(handle) }?;
        handle.inner.with_running(|engine| {
            engine.set_audio_device_setting(kind, device.map(str::to_string));
        })
    })();
    if let Err(code) = recorded {
        log::warn!(
            "ferrous-ffi: the audio device switched but the settings snapshot was not updated \
             (code {code})"
        );
        begin();
    }
}

/// Switches the input (Mic/Aux) or output (Desktop Audio loopback) capture device at runtime.
///
/// `kind` is `FERROUS_AUDIO_DEVICE_INPUT` or `_OUTPUT`; `id` is a label from
/// [`ferrous_audio_devices_json`], or null/empty for the system default. The engine opens and
/// starts the new stream before dropping the old one, so a failure changes nothing audible: it
/// returns `FERROUS_E_ENGINE` and the message names the device still in use. Unknown kinds are
/// `FERROUS_E_INVALID`, a missing device thread is `FERROUS_E_NOT_RUNNING`, and a driver that
/// does not answer in five seconds is `FERROUS_E_TIMEOUT` (the switch may still complete).
///
/// Opening a device can take hundreds of milliseconds, so call this from a worker thread, not
/// from the GUI thread's timer.
///
/// A successful switch is recorded in the settings snapshot (`audio.mic_device` for an input,
/// `audio.desktop_device` for an output; null for the system default), so
/// [`crate::ferrous_engine_settings_json`] reports the device that is open and a saved document
/// keeps it. A failed switch changes neither the live device nor the snapshot. Recording is
/// bookkeeping only: the audio engine is not restarted, and a later
/// [`crate::ferrous_engine_apply_settings`] with the same device does not restart it either.
///
/// # Safety
/// `handle` must be live; `id` null or NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn ferrous_audio_set_device(
    handle: *mut FerrousEngine,
    kind: u8,
    id: *const c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        let kind = match kind {
            FERROUS_AUDIO_DEVICE_INPUT => DeviceKind::Input,
            FERROUS_AUDIO_DEVICE_OUTPUT => DeviceKind::Output,
            other => {
                set_last_error(format!(
                    "audio device kind {other} is not 0 (input) or 1 (output)"
                ));
                return FERROUS_E_INVALID;
            }
        };
        // Null or empty selects the system default; a non-empty id must be valid UTF-8.
        let name = if id.is_null() {
            None
        } else {
            // SAFETY: NUL-terminated UTF-8 per the contract; null was handled above.
            match unsafe { input_str(id) } {
                Ok(text) if text.trim().is_empty() => None,
                Ok(text) => Some(text.to_string()),
                Err(code) => return code,
            }
        };
        let (mixer, _) = match mixer_of(handle) {
            Ok(m) => m,
            Err(code) => return code,
        };
        match mixer.set_device(kind, name.as_deref()) {
            Ok(()) => {
                record_selected_device(handle, kind, name.as_deref());
                FERROUS_OK
            }
            Err(DeviceSwitchError::NotRunning) => {
                set_last_error("the audio device thread is not running");
                FERROUS_E_NOT_RUNNING
            }
            Err(DeviceSwitchError::Open(message)) => {
                set_last_error(message);
                FERROUS_E_ENGINE
            }
            Err(DeviceSwitchError::Timeout) => {
                set_last_error(
                    "the audio device thread did not answer within five seconds; \
                     the switch may still complete",
                );
                FERROUS_E_TIMEOUT
            }
        }
    })
}

// ---------------------------------------------------------------- JSON

#[derive(Serialize)]
struct ChannelJson {
    id: String,
    name: String,
    kind: &'static str,
    volume: f32,
    /// -1.0 (left) … 1.0 (right), 0.0 = centre.
    balance: f32,
    muted: bool,
    /// Soloed (global: see the module notes).
    solo: bool,
    active: bool,
    /// 0 off, 1 monitor only, 2 monitor and output.
    monitor: u8,
    tracks: u32,
    delay_ms: u32,
    /// Audio queued for the mixer; a health readout.
    buffered_ms: f32,
}

#[derive(Serialize)]
struct SelectedDevices {
    desktop: Option<String>,
    mic: Option<String>,
    monitor: Option<String>,
}

#[derive(Serialize)]
struct MasterLimiterJson {
    /// Always true: the limiter has no bypass (see `FerrousAudioMasterLimiter`).
    enabled: bool,
    /// Ceiling in dBFS (-0.8).
    threshold_db: f32,
    /// Measured gain reduction in dB, >= 0.0 (0.0 = the mix is under the ceiling).
    reduction_db: f32,
}

#[derive(Serialize)]
struct StateJson {
    channels: Vec<ChannelJson>,
    max_tracks: usize,
    /// Post-mix master gain (linear, 1.0 = 0 dB).
    master_volume: f32,
    /// Post-mix master mute; the fader keeps its position while this is true.
    master_muted: bool,
    /// Master monitor mode: 0 off, 1 monitor only, 2 monitor and output. Same encoding as a
    /// channel's `monitor`, but a property of the master bus (see `ferrous_audio_set_master_monitor`).
    master_monitor: u8,
    /// The master brickwall limiter's fixed ceiling and measured gain reduction.
    master_limiter: MasterLimiterJson,
    selected_devices: SelectedDevices,
}

/// The slow mixer state as JSON, non-destructive and untruncated: channels (id, name, kind,
/// volume, balance, muted, solo, active, monitor, tracks, delay_ms, buffered_ms), the track count,
/// the master gain, the master mute, the **master monitor** mode, the **master limiter**'s
/// threshold and gain reduction, and the devices the engine is capturing from right now. Poll at
/// 1-4 Hz or on change; use [`ferrous_audio_snapshot`] for the per-frame fader/meter data and
/// [`ferrous_audio_master_limiter`] for the per-frame gain-reduction readout.
///
/// `balance`, `master_monitor` and `master_limiter` are JSON-only: the per-frame structs are pinned
/// at their published sizes, so the state poll is where a shell reads them.
///
/// # Safety
/// `handle` must be live; `out` writable for one `char*` (free with `ferrous_string_free`).
#[no_mangle]
pub unsafe extern "C" fn ferrous_audio_state_json(
    handle: *mut FerrousEngine,
    out: *mut *mut c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller passes the handle it received.
        let handle = match unsafe { as_ref(handle) } {
            Ok(h) => h,
            Err(code) => return code,
        };
        let state = handle.inner.try_with_running(|engine| {
            let audio = &engine.settings().audio;
            let devices: Vec<String> = audio.extra_inputs.iter().map(|e| e.id.clone()).collect();
            let mixer = engine.mixer();
            let live = mixer.selected_devices();
            let channels = mixer
                .channels()
                .iter()
                .map(|ch| ChannelJson {
                    id: ch.id.clone(),
                    name: ch.name.lock().clone(),
                    kind: kind_name(kind_of(&ch.id, &devices)),
                    volume: ch.volume(),
                    balance: ch.balance(),
                    muted: ch.muted(),
                    solo: ch.solo(),
                    active: ch.active(),
                    monitor: ch.monitor() as u8,
                    tracks: ch.tracks(),
                    delay_ms: ch.delay_ms(),
                    buffered_ms: ch.buffered_ms(),
                })
                .collect();
            StateJson {
                channels,
                max_tracks: MAX_TRACKS,
                master_volume: mixer.master_volume(),
                master_muted: mixer.master_muted(),
                master_monitor: mixer.master_monitor() as u8,
                master_limiter: MasterLimiterJson {
                    enabled: mixer.master_limiter_enabled(),
                    threshold_db: mixer.master_limiter_threshold_db(),
                    reduction_db: mixer.limiter_reduction_db(),
                },
                // The live selection, read from the mixer rather than the settings snapshot, so a
                // runtime switch (including `None` = system default) is reported here as soon as
                // the device thread took it.
                selected_devices: SelectedDevices {
                    desktop: live.desktop,
                    mic: live.mic,
                    monitor: live.monitor,
                },
            }
        });
        let state = match state {
            Ok(s) => s,
            Err(code) => return code,
        };
        match serde_json::to_string(&state) {
            // SAFETY: `out` is writable per the contract.
            Ok(json) => unsafe { write_string(out, &json) },
            Err(e) => {
                set_last_error(format!("could not serialise the audio state: {e}"));
                crate::error::FERROUS_E_ENGINE
            }
        }
    })
}

#[derive(Serialize)]
struct DevicesJson {
    /// Output devices (desktop audio is captured from these by loopback; also the monitor list).
    outputs: Vec<String>,
    /// Input (recording) devices, for the mic and extra channels.
    inputs: Vec<String>,
}

/// The audio devices the OS reports, as `{"outputs":[...],"inputs":[...]}`. Needs no engine, but
/// enumerating devices can take a moment: call it from a worker thread, not the GUI thread.
///
/// # Safety
/// `out` writable for one `char*` (free with `ferrous_string_free`).
#[no_mangle]
pub unsafe extern "C" fn ferrous_audio_devices_json(out: *mut *mut c_char) -> FerrousCode {
    begin();
    guard(|| {
        let devices = DevicesJson {
            outputs: ferrous_audio::list_output_devices(),
            inputs: ferrous_audio::list_input_devices(),
        };
        match serde_json::to_string(&devices) {
            // SAFETY: `out` is writable per the contract.
            Ok(json) => unsafe { write_string(out, &json) },
            Err(e) => {
                set_last_error(format!("could not serialise the device list: {e}"));
                crate::error::FERROUS_E_ENGINE
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FERROUS_OK;

    fn text<const N: usize>(a: &[c_char; N]) -> String {
        let bytes: Vec<u8> = a
            .iter()
            .take_while(|c| **c != 0)
            .map(|c| *c as u8)
            .collect();
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn copy_cstr_terminates_and_cuts_on_a_char_boundary() {
        let mut a = [1 as c_char; 8];
        copy_cstr(&mut a, "mic");
        assert_eq!(text(&a), "mic");
        assert_eq!(a[3], 0);
        // 7 bytes fit: "aaaaaa" + a 2-byte char would need 8, so it is dropped whole.
        copy_cstr(&mut a, "aaaaaaé");
        assert_eq!(text(&a), "aaaaaa");
        copy_cstr(&mut a, "é");
        assert_eq!(text(&a), "é");
    }

    #[test]
    fn struct_layout_is_pinned() {
        // tests/header/audio_smoke.c asserts the same numbers from the C side.
        assert_eq!(std::mem::size_of::<FerrousAudioChannel>(), 216);
        assert_eq!(std::mem::size_of::<FerrousAudioLevels>(), 32);
        assert_eq!(std::mem::size_of::<FerrousAudioStrip>(), 248);
        assert_eq!(std::mem::align_of::<FerrousAudioStrip>(), 4);
        // Additive 1.1 struct: u32 struct_size, u32 enabled, f32 threshold, f32 reduction.
        assert_eq!(std::mem::size_of::<FerrousAudioMasterLimiter>(), 16);
        assert_eq!(std::mem::align_of::<FerrousAudioMasterLimiter>(), 4);
    }

    #[test]
    fn kinds_follow_the_id() {
        let devices = vec!["goxlr-chat".to_string()];
        assert_eq!(kind_of("desktop", &devices), FERROUS_AUDIO_KIND_DESKTOP);
        assert_eq!(kind_of("mic", &devices), FERROUS_AUDIO_KIND_MIC);
        assert_eq!(
            kind_of("soundboard", &devices),
            FERROUS_AUDIO_KIND_SOUNDBOARD
        );
        assert_eq!(kind_of("goxlr-chat", &devices), FERROUS_AUDIO_KIND_DEVICE);
        assert_eq!(kind_of("src-1", &devices), FERROUS_AUDIO_KIND_SOURCE);
        assert_eq!(kind_name(FERROUS_AUDIO_KIND_DEVICE), "device");
    }

    #[test]
    fn size_guard_accepts_unset_and_newer_but_not_older() {
        assert!(size_ok(0, 32));
        assert!(size_ok(32, 32));
        assert!(size_ok(40, 32));
        assert!(!size_ok(16, 32));
    }

    #[test]
    fn levels_fill_zeroes_without_audio_and_copies_with_it() {
        let mut l = FerrousAudioLevels::default();
        fill_levels(&mut l, None, [0.5, 0.25]);
        assert_eq!((l.valid, l.peak_l, l.held_l, l.held_r), (0, 0.0, 0.5, 0.25));
        assert_eq!(l.struct_size, levels_size());
        fill_levels(
            &mut l,
            Some(Levels {
                peak: [0.9, 0.8],
                rms: [0.3, 0.2],
            }),
            [0.0, 0.0],
        );
        assert_eq!(
            (l.valid, l.peak_l, l.peak_r, l.rms_l, l.rms_r),
            (1, 0.9, 0.8, 0.3, 0.2)
        );
    }

    // ---- engine-backed: a live device switch is recorded in the settings snapshot.

    /// Copies an ABI string and frees it.
    unsafe fn take_string(pointer: *mut c_char) -> String {
        assert!(!pointer.is_null(), "expected a non-null ABI string");
        // SAFETY: the ABI returns a NUL-terminated string the test owns.
        let text = unsafe { std::ffi::CStr::from_ptr(pointer) }
            .to_str()
            .expect("ABI strings are UTF-8")
            .to_owned();
        // SAFETY: not freed yet and came from this ABI.
        unsafe { crate::ferrous_string_free(pointer) };
        text
    }

    /// The engine's settings document (`ferrous_engine_settings_json`) as a value.
    unsafe fn settings_json(handle: *mut FerrousEngine) -> serde_json::Value {
        let mut out: *mut c_char = std::ptr::null_mut();
        // SAFETY: live handle, writable out pointer.
        assert_eq!(
            unsafe { crate::ferrous_engine_settings_json(handle, &mut out) },
            FERROUS_OK
        );
        // SAFETY: owned NUL-terminated JSON from the ABI.
        serde_json::from_str(&unsafe { take_string(out) }).expect("settings JSON")
    }

    /// A real endpoint label for `kind`, or `None` when the machine reports none.
    fn first_device(kind: DeviceKind) -> Option<String> {
        let mut out: *mut c_char = std::ptr::null_mut();
        // SAFETY: writable out pointer; the call needs no engine.
        assert_eq!(unsafe { ferrous_audio_devices_json(&mut out) }, FERROUS_OK);
        // SAFETY: owned NUL-terminated JSON from the ABI.
        let list: serde_json::Value =
            serde_json::from_str(&unsafe { take_string(out) }).expect("device list JSON");
        let key = match kind {
            DeviceKind::Input => "inputs",
            // The monitor is an output endpoint; the ABI's device list only distinguishes
            // input/output, so a test helper that asks for one gets the output list.
            DeviceKind::Output | DeviceKind::Monitor => "outputs",
        };
        list[key]
            .as_array()
            .and_then(|devices| devices.first())
            .and_then(|device| device.as_str())
            .map(str::to_owned)
    }

    #[test]
    fn a_successful_device_switch_is_recorded_in_the_settings_snapshot() {
        let _g = engine_lock();
        let handle = crate::ferrous_engine_create();
        assert!(!handle.is_null(), "engine failed to start");
        let cases = [
            (FERROUS_AUDIO_DEVICE_INPUT, DeviceKind::Input, "mic_device"),
            (
                FERROUS_AUDIO_DEVICE_OUTPUT,
                DeviceKind::Output,
                "desktop_device",
            ),
        ];
        for (abi_kind, kind, field) in cases {
            // The engine starts from defaults: no named device for either channel.
            assert!(
                // SAFETY: live handle until destroyed below.
                (unsafe { settings_json(handle) })["audio"][field].is_null(),
                "{field} should start as the system default"
            );
            let Some(device) = first_device(kind) else {
                eprintln!("no {field} endpoint on this machine; switch test skipped");
                continue;
            };
            let wanted = std::ffi::CString::new(device.clone()).unwrap();
            // SAFETY: live handle, NUL-terminated id.
            let switched = unsafe { ferrous_audio_set_device(handle, abi_kind, wanted.as_ptr()) };
            if switched != FERROUS_OK {
                // A listed endpoint can still refuse to open (busy or exclusive); that is a
                // machine configuration, not this bookkeeping, and the failure test covers the
                // refusal path.
                eprintln!("could not open \"{device}\" for {field} ({switched}); skipped");
                // SAFETY: as above.
                assert!((unsafe { settings_json(handle) })["audio"][field].is_null());
                continue;
            }
            // SAFETY: as above.
            let after = unsafe { settings_json(handle) };
            assert_eq!(
                after["audio"][field].as_str(),
                Some(device.as_str()),
                "a successful {field} switch must be recorded in the settings snapshot"
            );

            // Back to the system default: the snapshot follows to null.
            // SAFETY: as above; a null id is the documented "system default".
            assert_eq!(
                unsafe { ferrous_audio_set_device(handle, abi_kind, std::ptr::null()) },
                FERROUS_OK
            );
            // SAFETY: as above.
            assert!(
                (unsafe { settings_json(handle) })["audio"][field].is_null(),
                "{field} should return to the system default in the snapshot"
            );
        }
        // SAFETY: created above, destroyed once.
        unsafe { crate::ferrous_engine_destroy(handle) };
    }

    #[test]
    fn a_failed_device_switch_leaves_the_settings_snapshot_unchanged() {
        let _g = engine_lock();
        let handle = crate::ferrous_engine_create();
        assert!(!handle.is_null(), "engine failed to start");
        // SAFETY: live handle until destroyed below.
        let before = unsafe { settings_json(handle) };
        // A label no OS reports: the open fails before anything is swapped.
        let missing = std::ffi::CString::new("ferrous-test-no-such-device").unwrap();
        for (abi_kind, field) in [
            (FERROUS_AUDIO_DEVICE_INPUT, "mic_device"),
            (FERROUS_AUDIO_DEVICE_OUTPUT, "desktop_device"),
        ] {
            // SAFETY: live handle, NUL-terminated id.
            assert_eq!(
                unsafe { ferrous_audio_set_device(handle, abi_kind, missing.as_ptr()) },
                FERROUS_E_ENGINE,
                "{field}: a missing device is an open failure"
            );
            let message = crate::error::last_error_message().expect("a reason for the refusal");
            assert!(
                message.contains("ferrous-test-no-such-device"),
                "{field}: the message should name the device: {message}"
            );
            // SAFETY: as above.
            let after = unsafe { settings_json(handle) };
            assert_eq!(
                after["audio"][field], before["audio"][field],
                "{field}: a failed switch must not change the setting"
            );
        }
        // Nothing at all changed, not just the two device fields.
        // SAFETY: as above.
        assert_eq!(unsafe { settings_json(handle) }, before);

        // Only input (0) and output (1) exist; an unknown kind changes nothing either.
        // SAFETY: as above.
        assert_eq!(
            unsafe { ferrous_audio_set_device(handle, 2, missing.as_ptr()) },
            FERROUS_E_INVALID
        );
        // SAFETY: as above.
        assert_eq!(unsafe { settings_json(handle) }, before);
        // SAFETY: created above, destroyed once.
        unsafe { crate::ferrous_engine_destroy(handle) };
    }

    // ---- engine-backed: a source channel's meters through the single snapshot consumer.

    fn engine_lock() -> std::sync::MutexGuard<'static, ()> {
        crate::test_engine_lock()
    }

    #[test]
    fn snapshot_reads_a_source_channels_meters_exactly_once() {
        let _g = engine_lock();
        let handle = crate::ferrous_engine_create();
        assert!(!handle.is_null());
        // A source channel the way a media source creates one; keep the Arc so it survives.
        // SAFETY: the handle is live until destroyed below.
        let mixer = mixer_of(handle).map(|(m, _)| m).expect("mixer");
        let ch = mixer.source_channel("test-source", "Test Source");
        let stride = std::mem::size_of::<FerrousAudioStrip>() as u32;
        let find = |strips: &[FerrousAudioStrip]| {
            strips
                .iter()
                .position(|s| text(&s.channel.id) == "test-source")
                .expect("source channel in snapshot")
        };
        let mut seen = None;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline && seen.is_none() {
            // Half-scale square wave, 10 ms of stereo.
            ch.push(&vec![0.5f32; 960]);
            std::thread::sleep(std::time::Duration::from_millis(30));
            let mut count = 0u32;
            let mut strips: Vec<FerrousAudioStrip> = (0..16)
                .map(|_| FerrousAudioStrip {
                    channel: blank_channel(),
                    levels: FerrousAudioLevels::default(),
                })
                .collect();
            // SAFETY: strips is writable for 16 elements; count is writable.
            let code = unsafe {
                ferrous_audio_snapshot(
                    handle,
                    strips.as_mut_ptr(),
                    stride,
                    16,
                    &mut count,
                    std::ptr::null_mut(),
                )
            };
            assert_eq!(code, FERROUS_OK);
            let i = find(&strips[..count as usize]);
            assert_eq!(strips[i].channel.kind, FERROUS_AUDIO_KIND_SOURCE);
            assert_eq!(strips[i].channel.active, 1);
            if strips[i].levels.valid == 1 {
                seen = Some(strips[i].levels);
            }
        }
        let l = seen.expect("the mixer never reported levels for the pushed audio");
        assert!(l.peak_l > 0.0 && l.peak_l <= 1.0, "{}", l.peak_l);
        assert!(l.rms_l > 0.0 && l.rms_l <= l.peak_l + 1e-6);
        // The contract is a single *reader*, not "no new reading". The mixer ticks every 10 ms and
        // a tick with no audio still feeds silence, so a silent channel reports a **valid zero**
        // reading (its bar falls to zero); only a take with no tick between two calls is `None`.
        // What must never happen is the pushed 0.5 signal being reported twice. So wait for the
        // meter to fall (a zero reading after the audio stopped), then take one more snapshot
        // after at least one more tick and require silence there too - no assumption about how
        // long the mixer thread takes to catch up under a loaded, parallel workspace run.
        let take = || {
            let mut strips: Vec<FerrousAudioStrip> = (0..16)
                .map(|_| FerrousAudioStrip {
                    channel: blank_channel(),
                    levels: FerrousAudioLevels::default(),
                })
                .collect();
            let mut count = 0u32;
            // SAFETY: strips is writable for 16 elements; count is writable.
            let code = unsafe {
                ferrous_audio_snapshot(
                    handle,
                    strips.as_mut_ptr(),
                    stride,
                    16,
                    &mut count,
                    std::ptr::null_mut(),
                )
            };
            assert_eq!(code, FERROUS_OK);
            (strips, count)
        };
        let quiet = |strips: &[FerrousAudioStrip], count: u32| {
            let i = find(&strips[..count as usize]);
            strips[i].levels.valid == 0 || strips[i].levels.peak_l.abs() < 1e-6
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut fell = false;
        while std::time::Instant::now() < deadline && !fell {
            let (strips, count) = take();
            fell = quiet(&strips, count);
            if !fell {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        assert!(
            fell,
            "the mixer never reported a zero reading after the pushed audio stopped"
        );
        // At least one more mixer tick, then one more read: silence, never the 0.5 peak again.
        std::thread::sleep(std::time::Duration::from_millis(30));
        let (one, count) = take();
        let i = find(&one[..count as usize]);
        assert!(
            one[i].levels.valid == 0 || one[i].levels.peak_l.abs() < 1e-6,
            "the pushed signal's meters were read twice (valid {}, peak {})",
            one[i].levels.valid,
            one[i].levels.peak_l
        );
        drop(ch);
        drop(mixer);
        // SAFETY: created above, destroyed once.
        unsafe { crate::ferrous_engine_destroy(handle) };
    }
}
