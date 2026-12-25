// Wire shapes matching crates/ferrous-ffgpu/src/protocol.rs's Command_/Reply enums, by hand.
//
// Not generated: a future change to protocol.rs must be mirrored here by a person (or a later
// codegen step), same as crates/ferrous-obs's protocol and its tools/obs-host counterpart already
// are today (that pair is also hand-mirrored, not generated — checked by reading
// tools/obs-host/src/main.rs's command handling against crates/ferrous-obs/src/protocol.rs).
#pragma once

#include <cstdint>
#include <optional>
#include <string>

namespace ffdecode {

// Ferrous -> ffdecode. One JSON object per line on this process's stdin.
struct Command {
    enum class Kind { Open, Seek, Pause, Resume, Stop, Shutdown };
    Kind kind;
    // Open
    std::string path;
    bool looping = false;
    std::uint32_t fps = 0;
    std::uint64_t epoch = 0;
    // Seek
    std::int64_t pts_100ns = 0;
};

// ffdecode -> Ferrous. One JSON object per line on this process's stdout.
struct Reply {
    enum class Kind { Ready, Opened, Frame, Error };
    Kind kind;
    // Ready
    std::string version;
    // Opened
    std::uint64_t epoch = 0;
    std::uint32_t width = 0;
    std::uint32_t height = 0;
    std::int64_t luid = 0;
    std::uint64_t fence_handle = 0;
    // Frame
    std::uint32_t slot = 0;
    std::uint64_t seq = 0;
    std::int64_t pts_100ns = 0;
    std::optional<std::uint64_t> texture_handle;
    std::uint64_t fence_value = 0;
    // Error
    std::string error_class;
    std::string message;
};

// TODO(verify): pick and wire in a JSON library (nlohmann::json header-only is the natural fit for a
// small C++ helper with no other C++ dependency in this repo yet, but that is a build-plan decision
// for the owner, not made here — see docs/archive/wip/ffmpeg-gpu/DESIGN.md's build/licensing section).
// Returns false (and leaves `out` unspecified) on anything that doesn't parse as a recognised
// Command; never guesses at a partially-understood line.
bool parse_command(const std::string& line, Command& out);

// Serialises `reply` as one JSON line (no trailing newline) matching protocol.rs's field names and
// its `#[serde(skip_serializing_if = "Option::is_none")]` on Frame::texture_handle (omit the field
// entirely when `texture_handle` is unset, rather than emitting `null`, so the two sides' "is a new
// handle present" check is the same `contains("texture_handle")`-style test either side of the pipe).
std::string serialize_reply(const Reply& reply);

}  // namespace ffdecode
