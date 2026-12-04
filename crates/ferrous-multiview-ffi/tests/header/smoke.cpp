// Compiled as C++17 by tests/header.rs and tests/header/check.bat.
#include <cstdio>
#include <cstring>
#include <string>

#include "ferrous_multiview.h"

namespace {
struct Text {
    char *p = nullptr;
    ~Text() { ferrous_multiview_string_free(p); }
};
}  // namespace

int main() {
    if (ferrous_multiview_abi_version() != FERROUS_MULTIVIEW_ABI_VERSION) return 1;
    if (std::strlen(ferrous_multiview_version_string()) == 0) return 2;

    Text cfg;
    if (ferrous_multiview_config_json(&cfg.p) != FERROUS_MULTIVIEW_OK) return 3;

    const std::string two =
        "{\"tiles\":[{\"index\":0,\"scene\":\"A\"},{\"index\":1,\"scene\":\"B\",\"fit\":\"cover\"}]}";
    Text v;
    if (ferrous_multiview_validate_json(two.c_str(), &v.p) != FERROUS_MULTIVIEW_OK) return 4;
    if (std::string(v.p).find("\"ok\":true") == std::string::npos) return 5;

    Text g;
    if (ferrous_multiview_geometry_json(two.c_str(), 1920, 1080, &g.p) != FERROUS_MULTIVIEW_OK) return 6;
    const std::string geo(g.p);
    if (geo.find("\"columns\":2") == std::string::npos || geo.find("\"rows\":1") == std::string::npos) return 7;
    if (geo.find("\"source_rect\"") == std::string::npos) return 8;

    Text bad;
    if (ferrous_multiview_validate_json(nullptr, &bad.p) != FERROUS_MULTIVIEW_E_INVALID) return 9;

    Text cfg2;
    if (ferrous_multiview_config_v2_json(&cfg2.p) != FERROUS_MULTIVIEW_OK) return 10;
    if (std::string(cfg2.p).find("ferrous.multiview/2") == std::string::npos) return 11;

    Text up;
    if (ferrous_multiview_upgrade_json(cfg.p, &up.p) != FERROUS_MULTIVIEW_OK) return 12;
    if (std::string(up.p).find("ferrous.multiview/2") == std::string::npos) return 13;

    Text d;
    if (ferrous_multiview_validate_displays_json(cfg2.p, 2, &d.p) != FERROUS_MULTIVIEW_OK) return 14;
    if (std::string(d.p).find("\"displays\":[0,1]") == std::string::npos) return 15;
    std::puts("smoke test ok");
    return 0;
}
