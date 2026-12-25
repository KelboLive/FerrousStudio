// Every FFmpeg/D3D11 call this helper would make, isolated here per the task brief: "anything not
// writable correctly blind returns a clear Unsupported/Unimplemented error, never a guess." None of
// these are implemented — each is a stub naming the exact call sequence and a doc URL, in the same
// spirit as crates/ferrous-mf-encode/src/interop.rs's scaffold earlier in this project.
//
// No FFmpeg or D3D11 header is included here (this agent has neither available to check a real
// signature against — no Windows shell, see docs/archive/wip/ffmpeg-gpu/REPORT.md). Every type below is a
// stand-in (an opaque handle or a plain integer) so this file is at least internally consistent and
// reviewable without compiling; the real implementation replaces these with the actual
// AVFormatContext*/AVCodecContext*/ID3D11Device* etc. once someone can build and test against them.
#pragma once

#include <cstdint>
#include <string>

namespace ffdecode {

enum class ErrorClass {
    // The file/stream this helper was asked to open isn't something it can handle correctly: 10-bit/
    // HDR content, a stream shape not yet implemented, or a codec with no GPU decode path on this
    // machine. Never returned for "it would probably work, I didn't check" — only for a case this
    // code explicitly recognises and refuses.
    Unsupported,
    // A D3D11 device or adapter problem: DXGI_ERROR_DEVICE_REMOVED/RESET, no D3D11VA hwaccel
    // available, or a LUID that won't match the parent's device.
    Device,
    // libavformat/libavcodec itself reported an error opening or decoding.
    Decoder,
    Unknown,
};

struct Error {
    ErrorClass class_;
    std::string message;
};

// Opaque stand-ins: the real types are AVFormatContext*, AVCodecContext*, AVBufferRef*
// (hw_device_ctx), ID3D11Device*, ID3D11DeviceContext*, ID3D11Texture2D*, ID3D11Fence*, HANDLE.
struct DemuxerHandle {};
struct DecoderHandle {};
struct HwDeviceHandle {};
struct SharedRingHandle {};

// TODO(verify): avformat_open_input + avformat_find_stream_info to locate the video stream and its
// codec parameters.
// Docs: https://ffmpeg.org/doxygen/trunk/group__lavf__decoding.html
// Uncertain: this project's pinned FFmpeg build's exact compiled-in demuxer/protocol list (which
// bears directly on whether this is worth building at all for, say, MKV — see DESIGN.md's Phase 0
// table) is not something this agent can check without that build.
Error open_input(const std::string& path, DemuxerHandle& out);

// TODO(verify): av_hwdevice_ctx_create(&hw_device_ctx, AV_HWDEVICE_TYPE_D3D11VA, nullptr, nullptr, 0)
// then avcodec_get_hw_config / AVCodecContext::hw_device_ctx wiring so avcodec_send_packet/
// avcodec_receive_frame hand back AV_PIX_FMT_D3D11 frames instead of software ones.
// Docs: https://ffmpeg.org/doxygen/trunk/hwcontext_8h.html,
//       https://trac.ffmpeg.org/wiki/HWAccelIntro#D3D11VA
// Uncertain: whether this pinned FFmpeg build was compiled with --enable-d3d11va at all (the shipped
// ffmpeg.exe's exact configure flags are not visible to this agent without running
// `ffmpeg -buildconf`, which needs the pinned binary on a real machine).
Error open_hw_device(HwDeviceHandle& out);

// TODO(verify): avcodec_send_packet/avcodec_receive_frame loop; AVFrame::data[0]/data[1] cast to
// ID3D11Texture2D* + (intptr_t)data[2] as the array slice index, per FFmpeg's own D3D11VA frame
// convention.
// Docs: https://ffmpeg.org/doxygen/trunk/hwcontext__d3d11va_8h.html
Error decode_next_frame(DecoderHandle& decoder, HwDeviceHandle& hw);

// TODO(verify): ID3D11Device::CreateTexture2D with D3D11_RESOURCE_MISC_SHARED_NTHANDLE |
// D3D11_RESOURCE_MISC_SHARED, DXGI_FORMAT_NV12 (publishing NV12 rather than converting to BGRA here
// — see DESIGN.md's "NV12->BGRA, where?" section), SLOTS (crates/ferrous-ffgpu::ring::SLOTS, kept in
// sync by hand) of them; ID3D11Device5::CreateFence(0, D3D11_FENCE_FLAG_SHARED, ...) once for the
// ring; IDXGIResource1::CreateSharedHandle / ID3D11Fence::CreateSharedHandle for each.
// Docs: https://learn.microsoft.com/windows/win32/api/d3d11_1/nf-d3d11_1-id3d11device1-createtexture2d1
//       https://learn.microsoft.com/windows/win32/api/d3d11_4/nf-d3d11_4-id3d11device5-createfence
// Uncertain: whether duplicating the handle into the parent's process (DuplicateHandle, needing the
// parent's process handle, passed how — over the control channel as a PID the helper opens with
// OpenProcess, or named objects instead) is simpler/more robust than a name; DESIGN.md leaves this
// open rather than guessing which is cheaper without being able to try both.
Error create_shared_ring(HwDeviceHandle& hw, SharedRingHandle& out);

// TODO(verify): ID3D11DeviceContext::CopyResource(ring_slot_texture, decoded_texture) — the one copy
// DESIGN.md's architecture section commits to (decoder surfaces carry no NT handle, so this copy is
// unavoidable, not an oversight) — then a fence signal (ID3D11DeviceContext4::Signal) so the parent's
// wait knows when the copy finished.
// Docs: https://learn.microsoft.com/windows/win32/api/d3d11/nf-d3d11-id3d11devicecontext-copyresource
Error copy_decoded_frame_to_ring_slot(DecoderHandle& decoder, SharedRingHandle& ring, std::uint32_t slot);

}  // namespace ffdecode
