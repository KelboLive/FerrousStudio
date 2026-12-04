// Compiled as C++17 by tests/header.rs and tests/header/check.bat. Writes one bundle into
// ./fdiag_smoke_out and deletes it again.
#ifdef _WIN32
#define _CRT_SECURE_NO_WARNINGS
#endif
#include <cstdio>
#include <cstring>
#include <string>

#ifdef _WIN32
#include <direct.h>
#define RMDIR _rmdir
#else
#include <unistd.h>
#define RMDIR rmdir
#endif

#include "ferrous_diagnostics.h"

namespace {
struct Text {
    char *p = nullptr;
    ~Text() { ferrous_diagnostics_string_free(p); }
};
}  // namespace

int main() {
    static_assert(FERROUS_DIAGNOSTICS_ABI_VERSION == 0x00010000, "ABI version");
    static_assert(FERROUS_DIAGNOSTICS_E_EXISTS == -5, "codes");
    if (ferrous_diagnostics_abi_version() != FERROUS_DIAGNOSTICS_ABI_VERSION) return 1;
    if (std::strlen(ferrous_diagnostics_version_string()) == 0) return 2;

    const std::string config =
        R"({"output_dir":"fdiag_smoke_out","settings_json":{"stream":{"key":"live_SMOKEKEY_0123456789"}},)"
        R"("log_path":"does-not-exist.log","notes":"smoke","engine_running":true})";
    {
        Text bad;
        if (ferrous_diag_preview_json(nullptr, &bad.p) != FERROUS_DIAGNOSTICS_E_INVALID) return 3;
        if (bad.p != nullptr) return 4;
        if (ferrous_diagnostics_last_error() == nullptr) return 5;
    }
    {
        Text preview;
        if (ferrous_diag_preview_json(config.c_str(), &preview.p) != FERROUS_DIAGNOSTICS_OK) return 6;
        const std::string s(preview.p);
        if (s.find("\"warnings\"") == std::string::npos) return 7;
        if (s.find("does-not-exist.log was not found") == std::string::npos) return 8;
        if (s.find("SMOKEKEY") != std::string::npos) return 9;
    }
    Text path;
    if (ferrous_diag_write_bundle(config.c_str(), &path.p) != FERROUS_DIAGNOSTICS_OK || !path.p) return 10;
    std::FILE *f = std::fopen(path.p, "rb");
    if (!f) return 11;
    char first[3] = {0, 0, 0};
    const bool zip = std::fread(first, 1, 2, f) == 2 && std::strcmp(first, "PK") == 0;
    std::fclose(f);
    if (!zip) return 12;
    if (std::remove(path.p) != 0) return 13;
    if (RMDIR("fdiag_smoke_out") != 0) return 14;
    std::puts("smoke test ok");
    return 0;
}
