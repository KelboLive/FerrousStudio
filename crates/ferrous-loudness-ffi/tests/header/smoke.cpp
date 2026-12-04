// Compiled as C++17 by tests/header.rs and tests/header/check.bat: the header must be usable from
// C++ (extern "C" guards, no C-only constructs), and a real run must give the right number.
#include <array>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <memory>
#include <string>

#include "ferrous_loudness.h"

namespace {

struct Handle {
    void operator()(FerrousLoudness *h) const { ferrous_loudness_free(h); }
};
using Meter = std::unique_ptr<FerrousLoudness, Handle>;

// Takes ownership of a library string.
std::string take(char *s) {
    std::string r = s ? s : "";
    ferrous_loudness_string_free(s);
    return r;
}

double field(const std::string &json, const std::string &key, double fallback) {
    const std::string pat = "\"" + key + "\":";
    const auto at = json.find(pat);
    if (at == std::string::npos) return fallback;
    const char *p = json.c_str() + at + pat.size();
    if (std::strncmp(p, "null", 4) == 0) return fallback;
    return std::strtod(p, nullptr);
}

}  // namespace

int main() {
    constexpr uint32_t rate = 48000;
    constexpr uint32_t chunk = 480;
    static_assert(FERROUS_LOUDNESS_ABI_VERSION == 0x00010000, "ABI generation");

    uint32_t (*abi)() = ferrous_loudness_abi_version;
    FerrousLoudnessCode (*push)(const FerrousLoudness *, const float *, uint32_t) = ferrous_loudness_push;
    if (abi() != FERROUS_LOUDNESS_ABI_VERSION) return 1;
    if (std::strlen(ferrous_loudness_version_string()) == 0) return 2;

    // Mono, -26 dBFS peak: the same level in one channel reads 3 dB under the stereo -23 case.
    Meter m(ferrous_loudness_new(rate, 1));
    if (!m) return 3;
    std::array<float, chunk> buf{};
    double x0 = 0.0, x1 = 0.0707945784 * 0.130526192220052;
    const double k = 2.0 * 0.991444861373810;
    for (uint32_t c = 0; c < 3 * rate / chunk; ++c) {
        for (auto &s : buf) {
            const double x2 = k * x1 - x0;
            x0 = x1;
            x1 = x2;
            s = static_cast<float>(x0);
        }
        if (push(m.get(), buf.data(), chunk) != FERROUS_LOUDNESS_OK) return 4;
    }
    char *raw = nullptr;
    if (ferrous_loudness_finish_json(m.get(), &raw) != FERROUS_LOUDNESS_OK) return 5;
    const std::string json = take(raw);
    const double lufs = field(json, "integrated_lufs", 99.0);
    if (lufs > -25.9 || lufs < -26.1) return 6;  // -23 dBFS mono = -26 LUFS
    if (field(json, "gated_blocks", 0.0) < 1.0) return 7;

    raw = nullptr;
    if (ferrous_loudness_advice_json(m.get(), -23.0, -1.0, &raw) != FERROUS_LOUDNESS_OK) return 8;
    const std::string advice = take(raw);
    if (field(advice, "gain_db", 99.0) < 2.9 || field(advice, "gain_db", 99.0) > 3.1) return 9;

    if (ferrous_loudness_new(48000, 9) != nullptr) return 10;
    if (ferrous_loudness_last_error() == nullptr) return 11;
    if (ferrous_loudness_push(nullptr, buf.data(), 1) != FERROUS_LOUDNESS_E_INVALID) return 12;
    if (ferrous_loudness_reset(m.get()) != FERROUS_LOUDNESS_OK) return 13;
    std::printf("smoke test ok\n");
    return 0;
}
