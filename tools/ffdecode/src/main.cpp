// ffdecode's control loop skeleton. Reads one JSON command per line on stdin, writes one JSON reply
// per line on stdout, matching crates/ferrous-ffgpu/src/protocol.rs. Not built, not run: see
// ../README.md and docs/archive/wip/ffmpeg-gpu/DESIGN.md for what this is and is not.
//
// Every real decision (open the file, build the ring, decode a frame, copy it) is a stub in
// interop.cpp; this file's job is only the shape of the loop, so a reviewer can see the intended
// control flow without wading through isolated-unsafe-surface boilerplate at the same time.

#include <iostream>
#include <string>

#include "interop.h"
#include "protocol.h"

namespace {

void reply_error(std::uint64_t epoch, const ffdecode::Error& e) {
    ffdecode::Reply r;
    r.kind = ffdecode::Reply::Kind::Error;
    r.epoch = epoch;
    r.error_class = e.message;  // TODO(verify): map ErrorClass to protocol.rs's `class` strings
                                 // ("device"/"decoder"/"unsupported"/"unknown") once parse_command/
                                 // serialize_reply are real; a 1:1 match with the Rust side's
                                 // serde(rename_all = "snake_case") naming matters for the parent's
                                 // dispatch, so this is left unmapped rather than guessed.
    r.message = e.message;
    std::cout << ffdecode::serialize_reply(r) << '\n';
}

}  // namespace

int main() {
    ffdecode::Reply ready;
    ready.kind = ffdecode::Reply::Kind::Ready;
    ready.version = "ffdecode 0.0.0-scaffold";
    std::cout << ffdecode::serialize_reply(ready) << '\n' << std::flush;

    std::string line;
    while (std::getline(std::cin, line)) {
        ffdecode::Command cmd;
        if (!ffdecode::parse_command(line, cmd)) {
            // TODO(verify): once parse_command is real, decide whether an unparseable line is fatal
            // (the parent sent something this version doesn't understand — a version skew bug worth
            // surfacing loudly) or just logged and skipped. Not decided here.
            continue;
        }
        switch (cmd.kind) {
            case ffdecode::Command::Kind::Open: {
                // Every interop.cpp function in this scaffold always fails (see its own comment), so
                // this always reports the error back rather than proceeding — there is nothing past
                // open_input to reach yet. The real implementation continues: open_hw_device,
                // create_shared_ring, then a decode_next_frame + copy_decoded_frame_to_ring_slot loop
                // on a dedicated thread, publishing a Reply::Frame per crates/ferrous-ffgpu::ring's
                // slot/seq rules, until Stop/Shutdown.
                ffdecode::DemuxerHandle demuxer;
                ffdecode::Error err = ffdecode::open_input(cmd.path, demuxer);
                reply_error(cmd.epoch, err);
                break;
            }
            case ffdecode::Command::Kind::Seek:
            case ffdecode::Command::Kind::Pause:
            case ffdecode::Command::Kind::Resume:
            case ffdecode::Command::Kind::Stop:
                // TODO(verify): all need a real open file/decoder to act on; nothing to do yet.
                break;
            case ffdecode::Command::Kind::Shutdown:
                return 0;
        }
    }
    return 0;
}
