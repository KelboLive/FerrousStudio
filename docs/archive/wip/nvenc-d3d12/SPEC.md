# SPEC — NVENC D3D12 input path, exact call sequence

**Status:** read-only research, 2026-12-05, branch `ui/modern-shell`. No `cargo`, `cmake`, `git` or
`ferrous_qt.exe` was run; nothing was built. Every binding reference is to
`crates/ferrous-nvenc/src/sys.rs` as it is now (generated from `nvEncodeAPI.h` **13.1**:
`NVENCAPI_MAJOR_VERSION = 13`, `MINOR = 1`, `sys.rs:507-509`). External facts are from the 13.1
header, the 13.0 programming guide and the SDK 13.x `NvEncoderD3D12.cpp` sample; each is quoted at
the point it is used.

**Purpose.** Give the spike author a compile-ready sequence: which struct, which field, which value,
and which fields must be non-zero. It also answers the one question the repo has already paid for
once — can two sessions share a device — for D3D12.

---

## 0. Corrections to the plan of record (read this first)

`docs/archive/wip/gpu/PIPELINE-OPTIONS.md:44` says the register call takes
`NV_ENC_REGISTER_RESOURCE_PARAMS_D3D12` with `pInputFencePoint`/`pOutputFencePoint`. **That struct
does not exist in SDK 13.1 and is not in our bindings.** The 13.1 header has:

| what the brief claims | what 13.1 actually has | binding |
|---|---|---|
| `NV_ENC_REGISTER_RESOURCE_PARAMS_D3D12` (a params wrapper) | nothing — the fence pointer is a **field of `NV_ENC_REGISTER_RESOURCE` itself** | `pInputFencePoint: *mut NV_ENC_FENCE_POINT_D3D12`, `sys.rs:9381` |
| `…::pOutputFencePoint` on registration | nothing — registration has **only an input** fence point; the *output* fence point lives in `NV_ENC_OUTPUT_RESOURCE_D3D12` and is supplied at **encode** time | `outputFencePoint`, `sys.rs:9363` |
| `NV_ENC_PIC_PARAMS::outputBuffer` (guide §4.3 wording) | the field is `outputBitstream` (`NV_ENC_OUTPUT_PTR`); for D3D12 it carries a **pointer to `NV_ENC_OUTPUT_RESOURCE_D3D12`** | `sys.rs:8836`, header comment at `_NV_ENC_OUTPUT_RESOURCE_D3D12` |
| `_NV_ENC_REGISTER_RESOURCE_PARAMS_D3D12` "around line 9352" | line 9352 is `_NV_ENC_INPUT_RESOURCE_D3D12::inputFencePoint` | `sys.rs:9346-9356` |

The guide §4.1.3 text is the source of the confusion (it names a wrapper struct that the header
does not declare, and a `pOutputFencePoint` that registration does not accept). The header comments
and the sample are the authority; this document follows them.

The struct also changed shape *within* API 12/13: `chromaOffsetIn[2]` sits between `pInputFencePoint`
and `reserved1` in our copy (`sys.rs:9382-9384`, header 13.1 line 2878). A register struct built
against an older header will be rejected or silently misread — always construct from `sys::*`.

---

## 1. Session creation

`NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS` (`sys.rs:9522-9533`) — `deviceType` is
`NV_ENC_DEVICE_TYPE_DIRECTX` for **both** D3D11 and D3D12; there is no separate D3D12 device type.

```rust
// sys.rs:798-802 – the enum has exactly three values
// DIRECTX = 0, CUDA = 1, OPENGL = 2
let mut p: NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS = std::mem::zeroed();
p.version   = struct_ver(1);      // NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER (no |1<<31)
p.deviceType = _NV_ENC_DEVICE_TYPE_NV_ENC_DEVICE_TYPE_DIRECTX;   // 0
p.device     = device.as_raw();   // *mut c_void: the ID3D12Device's IUnknown*, NOT a queue,
                                  // NOT an ID3D12CommandQueue, NOT a shared handle
p.apiVersion = NVENCAPI_VERSION;  // 16777229 for 13.1, sys.rs:509
```

Guide §3.1.1.4, verbatim: *"The client should pass a pointer to `IUnknown` interface of the created
device (typecast to `void *`) as `NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS::device`, and set
`…::deviceType` to `NV_ENC_DEVICE_TYPE_DIRECTX`. Use of DirectX 12 devices is supported only on
Windows 10 20H1 and later."*

`Api::open` (`lib.rs:569-587`) already does exactly this and its doc-comment even says "Direct3D 12
device"; `Session::open` in `encoder.rs:462-475` is the same five lines. **No change is needed to
open on a D3D12 device.**

### 1.1 The one initialize field that differs from our D3D11 path

`NV_ENC_INITIALIZE_PARAMS::bufferFormat` (`sys.rs:7067`) is documented
*"Input buffer format. Used only when DX12 interface type is used"* (header line 2300). Our D3D11
path leaves it zero (`encoder.rs:596-613`); the SDK's DX12 wrapper sets it
(`NvEncoder.cpp`, `CreateDefaultEncoderParams`: `if (m_bIsDX12Encode) pIntializeParams->bufferFormat
= m_eBufferFormat;`).

```rust
let mut init: NV_ENC_INITIALIZE_PARAMS = std::mem::zeroed();
init.version = struct_ver(7) | (1 << 31);   // encoder.rs:597, NV_ENC_INITIALIZE_PARAMS_VER
// … unchanged: encodeGUID, presetGUID, encodeWidth/Height, dar, frameRate, maxEncode{Width,Height},
//   enableEncodeAsync = 0, enablePTD = 1, encodeConfig = &mut c, tuningInfo
init.bufferFormat = _NV_ENC_BUFFER_FORMAT_NV_ENC_BUFFER_FORMAT_NV12;   // ← NEW for D3D12
```

Everything else in `Session::initialize` (`encoder.rs:492-620`) is format-agnostic and can be reused
verbatim: `nvEncGetEncodePresetConfigEx` → mutate `pc.presetCfg` → `nvEncInitializeEncoder`.

Async mode: stay synchronous (`enableEncodeAsync = 0`). The SDK's DX12 path *does not register
completion events at all* (`NvEncoder.cpp:CreateEncoder`: `if (!m_bIsDX12Encode) nvEncRegisterAsyncEvent(...)`),
so async D3D12 would need the fence/`doNotWait` protocol instead of events. Not part of this spike.

---

## 2. Input texture

Required `D3D12_RESOURCE_DESC` for an NV12 input, from the SDK sample
(`NvEncoderD3D12::AllocateInputBuffers`) and guide §4.1.3:

| field | value | note |
|---|---|---|
| heap `Type` | `D3D12_HEAP_TYPE_DEFAULT` | guide: *"Input buffer should be created … specifying D3D12_HEAP_PROPERTIES::Type = D3D12_HEAP_TYPE_DEFAULT"*. **Not** UPLOAD, not READBACK |
| `Dimension` | `D3D12_RESOURCE_DIMENSION_TEXTURE2D` | |
| `Format` | `DXGI_FORMAT_NV12` | P010 → `DXGI_FORMAT_P010` |
| `Width`, `Height` | exactly the encode size (`encodeWidth`/`encodeHeight`) | sample uses `GetMaxEncodeWidth()/GetMaxEncodeHeight()`; our ring creates at output size, so pass the ring's `key.output` |
| `Alignment` | `0` (driver default, 64 KiB) | |
| `DepthOrArraySize` | `1` | `subResourceIndex` must be 0 at registration |
| `MipLevels` | `1` | no mips, no array |
| `SampleDesc` | `{ Count: 1, Quality: 0 }` | no MSAA |
| `Layout` | `D3D12_TEXTURE_LAYOUT_UNKNOWN` | row-major is for buffers |
| `Flags` | `D3D12_RESOURCE_FLAG_NONE` | the sample's value. `ALLOW_RENDER_TARGET` is only needed if the compositor renders into it (a later, `GPU-BUDGET.md`-gated question); `ALLOW_SIMULTANEOUS_ACCESS`, sparse and reserved resources are not acceptable |
| initial state | `D3D12_RESOURCE_STATE_COMMON` | sample passes `D3D12_RESOURCE_STATE_COMMON`; return to `COMMON` before NVENC reads it |

**Alignment rules that actually matter.** There is no 256/64-pixel alignment on the *texture*:
NV12 needs an even width and height (chroma is `w/2 × h/2`), which `encoder_input_size`
(`ferrous-output/src/lib.rs:255-257`) already guarantees and `ensure_nv12` refuses otherwise
(`gpu.rs:4662-4664`). The 256-byte `D3D12_TEXTURE_DATA_PITCH_ALIGNMENT` applies to the **upload
buffer's RowPitch**, not the texture. Register with the *pixel* width/height.

The texture must be on the **same adapter** as the device the session was opened on, and it must
stay alive until `nvEncUnregisterResource`. `NV_ENC_REGISTER_RESOURCE::pitch` must be **0** for
`resourceType = DIRECTX` (header line 2850-2851).

### 2.1 What P010 changes

Only the format triple, nothing structural:

| | NV12 | P010 (`NV_ENC_BUFFER_FORMAT_YUV420_10BIT`, `sys.rs:609` = `0x10000`) |
|---|---|---|
| `D3D12_RESOURCE_DESC::Format` | `DXGI_FORMAT_NV12` | `DXGI_FORMAT_P010` |
| register/init/pic `bufferFormat` | `…_NV12` (`sys.rs:605` = 1) | `…_YUV420_10BIT` |
| upload RowPitch (bytes/row) | `align(w, 256)` | `align(2*w, 256)`; chroma plane rows `2*(w/2)` = `w` bytes |
| codec config | — | `hevcConfig.inputBitDepth = outputBitDepth = NV_ENC_BIT_DEPTH_10` (sample does this in `CreateDefaultEncoderParams`); AV1 likewise via `av1Config.inputBitDepth`. **H.264 has no 10-bit input** (`NvEncoder.cpp` throws `NV_ENC_ERR_INVALID_PARAM`) |
| fences / structs / PIC_PARAMS | identical | identical |

Keep the D3D12 spike NV12-only; P010 is a variant keyed by `ConversionFormat` (`fabric.rs:121-168`),
not a different code path.

---

## 3. Registration

Two registrations per frame slot: the input texture and the bitstream readback buffer. Both go
through `NvEncRegisterResource` → `NvEncMapInputResource`; the mapped pointer is what the encode
sees.

### 3.1 Input registration

```rust
// Fence point supplied at registration. [in] only: it must live for the duration of this call.
let mut reg_fence = NV_ENC_FENCE_POINT_D3D12 {
    version: struct_ver(1),                 // NV_ENC_FENCE_POINT_D3D12_VER, sys.rs:9345/9208
    reserved: 0,
    pFence: input_fence.as_raw(),           // ID3D12Fence*, created D3D12_FENCE_FLAG_NONE
    waitValue: copy_fence_value,            // the value my upload copy already signalled
    signalValue: reg_signal_value,          // = previous value + 1
    bWait: 0, bSignal: 0,                   // set below via the bitfield setters
    reserved1: [0; 7],
};
reg_fence.set_bWait(1);
reg_fence.set_bSignal(1);

let mut r: NV_ENC_REGISTER_RESOURCE = std::mem::zeroed();
r.version           = struct_ver(5);        // NV_ENC_REGISTER_RESOURCE_VER — must be 5
r.resourceType      = _NV_ENC_INPUT_RESOURCE_TYPE_NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX; // 0
r.width             = w;                    // pixels
r.height            = h;                    // pixels
r.pitch             = 0;                    // MUST be 0 for DIRECTX
r.subResourceIndex  = 0;
r.resourceToRegister = texture.as_raw();    // ID3D12Resource* — the real resource, not a view
r.bufferFormat      = _NV_ENC_BUFFER_FORMAT_NV_ENC_BUFFER_FORMAT_NV12;
r.bufferUsage       = _NV_ENC_BUFFER_USAGE_NV_ENC_INPUT_IMAGE;   // 0, sys.rs:792
r.pInputFencePoint  = &mut reg_fence;       // sys.rs:9381 — the ONLY D3D12 field on this struct
// chromaOffset/chromaOffsetIn: 0 (output-recon / CUVID only). reserved1/reserved2: 0/null.

check("register input", f.nvEncRegisterResource(enc, &mut r))?;
let registered = r.registeredResource;
```

Then **map** it (the header comment on `NV_ENC_INPUT_RESOURCE_D3D12::pInputBuffer` is explicit:
*"Client must use a pointer obtained from `NvEncMapInputResource()` in
`NV_ENC_MAP_INPUT_RESOURCE::mappedResource`"*, header lines 2809-2810, and the sample does exactly
that in `NvEncoder::MapResources`):

```rust
let mut m: NV_ENC_MAP_INPUT_RESOURCE = std::mem::zeroed();
m.version = struct_ver(4);                  // NV_ENC_MAP_INPUT_RESOURCE_VER
m.registeredResource = registered;
m.subResourceIndex = 0;                     // NV12 has 2 planes; the resource is registered whole
check("map input", f.nvEncMapInputResource(enc, &mut m))?;
let mapped_input = m.mappedResource;        // NV_ENC_INPUT_PTR
// m.mappedBufferFmt is the driver's format — use it for PIC_PARAMS::bufferFmt, as the
// D3D11 code does (encoder.rs:1096, :1104-1107)
```

Guide §4.1.2 survives from D3D11, with one D3D12 caveat: *"For D3D12 interface type, this function
[NvEncMapInputResource] does not provide synchronization guarantee"* (header line 4151). The fence
protocol below is what replaces the implicit guarantee.

### 3.2 Output registration (bitstream buffer)

Guide §4.1.3: *"Output buffer should be created … `D3D12_HEAP_TYPE_READBACK` and
`D3D12_RESOURCE_DESC::Dimension = D3D12_RESOURCE_DIMENSION_BUFFER` … recommended size = 2 × Input
YUV buffer size in bytes."*

```
heap Type        = D3D12_HEAP_TYPE_READBACK
Dimension        = D3D12_RESOURCE_DIMENSION_BUFFER
Width            = out_bytes          // 2 * (w * (h + h/2)), rounded up to 4
Height           = 1
DepthOrArraySize = 1, MipLevels = 1, Format = DXGI_FORMAT_UNKNOWN
SampleDesc       = {1, 0}
Layout           = D3D12_TEXTURE_LAYOUT_ROW_MAJOR
Flags            = D3D12_RESOURCE_FLAG_NONE
initial state    = D3D12_RESOURCE_STATE_COPY_DEST   // leave it there; no barrier ever
```

Register with `width = out_bytes`, `height = 1`, `pitch = 0`, `bufferFormat =
NV_ENC_BUFFER_FORMAT_U8` (`sys.rs:616`), `bufferUsage = NV_ENC_OUTPUT_BITSTREAM` (`sys.rs:794` = 2),
and **`pInputFencePoint = null`** — there is nothing to wait for; this buffer is only written by
NVENC, and the wait happens on its output fence point at encode time. Map it with the same
`NV_ENC_MAP_INPUT_RESOURCE` call (the D3D12 sample maps the bitstream buffer too, see
`NvEncoderD3D12::MapResources`).

### 3.3 Fence semantics (the part that has no D3D11 analogue)

| point | who waits | who signals | meaning |
|---|---|---|---|
| `NV_ENC_REGISTER_RESOURCE::pInputFencePoint` | NVENC, before it starts the registration operation on `resourceToRegister` | NVENC, when that operation is complete | *"The fence … and waitValue will be used to do GPU wait before starting GPU operation, if bWait is set. The fence … and signalValue will be used to do GPU signal when GPU operation finishes, if bSignal is set."* (header 2867-2873). The sample CPU-waits on `signalValue` after every register (`CPUWaitForFencePoint`), so **do the same**: after `nvEncRegisterResource` returns, wait until `input_fence >= reg_signal_value` before registering the next thing or recording work. |
| `NV_ENC_INPUT_RESOURCE_D3D12::inputFencePoint` | NVENC, before it reads the input texture | nobody, in the sample (`bSignal` left 0) | *"NVENC engine waits until `NV_ENC_INPUT_RESOURCE_D3D12::inputFencePoint` is reached before starting processing of input buffer"* (guide §4.3). `waitValue` = the value your copy into the texture signalled. This replaces D3D11's implicit "the immediate context ordered it". |
| `NV_ENC_OUTPUT_RESOURCE_D3D12::outputFencePoint` | nobody, in the sample (`bWait` 0) | NVENC, when the bitstream is in the readback buffer | *"NVENC engine signal the `NV_ENC_OUTPUT_RESOURCE_D3D12::outputFencePoint` when processing of the resource is completed so that other engines which need to use these input and output resources can start processing"* (guide §4.3). This is the only "encoder is done with the picture" signal a ring can key on. |
| registration's `bSignal` on the **input** resource | — | NVENC | header says `inputFencePoint` is "fence and corresponding fence values to do GPU wait **and signal**", but the sample never sets `bSignal` at encode. **Open question for the spike (§6 step 12):** if `inputFencePoint.bSignal = 1` reliably fires when NVENC has finished reading the texture, `fabric.rs`'s per-slot `refs`/release could be driven by the device instead of by packet collection. Test it, do not assume it. |

Note there is **no** output fence point on registration (see §0). Any design that needs "NVENC has
the input" must put the signal on the encode-time input fence point or wait for the output.

---

## 4. Encode

`NV_ENC_PIC_PARAMS` (`sys.rs:8824-8859`). For D3D12, `inputBuffer` and `outputBitstream` are
**pointers to the D3D12 wrapper structs**, not raw mapped handles:

```rust
let mut input_res = NV_ENC_INPUT_RESOURCE_D3D12 {
    version: struct_ver(1),            // NV_ENC_INPUT_RESOURCE_D3D12_VER
    reserved: 0,
    pInputBuffer: mapped_input,        // from NvEncMapInputResource
    inputFencePoint: NV_ENC_FENCE_POINT_D3D12 {
        version: struct_ver(1),
        reserved: 0,
        pFence: input_fence.as_raw(),
        waitValue: copy_fence_value,   // the copy that filled this texture
        signalValue: 0,
        bWait: 0, bSignal: 0,          // set_bWait(1) — bSignal per §3.3
        reserved1: [0; 7],
    },
    reserved1: [0; 16],
    reserved2: [std::ptr::null_mut(); 16],
};
input_res.inputFencePoint.set_bWait(1);

let mut output_res = NV_ENC_OUTPUT_RESOURCE_D3D12 {
    version: struct_ver(1),            // NV_ENC_OUTPUT_RESOURCE_D3D12_VER
    reserved: 0,
    pOutputBuffer: mapped_output,      // from NvEncMapInputResource of the readback buffer
    outputFencePoint: NV_ENC_FENCE_POINT_D3D12 {
        version: struct_ver(1),
        reserved: 0,
        pFence: output_fence.as_raw(),
        waitValue: 0,
        signalValue: out_signal_value, // monotonically increasing, one per submission
        bWait: 0, bSignal: 0,
        reserved1: [0; 7],
    },
    reserved1: [0; 16],
    reserved2: [std::ptr::null_mut(); 16],
};
output_res.outputFencePoint.set_bSignal(1);

let mut p: NV_ENC_PIC_PARAMS = std::mem::zeroed();
p.version       = struct_ver(7) | (1 << 31);   // NV_ENC_PIC_PARAMS_VER
p.inputWidth    = w;
p.inputHeight   = h;
p.inputPitch    = w;                           // bytes; "if not known, set to inputWidth"
p.inputBuffer   = &mut input_res  as *mut _ as NV_ENC_INPUT_PTR;   // ← pointer to the wrapper
p.outputBitstream = &mut output_res as *mut _ as NV_ENC_OUTPUT_PTR; // ← pointer to the wrapper
p.bufferFmt     = mapped_buffer_fmt;           // NV12 (1) for this spike
p.pictureStruct = _NV_ENC_PIC_STRUCT_NV_ENC_PIC_STRUCT_FRAME;      // 1, sys.rs:569
p.frameIdx      = 0;                           // 0,1,2… monotonic (header line 2585: required with
                                               // look-ahead / UHQ tuning; note the D3D11 path
                                               // sets it to `pts`, encoder.rs:1127)
p.inputTimeStamp = pts;
p.encodePicFlags = _NV_ENC_PIC_FLAGS_NV_ENC_PIC_FLAG_FORCEIDR;     // frame 0 only, sys.rs:716
p.completionEvent = std::ptr::null_mut();      // no events on the DX12 path
```

`nvEncEncodePicture` may legitimately return `NV_ENC_SUCCESS` **or**
`NV_ENC_ERR_NEED_MORE_INPUT` (look-ahead/B-frames hold the packet back); treat both as success, as
`encoder.rs:1133-1137` does.

### 4.1 Bitstream retrieval

- `NV_ENC_PIC_PARAMS::outputBitstream` and `NV_ENC_LOCK_BITSTREAM::outputBitstream` must be **the
  same `NV_ENC_OUTPUT_RESOURCE_D3D12*`** (header comment on the struct: *"`NV_ENC_PIC_PARAMS::outputBitstream`
  and `NV_ENC_LOCK_BITSTREAM::outputBitstream` must be a pointer to a struct of this type"*).
- Do **not** call `nvEncCreateBitstreamBuffer` on the D3D12 path (`NvEncoder.cpp` skips
  `InitializeBitstreamBuffer` when `m_bIsDX12Encode`).

```rust
let mut l: NV_ENC_LOCK_BITSTREAM = std::mem::zeroed();
l.version = struct_ver(2) | (1 << 31);                  // NV_ENC_LOCK_BITSTREAM_VER
l.outputBitstream = &mut output_res as *mut _ as *mut c_void;
l.set_doNotWait(0);                                     // blocks until the picture is done (sync mode)
check("lock bitstream", f.nvEncLockBitstream(enc, &mut l))?;
let data = std::slice::from_raw_parts(
    l.bitstreamBufferPtr as *const u8, l.bitstreamSizeInBytes as usize);
// l.pictureType should be NV_ENC_PIC_TYPE_IDR (3) for frame 0
check("unlock bitstream", f.nvEncUnlockBitstream(enc, l.outputBitstream))?;
```

`NV_ENC_LOCK_BITSTREAM::doNotWait` is a bitfield in our bindings (`sys.rs:8884`,
`set_doNotWait`, `:8922-8926`), so it must be set with the setter, not by struct field.

---

## 5. Two sessions on one D3D12 device

### 5.1 What the documentation says

**Nothing.** I searched the 13.1 header and the 13.0 guide for any statement about multiple sessions
per device. The only related statements are:

- guide §6.3: *"On Windows, when encode device type is DirectX, calling DXGI APIs like
  `IDXGIOutputDuplication::AcquireNextFrame` from the primary thread and
  `NvEncLockBitstream`/`NvEncUnlockBitstream` from secondary thread, can lead to suboptimal or
  undefined behavior. This is because `NvEncLockBitstream` can internally use the application's
  DirectX device."*
- header: `NvEncGetSequenceParams`/`…Ex` *"must be called from the same thread which is being used to
  call `NvEncEncodePicture`"* (lines 4014, 4053) — per session thread affinity, nothing about devices.
- `NV_ENC_ERR_INVALID_DEVICE` (4, `sys.rs:690`) is a documented return of
  `NvEncOpenEncodeSessionEx` (header line 4295); the docs do not say when it fires beyond that.

So the same-device question for D3D12 is **not answered by the docs: it must be tested.**

### 5.2 Why the D3D11 result does not transfer

`fabric.rs:23-28` records the measured D3D11 behaviour: one thread per device, two sessions on one
device → `NV_ENC_ERR_INVALID_DEVICE` from `nvEncLockBitstream`. The mechanism is the one the guide
quotes above: on D3D11, `LockBitstream` uses **the application's** immediate context, so two threads
driving two sessions through one device collide in the runtime's context state. There is no
immediate context on D3D12; NVENC has its own queue(s) and every access is explicitly fenced
(`NV_ENC_INPUT/OUTPUT_RESOURCE_D3D12`). The structural reason for the D3D11 constraint is therefore
absent, so the D3D12 expectation is **"two sessions on one device should work"** — an expectation,
not a measurement. Keep the existing one-device-per-session rule for D3D11 until the D3D12 path
replaces it.

### 5.3 Minimal test to confirm it on this driver

One `#[ignore]` hardware test (the pattern of
`session.rs:710 hardware_probe_profiles_share_one_conversion_two_sessions`), NV12 1280×720, H.264
CQP, no look-ahead, no B-frames, **synchronous**:

1. One `ID3D12Device` (by LUID, not `D3D12CreateDevice(None, …)`), one `ID3D12CommandQueue`, one
   `ID3D12Fence`, one input texture, one READBACK output buffer.
2. `Api::open(device)` **twice** → session A and session B. Print both statuses. Any error other
   than `NV_ENC_SUCCESS` fails the test and answers the question negatively at open time.
3. Register + map the **same** texture and output buffer in **both** sessions (separate
   `registeredResource`/`mappedResource` per session, one register call per session).
4. From **one** thread, alternate: `EncodePicture(A, frame 0)`, `EncodePicture(B, frame 0)`,
   `LockBitstream(A)`, `LockBitstream(B)`, then frames 1..N the same way. The lock is the operation
   that failed on D3D11, so it must be exercised in the interleaved order, not submit-all-then-lock.
5. Record: every status, both `bitstreamSizeInBytes`, and `pictureType == IDR`. Then repeat with two
   *different* configs (H.264 1080p and HEVC 720p) because the product's real case is stream+record
   at different profiles (`REBUILD-PROGRESS.md:74`).
6. If step 2 or 4 fails with `NV_ENC_ERR_INVALID_DEVICE` (4): fallback is one `ID3D12Device` **per
   session** on the same adapter (LUID) plus a shared input texture —
   `ID3D12Device::CreateSharedHandle(resource, …, GENERIC_ALL, …)` on the producing device and
   `OpenSharedHandle` on the other, exactly the D3D11 `OpenSharedResource1` shape at
   `encoder.rs:1068`/`fabric.rs:940-945`, but with `ID3D12Resource` and no immediate context. That
   fallback keeps the ring on one device and moves only the registration.

Write the result into this file's status line before any product work starts.

---

## 6. Minimal spike — exact sequence

Preconditions: `Api::load()` (`lib.rs:531`), the driver's adapter LUID, `windows` 0.62 features
already available (`Win32_Graphics_Direct3D12`, `…Dxgi`, `…Dxgi_Common`, `Win32_System_Threading` —
root `Cargo.toml:100`). Helpers already in the crate: `struct_ver` (`lib.rs:59`), `check`
(`lib.rs:521`), `fabric::wait_for_fence` (`fabric.rs:1000`) and `Api::open` (`lib.rs:573`).

1. **Device + queue + fences.** Adapter by LUID → `D3D12CreateDevice(&adapter,
   D3D_FEATURE_LEVEL_11_0, &mut device)`. `CreateCommandQueue(D3D12_COMMAND_QUEUE_DESC{ Type:
   DIRECT, … })`. Two fences: `input_fence = CreateFence(0, D3D12_FENCE_FLAG_NONE)`,
   `output_fence = CreateFence(0, …)`. One auto-reset `CreateEventW(None, false, false, None)` for
   CPU waits. **The device must be the one the input texture lives on.**
2. **Session.** `Api::open(device.as_raw())` → `NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS{ version =
   struct_ver(1), deviceType = DIRECTX, device = ID3D12Device*, apiVersion = NVENCAPI_VERSION }`.
3. **Initialize.** Preset config as `encoder.rs:496-594`, then `NV_ENC_INITIALIZE_PARAMS{ version =
   struct_ver(7)|1<<31, encodeGUID/presetGUID, encodeWidth/Height = w/h, dar*, maxEncode* = w/h,
   frameRateNum = 60, frameRateDen = 1, enableEncodeAsync = 0, enablePTD = 1, encodeConfig = &mut
   cfg, tuningInfo = HIGH_QUALITY, **bufferFormat = NV12** }`. For the spike set
   `cfg.frameIntervalP = 1` and `rcParams.lookaheadDepth = 0` so the first `LockBitstream` returns
   a picture immediately.
4. **Input texture.** `CreateCommittedResource(DEFAULT heap, D3D12_HEAP_FLAG_NONE,
   D3D12_RESOURCE_DESC{ TEXTURE2D, w, h, 1, 1, {1,0}, DXGI_FORMAT_NV12, UNKNOWN, FLAG_NONE },
   D3D12_RESOURCE_STATE_COMMON, None, &mut tex)`.
5. **Upload buffer.** `GetCopyableFootprints(&desc, 0, 2, 0, footprints, …, &total)` — **two
   subresources** for NV12 (plane 0 = Y, plane 1 = UV). Create a `D3D12_HEAP_TYPE_UPLOAD` BUFFER of
   `total` bytes. `Map` it and write Y (`w×h`, RowPitch stride, deterministic gradient) and UV
   (`w/2×h/2` interleaved CbCr, neutral 128) into `footprints[0/1].Offset`. `Unmap`.
6. **Fill the texture.** Command list: barrier `COMMON → COPY_DEST`; `CopyTextureRegion` for
   subresource 0 with `footprints[0]`, then subresource 1 with `footprints[1]`; barrier
   `COPY_DEST → COMMON`; `Close`; `ExecuteCommandLists`; `queue.Signal(&input_fence, v_copy)` where
   `v_copy = 1`. **CPU-wait** `SetEventOnCompletion(v_copy, event)` + `WaitForSingleObject` — this
   wait is only for the spike's simplicity; in product the wait is a GPU-side wait by NVENC.
7. **Output buffer.** `CreateCommittedResource(READBACK heap, …, BUFFER, width =
   2*(w*(h + h/2)) rounded to 4, height = 1, ROW_MAJOR, FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST)`.
8. **Register input** exactly as §3.1 with `waitValue = v_copy`, `signalValue = v_reg = 2`,
   `bWait = 1`, `bSignal = 1`; then **CPU-wait `input_fence >= v_reg`**. Keep
   `r.registeredResource`.
9. **Register output** as §3.2 (`bufferFormat = U8`, `bufferUsage = NV_ENC_OUTPUT_BITSTREAM`,
   `width = out_bytes`, `height = 1`, `pInputFencePoint = null`).
10. **Map input and output** (§3.1) with `NV_ENC_MAP_INPUT_RESOURCE{ version = struct_ver(4),
    registeredResource }`.
11. **Wrappers.** `NV_ENC_INPUT_RESOURCE_D3D12{ version = struct_ver(1), pInputBuffer = mapped_in,
    inputFencePoint{ version = struct_ver(1), pFence = input_fence, waitValue = v_copy,
    bWait = 1, bSignal = 0 } }`; `NV_ENC_OUTPUT_RESOURCE_D3D12{ version = struct_ver(1),
    pOutputBuffer = mapped_out, outputFencePoint{ version = struct_ver(1), pFence = output_fence,
    signalValue = 1, bSignal = 1 } }`.
12. **Encode one frame** (§4) with `frameIdx = 0`, `FORCEIDR`, `inputPitch = w`. Accept
    `SUCCESS | NEED_MORE_INPUT`.
13. **Lock.** `nvEncLockBitstream` with `outputBitstream = &mut output_res` (same pointer),
    `doNotWait = 0`; assert `bitstreamSizeInBytes > 0` and that the first 4 bytes are a start code
    (`00 00 00 01`); `nvEncUnlockBitstream(enc, l.outputBitstream)`.
14. **EOS + teardown.** `NV_ENC_PIC_PARAMS{ version = struct_ver(7)|1<<31, encodePicFlags =
    NV_ENC_PIC_FLAG_EOS }` (all else zero) if more than one frame was submitted; then unlock,
    `nvEncUnmapInputResource` (both mapped pointers), `nvEncUnregisterResource` (both), and only
    then `nvEncDestroyEncoder`. Release the D3D12 objects last.

### 6.1 Every field that must be non-zero / non-null

A wrong `version` is silently accepted as "unset" by the driver and then the struct is ignored; a
zero `version` usually returns `NV_ENC_ERR_INVALID_VERSION` (15) but a *plausible but wrong* one
(e.g. omitting `| 1<<31`) is the classic silent failure.

| struct | field | value |
|---|---|---|
| `NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS` | `version` | `struct_ver(1)` |
| | `deviceType`, `device`, `apiVersion` | `DIRECTX`, `ID3D12Device*`, `NVENCAPI_VERSION` |
| `NV_ENC_INITIALIZE_PARAMS` | `version` | `struct_ver(7) \| (1<<31)` |
| | `encodeGUID`, `presetGUID` | codec / preset GUIDs |
| | `encodeWidth/Height`, `maxEncodeWidth/Height` | w, h (max* needed for any resolution change; set = w,h) |
| | `frameRateNum/Den` | 60 / 1 |
| | `enablePTD` | 1 |
| | **`bufferFormat`** | NV12 (DX12 only!) |
| | `encodeConfig` | `&mut NV_ENC_CONFIG` with `version = struct_ver(9)\|(1<<31)` |
| `NV_ENC_REGISTER_RESOURCE` | `version` | `struct_ver(5)` |
| | `resourceType` | `DIRECTX` (0) |
| | `width`,`height` | pixels (input) / bytes × 1 (output) |
| | `resourceToRegister` | `ID3D12Resource*` |
| | `bufferFormat` | NV12 (input) / `U8` (output) |
| | `bufferUsage` | `NV_ENC_INPUT_IMAGE` (0) / `NV_ENC_OUTPUT_BITSTREAM` (2) |
| | `pitch` | **0** |
| | **`pInputFencePoint`** | `&NV_ENC_FENCE_POINT_D3D12` for input, null for output |
| `NV_ENC_FENCE_POINT_D3D12` | `version` | `struct_ver(1)` |
| | `pFence` | `ID3D12Fence*` (non-null) |
| | `waitValue` + `bWait` | set together (otherwise 0) |
| | `signalValue` + `bSignal` | set together (otherwise 0) |
| `NV_ENC_MAP_INPUT_RESOURCE` | `version`, `registeredResource` | `struct_ver(4)`, register's output |
| `NV_ENC_INPUT_RESOURCE_D3D12` | `version`, `pInputBuffer` | `struct_ver(1)`, mapped pointer |
| `NV_ENC_OUTPUT_RESOURCE_D3D12` | `version`, `pOutputBuffer` | `struct_ver(1)`, mapped pointer |
| `NV_ENC_PIC_PARAMS` | `version` | `struct_ver(7) \| (1<<31)` |
| | `inputWidth`, `inputHeight`, `inputPitch` | w, h, w |
| | `inputBuffer`, `outputBitstream` | pointers to the two D3D12 wrappers |
| | `bufferFmt`, `pictureStruct` | NV12, `FRAME` |
| | `frameIdx` | 0,1,2… monotonically increasing |
| `NV_ENC_LOCK_BITSTREAM` | `version` | `struct_ver(2) \| (1<<31)` |
| | `outputBitstream` | same `NV_ENC_OUTPUT_RESOURCE_D3D12*` |

### 6.2 Failure modes and what they mean

| status | where | likely cause |
|---|---|---|
| `NV_ENC_ERR_INVALID_VERSION` (15) | any struct | `version` wrong, or `\|1<<31` missing on the four `|1<<31` structs |
| `NV_ENC_ERR_INVALID_PARAM` (8) | register | `pitch != 0`, format/dimension mismatch, `bufferFormat` not set at init, output buffer too small (< 2× frame) |
| `NV_ENC_ERR_UNSUPPORTED_PARAM` (12) | register/init | 10-bit with H.264, or a DXGI format the driver does not accept |
| `NV_ENC_ERR_RESOURCE_REGISTER_FAILED` (23) | register | resource on a different adapter/device than the session, or a sparse/reserved/simultaneous-access resource |
| `NV_ENC_ERR_DEVICE_NOT_EXIST` | open | D3D12 session on pre-20H1 / non-WDDM, or the device outlived by the session |
| `NV_ENC_ERR_INVALID_DEVICE` (4) | open, or `LockBitstream` | the D3D11 two-sessions-one-device failure; see §5 |
| encode hangs in `LockBitstream` | step 13 | the input fence `waitValue` was never reached (copy not submitted / wrong fence), or the output finish is gated on a fence nobody signals |

---

## 7. What this changes for the product path (one paragraph, for the owner)

Mechanically the D3D12 input is **not** a drop-in for `GpuEncoder::register`/`encode`: it needs a
`D3D12_HEAP_TYPE_DEFAULT` NV12 texture on the encoder's own device, a register + map per slot, an
`NV_ENC_OUTPUT_RESOURCE_D3D12` readback buffer registered once per bitstream slot, and fence points
on every submission. The `NV12` ring in `fabric.rs` is D3D11-created today; a D3D12 encoder input
means either creating that ring on the compositor's device (same-device question, §5) or keeping it
D3D11-created and opening it on a per-session D3D12 device through a shared NT handle, then
registering the opened `ID3D12Resource` — the `OpenSharedResource1` shape at `encoder.rs:1068`
translates directly (`CreateSharedHandle` + `OpenSharedHandle`). The fences in §3.3 are what replace
`fabric.rs`'s `ready`/`free` D3D11↔D3D12 round trip, so this spike also de-risks the fence half of
`docs/archive/wip/nv12/ANALYSIS.md` route (a). `GPU-BUDGET.md` still gates the product change; this spike is
one texture, one frame, no measurement of 3D cost.
