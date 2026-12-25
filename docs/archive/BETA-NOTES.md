# Ferrous Studio — release notes (classic app)

> **DRAFT for the owner's approval — not published, not tagged, not signed and not uploaded.**
> No release version, release date, artifact commit or hash is set here on purpose: the owner sets
> them at the freeze. Every claim below is cited to a document, commit or test in this repository.

## 1. What this is

Ferrous Studio is the classic egui desktop app (`target\release\ferrous.exe`), and this release is
that app, not the Qt preview. The Qt shell was frozen on 2026-12-08 at `df857c8`
(tag `qt-dogfood-2026-12-08-b2`) and is **not part of this release**; the release documents written
for it (`BETA-RELEASE.md`, `QT-INSTALLER.md`, `QT-PACKAGING.md`) describe that frozen build.

- Licence: **GPL-3.0-or-later** (`LICENSE`). The bundled FFmpeg is GPL; the vendored egui crates are
  MIT OR Apache-2.0; `WebView2Loader.dll` is the Microsoft WebView2 SDK. Texts ship in `licenses\`.
- Package: a **portable zip** (`dist\FerrousStudio-<version>-portable-win64.zip`) that you extract and
  run. There is **no installer** in this path yet (`docs/PACKAGING.md`), so there is no Setup, no
  Add/Remove entry and no elevation.
- The app runs the same capture/compositing/encoding engine the 1.1.x users run; this release is the
  next behavioural step, not a new shell.

## 2. What changed since 1.1.6

The current release is 1.1.6 (`Cargo.toml`). This section lists only changes with a number, test or
measured result in the tree. A change whose measurement is still owed is marked `[unverified]`
rather than given a number it does not have.

### 2.1 Ferrous Link

| change | number / evidence | source |
|---|---|---|
| One record buffer: the 4-byte length and the body are written once from a reused staging buffer, and the AEAD seals in place; no allocation per message. Previously a >256 KB message bypassed the 256 KB `BufWriter` and wrote the length as its own segment, with 2–3 payload copies per frame. | **1 write per batch, 0 per-message allocations**; the old path had 2–3 copies and one extra segment per large frame. No CPU number was recorded for the change itself. | `AUDIT-LINK.md` status note (2026-12-08); `AUDIT-LINK-FULL.md` L2; `protocol.rs::MessageWriter` |
| Lossless decode reuses its buffer and decompresses into it; the per-chunk `Vec` and its copy are gone (C6). | **8.29 MB/frame of fresh allocation → one payload allocation** at 1080p (`~500 MB/s` of alloc/first-touch removed at 60 fps). | `AUDIT-LINK-FULL.md` C6; `link-protocol/AUDIT.md` "Fixed (2026-12-08, C6)" |
| The receive path moves the body to the decoder and recycles it through `BodyPool`; the per-frame `payload.to_vec()` copy is gone (C11). | **0 per-frame payload copies** on the receive path (the body is moved, then reused). | `AUDIT-LINK.md` status note; `receiver.rs` |
| GPU-resident pictures are decided **per picture**, not once per session: a failed picture falls back for that one and the next tries the GPU, then 250/500/1000/2000 ms; the 6th consecutive failure gives up for the session, a full ring is not a failure, and a CPU consumer's poll re-asserts after 2 s (C8/L9). | **497 of 497** pictures on the GPU and **0** in memory in a 16 s `nvenc:6000` loopback run; **direct 497 / slot copies 0**; failures 0, rebuilds 0. Retry schedule and give-up are unit-tested. | `AUDIT-LINK-FULL.md` §14.17 |
| The video processor blits **straight into the ring slot**; the private BGRA target and its `CopyResource` are gone, with the old path kept as a driver fallback (L10). | **8.29 MB/frame copy and the 8.29 MB private target removed**; forcing the copy path back costs **+8.5 MiB dedicated VRAM**. Receiver CPU for a 1080p picture: **2.33 → 0.99 ms** (‑1.37 ms, ‑8 % of a core at 60 fps) in the loopback A/B. | `AUDIT-LINK-FULL.md` §14.18, §14.19; `L10-DESIGN.md` |
| The product default **q92** has numbers for the first time, and the quality controller's floor is visible. | q92 **1037.9 KB/picture, 508.3 Mbps** vs q85 **806.2 KB, 395.5 Mbps**: **+28.7 % bytes, +31.6 % CPU**, hand-off p95 +16.4 ms (contended box). Adaptive floor is **67** at q92, **60** at q85. In the loopback runs the controller took **0 steps** — nothing congested, so this is not evidence that adaptation rescues a real link. | `LINK-QUALITY-MEASURED.md`; `sender.rs` `QualityState` |
| Quality and audio on/off apply to the **running** sender without a restart (L14). A codec, size, fps or PIN change still needs the restart it always did. | Tests: a quality-only diff is hot, audio-only is hot, a codec/fps change reports rebuild; the code path does not restart the session on a hot apply. The live app A/B is not recorded. | `sender.rs` `ApplyReport`/`diff_config`, tests `diff_config_*` |
| The sender's accept loop is **blocking with a stop wake-up** instead of a 30 ms poll (C14). | **0 idle polls/s** (was ~33/s) and the 30 ms worst-case accept delay is gone. The idle-CPU acceptance number (<0.05 s/60 s) is not recorded. | `AUDIT-LINK.md` C14 note; `link-reliability/AUDIT.md` |
| Idle skipping now covers **every** codec, and a lossless link resumes by asking the sender for a keyframe (C5(b), additive `kind::WANT_KEY`). | Lossless 320×180@30, 1 s undrawn: **30 received / 30 skipped / 0 decoded**, picture back **134 ms** after the request. A peer that ignores the request still gets a keyframe every 120 pictures; after 3 s the session reconnects. | `AUDIT-LINK-FULL.md` C5 residual |
| The earlier Link batch (`d788287`): the 4 MB socket pin is gone, the dead-transport state is real, and the receive ring is adaptive. | Kernel-parked video **0.27–0.44 s → 4.4 ms**; dead transport noticed at **1.5 s** (the 3 s watchdog had never worked on Windows); ring **32 → 5 pictures** on loopback (**273 → 57 MB**); the picture orderer cannot freeze (**1 s** bound); the skipped-frame count is split into in-flight vs encode-queue shed. | `REBUILD-PROGRESS.md` batch row; `AUDIT-LINK-FULL.md` §14.9/14.10/14.12 |

### 2.2 Rendering and shell

| change | number / evidence | source |
|---|---|---|
| Composing only when due, publishing by copy (R1) | `gpu busy` **1.88–1.99 → 1.13–1.28 ms/s**; render-thread `work mean` **2.57 → 1.21 ms**. | `AUDIT-RENDER-PIPELINE.md` R1; `327e93d` |
| The published-frame blit no longer clears a target it fully overwrites (R2) | 3D fill per published frame at 1080p: **16.58 → 0 MB** (the 8.29 MB clear + the 8.29 MB quad are replaced by one copy). | `AUDIT-RENDER-PIPELINE.md` R2 |
| fps and canvas changes apply **in place** at the next frame boundary instead of stopping and rebuilding the render thread (R7) | 1 diff / 1 apply per generation (test), no loop restart; a live ring or encoder defers the half-applied change. The before/after log run is **`[unverified]`** (needs the app and a desktop). | `AUDIT-RENDER-PIPELINE.md` R7f; `5218112` |
| Non-colour cues and accessible names on colour-only states | **39 cues audited, 9 fixed**: status-bar deferred mode, five stats bars, other encoders, GPU clock, recording-left, audio buffer, perf total/stage, preflight glyphs — each with a word/glyph and a `WidgetInfo` name. NVDA is **`[unverified]`**. | `UI-A11Y.md`; 6 named tests there |
| `Both` shows **one** live output-mode switch: the canvas that owns it is live, the other echoes the same value read-only | Exactly one live control in every mode (test `each_mode_has_exactly_one_live_switch`); the echo cannot write the value. | `app/mod.rs` `canvas_switch_owner`/`canvas_output_echo_ui`; test |
| Dragging a source makes the **picture follow the pointer**: the shell publishes a transient transform override; the scene is written once, on release | One scene write per gesture (commit-on-release); the override map is empty outside a drag, one hash/item/frame when idle, and every slot test is in `overrides.rs`. The visual smoothness is **`[unverified]`** (no capture). | `crates/ferrous-render/src/overrides.rs`; `app/preview.rs` `sync_drag_override` |

### 2.3 Output and audio

| change | number / evidence | source |
|---|---|---|
| A stopped output that lost packets is **no longer reported as clean** (E4): the report gains `packets_dropped`, `gap_note` and a `StoppedWithGaps` outcome. | Additive `last_stop` JSON fields and the user sentence; a gapped stop is still a stopped output and nothing retries it. | `OUTPUT-LIFECYCLE.md` (2026-12-08); `ferrous-output/src/lifecycle.rs` |
| Stop and quit are bounded (E7/E8): a dead stream is ended by FFmpeg's own socket timeout; every output finalises concurrently against one quit bound, the vertical companion included. | Live streams get `-rw_timeout` **3 s**; the quit bound is **17.5 s** (was up to **~51 s** serial, and the vertical file had no bound); a healthy stop flushes the 12 held + 2 in-flight packets within 1 s. | `AUDIT-ENCODE-OUTPUT.md` E7/E8; `REBUILD-PROGRESS.md` `bc6b21f` |
| The audio device that opens and then errors no longer spins at 10 Hz; a failed device is retried on the 5 s backoff and the fallback is named. | **10 Hz → one attempt per 5 s** (DEVICE_RETRY); the notice/toast names the slot and the fallback. | `44791e0`; `AUDIT-LINK-FULL.md` §14.15 |

## 3. Known issues

These are real limits in this build. None of them is hidden in the release note; each says what to do
until it is fixed.

| # | issue | source | what to do / status |
|---|---|---|---|
| 1 | **DPI/zoom is not finished.** At 125/150 % the audit predicts the status bar clipping with a live stream, a 960×600-point minimum that is larger than a 1280×800 screen, a Settings rail that cannot scroll, fixed-size secondary windows wider than the screen, and an unscaled VST3 editor. Twelve `[needs screen]` items are unshot. | `UI-DPI.md` §4–§6 | Do not judge the layout at 150 % until the DPI pass lands; `UI-DPI.md` §5.3 is the checklist. **Code fixes are outstanding**; this is the one beta gate blocked by code. |
| 2 | **No screen-reader pass.** The colour-cue work is in, but NVDA/Narrator, high contrast and the announcement order are `[needs NVDA]`. | `UI-A11Y.md` §§Residuals/"needs NVDA" | Treat the accessible names as implemented, not verified. |
| 3 | **OBS plugin sources are unproven against a real OBS.** The type picker and the property form are in the classic app; the only recorded exercise uses the stand-in host. Hosts support OBS 30–32; 33+ needs a rebuilt host. | `KI-30`; `PLUGIN-ISOLATION.md` | Use OBS 30–32; if the host fails, the banner's Retry starts the 5-attempt budget again. |
| 4 | **HEVC recording uses B-frames as references.** They are on for recordings only and some players and services dislike them. A hardware **Link** using HEVC also needs Windows' HEVC Video Extension on the receiving PC; without it the receiver falls back to FFmpeg. | `PROGRESS.md` (2026-11-17 NVIDIA follow-ups; Link decode notes) | If a recording will not play elsewhere, record H.264 or force B-frames to 0. |
| 5 | **The preview is an extra pass, not free.** With the GPU preview on, the compositor draws a preview-sized pass; it is much cheaper than the old read-back (5.49 % idle vs 19.29 %, peak 7.92 % vs 27.58 %) but it is not zero. | `GPU-BUDGET.md` S1 | Close the preview, or use the 30 fps cap, when the GPU is needed for a game. |
| 6 | **Ferrous Link has no real-network number.** Every Link measurement in the repository is loopback, one clock, no NIC. Latency, loss, buffering and reconnect on a real network are `[unverified]`. | `AUDIT-LINK-FULL.md` §0.1–0.3 | Treat Link's latency and reconnect figures as loopback measurements, not a promise on Wi-Fi. |
| 7 | **Link audio is uncompressed PCM.** It is ~1.54 Mbps whether the audio is loud or silent and dominates a static JPEG link. | `AUDIT-LINK-FULL.md` C13 | A product decision (Opus) is post-beta; lower the Link bitrate or use Hardware if the link is tight. |
| 8 | **GPU-resident Link pictures are off by default.** The per-picture path is measured on loopback only; the 2070S and the app's compositor are owed, and the app does not show `gpu_state` yet. | `AUDIT-LINK-FULL.md` §14.17–14.19 | Leave the setting off unless a hardware Link is visibly costing CPU; the harness's `gpu_state`/`gpu_direct`/`gpu_slot_copies` say which path a run took. |
| 9 | **VST3 plugins are hosted and editable but route no audio.** | `KI-13` | Documented limit, not a crash; do not expect a VST3 to change the stream. |
| 10 | **SDR 8-bit only.** HDR/10-bit are out of scope; the preview is BGRA8 and RGBA16F is refused. | `BETA-RELEASE.md` §1.2; `KI-04` | — |
| 11 | **No installer.** The beta is a portable zip: no Add/Remove entry, no uninstaller, no elevation. Virtual-camera registration still needs administrator once. | `PACKAGING.md` | Extract and run; delete the folder to remove the app. |
| 12 | **The 30-minute/2-hour soak, clean-VM run and hardware matrix are not done.** The package's local extract-and-run is not a soak or a clean machine. | `BETA-READINESS.md` §§2–4 | See §6; the soak gates the cut, the rest gate the claims the note makes. |

### Not in this build (post-beta, not bugs)

The owner's beta scope excludes these; they must not gate a beta review
(`CLAUDE.md`, `BETA-RELEASE.md` §1.2):

| item | state |
|---|---|
| Projector output (per-scene and multiview-grid targets) | not in this build; programme/source windows are present as a preview feature and are not gates |
| Transitions **GPU mix pass** | not in this build; the eight transition kinds use the CPU path |
| Scene groups | not in this build (design only) |
| Studio mode's **render half** | not in this build |

HDR/10-bit and the signed update channel are likewise out of scope; the update check is the unsigned
GitHub releases check only.

## 4. How to install and uninstall

1. Download the portable zip and **extract it** to a folder (not inside Program Files). Run
   `ferrous.exe` from that folder.
2. The build is unsigned by default; if the owner signs it, the final note names the certificate.
   Windows SmartScreen may warn either way. Check the SHA-256 published with the zip before running
   it. There is no installer, so there is no elevation and no Add/Remove entry.
3. **What it writes** (verified in `PACKAGING.md` and `crates/ferrous-engine/src/logging.rs`):
   - settings, scenes, profiles, replay buffers and crash notes: `%APPDATA%\Ferrous Studio`;
   - logs: `%LOCALAPPDATA%\Ferrous\logs\ferrous-studio.log` (plus rotations);
   - recordings: the folder in Settings → Recording, defaulting to your Videos folder;
   - nothing in the extracted package folder and nothing in `release/` or `dist/`.
4. **Uninstall:** close the app and delete the extracted folder. Your settings, scenes and recordings
   are outside it and stay. Delete `%APPDATA%\Ferrous Studio` yourself if you want a clean profile.
5. Browser docks need the WebView2 runtime (Windows 11 has it); OBS plugin sources need OBS 30–32
   installed; the virtual camera needs Windows 11 and a one-time administrator registration.

## 5. What to try first

A first run that touches the parts this release changed:

1. **Add a source.** Add Source → Display Capture (or Window/Game); pick the monitor or window. Drag
   it on the canvas: the picture follows the pointer, and the scene is written when you release.
2. **Check the output mode.** In the canvas header, switch Landscape / Vertical / Both. In `Both`,
   the header that owns the switch is live and the other one echoes it; the layout follows. The
   vertical canvas's size is in Settings → Video.
3. **Bind a hotkey.** Settings → Hotkeys → pick an action → Rebind and press the chord. Close
   Settings and press it; conflicts and reserved chords are refused with the reason.
4. **Record for five minutes.** Start Recording, then watch the Stats dock: frame rate vs target,
   frame time, missed frames, encoder speed (must stay ≥ 1.0x), and the dropped count. Stop; the
   lifecycle line reports size, drift and any dropped packets/gap.
5. **Open a Link receiver last** (if you have a second PC). The receiver card shows the session state,
   hand-off p50/p95, decode failures vs backlog, the ring and audio drops; those are the numbers to
   send with a report.

## 6. What is not measured yet

The honest paragraph: the Link has **no real-network number** (loopback, one clock, no NIC); its
receiver memory over 30 minutes/2 hours, the 3900X/2070S decode and NVENC numbers, 4:4:4/scaled-link
pictures on the receiving PC, and the adaptive quality under real congestion are unmeasured. The
clean-VM extract-and-run, a real service ingest (needs a throwaway key), the 30-minute packaged A/V
soak and the 2-hour memory run, the hardware matrix (Windows 10, AMD/Intel, 4K, a camera, OBS 30–32,
a virtual-camera consumer), a real TDR, NVDA/high contrast/mixed DPI, and the startup cold/warm split
are all owed. The package's local extract-and-run proves the zip launches and uses its own FFmpeg; it
does not prove any of the above. `docs/archive/BETA-READINESS.md` holds the full list and the command that
would settle each item.

## 7. If something goes wrong

Attach **View → Save diagnostics…** (it writes one zip and uploads nothing) and the engine log
`%LOCALAPPDATA%\Ferrous\logs\ferrous-studio.log` (plus `ferrous-studio.1.log`…`.3.log` if present),
with the exe SHA-256 and the Windows/GPU/driver versions. For an install-free build, also say how you extracted it
and whether any antivirus quarantined a file. Never post a stream key.
