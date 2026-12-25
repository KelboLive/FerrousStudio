# Soundboard playback — ABI, mixing path and verification

Status: **wired, not yet rebuilt**. The Rust ABI, the Qt store and the dock
gestures are in place. `include/ferrous.h` must be regenerated before the Qt
shell builds (the store includes `FerrousSoundPad`), and no build/`ferrous_qt`
run has been made from this lane.

Engine side was already complete: `crates/ferrous-audio/src/soundboard.rs`
(`SoundboardEngine`, owned at `crates/ferrous-engine/src/lib.rs:2026`,
`Engine::soundboard()` at `:2049`). This work adds the C ABI over it and makes
the Qt dock drive it.

## 1. ABI surface (`crates/ferrous-ffi/src/soundboard.rs`)

```c
#define FERROUS_SOUND_MODE_ONE_SHOT              0
#define FERROUS_SOUND_MODE_LOOP                  1
#define FERROUS_SOUND_MODE_HOLD                  2

#define FERROUS_SOUND_RETRIGGER_RESTART          0
#define FERROUS_SOUND_RETRIGGER_OVERLAP          1
#define FERROUS_SOUND_RETRIGGER_STOP_IF_PLAYING  2

#define FERROUS_SOUND_ID_LEN                     64     /* including NUL */
#define FERROUS_SOUND_PATH_LEN                   1024   /* including NUL */
#define FERROUS_SOUND_MAX_DUCK_DB                -60.0f
#define FERROUS_SOUND_MAX_DUCK_CHANNELS          64

typedef struct FerrousSoundPad {
    uint32_t struct_size;                    /* sizeof(FerrousSoundPad) = 1100 */
    uint8_t  mode;                           /* FERROUS_SOUND_MODE_* */
    uint8_t  retrigger;                      /* FERROUS_SOUND_RETRIGGER_*; Hold ignores it */
    float    volume;                         /* linear 0..=2 (1.0 = 0 dB), clamped */
    char     id[FERROUS_SOUND_ID_LEN];       /* stable pad id; empty is rejected */
    char     file[FERROUS_SOUND_PATH_LEN];   /* sound file; empty is rejected */
} FerrousSoundPad;

FerrousCode ferrous_soundboard_play(FerrousEngine *handle, const FerrousSoundPad *pad);
FerrousCode ferrous_soundboard_release(FerrousEngine *handle, const char *id);
FerrousCode ferrous_soundboard_stop_all(FerrousEngine *handle);
FerrousCode ferrous_soundboard_playing_json(FerrousEngine *handle, char **out);
FerrousCode ferrous_soundboard_set_ducking(FerrousEngine *handle, float db,
                                           const char *channels_json);
```

* **Play is queued.** `FERROUS_OK` means the command reached the soundboard
  thread, not that the file decoded. A decode failure is an engine warning and
  no voice; the shell resolves the file first and reports a missing one.
* `struct_size` follows the audio convention: `0` or `>= sizeof` accepted, a
  smaller struct is refused. Strings must be NUL-terminated inside their array
  and valid UTF-8.
* `playing_json` is `{"ids":["pad-1","pad-2"]}`; a Rust-owned string to free
  with `ferrous_string_free`. Non-destructive, so it can be polled.
* `set_ducking` takes a JSON array (`["mic"]`); `NULL` clears the set. `db` is
  clamped to `-60..=0`, NaN/infinite is `FERROUS_E_INVALID`, duplicates
  collapse, more than 64 ids is `FERROUS_E_INVALID`. Live-only: the settings
  document (`soundboard.duck_db`, `soundboard.duck_channels`) is still the save
  format.
* Every call uses `try_lock` on the handle: starting/applying/stopped returns
  `FERROUS_E_AGAIN` / `FERROUS_E_BUSY` / `FERROUS_E_NOT_RUNNING`, never blocks.

Exports are in `crates/ferrous-ffi/src/lib.rs` (`pub use soundboard::{...}`), so
cbindgen puts them in the header.

## 2. Gesture → engine mapping (Qt)

| Pad model | Engine call |
|---|---|
| `holdMode: "momentary"` | `play(mode=HOLD)`; release → `release(id)` |
| `holdMode: "latch"` | `play(mode=ONE_SHOT)` with the pad's retrigger rule |
| `holdMode: "toggle"` | `play(mode=LOOP)`; a second press → `play(..., STOP_IF_PLAYING)` |
| retrigger `restart/overlap/stop` | `RESTART/OVERLAP/STOP_IF_PLAYING` |
| **Stop all** | `stop_all()` |
| Editor **Test** | `play(mode=ONE_SHOT, retrigger=RESTART)` regardless of the pad's mode (a pad that is already looping has its own voice restarted, since the user started it) |
| missing/old DLL, engine down, file not found | no call; `playbackStatus` names the reason |

The engine has **no per-pad stop**. `release` only removes a Hold voice, so a
toggle/latch stop re-issues the play with the stop rule: the engine removes the
voice it already owns. That same call would *start* a pad that is not playing,
so the store only issues it for a pad the playing poll (or the bounded 2 s
startup grace) believes is sounding; a stop that arrives while the first press
is still decoding is deferred to the first poll that confirms the voice.

## 3. Mixing path

```
pad press → SoundboardEngine::play(SoundPad)          (ferrous-audio, per-id voices)
          → decode once (Media Foundation → 48 kHz interleaved stereo f32), LRU cache
          → 10 ms tick: sum up to 16 voices into a 480-frame stereo buffer
          → Mixer channel "soundboard" (permanent)  ← its fader / mute / tracks
          → track sends + monitor, master fader, master limiter, outputs
```

Nothing in this change touches the render thread, the compositor, the preview
ring or the master limiter. The Soundboard channel already existed before this
work (it is listed by `ferrous_audio_state_json` and drawn by the Mixer dock as
`SNDBRD`), so the board's level, mute, tracks and monitoring are the Mixer
strip's, not a second fader.

### Cost expectations

* **Decode once per file.** `CACHE_CLIPS = 24`, `CACHE_BYTES = 256 MiB`; a
  decoded clip is 8 bytes/frame (stereo f32), i.e. 384 kB/s ≈ 23 MB/minute. A
  clip bigger than the byte budget stays cached alone.
* **Voice mix:** at most 16 voices × 960 samples = 15,360 multiply-adds per
  10 ms tick (≈ 1.5 MFLOP/s worst case), on the soundboard thread, not the
  render thread. No allocation per tick (buffers are reused).
* **Ducking:** one smoothed gain per 10 ms for each ducked channel (an atomic
  store), zero when `db` is 0.
* **Idle:** the engine's soundboard thread still ticks (pre-existing), but the
  **Qt** side makes zero calls when nothing plays: the store's 4 Hz poll timer is
  stopped as soon as the list empties.
* **No GPU work at all.** `docs/GPU-BUDGET.md` is unaffected; the expected
  `tools/gpu-probe.ps1 -Launch` numbers are the same as before this change.

## 4. Qt wiring

* `SoundboardStore` (context property `soundboardStore`) resolves
  `ferrous_soundboard_play/_release/_stop_all/_playing_json/_set_ducking` (and
  `ferrous_string_free`) from `EngineBridge::libraryPath()` with `QLibrary` and
  `PreventUnloadHint`, exactly like `MixerBridge`'s audio extras. Null pointers
  make `playbackAvailable` false with a reason.
* `SoundboardPanel` binds `playing` to `store.playingIds` (one `Connections`,
  one store timer), shows `store.playbackStatus` in the master row when it is
  non-empty, and keeps every existing keyboard path/a11y name.
* The pad document is unchanged (`ferrous.soundboard-pads`, schema 1, same
  roles). Playback state is never persisted.
* File resolution order (first hit wins):
  1. `soundPath` / `file` / `soundName` if absolute (an absolute path typed into
     the editor works);
  2. `<exe>/sounds`, `<exe>/assets/sounds`;
  3. `%APPDATA%\Ferrous Studio\sounds` (or `FERROUS_CONFIG_DIR/sounds`) — where
     the egui shell seeds the starter WAVs;
  4. `<cwd>/assets/sounds` (a dev run from the repo root);
  5. the engine's own `settings.soundboard.pads`, by pad id, file name or
     display name (the seeded starter library).
* A miss sets `playbackStatus` (amber hint line, Stop-all tooltip and the pad's
  tooltip/accessible description). No layout changed: 92 px meter, empty slot
  and pad grid are as audited in `DOCK-POLISH.md`.

## 5. Verification steps

### 5.1 Regenerate the header (required before the Qt build)

```powershell
cd crates/ferrous-ffi
cbindgen --config cbindgen.toml --crate ferrous-ffi --output include/ferrous.h
cd ..\..
```

`include/ferrous.h` is checked in; it was **not** hand-edited here. The Qt store
uses `FerrousSoundPad`, so a Qt build before this step fails at
`soundboardstore.h`.

### 5.2 Rust

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p ferrous-ffi soundboard
```

`src/soundboard.rs` unit tests:

| Test | Covers |
|---|---|
| `struct_layout_is_pinned` | 1100 bytes, align 4, the two fixed-array lengths |
| `null_arguments_and_bad_fields_are_rejected_without_touching_an_engine` | null handle/pointers, empty id, empty file, unknown mode/retrigger, NaN volume, too-small `struct_size` → `FERROUS_E_INVALID` |
| `a_pad_plays_releases_and_stops_against_the_engine` | writes a generated 250 ms 48 kHz/16-bit/stereo WAV, then: Hold play → appears in `playing_json` → `release` → gone; Loop play → appears → `stop_all` → gone; OneShot with Overlap → appears → play again with `STOP_IF_PLAYING` → gone; ducking accepts valid JSON, null channels, and rejects NaN/malformed JSON |

The generated fixture is the one the test writes (a 20 % 440 Hz tone) — no
binary is committed. If the engine has no audio endpoint on the machine the
tests still exercise the board (the mixer channel and the playing list do not
need a device); decode needs Media Foundation, which ships with Windows.

### 5.3 Qt build and QML validation

```powershell
& "D:\Qt\6.8.3\msvc2022_64\bin\qmlformat.exe" ui-qt\SoundboardPanel.qml > $null
& "D:\Qt\6.8.3\msvc2022_64\bin\qmlformat.exe" ui-qt\SoundboardPad.qml > $null
& "D:\Qt\6.8.3\msvc2022_64\bin\qmlformat.exe" ui-qt\SoundboardPreview.qml > $null
# each must exit 0
```

Then the normal VS 18 + Qt 6.8.3 CMake build from `CLAUDE.md`, and:

```powershell
$env:QT_ASSUME_STDERR_HAS_CONSOLE = "1"
ui-qt\build\ferrous_qt.exe --verify-smoke --verify-from 57 --verify-to 65 `
  --verify-dir ui-qt\build\verify
```

Cases 57–65 are the Soundboard block (open/float, press, editor, patch, close).
The expected log adds `[soundboard] playback FFI: present | release: present |
stop_all: present | playing: present | ducking: present`; a DLL without the ABI
logs `missing` and the dock shows the reason instead. The full run
(`--verify`) is still the merge gate.

### 5.4 Manual audio check with a tiny WAV fixture

Generate the fixture (no new dependency; PowerShell only):

```powershell
$rate = 48000; $frames = 4800            # 100 ms
$data = [byte[]]::new($frames * 4)
for ($i = 0; $i -lt $frames; $i++) {
    $v = [int16](12000 * [math]::Sin(2 * [math]::PI * 440 * $i / $rate))
    [BitConverter]::GetBytes($v).CopyTo($data, $i * 4)
    [BitConverter]::GetBytes($v).CopyTo($data, $i * 4 + 2)
}
$m = [System.IO.MemoryStream]::new(); $w = [System.IO.BinaryWriter]::new($m)
$w.Write([Text.Encoding]::ASCII.GetBytes("RIFF")); $w.Write([int](36 + $data.Length))
$w.Write([Text.Encoding]::ASCII.GetBytes("WAVEfmt ")); $w.Write([int]16)
$w.Write([int16]1); $w.Write([int16]2); $w.Write([int]$rate)
$w.Write([int]($rate * 4)); $w.Write([int16]4); $w.Write([int16]16)
$w.Write([Text.Encoding]::ASCII.GetBytes("data")); $w.Write([int]$data.Length)
$w.Write($data); $w.Flush()
$out = Join-Path $env:TEMP "ferrous-sb-440.wav"
[IO.File]::WriteAllBytes($out, $m.ToArray()); $out
```

Run `ui-qt\build\ferrous_qt.exe` (a normal profile with an audio device; this
test is audible), open **View → Soundboard**, add a pad and paste the printed
absolute path into the pad's **Sound** field, then:

1. Hold **momentary** → press the pad: tone starts; release: stops.
2. Hold **toggle** → press: loops; press again: stops; **Stop all** also stops.
3. Hold **latch**, retrigger **restart** → press while it plays: restarts from
   the top; retrigger **overlap** → a second voice over the first;
   retrigger **stop** → a second press silences it.
4. Editor **Test**: one-shot audition, pad lamp clears when the clip ends (no
   1.4 s timer).
5. Mixer dock: the **SNDBRD** strip meter moves for every voice; its fader,
   mute, tracks and monitor behave like any other channel; the master limiter
   reading is unchanged.
6. Rename the fixture, press the pad again: the amber reason `cannot find ...`
   appears in the Soundboard's master row instead of silence.

### 5.5 Ducking (no dock control yet)

Call `soundboardStore.setDucking(-12, ["mic"])` from a scratch QML build or a
small C++ harness; the FFI unit test already covers argument validation. On a
real device: talk into the mic and press a pad — the mic should fade down by
about 12 dB while the pad sounds and return to unity after it ends (a channel
removed from the list is released immediately, never left stuck quiet).

## 6. What still needs a real audio device

* That a pad is actually audible through the **Soundboard** mixer strip on the
  operator's output/monitor device (the engine unit tests prove the playing
  list and the queue, not the speakers).
* That ducking audibly attenuates the mic and releases cleanly (no snap, no
  stuck attenuation).
* That the master limiter and the stream/record outputs are unchanged with a
  pad playing (same-LUID encoder path; no GPU change).
* Stereo/mono files, MP3/M4A/FLAC/WMA decode, and the documented failure for
  OGG Vorbis (no Windows decoder).

## 7. Known limits

* **No per-pad stop in the engine** — the stop rule is the substitute (see §2).
  A stop that arrives while the very first play is still decoding is deferred
  until the poll confirms it (≤ 2 s grace); the lamp then clears.
* **`playing` is ids, not voice counts.** Overlap voices collapse to one id.
* **Decode failure is silent apart from the engine log.** The shell reports a
  missing file, but a corrupt one cannot be surfaced by this ABI generation.
* **Ducking has no dock control and is live-only.** Persist it through the
  settings document when a control is added.
* **The Qt pad document is separate from `settings.soundboard.pads`.** Playback
  resolves by name; a future picker should write an absolute `soundPath`
  (already preferred), and a future settings migration can merge the two.
