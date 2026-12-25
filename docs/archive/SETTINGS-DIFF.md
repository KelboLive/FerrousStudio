# Settings: pending changes

`app/src/settings_diff.rs` + the card at the top of `app/src/settings_ui.rs`.

The Settings dialog edits a **draft** and applies it on **Apply / OK** (one
`Engine::apply_settings`, then one `save_profile`). Before this, the dialog told you *that* the
document was dirty (the Apply button) but never *what* would change. The card now shows every
pending change in words, offers a per-row revert and a Revert all, and marks the rows that
interrupt something.

**Nothing new is written to disk.** The card reads the draft; the only writes remain the profile
save on a successful Apply, exactly as before. The card's contract line is therefore literal:
_"Applies when you press Apply — nothing is written or restarted until then."_ (If the dialog were
ever made live-applying, the same model would read "since you opened this"; the snapshot does not
depend on when the value was written.)

The same label table and value formatter power the cross-tab search box at the top of the dialog;
see [`docs/archive/SETTINGS-SEARCH.md`](SETTINGS-SEARCH.md).

## 1. Behaviour

* While the draft differs from the document the dialog opened on, a card sits under the tab strip:

  ```
  ● 3 changes · Stream (2) · Video (1)          [Revert all]  [Show list]
  Applies when you press Apply — nothing is written or restarted until then.
  ```

  The header also says `· N with side effects` when any row carries a cost.
* **Show list** expands grouped rows (section, then row). Each row is:

  ```
  Stream bitrate   [4,500 | kbps]  →  [6,000 | kbps]
  Stream rate control   [CBR]  →  [VBR]
  Canvas resolution   [1920 × 1080 (1080p)]  →  [2560 × 1440 (1440p)]
  ```

  Section headers are muted upper case; each row's label is muted title case (matching the model's
  label, so the reference strings in §8 are what the panel shows). Old value a bordered muted pill;
  a thin arrow; new value a filled accent pill (accent at ~14 %); the unit drawn a weight smaller
  inside the pill. A cost row adds a chip whose hover text is what will actually happen: the warn
  chip for a change that stops or restarts something (`re-initialises the compositor`, `recreates the
  encoder on the next start`, …), the muted chip for one applied in place (`applies at the next
  frame`, `applies to the live sender`).
* At most **6 rows** are shown at first; beyond that a `Show all N changes` button opens the rest in
  a scroll area capped at 200 px (about 40 % of the dialog's default height), so the card never
  grows past that.
* **Hovering a row** shows a `↺` on its right edge; it restores that row's value(s) from the
  snapshot. **Revert all** restores the whole document byte for byte.
* **Clicking a row** switches to its tab. When the label is one the search index knows, it also
  primes the search box so the exact field is the first result. The destination tab (or, for a
  search result, the result row) wears the focus ring for **1.5 s**.
* Note on the field jump: the egui dialog has no per-field anchors, so "jump to the field" is
  implemented with the dialog's existing search index (the same path Eric's `open_at_setting` uses).
  A field the index does not name lands on its tab, with no ring — documented rather than faked.
* Lists whose members changed read `0 entries → 2 entries`; the hover says
  `added F9 (Start/Stop Recording), F10 (Start/Stop Streaming)`. A value that goes back to the
  schema default carries a faint `back to default` after the new pill.
* Secrets (`stream.key`, `remote.password`, `destinations.N.key`, `links.N.pin`) render as
  `not set` / `set (hidden)`; the card never prints the secret.

## 2. The diff model

`Baseline::capture(&Settings)` serialises the document once (`serde_json::to_value`).
`diff(&Baseline, &Settings)` serialises the draft and walks the two trees:

* **Future fields appear without code.** The walk is generic over `serde_json::Value`; a field added
  to `Settings` shows up through the label fallback. Keys are walked in sorted order, so output is
  deterministic.
* **Floats use an epsilon.** Two numbers within `EPSILON = 1e-6` are equal; an f32 round-trip or a
  slider landing on the same value is not a change.
* **Resolution pairs are one row.** `video.base_width` + `base_height` (and a destination's
  `output_width`/`output_height`, and a Link's `width`/`height`) collapse into one change whose
  `paths` are both leaves, so the revert puts both back. `record.output_size` and `video.vertical`
  are `(u32, u32)` tuples and are already one JSON value.
* **Ordered lists compare element by element.** `hotkeys`, `links`, `destinations`,
  `recording_presets`, `soundboard.pads`, `audio.extra_inputs`, `ui.custom_docks`,
  `ui.recent_sources` are ordered `Vec`s: a reorder is a real change. If a list's length changed, the
  row is reported at the list path (one revertible row plus the added/removed names), not as a
  cascade of shifted indices.
* **Three lists are sets.** The real types are `Vec<String>`, but their meaning is a set, so a pure
  reorder is not a change (compared as multisets):
  `soundboard.duck_channels`, `ui.mixer_collapsed_groups`, `ui.hidden_stats`. Everything else in
  `Settings` is a `Vec` with meaningful order or a `BTreeMap` (compared per key, so reorder cannot
  arise). There is no `HashSet`/`BTreeSet` in `Settings` today.
* **Array indices** are 0-based in `key_path` and 1-based in labels (`hotkeys.0.keys` →
  `Hotkeys · #1 · Keys`). Dots inside a map key are escaped (`ui.saved_layouts.My\.Layout`) so a
  layout name cannot break `revert_one`.
* `summary()` gives the header (`3 changes · Stream (2) · Video (1)`, tab order);
  `expensive()` is the subset whose cost interrupts something (`Cost::interrupts`, so the in-place
  fps/canvas and Link quality/audio rows are not counted); `grouped()` gives the section groups for
  the card.

## 3. Value formatter

`format_value(key_path, &json)` → one human string; `Change`'s `before`/`after` also carry the unit
separately (for the smaller pill type), a hover detail (full path / list note) and keycaps.

### 3.1 Key → example output

| key path | input | output |
| --- | --- | --- |
| `stream.encoder.bitrate_kbps` | `4500` | `4,500 kbps` |
| `stream.encoder.bitrate_kbps` | `0` / `1` / `1000` / `10000` | `0 kbps` / `1 kbps` / `1,000 kbps` / `10,000 kbps` |
| `video.fps` | `60` | `60 fps` |
| `ui.max_fps` | `0` / `144` | `Unlimited` / `144 fps` |
| `video.base_width`+`base_height` (pair row) | `1920,1080` | `1920 × 1080 (1080p)` |
| same | `2560,1440` | `2560 × 1440 (1440p)` |
| same | `1080,1920` | `1080 × 1920 (vertical 1080p)` |
| same | `1000,1000` | `1000 × 1000` |
| `video.vertical` (array) | `[1080,1920]` | `1080 × 1920 (vertical 1080p)` |
| `record.output_size` (array) | `null` | `Same as output` |
| `record.encoder.keyframe_interval_secs` | `2` | `2 s` |
| `audio.mic_delay_ms` | `160` | `160 ms` |
| `soundboard.duck_db` | `-6.0` | `-6.0 dB` |
| `audio.mic_volume` | `0.3` | `30 %` |
| `links.0.codec.quality` | `92` | `92 %` |
| `ui.ui_scale` | `1.5` | `1.5×` |
| `record.audio_tracks` | `3` | `Tracks 1, 2` |
| `stream.audio_track` | `0` | `Track 1` |
| `links.0.port` | `0` / `47778` | `Automatic` / `47778` |
| `links.0.fps` | `0` | `Canvas rate` |
| `stream.encoder.rate_control` | `"Cbr"` / `"Vbr"` | `CBR` / `VBR` |
| `stream.encoder.effort` | `"balanced"` | `Balanced (less GPU)` |
| `stream.encoder.encoder` | `"h264_nvenc"` | `NVIDIA NVENC H.264 (h264_nvenc)` |
| same | `"libx264"` | `Software (CPU) H.264 (libx264)` |
| `record.format` | `"Mkv"` | `Matroska (.mkv), crash-safe` |
| `record.format` | `"FragmentedMp4"` | `Fragmented MP4 (.mp4), crash-safe` |
| `record.audio_codec` | `"Flac"` | `FLAC (lossless)` |
| `video.renderer` | `"Auto"` | `GPU (fall back to CPU)` |
| `destinations.0.canvas` | `"Vertical"` | `Vertical canvas` |
| `cpu_mode` | `"auto"` | `Auto (while a game is focused)` |
| `ui.theme` | `"glass"` | `Studio Glass` |
| `ui.glass` | `1` | `Frosted` |
| `ui.motion` | `0` | `Off` |
| `audio.desktop_monitor` | `2` | `Monitor and output` |
| `links.0.codec.codec` | `"jpeg"` | `JPEG (lowest latency)` |
| `links.0.target.kind` | `"program"` | `Program output` |
| `hotkeys.0.action` | `"toggle_recording"` | `Start/Stop Recording` |
| `soundboard.pads.0.mode` | `"OneShot"` | `One shot` |
| `soundboard.pads.0.retrigger` | `"StopIfPlaying"` | `Stop if playing` |
| `remote.enabled` | `true` | `On` |
| `record.folder` | `D:\Videos\Ferrous Studio` | `Videos › Ferrous Studio` (full path on hover) |
| `ffmpeg_path` | `""` | `auto (next to the app, then PATH)` |
| `hotkeys.0.keys` | `"Ctrl+F9"` | `Ctrl + F9` (two keycaps) |
| `hotkeys` (list) | `[] → [F9, F10]` | `0 entries → 2 entries` + `added …` on hover |
| `soundboard.duck_channels` | reorder | *no row* (set) |
| `mystery.deep_field` (unknown) | `2` | `deep_field: 2` (no guessed unit) |

### 3.2 Rules

* Every numeric key that implies a unit gets one: `_kbps` (thousands separators), `_fps`, `_ms`,
  `_secs`/`_seconds`, `_db` (one decimal), `_percent`/`_pct`, `*_volume` (as %), `ui_scale` (×),
  `*_tracks` (track numbers), `audio_track` (`Track n`). No row shows a bare integer where the key
  implies a unit, and no row shows both the raw and the formatted number.
* Enums render through the same labels `settings_ui`'s dropdowns use: `RateControl::label`,
  `EncoderSettings` names via `ferrous_encode::catalog::EncoderInfo::display_name` (the selected
  text of the encoder combo), `AudioCodec`, `RecordingFormat`, `RendererMode`, `Canvas`, `CpuMode`,
  `PlayMode`/`Retrigger` (pads), `LinkCodec`/`LinkSourceTarget`, `HotkeyAction`, and the theme
  palette's `name`. A serde tag such as `Vbr`, `FragmentedMp4` or `StopIfPlaying` never reaches the
  card (`every_enum_uses_the_label_the_dialog_shows` locks this in).
* Booleans: `On` / `Off`.
* Paths: last two components (`Videos › Ferrous Studio`); the full path is the hover detail, never a
  truncated absolute path in the row.
* Hotkeys: `Ctrl + F9`, also exposed as `keys` so the card draws keycaps.
* A value equal to the schema default, whose old value was not, gets `back to default`.
* Unknown keys: a number becomes `key: value` (unit omitted, not guessed); an unknown string stays
  the string.

## 4. The cost table

Derived from `Engine::apply_settings` (`crates/ferrous-engine/src/lib.rs`), not from a generic
settings schema.

| trigger | `Cost` | what actually runs |
| --- | --- | --- |
| `video.renderer` | `Compositor` — “re-initialises the compositor” | `video_change_path` returns `Rebuild` for a renderer change: `apply_settings` stops the render thread, re-spawns it and `restart_refusal` bails while an output is live. The row says “stop them first”. |
| `video.gpu_preview` | `Restart` — “takes effect after a restart” | Also `Rebuild` (the compositor's device owner changes), so Apply is refused while an output is live; and the window's shared device is only chosen at launch, so only a new launch fully applies it. |
| `video.fps`, `video.base_width`/`base_height`, `video.vertical`, `video.gpu_link_frames`, `video.gpu_priority` | `VideoInPlace` — “applies at the next frame” | R7f: `video_apply` → `InPlace`; `publish_video` hands the snapshot to the running loop and `video_actions` applies it at the next frame boundary. The render thread is not stopped and Apply is **not** refused; a stream or recording keeps running. A live shared ring or in-process encoder can **defer** the change until it releases the old surfaces; turning `gpu_priority` **off** waits for the next launch (Windows has no call that lowers the class). |
| `video.output_width`/`video.output_height`, `video.zero_copy_encoding` | `Encoder` — “recreates the encoder on the next start” | Not loop state (`VideoActions` omits them): a running output keeps the size/encoder it opened with, and the next start reads the new values. |
| `audio.desktop_device`, `mic_device`, `desktop_enabled`, `mic_enabled`, `extra_inputs.*` `id/device/loopback/enabled` | `AudioDevices` — “reopens the audio devices” | `audio_devices_changed` → new `AudioEngine::start` (+ `SoundboardEngine::start`) and the same render rebuild; Apply is refused while an output is live. Volumes, mutes, filters, tracks, monitor modes and delays are `apply_device_audio`: live, no cost. |
| `audio.monitor_device` | none (live) | Deliberately absent from `audio_devices_changed`: the monitoring device is switched on the audio thread (`Mixer::set_device`, §14.15), so it needs neither a restart nor a refusal while an output is live. |
| `stream.encoder.*`, `record.encoder.*`, `destinations.*.encoder.*`, `record.same_as_stream`, `ffmpeg_path` | `Encoder` — “recreates the encoder on the next start” | encoder settings are copied into `OutputConfig` in `Control::start_streaming` / `start_recording_cancellable`; a running output keeps its encoder, so nothing is interrupted now. |
| `links.*.codec.quality` (JPEG), `links.*.audio` | `LinkHot` — “applies to the live sender” | `LinkSender::apply` → `diff_config`: quality and the audio on/off flag are hot (`ApplyField::Quality`/`Audio`), so the sender keeps running and **no receiver reconnects** (AUDIT-LINK-FULL L14). Adding/removing the field instead (e.g. switching codec kind) is treated as a session fact. |
| every other `links.*` (`enabled`, codec kind/chroma, size, fps, port, PIN, name, encoder source, target, audio track) | `Links` — “restarts Ferrous Link outputs” | `sync_links` stops and starts the sender, so **its receivers reconnect**. `link_rebuild_reason` covers target, track and the resolved fps; `diff_config` covers codec, size, fps, port, PIN, name and encoder source. A live stream or recording is not touched. |
| `remote.*` | `Remote` — “restarts remote control” | `app.rs::tick_remote` compares the running config with `settings.remote` and restarts the obs-websocket server (clients reconnect). |
| `ui.*`, `hotkeys`, `soundboard` ducking, `replay.*`, `recording_presets`, `cpu_mode`, stream service/server/key | none | applied live (theme/zoom/widgets), re-registered (hotkeys), or used at the next start without interrupting anything. `cpu_mode` calls `ferrous_core::cpu::configure` for threads started from then on. |

`VideoInPlace` and `LinkHot` are the only two costs that do **not** interrupt: they are drawn in the
muted chip, and `settings_diff::expensive` (the header's “N with side effects” count) skips them.
Every other cost keeps the warn chip.

There is **no capture setting** in `ferrous-core::Settings` (no capture method, cursor or monitor
option): capture belongs to the render loop's sources, which is why a capture restart is part of
`Compositor` rather than a cost of its own. Likewise there is no output-path cost: the recording
folder and name format are read when a recording starts.

## 5. Baseline lifetime — where it lives

`SettingsWindow.baseline: Option<settings_diff::Baseline>` (the JSON snapshot **and** the typed
`Settings`, so Revert all is an exact restore including `#[serde(skip)]` runtime fields).

* `open_with` / `open_at` / `open_at_setting` capture a fresh baseline from the settings the app
  passes in. Tab switches inside the dialog touch only `self.tab`; the baseline and the expanded
  state are untouched.
* Closing the dialog (X, Esc, Cancel, OK) drops the baseline and collapses the list, so reopening
  after a real change starts from that change and shows nothing.
* `rebase_baseline()` re-captures from the current draft. It is the one hook worth adding to
  `app.rs` (see §6).

`show_diff`, `show_all_rows` and the 1.5 s `jump_highlight` are also `SettingsWindow` fields and
reset on open/close; none is persisted.

## 6. `app.rs` hook

**Zero lines are needed for correctness.** Opening/reopening always rebases, and a refused Apply
keeps the baseline (which is exactly when the list is most useful).

One optional line makes a *successful* Apply clear the bar immediately instead of at the next
reopen. In the `SettingsAction::Apply` arm, after the engine accepted the settings:

```rust
match self.engine.apply_settings(new.clone()) {
    Ok(()) => {
        self.adopt_settings(new);
        self.settings_win.rebase_baseline();   // <- the only hook; app.rs lane applies it
        if let Err(e) = self.library.save_profile(&self.active.profile, &self.settings) { … }
        …
    }
    Err(e) => self.toast(e.to_string(), true), // baseline deliberately kept
}
```

Until that line lands, a successful Apply leaves the card showing the just-applied values until the
dialog is reopened; a refused Apply behaves correctly either way. `rebase_baseline` is marked
`#[allow(dead_code)]` with a pointer to this section.

`app/src/main.rs` changes by one line: `mod settings_diff;`.

## 7. Presentation

The card is `theme::card()` under the tab strip. Values are drawn by `value_pill`: old =
`theme::surface()` fill, `theme::line_soft()` stroke, `theme::muted()` text; new =
`theme::accent().linear_multiply(0.14)` fill, accent stroke and text. The unit uses
`theme::font_ui(9.0)` at 75 % ink inside `theme::font_mono(10.5)` numbers. The cost chip uses the
warn colour at 10 % fill / 40 % stroke; its hover text is `Cost::detail`. Hover on the row fills it
with `theme::surface()` and reveals the `↺`. Section headers are `theme::faint()` at 8.5 pt. The
rows sit in a `ScrollArea` only when "Show all" is used, capped at 200 px.

## 8. Tests (`cargo test -p ferrous settings_diff`)

33 tests, all pure: the diff/panel set below, plus the search-index tests listed in
[`SETTINGS-SEARCH.md`](SETTINGS-SEARCH.md) §7.

* one change in each section, and the summary string;
* nested object change (`stream.encoder.preset` → path, label, values, cost);
* two edits to the same field collapse to one row with the final value;
* epsilon float (no row at +4e-7, one row at +0.02);
* a change and its revert cancel out (empty summary);
* revert-one leaves the other rows; Revert all restores byte-identical JSON;
* unknown path label + `key: value` fallback; dotted path round-trip;
* cost classification for the real key list (23 cases);
* ordered lists vs the three real sets;
* secret masking, list add/revert, resolution pair revert;
* the formatter: unit boundaries (0, 1, 1000, 10000, a float that rounds, -6.0 dB), standard /
  non-standard / portrait resolutions, every enum label, booleans, path, hotkey chord, list
  add/remove note, `back to default`;
* **render proof**, `the_reference_panel_strings`, whose exact row strings are the ones below.

### The reference panel strings (screenshot target)

Bitrate 4,500 → 6,000 kbps, canvas 1920×1080 → 2560×1440, rate control CBR → VBR:

```
Stream bitrate · 4,500 kbps → 6,000 kbps
Stream rate control · CBR → VBR
Canvas resolution · 1920 × 1080 (1080p) → 2560 × 1440 (1440p)
```

Summary line: `3 changes · Stream (2) · Video (1)`. In the card the labels and values carry exactly
these words; each value is the pill described in §7. Rate control and bitrate carry the `Encoder`
cost chip on Apply (“recreates the encoder on the next start”), which the card shows to the right of
the row.

## 9. Verification

```
cargo test -p ferrous settings_diff        # 33 passed
cargo check -p ferrous                     # my files: no warnings
cargo clippy -p ferrous --no-deps --all-targets -- -D warnings
rustfmt --edition 2021 --check app/src/settings_diff.rs app/src/settings_ui.rs
```

At the last stable tree: `cargo test -p ferrous` **274 passed**, `cargo test -p ferrous settings_diff`
**33 passed**, `cargo check -p ferrous` clean for this lane, and rustfmt clean on both files.

The package-wide clippy gate is currently blocked by code outside this lane while the tree is being
edited concurrently: `app/src/onboarding.rs` and `app/src/docks.rs` have in-flight unused items /
doc-comment lints, and during earlier runs `crates/ferrous-engine`, `ferrous-render` and
`ferrous-output` were each mid-edit. Neither `crates/**` nor `app.rs` was touched here; the one
`app.rs` hook (rebasing the baseline after a successful Apply) is reported in §6, not applied.
