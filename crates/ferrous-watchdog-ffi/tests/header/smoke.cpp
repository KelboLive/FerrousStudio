/* Compiled as C++17 by tests/header.rs and tests/header/check.bat: the same header under a C++
 * compiler and a short run through the library. */
#include <cstdio>
#include <cstring>
#include <string>

#include "ferrous_watchdog.h"

int main() {
    char *cfg = nullptr;
    char *out = nullptr;
    if (ferrous_watchdog_abi_version() != FERROUS_WATCHDOG_ABI_VERSION) return 1;
    if (std::strlen(ferrous_watchdog_version_string()) == 0) return 2;

    if (ferrous_watchdog_config_json(&cfg) != FERROUS_WATCHDOG_OK || cfg == nullptr) return 3;
    const std::string document(cfg);
    ferrous_watchdog_string_free(cfg);

    if (document.find("ferrous.watchdog/1") == std::string::npos) return 4;
    if (ferrous_watchdog_validate_json(document.c_str(), &out) != FERROUS_WATCHDOG_OK) return 5;
    const std::string report(out);
    ferrous_watchdog_string_free(out);
    if (report.find("\"ok\":true") == std::string::npos) return 6;

    FerrousWatchdog *wd = ferrous_watchdog_new(document.c_str());
    if (wd == nullptr) return 7;
    const char *sample =
        R"({"now_ms":1000,"output":"running","fps":0,"target_fps":60,"reconnecting":true})";
    if (ferrous_watchdog_push_json(wd, sample, &out) != FERROUS_WATCHDOG_OK) return 8;
    const std::string pushed(out);
    ferrous_watchdog_string_free(out);
    out = nullptr;
    if (pushed.find("\"kind\":\"reconnecting\"") == std::string::npos) return 9;

    if (ferrous_watchdog_reset(wd) != FERROUS_WATCHDOG_OK) return 10;
    if (ferrous_watchdog_active_json(wd, &out) != FERROUS_WATCHDOG_OK) return 11;
    const std::string active(out);
    ferrous_watchdog_string_free(out);
    if (active.find("reconnecting") != std::string::npos) return 12;

    ferrous_watchdog_free(wd);
    ferrous_watchdog_free(nullptr);
    ferrous_watchdog_string_free(nullptr);
    std::printf("smoke test ok\n");
    return 0;
}
