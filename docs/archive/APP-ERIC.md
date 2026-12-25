# Eric — the pre-stream helper

Eric is the classic egui shell's pre-stream character. Before a stream starts he looks at the
settings that actually break a stream, says one short line about each in his own voice, then
states the plain consequence and offers a `Fix it →` that opens the exact Settings tab and
setting. He is drawn procedurally (no image assets), blinks, sways and twitches, and costs
nothing while the panel is closed.

Implementation:

- `app/src/helper.rs` — the rules, `Advice`/`Fix`/`Severity`, Eric's `EngineStatus` snapshot,
  the panel (`eric_panel`) and the once-a-session idle nudge.
- `app/src/eric.rs` — the character: shapes, pose state machine, LCG schedule, quips.
- `crates/ferrous-core/src/settings.rs` — three persisted switches in `UiSettings`.
- `app/src/settings_ui.rs` — the three checkboxes under **General → Helpers** and
  `SettingsWindow::open_at_setting` (tab plus the exact setting's name in the search box).

`app/src/app.rs` is owned by another lane; the hook lines for it are in
[§6](#6-hooks-for-appsrcapprs). Nothing below requires a change to the engine.

---

## 1. The rules

Every rule runs from `Settings` plus the cheap [`helper::EngineStatus`] snapshot: scene items,
the startup probe's cached verdict, and three booleans. No device probe, file read, network
call or GPU query happens inside Eric.

Severities:

| Severity | Meaning |
|---|---|
| **Blocker** | The stream cannot start, or nobody can watch it. Always shown, even after "Don't show this again". |
| **Warning** | The stream starts, but the result is worse than it needs to be. |
| **Tip** | A habit worth changing; never a reason to wait. |

Rules in emission order (the panel sorts by severity, stably, so this is the order within a
severity):

| id | Severity | Fires when | Real consequence | Fix target |
|---|---|---|---|---|
| `destination` | Blocker | No viable main destination **and** no enabled destination that asks each time. Main is viable with a server and a key (RTMP) or a server alone (SRT/WHIP); a destination is viable with `ask_each_time` or its own server/key. | There is nowhere to send the stream. | Stream → `Stream key` / `Stream service and server` / `Multistream destinations` |
| `key-space` | Blocker | A non-empty stream key contains a space, tab or line break. | Services reject the whole key; the connection fails at auth. | Stream → `Stream key` |
| `scene-empty` | Blocker | The program scene has no sources, or only audio sources. | A blank picture is sent. | **Add Source** (no Settings tab can fix it) |
| `scene-hidden` | Blocker | Every picture source is hidden. | Nobody sees anything. | **Select the source** |
| `scene-unavailable` | Blocker | Every visible picture source has an engine error, or its display index is past the monitor count (the "paused/stopped capture" case; the engine reports a stopped capture as an error, there is no separate paused flag). | The stream is a black or stale frame. | **Select the source** |
| `ffmpeg` | Blocker | `ffmpeg_found == false` and any used encoder is not `mf_*`. | FFmpeg cannot start an encoder process. | Advanced → `FFmpeg path` |
| `encoder` | Blocker | The probe finished and a used encoder is not in `working_encoders`. Hardware names (`*nvenc`, `*_amf`, `*_qsv`, `*d3d12va`, `*_vulkan`, `mf_*`) are named as a fallback to CPU x264; software names as "not in this build". | The chosen encoder is unusable; the fallback is CPU x264, which usually costs frames at 1080p60. | Stream → `Streaming encoder and bitrate` |
| `twitch-codec` | Blocker | A Twitch URL (main or destination) is paired with HEVC/AV1. | Twitch refuses the connection; FFmpeg reports a bare I/O error. | Stream → `Streaming encoder and bitrate` |
| `bitrate-low` | Warning | `bitrate < 0.75 × 4000 kbps × pixels/1080p × (fps > 30 ? 1.5 : 1)`, i.e. 4500 kbps at 1080p60, 3000 at 1080p30. Reports the worst output. | Blocking in motion; the encoder spends bits on smears. | Stream → `Streaming encoder and bitrate` |
| `bitrate-high` | Warning | A Twitch URL streams above 8500 kbps. | Twitch throttles or drops the connection (the same ceiling the existing preflight uses). | Stream → `Streaming encoder and bitrate` |
| `4k-software` | Warning | 4K or larger output, above 30 fps, software encoder. | Most CPUs cannot encode 4K60 live; frames arrive late. | Stream → `Streaming encoder and bitrate` |
| `audio-muted` | Warning | Every source routed to a stream track is muted or at zero volume. | The stream is silent. | Audio → `Desktop and microphone devices` when a main channel is the cause, else Audio |
| `audio-unrouted` | Warning | No source at all is routed to a stream track used by the main stream or an enabled destination. | The stream is silent. | Stream (audio-track picker; no index entry, `field = None`) |
| `canvas-scale` | Warning | The main canvas size differs from the encoder output size, or an enabled destination's output size differs from its canvas (main or vertical). | One scaling step per frame: a little GPU cost and softer fine detail. | Video → `Canvas and output resolution` |
| `fps-high` | Warning | Canvas frame rate is above 60. | Live services ingest at most 60; the rest is refused or paid for in bitrate. | Video → `Frame rate` |
| `keyframe` | Warning | The stream encoder's keyframe interval is not 2 s (0 is effective 1 s). | New viewers wait longer for a clean picture, or extra keyframes waste bitrate. | Stream → `Streaming encoder and bitrate` |
| `vertical-off` | Warning | An enabled destination uses the vertical canvas while `video.vertical` is off. | A 9:16 platform receives the main 16:9 picture. | Video → `Vertical canvas` |
| `record-same` | Tip | `record.same_as_stream` and the stream encoder is not CBR, or the copy is at least 6 GB/hour. | The recording is only stream quality and unexpectedly large (or variable). | Recording → `Recording encoder` |
| `replay-headroom` | Tip | The replay buffer is armed and the stream is at least 8000 kbps, or uses a software encoder. | A second encoder session competes for the GPU encoder or CPU and can cost stream frames. | Recording → `Replay buffer` |

"Dedupe" is by title, keeping the first (highest layer). The panel shows at most five rows and
says how many are left; the rest come back after a fix and **Check my setup**.

### "Don't show this again"

`settings.ui.eric_dismissed = true` makes `pre_stream_advice` drop Warnings and Tips. Blockers
are never dropped. `check_my_setup` ignores the flag entirely (the on-demand entry always shows
everything), and the palette entry / panel button use it.

### Where the numbers come from

- 4 Mbit/s per 1080p30, ×1.5 above 30 fps: `crates/ferrous-encode/src/autoconfig.rs::ideal_kbps`.
- 75 % of that as the practical floor: `bitrate_floor` in `helper.rs`; the 4500 kbps 1080p60
  figure and "keep under ~80 % of upload" are from `docs/GUIDE.md` §7.
- 8500 kbps Twitch ceiling and HEVC/AV1 refusal: `app/src/preflight.rs` (existing behaviour,
  kept consistent) and `docs/GUIDE.md` §7.
- GB/hour: `preflight::per_hour_gb` (same formula as the recording tab's hint).
- Keyframes/service expectations: `docs/GUIDE.md` §7 and the streaming presets
  (`EncoderSettings::streaming_default` uses 2 s).
- Hardware-vs-software encoder names: `crates/ferrous-encode/src/catalog.rs`.
- Effective encoder availability: the cached startup probe (`ProbeState::Done`), never a fresh
  probe. While it is `Running`/`Failed`, `working_encoders = None` and Eric says nothing rather
  than guessing.
- Scene/display/audio state: `crates/ferrous-core/src/scene.rs` (`SceneItem::visible`,
  `audio_muted`, `audio_tracks`, `audio_volume`; `SourceConfig`), plus the engine's own
  `source_info` error text.

---

## 2. The settings dialog targets

`Fix::Settings` carries a `SettingsTab` (which maps to the private `Tab` keys that
`SettingsWindow::open_at` accepts) and the exact name from `settings_ui::index()` when one
exists. `field = None` means the control has no search-index entry (the stream's audio-track
picker) or the fix is not a single field. Tests check both: every tab key is one of the
dialog's keys, and every `Some(field)` is a real index name.

`SettingsWindow::open_at_setting(current, scenes, tab, field)` opens the tab and puts the field
name in the search box, so the first hit is one Enter away and the person can see exactly what
Eric meant. It is a small addition next to `open_at`; nothing else in Settings changed except
the Helpers checkboxes.

Mapping:

| Rule | Tab key | Index name |
|---|---|---|
| `destination` (no server) | `stream` | `Stream service and server` |
| `destination` (no key) | `stream` | `Stream key` |
| `destination` (a destination is empty) | `stream` | `Multistream destinations` |
| `key-space` | `stream` | `Stream key` |
| `ffmpeg` | `advanced` | `FFmpeg path` |
| `encoder`, `twitch-codec`, `bitrate-low`, `bitrate-high`, `4k-software`, `keyframe` | `stream` | `Streaming encoder and bitrate` |
| `audio-muted` | `audio` | `Desktop and microphone devices` (or none) |
| `audio-unrouted` | `stream` | none |
| `canvas-scale` | `video` | `Canvas and output resolution` |
| `fps-high` | `video` | `Frame rate` |
| `vertical-off` | `video` | `Vertical canvas` |
| `record-same` | `recording` | `Recording encoder` |
| `replay-headroom` | `recording` | `Replay buffer` |
| `scene-empty` | — | `Fix::AddSource` |
| `scene-hidden`, `scene-unavailable` | — | `Fix::Source { id }` |

`Fix` is an enum, not a struct with a mandatory tab: two blockers (an empty scene and a source
that moved) genuinely have no Settings page. Both carry a useful action instead of pretending
Video fixes them.

---

## 3. Eric himself

Eric is the **Box** from `docs/screenshots/eric-box-v2.png`: a rounded blue chassis with a dark
face plate, two big LED eyes, an antenna bulb and two two-segment arms.

### Geometry

Authored in a **150×150 design space**, body centre at `(0, 0)`, and scaled to a 48 px panel
glyph (`s = rect.height / 150`). Order is back to front, exactly as the render:

1. **Ground shadow** — ellipse at `(0, 66)`, radii `(46, 7)`, black at 35 %.
2. **Feet** — two 22×14 rounded rectangles at `x = ±24, y = 52`; the top 4 px is a lighter blue.
3. **Arms** — two segments each: shoulder joint circle (r 4), upper arm 12, elbow joint (r 3.4),
   forearm 10, hand circle (r 5) with a 1.1 pt specular dot. Arm angles come from the pose, and
   the right hand can point at a hovered advice row.
4. **Side caps** — two 12×26 rounded ear blocks at `x = ±63`, darker blue.
5. **Body** — 116×92, radius 22, a **vertical gradient** from `accent` mixed 16 % toward white at
   the top to `accent × 0.48` at the bottom (one mesh, per-vertex colour), plus a rim light at
   55 % white. Seam line at `y = +30`; three vents per side at `x = ±34..±46`, `y = 24, 30,
   36`; four rivets at `(±50, ±36/38)`; a 30×12 chest badge with a play triangle in `accent2`.
6. **Face plate** — 94×50, radius 14, `surface` fill, a bezel mixed from `border`/`accent`;
   the screen is 86×42, radius 10, near-black, with one low-alpha diagonal sheen polygon.
7. **Eyes** — two 22×24 rounded LED panels at `x = ±22, y = −9`, near-white, a dark pupil
   (r 4.2) and a small white specular dot. Pupils translate up to ±9 design units (≈3 px at
   48 px) with the cursor. A blink or sleep draws a plate-coloured eyelid rect over the top and
   lets the LED shrink from the bottom.
8. **Brows** — two bars (5-unit stroke): flat, angry (12° inward), one-up, or happy arcs.
9. **Mouth** — an LED bar: smile arc (`meter_good`), flat (`meter_warn`), open rounded rect with a
   darker inner and a warm tongue, grin (wider arc + a line), or a small dot.
10. **Cheek LEDs** — `(±40, 4)`, amber at 50 %, warning only.
11. **Antenna** — ball joint at `(0, −46)`, a 5-unit stem to `(0, −64)`, a bulb at `(0, −70)` with
    three concentric alpha rings (glow) and a white specular dot; the bulb bobs and breathes.

Palette: `theme::accent()` (`#6aa7ff` in Graphite/steel), `accent2()` (`#a78bfa`), `surface()`
(`#191e26`), `border()` (`#242b36`), `text()` (`#e9edf4`), and the meter tokens
`meter_good()` (`#37e0a0`), `meter_warn()` (`#ffc04d`), `meter_bad()` (`#ff4d6d`) for the mouth,
cheeks and bulb. No literal palette values are hardcoded, so Eric follows the selected theme.

### The display list and render path

```
helper::eric_panel
  └─ Eric::show(ui, rect, prefs, mood, pointing, voice)
       ├─ say(now, voice)              // mouth window, only when the top advice changes
       ├─ tick(now, prefs, pointer, rect, mood) -> Pose
       ├─ parts_for(&pose, shows_detail(rect), point) -> Vec<Part>
       └─ paint(ui, rect, &pose, &parts)   // one transform, egui primitives only
```

`parts_for` and `shows_detail` are pure; the tests read the `Vec<Part>` (back-to-front order,
mood → brow/mouth/arm/bulb/eyelid mapping, the 48 px detail cut), not pixels. `paint` applies
sway/tilt once (`Xf`) by transforming every point, so no individual rect is rotated and the
rounded rectangles stay rounded.

`shows_detail` is true at 96 px and above. At the panel's 48 px the vents, rivets, badge, cheeks
and screen sheen are dropped — the render's own rule: silhouette + eyes + antenna + mouth only.
That is **22 parts**; the full figure is **33 parts** (35 on warning with the two cheeks).

### The eight poses

| Mood | Tilt | Brows | Mouth | Arms | Bulb | Extra |
|---|---|---|---|---|---|---|
| Idle | 0° | flat | smile | hang | green | — |
| Blink | 0° | flat | smile | hang | green | eyelids closed 150 ms |
| Look | +1.5° | flat | smile | hang | green | pupils track the pointer |
| Warning | −6° | angry | flat amber | right raised/pointing | amber | amber cheeks |
| Talking | +3° | flat | open, pulsing | right forward | green | mouth LED pulses |
| Celebrate | −2° | happy arcs | grin | both up | green | all clear |
| Think | +7° | left flat, right up | small | right raised beside the face | dim | pointer over Eric |
| Sleepy | +2° | flat | small | hang low | dim | half lids, 25 s of no input |

The card supplies Warning (any blocker/warning), Celebrate (empty list) or Idle (tips only); the
character switches itself to Talking while a quip is delivered, Think while the pointer is over
the box, Look when the pupils have moved, and Sleepy after 25 s without input. The idle nudge
can pass Sleepy directly.

### Animation state machine

```
eric_animated == false ──► FROZEN: Pose::rest(), no clock, no wake
                         (per-mood face still drawn)
eric_animated == true
  │
  ├─ sway: sin(πt) × 1.5°, bob: −sin(πt) × 1 px (counter-phase, 0.5 Hz)
  ├─ blink due (2–5 s): 90 ms close + 60 ms open, then idle
  ├─ twitch due (6–14 s): 120 ms, 2° jolt + 3-unit antenna wobble
  ├─ bulb breathing: alpha 0.35–0.7 at 1 Hz
  ├─ pupils: 60 ms ease toward the pointer, capped at ±9 design units
  ├─ speaking: 2.4 s, mouth open/closed every 125 ms (~two frames per 250 ms)
  └─ reduce_motion: sway/twitch/bulb breathing off, blink stays, pupils still follow
```

The schedules are re-drawn at each event by the LCG, so intervals are irregular but never
re-rolled per frame. `Mood::Warning` and `Mood::Celebrate` are sticky (a warning does not become
Talking); the mouth still pulses while a quip is read.

### The LCG

`Eric` holds one `u64`. `next_u32` is a 64-bit LCG
(`× 6364136223846793005 + 1442695040888963407`, take bits 33..), seeded once by mixing
`SystemTime` or a test seed. No `rand`, no per-frame random, no shared state between instances.
The quip index uses FNV-1a over the rule id instead — stable across frames and runs.

### Cost

`Eric::show` is called only while the panel is drawn. It asks for the next repaint itself:
16 ms while moving, 33 ms with `reduce_motion` (blink only), none when frozen. Closing the panel
means no `show`, no request, no work. One frame is ~30 immediate-mode primitives: 33 parts when
detailed, 22 at 48 px, one small gradient mesh, no texture, no blur, no glyph, no allocation
beyond the `Vec<Part>` and one `Eric` clone in/out of egui's temp store. Per-frame work is the
six pose floats, the blink/twitch schedule and one pupil lerp.

### Accessibility

- The robot is an `allocate_exact_size(..., Sense::hover())` rect with no widget info: no
  accesskit node, no name, nothing for a screen reader to announce.
- The quip is an ordinary `ui.label`, so the same words are in the accessibility tree as text.
- "Fix it →", "Check my setup", "Don't show this again" are normal buttons with hover text.
- `reduce_motion` removes all involuntary motion except blinking; the two switches are named
  under **Settings → General → Helpers**.

### Quips and voice

19 rule ids, 2–3 lines each, every line ≤ 90 characters, never about the person. Examples:

- `bitrate-low`: "4500 kbps for 1080p60? That is thinner than my patience, chief."
- `destination`: "No key, no stream. Even I cannot improvise a destination."
- `encoder`: "They asked for NVENC. You are giving them x264 and a space heater."
- `scene-empty`: "A blank canvas is art. A blank stream is a help ticket."
- `keyframe`: "A keyframe every ten seconds? New viewers get the mosaic tour."

The plain `Advice::detail` always follows the quip. `ui.eric_quips = false` removes the quip
labels (and closes his mouth); the detail stays. `ui.eric_animated = false` freezes him.

### The three persisted switches

Added to `UiSettings` (all serde-defaulted, so older profiles load):

```rust
pub eric_dismissed: bool, // "Don't show this again" — warnings and tips hidden, blockers never
pub eric_animated: bool,  // default true: sway/blink/twitch
pub eric_quips: bool,     // default true: the one-line voice
```

`reduce_motion` is `ui.reduce_motion` (the accessibility flag this shell exposes to Eric; the
legacy `ui.motion` value defaults to 0 and is no longer a control, so it is not used here).
The checkboxes live in **General → Helpers**, beside "Check for problems before recording or
streaming"; "Animate Eric" and "Eric's quips" are disabled while Eric is off.

---

## 4. The idle nudge (once per session)

`helper::idle_nudge_due(status, advice, idle, already)` is true only when all hold:

- ten minutes or more since the last input,
- the nudge has not been shown this session,
- the engine is neither streaming nor recording,
- the advice list (already dismissal-filtered) contains a **Tip**.

The shell holds `eric_nudged` for the session and sets it when the card is shown. The nudge
uses the same card and the same "Don't show this again" button; after dismissal
`pre_stream_advice` has no Tips, so the nudge cannot fire again.

---

## 5. What is deliberately not checked

These are the limits of the **settings rules** (`pre_stream_advice` / `check_my_setup`). The
on-demand **probe runner** in `docs/archive/PREFLIGHT.md` adds the live checks for disk, microphone,
server reachability and the encoder verdict; the settings rules stay cheap and instant.

- **Disk space / folder writability** — file I/O; the probe runner checks free space on demand.
- **Upload speed** — network; only the bitrate ladder and the 8500 kbps Twitch ceiling are used.
- **A fresh encoder probe** — Eric reads the cached verdict. A probe takes seconds and can block
  the click; Settings → Advanced → **Encoders on this PC** is the place to re-test.
- **Device presence** (camera unplugged, microphone gone) — the Audio tab and the source's own
  error cover it; Eric only reads the error the engine already reports.
- **Audio levels / loudness** — meters are live data, not settings; the mixer and loudness
  meter own that.
- **Network reachability, DNS, TLS, expired keys** — nobody can know before connecting.
- **The platform's exact account-specific cap** — only Twitch's public 8500 kbps guidance is
  encoded; YouTube/Facebook limits vary by account and are not guessed.
- **GPU device loss, driver resets, capture frame rate** — runtime state, the Stats dock and
  the engine events own it.
- **Game/window capture titles and HDR** — source-specific runtime behaviour; the existing
  preflight and source properties own it.
- **Recording-only problems** (MP4 crash safety, reuse of the stream encoder is a Tip, not a
  blocker) — recordings are not what Eric is for; the recording tab's hints cover the rest.
- **A "paused" display capture flag** — this shell has no such flag. A stopped capture surfaces
  as the engine's error text or a missing display, which is what `scene-unavailable` keys on.

---

## 6. Hooks for `app/src/app.rs`

`app.rs` is another lane's file. These are the exact edits; `main.rs` already has
`mod eric; mod helper;`, and the Settings checkboxes are already in `settings_ui.rs`.

### 6.1 State

```rust
// In FerrousApp's fields, beside `toasts` / `preflight`:
/// Eric's current card; None = hidden.
eric_advice: Option<Vec<crate::helper::Advice>>,
/// The card came from "Check my setup": it may stay up during a stream.
eric_on_demand: bool,
/// The card is a Go Live gate, so it offers "Go live anyway".
eric_gate: bool,
/// This card is the ten-minute idle nudge, so Eric is Sleepy for it.
eric_sleepy: bool,
/// The ten-minute idle nudge has been shown this session.
eric_nudged: bool,
/// egui time of the last input event, for the idle nudge.
eric_last_input: f64,
```

Initialise in `new`: `eric_advice: None, eric_on_demand: false, eric_gate: false, eric_sleepy: false, eric_nudged: false, eric_last_input: 0.0`.

### 6.2 The snapshot

```rust
fn eric_status(&self) -> crate::helper::EngineStatus {
    use ferrous_core::SourceConfig;
    let scene = self.edit_scene();
    let (working, found) = match &*self.probe.lock() {
        ProbeState::Done(p) => (
            Some(p.working.iter().map(|e| e.name.to_string()).collect()),
            Some(true),
        ),
        ProbeState::Failed(_) => (None, Some(false)),
        ProbeState::Running => (None, None),
    };
    crate::helper::EngineStatus {
        scene: scene.name.clone(),
        sources: scene
            .items
            .iter()
            .map(|i| crate::helper::SourceState {
                id: i.id,
                name: i.name.clone(),
                visible: i.visible,
                video: !matches!(&i.source, SourceConfig::ApplicationAudio { .. }),
                audio: matches!(
                    &i.source,
                    SourceConfig::ApplicationAudio { .. }
                        | SourceConfig::Media { .. }
                        | SourceConfig::Browser { .. }
                ) || matches!(
                    &i.source,
                    SourceConfig::VideoDevice {
                        audio_device: Some(_),
                        ..
                    } | SourceConfig::GameCapture {
                        capture_audio: true,
                        ..
                    }
                ),
                audio_muted: i.audio_muted,
                audio_tracks: i.audio_tracks,
                audio_volume: i.audio_volume,
                error: self.engine.source_info(i.id).and_then(|(_, e)| e),
                display: match &i.source {
                    SourceConfig::DisplayCapture { monitor_index, .. }
                    | SourceConfig::DxgiDisplayCapture { monitor_index, .. } => Some(*monitor_index),
                    _ => None,
                },
            })
            .collect(),
        working_encoders: working,
        ffmpeg_found: found,
        replay_active: self.engine.is_replay_active(),
        streaming: self.engine.is_streaming(),
        recording: self.engine.is_recording(),
        monitors: self.monitors.len(),
    }
}
```

### 6.3 Go Live

In `request_start`, after the `active` check (so a click that stops a stream is untouched) and
before the preflight early return:

```rust
if kind == crate::preflight::Kind::Stream && !active {
    let advice = crate::helper::pre_stream_advice(&self.settings, &self.eric_status());
    // Tips are never a reason to stop a start; blockers and warnings are what Eric is for.
    if advice.iter().any(|a| a.severity != crate::helper::Severity::Tip) {
        self.eric_advice = Some(advice);
        self.eric_on_demand = false;
        self.eric_sleepy = false;
        self.eric_gate = true;
        return;
    }
}
```

The card then offers **Go live anyway** (`Reply::Continue`). It calls `perform` directly, not
`request_start`, so it cannot re-gate itself:

```rust
Some(crate::helper::Reply::Continue) => {
    self.eric_gate = false;
    self.eric_advice = None;
    self.perform(HotkeyAction::ToggleStreaming);
}
```

`perform` still refuses when the key is missing (that is a real dead end) and opens Settings.
If Eric found only Tips, he is not shown on Go Live at all; those arrive on demand or after
ten idle minutes. The existing preflight remains the engine-level gate; Eric is the
settings-level one, and "Go live anyway" is its explicit override.

When the stream actually starts (inside `perform`, right before the
`start_in_background(StartKind::Stream, …)` call), add:

```rust
self.eric_gate = false;
self.eric_advice = None;
```

so the card does not follow the stream.

### 6.4 Palette entry

`app/src/palette.rs`:

```rust
// in enum Cmd
EricCheck,
```

```rust
// at the end of palette_items()
v.push(Item::new(
    Cmd::EricCheck,
    "Check my setup (Eric)",
    "Eric",
    "helper prestream stream check setup advisory",
));
```

```rust
// in run_command()
Cmd::EricCheck => {
    self.start_eric_probes(); // docs/archive/PREFLIGHT.md §7
    self.eric_on_demand = true;
    self.eric_gate = false;
    self.eric_sleepy = false;
}
```

`start_eric_probes` snapshots the live host and starts `preflight::Job`; the card shows a
"Checking…" row per probe and updates as each one answers. `check_my_setup` (settings only) is
still what Go Live and the idle nudge use. The probe rows reuse the same `Advice` shape and the
same pass/`Fix::None` mapping, so the panel needs no change.

### 6.5 The card host

Call `self.eric_overlay(&ctx);` immediately **before** `self.settings_win.show(...)` (around
line 7646), so Eric's area is created before the Settings window and the existing preflight
window; both then draw above him. The toast stack is later still, so it stays clear of him.
Add:

```rust
fn eric_overlay(&mut self, ctx: &egui::Context) {
    let Some(advice) = self.eric_advice.clone() else {
        return;
    };
    if !self.eric_on_demand
        && (self.engine.is_streaming() || self.engine.is_recording())
    {
        return;
    }
    let prefs = crate::eric::Prefs::from_settings(&self.settings);
    let dismissed = self.settings.ui.eric_dismissed;
    let continue_label = self.eric_gate.then_some("Go live anyway");
    let sleepy = self
        .eric_sleepy
        .then_some(crate::eric::Mood::Sleepy);
    let mut reply = None;
    egui::Area::new(egui::Id::new("eric"))
        .anchor(egui::Align2::RIGHT_BOTTOM, [-16.0, -190.0])
        .order(egui::Order::Middle)
        .show(ctx, |ui| {
            reply = crate::helper::eric_panel_with(
                ui,
                &advice,
                prefs,
                dismissed,
                continue_label,
                sleepy,
            );
        });
    match reply {
        Some(crate::helper::Reply::Fix(fix)) => {
            self.eric_gate = false;
            self.eric_sleepy = false;
            self.apply_eric_fix(fix);
        }
        Some(crate::helper::Reply::Dismiss) => {
            self.settings.ui.eric_dismissed = true;
            self.eric_advice = None;
            self.eric_gate = false;
            self.eric_sleepy = false;
            let _ = self
                .library
                .save_profile(&self.active.profile, &self.settings);
        }
        Some(crate::helper::Reply::CheckNow) => {
            self.eric_advice = Some(crate::helper::check_my_setup(
                &self.settings,
                &self.eric_status(),
            ));
            self.eric_on_demand = true;
            self.eric_gate = false;
            self.eric_sleepy = false;
        }
        Some(crate::helper::Reply::Continue) => {
            self.eric_gate = false;
            self.eric_sleepy = false;
            self.eric_advice = None;
            self.perform(HotkeyAction::ToggleStreaming);
        }
        None => {}
    }
}

fn apply_eric_fix(&mut self, fix: crate::helper::Fix) {
    use crate::helper::Fix;
    match fix {
        Fix::Settings { tab, field, .. } => {
            self.settings_win
                .open_at_setting(&self.settings, &self.scenes, tab.key(), field);
        }
        Fix::AddSource { .. } => self.open_add_source(),
        Fix::Source { id, .. } => self.selected = Some(id),
        Fix::None { .. } => {}
    }
}
```

The anchor is above the bottom toasts; if a tall toast reaches it, raise the `-190.0`.
`Order::Middle` (the default for windows) plus being created before Settings is what keeps a
"Fix it" opening Settings on top of Eric rather than behind him. The panel draws
`theme::card()` and the existing `widgets::pill`, so it uses the app's visual language and adds
no window chrome.

### 6.6 The idle nudge

Track input and schedule one wake at the deadline in `helpers` (or anywhere that runs every
frame while the app is awake):

```rust
let now = ctx.input(|i| i.time);
if self.eric_last_input <= 0.0 {
    self.eric_last_input = now; // first frame: never start "already idle"
}
if ctx.input(|i| !i.events.is_empty()) {
    self.eric_last_input = now;
}
let idle = (now - self.eric_last_input).max(0.0);
if !self.eric_nudged && !self.settings.ui.eric_dismissed {
    if idle >= 10.0 * 60.0 {
        let status = self.eric_status();
        let advice = crate::helper::pre_stream_advice(&self.settings, &status);
        if crate::helper::idle_nudge_due(
            &status,
            &advice,
            std::time::Duration::from_secs_f64(idle),
            self.eric_nudged,
        ) {
            self.eric_advice = Some(advice);
            self.eric_on_demand = false;
            self.eric_sleepy = true;
            self.eric_nudged = true;
        }
    } else {
        // One wake at the ten-minute mark; input moves it. No polling loop.
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(
            10.0 * 60.0 - idle,
        ));
    }
}
```

This is the only timer Eric adds, it fires once, and it exists only while the nudge has not
been shown or dismissed.

---

## 7. Tests

`cargo test -p ferrous helper` (21 tests):

- each rule fires and clears at its boundary: destination (key/server/SRT/ask-each-time),
  whitespace key, empty/hidden/unavailable scene, missing encoder (and `None` = unknown is not
  a failure), missing FFmpeg, HEVC to Twitch, 1080p60 bitrate 4499/4500, Twitch 8500/8600,
  4K30/60 on x264, all-muted vs one-audible audio, empty vs routed track, canvas 1280×720 vs
  1920×1080, fps 60/120, keyframe 2/6, vertical destination, recording copy, replay at
  7999/8000 and on x264;
- ordering is Blocker → Warning → Tip and stable within a severity;
- dedupe keeps one row per title;
- a healthy profile/scene snapshot produces an empty list;
- `eric_dismissed` suppresses warnings and tips but never blockers, while `check_my_setup`
  still returns everything;
- every `SettingsTab` key is one the dialog accepts, and every `Some(field)` is a real
  `settings_ui::index()` name;
- every rule id has a quip.

`cargo test -p ferrous eric` (13 tests):

- the display list is back to front (shadow → feet → arms → caps → body → face → screen → eyes
  → brows → mouth → cheeks → bulb);
- every mood maps to its face: Warning (angry brows, flat amber mouth, amber bulb, two amber
  cheeks, right arm raised), Celebrate (happy brows, grin, both arms up), Think (left flat/right
  one-up, small mouth, dim bulb), Talking (open mouth), Sleepy (two lids, small mouth), Blink
  (two lids, eye open 0), Idle (smile, flat brows, green bulb), Look (1.5° tilt);
- the 48 px list drops vents/rivets/badge/cheeks and stays at 22 parts; the detailed list is 33;
- painting every mood at 150 px and 48 px through a headless `egui::Context` records shapes and
  does not panic (the real render path, no window);
- pointing moves the right hand up and down with the hovered row;
- blink every 2–5 s and twitch every 6–14 s are deterministic for a seed and in bounds;
- a blink lasts 90 ms closing + 60 ms opening at 240 Hz;
- `eric_animated = false` produces `Pose::rest()` at every time;
- `reduce_motion` removes lean/jolt/bulb breathing but still blinks;
- pupils cap at ±9 design units, ease in and ease back;
- a quip pulses the mouth and puts him in Talking, then returns to Idle;
- hovering the box makes him Think; 25 s without input makes him Sleepy;
- quip selection is stable per id and every line is ≤ 90 characters.

The helper suite (21 tests) covers the rules, ordering, dedupe, dismissal, the tab/field names
and the once-a-session idle nudge (`idle_nudge_due` fires at 600 s, not at 599, not after shown,
never while streaming or recording).

Verify commands used for this module:

```powershell
cargo check -p ferrous
cargo test -p ferrous helper
cargo test -p ferrous eric
cargo clippy -p ferrous --no-deps -- -D warnings
cargo fmt -p ferrous -- --check
```

No app launch is required; the rules and the pose state machine are pure.
