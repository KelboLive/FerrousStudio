# ffdecode (skeleton — not built, not wired into anything)

Phase 2 scaffold for `docs/archive/wip/ffmpeg-gpu/DESIGN.md` (B7, second half). This is a **source
skeleton**, not a buildable target: there is no real `CMakeLists.txt` here, only the sketch inside
`DESIGN.md`, per the task brief's own instruction ("do not invent a build system beyond a documented
CMake sketch in DESIGN.md... It must compile in CI only after the build plan is agreed").

Nothing in this folder links against real FFmpeg or D3D11 headers. Every call into either library is
isolated in `src/interop.cpp`/`src/interop.h` and is a stub that returns `Unsupported` with a
`TODO(verify)` comment naming the exact function and a Microsoft Learn/FFmpeg doc URL — never a
best-guess implementation of a signature this agent could not check against a compiler (no Windows
shell, no FFmpeg dev headers available here; see `docs/archive/wip/ffmpeg-gpu/REPORT.md`).

What's here:

- `src/protocol.h`/`src/protocol.cpp` — the wire shapes from `crates/ferrous-ffgpu/src/protocol.rs`,
  transcribed by hand (not generated) so the two sides can be reviewed side by side; this is the one
  place a future change must keep in sync manually until/unless a codegen step is worth adding.
- `src/interop.h`/`src/interop.cpp` — every FFmpeg/D3D11 call, stubbed (see above).
- `src/main.cpp` — the control-loop skeleton: read a line from stdin, dispatch, write a line to
  stdout. The JSON parsing itself is also a stub (`TODO(verify)`): this skeleton does not pick a C++
  JSON library, since that is itself a build-plan decision for the owner (nlohmann::json header-only
  is the obvious candidate given this project already has no other C++ dependency to match against,
  but it is not assumed here).

What's explicitly not here: anything that opens a real file, a real D3D11 device, or writes a real
shared handle. Every one of those is `tools/ffdecode`'s adoption step, after the owner's build/
licensing sign-off `DESIGN.md` asks for.
