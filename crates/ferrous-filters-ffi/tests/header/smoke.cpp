// Compiled as C++17 by tests/header.rs and tests/header/check.bat. The preset calls are not run:
// they would write to the user's config folder.
#include <cstdio>
#include <cstring>
#include <string>

#include "ferrous_filters.h"

namespace {
struct Text {
    char *p = nullptr;
    ~Text() { ferrous_filters_string_free(p); }
};
}  // namespace

int main() {
    static_assert(FERROUS_FILTERS_ABI_VERSION == 0x00010000, "ABI version");
    static_assert(FERROUS_FILTERS_E_RANGE == -9, "codes");
    if (ferrous_filters_abi_version() != FERROUS_FILTERS_ABI_VERSION) return 1;
    if (std::strlen(ferrous_filters_version_string()) == 0) return 2;
    {
        Text bad;
        if (ferrous_filters_describe_json(nullptr, "[]", &bad.p) != FERROUS_FILTERS_E_INVALID) return 3;
        if (bad.p != nullptr) return 4;
        if (ferrous_filters_last_error() == nullptr) return 5;
    }
    Text schema;
    if (ferrous_filters_schema_json(&schema.p) != FERROUS_FILTERS_OK) return 6;
    const std::string s(schema.p);
    if (s.find("\"noise_gate\"") == std::string::npos) return 7;
    if (s.find("\"planned\"") == std::string::npos) return 8;

    Text chain;
    if (ferrous_filters_add("audio", "[]", R"({"kind":"gain","db":3})", &chain.p) != FERROUS_FILTERS_OK) return 9;
    Text rows;
    if (ferrous_filters_describe_json("audio", chain.p, &rows.p) != FERROUS_FILTERS_OK) return 10;
    if (std::string(rows.p).find("Gain \xC2\xB7 3 dB") == std::string::npos) return 11;
    Text patched;
    if (ferrous_filters_patch("audio", chain.p, 0, R"({"db":99})", &patched.p) != FERROUS_FILTERS_E_INVALID) return 12;
    if (patched.p != nullptr) return 13;
    Text moved;
    if (ferrous_filters_move("audio", chain.p, 0, 0, &moved.p) != FERROUS_FILTERS_OK) return 14;
    std::puts("smoke test ok");
    return 0;
}
