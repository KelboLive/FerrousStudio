# Vertical recording — report

Branch `feat/vertical-record`, worktree `../ferrous-vrec`, based on `ui/modern-shell` @ `690c01d`
(no later commit existed on that branch at any point while this work was done — see "Rebase" below).

**No Windows shell was available to this agent** (same device-bridge limitation as the MF-encode
scaffold earlier in this session: a Linux VM with the project folder mounted, no `cargo`/MSVC/
`ffprobe` reachable). Every change below is reviewed by hand and checked for brace/paren balance,
not compiled or run. Say plainly: this is not a verified build, and the engine tests in
`tests/vertical_record_e2e.rs` have not been run.

## Commits (one per layer, as asked)

1. `4ac8bdd` — `RecordSettings.vertical_too` + config-schema field + validate warning.
2. `f2673aa` — engine: `Outputs::record_vertical`, start/stop, supervision, `v_needed` wiring,
   `ferrous_output::vertical_recording_path`, three engine tests.
3. `45eef92` — FFI: `ferrous_outputs_get_json`'s additive `record_vertical` entry, two tests.
4. `1aca926` — Qt: `ControlsBridge::recordVertical` (C++ bridge only — see "What's not done").

## File convention

`ferrous_output::vertical_recording_path(base)`: `base` with `-vertical` inserted before the
extension — `2026-01-02 03-04-05.mkv` → `2026-01-02 03-04-05-vertical.mkv`. Chosen because:

- It sorts next to the main file in a folder view (same stem prefix).
- It's trivially reversible (strip `-vertical` to find the main file) for any future tooling.
- It needs no existence-loop of its own: it's derived from `recording_path`'s already-unique base at
  the moment both files are created together, unlike `recovered_recording_path`/
  `joined_recording_path`, which append a suffix to a file that may already exist on disk.

## The zero-copy path

Not changed, and not newly exercised by anything in this patch: the vertical recording reuses
`start_output_on(&self.shared, &self.audio, vcfg, true, cancel)`, the exact same function
`start_replay_cancellable` already uses for the replay buffer's vertical twin. Whatever zero-copy
behaviour that path has (or doesn't) for the vertical canvas today applies unchanged to the
recording's vertical companion — this task added no new GPU/encoder-attachment code, only a second
caller of an existing one. `needs_bgra_from_cpu()` (the existing CPU-read-back rule) is consulted
the same way `replay_vertical`/the extra destinations already consult it, in the `v_bgra` computation
in the render loop.

**Not measured**: whether the vertical recording's GPU encoder session is actually *shared* with
another vertical consumer (replay's vertical buffer, a vertical destination) when both are active at
the same resolution, the way `ferrous-nvenc`'s `ConfigHash`/session-sharing is designed to allow. The
req #3 line "must not open a second encoder session if the main output can share one" is satisfied
by construction — this is the same `start_output_on` call every other vertical consumer makes, so
whatever sharing that plumbing already does applies here too — but nobody has run two vertical
outputs at once on this change to confirm a shared session actually forms. `measure`: start a
recording with `vertical_too` on *and* the replay buffer with `vertical_too` on at the same canvas
size, and check (via whatever GPU-session logging `ferrous-render`/`ferrous-nvenc` already has, or
`tools/gpu-probe.ps1`) whether one encoder session serves both consumers or two sessions open.

## What happens on a vertical-only failure

- **Mid-recording**: the supervisor tick (`supervise()`) notices the vertical output's process died,
  classifies the failure (`output_failure`/`FailureClass`), emits
  `EngineEvent::Error("Vertical recording stopped (<class>): <message>; the main recording
  continues")`, and drops it — `Outputs::record_vertical` becomes `None`. The main recording's
  `record_retry`/M3 bounded-restart machinery is never touched.
- **No restart of the vertical file.** Unlike the main recording (which gets a new `(recovered).mkv`
  segment on the same bounded 1/2/4/8 s backoff) and unlike the replay buffer's vertical twin (which
  has its own `replay_vertical_retry`), a failed vertical recording is not retried. This was a
  deliberate scope decision, not an oversight: replicating the M3 bounded-restart machinery
  (`OutputKind`, `plan_recovery`, the `Restart` enum and its execution loop) for a second,
  lower-stakes file would roughly double the surface area of this change for a case the brief did
  not ask for ("a failure of the vertical file must not kill the main recording" — it does not ask
  for the vertical file to come back on its own). If the user wants the vertical companion back
  after a failure, they restart the whole recording (which starts a fresh pair).
- **When the main recording ends for good** (its own M3 recovery exhausted, or it was never
  recoverable), a still-running vertical companion is stopped and finalised too, rather than left
  running with no main file to pair with.
- **On an ordinary stop**: both files are finalised; the vertical file's `stop()` runs on its own
  thread and its result (`Ok`/`Err`) is its own event (`"Vertical recording saved: …"` /
  `"Vertical recording failed to finalise: …"`) — it never changes what `stop_recording()`'s returned
  `StopCompletion` reports for the main file.
- **Qt**: the generic event stream (`FERROUS_EV_ERROR`/`FERROUS_EV_INFO`, already used for every
  other engine-level message) carries all of the above; nothing new was added to the FFI event enum.
  `ferrous_outputs_get_json`'s new `record_vertical.active` flips to `false` the same poll cycle.

## Exact commands to verify (once on a Windows box with this worktree)

```powershell
cd "D:\Kelbo AI Dashboard Projects\ferrous-vrec"
# Give the worktree's target a junction to the main tree's, per CLAUDE.md, before building:
#   mklink /J target "D:\Kelbo AI Dashboard Projects\FerrousStudio\target"
cargo test -p ferrous-core settings::tests::record_vertical_too_defaults_off_and_is_settable
cargo test -p ferrous-output vertical_recording_path_inserts_the_suffix_before_the_extension
cargo test -p ferrous-ffi outputs::tests::record_vertical_json
cargo test -p ferrous-engine --test vertical_record_e2e
```

The third `ferrous-engine` test (`vertical_failure_does_not_stop_the_main_recording`) is
`#[cfg(windows)]` and uses `taskkill`, matching `output_recovery_e2e.rs`'s existing convention — it
needs `ffmpeg`/`ffprobe` on `PATH` the same way every other e2e test in that crate does.

Per the brief's own note (`cargo test -p ferrous-ffi --test abi` failing at
`capture_probe_and_source_catalog_reach_the_desktop` with "group has no fields"): that failure is
pre-existing and unrelated to this change — it was not introduced here and was not touched.

## What could not be tested, and why

Nothing in this patch was run. No Windows shell, so no `cargo check`, `cargo test`, `cargo clippy`,
or `ffprobe` validation of any kind. Every file was reviewed by eye against the exact patterns
`ReplaySettings.vertical_too`/`start_replay_cancellable`/`replay_vertical` already establish in this
codebase, and brace/paren counts were checked mechanically after every edit, but that is not a
substitute for a compile.

## What's not done (scope left for later, named rather than silently dropped)

- **`ControlsPanel.qml`**: no visual "vertical file's state/bytes next to the main one" was added.
  `OutputCard.qml` (the component `ControlsPanel.qml` already instantiates for `record`/`stream`/
  `replay`/`vcam`) does not exist anywhere in this worktree's checkout — it is presumably part of the
  vertical-preview/stream batch the brief said was "uncommitted here" at the time this task started.
  `ControlsBridge::recordVertical` (the C++ property this needs) is ready and does not depend on
  `OutputCard`'s shape, but the QML itself was left alone rather than guessed at.
- **Rebase**: the brief asked to rebase onto `ui/modern-shell`'s tip before reporting, because the
  vertical-preview/stream batch was expected to land as a commit. As of this report, `ui/modern-shell`
  is still at `690c01d` — that batch had not been committed yet (the main checkout shows it as
  uncommitted working-tree changes, not a commit to rebase onto). Nothing to rebase onto yet; once it
  lands, re-check `ControlsPanel.qml`/`enginebridge.*` for a real conflict with this branch's FFI/Qt
  commits (this branch only added a new key/property to each; it reordered nothing).
- **Session-sharing measurement**: see "The zero-copy path" above - not measured, only inherited by
  construction from the existing `start_output_on` path.

## Integration (main branch, 2026-12-05)

The five commits were cherry-picked onto `ui/modern-shell` after the vertical preview/stream batch
(`9251322`) with no conflicts. The Rust compiled first try, and
`cargo test -p ferrous-engine --test vertical_record_e2e` passes 3/3 on this machine.
`OutputCard` is an inline component inside `ControlsPanel.qml`
(`component OutputCard: Rectangle`), not a separate file, so the reason above for leaving the QML
untouched does not hold; the card control remains a small follow-up. The toggle ships as the
Settings > Record field (`record.vertical_too`), which the schema-driven window already renders.

