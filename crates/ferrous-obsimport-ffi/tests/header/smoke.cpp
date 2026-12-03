// Compiled as C++17 by tests/header.rs and tests/header/check.bat.
#include <cstdio>
#include <cstring>
#include <string>

#include "ferrous_obsimport.h"

namespace {
// Owns a string returned by the library.
struct Out {
    char *p = nullptr;
    ~Out() { ferrous_obsimport_string_free(p); }
    std::string str() const { return p ? p : ""; }
};
}  // namespace

int main() {
    static_assert(FERROUS_OBSIMPORT_ABI_VERSION == 0x00010000, "ABI version");
    if (ferrous_obsimport_abi_version() != FERROUS_OBSIMPORT_ABI_VERSION) return 1;
    if (std::strlen(ferrous_obsimport_version_string()) == 0) return 2;

    {
        Out o;
        const char *c =
            "{\"name\":\"t\",\"scene_order\":[{\"name\":\"S\"}],\"sources\":["
            "{\"id\":\"scene\",\"name\":\"S\",\"settings\":{\"items\":[{\"name\":\"C\"}]}},"
            "{\"id\":\"color_source_v3\",\"name\":\"C\",\"settings\":{}}]}";
        FerrousObsimportCode rc = ferrous_obs_import_json(c, &o.p);
        if (rc != FERROUS_OBSIMPORT_OK) return 3;
        if (o.str().find("\"collection\"") == std::string::npos) return 4;
    }
    {
        Out o;
        if (ferrous_obs_import_json("", &o.p) != FERROUS_OBSIMPORT_E_INVALID) return 5;
        if (o.p != nullptr) return 6;
    }
    {
        Out o;
        if (ferrous_obs_scan_json("/nonexistent/obs-studio", &o.p) != FERROUS_OBSIMPORT_OK) return 7;
        if (o.str().find("\"found\":false") == std::string::npos) return 8;
    }
    {
        Out o;
        if (ferrous_obs_apply_profile("/nonexistent/profile", &o.p) != FERROUS_OBSIMPORT_E_NOT_FOUND) return 9;
    }
    std::printf("smoke test ok\n");
    return 0;
}
