//! Integration tests for the audio mixer ABI (`src/audio.rs`).
//!
//! Engine-backed tests share one lock so only one render/audio stack runs at a time. The
//! engine's own channels (Desktop Audio, Mic/Aux, Soundboard) exist even with no audio device,
//! so these tests need no hardware.

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::ptr;
use std::sync::{Mutex, MutexGuard, OnceLock};

use ferrous_ffi::*;

fn engine_lock() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

unsafe fn take_string(p: *mut c_char) -> String {
    assert!(!p.is_null(), "expected a string");
    let s = unsafe { CStr::from_ptr(p) }.to_str().unwrap().to_owned();
    unsafe { ferrous_string_free(p) };
    s
}

/// Destroys the engine even when an assertion fails.
struct Engine(*mut FerrousEngine);

impl Engine {
    fn new() -> Self {
        let p = ferrous_engine_create();
        assert!(!p.is_null(), "engine create failed");
        Self(p)
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        unsafe { ferrous_engine_destroy(self.0) };
    }
}

fn cstr(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn text<const N: usize>(a: &[c_char; N]) -> String {
    let bytes: Vec<u8> = a
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    String::from_utf8(bytes).unwrap()
}

fn channel() -> FerrousAudioChannel {
    // SAFETY: plain-old-data; all-zero is a valid (empty) value.
    let mut c: FerrousAudioChannel = unsafe { std::mem::zeroed() };
    c.struct_size = std::mem::size_of::<FerrousAudioChannel>() as u32;
    c
}

fn levels() -> FerrousAudioLevels {
    FerrousAudioLevels {
        struct_size: std::mem::size_of::<FerrousAudioLevels>() as u32,
        ..Default::default()
    }
}

fn get(e: &Engine, index: u32) -> FerrousAudioChannel {
    let mut c = channel();
    assert_eq!(unsafe { ferrous_audio_get(e.0, index, &mut c) }, FERROUS_OK);
    c
}

fn find(e: &Engine, id: &str) -> (u32, FerrousAudioChannel) {
    let n = unsafe { ferrous_audio_count(e.0) };
    (0..n)
        .map(|i| (i, get(e, i)))
        .find(|(_, c)| text(&c.id) == id)
        .unwrap_or_else(|| panic!("no channel {id}"))
}

#[test]
fn null_handles_and_pointers_are_rejected() {
    let id = cstr("desktop");
    let mut c = channel();
    let mut l = levels();
    let mut count = 0u32;
    unsafe {
        assert_eq!(ferrous_audio_count(ptr::null_mut()), 0);
        assert_eq!(
            ferrous_audio_get(ptr::null_mut(), 0, &mut c),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_audio_get(ptr::null_mut(), 0, ptr::null_mut()),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_audio_levels(ptr::null_mut(), id.as_ptr(), &mut l),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_audio_master_levels(ptr::null_mut(), &mut l),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_audio_set_volume(ptr::null_mut(), id.as_ptr(), 1.0),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_audio_set_muted(ptr::null_mut(), id.as_ptr(), 1),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_audio_set_tracks(ptr::null_mut(), id.as_ptr(), 1),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_audio_set_monitor(ptr::null_mut(), id.as_ptr(), 1),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_audio_set_delay_ms(ptr::null_mut(), id.as_ptr(), 1),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_audio_state_json(ptr::null_mut(), ptr::null_mut()),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_audio_snapshot(
                ptr::null_mut(),
                ptr::null_mut(),
                std::mem::size_of::<FerrousAudioStrip>() as u32,
                0,
                &mut count,
                ptr::null_mut()
            ),
            FERROUS_E_INVALID
        );
    }
}

#[test]
fn invalid_arguments_are_rejected_without_changing_anything() {
    let _g = engine_lock();
    let e = Engine::new();
    let desktop = cstr("desktop");
    let (_, before) = find(&e, "desktop");
    unsafe {
        // Unknown channel, null id, NaN, bad monitor mode.
        assert_eq!(
            ferrous_audio_set_volume(e.0, cstr("nope").as_ptr(), 1.0),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_audio_set_volume(e.0, ptr::null(), 1.0),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_audio_set_volume(e.0, desktop.as_ptr(), f32::NAN),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_audio_set_monitor(e.0, desktop.as_ptr(), 3),
            FERROUS_E_INVALID
        );
        // Out-of-range index, null out, and a struct_size too small to hold the struct.
        let mut c = channel();
        assert_eq!(ferrous_audio_get(e.0, 9_999, &mut c), FERROUS_E_INVALID);
        assert_eq!(
            ferrous_audio_get(e.0, 0, ptr::null_mut()),
            FERROUS_E_INVALID
        );
        c.struct_size = 8;
        assert_eq!(ferrous_audio_get(e.0, 0, &mut c), FERROUS_E_INVALID);
        let mut l = levels();
        l.struct_size = 4;
        assert_eq!(ferrous_audio_master_levels(e.0, &mut l), FERROUS_E_INVALID);
        assert_eq!(
            ferrous_audio_levels(e.0, desktop.as_ptr(), &mut l),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_audio_levels(e.0, desktop.as_ptr(), ptr::null_mut()),
            FERROUS_E_INVALID
        );
        // The error message names the problem.
        let mut buf = [0 as c_char; 256];
        ferrous_last_error(buf.as_mut_ptr(), buf.len());
        let msg = CStr::from_ptr(buf.as_ptr()).to_str().unwrap().to_owned();
        assert!(
            msg.contains("null output") || msg.contains("struct_size"),
            "{msg}"
        );
    }
    let (_, after) = find(&e, "desktop");
    assert_eq!(before.volume, after.volume);
    assert_eq!(before.monitor, after.monitor);
}

#[test]
fn channels_round_trip_every_control() {
    let _g = engine_lock();
    let e = Engine::new();
    let n = unsafe { ferrous_audio_count(e.0) };
    assert!(
        n >= 3,
        "desktop, mic and soundboard are always present, got {n}"
    );

    let (idx, desktop) = find(&e, "desktop");
    assert_eq!(text(&desktop.name), "Desktop Audio");
    assert_eq!(desktop.kind, FERROUS_AUDIO_KIND_DESKTOP);
    assert_eq!(find(&e, "mic").1.kind, FERROUS_AUDIO_KIND_MIC);
    assert_eq!(find(&e, "soundboard").1.kind, FERROUS_AUDIO_KIND_SOUNDBOARD);
    assert_eq!(
        desktop.struct_size as usize,
        std::mem::size_of::<FerrousAudioChannel>()
    );

    let id = cstr("desktop");
    unsafe {
        assert_eq!(ferrous_audio_set_volume(e.0, id.as_ptr(), 1.5), FERROUS_OK);
        assert_eq!(get(&e, idx).volume, 1.5);
        // The fader clamps to 0..=2.
        assert_eq!(ferrous_audio_set_volume(e.0, id.as_ptr(), 9.0), FERROUS_OK);
        assert_eq!(get(&e, idx).volume, 2.0);
        assert_eq!(ferrous_audio_set_volume(e.0, id.as_ptr(), -1.0), FERROUS_OK);
        assert_eq!(get(&e, idx).volume, 0.0);

        assert_eq!(ferrous_audio_set_muted(e.0, id.as_ptr(), 1), FERROUS_OK);
        assert_eq!(get(&e, idx).muted, 1);
        assert_eq!(ferrous_audio_set_muted(e.0, id.as_ptr(), 0), FERROUS_OK);
        assert_eq!(get(&e, idx).muted, 0);

        assert_eq!(
            ferrous_audio_set_tracks(e.0, id.as_ptr(), 0b101),
            FERROUS_OK
        );
        assert_eq!(get(&e, idx).tracks, 0b101);
        // Only six tracks exist.
        assert_eq!(
            ferrous_audio_set_tracks(e.0, id.as_ptr(), 0xFFFF_FFFF),
            FERROUS_OK
        );
        assert_eq!(get(&e, idx).tracks, 0b11_1111);

        for mode in [
            FERROUS_AUDIO_MONITOR_ONLY,
            FERROUS_AUDIO_MONITOR_AND_OUTPUT,
            FERROUS_AUDIO_MONITOR_OFF,
        ] {
            assert_eq!(
                ferrous_audio_set_monitor(e.0, id.as_ptr(), mode),
                FERROUS_OK
            );
            assert_eq!(get(&e, idx).monitor, mode);
        }

        assert_eq!(
            ferrous_audio_set_delay_ms(e.0, id.as_ptr(), 250),
            FERROUS_OK
        );
        assert_eq!(get(&e, idx).delay_ms, 250);
        assert_eq!(
            ferrous_audio_set_delay_ms(e.0, id.as_ptr(), 1_000_000),
            FERROUS_OK
        );
        assert_eq!(get(&e, idx).delay_ms, 5000);

        // The same state shows up in the JSON (untruncated, non-destructive).
        let mut out = ptr::null_mut();
        assert_eq!(ferrous_audio_set_volume(e.0, id.as_ptr(), 0.75), FERROUS_OK);
        assert_eq!(ferrous_audio_state_json(e.0, &mut out), FERROUS_OK);
        let v: serde_json::Value = serde_json::from_str(&take_string(out)).unwrap();
        assert_eq!(v["max_tracks"], 6);
        let ch = v["channels"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == "desktop")
            .expect("desktop in state json");
        assert_eq!(ch["kind"], "desktop");
        assert_eq!(ch["volume"], 0.75);
        assert_eq!(ch["tracks"], 0b11_1111);
        assert_eq!(ch["delay_ms"], 5000);
        assert!(v["selected_devices"].is_object());
    }
}

#[test]
fn snapshot_reports_every_channel_and_master() {
    let _g = engine_lock();
    let e = Engine::new();
    let stride = std::mem::size_of::<FerrousAudioStrip>() as u32;
    let n = unsafe { ferrous_audio_count(e.0) };

    // A zero-capacity call just counts.
    let mut count = 99u32;
    assert_eq!(
        unsafe {
            ferrous_audio_snapshot(e.0, ptr::null_mut(), stride, 0, &mut count, ptr::null_mut())
        },
        FERROUS_OK
    );
    assert_eq!(count, n);

    let mut strips: Vec<FerrousAudioStrip> = (0..n)
        .map(|_| FerrousAudioStrip {
            channel: channel(),
            levels: levels(),
        })
        .collect();
    let mut master = levels();
    assert_eq!(
        unsafe {
            ferrous_audio_snapshot(e.0, strips.as_mut_ptr(), stride, n, &mut count, &mut master)
        },
        FERROUS_OK
    );
    assert_eq!(count, n);
    for (i, s) in strips.iter().enumerate() {
        let direct = get(&e, i as u32);
        assert_eq!(text(&s.channel.id), text(&direct.id));
        assert_eq!(s.channel.kind, direct.kind);
        assert_eq!(s.levels.struct_size, levels().struct_size);
        // No audio is flowing, so no meter has anything to report.
        assert!(s.levels.valid == 0 || s.levels.peak_l >= 0.0);
    }
    assert_eq!(master.struct_size, levels().struct_size);

    // Capacity smaller than the channel count: only that many are written, the total is reported.
    let mut one = [FerrousAudioStrip {
        channel: channel(),
        levels: levels(),
    }];
    assert_eq!(
        unsafe {
            ferrous_audio_snapshot(
                e.0,
                one.as_mut_ptr(),
                stride,
                1,
                &mut count,
                ptr::null_mut(),
            )
        },
        FERROUS_OK
    );
    assert_eq!(count, n);

    // A caller built against a different strip layout is refused rather than corrupted.
    assert_eq!(
        unsafe {
            ferrous_audio_snapshot(
                e.0,
                one.as_mut_ptr(),
                stride + 4,
                1,
                &mut count,
                ptr::null_mut(),
            )
        },
        FERROUS_E_INVALID
    );
    assert_eq!(
        unsafe {
            ferrous_audio_snapshot(
                e.0,
                one.as_mut_ptr(),
                stride,
                1,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        },
        FERROUS_E_INVALID
    );
    assert_eq!(
        unsafe {
            ferrous_audio_snapshot(e.0, ptr::null_mut(), stride, 1, &mut count, ptr::null_mut())
        },
        FERROUS_E_INVALID
    );

    // The standalone readers work too (but are meant for tooling, not alongside the snapshot).
    let mut l = levels();
    assert_eq!(
        unsafe { ferrous_audio_master_levels(e.0, &mut l) },
        FERROUS_OK
    );
    assert_eq!(
        unsafe { ferrous_audio_levels(e.0, cstr("mic").as_ptr(), &mut l) },
        FERROUS_OK
    );
}

#[test]
fn devices_json_lists_outputs_and_inputs() {
    let mut out = ptr::null_mut();
    assert_eq!(unsafe { ferrous_audio_devices_json(&mut out) }, FERROUS_OK);
    let v: serde_json::Value = serde_json::from_str(&unsafe { take_string(out) }).unwrap();
    assert!(v["outputs"].is_array());
    assert!(v["inputs"].is_array());
    assert_eq!(
        unsafe { ferrous_audio_devices_json(ptr::null_mut()) },
        FERROUS_E_INVALID
    );
}
