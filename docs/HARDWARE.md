# Tested hardware

What has really been run, and what hasn't. "Tested" means somebody used it on that hardware and it worked. One card
passing says nothing about another.

**The PCs so far:** a Ryzen 9 7950X3D with an RTX 4070 Ti SUPER and an HDR screen at 2560 × 1440 and 240 Hz, on Windows
11, and a second PC with an RTX 2070 SUPER that receives over Ferrous Link.

| Area | State | Notes |
|---|---|---|
| Drawing on the graphics card (Direct3D 12) | **Tested** | Both PCs, used daily |
| NVIDIA encoding, straight from the card | **Tested** | H.264 and HEVC on both PCs. AV1 needs an RTX 40 card or newer |
| Graphics card use with the preview on | **Tested** | Under 1 % in Task Manager on the RTX 4070 Ti SUPER |
| Game capture | **Tested** | Call of Duty |
| Smooth capture of a 240 Hz screen at 60 fps | **Tested** | On the RTX 4070 Ti SUPER, a 30 fps video recorded for over two minutes: Display Capture showed every one of its 3,500 pictures, and so did Display Capture (DXGI) in a separate run |
| Ferrous Link: JPEG, lossless and hardware | **Tested** | Between the two PCs. JPEG at 1440p60 with Call of Duty running: over 99 % new pictures for 105 seconds. H.264 at 1440p60 for 45 minutes with a game using the whole card: 58 new pictures a second on average |
| Ferrous Link into a vertical recording | **Tested** | JPEG at 1440p60, two minutes of a 30 fps video: 1 of 3,490 pictures missing. The sound was 10 to 50 ms behind the picture, and up to 80 ms for a few seconds |
| Display Capture on the RTX 2070 SUPER PC | **Tested** | Its picture used to stand still; fixed in 1.3.2 |
| HDR screen capture | Runs, picture not compared | Used on an HDR screen every day. Bright highlights haven't been measured against OBS |
| 4K60 recording and streaming, end to end | Untested | No 4K screen to try it on |
| Drawing with Vulkan | Untested | `WGPU_BACKEND=vulkan cargo run --release -p ferrous` |
| AMD graphics cards | Untested | Drawing, and encoding with AMF |
| Intel graphics cards | Untested | Drawing, and encoding with Quick Sync |
| AMD zero-copy encoding (AMF) | Not implemented | Goes through FFmpeg |
| Intel zero-copy encoding (Quick Sync) | Not implemented | Goes through FFmpeg |
| DirectX 12 Video and Vulkan Video encoders | Untested | |
| Windows 10 (1903 or newer) | Untested | The virtual camera needs Windows 11 |
| Laptops with two graphics chips | Untested | Which chip is picked, and whether capture uses the same one |
| **Update now** inside the app | Untested on a real release | Its install scripts are tested with stand-in programs on Windows |
| Virtual camera in another app | Untested | Windows 11 |
| Hotkeys and push to talk in a game | Untested | The 1.3.2 version, which leaves the keys to the game too |
| Rehearse with a real microphone, vertical | **Tested** | One run on the RTX 4070 Ti SUPER PC: 30 seconds, nothing missed, and the voice was clear when played back |
| Rehearse with a real webcam | Untested | Tested with made-up pictures |
| OBS plugin sources | Untested on Windows | Tried with the real OBS 30 on Linux |
| VST3 effects with their own window | Untested | |
| Screens with different scaling | Untested | |

## Adding a result

Tried one of these? [Open an issue](https://github.com/KelboLive/FerrousStudio/issues) or a pull request that changes the
row, with:

```
version:   1.3.2, or the commit
PC:        processor, graphics card and driver version, Windows version
tried:     what you clicked or ran
result:    worked, or what went wrong
```

Failures are as useful as successes. "The app hid that option on my PC" is worth reporting too, but it isn't a pass.

## For developers

Tests that compare the graphics card's picture with the processor's skip themselves on software adapters, which is what
the automatic checks have. They ask `is_software` in `crates/ferrous-render/src/gpu.rs`. On a PC with a
real card they run. If one fails, it saves both pictures in `target/test-artifacts/`.
