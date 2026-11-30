# Hardware validation

Some paths in Ferrous Studio only mean something on a real GPU, camera or OBS install. This is the
checklist for them and the record of what has actually been run.

Each result needs: the commit, the host (CPU/GPU/driver, Windows build), the exact command or UI
steps, and the observed result. A pass on one vendor does not cover another; add a row per machine.

## Status

| Area | State | Notes |
|---|---|---|
| GPU compositor, D3D12 | **Tested** | RTX 4070 Ti SUPER (gaming PC) and RTX 2070 SUPER (streaming PC), used daily |
| GPU compositor, Vulkan | Unverified | `WGPU_BACKEND=vulkan cargo run --release -p ferrous` |
| Zero-copy NVENC recording/streaming/replay | **Tested** | Both PCs above, H.264/HEVC/AV1 |
| Hardware Link (NVENC) | **Tested** | Two-PC setup above |
| Link JPEG / lossless+alpha | **Tested** | Two-PC setup above |
| Game capture (Windows Graphics Capture, no injection) | **Tested** | Call of Duty on the gaming PC |
| HDR capture and tone-mapping | Unverified | Needs an HDR display; check highlights and SDR white level |
| Virtual camera (Media Foundation source) | Unverified | Windows 11 only; run `regsvr32 ferrous_vcam.dll` as admin, then open the camera in an app |
| OBS plugin bridge / `ferrous-obs-host` | Unverified | Needs an OBS Studio install with `obs.dll`; the e2e test skips without it |
| VST3 effect editor window | Unverified | Load a VST3 in a filter and open its own editor |
| D3D12 Video encoder (`hevc_d3d12va`, …) | Unverified | Any GPU whose driver exposes it; compare picture and speed with NVENC/AMF/QSV |
| Vulkan Video encoder (`av1_vulkan`, …) | Unverified | Needs a Vulkan driver with video encode |
| AMD zero-copy encoding (AMF) | Not implemented | Uses the FFmpeg path for now |
| Intel zero-copy encoding (Quick Sync) | Not implemented | Uses the FFmpeg path for now |
| Windows 10 1809–21H2 | Unverified | Installer and capture; the virtual camera requires Windows 11 |
| Hybrid laptops (iGPU + dGPU) | Unverified | Check which adapter is picked and whether capture/compositing share it |

## Recording a result

Put the evidence next to the row, or in the pull request that changes the state:

```
commit:    <sha>
host:      CPU, GPU + driver version, Windows build
adapter:   <name reported by Settings → Stats / the log line "GPU compositor: ...">
command:   <exact command or UI steps>
result:    pass / fail + first mismatch or diagnostic
kind:      hardware pass, capability skip (no adapter/feature), or failure
```

A skip is not a pass. The GPU tests in CI run on WARP (software) and are skipped there by design;
they only run on a machine with a hardware adapter. When a GPU-vs-CPU comparison fails on hardware,
the test names the adapter in the assertion and writes both frames to `target/test-artifacts/`
(`<test>-gpu.png` and `<test>-cpu.png`) so the difference can be inspected.

## Software adapters

`cargo test --workspace` skips the GPU compositor tests when the adapter is software (WARP,
llvmpipe): they compare GPU output against the CPU compositor and WARP has crashed the hosted runner
when many compositors were built at once. On a machine with a hardware GPU they run normally. To
exercise the GPU tests on a software adapter anyway, the skip is at
`crates/ferrous-render/src/gpu.rs` (`software_test_environment`); do not remove it for CI.
