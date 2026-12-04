// Compiled as C++17 by tests/header.rs and tests/header/check.bat: the header must be usable from
// C++ (extern "C" guards, no C-only constructs), and a real run must give the right findings.
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <memory>
#include <string>

#include "ferrous_scenecheck.h"

namespace {

struct Free {
    void operator()(char *s) const { ferrous_scenecheck_string_free(s); }
};
using Text = std::unique_ptr<char, Free>;

constexpr const char *kCollection =
    R"({"scenes":[{"name":"A","items":[
        {"id":1,"name":"Me","source":{"kind":"scene","name":"A"},"visible":true,
         "transform":{"x":0.0,"y":0.0,"scale_x":1.0,"scale_y":1.0}},
        {"id":2,"name":"Gone","source":{"kind":"scene","name":"Nowhere"},"visible":true,
         "transform":{"x":0.0,"y":0.0,"scale_x":1.0,"scale_y":1.0}}]}],"current":3})";

bool has(const Text &t, const char *needle) { return t && std::strstr(t.get(), needle) != nullptr; }

}  // namespace

int main() {
    static_assert(FERROUS_SCENECHECK_ABI_VERSION == 0x00010000, "ABI generation");
    if (ferrous_scenecheck_abi_version() != FERROUS_SCENECHECK_ABI_VERSION) return 1;
    if (std::strlen(ferrous_scenecheck_version_string()) == 0) return 2;

    char *raw = nullptr;
    if (ferrous_scenecheck_json(kCollection, R"({"supported_kinds":["scene"],"check_paths":false})", &raw) !=
        FERROUS_SCENECHECK_OK)
        return 3;
    Text report(raw);
    if (!has(report, R"("ok":false)")) return 4;
    if (!has(report, R"("code":"scene_cycle")")) return 5;            // A nests A
    if (!has(report, R"("code":"nested_scene_missing")")) return 6;   // "Nowhere"
    if (!has(report, R"("code":"current_out_of_range")")) return 7;   // current 3 of 1 scene
    if (!has(report, R"("path":"scenes[0].items[1]")")) return 8;

    // Repair only the out-of-range current scene; the cycle and the dangling nest stay.
    raw = nullptr;
    if (ferrous_scenecheck_fix_json(kCollection, R"(["current_out_of_range@current"])", nullptr, &raw) !=
        FERROUS_SCENECHECK_OK)
        return 9;
    Text fixed(raw);
    if (!has(fixed, R"("current":0)")) return 10;
    if (!has(fixed, R"("name":"Nowhere")")) return 11;
    if (!has(fixed, R"("kind":"clamp_current")")) return 12;

    raw = nullptr;
    if (ferrous_scenecheck_json(nullptr, nullptr, &raw) != FERROUS_SCENECHECK_E_INVALID) return 13;
    if (ferrous_scenecheck_last_error() == nullptr) return 14;
    std::printf("smoke test ok\n");
    return 0;
}
