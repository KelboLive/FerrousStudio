# Feature brief: GoXLR fader sync

**Status:** planned, not built. **Decided by the owner 2026-12-27.** Nothing here is implemented or
implied by the current code; this is the record of what was chosen and what building it has to respect.

## The decisions

| # | Question | Owner's answer |
|---|----------|----------------|
| 1 | Opt-in or automatic? | **Auto-on when a GoXLR is detected** — no "Set up my GoXLR" click. |
| 2 | Which direction? | **Both** — hardware → app *and* app → hardware. |
| 3 | Is depending on the `goxlr-utility` daemon acceptable? | **Yes.** |

## What it is

When a TC-Helicon GoXLR or GoXLR Mini is plugged in, Ferrous adds its channels to the mixer on its
own, and keeps the mixer's level for those channels in step with the unit: moving a fader on the
hardware is reflected in Ferrous, and moving a fader in Ferrous is sent to the hardware.

## What happens today (the before)

- Detection only reads the device's **names** (`crates/ferrous-audio/src/goxlr.rs`); Ferrous opens no
  control path to the unit.
- The channels are added by hand: **Settings → Audio → Set up my GoXLR**
  (`app/src/settings_ui/pages/audio.rs`, `goxlr_section`). Until that click, nobody with a GoXLR sees
  it in the mixer.
- Each GoXLR channel is captured as WASAPI loopback, and Ferrous puts a **software fader** on it. Whether
  the loopback carries the hardware fader's attenuation (post-fader) or the raw app signal (pre-fader) is
  **not verified** — it decides whether the two faders multiply, and must be measured before the sync loop
  is written (see the recommended resolution below).
- `docs/SETTINGS-DEFAULTS.md` records `extra_inputs` as defaulting to `[]`: *"GoXLR/extra channels are
  configured, never invented."*

## What it becomes (the after)

1. **Auto-add on detect.** When the audio device thread sees a GoXLR/Mini, its channels join the mixer
   without a click, and its Chat Mic is offered as the microphone (as the setup button already does).
2. **Fader sync, both ways.**
   - **Hardware → app:** the unit reports each channel's level; Ferrous reflects it in the mixer.
   - **App → hardware:** moving a Ferrous fader sends the new level to the unit.

## How it would talk to the unit

`goxlr-utility` (GoXLR-on-Linux, MIT, Rust) runs a **daemon** that owns the USB connection, watches the
physical faders and buttons, and holds the device state. Ferrous would be a **client of that daemon's
API** — it does not link or bundle the daemon's code, so the MIT licence against this project's
GPL-3.0-or-later is a non-issue. Three transports, same JSON messages:

| Transport | Use |
|---|---|
| Named pipe `@goxlr.socket` (Windows) | Always present while the daemon runs; the reliable entry point. |
| HTTP `POST /api/command` | Simple request/response. |
| WebSocket `/api/websocket` (`ws://localhost:14564`) | Same messages **plus JSON-Patch events** for live fader/volume changes — the one Ferrous needs for hardware → app. |

- **Read:** `GetStatus` returns fader assignments and per-channel volumes; `get_fader` / `get_volume`.
- **Write:** `SetVolume(channel, u8)`, `SetFader`, mute functions.
- **Proven pattern:** `FrostyCoolSlug/goxlr-obs-fader-sync` already does hardware → app for OBS — it
  reads the websocket address, grabs `Status`, patches on updates, and moves an OBS audio source when a
  channel volume changes. That is the shape this feature would follow.

## The hardware constraint (state it plainly)

The **GoXLR Mini's faders are not motorized.** Software cannot physically move them, and reading their
exact physical position back is not a reliable public API. So:

- **App → hardware** sets the channel's **digital** volume. The physical fader stays where the user left
  it; it will not glide to match. The daemon pauses physical-fader reading up to the software value
  (`fader_pause_until` in its `device.rs`) so the two do not fight, but the user should not expect the
  fader to move on its own.
- **Hardware → app** is the clean, real direction: the user moves the physical fader, the daemon sees it,
  Ferrous reflects the new level live.

## The dependency

- The **daemon must be installed and running** (its icon sits in the system tray, the job TC-Helicon's
  own app does). If it is not running, Ferrous has nothing to sync with and must say so, not fail
  silently.
- It needs the **official TC-Helicon drivers** (the Utility replaces the app, not the driver).
- The **official GoXLR app must not run at the same time** — both would claim the USB device.
- Auto-start of the daemon matters: if it is not up when Ferrous starts, the sync has no source.

## Tensions to settle while building

1. **"Never invented" vs auto-on.** `SETTINGS-DEFAULTS.md` says extra channels are configured, never
   invented. Auto-on reacts to hardware that is actually present, which is not inventing — but the
   settings model must record that they were auto-added so they persist, survive a restart, and can be
   removed. Decide how auto-added channels are marked so "Remove its channels" still works and a removed
   set is not silently re-added on the next launch.
2. **Pre- or post-fader loopback — measure it.** Whether the captured loopback already carries the
   hardware fader's attenuation decides the whole fader model. One test settles it: move the physical
   fader and watch the captured level in Ferrous. Post-fader → the remote-control model below is exactly
   right; pre-fader → Ferrous must apply the volume itself to match the hardware. Measure before writing
   the sync loop; do not assume.
3. **Reversibility and discoverability.** Auto-on changes the mixer without a click. There must still be
   a way to see what was added and to turn it off, and the change should be announced the first time it
   happens, the way the dock announces new behaviour.
4. **No daemon, no sync.** The failure path (daemon absent, official app running, drivers missing) needs
   a plain message, consistent with how the app already reports a GoXLR channel that could not be opened.

## Where it would live

- `crates/ferrous-audio/src/goxlr.rs` — extend detection to expose "a daemon is reachable," and add a
  small client for the daemon API (pipe or websocket).
- The mixer — bind the GoXLR channels' levels to the daemon's reported volumes (hardware → app) and send
  `SetVolume` on fader moves (app → hardware).
- `app/src/settings_ui/pages/audio.rs` — the GoXLR section changes from "Set up my GoXLR" to "connected,
  syncing" with a way to remove.

## Not a GPU change

This is audio and IPC only; it touches no render path, so `docs/GPU-BUDGET.md` does not bind it. It does
need the usual measurement discipline for anything the user would notice: a before/after of what the
mixer shows and what the daemon reports.

## Definition of done

- Plug in a GoXLR/Mini with the daemon running → channels appear in the mixer with no click, and the
  Chat Mic is offered.
- Move a physical fader → Ferrous's mixer reflects the new level live.
- Move a Ferrous fader → the daemon's channel volume changes (digital; the physical fader does not move,
  and the UI says so).
- Daemon not running / official app running / drivers missing → a plain message, no silent failure.
- Remove the channels → they stay removed across a restart.
- `cargo test -p ferrous-audio`, clippy `-D warnings`, fmt clean; a CHANGELOG line under `## Unreleased`
  when it ships.

## Recommended resolutions (pending owner sign-off)

The assistant's recommendations for the three open points, offered 2026-12-27. They are **not yet owner
decisions** — confirm or change them before building. The first two open points (the multiply problem and
mirror-vs-control on one fader) collapse into one answer.

1. **The fader model — one remote control, not a second attenuation.** Ferrous's fader for a GoXLR channel
   *displays and controls* the daemon's single channel volume, and Ferrous applies **unity gain (0 dB)** to
   the captured channel — no extra software fader of its own. Hardware → app moves the fader's position
   (echo-suppressed, so Ferrous's own moves don't bounce back); app → hardware sends `SetVolume` on a drag.
   That is **both directions with one level control**, and it dissolves the mirror-vs-control conflict: it
   is not mirror *or* control, it is one active fader whose position *is* the daemon's volume. The daemon
   already supports this — its `fader_pause_until` stops the physical fader fighting a software-set value,
   and `goxlr-obs-fader-sync` uses the same pattern. **Gate:** measure pre- vs post-fader loopback first
   (tension 2); if pre-fader, Ferrous applies the volume itself to match, same user experience.

2. **Announce once on the first auto-add, then stay quiet, and respect a removal.** The first time channels
   appear that the user didn't add, they should know why, or it is surprising; tie the announce to the *add
   event* so it naturally happens once, and include a visible "Remove its channels" affordance so the user
   is not trapped. If the user removes them, record it and don't re-add on the next launch — an explicit
   user action beats automation, and this keeps the feature consistent with `SETTINGS-DEFAULTS.md`'s
   "configured, never invented." The removed case is the one place "auto-on" is deliberately limited; it is
   the only judgment call here that could reasonably go the other way.