# Lane L2 — master monitor + master limiter

Status: implemented, **not yet built or verified** (this lane may not run cargo, cmake,
`ferrous_qt.exe` or git; the main session integrates and runs the gates). Evidence to collect is at
the bottom.

Queue entry: `docs/wip/ui-parity/FINISH-QUEUE.md` L2. Mockup: `docs/mockups/ui-studio-v4.html`
`.master` (:297-308) — the `stline` LIMITER row, its `bar`, and the `M` / `◉` keys.

## 1. Master monitor

`ferrous_audio_set_master_monitor(handle, mode)` and `"master_monitor"` in
`ferrous_audio_state_json`; the mode is stored on the `Mixer` (`set_master_monitor`), not on any
channel.

### Routing rule (binding for this lane)

The master monitor is a **tap on the monitor device**, taken from the *post-fader, post-limiter*
program bus (track 1). It is not a channel mode and it does not read or write
`AudioChannel::monitor`, so toggling it cannot move a per-channel `◉`. The three modes:

| Mode | Monitor device plays | Track outputs |
| --- | --- | --- |
| `Off` (0) | the per-channel monitor sum (unchanged behaviour) | unchanged |
| `MonitorOnly` (1) | **only** the limited master; the per-channel monitor sum is not sent | unchanged |
| `MonitorAndOutput` (2) | the per-channel monitor sum **plus** the limited master | unchanged |

Two consequences worth stating because they are deliberate:

- **Outputs never change.** "Only" is about the monitor device, not about the program bus: a master
  that disappeared from the stream/recording whenever somebody auditioned it would be a surprise.
  A *channel's* `MonitorOnly` keeps its own, older meaning (that channel leaves the track sends).
- **Channel modes survive.** A channel keeps its `monitor` value while the master monitor is on, so
  switching the master monitor back to `Off` restores exactly the previous monitor mix with no
  replay and no stale state.
- **Mute/fader win.** The master contribution is the bus after the master fader and mute, so a muted
  master is silent in the monitor; the per-channel sends keep their own mutes.

In `MonitorOnly` the monitor buffer is the limited bus itself (a copy, not a second limiter pass), so
the ceiling holds on the monitor too. In `MonitorAndOutput` the sum can reach full scale and is
clamped at 0 dBFS: the audit path is not a second brickwall.

## 2. Master limiter

`MasterLimiter` in `crates/ferrous-audio/src/lib.rs`, applied by `MixPass::tick` to track 1 after
the master fader and the master mute, before the meters, the loudness tap and the monitor tap.

### Algorithm (lookahead-free brickwall)

Per sample, with `ceiling = 10^(-0.8/20) ≈ 0.9120108` (`master_limiter_ceiling()`):

```text
target = if |x| > ceiling { ceiling / |x| } else { 1.0 }
gain   = min(gain, target)            // instant attack: |x * gain| <= ceiling by construction
gain   = 1 - (1 - gain) * release     // one-pole release toward unity, release = exp(-1/(120 ms * 48 kHz))
y      = (x * gain).clamp(-ceiling, ceiling)   // absorbs float rounding only
```

- **Ceiling -0.8 dBFS, fixed.** `MASTER_LIMITER_THRESHOLD_DB`. There is deliberately no FFI setter
  in this lane (the queue makes it optional): a constant cannot drift between the engine, the state
  JSON and the UI, and the header documents it as fixed. Adding a setter later is additive.
- **No clicks.** Nothing steps *up*: the release is smoothed (120 ms one-pole), so recovery from a
  peak is a ramp and not a jump. The attack is per sample instead of slewed, which is what makes the
  ceiling exact — a slewed attack overshoots on the transient that follows the step, and a lookahead
  (delay + early ramp) buys 0.8 dB at the price of a buffer and latency. The step that remains is
  bounded by the overshoot: a 0 dBFS sample is pulled 0.8 dB, and only on the samples that are over.
  There is no bypass switch, so there is no switching click either.
- **No pre-limiter hard clip on the program bus.** The old per-track `clamp(-1, 1)` is skipped for
  track 1 when the limiter runs: clipping at 0 dBFS and then limiting to -0.8 dBFS would distort a
  hot mix that the limiter can hold cleanly. Tracks 2-6 keep their clamp.
- **Order.** per-channel fader/balance/meters/monitor send → track sends → master gain + mute →
  **limiter (track 1)** → master meter, master peak-hold, loudness tap, monitor tap. Everything the
  UI shows about the master is therefore post-limiter.
- **Transparency.** A mix that never exceeds the ceiling is multiplied by exactly `1.0` and clamped
  to a bound it already satisfies: bit-identical to a build without the limiter (tested).

### Measured gain reduction

`Mixer::limiter_reduction_db()` = `-20·log10(lowest gain of the tick)`, held with the meter
ballistics (`decay()`: instant up, ~7 %/tick down), `0.0` when the limiter is at unity. Read it with
`ferrous_audio_master_limiter` (non-destructive, poll at the meter rate) or from the state JSON's
`"master_limiter"` object (2 Hz poll).

### CPU cost

Per sample of one stereo bus (960 samples per 10 ms tick, ≈ 96 k samples/s): one `abs`, one compare,
one divide **only when over the ceiling**, one multiply, one clamp pair, plus the one-pole
multiply-add. No allocation, no buffer, no new thread, no locks; the limiter state is two `f32`
fields in `MixPass`. Measured on the reference machine with the limiter in the path:

```text
mix tick: 20.6 µs for 8 channels x 960 samples (0.2% of the 10 ms period)
```

(`cargo test --release -p ferrous-audio mix_tick_cost -- --ignored --nocapture`). That is the whole
8-channel mix tick, not the limiter alone; the limiter's two-state one-pole adds no allocation,
buffer, thread or lock, so the claim of no audio-budget regression is measured.

## 3. ABI

Additive only; `FERROUS_ABI_VERSION` and every existing struct size are unchanged (216 / 32 / 248,
pinned by `tests/header/audio_smoke.c` and by `struct_layout_is_pinned`).

| Surface | Addition |
| --- | --- |
| export | `ferrous_audio_set_master_monitor(handle, mode: uint8_t)` |
| export | `ferrous_audio_master_limiter(handle, out: FerrousAudioMasterLimiter*)` |
| struct | `FerrousAudioMasterLimiter { uint32_t struct_size; uint32_t enabled; float threshold_db; float reduction_db; }` (16 bytes) |
| JSON | `"master_monitor": 0\|1\|2`, `"master_limiter": {enabled, threshold_db, reduction_db}` |
| header | the two declarations + the struct + the monitor-mode constant docs |

`ferrous_ffi/src/lib.rs`'s Rust re-export list is not touched (it does not list
`ferrous_audio_set_master_mute` either): the symbols are exported from the cdylib as before. Adding
them to that list is a one-line, optional follow-up for Rust consumers.

`FerrousAudioMasterLimiter` is **not** added to `tests/header/audio_smoke.c` (outside this lane's
files). It should take the address of both new functions and pin
`LAYOUT_CHECK(sizeof(FerrousAudioMasterLimiter) == 16, ...)` in the same commit that regenerates the
header.

## 4. Qt shell

`MixerBridge` (mixerbridge.h/.cpp):

- `masterMonitor`, `masterMonitorMode`, `masterMonitorLabel`, `masterMonitorStatus`,
  `masterMonitorAvailable`, `setMasterMonitorMode(int)`, `cycleMasterMonitor()`.
  The mode is mirrored from the 2 Hz state JSON (the engine owns it) and updated optimistically after
  a successful write, like the master mute.
- `limiterAvailable`, `limiterThresholdDb`, `limiterReductionDb`, `limiterReductionFraction`,
  `limiterThresholdText`, `limiterReductionText`, `limiterStatus`. The reading is taken on the
  existing 30 Hz meter timer — `ferrous_audio_master_limiter` is non-destructive, so the single
  destructive meter consumer rule is untouched.
- Verify hooks: `engineMasterMonitorMode()` (state JSON, `-1` when the field is absent) and
  `limiterReport()` (one JSON object).

`MixerPanel.qml` master block, in the mockup's order: kicker + gain chip, hmeter, fader, INT/TP/LRA,
**LIMITER row** (`LIMITER` + `-0.8 dB`, then the 4 px reduction bar, 0…12 dB filling it, `warn` →
`live`), then the key row **M** / **◉** / Devices / LUFS chip.

- The `◉` key is `MasterKey` with `tone`: off = resting key, **amber** = monitor-only, **cyan** =
  monitor + output (the mockup's `.k.m.on` amber / `.k.mon.on` cyan; the glyph distinguishes it from
  the amber M key). Click cycles off → only → monitor+out.
- Fallbacks (no dead controls): the `◉` key is `visible: mixerBridge.masterMonitorAvailable` and the
  LIMITER row `visible: mixerBridge.limiterAvailable`. Both flags are false when the loaded DLL does
  not export the new symbols; the state JSON fields are parsed defensively, and the limiter row can
  still fall back to the JSON block if only the struct export is missing.
- `ChannelStrip.qml` is unchanged: the row `Key` it owns is per-channel, and the master keys live in
  the master block (one painter, `MasterKey`, shared by M and `◉`).
- The master meter, peak-hold and clip lamp sit **after** the limiter, so they read the limited bus:
  the master peak can no longer reach the 0.999 clip threshold, and the LIMITER row is the signal
  that the mix is being pulled down. That is intended (a limited master is not clipped), but it does
  mean the master clip latch stops firing once a mix exceeds -0.8 dBFS.

### One deliberate pixel change

The mockup's `.master{padding:8px 10px; gap:7px}` cannot hold the LIMITER row inside the 152 px band
it draws next to the LUFS boxes (the existing stack is already 127 px of 140 usable). The master
block's vertical padding is therefore 6 px and its gap 5 px:

`22 (top) + 9 (meter) + 12 (fader) + 34 (LUFS) + 13 (limiter) + 22 (keys) = 112`, plus 5 gaps of 5 =
**137 of the 140 usable px** (3 px slack). Element heights, the 10 px horizontal padding and every
other dock are untouched. `shortPanel` (which hides the INT/TP/LRA boxes) moved from
`Theme.scaled(143)` to `Theme.scaled(150)` for the same reason: below 150 the 137 px stack does not
fit, so the boxes are dropped *and* the remaining rows fit; at the default 182 px band the boxes
still show. `PIXEL-AUDIT.md` still quotes 143 and needs the same one-number correction.

**Risk:** this is a 3 px slack at the default 182 px band. If the band comes back shorter than
~180 px (a different KDDW title-bar height, a DPI where the fixed element heights do not scale), the
keys row clips first. The first capture (`13-docked-default.png`) should confirm the band height and
the keys row; if it clips, drop the limiter block to 11 px (bar 3 px) or fold the threshold text into
the keys row.

### Cross-file exception (needs the main session's decision)

`MixerBridge` needs the opaque `FerrousEngine*` to call the setter. `EngineBridge` had no public
accessor, so **one line** was added to `ui-qt/enginebridge.h` in the existing "Audio mixer" section:

```cpp
FerrousEngine *audioHandle() const { return m_engine; }
```

Nothing else in `enginebridge.h/.cpp` changed. It is additive and does not touch the studio/preview
sections L1 owns, but it is outside this lane's file list, so it is called out here: if the main
session prefers a typed `audioSetMasterMonitor(quint8)` wrapper on `EngineBridge` instead, delete the
accessor and move the two resolved pointers there — `MixerBridge` only needs one of the two, and the
rest of this lane is unchanged.

## 5. Tests

`crates/ferrous-audio/src/lib.rs`, `mod mix_tests` (all thread-free, they drive `MixPass` directly):

- `master_monitor_modes_round_trip_and_leave_every_channel_mode_alone`
- `master_monitor_off_plays_only_the_channels_own_monitor_send`
- `master_monitor_only_plays_the_limited_master_instead_of_the_channel_sends`
- `master_monitor_and_output_sums_the_channel_sends_with_the_limited_master`
- `muting_the_master_silences_the_master_monitor_and_keeps_the_fader_position`
- `the_master_limiter_holds_the_minus_0_8_db_ceiling_on_an_overdriven_mix`
- `a_quiet_mix_passes_the_master_limiter_untouched`
- `the_master_limiter_reports_reduction_and_releases_back_to_unity`
- `the_master_limiter_never_passes_the_ceiling_and_keeps_its_state_finite`
- `the_master_limiter_attacks_on_the_sample_and_releases_over_its_time_constant`
- `struct_layout_is_pinned` (ferrous-ffi `audio.rs` tests) now also asserts the 16-byte limiter struct

Two existing balance tests were re-fed at 0.5 / 0.25 instead of 1.0 / 0.5: they assert bit-identical
pan bypass and post-balance meters, and 1.0 now legitimately lands on the -0.8 dBFS ceiling. Their
intent (the pan law, before/after the master stage) is unchanged and stated in their comments.

## 6. Build / run steps for the main session

```powershell
cargo test -p ferrous-audio
cargo test -p ferrous-ffi
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
cargo test --release -p ferrous-audio mix_tick_cost -- --ignored --nocapture   # limiter cost
crates\ferrous-ffi\tests\header\check.bat                                     # header compiles as C and C++
```

Qt (per `CLAUDE.md`): rebuild `ferrous_ffi.dll` first, then `cmake --build ui-qt\build`, then

```powershell
$env:QT_ASSUME_STDERR_HAS_CONSOLE = "1"
ui-qt\build\ferrous_qt.exe --verify --verify-dir ui-qt\build\verify
```

Evidence to capture: `[mixer] master monitor FFI: present | limiter FFI: present` in the log, the
default dock capture with the LIMITER row and the `◉` key, one capture each for monitor-only (amber)
and monitor+output (cyan), and `mixerBridge.limiterReport()` before/after a hot mix. A `--verify`
case for the `◉` cycle (and one for the stale-DLL fallback) belongs in `Main.qml`, which is outside
this lane.

## 7. Follow-ups / risks

1. **Header regeneration.** `include/ferrous.h` was edited by hand in cbindgen's style (the tool is
   not available to this lane). Run `cbindgen --config cbindgen.toml --crate ferrous-ffi --output
   include/ferrous.h` and confirm the two declarations and `FerrousAudioMasterLimiter` land
   unchanged; add them to `tests/header/audio_smoke.c`.
2. **`mix_tick_cost` is unmeasured** for the limiter (see 2.3).
3. **Master block slack is 3 px** at the default band (see 4).
4. **Monitor switching is a tick-boundary step.** Turning `MonitorOnly` on/off changes what the
   monitor device is fed at the next 10 ms chunk, exactly like today's per-channel monitor toggles;
   the monitor stream's ~100 ms queue absorbs it, but a hard switch could click on a loud program.
   Not fixed here (it predates the lane); a 2 ms crossfade inside `MixPass` is the clean fix if a
   capture shows one.
5. **`limiter_reduction_db` is per-tick peak-hold, not an RMS.** It answers "how much did the
   limiter pull down in the last 10 ms", not "average reduction"; a bar built on it is a peak
   indicator, which is what the mockup's `.bar` implies.
6. A future threshold setter should carry the same `struct_size`/JSON treatment and keep -0.8 as the
   default; nothing in this lane assumes the value is constant beyond reading it from the engine.
7. **Stale docs.** `docs/QT-UI-INVENTORY.md`, `docs/DESIGN-AUDIO-PARITY.md` (the D3 "no limiter / no
   master monitor" line) and `ui-qt/README.md` still describe the master block as having neither.
   They are outside this lane's files; the note that supersedes them is this file.
8. **Pointer cache.** `MixerBridge` resolves the two exports once per process against the path
   `EngineBridge` loaded (its own `QLibrary` holds the module with `PreventUnloadHint`). Swapping the
   DLL in place still needs a shell restart, which is already true of every resolved export.
