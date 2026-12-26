# Supported configurations

**Written 2026-12-07**, with [`PRODUCT-DECISIONS.md`](PRODUCT-DECISIONS.md) #10/#11. This is the
honest matrix: one machine has run the Qt beta, every other row is a **claim** (a supported statement
with no direct run) or **untested** (we say nothing about it).

Read this with [`HARDWARE.md`](../../HARDWARE.md) (the classic app's rows) and
[`RELEASE-CHECKLIST.md`](RELEASE-CHECKLIST.md) §6.6 (the release gate). A row is only *Tested* when a
named artifact in the tree proves it; "it should work" is not a row.

## The machine that exists

| Field | Value | Source |
|---|---|---|
| CPU | AMD Ryzen 9 7950X3D (16C/32T, two L3 groups) | `PIPELINE-BUDGET.md:242` |
| GPU | NVIDIA GeForce RTX 4070 Ti SUPER, driver 32.0.16.2101, D3D12 | `PIPELINE-BUDGET.md:243,269` |
| OS | Windows 11 Pro 10.0.26200 | `PIPELINE-BUDGET.md:246`, `QT-INSTALLER.md:137` |
| Display | 2560×1440, 240 Hz, HDR panel; 2560×1392 at 100 % for UI captures | `CAPTURE-GPU-MATRIX.md:31`, `RELEASE-CHECKLIST.md:707` |
| Shell evidence | `--verify` **511 ticks / 0 failures / 643.2 s**, 223 assertions; installer install + uninstall exit 0 | `DOGFOOD-BUILD.md:19`, `QT-INSTALLER.md:134-213` |
| Packaged launch | staged folder, clean profile, render thread stopped after 496 frames, exit 0 | `QT-INSTALLER.md:173-194` |

A second PC exists (Ryzen 9 3900X + RTX 2070 SUPER) and the **classic egui** app has run on it
([`HARDWARE.md`](../../HARDWARE.md)); the **Qt beta has not** — see [`PRODUCT-DECISIONS.md`](PRODUCT-DECISIONS.md)
#11.

## Minimum and recommended

| | Minimum | Recommended | Tested |
|---|---|---|---|
| OS | Windows 10 **1903 (build 18362)**, x64 | Windows 11 22H2 or newer (build 22621+) | Windows 11 10.0.26200 only |
| Why that floor | Windows Graphics Capture (`crates/ferrous-capture/src/wgc.rs:1-2`) is the zero-copy capture path and starts at 1903; the compositor is D3D12 | The virtual camera (`MFCreateVirtualCamera`) needs build 22000, so on Windows 10 it is absent by design | — |
| GPU | A **DX12-capable** GPU (the compositor is D3D12) | NVIDIA RTX 40-series (AV1 encode) for the widest codec set; RTX 20-series or newer for H.264/HEVC NVENC | RTX 4070 Ti SUPER |
| GPU, no DX12 | Not supported as a GPU path; the CPU compositor is the fallback | — | CPU compositor is unit-tested against the GPU output on hardware, **not** on a CPU-only machine |
| Encoder | NVENC (H.264/HEVC) | NVENC on Ada for AV1 | H.264/HEVC/AV1 on the 4070 Ti SUPER |
| AMD AMF / Intel QSV | Runs through the **FFmpeg** encode path only; zero-copy AMF/QSV is not implemented | — | **Untested** — no AMD or Intel GPU has run this build |
| Display | 1920×1080 at 60 fps canvas | 2560×1440 at 60-240 Hz | 2560×1440, 240 Hz, HDR panel |
| HDR | SDR canvas; HDR sources are tone-mapped on the GPU | — | Tone-map cost measured; **picture quality unverified**; HDR/10-bit output is out of beta scope |
| RAM / disk | Not measured — do not quote a number | ~380 MB installed (377.0 MB measured), Setup 118.5 MB, zip 165.5 MB | measured sizes only; peak RAM is not in the tree |
| WebView2 | Needed only by the Browser dock (not bundled) | Evergreen runtime present | present on the test machine; the shell starts without it |
| OBS | Needed only by OBS plugin sources (`ferrous-obs-host.exe`) | OBS Studio 30-32 installed locally | fixture tests only; **real OBS untested** (KI-30) |
| Virtual camera | Windows 11 build 22000+, x64, Media Foundation consumers | Windows 11 Camera / Teams / a browser | registration proven under elevation; **a consumer app untested** |

The installer's own `MinVersion` is still `10.0.17763` (1809) in `installer/FerrousQt.iss:98`; raising
it to `10.0.18362` is decision #10 and is on the patch list, not applied in this docs lane. Until it
is, the installer will install on 1809, where the Windows Graphics Capture paths do not exist; whether
the DXGI path substitutes is untested.

## Tested / claimed / untested

Status meanings: **Tested** — a named log, report or checklist result exists for this build;
**Claimed** — we support the statement and print the caveat, but no direct run exists; **Untested** —
we make no claim and the row is owed.

| Area | Row | Status | Evidence / what is owed |
|---|---|---|---|
| OS | Windows 11 26200, x64 | Tested | `--verify`, installer, soak logs (`DOGFOOD-BUILD.md`, `QT-INSTALLER.md`) |
| OS | Windows 11 22H2/23H2 other builds | Claimed | same OS family; no second build has run |
| OS | Windows 10 1903-22H2 | Untested | install, launch, WGC capture, vcam task hidden, VC++ path (`RELEASE-CHECKLIST.md` §6.6) |
| OS | Windows 10 1809 or older | Not supported | below the WGC floor |
| GPU | NVIDIA RTX 4070 Ti SUPER (Ada) | Tested | verify/soak/package on this machine |
| GPU | NVIDIA RTX 2070 SUPER (Turing, no AV1) | Untested for this shell | the classic app runs on it; the Qt build and the two-machine pair are owed (#11) |
| GPU | NVIDIA Turing/Ampere/Pascal generally | Claimed (H.264/HEVC) | NVENC is the tested encoder path; generation-specific numbers are owed |
| GPU | AV1 encode | Tested on Ada only | codec selection exists (`crates/ferrous-nvenc/src/lib.rs:86-109`); Turing cannot encode it — never offer AV1 to a 2070S |
| GPU | AMD RDNA / RDNA2 / RDNA3 | Untested | launch, preview, WGC/DXGI, FFmpeg-AMF encode, device loss (`RELEASE-CHECKLIST.md` §6.6) |
| GPU | Intel Arc / iGPU (QSV) | Untested | same; CPU compositor fallback |
| GPU | Vulkan compositor | Untested | `HARDWARE.md`: unverified |
| GPU | Hybrid laptop (iGPU + dGPU) | Untested | which adapter is picked; capture/compositing share it |
| CPU | Ryzen 9 7950X3D | Tested | X3D placement is exercised (`GUIDE.md` §8) |
| CPU | Ryzen 9 3900X (Link receiver + encoder) | Untested | #11; CPU JPEG decode at 1080p/4K is the risk |
| CPU | Intel / older AMD | Untested | no claim; the CPU compositor fallback is the only path |
| Capture | WGC display capture | Claimed (engine), Untested (Qt) | cost measured in `CAPTURE-GPU-MATRIX.md`; no Qt capture CSV yet |
| Capture | WGC window / game capture | Claimed (engine), Untested (Qt) | game capture tested in the classic app (Call of Duty); Qt row owed |
| Capture | DXGI display capture (raw, immediate release) | Claimed (engine) | measured 60/s published, 0 timeouts at 1440p60 (`CAPTURE-GPU-MATRIX.md:107-111`); not run from the Qt shell |
| Capture | Camera (Media Foundation video device) | Untested | enumerate, capture, hot-unplug |
| Capture | Audio: mic + desktop | Tested (soak) | the default soak scene records audio; device switch/hot-plug untested |
| Capture | HDR source → SDR canvas | Claimed (cost only) | tone-map measured; highlights/SDR white unverified |
| Output | NVENC H.264/HEVC zero-copy record/stream | Tested | classic app on both PCs; Qt soak records on this machine |
| Output | NVENC AV1 | Tested on Ada | 4070 Ti SUPER |
| Output | AMD AMF / Intel QSV encode | Untested | FFmpeg path only; not a hardware claim |
| Output | 4K canvas (3840×2160) | Claimed (compose only) | `render_bench` `4k` scene, pipeline budget; **no 4K display, no end-to-end 4K capture/record** |
| Output | 4K60 recording/stream end to end | Untested | no 4K panel to validate against |
| Output | Vertical 9:16 canvas | Tested (engine cost) | `GPU-BUDGET.md` vertical row; 1080×1920 at 30 fps |
| Display | Mixed DPI, two monitors | Untested | KI-21; no monitor pair, no DPI log capture |
| Display | 125/150/200 % scaling, single monitor | Partial | captures at 1366×768 in `RELEASE-CHECKLIST.md` §6.5, with clipping documented |
| Display | 4K at 100 % | Untested | not measurable on this machine (`RELEASE-CHECKLIST.md` §6.5) |
| Runtime | Link one host (loopback) | Tested | 2-minute loopback soak |
| Runtime | Link two PCs | Untested | `RELEASE-CHECKLIST.md` §6.6; #11 |
| Runtime | Live RTMP service (Twitch/YouTube) | Untested | only loopback ingest is proven; #12 |
| Runtime | Virtual camera consumer app | Untested | registration proven; no MF consumer opened it |
| Runtime | OBS plugin host, real OBS 30-32 | Untested | fixtures only (KI-30) |
| Runtime | VST3 real plugin | Untested | test bundle only |
| Runtime | Studio Mode on GPU | Partial | smoke/capture only; live `gpu-probe` series owed |
| Runtime | Program projector on a second display | Untested | open/close only in verify |
| Runtime | Accessibility (NVDA/Narrator) | Untested | a11y tree 140 stops / 0 unnamed; screen-reader run owed |

## What we will not claim

Until a row above has evidence, the release notes, README and any support answer must not say:

- "runs on AMD/Intel GPUs" — no AMD or Intel GPU has run this build;
- "AMD AMF / Intel Quick Sync" as if it were the zero-copy path — it is FFmpeg;
- "4K60 recording/streaming" — the canvas is measured, the capture/record path is not;
- "HDR" — the tone-map runs, the picture is unverified, and HDR output is out of scope;
- "works on Windows 10" — the floor is designed for 1903 but nothing has run on it;
- "TikTok streaming" without #12; a loopback or a local RTMP server does not count;
- "AV1 anywhere" — only on Ada, never on the 2070S.

## How a row becomes Tested

Same contract as [`HARDWARE.md`](../../HARDWARE.md) §"Recording a result": commit, host (CPU/GPU/driver,
Windows build), exact command or UI steps, observed result, and whether it was a pass, a capability
skip (no adapter/feature) or a failure. A skip is not a pass. Attach the log or report next to the
row and move the status in the same change.

## Owed first (in order of what a release needs)

1. **Windows 10 1903+ install/launch** — decides whether the floor is real (#10).
2. **Clean-VM, non-elevated per-user install** with the vcam task opt-in and the uninstall dialog
   (#7) — `QT-INSTALLER.md` (removed with the Qt shell) §"What a clean VM must still prove".
3. **Two-machine Link + NVENC on the 3900X/2070S** (#11).
4. **One 10-minute real-service ingest** (#12).
5. **4K end to end**, mixed DPI, HDR picture quality, AMD/Intel GPU — in that order of user impact.
