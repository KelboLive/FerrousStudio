# Platform presets that preview before they apply

`app/src/presets.rs` + the Presets row at the top of the **Stream** tab in `app/src/settings_ui.rs`.

A preset is a pure function. It clones the draft, sets **exactly** the leaves it declares, and
returns the result; the dialog stores that result as the draft. The pending-changes panel (the same
one described in `SETTINGS-DIFF.md`) then shows every row it would change, with its cost chip. The
engine and the profile are untouched until **Apply**, so a preset cannot quietly rewrite ten
settings: the operator sees the list and can revert one row, or all of them.

Choosing a preset in the combo previews it immediately. **Preview changes** applies it again after a
revert (it is idempotent). The preset's one-line reason is under the row; hover shows the source;
the warning sits under it before anything is applied.

No new tab, no new profile, no write.

## 1. The presets

| preset | platform | what it sets | source |
| --- | --- | --- | --- |
| **Twitch 1080p60** | Twitch | canvas + output 1920×1080, 60 fps; service `Twitch`, server `rtmp://live.twitch.tv/app`; CBR 6,000 kbps; 2 s keyframes | Twitch's streaming guidance (1080p60 / 6000 kbps / CBR / 2 s keyframes); `docs/GUIDE.md` §7 (stay under ~80 % of upload) |
| **Twitch 936p60** | Twitch | canvas 1920×1080, output 1664×936, 60 fps; Twitch service/server; CBR 4,500 kbps; 2 s keyframes | Twitch's non-partner cap (936p, 4500 kbps); `docs/GUIDE.md` §7 |
| **YouTube 1080p60** | YouTube | canvas + output 1920×1080, 60 fps; YouTube RTMPS service/server; CBR 9,000 kbps; 2 s keyframes | YouTube recommended upload encoding settings; `docs/GUIDE.md` §7 |
| **YouTube 1440p60** | YouTube | canvas + output 2560×1440, 60 fps; YouTube RTMPS service/server; CBR 18,000 kbps; 2 s keyframes. Needs a hardware encoder. | YouTube recommended upload settings; `docs/GUIDE.md` §6 (hardware vs software encoders) |
| **Record only, high quality** | Recording | `same_as_stream = false`; MKV; `Quality` (CQ/CRF) rate control; 40,000 kbps cap; quality 20; **canvas untouched** | `docs/GUIDE.md` §6: MKV survives a crash; quality profiles; hardware encoders |

Exact leaves, as declared in `Preset::fields` (the tests enforce this set):

* Twitch 1080p60, Twitch 936p60, YouTube 1080p60, YouTube 1440p60:
  `video.base_width`, `video.base_height`, `video.output_width`, `video.output_height`,
  `video.fps`, `stream.service`, `stream.server`, `stream.encoder.bitrate_kbps`,
  `stream.encoder.rate_control`, `stream.encoder.keyframe_interval_secs`.
* Record only: `record.same_as_stream`, `record.format`, `record.encoder.rate_control`,
  `record.encoder.bitrate_kbps`, `record.encoder.quality`.

GUIDE's *Light*, *Balanced* and *Small files* recording profiles are not duplicated here: they are
already the Recording tab's quality-profile row (`presets_ui`, fed by the encoder probe), and
duplicating them would create two competing sources for the same encoder settings. The "Record only,
high quality" preset is the one high-quality recording preset this list adds.

### Deliberately not touched

A preset never changes the audio device or volumes, the microphone, the recording folder or file
name, the audio tracks/codecs, replay buffer, hotkeys, Ferrous Link outputs, the UI/theme, the
vertical canvas, stream destinations, the remote-control settings, or the CPU/GPU scheduling
switches. It also leaves the **encoder name** alone: which NVENC/AMF/QSV/x264 build works is a fact
about the machine, not about Twitch or YouTube. The 1440p preset warns when that fact makes the
preset a bad idea; it does not switch the encoder for you.

The 936p preset keeps a 1080p canvas and scales the **output** to 1664×936, so scene layouts and
source positions do not move; the recording size follows the output unless it has its own size.

## 2. Hardware caveats (before Apply, not after)

`Preset::warning(settings, hardware)` runs on the preset row. `hardware` is
`Some(true|false)` once the encoder probe has finished (`ProbeState::Done`) and `None` while it is
still running or failed.

* **YouTube 1440p60** is flagged when:
  * the probe found **no hardware encoder** (`Some(false)`) - "will drop frames with software
    encoding";
  * the current **stream encoder is software** (`libx264`/`libx265`/`libaom…`) even if the PC has
    hardware - the preset does not switch it;
  * the probe has not finished (`None`) - says the check hasn't finished and points at Advanced →
    Re-scan. That is the known gap rather than a silent pass.
  With a hardware encoder selected and a passing probe, there is no warning.
* **Known gap - display capture size.** The Settings dialog does not know the resolution of the
  display/window captures in the scene. A 1440p preset on a 1080p display is therefore not flagged
  here; the source reports its own size in the Sources dock/Properties, and the preview would show
  the upscale. This is stated rather than guessed.
* The other presets carry no hardware warning: 1080p60/936p60 at these bitrates are reachable with
  software encoding, though GUIDE §6 notes x264 competes with the game.

## 3. Exact pending rows for Twitch 1080p60

Reference baseline: a draft with YouTube RTMPS selected, stream bitrate 4,500 kbps, VBR, 10 s
keyframes, 1280×720 canvas/output at 30 fps. Applying **Twitch 1080p60** produces (asserted by
`twitch_1080p60_reference_rows`):

```
Stream · Stream bitrate · 4,500 kbps → 6,000 kbps
Stream · Stream keyframe interval · 10 s → 2 s
Stream · Stream rate control · VBR → CBR
Stream · Stream server · rtmps://a.rtmps.youtube.com:443/live2 → rtmp://live.twitch.tv/app
Stream · Stream service · YouTube (RTMPS) → Twitch
Video · Canvas resolution · 1280 × 720 (720p) → 1920 × 1080 (1080p)
Video · Frame rate · 30 fps → 60 fps
Video · Output resolution · 1280 × 720 (720p) → 1920 × 1080 (1080p)
```

The panel groups the first five under **Stream** and the last three under **Video**. Cost chips:
`Stream service` and `Stream server` are free; `Stream bitrate`, `Stream keyframe interval` and
`Stream rate control` carry `recreates the encoder on the next start`; `Canvas resolution` and
`Frame rate` carry `applies at the next frame` (the running loop takes them; a live stream keeps
running and nothing is refused), and `Output resolution` carries `recreates the encoder on the next
start`. The summary line reads `8 changes · Stream (5) · Video (3)`.

## 4. Tests

`cargo test -p ferrous presets`:

* `every_preset_sets_exactly_its_declared_fields` - full tree diff from a deliberately "wrong"
  baseline; the changed leaves must equal `Preset::fields` exactly;
* `a_preset_never_touches_the_operators_audio_folder_hotkeys_or_link` - the honesty rule, checked
  field by field;
* `applying_a_preset_twice_is_idempotent`;
* `twisting_one_field_then_applying_is_one_row` - reapply after changing the preset's bitrate to
  1000 produces exactly one pending row;
* `summaries_match_the_numbers` - 6,000 / 4,500 / 9,000 / 18,000 kbps and 40 Mbps match the applied
  fields and the summary text;
* `the_936p_preset_scales_down_from_a_1080p_canvas`;
* `hardware_demand_is_flagged_before_applying` - software current encoder, no hardware, pending
  probe, and the clean hardware case;
* `twitch_1080p60_reference_rows` - the exact strings in §3.

## 5. Files

`app/src/presets.rs` (model, presets, warnings, tests), `app/src/settings_ui.rs` (the Presets row,
preview into the draft), `app/src/main.rs` (`mod presets;`), this document. `app.rs`, `crates/**`,
`ui-qt/**` and `docks.rs` were not touched.
