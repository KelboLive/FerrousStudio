# ferrous-mf-encode — implementation plan

**Status:** crate scaffold only (`crates/ferrous-mf-encode`), written on branch `feat/mf-encode` in
worktree `../ferrous-mf`, without a Windows build available to the agent that wrote it. Nothing here
has been through `cargo build`. This is the ordered list for whoever picks it up next with real
`cargo test -p ferrous-mf-encode` on `kelbosgamingpc` (RTX 4070 Ti SUPER + Ryzen X3D/RDNA2 iGPU).

Do not run `cargo build --workspace` in this worktree — only `-p ferrous-mf-encode` — so it doesn't
fight the vertical/a11y/other lanes' builds for the target lock (`crates/ferrous-nvenc`'s workspace
siblings are mid-edit elsewhere). Per `CLAUDE.md`, give this worktree's `target` a junction to the
main tree's `target`, not a copy — `mklink /J` is a Windows-only step this agent could not perform
from the Linux device bridge it ran in.

## 0. First: make it compile

1. `cargo check -p ferrous-mf-encode`. Expect failures — this is step 0, not a sign anything is
   wrong yet. The likely first issues, in the order they'll probably appear:
   - Wrong `windows` crate feature or constant name (every API used in `probe.rs`/`interop.rs` is
     named in a `TODO(verify)` comment next to its use; `cargo doc -p windows --open` or
     <https://microsoft.github.io/windows-docs-rs/doc/windows/> for the pinned 0.62 settles each).
   - `MFTEnumEx`'s actual generated signature (`probe.rs`'s biggest unknown — see its doc comment).
   - `IMFActivate::GetAllocatedString`'s exact return shape (PWSTR + length, or a wrapped `String`
     in this windows-rs version).
2. Fix forward from there; do not restructure the public API in `lib.rs` while doing this unless a
   constant genuinely can't exist the way it's typed (e.g. `GUID` vs. a windows-rs newtype) — the
   field shapes were chosen to match `ferrous_nvenc::Config`/`Sink`/`Packet` on purpose.
3. `cargo test -p ferrous-mf-encode` — the pure unit tests (`pts_frames_to_100ns`,
   `preferred_adapter`) should pass with no hardware once it compiles.

## 1. Probe, on the real rig

```
cargo test -p ferrous-mf-encode -- --ignored --nocapture probe::tests::prints_what_this_machine_has
```

Record the full output in `REPORT.md` under "Probe output". This answers req #26 ("enumerate
everything and pick by adapter, preferring a non-NVIDIA hardware MFT, and say which one you got on
this box") and req #1. Expected on this rig: the RDNA2 iGPU's AMD VCN encoder MFT, if the driver
exposes one for a headless/display-less iGPU the way it does on a desktop monitor-attached one —
this is genuinely unknown going in and is the first real finding. If `encoders` comes back empty,
req #26 and #1's "report that clearly and fall back" apply: that is a valid, documented outcome, not
a bug to work around.

## 2. Open the MFT against a specific device (`interop::MftSession::open`)

Write the `CoCreateInstance`/`IMFActivate::ActivateObject` + `MFCreateDXGIDeviceManager` +
`SetInputType`/`SetOutputType` sequence `open`'s doc comment names. Known open question: whether
this specific hardware MFT wants activation via `CoCreateInstance(clsid, ...)` or via
`IMFActivate::ActivateObject` on the `IMFActivate` the enumeration already holds — check both; MF's
own samples use `ActivateObject`, which also avoids re-deriving the CLSID and is probably the
safer default.

Test: open succeeds against the adapter `probe::Report::preferred_adapter` picked, fails cleanly
(an `Error`, not a panic) when asked for a codec/adapter combination that doesn't exist.

## 3. Submit pictures, prove zero-copy (`interop::MftSession::submit_picture`)

Implement the `MFCreateDXGISurfaceBuffer`/`ProcessInput`/`ProcessOutput` loop. Then: feed a
synthetic gradient (req: "a 10 s 1080p60 H.264 clip from a synthetic gradient"), write the packets
to an `.h264`/`.mp4`, and:

```powershell
ffprobe -v error -show_entries stream=codec_name,avg_frame_rate,nb_frames,duration -of default=nw=1 out.mp4
```

Confirm fps/frame count/duration match. Record which adapter encoded it (from step 1/2) in
`REPORT.md`. This is also where "did zero-copy input work" (the final report question) gets
answered — if the MFT rejects the DXGI surface buffer and this backend falls back to
`MFCreateMemoryBuffer` + a CPU copy, say so plainly; it is a valid, worse-case answer, not a failure
to hide.

## 4. Rate control (`interop::rate_control_attributes`)

Query `ICodecAPI::IsSupported` for `CODECAPI_AVEncCommonRateControlMode`'s CBR/quality/VBR values on
this MFT before mapping `Rate`'s variants onto them. Document in this file (not just a code comment)
which `Rate` variants this MFT actually accepts, and what happens to the ones it doesn't (reject
with `Error::Encoder`, per the crate's "document ... honestly" requirement — do not silently
substitute CBR for an unsupported VBR request or similar).

## 5. Failure handling

- MFT not found → already handled by `probe` returning an empty list; `Encoder::open` should surface
  that as `Error::Encoder`, not `Error::Device`.
- Device removed mid-stream → `ProcessInput`/`ProcessOutput` returning a DXGI device-removed HRESULT
  should map through `Error::windows`, already wired to `ErrorClass::Device`; confirm the actual
  HRESULT a yanked iGPU driver produces (unplugging/disabling a GPU mid-encode) matches the two this
  crate currently recognizes (`DXGI_ERROR_DEVICE_REMOVED`/`_RESET`) — add others here if not.
- Clean stop that doesn't hang → bound `stop_flush`'s drain loop (e.g. a few hundred `ProcessOutput`
  calls or a wall-clock timeout, whichever comes first) and log if it has to give up early.

## 6. Measurements (do not attempt before step 3 produces a validated clip)

```powershell
Get-Counter '\GPU Engine(pid_<pid>_luid_*_eng_*_engtype_*)\Utilization Percentage'
```

Compare the chosen adapter's 3D utilization against `ATTRIBUTION.md`'s NVENC baseline (10.9 %
avg/15.6 % peak) and the gaming GPU's 3D utilization during this encoder's run (expected ~0 %, per
the task brief). Then SSIM/VMAF at matched bitrate against the existing NVENC path on the same 60 s
clip — report the numbers; do not claim parity without them (req: "do not claim parity without
them").

## 7. Engine wiring (NOT this crate's job — for the owner, per the brief: "do not wire it into the
engine yet")

Once 1-6 are done, the hand-off is meant to be ~3-5 lines in `ferrous-engine::zero_copy_config` (or
wherever it constructs an encoder for an output), parallel to how it already chooses
`ferrous_nvenc::Config`: pick this backend when `probe::Report::preferred_adapter` finds a non-NVIDIA
hardware MFT and the user/setting asks for it, map `ferrous-engine`'s existing `Rate`/profile choices
onto this crate's `Config`, and map `ErrorClass` onto `ferrous_output::stats::FailureClass` so the
existing recovery/backoff path (`ferrous-output::recovery`) handles this backend's failures the same
way it handles NVENC's.

## Open questions this plan cannot answer without the hardware

- Does `kelbosgamingpc`'s RDNA2 iGPU actually expose a hardware H.264/HEVC encoder MFT when no
  display is attached to it? (Some AMD iGPU encode blocks are gated on the iGPU having an active
  display output; a headless iGPU on a discrete-GPU gaming PC is exactly the case that might fail.)
- Does that MFT accept a DXGI/D3D11 surface submitted from a *different* adapter's D3D12 compositor
  without a copy, or does cross-adapter sharing force a CPU round-trip regardless of what
  `MFCreateDXGISurfaceBuffer` claims to support? (`ATTRIBUTION.md` §3's cross-device cost is exactly
  this shape of problem, on the NVENC side.)
- What does this MFT's measured 3D/VideoEncode-equivalent engine cost actually look like, and on
  which `\GPU Engine(...)` counter — an iGPU's encode block may not even report under `engtype_3d`.
