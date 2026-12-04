/* Compiled as C++17 by tests/header.rs and tests/header/check.bat: the same header under a C++
 * compiler and a short run through the library. */
#include <cstdio>
#include <cstring>
#include <string>

#include "ferrous_automation.h"

int main() {
    char *cfg = nullptr;
    char *out = nullptr;
    if (ferrous_automation_abi_version() != FERROUS_AUTOMATION_ABI_VERSION) return 1;
    if (std::strlen(ferrous_automation_version_string()) == 0) return 2;

    if (ferrous_automation_config_json(&cfg) != FERROUS_AUTOMATION_OK || cfg == nullptr) return 3;
    const std::string empty(cfg);
    ferrous_automation_string_free(cfg);

    if (empty.find("ferrous.automation/1") == std::string::npos) return 4;
    if (ferrous_automation_validate_json(empty.c_str(), &out) != FERROUS_AUTOMATION_OK) return 5;
    const std::string report(out);
    ferrous_automation_string_free(out);
    if (report.find("\"ok\":true") == std::string::npos) return 6;

    const char *config =
        R"({"schema":"ferrous.automation/1","rules":[
            {"id":"live","name":"Went live",
             "trigger":{"type":"on_output","output":"streaming","state":"start"},
             "action":{"type":"switch_scene","scene":"Live"}}]})";
    if (ferrous_automation_validate_json(config, &out) != FERROUS_AUTOMATION_OK) return 7;
    const std::string valid(out);
    ferrous_automation_string_free(out);
    if (valid.find("\"ok\":true") == std::string::npos) return 8;

    /* The first output event is only the baseline. */
    if (ferrous_automation_evaluate_json(
            config, R"({"now_ms":1,"kind":"output","output":"streaming","active":true})", nullptr,
            &out) != FERROUS_AUTOMATION_OK)
        return 9;
    std::string first(out);
    ferrous_automation_string_free(out);
    out = nullptr;
    if (first.find("\"rule_id\"") != std::string::npos) return 10;

    /* The level repeating is not an edge either. */
    if (ferrous_automation_evaluate_json(
            config, R"({"now_ms":2,"kind":"output","output":"streaming","active":true})", nullptr,
            &out) != FERROUS_AUTOMATION_OK)
        return 11;
    std::string again(out);
    ferrous_automation_string_free(out);
    out = nullptr;
    if (again.find("\"rule_id\"") != std::string::npos) return 12;

    if (ferrous_automation_validate_json("{", &out) != FERROUS_AUTOMATION_OK) return 13;
    const std::string broken(out);
    ferrous_automation_string_free(out);
    if (broken.find("\"ok\":false") == std::string::npos) return 14;

    ferrous_automation_string_free(nullptr);
    std::printf("smoke test ok\n");
    return 0;
}
