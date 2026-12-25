# Design: per-source audio parity

**Status:** design note; **slices 1–2 (the write path and balance) implemented** in the working tree
on 2026-12-04 — see §9. Written against `ui/modern-shell` at `32b0c39` (2026-12-04); the paragraphs
below are the note as written then. Other agents had uncommitted work in `crates/**`, `ui-qt/**` and
`tools/**` while this was written; nothing in `crates/**`, `ui-qt/**`, `tools/**` or
`PARITY-MATRIX.md` was edited to produce it, and no build was run (slice 1 has since been built,
tested and measured — §9). Runtime claims are code claims unless a test or a committed measurement
is named.
`crates/ferrous-engine/src/lib.rs` was edited by another agent while this note was being written (it
gained ~19 lines between two reads), so every citation to it names the enclosing function and is
accurate for the tree as read; expect it to drift by a few lines. Everywhere else the lines are
stable at `32b0c39`.

**Scope:** OBS users expect **per-source** audio — one fader per capture, per-source sync offset,
monitoring, balance and track routing. Ferrous mixes by **channel** (desktop, mic, extra devices,
soundboard) plus a channel per audio-bearing scene item. This note states exactly what is
per-channel and what is per-source today, chooses a target model, specifies the engine/FFI/UI work,
the compatibility rules, the acceptance tests and the effort.

**Read with:** [`PARITY-MATRIX.md`](PARITY-MATRIX.md) rows A-01…A-09, `QT-ENGINE-ABI.md` (removed with the Qt shell)
§2 (the audio ABI), [`GPU-BUDGET.md`](../GPU-BUDGET.md) (binding — this work adds no GPU pass),
[`PIPELINE-REBUILD-BRIEF.md`](PIPELINE-REBUILD-BRIEF.md) §7, and the sibling notes
[`DESIGN-PERSISTENCE.md`](DESIGN-PERSISTENCE.md), [`DESIGN-SOURCE-EDITOR.md`](DESIGN-SOURCE-EDITOR.md).

---

## 0. The finding in one paragraph

Per-source audio is **not missing from the engine**. A `SceneItem` already carries volume, mute,
tracks, monitoring, sync offset and an audio filter chain (`crates/ferrous-core/src/scene.rs:596-614`);
the engine already creates a mixer channel per audio-bearing source (`source-<item id>`,
`crates/ferrous-engine/src/lib.rs:6213-6222`) and already applies that block to the channel
(`:6254-6262`, volume/mute at start `:6291-6294`). OBS import already maps all six existing fields
(`crates/ferrous-core/src/import_obs.rs:553-569`). What is missing is the **write path and the
guarantee**:

1. `sync_sources` re-applies tracks/monitor/sync from the item **every frame** (`lib.rs:6256-6258`),
   so a live change made through the channel ABI is reverted within one frame. The Qt mixer's
   track, monitor and delay controls on a source strip (`ui-qt/mixerbridge.cpp:1198-1244`) therefore
   act and then silently snap back.
2. The Qt shell never writes a source channel's fader/mute back into the scene item
   (`mixerbridge.cpp:1067-1119`, `1157-1171`), so those values are lost as soon as the collection is
   re-read — while egui does write them back every frame (`app/src/app/mod.rs:1151`). The two shells
   therefore behave differently on the *same* engine.
3. Balance (pan) does not exist anywhere (`AudioChannel` fields at
   `crates/ferrous-audio/src/lib.rs:130-156`; `SceneItem` at `scene.rs:596-614`).
4. A monitored source still sleeps after `IDLE_GRACE` because `needed` ignores monitoring
   (`lib.rs:6135-6141`), which kills monitoring ten seconds after a source leaves the canvas.
5. The item patch the shell uses cannot express any of these fields (`ItemPatch`,
   `crates/ferrous-ffi/src/scenes.rs:45-60`), and its doc says unknown keys are ignored
   (`:564`), so a hand-written `"audio_volume"` is discarded without an error.

The target model is therefore **"a source *is* a channel"**, not "a source routed into a channel":
exactly one gain node per source, the existing source channel's fader, mirrored into the scene item
for persistence, with a change-guarded apply so neither writer fights the other. No second gain
stage is introduced, so gain cannot be applied twice.

---

## 1. What exists today (verified in this tree)

### 1.1 Two layers

| Layer | Lives in | Unit | Persisted in |
|---|---|---|---|
| **Channel** | `ferrous-audio` (`Mixer`/`AudioChannel`) | one atomic fader, mute, solo, monitor, tracks, delay, filter chain, meter tap | nowhere: recreated from settings/collection at start |
| **Source** | `ferrous-core` (`SceneItem`) | placement + `audio_*` block + filters | the scene collection JSON (`scene.rs:596-614`) |

The channel layer is the only thing the mixer thread reads. The source layer is the document the
shell edits. They meet in `sync_sources`, which owns the mapping
`SceneItem.id → channel id "source-<id>"` (`lib.rs:6215-6216`).

### 1.2 What is per-channel

`AudioChannel` (`crates/ferrous-audio/src/lib.rs:130-156`) owns:

- `volume` (`:135`, linear 0…2, clamped `:182-184`), `muted` (`:136`), `solo` (`:139`),
- `tracks` — a 6-bit mask, bit 0 = track 1 (`:144-145`, `:231-237`);
- `monitor` — `Off` / `MonitorOnly` / `MonitorAndOutput` (`:71-77`, `:238-247`);
- sync offset `delay_ms` 0…`MAX_DELAY_MS` = 5000 (`:148-149`, `:223-229`, `:256-257`) and its
  `DelayLine` (`:259-285`);
- `filters: Mutex<FilterChain>` (`:147`; `filters.rs:259-315`, VST3 at `:299-309`);
- a post-fader `LevelTap` for meters (`:141-142`, `:79-128`) and a decaying `peak` (`:210-213`,
  `:977-985`);
- a `duck` multiplier the Soundboard applies (`:153-155`, `:201-209`), `active`, a 1-second input
  buffer (`:250-253`, `:287-296`) and `permanent` (built-in channels survive; source channels are
  dropped when nothing else holds them, `:777-780`).

Mixer-wide state: the master fader (`:362-363`, `:412-422`), master meters (`:358-361`), the six
track sums plus the monitor mix (`MixPass`, `:817-975`), the loudness tap (`:368-369`) and the live
device selection (`:364-367`, `:496-515`).

The permanent channels are created in `AudioEngine::start`: `desktop` and `mic` with the settings'
volumes (`:570-571`), then one channel per `AudioSettings::extra_inputs` entry with its volume,
mute, tracks and filters (`:576-586`). The Soundboard channel is added the same way
(`soundboard.rs:122-124`). Device channels take their controls from `Settings` only when settings
are applied (`crates/ferrous-engine/src/lib.rs:3064-3094`), so their channel-level setters stick.

### 1.3 What is per-source today (more than the matrix row implies)

Every `SceneItem` (`scene.rs:577-626`) already has:

```rust
pub audio_filters: AudioFilters,  // :600
pub audio_tracks: u32,            // :603  bit 0 = track 1, default 1
pub audio_monitor: u8,            // :606  0 off, 1 only, 2 and output
pub audio_volume: f32,            // :609  default 1.0 (unity)
pub audio_muted: bool,            // :611
pub audio_sync_ms: u32,           // :614  holds audio back, ms
```

and OBS import fills all six (`import_obs.rs:553-569`: `mixers`, `monitoring_type`, `volume`,
`muted`, `sync` in nanoseconds clamped to 0…5000; tests at `:848-851`).

The engine creates the channel lazily **when the source starts and can carry audio** (`lib.rs:6213-6217`),
wires an `AudioSink` that pushes into that channel (`:6218-6222`, `push` at `ferrous-audio/src/lib.rs:250-253`),
and on every frame applies the item's audio filters, tracks, monitoring and sync offset
(`lib.rs:6254-6262`), plus volume/mute when the source finishes starting (`:6291-6294`). A source
channel is dropped when the source sleeps (`:6149-6156`).

Which kinds can carry audio is a hard-coded match, `may_have_audio`
(`lib.rs:727-740`): `Media`, `VideoDevice`, `ApplicationAudio`, `LinkReceiver`, `ObsPlugin`,
`GameCapture { capture_audio: true }`. That matches the capture wiring: those six receive
`ctx.audio` (`crates/ferrous-capture/src/lib.rs:212-235`, media `:240-260`, capture card `:300-320`,
application audio `appaudio.rs:70-76`). **Browser and native-plugin sources get no audio sink**
(`lib.rs:200-211`, `:233-235`), so browser/plugin audio — which OBS has — is outside this design
(§8).

### 1.4 The signal path, step by step

One 10 ms tick of the `audio-mixer` thread (`lib.rs:739-811`, period `:757-770`, registered with the
Windows "Audio" MME class `:747-756`):

1. **Drain** up to 60 ms from the channel's queue into the scratch buffer (`:987-998`, cap
   `:834-836`); the producer caps the queue at 1 s (`:287-296`).
2. **Sync offset**: the delay line always consumes and always emits, so mute/unmute never replays
   stale audio (`:866-871`).
3. **Filters** always run, even while muted, so stateful filters keep their state (`:872-875`).
4. **Mute/solo → gain**: `silenced = muted || (any_solo && !solo)`; the gain is
   `volume * duck` or 0 (`:880-885`). Solo is global across channels and never touches mute or the
   fader (`lib.rs:5-11`, `:876-879`).
5. **Meters** are fed from the post-fader scratch (`:886-892`).
6. **Monitor** sum, only when a monitor stream is open (`:893-905`); `MonitorOnly` then skips the
   track sends (`:906-908`).
7. **Track sends**: `tracks & wanted`, bit per track (`:909-917`).
8. **Master fader, then clamp to ±1.0** on every wanted track and on the monitor mix (`:919-942`,
   `:943-954`).
9. **Loudness**: one copy per fed track and one for the master, after the master fader
   (`:958-972`). The analysis runs on its own thread (`loudness.rs:1-47`).
10. The chunks are handed to subscribers (`:790-795`); a full queue drops the chunk, it never
    blocks (`:792-794`, bounded 200 at `:718`).

### 1.5 Tracks (stream / record / replay / Link)

`MAX_TRACKS = 6` (`ferrous-audio/src/lib.rs:69`). Consumers subscribe per track
(`lib.rs:715-724`, `ferrous-engine/src/lib.rs:1690-1698`):

- **Stream** uses one index, `settings.stream.audio_track` (default 0 = track 1;
  `crates/ferrous-core/src/settings.rs:232-252`, engine `:2688`);
- **Record** uses the `record.audio_tracks` mask through `tracks_from_mask`
  (`settings.rs:259-293`, engine `:2462`, `crates/ferrous-output/src/lib.rs:82`);
- **Replay / vertical replay** use the same record mask (`engine :2821`);
- **Each Link sender** subscribes to one track when `cfg.audio` is set (engine `:5332-5340`).

A track nobody subscribes to is not mixed at all (only track 1 is forced for the master meters,
`lib.rs:783-784`), and its loudness reading simply goes stale (`loudness.rs:5-8`,
`ferrous-audio/src/lib.rs:424-434`).

### 1.6 Monitoring

One monitor output stream is opened at startup against `settings.monitor_device` and kept open even
when nothing is monitored (`lib.rs:654-667`), because opening a WASAPI device from the mixer thread
would glitch every output. The mix sends *nothing* while nothing is monitored (`:785-809`), and the
output callback renders silence. The monitor feed is post-fader, post-filter, and **is scaled by the
master fader** (`:943-954`); an existing test pins that (`:1436-1459`). Changing the monitor device
goes through `audio_devices_changed`, i.e. a full audio restart (`engine :3115-3120`), not a live
switch. A non-F32 default output config makes monitoring unavailable with a log line only
(`lib.rs:1115-1120`).

### 1.7 Devices

- Desktop Audio is an **output** device captured as WASAPI loopback (`lib.rs:1024-1038`); Mic/Aux is
  an input (`:1040-1049`). Extra channels are either (`:633-653`).
- Live switching only supports Input/Output (`DeviceKind`, `:298-307`); the new stream is opened
  before the old one is dropped (`:1066-1102`) and the call blocks up to 5 s (`:350-352`,
  `:527-549`). The monitor device is not switchable this way.
- The source's own audio device is part of the **source config**, not the mixer:
  `VideoDevice.audio_device` (`scene.rs:64-73`), `ApplicationAudio.process` (`:136-137`),
  `Media.input` (`:138-145`), `LinkReceiver` (`:114-120`), `ObsPlugin` (`:127-135`). The mixer never
  sees it.

### 1.8 Loudness, filters, VST

- EBU R 128 per **track** (6 slots) and the master (`MASTER_SLOT = 6`), a 250 ms publish
  (`loudness.rs:62-72`), 4× true peak, LRA, seqlock reads (`:132-199`), a bounded 64-chunk queue
  with drops counted (`:37-47`, `:298-320`). Per-source loudness does not exist; the Qt strip shows
  the reading of the lowest track the channel feeds (`ui-qt/ChannelStrip.qml:15-17`,
  `mixerbridge.cpp:736-786`).
- The audio filter chain is 7 kinds (`crates/ferrous-core/src/filters.rs:10-48`), applied in the tick
  (`filters.rs:311-315`); the source's chain is set from the item every frame with an early return
  when unchanged (`filters.rs:269-272`, engine `:6255`).
- VST3 is a filter kind with a live instance in the chain (`filters.rs:299-309`); routing it is X-02,
  not this note.

### 1.9 What the shells do today

| | egui (`app/`) | Qt (`ui-qt/`) |
|---|---|---|
| Source channels in the mixer | yes, if `active()` or permanent (`app/src/app/mod.rs`) | yes, every snapshot strip (`MixerPanel.qml:214-263`) |
| Per-source fader/mute | channel setters, then copied into the item every tick (`app/src/app/mod.rs:1151`) | channel setters only (`mixerbridge.cpp:1067-1119`, `1157-1171`) |
| Tracks / monitor / sync | edited on the **item**, so they persist (`app/src/app/mod.rs`) | channel setters, reverted by the next frame (`mixerbridge.cpp:1198-1244` vs engine `:6256-6258`) |
| Balance | none | none |
| Per-source loudness | lowest-track reading | lowest-track reading (`ChannelStrip.qml:15-17`) |
| Global solo / master | yes | yes |

So egui is internally consistent and durable; Qt is not. That asymmetry is the bug to fix first —
it needs no new feature, only the write path and the change guard.

---

## 2. Target model

### 2.1 The choice: a source **is** a channel

**Every scene item that can carry audio owns exactly one mixer channel, and that channel's fader is
the source's fader.** The `SceneItem.audio_*` fields are the persisted mirror of that channel, not a
second gain stage. There is no "source gain before the channel", and a source is never routed
*through* Desktop Audio or Mic/Aux.

Why this and not the alternatives:

- **One gain node.** The engine multiplies by `channel.volume` once (`ferrous-audio/src/lib.rs:881-890`).
  A pre-channel gain would either be a second multiply (double gain, and the parity bug where two
  faders interact) or would require deleting the channel fader, breaking every existing caller
  (`ferrous_audio_set_volume`, the remote `SetInputVolume`, egui, the Soundboard duck path).
- **The channel already exists and already carries everything else.** Filter chain, solo, meters,
  monitoring, sync offset, track mask and the input queue are per-channel today. Per-source gain is
  the only part that is not *durable*, not the only part that is missing.
- **It is OBS's model.** OBS has one fader per audio source and one Advanced Audio Properties row per
  source; the "source routed into a fader" shape does not exist there.
- **No new routing UI.** Routing matrixes (source → bus → track) are a DAW feature; they would add
  ambiguity ("which fader does the streamer see?") for no parity gain.

The one case that could look like a second fader — a display-capture source whose sound arrives via
Desktop Audio loopback — has **no source channel at all**, because display capture carries no audio
(`may_have_audio`, engine `:727-740`). Its only fader is Desktop Audio's, exactly as in OBS. A user
who also enables `GameCapture { capture_audio: true }` gets both paths and will hear the game twice;
that is user error (identical to OBS capturing both) and is already possible today.

**Invariant:** for every sample, a source's gain is applied exactly once, by its `AudioChannel`'s
`volume`; the item's `audio_volume` is written to that atomic and never multiplied into the buffer
anywhere else.

### 2.2 Fields, ranges and semantics

| Field | Where | Range / values | Notes |
|---|---|---|---|
| `audio_volume` ↔ `volume` | item + channel | 0…2 linear (1.0 = 0 dB, +6 dB max) | out-of-range is refused by the item patch; the channel setter clamps (ABI precedent `ffi/audio.rs:616-640`) |
| `audio_muted` ↔ `muted` | item + channel | bool | mute wins over solo (`lib.rs:880`) |
| `audio_balance` (new) ↔ `balance` (new) | item + channel | −1…1, 0 = centre | OBS's per-source balance; attenuates the opposite side, never boosts (§8 open question on the exact law) |
| `audio_sync_ms` ↔ `delay_ms` | item + channel | 0…5000 ms | positive only; holds audio back, video untouched |
| `audio_monitor` ↔ `monitor` | item + channel | 0 off / 1 only / 2 and output | `MonitorOnly` removes the source from every track send (`lib.rs:906-908`) |
| `audio_tracks` ↔ `tracks` | item + channel | 6-bit mask; 0 allowed | 0 = audible in monitoring only; the import may keep its "force track 1" rule (§5.4) |
| `audio_filters` | item → channel | 7 kinds + VST3 | already applied with a change guard (`filters.rs:269-272`) |

Solo stays **global and per channel** (`lib.rs:5-11`): a source solo silences the mic too, which is
what OBS's solo does. No per-source solo state is added.

### 2.3 Where balance sits

After the fader, before the meters (so the meter shows what is sent), before the monitor sum and the
track sends:

```
drain → delay → filters → mute/solo + fader(×duck) → balance → meters → monitor sum → track sends
```

At `balance == 0.0` the branch is skipped, so a project that never touches balance pays nothing per
tick (the same "unity costs nothing" pattern as the master fader, `lib.rs:919-936`).

### 2.4 The write rule (this is the part that fixes the bug)

The **channel atomic is the live authority**; the **item is the persisted mirror**. Two writers are
allowed, with one rule so they never fight:

- A channel change (fader drag, hotkey, remote, Qt strip) takes effect immediately and is written
  into the item by the shell on commit (debounced — Qt already flushes volumes at 50 ms,
  `mixerbridge.cpp:20`, `:42-44`, `:1089-1120`).
- The engine applies an item block to its channel **only when that block changed since it last
  applied it**. `sync_sources` gets an `audio_applied: Option<AudioBlock>` per cached source; a
  collection reload, an OBS import, an undo, or another pane's edit therefore reaches the live
  channel on the next frame, while a channel-only edit is not reverted.

Applying the item unconditionally (the naive fix) would make every Qt fader snap back within one
frame; not applying it at all (today, for volume/mute) loses edits when the collection is re-read.
The change guard is the same idea as `FilterChain::set`'s early return (`filters.rs:269-272`),
extended to the six atomics.

Cost: one `AudioBlock` comparison (6 words) per cached source per frame on the render thread; no
lock, no allocation, nothing on the mixer thread.

### 2.5 What stays per-channel and what becomes per-source

| Capability | Now | Target |
|---|---|---|
| Device fader/mute/monitor/tracks/delay | channel | unchanged (settings-backed) |
| Source fader/mute/tracks/monitor/delay | channel now, item mirrored poorly | **item = store, channel = live**, change-guarded apply |
| Source balance | absent | **item + channel** |
| Source audio filters | item → channel, every frame | unchanged |
| Source audio device | source config | unchanged (edited in Properties, S-04) |
| Source meter | channel `LevelTap` | unchanged (already per source, 30 Hz) |
| Source loudness | lowest track | optional focused slot (§3.5) |
| Solo | global | unchanged |
| Master | post-mix | unchanged |

---

## 3. Engine and FFI

### 3.1 `ferrous-core`

1. Add `pub audio_balance: f32` to `SceneItem` with `#[serde(default)]` (−1…1, 0 = neutral), plus
   the two constructors' defaults (`scene.rs:1046-1051`, `:1352-1357`).
2. Make the audio predicate public and single-sourced: `SourceConfig::has_audio(&self) -> bool`
   (the match at engine `:727-740` moves here), so the FFI and any UI agree with capture.
3. `import_obs`: map `"balance"` into `audio_balance` and add a report line when a negative
   `"sync"` is clamped to 0 (`import_obs.rs:565-569`).

No change to `Settings`, and therefore **no config-schema addition**: per-source audio lives in the
collection, not in settings (`crates/ferrous-core/src/settings.rs:586-590`). The settings schema's
`INTERNAL` list (`crates/ferrous-config-ffi/src/schema.rs:220-258`) is untouched.

### 3.2 `ferrous-engine`

1. `CachedSource` gains `audio_applied: Option<AudioBlock>`; `finish_start` sets it to `None`
   (so a restarted source re-applies the whole block, not just volume/mute).
2. Replace the unconditional block at `:6254-6262` with the change-guarded apply; include
   `set_volume`/`set_muted`/`set_balance`. Keep `filters.lock().set(...)` where it is (already
   guarded internally).
3. `needed` (`:6135-6141`) becomes `item.keep_running || shown.contains(&id) || item.audio_monitor != 0`.
   A monitored source must not sleep. (This is also how OBS behaves: monitoring keeps a source
   active; verified in the UI contract, not run here.)
4. Nothing else in the render path reads `audio_*`, so video is provably untouched: `audio_sync_ms`
   occurs nowhere but `sync_sources` in the engine (tree grep, `32b0c39`).

### 3.3 `ferrous-audio`

1. `AudioChannel` gains `balance: AtomicF32` (default 0.0) with `balance()`/`set_balance()` clamped
   to −1…1. No mutex, no allocation.
2. `MixPass::tick` applies balance between the fader and the meters (§2.3), skipped at 0.
3. A helper for the id convention instead of formatting strings in the engine:
   `pub fn source_channel_id(item: u64) -> String` / `Mixer::source_channel_for(item, name)`.
4. Optional (phase 3): one focused loudness slot, see §3.5.
5. No change to `LevelTap`, the delay line, monitor routing or the queue: they already satisfy
   "the mix thread never blocks" (`lib.rs:987-998` for the drain, `:790-795` for the non-blocking
   hand-off; the loudness queue is the separate pattern at `loudness.rs:298-320`).

### 3.4 FFI

Two additions. **No `FerrousAudioChannel`/`FerrousAudioStrip` field changes**: those structs are
pinned at 216/32/248 bytes by `tests/header/audio_smoke.c:13-15` and the Rust test
`crates/ferrous-ffi/src/audio.rs:1019-1025`; adding balance there would break the stride and every
existing consumer (`audio.rs:39-43` says so explicitly). Balance travels in JSON instead.

**(a) `ItemPatch` audio fields** (`crates/ferrous-ffi/src/scenes.rs:45-60`) — the durable write path,
used by the mixer's debounced commit, the source editor, OBS import fixes and the remote dispatcher:

```jsonc
// ferrous_source_update_json(id, {...})   — every field optional
{ "audio_volume": 0.5,      // finite, 0.0..=2.0
  "audio_muted": false,
  "audio_balance": 0.0,     // finite, -1.0..=1.0
  "audio_tracks": 1,        // & 0x3f; 0 allowed
  "audio_monitor": 0,       // 0..=2
  "audio_sync_ms": 80 }     // 0..=5000
```

Validation follows the transform precedent (`scenes.rs:101-106`: out-of-range is
`FERROUS_E_INVALID` with a field-named message, never a silent clamp). That is a deliberate
difference from the channel setters, which clamp to satisfy OBS clients
(`docs/REMOTE-PROTOCOL.md:504`).

**(b) `ferrous_source_audio_json(handle, char** out)`** — one cheap, non-destructive read for the
per-source list, including sources that are not running:

```jsonc
{ "count": 2, "max_tracks": 6, "max_sync_ms": 5000,
  "sources": [
    { "id": 7, "scene": 0, "current": true, "name": "Game", "kind": "game_capture",
      "has_audio": true, "running": true, "active": true, "channel": "source-7",
      "volume": 0.5, "muted": false, "balance": 0.0, "sync_ms": 80,
      "tracks": 1, "monitor": 0 }
  ] }
```

`has_audio` comes from `SourceConfig::has_audio()`; `running`/`active` from
`mixer.channel("source-<id>")` (atomics). It needs a borrow-only accessor on the FFI engine handle
(a `with_collection(|&SceneCollection| …)` next to `collection_snapshot`, `engine.rs:147-151`) so it
does not clone the collection; **poll it at 1–2 Hz**, like `ferrous_audio_state_json`
(`audio.rs:890-893`). `ferrous_source_kinds_json` (`capture.rs:717-742`) should also carry
`"has_audio"` per kind, so a generated editor does not duplicate the predicate.

**Not needed:** per-source meters. They already exist: every channel, including `kind = SOURCE`
(`audio.rs:67-76`, `168-176`), is in `ferrous_audio_snapshot` with its own peak/RMS
(`audio.rs:557-612`), read once per timer tick at 30 Hz. The single-consumer rule
(`audio.rs:14-20`) is unchanged.

### 3.5 Optional: per-source loudness for the focused strip

`LoudnessTap` has 7 fixed slots (`MASTER_SLOT = 6`, `loudness.rs:62-64`). Give `AudioChannel` a
`loudness_slot: AtomicU32` (0 = none, 1 = the focus slot); the tick copies the post-fader chunk to
that slot only when set (`loudness.rs:298-320` pattern — one extra 3.84 kB copy + `try_send` per
10 ms, ~384 kB/s, no allocation). `SLOTS` becomes 8 and `Loudness` gains a `focused` snapshot.
FFI: `ferrous_audio_loudness_focus(handle, const char* channel_id)` (null clears) and
`ferrous_audio_focused_loudness(handle, FerrousAudioLoudness* out)`. Cost on the analysis thread is
one extra gating pass, which grows with programme length (`loudness.rs:73-79`); it must be measured
with `loudness_meter_cost` before it ships. This answers A-06 without seven analyzers.

### 3.6 Threading and cost summary

| Work | Thread | Cost |
|---|---|---|
| fader drag | GUI | one atomic store per flush (Qt already 50 ms, `mixerbridge.cpp:20`) |
| item commit | GUI | one `mutate_collection` = collection clone + `set_scenes` compare (`engine.rs:176-186`, engine `:1911-1916`); only on commit, never per frame |
| change-guarded apply | render | 6 compares per cached source per frame |
| balance | mixer | skipped at 0; otherwise one multiply per sample |
| per-source meters | GUI | already in the one snapshot call |
| focused loudness | mixer + analysis | one copy/tick + one publish slot, measured |

`[GPU-BUDGET.md]` classification: **no GPU change** — audio only; no compositor pass is added or
altered.

---

## 4. UI

### 4.1 Shape

The Mixer dock keeps its strip row **and** gains a per-source table (OBS's Advanced Audio Properties,
as a sibling tab), not a replacement:

```
Mixer dock
├─ Devices (today's strip row)       Desktop · Mic/Aux · extra inputs · Soundboard · Master
└─ Sources (new tab)                 one row per audio-capable item of the current scene
```

- **Strip row**: unchanged for device channels. Source strips keep fader, stereo meter, gain,
  mute, solo, MON, tracks menu, delay menu, loudness — the same widget (`ChannelStrip.qml`), with an
  `isSource`/`sourceId` role so its writes go through the item commit instead of the channel-only
  path.
- **Sources tab**: a row per item with `has_audio`, ordered by the Sources panel (the collection's
  item order), with columns: name + kind chip, fader + meter, Mute, Monitor (3-state), Balance,
  Sync offset (ms, ±10), Tracks 1–6 as a checkbox matrix, and the source's device/file/process as
  read-only text with "Properties…". This is the OBS dialog, and it is the only place balance
  appears.
- A source that is not running (`running: false`) still has a row, dimmed, with a "stopped —
  values saved" chip; its edits persist through the item patch. This keeps the list **stable** like
  OBS's, instead of the current behaviour where hidden sources vanish from the mixer after
  `IDLE_GRACE` (`lib.rs:6135-6156`).

### 4.2 What each control writes (Qt)

| Control | Write | Read |
|---|---|---|
| source fader (strip or row) | channel atomic at drag rate, `audio_volume` on the 50 ms flush | snapshot (`volume`) |
| source mute | channel atomic + `audio_muted` on flush | snapshot/state JSON |
| balance | `audio_balance` on flush, channel `balance` immediately if available | source-audio JSON |
| sync offset | `audio_sync_ms` immediately (±10 ms menu, 0–5000) | source-audio JSON |
| monitor | `audio_monitor` immediately | snapshot + source-audio JSON |
| tracks | `audio_tracks` immediately | snapshot + source-audio JSON |
| filters | existing Filters panel (S-13) | collection |
| device/file/process | Properties (S-04) | collection |

`mixerbridge` needs an id→row map: sorting rows by the collection order breaks the current
`m_strips[i] ↔ m_rows[i]` assumption (`mixerbridge.cpp:424-471`, `:487-578`). Sort once when the
order changes, then join by id every tick.

### 4.3 What the existing channel strip keeps

Everything it has (`ChannelStrip.qml:5-48`, menu `:352-419`): label, kind chip, vertical fader,
peak+RMS meter with peak-hold, gain readout, mute, MON, solo, tracks menu, delay menu, LUFS bar.
Two changes only: (a) for a source, its menu items and fader commit through the item; (b) the LUFS
line says "track 1" (or the lowest track it feeds) unless the focused loudness slot is on (§3.5),
in which case it shows the source's own reading. No second fader, no duplicated mute state.

### 4.4 egui

Keep as is, plus balance in the existing per-channel audio window (`app/src/app/mod.rs`). Its
channel→item mirror (`app/src/app/mod.rs:1151`) is what makes it durable today; the change guard makes it
remain correct. The mixer's horizontal/vertical layouts and group headers (`app/src/mixer.rs:1-16`,
`app/src/app/mod.rs`) are unaffected.

### 4.5 Interaction and budget

- Timers unchanged: 33 ms focused / 100 ms unfocused meters (`mixerbridge.cpp:16-17`), 500 ms state,
  250 ms loudness (`:18-19`). The Sources tab reuses the 500 ms state poll for the source-audio
  JSON; no new timer.
- Accessibility: every fader needs `Accessible.name`/`description` (the pattern is already in
  `ChannelStrip.qml:304-313`), the tracks matrix needs keyboard toggles and focus rings, and
  `font.pixelSize` stays integer (CLAUDE.md gotcha).
- Nothing in the audio path asks for a repaint: the meter timer is the only redraw driver, so the
  `STARTUP-UI-BUDGET` idle rule is unchanged.

---

## 5. Compatibility

### 5.1 Saved collections

- The six existing fields already round-trip through serde (`scene.rs:596-614`) and through
  `ferrous_engine_collection_json` / `set_collection` (`ferrous.h:823-857`, used by Qt at
  `ui-qt/enginebridge.cpp:468-470`, `:1686-1721`). Nothing changes for them.
- The new `audio_balance` uses `#[serde(default)]`, so a collection written by an older build loads
  with 0.0 (neutral) and a collection written by the new build is readable by an old build (unknown
  fields are ignored by serde's default struct handling; the import path is the only consumer that
  reads fields by name). The collection has no version field to bump (`SceneCollection`,
  `scene.rs:1012`), and none is needed.
- Until S-19/U-02 land, the Qt shell writes nothing to disk at all (`PARITY-MATRIX.md` S-19, U-02).
  This design makes the *in-memory* round-trip correct now and the *file* round-trip correct as soon
  as persistence lands; it does not depend on it.

### 5.2 Settings schema

No new settings keys: per-source audio belongs to the scene item, device audio to `AudioSettings`
(`settings.rs:300-348`). `crates/ferrous-config-ffi`'s `INTERNAL` list (`schema.rs:220-258`) keeps
its current entries and explanations. A profile written by either shell remains valid.

The device channels have the mirror-image persistence gap and it is **not** fixed here: the Qt
mixer writes `ferrous_audio_set_volume("mic")` but never writes `audio.mic_volume` back
(`mixerbridge.cpp:1067-1119`), so the next settings apply restores the settings value; egui does
write it back every tick (`app/src/app/mod.rs:1151`). That is U-02's job (persist settings), not this
design's — but the Qt Sources tab must not repeat the mistake for source strips.

### 5.3 egui

Unchanged behaviour, deliberately: it already edits source tracks/monitor/sync on the item and
mirrors fader/mute into it. With the change guard, the mirror becomes a value-equal no-op rather
than a fight. The only visible difference is that a monitored source no longer sleeps — a fix, not a
regression.

### 5.4 OBS import

Already mapped (`import_obs.rs:553-569`): `volume` → `audio_volume`, `muted` → `audio_muted`,
`mixers` → `audio_tracks`, `monitoring_type` → `audio_monitor`, `sync` (ns) → `audio_sync_ms` (ms).
Add:

| OBS field | Ferrous | Note |
|---|---|---|
| `balance` (−1…1) | `audio_balance` | new |
| `sync` negative | clamped to 0 + a report line | Ferrous cannot advance audio; OBS's dialog allows −950 ms (`OBSAdvAudioCtrl.cpp`, unverified here) |
| `mixers == 0` | currently forced to 1 (`:553-557`) | keep, but report it; OBS's "no track" means not recorded |
| `force_mono` / surround | not imported | no model; out of scope |

Also import per-source *filters* stays as it is (the chain is mapped separately in the same
function).

### 5.5 Remote protocol

R-04's per-source audio family can be built on the same item fields:
`GetInputAudioTracks`/`SetInputAudioTracks`, `GetInputAudioBalance`/`SetInputAudioBalance`,
`GetInputAudioSyncOffset`/`SetInputAudioSyncOffset` (ns ↔ ms),
`GetInputAudioMonitorType`/`SetInputAudioMonitorType`. The existing dispatcher resolves an input by
channel **name** (`app/src/remote.rs:311-320`), which already finds source channels; the new writes
must go to the item (or to the channel and be mirrored) so they are durable. Until then,
`docs/REMOTE-PROTOCOL.md:526` stays accurate.

---

## 6. Acceptance

Each row is a test or a measurement, not a promise. "Source" means a `SceneItem` with
`has_audio`; the test collection uses two (e.g. a media source and a capture card).

| # | Claim | Evidence to add | Pass condition |
|---|---|---|---|
| A1 | A source's fader changes **only** that source, and gain is applied once | `ferrous-audio` unit test: two channels at 0.5 input, set one item/channel volume to 0.5 through the new path, run one `MixPass::tick` | the untouched channel's samples are bit-identical; the changed one is `0.25`, not `0.125` |
| A2 | Editing a source through the item survives, editing through the channel is not reverted | engine test: (a) set `audio_tracks = 0b100` via `source_update_json`, tick twice, read the channel; (b) `ferrous_audio_set_tracks("source-N", 0b010)`, tick twice, read the channel again | (a) the channel follows the item on the first tick after the edit; (b) the channel keeps `0b010` until the item changes |
| A3 | Sync offset shifts audio only, never video | unit test: `audio_sync_ms = 100`, feed a ramp, assert the first 100 ms of that channel's contribution are silent and the rest is shifted exactly; plus a tree check that `audio_sync_ms` is read only in `sync_sources` | audio offset exact to the sample; no frame timing/metric changes in `render_bench` |
| A4 | Monitoring goes only to the monitor device | existing tests `the_monitor_mix_follows_solo_and_the_master`, `nothing_is_monitored_without_a_monitor_device` (`lib.rs:1436-1473`) plus one: `MonitorOnly` source with `tracks = 0b11_1111` | every track chunk is silent for it, `pass.monitor` is not; with no monitor stream, `pass.monitor` is empty and tracks are unchanged |
| A5 | A monitored source keeps running off-canvas | engine test: hide the item, advance past `IDLE_GRACE`, `sync_sources` | the source and its channel still exist; clearing monitoring lets it sleep |
| A6 | Track assignment round-trips | FFI test: `source_update_json` → `ferrous_engine_collection_json` → `set_collection` → read back; and `ferrous_source_audio_json` | `audio_tracks`/`audio_monitor`/`audio_sync_ms`/`audio_balance`/`audio_volume`/`audio_muted` equal after the round trip |
| A7 | Balance is neutral by default and only attenuates | unit test at 0.0 (bit-identical mix), at −1.0 and +1.0 | at 0.0 the output is unchanged; at an extreme only the opposite side is attenuated |
| A8 | Meters update at 30–60 Hz with no render-thread stall | Qt timer unchanged (`mixerbridge.cpp:16-17`); `ferrous_audio_snapshot` benchmark with 16 source channels; engine `mix_tick_cost` (`lib.rs:1477-1507`) | snapshot < 1 ms for 16 channels; a mix tick stays far below 10 ms; no engine lock taken in `pollMeters` |
| A9 | Loudness per track still matches EBU R128 | existing `loudness.rs` tests (−23 LUFS reference `:634-641`, silence `:646-667`, bit-identical with the meter on/off `:777-795`) | unchanged; the focused slot (if shipped) does not move any track reading |
| A10 | The channel mixer is not regressed | `cargo test -p ferrous-audio` (mix tests `lib.rs:1277-1507`), `cargo test -p ferrous-ffi` (audio tests `audio.rs:991-1166`, `tests/abi.rs:2350+`) | all pass; struct sizes still 216/32/248 |
| A11 | A monitored/source edit survives a Qt restart | manual verify script: set a source fader, monitor and track, restart the shell (once S-19 lands) | values restored from the collection |

---

## 7. Effort and order

Agent-hours, implementation plus the evidence row it needs; review and packaging excluded.

| Area | Work | Hours |
|---|---|---|
| **engine** | change-guarded `AudioBlock` apply, `audio_applied`, `finish_start` reset, monitored sources in `needed`, tests A1/A2/A5 | 10–16 |
| **core** | `audio_balance` + defaults, `SourceConfig::has_audio()`, OBS import balance/negative-sync report | 4–7 |
| **audio** | `AudioChannel::balance` + pan in the tick, source-channel id helper, tests A1/A7 | 6–9 |
| **ffi** | `ItemPatch` fields + validation, `ferrous_source_audio_json` + borrow accessor, `has_audio` in the kind catalog, header/README/ABI tests, A6 | 8–12 |
| **ui (Qt)** | Sources tab + model roles, id→row join, route strip writes through the item commit, balance/sync/tracks/monitor controls, not-running rows, keyboard/a11y, verify A11 | 18–28 |
| **docs/verify** | header + README updates, the A1–A11 evidence run, `render_bench` + a `mix_tick_cost` figure | 4–6 |
| **Total** | | **50–78** |

Optional: focused per-source loudness §3.5 (+10–16), negative sync offset via a video delay (+8–12,
needs a compositor decision), browser/plugin audio capture (+40–80, capture work, not this note).

**Order** (each step ships on its own):

1. Engine change guard + monitored sources stay alive (fixes the snap-back and the monitoring
   death; no ABI change; egui unaffected).
2. `ItemPatch` audio fields + `ferrous_source_audio_json` + ABI tests.
3. Qt: route source strips through the item, add the Sources tab **without** balance (all five
   existing controls, stable ordering, not-running rows). This is the parity step streamers notice.
4. Balance end to end (core → audio → engine → ffi → Qt + egui).
5. Focused loudness (measure first) and the monitor-device live switch (`DeviceKind::Monitor`,
   removing the full audio restart at `engine :3115-3120`).
6. Remote per-source audio requests on the same fields (R-04), once 2–4 are in.

---

## 8. Risks and open questions

1. **OBS's balance law.** OBS stores −1…1 and applies it through `obs_balance_type`
   (`OBS_BALANCE_TYPE_SINE_LAW`/`SQUARE_LAW`/`LINEAR` in `obs-source.h`); the frontend slider is
   0…100 centred at 50. Slice 2 implements **linear, attenuate-the-opposite** (the far side is
   scaled by `1 - |b|`, the near side stays at unity) because it never boosts and is bit-identical
   at centre. The exact OBS **default** law was still not verified against `libobs` source; if it
   is a sine or square law, only the gains in `ferrous_audio::balance_gains` change (stored values
   and the ABI are unaffected), so confirm with an OBS capture before claiming curve parity.
2. **Monitor and the master fader.** The monitor mix is scaled by the master today
   (`lib.rs:943-954`, test `:1436-1459`). OBS has no equivalent master, so there is no reference
   behaviour. Keep it (documented) or make monitoring pre-master; changing it needs the test updated
   and a product call. This note keeps it.
3. **Two writers.** The change guard makes the common cases correct, but a channel edit that is
   never committed (a Qt crash during a drag) is lost. The commit is the existing 50 ms flush, so
   the window is small; the UI should commit on release and on window deactivate.
4. **`mutate_collection` cost.** One collection clone + a full `set_scenes` comparison per commit
   (`engine.rs:176-186`, engine `:1911-1916`). Never call it per drag frame; the fader must stay on
   the channel atomic. Measure with a 200-item collection before shipping.
5. **Per-source loudness cost.** The gating pass scales with programme length
   (`loudness.rs:73-79`); one focused slot is affordable, N slots for N sources is not obviously so.
   Measure with `loudness_meter_cost` (release, ~0.36 ms/hour/slot quoted in the module docs) before
   offering an "all sources" switch.
6. **Negative sync offsets.** Ferrous can only delay audio; OBS allows negative offsets (audio
   earlier). Import clamps and reports. A real fix needs a video delay line and belongs to the
   compositor, not here.
7. **`m_strips` ordering.** Sorting the Qt model by the collection order breaks the current
   index-aligned snapshot read; the join must be by id, and `beginResetModel` must not reset the
   fader override map (it already preserves solo, `mixerbridge.cpp:437-462`).
8. **Monitor device switching** restarts the whole audio engine (`engine :3115-3120`); a
   `DeviceKind::Monitor` on the existing device command channel is the fix, and it is small, but it
   touches the same blocking switch path (`ferrous-audio/src/lib.rs:527-549`).
9. **Browser and native-plugin audio** have no sink (`ferrous-capture/src/lib.rs:200-211`,
   `:233-235`); OBS sources of those kinds will still be silent after this work. Out of scope, and
   the import report already flags unsupported kinds.
10. **Documentation drift found while verifying.** `docs/QT-ENGINE-ABI.md:109-117` shows an older
    audio API (`FerrousAudioChannel` field order, `ferrous_audio_levels(..., float* peak_l, ...)`);
    the real header is `crates/ferrous-ffi/include/ferrous.h:95-172`, `:507-691` and the code is
    `crates/ferrous-ffi/src/audio.rs`. That page should be regenerated from the header, separately
    from this note.

---

## 9. Status log

### Slice 1 — the write path (implemented 2026-12-04, uncommitted)

**Landed.** The snap-back, the swallowed patch fields and the monitoring sleep are fixed; no GPU
or capture path changed, no ABI struct changed, no new mix pass.

| # | Change | Where |
|---|---|---|
| 1 | `SceneItem.audio_balance: f32` (`#[serde(default)]`, 0.0 neutral) + both constructors; OBS import maps `balance` (−1…1) | `crates/ferrous-core/src/scene.rs`, `import_obs.rs` |
| 2 | `AudioBlock { volume, muted, balance, tracks, monitor, sync_ms }` and `CachedSource.audio_applied: Option<AudioBlock>`; the pass applies the item block **only when it differs** from the last one applied. `finish_start` clears it (a restart re-applies the whole block), a sleeping source clears it with the channel | `crates/ferrous-engine/src/lib.rs` (`sync_sources`, `finish_start`) |
| 3 | `needed = keep_running || shown || audio_monitor != 0 || Scene/Clone`, so a monitored source never sleeps after `IDLE_GRACE`; unmonitored items keep the old policy | `crates/ferrous-engine/src/lib.rs` |
| 4 | `may_have_audio` is now `pub` (the FFI's `has_audio` uses the same predicate as the capture wiring) | `crates/ferrous-engine/src/lib.rs` |
| 5 | `ItemPatch` accepts `audio_volume`, `audio_muted`, `audio_balance`, `audio_tracks`, `audio_monitor`, `audio_sync_ms`; each is validated (finite/ranges: 0…2, bool, −1…1, 0…63, 0…2, 0…5000) with `FERROUS_E_INVALID` naming the field and nothing changed; `add` honours the same block | `crates/ferrous-ffi/src/scenes.rs` |
| 6 | A successful patch also mirrors the block onto the live `source-<id>` channel when it exists (best effort, no error state touched; a stopped source stores the values and applies them at start) | `crates/ferrous-ffi/src/scenes.rs` (`apply_live_audio`) |
| 7 | `ferrous_source_audio_json(handle, out)` — `{count, max_tracks:6, max_sync_ms:5000, sources:[{id, scene, current, name, kind, has_audio, running, active, channel, volume, muted, balance, tracks, monitor, sync_ms}]}`; borrows the collection (`EngineInner::with_collection`), reports stopped sources (`running:false`), null-safe | `crates/ferrous-ffi/src/scenes.rs`, `engine.rs`, header |
| 8 | Header regenerated; additive ABI (no struct/shape change) | `crates/ferrous-ffi/include/ferrous.h` |

**Change-guard mechanism.** The item is the persisted document; the channel atomic is the live
authority. The render pass compares the six-word `AudioBlock` built from the item against
`audio_applied` (one compare per cached source per frame, no lock/allocation). A channel-only edit
does not change the item, so it is not reverted; an item edit (patch, collection reload, import,
undo, another pane) does, so it reaches the channel on the next pass. A restarted source starts
from `None` and re-applies everything. `balance` is part of the compared block and (since slice 2)
is applied to the audio layer like the other five fields.

**Evidence.** `cargo test -p ferrous-engine --lib idle_tests` 16/16, including
`an_item_audio_edit_reaches_the_channel_and_channel_edits_are_not_reverted` (edit reaches the
channel; a channel-only edit survives a later pass; a later item edit still reaches it) and
`a_monitored_source_never_goes_idle_but_an_unmonitored_one_still_does`. `cargo test -p ferrous-ffi
--lib` 48/48 (patch parse/validation, inclusive bounds, per-field refusal messages);
`cargo test -p ferrous-ffi --test abi source_audio -- --test-threads 1` passes (shape/types, a
stopped source's row, `has_audio:false` for display capture, out-of-range refusal naming each
field, collection round trip, null arguments). clippy `-D warnings`, `cargo fmt --check`, header
`check.bat` (C11/C++17) clean. No `render_bench`/GPU figure is needed: audio only, no pass added.

### Slice 2 — balance end to end (implemented 2026-12-04, uncommitted)

**Landed.** Balance is now a real mixer node: the item's `audio_balance` is stored, persisted,
mirrored onto the live channel by a patch and applied by the engine's change-guarded block, and the
mixer pans the post-fader signal before the meters, the monitor sum and the track sends. No ABI
struct changed (`FerrousAudioChannel` is still 216 bytes), no GPU pass, nothing new per tick at
balance 0.

| # | Change | Where |
|---|---|---|
| 1 | `AudioChannel.balance: AtomicF32` (default 0.0) with `balance()`/`set_balance()` clamped to −1…1 (NaN ignored); `balance_gains()` holds the law | `crates/ferrous-audio/src/lib.rs` |
| 2 | `MixPass::tick` applies balance after the fader/duck multiply and before `decay`/`levels.feed`/the monitor sum/the track sends; skipped when exactly 0.0, and the peak is recomputed only on the panned path | `crates/ferrous-audio/src/lib.rs` |
| 3 | `AudioBlock::apply` calls `set_balance`; the stale "not applied" note is gone (the field was already in the compared block, so the change guard is unchanged) | `crates/ferrous-engine/src/lib.rs` |
| 4 | `apply_live_audio` mirrors `audio_balance` like the other five fields (best effort; a stopped source stores it and applies it at start) | `crates/ferrous-ffi/src/scenes.rs` |
| 5 | `ferrous_audio_set_balance(handle, id, balance)` — live setter, clamps like the fader, rejects NaN, unknown/null ids `FERROUS_E_INVALID`; exported in `ferrous-ffi`'s Rust re-exports and the cbindgen header | `crates/ferrous-ffi/src/audio.rs`, `src/lib.rs`, `include/ferrous.h` |
| 6 | `ferrous_audio_state_json` gains `"balance"` per channel (JSON only; the pinned struct is untouched) | `crates/ferrous-ffi/src/audio.rs` |

**The law.** Linear, attenuate-the-opposite: `b > 0` (right) gives `left = 1 - b`, `right = 1`;
`b < 0` gives `left = 1`, `right = 1 + b`, with `b` clamped to −1…1. Chosen because it never
boosts (so balance cannot clip a mix on its own and cannot fight the fader's documented 0…2 range)
and because the centre is exactly 1.0 on both sides, which the tick skips — a project that never
touches balance renders bit-identically to a build without the node and pays one atomic load.
OBS's own default curve (linear/sine/square, §8.1) is still unverified; changing it later touches
only `balance_gains`, not the stored values or the ABI.

**Evidence.** `cargo test -p ferrous-audio --lib mix_tests`: 9/9, including
`balance_attenuates_only_the_opposite_side_and_centred_is_a_bypass` (0.0 equals the pre-change
chunk bit for bit, also after visiting −1/+1/−0.5; hard left/right zero the opposite side only;
±0.5 give 0.5/0.5 and 1.0/0.25 on a 1.0/0.5 stereo signal; clamping and NaN) and
`balance_sits_before_the_meters_and_the_monitor_send` (peak/RMS, track chunk and monitor chunk are
all post-pan). `cargo test -p ferrous-engine --lib idle_tests`: 16/16, with the balance assertions
added to `an_item_audio_edit_reaches_the_channel_and_channel_edits_are_not_reverted` (item −0.5
reaches the channel; a channel-only 0.75 survives a sync pass; a later item 0.25 wins).
`cargo test -p ferrous-ffi --lib`: 49/49, including `an_audio_balance_patch_reaches_the_live_source_channel`
(patch −0.5 lands on the channel; an out-of-range 1.5 is refused and leaves it at −0.5).
`cargo test -p ferrous-ffi --test abi source_audio audio_balance -- --test-threads 4`: 2/2, with
`audio_balance_is_reported_and_clamped_without_breaking_state` covering the JSON field, clamping,
NaN refusal and null/unknown ids. Out-of-range patches are still refused per field, as slice 1's
tests already pinned.
clippy `-D warnings` (audio/engine/ffi), `cargo fmt --check` and header `check.bat` (C11/C++17,
including `ferrous_audio_set_balance`'s signature) are clean. No `render_bench`/GPU figure is
needed: audio only, no pass added.

**Evidence row A7 is now covered** for this implementation, with one caveat: the test asserts *our*
law (0.0 identical, an extreme attenuates only the opposite side); curve parity with OBS's default
still needs the capture in §8.1.

**What is left after slice 2.**
1. **UI (slice 4/next lane):** the Qt Sources tab's Balance column (write through
   `ferrous_source_update_json`, read `balance` from `ferrous_source_audio_json` and
   `ferrous_audio_state_json`) and egui's per-channel audio window (`app/src/app/mod.rs`). Both shells
   can already call `ferrous_audio_set_balance` for an immediate move; the item patch is what
   persists it.
2. **OBS import balance is already mapped** (`import_obs.rs` `"balance"` → `audio_balance`); no
   further core work.
3. **OBS law confirmation** (§8.1) before claiming curve parity.
4. **Remote family (R-04):** `SetInputAudioBalance` can map onto the same item field once the
   dispatcher writes the item instead of the channel only.
