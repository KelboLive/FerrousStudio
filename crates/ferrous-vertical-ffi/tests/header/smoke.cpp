// Compiled as C++17 by tests/header.rs and tests/header/check.bat: the same header, plus a run.
#include <cstdio>
#include <cstring>
#include <string>

#include "ferrous_vertical.h"

namespace {
bool contains(const char *haystack, const char *needle) {
    return haystack != nullptr && std::strstr(haystack, needle) != nullptr;
}

const char *kScene =
    "{\"scene\":{\"name\":\"Main\",\"items\":["
    "{\"id\":1,\"name\":\"Cam\",\"source\":{\"kind\":\"video_device\",\"device\":\"Cam\"},"
    "\"visible\":true,\"transform\":{\"x\":0.0,\"y\":0.0,\"scale_x\":1.0,\"scale_y\":1.0}}],"
    "\"vertical\":[{\"item_id\":1,\"visible\":true,"
    "\"transform\":{\"x\":0.0,\"y\":-400.0,\"scale_x\":0.5,\"scale_y\":0.5}}]},"
    "\"mode\":\"fill\",\"main_canvas\":[1920,1080]}";
}  // namespace

int main() {
    if (ferrous_vertical_abi_version() != FERROUS_VERTICAL_ABI_VERSION) return 1;

    // The plan keeps the user's own placement and says so.
    char *plan = nullptr;
    if (ferrous_vertical_plan_json(kScene, 1080, 1920, &plan) != FERROUS_VERTICAL_OK) return 2;
    if (!contains(plan, "\"origin\":\"existing\"") || !contains(plan, "\"mode\":\"fill\"")) return 3;
    ferrous_vertical_string_free(plan);

    // The defaults ignore it and fill the safe area with the camera.
    char *defaults = nullptr;
    if (ferrous_vertical_defaults_json(kScene, 1080, 1920, "fit", &defaults) != FERROUS_VERTICAL_OK) return 4;
    if (!contains(defaults, "\"behaviour\":\"camera_safe\"")) return 5;
    ferrous_vertical_string_free(defaults);

    // The placement at y = -400, half scale, leaves the camera entirely under the top chrome.
    char *report = nullptr;
    if (ferrous_vertical_validate_json(kScene, 1080, 1920, &report) != FERROUS_VERTICAL_OK) return 6;
    if (!contains(report, "\"ok\":true") || !contains(report, "under_chrome") || !contains(report, "\"source\":\"Cam\"")) return 7;
    ferrous_vertical_string_free(report);

    char *out = nullptr;
    if (ferrous_vertical_defaults_json(kScene, 1080, 1920, "diagonal", &out) != FERROUS_VERTICAL_E_MODE) return 8;
    if (out != nullptr) return 9;
    std::puts("smoke test ok");
    return 0;
}
