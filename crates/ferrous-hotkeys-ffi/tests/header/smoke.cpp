// Compiled as C++17 by tests/header.rs and tests/header/check.bat.
#include <cstdio>
#include <cstring>
#include <string>

#include "ferrous_hotkeys.h"

namespace {
struct Text {
    char *p = nullptr;
    ~Text() { ferrous_hotkeys_string_free(p); }
};
}  // namespace

int main() {
    if (ferrous_hotkeys_abi_version() != FERROUS_HOTKEYS_ABI_VERSION) return 1;
    if (std::strlen(ferrous_hotkeys_version_string()) == 0) return 2;

    Text bad;
    if (ferrous_hotkeys_format("", &bad.p) != FERROUS_HOTKEYS_E_INVALID || bad.p != nullptr) return 3;
    if (ferrous_hotkeys_last_error() == nullptr) return 4;

    Text norm;
    if (ferrous_hotkeys_format("Alt+F4", &norm.p) != FERROUS_HOTKEYS_OK) return 5;
    if (std::string(norm.p).find("\"canonical\":\"Alt+F4\"") == std::string::npos) return 6;

    Text v;
    if (ferrous_hotkeys_validate("", &v.p) != FERROUS_HOTKEYS_OK) return 7;
    if (std::string(v.p).find("\"empty\"") == std::string::npos) return 8;

    Text hit;
    if (ferrous_hotkeys_match(R"({"modifiers":["ctrl"],"key":"1","pressed":true})",
                              R"([])", R"([{"id":"p","hotkey":"Ctrl+1"}])", &hit.p) != FERROUS_HOTKEYS_OK) return 9;
    if (std::string(hit.p).find("play_sound") == std::string::npos) return 10;

    Text c;
    if (ferrous_hotkeys_conflicts_json("[]", nullptr, &c.p) != FERROUS_HOTKEYS_OK) return 11;
    if (std::string(c.p).find("\"ok\":true") == std::string::npos) return 12;
    std::puts("smoke test ok");
    return 0;
}
