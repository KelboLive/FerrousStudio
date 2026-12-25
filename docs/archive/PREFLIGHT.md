# Live setup probes — "Check my setup"

`app/src/preflight.rs` now has two layers:

1. the original **Go Live gate** (`preflight::run(&Inputs) -> Vec<Check>`), called by
   `app.rs` before Start Streaming / Start Recording. Untouched.
2. the **on-demand live probes** (`preflight::run_probes` / `preflight::start`), which answer the
   failures a settings assertion cannot: a server that is down today, a full disk, a silent
   microphone, an encoder the driver will not open, a clashing UDP port.

Rust has no function overloading, and `app.rs` already calls `preflight::run(&Inputs)`. The probe
runner is therefore named **`run_probes`** (with the non-blocking **`start`**); the old `run`
keeps its signature and its owner.

---

## 1. The probes

| id | Probe | What it does | Bound | Catches | Eric fix |
|---|---|---|---|---|---|
| `encoder` | Encoder init | Reads the existing startup hardware/encoder verdict (a real test encode already run by `settings_ui::start_probe`); formats the codec and preset, or the failure reason. **No FFmpeg process is spawned here.** | 600 ms | absent GPU, old driver, an encoder not in this build | Advanced → `Encoders on this PC` |
| `destination` | Server reachable | Parses RTMP/RTMPS/SRT/WHIP, resolves the host and opens a TCP connection with a 2 s timeout. Reports host:port, never the key. | 2000 ms (capped by the total) | DNS failure, refused connection, dead ingest, wrong port | Stream → `Stream service and server` |
| `disk` | Disk space | Free bytes at `record.folder` vs `(record bitrate + audio) × 10 min`. Exactly 10:00 passes; 9:59 fails. | 300 ms | a full or nearly full recording drive | Recording → `Recording folder` |
| `mic` | Microphone signal | Samples the post-fader `mic` channel peak for 300 ms; silent (−∞ dBFS) and clipping (0.0 dBFS) fail, very quiet/hot warn. | 500 ms | muted-by-gain, unplugged device feeding silence, clipping | Audio → `Desktop and microphone devices` |
| `canvas` | Canvas has picture | Calls Eric's existing `scene-*` rule; reuses its exact `AddSource`/`Source` fix. | 50 ms | empty scene, all sources hidden, a capture that stopped | the scene rule's fix |
| `port` | Local UDP port | Only for an SRT **listener** URL: binds the port (or reports a clash). | 200 ms | Ferrous Link / a second output already owning the SRT port | Stream |

The key is never part of a probe's input that reaches the network. After every result is
produced, `redact()` replaces the stream keys (and `passphrase=` query values) with
`<redacted>`; the tests assert the key string never appears in any probe text.

### What each probe does *not* claim

- The destination probe proves the host accepts TCP. It does **not** authenticate an RTMP/WHIP
  key, perform the RTMP handshake, or prove the platform accepts this account. That needs the
  platform's API or a full protocol client, neither of which this app has. A wrong key is caught
  by the settings rule (`key-space`) and by the service at start; it cannot be caught by a TCP
  connect.
- The microphone probe measures a 300 ms post-fader peak, not loudness or latency. A silent room
  with a noise floor above −80 dBFS can pass; a deliberately muted channel is caught by Eric's
  audio rule before the probe.
- Disk is free space, not write throughput; the existing preflight's folder-writable check owns
  the write test.
- UDP is a local bind conflict only. It does not test whether the UDP path is reachable through
  a firewall.
- The encoder verdict is the cached startup test encode. A driver change after startup needs
  **Settings → Advanced → Encoders on this PC** to re-test; this probe must not spawn a second
  FFmpeg test from the UI click.
- Only the first configured output is probed (the main stream when it has a server, otherwise the
  first enabled destination). Additional destinations are not individually probed yet.

Other things deliberately not checked: upload bandwidth (no speed test), GPU session limits,
thermal throttling, platform-specific auth APIs, SRT passphrase auth, and the destination's
protocol-level health.

---

## 2. Threading, bounds and TimedOut

```
total budget: 1500 ms (DEFAULT_BUDGET; clamped 100 ms – 5000 ms)
each probe's effective bound = min(its own bound, total budget)
```

- `start()` snapshots the host and returns a `Job` immediately.
- `encoder`, `destination`, `disk` and `mic` run on their own **detached** worker threads; the
  closures own their data, so a hang holds no borrow of the UI state.
- `canvas` and `port` are in-memory / one bind syscall and are resolved immediately.
- `Job::poll()` is non-blocking: it drains finished rows, marks any row past its effective bound
  as `TimedOut`, and returns all six rows in order with `Checking` for the ones still running.
- A worker that misses its bound is **detached**. Its late answer is discarded (the slot is
  already `TimedOut`); it cannot extend the check. `run_probes` polls until `finished()`, so it
  returns within the total budget (plus the 2 ms poll tick).
- `TimedOut` is a Blocker in Eric's panel and says how long the probe was given. Nothing waits on
  a hung thread, and the render thread never blocks: the app polls the job once per frame.
- The UI keeps repainting while a job runs with `ctx.request_repaint_after(50 ms)`; the panel
  shows a "Checking… (up to N ms)" row per probe and replaces it as results arrive.

`run_probes(host, settings, budget)` is the synchronous convenience for tests and worker threads;
the UI uses `start()` + `poll()`.

---

## 3. The host interface

```rust
pub trait Host: Send + Sync {
    fn encoder_test(&self, encoder: &str) -> Arc<EncoderTest>;
    fn connector(&self) -> Arc<Connector>;
    fn disk_free(&self, folder: &Path) -> Arc<DiskFree>;
    fn mic_tap(&self, channel: &str) -> Option<Arc<MicTap>>;
    fn scene_advice(&self, settings: &Settings) -> Option<EricAdvice>;
    fn udp_busy(&self, port: u16) -> bool;
}
```

`LiveHost` implements it from the real shell: `engine.mixer().channel("mic")` for the tap, the
cached `ferrous_encode::ProbeResult` for the encoder verdict, `preflight::free_bytes` for disk,
and a real `TcpStream::connect_timeout`. The scene verdict is passed in by the app (the first
`scene-*` advice from `helper::check_my_setup`), so the probe reuses Eric's rule rather than
duplicating it.

Tests use a `FakeHost`: an accepting / refusing / hanging connector, a failing encoder, scripted
disk free bytes and mic peaks, a scene advice and a busy UDP port.

---

## 4. Eric mapping and `Fix::None`

`preflight::probe_advice(&[Probe]) -> Vec<helper::Advice>`:

- `Fail` and `TimedOut` → **Blocker**
- `Warn` → **Warning**
- `Skipped` → omitted
- `Ok` → collected into one compact Tip: `"5 setup checks passed"` (or
  `"4 of 6 checks passed"` when something failed/skipped).
- `Checking` → a Tip row `"Checking… (up to N ms)"`.

`Fix::None { label }` is the one additive mapping in `helper.rs`. It represents "no action" for
the pass summary and the in-flight rows; the panel hides the `Fix it →` button for it, and
`apply_eric_fix` gets a `Fix::None { .. } => {}` arm. Without it the pass row would need a fake
Settings target.

The pass row's id is `probe-pass`; `helper::mood_for` treats a card containing only pass rows as
`Celebrate`, and the panel's summary says "all clear" and "Everything I check looks right."

---

## 5. Tests

`cargo test -p ferrous preflight` (20 tests; 11 new):

- refusing connector → destination Fail, text names `127.0.0.1:1935`, no key;
- hanging connector → `TimedOut` inside the budget, and `run_probes` returns in < 400 ms for a
  250 ms budget (it gives up no earlier than the bound);
- `Job::poll` shows `Checking` first, then `TimedOut`, and never returns `Checking` after
  `finished()`;
- failing encoder → Blocker with the Advanced → `Encoders on this PC` fix;
- key redaction: a key echoed by the encoder reason and the scene detail never appears in any
  probe text or Eric advice, and `<redacted>` is present;
- disk boundary at 599 / 600 / 601 seconds (9:59 fails, 10:00 and 10:01 pass);
- mic 0.0 (−∞ dBFS) fails, 0.501 (−6.0 dBFS) passes, 1.0 (0.0 dBFS) fails as clipping, 0.9 warns;
- destination parser: RTMP 1935, RTMPS 443, SRT listener, SRT caller, IPv6, bad scheme;
- busy local UDP port → Blocker with the `port` id;
- the canvas probe reuses the scene advice's exact `Fix::Source`;
- all pass → one Tip `"5 setup checks passed"` with `Fix::None`.

---

## 6. Hook lines for `app/src/app.rs`

`app.rs` belongs to the drag/handles lane. These are the exact additions.

### 6.1 State

```rust
/// The on-demand probe job, if one is running.
eric_probe: Option<crate::preflight::Job>,
```

Initialise `eric_probe: None` in `new`.

### 6.2 Start the check ("Check my setup" / the palette)

```rust
fn start_eric_probes(&mut self) {
    // Settings-only scene verdict, reusing Eric's own rule.
    let status = self.eric_status();
    let scene = crate::helper::check_my_setup(&self.settings, &status)
        .into_iter()
        .find(|a| a.id.starts_with("scene-"));

    // The cached startup encoder test is borrowed only while `start` snapshots it.
    let (rows, job) = {
        let cached = self.probe.lock();
        let encoder_probe = match &*cached {
            ProbeState::Done(p) => Some(&**p),
            _ => None,
        };
        let host = crate::preflight::LiveHost {
            engine: &self.engine,
            probe: encoder_probe,
            scene,
        };
        let mut job = crate::preflight::start(
            &host,
            &self.settings,
            crate::preflight::DEFAULT_BUDGET,
        );
        let rows = job.poll();
        (rows, job)
    };
    self.eric_advice = Some(crate::preflight::probe_advice(&rows));
    self.eric_probe = Some(job);
    self.eric_on_demand = true;
    self.eric_gate = false;
    self.eric_sleepy = false;
}
```

`LiveHost` borrows `self.engine`/`self.settings` only for the `start` call; `start` clones the
encoder map, the disk folder and the mic channel into its own `'static` closures, so the returned
`Job` owns everything it needs.

### 6.3 Poll every frame while it runs

```rust
// In `ui`, after `self.helpers(&ctx);` (before the overlays):
let (rows, finished) = match self.eric_probe.as_mut() {
    Some(job) => {
        let rows = job.poll();
        (Some(rows), job.finished())
    }
    None => (None, false),
};
if let Some(rows) = rows {
    self.eric_advice = Some(crate::preflight::probe_advice(&rows));
}
if finished {
    self.eric_probe = None;
} else if self.eric_probe.is_some() {
    ctx.request_repaint_after(std::time::Duration::from_millis(50));
}
```

### 6.4 The action match

```rust
Some(crate::helper::Reply::CheckNow) => self.start_eric_probes(),
```

and in `apply_eric_fix`:

```rust
Fix::None { .. } => {}
```

The Go Live path still uses `pre_stream_advice` (settings only). If the lane later wants probes
on Go Live too, call `start_eric_probes` there and gate on the `Fail` rows; the runner is bounded
either way.

### 6.5 Palette

`palette_items()` already has the `EricCheck` entry from `docs/archive/APP-ERIC.md` §6.4; its
`run_command` arm calls `self.start_eric_probes()` instead of `check_my_setup`.

---

## 7. Verification

Isolated worktree (HEAD + this lane's `eric.rs`, `helper.rs`, `preflight.rs`):

```
cargo check -p ferrous                  ok
cargo test -p ferrous preflight         20 passed (11 probe tests)
cargo test -p ferrous                    all pass
cargo clippy -p ferrous --no-deps --all-targets -- -D warnings   ok
cargo fmt -p ferrous -- --check         ok
```

The shared tree currently has other lanes' in-flight edits (`settings_ui.rs`, `onboarding.rs`,
`transitions.rs`, `settings_diff.rs`) that stop the package build; none of the hits are in
`eric.rs`, `helper.rs` or `preflight.rs`. Re-run the package gate once those lanes land.
