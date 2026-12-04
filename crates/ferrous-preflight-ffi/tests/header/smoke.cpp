// Compiled as C++17 by tests/header.rs and tests/header/check.bat.
#include <chrono>
#include <cstdio>
#include <cstring>
#include <string>
#include <thread>

#include "ferrous_preflight.h"

namespace {
struct Result {
    char *p = nullptr;
    ~Result() { ferrous_preflight_string_free(p); }
};
}  // namespace

int main() {
    static_assert(FERROUS_PREFLIGHT_ABI_VERSION == 0x00010000, "ABI version");
    if (ferrous_preflight_abi_version() != FERROUS_PREFLIGHT_ABI_VERSION) return 1;
    if (std::strlen(ferrous_preflight_version_string()) == 0) return 2;
    if (ferrous_preflight_start("", nullptr, nullptr) != nullptr) return 3;

    FerrousPreflight *h = ferrous_preflight_start("{\"checks\":[\"obs_host\"]}", nullptr, nullptr);
    if (h == nullptr) return 4;
    FerrousPreflightEvent ev[4] = {};
    uint64_t dropped = 0;
    bool done = false;
    int seen = 0;
    for (int i = 0; i < 1000 && !done; ++i) {
        int n = ferrous_preflight_poll_event(h, ev, 4, &dropped);
        if (n < 0) return 5;
        for (int k = 0; k < n; ++k) {
            ++seen;
            if (ev[k].kind == FERROUS_PREFLIGHT_EVENT_DONE) done = true;
            if (ev[k].kind == FERROUS_PREFLIGHT_EVENT_FAILED) return 6;
        }
        if (!done) std::this_thread::sleep_for(std::chrono::milliseconds(10));
    }
    if (!done || seen < 3) return 7;
    Result r;
    if (ferrous_preflight_result_json(h, &r.p) != FERROUS_PREFLIGHT_OK) return 8;
    if (std::string(r.p).find("\"checks\"") == std::string::npos) return 9;
    ferrous_preflight_free(h);
    std::printf("smoke test ok\n");
    return 0;
}
