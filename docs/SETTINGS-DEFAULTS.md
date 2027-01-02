# Settings defaults, and what a new user gets

One question decides this document: **what does a profile contain the moment a person installs
Ferrous Studio and presses Record or Go Live for the first time?** Every value below is chosen from
evidence in this repository, with the file that justifies it, because a wrong default is worse than
an ugly one: it is the path a user never asked for and may never find the switch for.

The defaults live in two places that must agree: the `#[serde(default …)]` attribute (what a saved
document without the key means) and `impl Default` (what a profile this build *creates* contains).
They agreed everywhere except one bug this audit found; see §2. The first run then refines the few
values that depend on the machine (§3).

Measured on the machine this was written on (`Engine::hardware_facts`):

```
adapter      GPU: NVIDIA GeForce RTX 4070 Ti SUPER (Dx12)
vendor       NVIDIA
nvenc        true (driver API 13.1)
recommended  h264_nvenc, preset p5, both outputs
```

A machine with no NVIDIA driver gets `libx264` / `veryfast` and everything else the same.

## 1. The first run (`app/src/setup.rs`)

Setup opens by itself while `ui.setup_done` is false — a new profile, or any profile that has not
finished setup — and never again after Finish or Skip (`app/src/app/mod.rs`). The menu re-opens it
("Set up again…", advanced mode). Four pages: Choose, Running, Checked, Results.

**Choose — where you go.** Tiles: Twitch, TikTok LIVE, YouTube, Just recording, Somewhere else (your
own RTMP/SRT server), plus "Bring an OBS setup over instead". Twitch asks for the stream key;
"Somewhere else" asks for the server URLs. Recording-only skips the upload and ingest tests; TikTok
skips the ingest test (it hands out a new server for each LIVE).

**Running — the benchmark ("This takes about a minute. Nothing goes live.").** A background thread
(`ferrous-bench`) measures the PC and the connection:

- the compositor draws a busy 3-layer scene at each candidate resolution (up to the display's height);
- every usable encoder — the best hardware H.264 and HEVC/AV1, plus x264 — gets a real timed 2.5 s
  FFmpeg encode at each candidate resolution/frame rate, and reports the frames per second it kept;
- an 8 s upload test (streaming only);
- ingest servers ranked by TCP latency and jitter — Twitch's published list, YouTube's
  primary/backup, or the custom URLs — and, for Twitch with a key, a bandwidth test on the three
  closest servers (Twitch accepts it without going live).

**Checked — what this PC kept up.** The best encoder that stayed real-time, the compositor's cost per
frame at each resolution, the upload against what the places need, and a microphone check.

**Results — what we set.** One summary line per place (resolution, fps, bitrate, "Made by"), the
closest ingest server first, and the settings Apply will write. `ferrous_bench::recommend` turns the
measurements into settings: the encoder and bitrate come from `ferrous_encode::autoconfig::recommend`,
the resolution from what was measured to keep up, and the streaming share of the upload is split
across the chosen places. Apply writes the stream and recording settings, sets `ui.setup_done = true`
and saves the profile; Skip marks it done too. TikTok as the only place makes the main stream vertical
(a 1080x1920 canvas); the other places become extra destinations.

An earlier three-step sheet was removed in `0bcaf93`; the setup above is the first run today. The old sheet's gating (`Settings::wants_onboarding`, `ui.onboarding_done`) remains
in `ferrous-core`, unused.

## 2. Every field: serde default, `impl Default`, correct path

The audit's result: after the one bug below, **`impl Default` and the serde default agree on every
field except the schema marker**, and every value is the evidence-backed path. `Schema version` is
the deliberate exception (`serde` absent ⇒ `0` = "written before the marker"; `impl Default` ⇒ the
current version, so a fresh profile is never migrated).

Collections (`docks`, `hotkeys`, `links`, `destinations`, `recording_presets`, `soundboard.pads`,
`extra_inputs`, `custom_docks`, `saved_layouts`, `hidden_stats`, `recent_sources`,
`mixer_collapsed_groups`) are empty by design: a new user has no devices, no presets and no docks
chosen yet. The layout is `None` and Simple mode is on, so the first window is populated by the
shell's default arrangement.

### `Settings` root

| Field | serde | `impl Default` | Correct path, and why |
|---|---|---|---|
| `schema_version` | `0` (absent key) | `SCHEMA_VERSION` (3) | **Divergence, deliberate.** An absent marker must read as "never migrated"; a profile this build writes is current. See §6. |

### `VideoSettings`

| Field | serde | impl | Correct path, and why |
|---|---|---|---|
| `base_width` x `base_height` | 1920x1080 | 1920x1080 | 1080p is the canvas every streaming target accepts and what the capture/encode measurements use (`BENCHMARKS.md`, `VALIDATION.md`). |
| `output_width` x `output_height` | 1920x1080 | 1920x1080 | Same as the canvas: no downscale, no second scaler in the path (`PIPELINE-REBUILD-BRIEF` D4). |
| `fps` | 60 | 60 | 60 is the rate the pipeline is measured at and what most platforms take (`GUIDE.md`). |
| `renderer` | `Auto` | `Auto` | GPU compositor when an adapter exists, CPU fallback otherwise (`PIPELINE-REBUILD-BRIEF` §7.8). Never a hard GPU-only choice. |
| `vertical` | `null` | `null` | The vertical canvas is opt-in; a new user has not asked for a second render pass. |
| `conversion` | `#[serde(skip)]` | `Auto` | Not a setting any more: the engine plans NV12 itself (`plan_nv12`, brief §7.4). |
| `gpu_priority` | `false` | `false` | **Off by default (2026-12-08):** on the machine that also plays the game it captures, Ferrous asking the driver to schedule its GPU work ahead of everything else makes the game worse. The setting stays for a user who sees dropped frames while gaming; turning it on applies immediately and cannot be lowered until restart (`GPU-BUDGET.md` lever D). |
| `zero_copy_encoding` | `true` | `true` | In-process NVENC fed from the canvas; falls back by itself when unavailable (`HARDWARE.md`: tested H.264/HEVC/AV1). |
| `gpu_preview` | `true` | `true` | **The bug this audit fixed:** serde said `true`, the literal said `false`, so every *new* profile was created on the read-back path (19.29 % idle vs 5.49 % shared device; `GPU-BUDGET.md` S1, `docs/archive/POLISH-LEDGER.md` §1). |
| `gpu_link_frames` | `false` | `false` | Deliberate: the GPU-decode path is proven only on this box and its fallback is per-process, not per-receiver yet (`docs/archive/wip/perf/AUDIT-LINK-FULL.md` L10). Flips when that lands. |

### `EncoderSettings` (stream and record)

| Field | serde | impl (stream / record) | Correct path, and why |
|---|---|---|---|
| `encoder` | `libx264` | `libx264` / `libx264` | **Hardware-gated, see §3.** The literal is the portable path; `Settings::recommended` picks `h264_nvenc` when NVIDIA's encoder is there. |
| `preset` | `veryfast` | `veryfast` / `veryfast` | Gated with the encoder (`p5` for NVENC). |
| `rate_control` | `Cbr` | `Cbr` / `Quality` | Streaming services expect CBR; a recording wants constant quality (`GUIDE.md` encoders section). |
| `bitrate_kbps` | 6000 | 6000 / 40000 | 6000 is the platform default the guide quotes; 40 Mbps is the cap for a CRF recording. |
| `quality` | 23 | 23 / 20 | CRF 23 for a stream is the x264 default; CRF 20 for a recording is the "visually lossless enough" point (`BENCHMARKS.md`). |
| `keyframe_interval_secs` | 2 | 2 / 2 | Two-second GOPs are what streaming services require and what seeking/replay expect (`VALIDATION.md`, `docs/archive/wip/perf/AUDIT-ENCODE.md`). |
| `b_frames` | 2 | 2 / 2 | Two B-frames is the measured quality/speed point for both x264 and NVENC. |
| `custom_args` | `""` | `""` | Nothing appended unless the user asks. |
| `effort` | `auto` | `auto` | NVENC effort follows the target profile (live vs record) unless overridden (`ferrous-nvenc`). |

### `StreamSettings` / `RecordSettings`

| Field | serde | impl | Correct path, and why |
|---|---|---|---|
| `service` / `server` | Twitch / its RTMP URL | same | The platform default the guide and the first-run flow assume (`GUIDE.md` streaming section). |
| `key` | `""` | `""` | Never a placeholder: an empty key is "not signed in". |
| `audio_bitrate_kbps` | 160 (stream) / 192 (record) | 160 / 192 | 160 kbps AAC is the platform default; 192 for the local file. |
| `audio_track` (stream) | 0 | 0 | Track 1. |
| `record.folder` | the user's Videos folder | same | Machine-dependent by nature (`crate::paths::default_recording_dir`); the golden fixture uses a placeholder and the test puts the real one back. |
| `record.format` | `Mkv` | `Mkv` | "MKV is the safe default: it survives a crash" (`GUIDE.md`); remux to MP4 afterwards. |
| `record.same_as_stream` | `false` | `false` | Recording uses its own quality-first encoder rather than the stream's CBR one. |
| `record.audio_codec` / `audio_tracks` | Aac / 1 | Aac / 1 | AAC in one track plays everywhere; AAC is the muxer-safe choice for MKV/MP4. |
| `record.filename_format` | `%Y-%m-%d %H-%M-%S` | same | Sortable, no characters Windows rejects. |
| `record.output_size` | `null` | `null` | Record at the output size; a second scale would be a second pass (`PIPELINE-REBUILD-BRIEF` D4). |
| `record.join_recovered_segments` | `true` | `true` | A recovery after a device loss should end in one playable file (M3). |
| `record.vertical_too` | `false` | `false` | No vertical file unless the vertical canvas is on. |

### `AudioSettings`

| Field | serde | impl | Correct path, and why |
|---|---|---|---|
| `desktop_enabled` | `true` | `true` | A stream without game/desktop audio is not a stream; the channel is on and muted-by-default is not assumed. |
| `mic_enabled` | `true` | `true` | As OBS: the Mic channel exists on first run; a machine with no input device produces silence, not an error path. |
| `desktop_device` / `mic_device` | `null` | `null` | The system default device, not a name that may not exist on another PC. |
| `*_volume` | 1.0 | 1.0 | Unity gain; the faders are the user's. |
| `*_muted` | `false` | `false` | Nothing muted on first run. |
| `*_name` | `""` | `""` | The built-in channel names. |
| `*_tracks` | 1 | 1 | Track 1, one output. |
| `*_monitor` | 0 | 0 | No monitoring: monitoring by default would feed the speakers back into the mic. |
| `*_delay_ms` | 0 | 0 | No offset until measured. |
| `monitor_device` | `null` | `null` | System default. |
| `*_filters` | empty | empty | No filter the user did not add. |
| `extra_inputs` | `[]` | `[]` | GoXLR/extra channels are configured, never invented. |

### `ReplaySettings`

| Field | serde | impl | Correct path, and why |
|---|---|---|---|
| `seconds` | 30 | 30 | A 30-second buffer is the platform-shareable default (`GUIDE.md` replay section). |
| `format` | `Mp4` | `Mp4` | A replay clip is written when saved, so the crash-safety argument for MKV does not apply; MP4 plays everywhere. |
| `vertical_too` | `false` | `false` | No second file unless asked. |
| `with_stream` | `false` | `false` | Off, as in OBS: the buffer uses memory. |
| `keep_after_stream` | `false` | `false` | A buffer that came on with the stream goes off with it. |

### `LinkOutputSettings` (list empty by default)

| Field | serde | impl | Correct path, and why |
|---|---|---|---|
| `enabled` | `false` | `false` | Links are configured per peer. |
| `name` / `port` / `pin` | "Ferrous Link" / 0 / "" | same | Port 0 = auto; an empty PIN is an open link on the LAN. |
| `target` | Program | Program | What a sender sends unless told otherwise. |
| `codec` | JPEG quality 88 | same | "JPEG is the low-latency default, with a quality preset and optional full colour detail" (`GUIDE.md`). Measured on loopback (1080p60, `--adapt 0`, photo content): q92 = 294.8 KB/pic, 45.01 dB, hand-off p95 33.8 ms, CPU 53 %; **q88 = 228.2 KB/pic, 43.00 dB, hand-off p95 17.2 ms, CPU 46 %**; q85 = 188.6 KB/pic, 41.90 dB, hand-off p95 17.2 ms, CPU 45 %. q88 keeps q85's latency and CPU while recovering 1.1 dB over q85; q92's extra 2.0 dB costs +29 % bytes and double the hand-off latency. The default was changed from 92 to 88 (both literals: this default and the codec-switch reset in `app/src/settings_ui/pages/link.rs`); a real 1 GbE pair run is still unmeasured. |
| `width` / `height` / `fps` | 0 / 0 / 0 | same | 0 = the canvas size and rate. |
| `audio` / `audio_track` | `true` / 0 | same | Send audio with the picture, track 1. |

### `UiSettings`

| Field | serde | impl | Correct path, and why |
|---|---|---|---|
| `preview_enabled` | `true` | `true` | The preview is the primary view (`GUIDE.md`). |
| `preview_max_fps` | 30 | 30 | The preview composes/publishes at 30 fps; the canvas and the output keep `video.fps` (60 by default). Measured: 30 fps preview cut focused 3D from 13.43 % to 9.58 % (`a98b95d`, `docs/archive/POLISH-LEDGER.md` §1). `0` still means uncapped. |
| `preview_slow_when_inactive` | `true` | `true` | Nobody watches a covered window at full rate; the GPU time is the game's. |
| `vertical_preview_detail`, `preview_detail` | 0 | 0 | 0 = as sharp as the dock shows it; the cheaper modes are opt-in. |
| `max_fps` | 60 | 60 | The window's redraw ceiling matches the canvas rate; the preview's own cap is 30. |
| `simple_mode` | `true` | `true` | A new user starts with scenes, sources, preview, mixer and the big buttons. |
| `one_bar` | `true` | `true` | The app's own top bar. The Windows title bar is one switch away. |
| `confirm_stop` | `true` | `true` | Ask before a running stream is stopped: a stray click must not end it. |
| `tall_layout` | `null` | `null` | `null` = not asked yet. The stacked layout is offered once, on a monitor that is taller than wide. |
| `layout` / `advanced_layout` | `null` | `null` | The default arrangement, not a saved tree. |
| `docks` / `saved_layouts` | empty | empty | Nothing hidden or rearranged yet. |
| `theme` / `animations` / `ui_scale` | graphite / true / 1.0 | same | The shipped look: Ferrous, short fades on, 100 % scale. `glass` and `motion` are no longer used. |
| `high_contrast` / `meter_patterns` | `false` | `false` | Accessibility options are opt-in. |
| `lock_layout` / `mixer_vertical` | `false` / `true` | same | Nothing locked; the mixer in OBS's vertical strip layout. |
| `perf_current_scene_only` | `false` | `false` | Show every source's cost until asked to filter. |
| `setup_done` / `tour_done` / `onboarding_done` | `false` | `false` | First-run markers: the benchmark setup and the tour have not been done. `onboarding_done` is vestigial — the sheet it gated was removed in `0bcaf93`; only the unused `Settings::wants_onboarding` reads it. |
| `preflight` | `true` | `true` | Check for the common mistakes when going live. |
| `check_updates` | `true` | `true` | One GitHub check at startup. It only tells; installing takes a click on **Update now**. |
| `eric_animated` / `eric_quips` | `true` / `true` | same | The helper is animated and speaks unless turned off (`docs/archive/APP-ERIC.md`). |
| `eric_dismissed` | `false` | `false` | His tips are visible. |
| `layout_rev` | 0 | 0 | The **layout** migrator's counter (`app/src/layout.rs`), not a new-user value: the shell bumps it as it migrates the arrangement. |
| `custom_docks` / `hidden_stats` / `recent_sources` / `mixer_collapsed_groups` | empty | empty | Nothing configured yet. |

### `RemoteSettings`

| Field | serde | impl | Correct path, and why |
|---|---|---|---|
| `enabled` | `false` | `false` | A network listener is opt-in. |
| `port` | 4455 | 4455 | The obs-websocket port tools expect (`REMOTE.md`). |
| `password` / `allow_network` | "" / `false` | same | Localhost only, no password, until the user turns on network access (which needs one). |

### `SoundboardSettings`

| Field | serde | impl | Correct path, and why |
|---|---|---|---|
| `pads` | `[]` | `[]` | The starter pads are added by the shell once (`starters_added`). |
| `duck_db` | 0.0 | 0.0 | Ducking off until the user sets a level. |
| `duck_channels` | `["mic"]` | same | The channel ducking would act on once enabled. |
| `starters_added` | `false` | `false` | The built-in sounds have not been added yet. |

### `CpuMode`

| Field | serde | impl | Correct path, and why |
|---|---|---|---|
| `cpu_mode` | `auto` | `auto` | The X3D-aware placement: Ferrous and its helpers stay off the cache CCD while a game is focused (`crates/ferrous-core/src/cpu.rs`, `GUIDE.md` troubleshooting). |

## 3. Hardware-gated defaults

Only two fields have a right answer that differs by machine, and they move together:

| Field | With NVIDIA's encoder | Without | Fallback |
|---|---|---|---|
| `stream.encoder.encoder` | `h264_nvenc` | `libx264` | The engine's `zero_copy_config` falls back by itself; `Default` is the portable pair. |
| `stream.encoder.preset` | `p5` | `veryfast` | |
| `record.encoder.encoder` | `h264_nvenc` | `libx264` | |
| `record.encoder.preset` | `p5` | `veryfast` | |

Everything else is machine-independent **on purpose**: `renderer: Auto` and `gpu_preview: true`
already fall back when the device cannot be shared, `zero_copy_encoding: true` falls back to the
FFmpeg path, and `gpu_link_frames: false` waits for evidence (§2). AMD's AMF and Intel's Quick Sync
are reported (`GpuVendor`) but **not** selected: this build has no zero-copy AMF/QSV path
(`HARDWARE.md`), so the tested portable encoder is the honest default.

The facts come from the engine, never a guess:

```rust
// crates/ferrous-engine/src/lib.rs
pub fn Engine::hardware_facts(&self) -> HardwareFacts
```

* NVENC: `ferrous_render::ferrous_nvenc::Api::load()` — loads the driver's DLL and queries its API
  version. No device, no encode session; cached once per process (`OnceLock`), so a device rebuild or
  a profile switch never re-probes. Sub-millisecond, and it is what the encoder path itself would do.
* Adapter and vendor: the renderer's own `describe()` string (`"GPU: <name> (<backend>)"`, or
  `"CPU"`), which the engine already publishes in `EngineStatus::renderer`. Vendor is classified from
  that name (`NVIDIA`/`AMD`/`Intel`/`Microsoft`/other) because the renderer exposes the name and
  backend, not wgpu's vendor id.

## 4. Tying it together

```rust
Settings::default()                    // the machine-independent profile, the golden fixture
Settings::recommended(&facts)          // default + the hardware-gated pair for this machine
Settings::restore_recommended(&mut s, &facts) -> Vec<&'static str>
                                       // moves only fields still at the portable default
Settings::encoder_for(nvenc) -> (&'static str, &'static str)
ferrous_core::settings::profile_exists(path)
```

`restore_recommended` is the existing-user, opt-in counterpart of the first run: it never touches a
value the user chose (a different encoder or preset), and reports the paths it moved for a "Restored: …"
line. The Settings hook is one line against the draft:

```rust
// settings_ui/home.rs: the "Review" button calls exactly this and nothing else.
self.draft.restore_recommended(&self.facts);
```

### A preset belongs to its encoder

`preset` is not a free-form string: `p5` is a name NVENC knows and x264 does not, `veryfast` the
other way round. Pairing `h264_nvenc` with `veryfast` (x264's default) makes FFmpeg reject
`-c:v h264_nvenc -preset veryfast` and the recording dies at start, so the two move together:

* **When the encoder changes in Settings** (Stream, Recording and each destination's encoder), the
  preset is kept if the new encoder lists that name, otherwise rewritten to its catalog default
  (`ferrous_encode::catalog`; `settings_ui::preset_after_switch`). Empty means "the encoder's
  default" and is always valid. The pending-changes panel shows it as two rows - `Encoder ...` and
  `Preset: p5 -> veryfast`, whose hover says why - because it is the same draft diff as everything
  else.
* **When a profile loads**, `Settings::repair_encoder_presets` applies the same rule once: a
  mismatched preset becomes the catalog default, the document is rewritten (atomic, previous save
  kept), one line is logged (`settings: repaired: stream.encoder.preset=p5`) and the one-time
  `Settings::migration_note()` says "Ferrous Studio corrected this profile: ...". A preset the
  encoder lists, an empty one, and an encoder this build does not know are left alone, and a
  matching profile is not rewritten at all.
* `ferrous-core` cannot depend on `ferrous-encode` (the dependency is the other way round), so it
  carries the family table (`PRESET_FAMILIES`); `settings_ui` has a parity test against the real
  catalog, so a drift between the two fails the build.

The wiring is in `app/src/settings_ui/mod.rs` (`SettingsWindow`):

* `pub facts: HardwareFacts` — the dialog starts with `HardwareFacts::unknown()` and the app sets it
  once the engine is up (`window.facts = self.engine.hardware_facts();`). Unknown reads as "say
  nothing about hardware and leave the reset disabled", never as a guess.
* **Reset to recommended** — in the Video tab and beside the header line. It calls
  `Settings::restore_recommended` and nothing else, so the pending-changes panel shows exactly the
  leaves it moved, and a value the user chose is never touched. Disabled (with the reason in its
  hover) while the machine is unknown or when every recommended field is already at the
  recommendation or a chosen value.
* **Canvas capability warning** — `capability_rows` asks `HardwareFacts::capability` for the draft's
  canvas *and* output at the draft's frame rate with every encoder it would actually use, and shows
  the model's own sentence (it names the number and the file) under the resolution rows, with a
  link to `docs/HARDWARE-CAPABILITY.md`. Recomputed from the draft each frame; never blocks Apply.
* **Header line** — `Custom setup · N settings differ from the recommendation` when the draft moves
  one of the four machine-dependent fields away from `Settings::recommended`; the hover lists
  `path: value (recommended value)` for each and explains that Reset only fills in defaults.

### The app wiring (`app/src/app/mod.rs`)

The first run opens by itself while `ui.setup_done` is false, and the menu re-opens it ("Set up
again…", advanced mode). Each frame the shell hands the setup the probe state, the display size, the
located FFmpeg and the devices around it, and acts on the `Outcome`:

```rust
// app/src/app/mod.rs — first run opens automatically
if !self.settings.ui.setup_done && self.setup.is_none() && !self.setup_dismissed {
    self.setup = Some(crate::setup::Setup::new(&self.settings));
}
// … the outcome is then handled:
match setup_out {
    Some(crate::setup::Outcome::Obs) => {
        // hand over to the OBS import wizard; setup_done is NOT set
    }
    Some(crate::setup::Outcome::Close { completed }) => {
        if completed {
            self.settings.ui.setup_done = true; // Skip is a deliberate finish
            // save the profile
        }
    }
    Some(crate::setup::Outcome::Apply(new)) => {
        let new = self.with_mixer_state(*new); // the mixer's state rides along
        match self.engine.apply_settings(new.clone()) {
            Ok(()) => {
                self.adopt_settings(new); // the recommended settings are in use
                // save the profile, toast "Your new settings are in use"
            }
            Err(e) => self.toast(e.to_string(), true),
        }
    }
    _ => {}
}
```

The OBS hand-over does not mark `setup_done`, so setup opens again next start until it is finished
or skipped.

## 5. Proof it cannot drift

`crates/ferrous-core/tests/fixtures/new-user.json` is the reviewed profile: **every** literal in
`Settings::default()`, field by field (the recording folder is a placeholder; the test puts the
machine's Videos folder back, and asserts the fixture lists every field the type has). A future
literal that drifts from the intended first run fails
`settings::defaults_tests::a_new_profile_is_the_reviewed_golden_profile` instead of shipping
silently.

`crates/ferrous-core/tests/fixtures/new-user-nvenc.json` is the same profile on a machine with
NVIDIA's encoder. A second test asserts `Settings::recommended(nvenc facts)` equals it, and that the
two differ **only** in the four `encoder`/`preset` fields. `Settings::recommended(HardwareFacts::unknown())`
must equal `Settings::default()` exactly.

The setup's own rules are tested in `app/src/setup.rs`: every chosen place gets its own stream
(TikTok beside another place is a destination, never the main one), and TikTok alone makes the main
stream tall (`every_place_gets_its_own_stream_and_tiktok_a_tall_one`,
`tiktok_alone_makes_the_main_stream_tall`). What the benchmark recommends is tested in
`crates/ferrous-bench`: `recommendation_respects_measured_capacity` — an encoder that cannot keep
1440p60 is not chosen for it.

## 6. History: the default migrations (v1-v3)

Before the marker existed, every profile carried `gpu_preview: false`, `preview_max_fps: 0` and
`gpu_priority: true` (the old defaults, written on every save), so existing installs kept the
read-back path, an uncapped preview and the GPU priority grab. `Settings::schema_version` (absent =
0) makes each step run **once**:

- **v1** moves the two preview defaults, logs one line
  (`settings: migrated v0 -> v1: gpu_preview=true preview_max_fps=30`) and reports it through
  `Settings::migration_note()` so it can be undone in Settings.
- **v2** derives the single `output` mode from the legacy vertical switches (the old profile's
  *behaviour* is the rule). It is always reported, so the user sees what the profile now records.
- **v3** moves `gpu_priority: true` to `false`: the old build wrote `true` on every save, exactly as
  with `gpu_preview`, so a present `true` is the old default. It is reported; a profile already at
  the current version keeps an explicit `true`, and the user can turn it back on in Settings (it
  applies immediately, as the hover says).

A profile at the current version is never rewritten. The migration lives entirely inside
`ferrous-core`: `Settings::load_or_default` reads the profile and runs `migration::load` (the private
module in `settings.rs`), which applies every step and writes the migrated document back atomically,
keeping the previous save as `.json.bak`; a damaged profile falls back to that save and the damaged
file is kept as `.json.bad`.

There is no machine-independent default left after v3: `recommended`/`restore_recommended` and the
first-run setup are for the hardware-gated pair, which a load-time migration cannot decide.

Auditing a machine's profiles:

```powershell
pwsh -File tools/settings-migrate.ps1            # dry run; writes nothing, not even a .bak
pwsh -File tools/settings-migrate.ps1 -Apply     # migrate the profiles (each keeps a .json.bak)
```

The script refuses while `ferrous.exe` is running, and it does **not** re-implement the migration:
it shells out to `cargo run -q -p ferrous-core --example settings_migrate`, which calls the same
`Settings::migrate` + `paths::write_atomic` the app uses on load. `*.json.bak*` copies are audited
and reported but never written. `RESULT=FAIL` means a profile would be rewritten and the row does
not say why (or a write failed).
