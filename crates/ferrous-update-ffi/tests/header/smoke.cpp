// Compiled as C++17 by tests/header.rs and tests/header/check.bat.
#ifdef _WIN32
#define _CRT_SECURE_NO_WARNINGS
#endif
#include <cstdio>
#include <cstring>
#include <string>

#include "ferrous_update.h"

namespace {
struct Text {
    char *p = nullptr;
    ~Text() { ferrous_update_string_free(p); }
};
}  // namespace

int main() {
    if (ferrous_update_abi_version() != FERROUS_UPDATE_ABI_VERSION) return 1;
    if (std::strlen(ferrous_update_version_string()) == 0) return 2;

    Text ex;
    if (ferrous_update_manifest_example_json(&ex.p) != FERROUS_UPDATE_OK) return 3;
    if (std::string(ex.p).find("signature_text") == std::string::npos) return 4;

    const char *file = "ferrous_update_smoke_cpp.bin";
    std::FILE *f = std::fopen(file, "wb");
    if (f == nullptr) return 5;
    std::fwrite("hello", 1, 5, f);
    std::fclose(f);
    Text ok;
    const int code = ferrous_update_verify_asset_json(
        file, "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824", 5, &ok.p);
    std::remove(file);
    if (code != FERROUS_UPDATE_OK) return 6;
    if (std::string(ok.p).find("\"actual_size\":5") == std::string::npos) return 7;

    Text bad;
    if (ferrous_update_check_for_json("1.0.0", "canary", "m.json", "m.sig", "00", "windows", "x86_64", "installer",
                                      &bad.p) != FERROUS_UPDATE_E_INVALID) return 8;
    std::puts("smoke test ok");
    return 0;
}
