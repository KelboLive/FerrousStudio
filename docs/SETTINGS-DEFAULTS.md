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

## 1. The first run (planned; setup today is `app/src/setup.rs`)

Three steps, shown only for a **new** profile (`ferrous_core::settings::profile_exists` is false and
`ui.onboarding_done` is false) and never again after Finish or Skip. An existing profile is never
shown it.

**Step 1 — hardware.** What was detected (adapter, encoder) and the one question:

> **Do you have an NVIDIA GPU?** — Yes / No / Not sure
>
> Hardware encoding runs on the GPU instead of the CPU. Same quality at the same bitrate, a
> fraction of the CPU, and the frame never leaves the GPU — no copy per frame, no read-back.

Why ask when we probe: detection can be wrong (a laptop that switches GPUs, an old driver, a virtual
machine). The answer can only *remove* the hardware encoder, never invent one:

| Answer | Detected NVENC | Encoder | Note shown |
|---|---|---|---|
| Yes | yes | `h264_nvenc` p5 | — |
| Yes | no | `libx264` `veryfast` | "We could not find NVIDIA's encoder on this PC… We will use x264: it works everywhere, it just does more work on the CPU." |
| No | any | `libx264` `veryfast` | "No problem: x264 works on every PC. It uses more CPU…" |
| Not sure | yes | `h264_nvenc` p5 | — |
| Not sure | no | `libx264` `veryfast` | — |

**Step 2 — quality.** Canvas, frame rate and bitrate, with a note per choice:

| Offer | Bitrate | Note |
|---|---|---|
| 1920x1080 at 60 fps | 6000 kbps | "what Twitch and most platforms expect" |
| 2560x1440 at 60 fps | 12000 kbps | "sharper; needs a platform that allows it (YouTube)" |

4K is **not** offered: there is no probe that says whether a machine can keep it up (encoder
ceiling, texture limits, capture cost), so offering it would be a guess. It stays available in
Settings → Video.

**Step 3 — summary.** "Here is what we set": encoder, zero-copy encoding, GPU preview, preview cap,
canvas and bitrate, each read back from the very `Settings` that will be written (so the sheet
cannot promise a value the profile does not hold), plus "Change any of this later in Settings."

Finish writes the profile with `ui.onboarding_done = true`; Skip writes the recommended profile for
the detected hardware (same flag). The engine's `apply_settings` is the app's existing path — the
sheet only produces a `Settings`.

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
| `gpu_preview` | `true` | `true` | **The bug this audit fixed:** serde said `true`, the literal said `false`, so every *new* profile was created on the read-back path (19.29 % idle vs 5.49 % shared device; `GPU-BUDGET.md` S1, `POLISH-LEDGER.md` §1). |
| `gpu_link_frames` | `false` | `false` | Deliberate: the GPU-decode path is proven only on this box and its fallback is per-process, not per-receiver yet (`AUDIT-LINK-FULL.md` L10). Flips when that lands. |

### `EncoderSettings` (stream and record)

| Field | serde | impl (stream / record) | Correct path, and why |
|---|---|---|---|
| `encoder` | `libx264` | `libx264` / `libx264` | **Hardware-gated, see §3.** The literal is the portable path; `Settings::recommended` picks `h264_nvenc` when NVIDIA's encoder is there. |
| `preset` | `veryfast` | `veryfast` / `veryfast` | Gated with the encoder (`p5` for NVENC). |
| `rate_control` | `Cbr` | `Cbr` / `Quality` | Streaming services expect CBR; a recording wants constant quality (`GUIDE.md` encoders section). |
| `bitrate_kbps` | 6000 | 6000 / 40000 | 6000 is the platform default the guide quotes; 40 Mbps is the cap for a CRF recording. |
| `quality` | 23 | 23 / 20 | CRF 23 for a stream is the x264 default; CRF 20 for a recording is the "visually lossless enough" point (`BENCHMARKS.md`). |
| `keyframe_interval_secs` | 2 | 2 / 2 | Two-second GOPs are what streaming services require and what seeking/replay expect (`VALIDATION.md`, `AUDIT-ENCODE.md`). |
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
| `codec` | JPEG quality 92 | same | "JPEG is the low-latency default, with a quality preset and optional full colour detail" (`GUIDE.md`). q92's cost is now measured, on loopback: **+28.7 % bytes and +31 % CPU over q85** (worse contended hand-off p95; no adaptive step on a fast link) — `docs/archive/wip/perf/LINK-QUALITY-MEASURED.md`. Whether q92 fits a real 1 GbE link is the pair's question (`docs/archive/wip/perf/LINK-PAIR-MATRIX.md`); the default was not changed. |
| `width` / `height` / `fps` | 0 / 0 / 0 | same | 0 = the canvas size and rate. |
| `audio` / `audio_track` | `true` / 0 | same | Send audio with the picture, track 1. |

### `UiSettings`

| Field | serde | impl | Correct path, and why |
|---|---|---|---|
| `preview_enabled` | `true` | `true` | The preview is the primary view (`GUIDE.md`). |
| `preview_max_fps` | 30 | 30 | The preview composes/publishes at 30 fps; the canvas and the output keep `video.fps` (60 by default). Measured: 30 fps preview cut focused 3D from 13.43 % to 9.58 % (`a98b95d`, `POLISH-LEDGER.md` §1). `0` still means uncapped. |
| `preview_slow_when_inactive` | `true` | `true` | Nobody watches a covered window at full rate; the GPU time is the game's. |
| `vertical_preview_detail`, `preview_detail` | 0 | 0 | 0 = as sharp as the dock shows it; the cheaper modes are opt-in. |
| `max_fps` | 60 | 60 | The window's redraw ceiling matches the canvas rate; the preview's own cap is 30. |
| `simple_mode` | `true` | `true` | A new user starts with scenes, sources, preview, mixer and the big buttons. |
| `layout` / `advanced_layout` | `null` | `null` | The default arrangement, not a saved tree. |
| `docks` / `saved_layouts` | empty | empty | Nothing hidden or rearranged yet. |
| `theme` / `animations` / `ui_scale` | graphite / true / 1.0 | same | The shipped look: Ferrous, short fades on, 100 % scale. `glass` and `motion` are no longer used. |
| `high_contrast` / `meter_patterns` | `false` | `false` | Accessibility options are opt-in. |
| `lock_layout` / `mixer_vertical` | `false` / `true` | same | Nothing locked; the mixer in OBS's vertical strip layout. |
| `perf_current_scene_only` | `false` | `false` | Show every source's cost until asked to filter. |
| `setup_done` / `tour_done` / `onboarding_done` | `false` | `false` | First-run markers: the benchmark, the tour and this sheet have not been done. |
| `preflight` | `true` | `true` | Check for the common mistakes when going live. |
| `check_updates` | `true` | `true` | One GitHub check at startup; notify-only. |
| `eric_animated` / `eric_quips` | `true` / `true` | same | The helper is animated and speaks unless turned off (`APP-ERIC.md`). |
| `eric_dismissed` | `false` | `false` | His tips are visible. |
| `layout_rev` | 0 | 0 | The **layout** migrator's counter (`app/src/layout.rs`), not a new-user value: the shell bumps it as it migrates the arrangement. |
| `custom_docks` / `hidden_stats` / `recent_sources` / `mixer_collapsed_groups` | empty | empty | Nothing configured yet. |

### `RemoteSettings`

| Field | serde | impl | Correct path, and why |
|---|---|---|---|
| `enabled` | `false` | `false` | A network listener is opt-in. |
| `port` | 4455 | 4455 | The obs-websocket port tools expect (`REMOTE-PROTOCOL.md`). |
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
(`SUPPORTED-CONFIGURATIONS.md`), so the tested portable encoder is the honest default.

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
* FFI: `ferrous_engine_hardware_json` → `ferrous.hardware/1`
  (`{schema, nvenc, vendor, adapter, encoder, encoder_preset}`).

## 4. Tying it together

```rust
Settings::default()                    // the machine-independent profile, the golden fixture
Settings::recommended(&facts)          // default + the hardware-gated pair for this machine
Settings::restore_recommended(&mut s, &facts) -> Vec<&'static str>
                                       // moves only fields still at the portable default
Settings::encoder_for(nvenc) -> (&'static str, &'static str)
settings.wants_onboarding(profile_existed)
ferrous_core::settings::profile_exists(path)
```

`restore_recommended` is the existing-user, opt-in counterpart of the first run: it never touches a
value the user chose (a different encoder or preset), and reports the paths it moved for a "Restored: …"
line. The Settings hook is one line against the draft:

```rust
// settings_ui.rs, Video tab: the button calls exactly this and nothing else.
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

### The app.rs hook (not written here: that file is another lane's)

```rust
// App fields
onboarding: Option<crate::onboarding::Onboarding>,

// In App::new, before the profile is loaded: a new profile has no file yet.
let profile_existed = ferrous_core::settings::profile_exists(&library.profile_path(&active.profile));
// … after the engine is running (it has the hardware facts):
if crate::onboarding::due(profile_existed, &settings) {
    onboarding = Some(crate::onboarding::Onboarding::new(engine.hardware_facts(), &settings));
}

// In App::update, next to the existing first-run setup block:
match self.onboarding.as_mut().map(|o| o.show(&ctx)) {
    Some(crate::onboarding::Outcome::Done { settings, .. }) => {
        self.onboarding = None;
        let settings = *settings;
        match self.engine.apply_settings(settings.clone()) {
            Ok(()) => {
                self.adopt_settings(settings);
                let _ = self.library.save_profile(&self.active.profile, &self.settings);
                self.toast("First-run settings applied", false);
            }
            Err(e) => self.toast(e.to_string(), true),
        }
    }
    _ => {}
}
```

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

The onboarding's own rules are pure and tested in `app/src/onboarding.rs`: the answer → encoder
mapping (including "Yes" on a machine where the driver was not found), a fresh profile getting the
recommended values, the sheet being due only for a new profile and only once, and the summary
strings matching the settings actually written.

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

A profile at the current version is never rewritten. The Qt shell's profile import carries the
marker through and runs the same `Settings::migrate` step (`crates/ferrous-migrate-ffi`), so a
round-trip no longer loses it.

There is no machine-independent default left after v3: `recommended`/`restore_recommended` and the
first-run sheet are for the hardware-gated pair, which a load-time migration cannot decide.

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

The Qt shell's profile import reads and writes the same marker: `ferrous-migrate-ffi` carries
`schema_version` through, runs the same `Settings::migrate` step for a v0 document (so the profile
it applies is the one the egui shell would run with), lists the moved values in the consent plan,
never carries the session-only `Settings::migration`, and refuses a document from a newer schema
instead of dropping its unknown fields.
