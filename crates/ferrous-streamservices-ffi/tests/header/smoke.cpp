// Compiled as C++17 by tests/header.rs and tests/header/check.bat: the same header, plus a run.
#include <cstdio>
#include <cstring>

#include "ferrous_streamservices.h"

namespace {
bool contains(const char *haystack, const char *needle) {
    return haystack != nullptr && std::strstr(haystack, needle) != nullptr;
}
}  // namespace

int main() {
    if (ferrous_stream_abi_version() != FERROUS_STREAM_ABI_VERSION) return 1;

    char *out = nullptr;
    if (ferrous_stream_services_json(&out) != FERROUS_STREAM_OK) return 2;
    // serde_json orders keys alphabetically, so only search for fragments.
    if (!contains(out, "ferrous.streamservices/1") || !contains(out, "\"id\":\"kick\"")) return 3;
    ferrous_stream_string_free(out);
    out = nullptr;

    FerrousStreamCode code = ferrous_stream_build_json("kick", "sk_us-west-2_abcdEFGH1234ijklMNOP5678",
        "rtmps://fa723fc1b171.global-contribute.live-video.net:443/app", 2560, 1440, 120, "high", &out);
    if (code != FERROUS_STREAM_OK) return 4;
    if (!contains(out, "resolution_clamped") || !contains(out, "fps_clamped")) return 5;
    if (!contains(out, "\"bitrate_kbps\":8000")) return 6;
    ferrous_stream_string_free(out);
    out = nullptr;

    if (ferrous_stream_build_json("kick", "sk_us-west-2_abcdEFGH1234ijklMNOP5678", nullptr, 1920, 1080, 30,
                                  "standard", &out) != FERROUS_STREAM_E_NEEDS_SERVER) return 7;
    if (ferrous_stream_build_json("nope", "k", nullptr, 1920, 1080, 30, "standard", &out)
        != FERROUS_STREAM_E_UNKNOWN_SERVICE) return 8;
    if (ferrous_stream_validate_json("custom", "rtmp://h/app", "has space", &out) != FERROUS_STREAM_OK) return 9;
    if (!contains(out, "key_has_space")) return 10;
    ferrous_stream_string_free(out);
    std::puts("smoke test ok");
    return 0;
}
