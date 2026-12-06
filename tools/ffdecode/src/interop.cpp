#include "interop.h"

// Every function here returns Unsupported unconditionally: this is a scaffold, and per the task
// brief, anything not writable correctly blind must be a stub that says so, never a guess. See each
// function's declaration in interop.h for the exact call sequence it stands in for and the doc URL.

namespace ffdecode {

namespace {
Error not_implemented(const char* what) {
    return Error{ErrorClass::Unsupported, std::string("ffdecode: not implemented yet: ") + what};
}
}  // namespace

Error open_input(const std::string& path, DemuxerHandle& out) {
    (void)path;
    (void)out;
    return not_implemented("open_input (avformat_open_input)");
}

Error open_hw_device(HwDeviceHandle& out) {
    (void)out;
    return not_implemented("open_hw_device (av_hwdevice_ctx_create AV_HWDEVICE_TYPE_D3D11VA)");
}

Error decode_next_frame(DecoderHandle& decoder, HwDeviceHandle& hw) {
    (void)decoder;
    (void)hw;
    return not_implemented("decode_next_frame (avcodec_send_packet/avcodec_receive_frame)");
}

Error create_shared_ring(HwDeviceHandle& hw, SharedRingHandle& out) {
    (void)hw;
    (void)out;
    return not_implemented("create_shared_ring (CreateTexture2D + CreateFence, shared NT handles)");
}

Error copy_decoded_frame_to_ring_slot(DecoderHandle& decoder, SharedRingHandle& ring, std::uint32_t slot) {
    (void)decoder;
    (void)ring;
    (void)slot;
    return not_implemented("copy_decoded_frame_to_ring_slot (CopyResource + fence signal)");
}

}  // namespace ffdecode
