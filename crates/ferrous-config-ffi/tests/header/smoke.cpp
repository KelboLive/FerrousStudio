// Compiled as C++17 by tests/header.rs and tests/header/check.bat.
#include <cstdio>
#include <cstring>

#include "ferrous_config.h"

static void signatures() {
    uint32_t (*abi)(void) = ferrous_config_abi_version;
    const char *(*ver)(void) = ferrous_config_version_string;
    const char *(*lasterr)(void) = ferrous_config_last_error;
    void (*sfree)(char *) = ferrous_config_string_free;
    FerrousConfigCode (*schema)(char **) = ferrous_config_schema_json;
    FerrousConfigCode (*validate)(const char *, char **) = ferrous_config_validate_json;
    FerrousConfigCode (*plist)(char **) = ferrous_config_presets_json;
    FerrousConfigCode (*psave)(const char *, const char *) = ferrous_config_preset_save;
    FerrousConfigCode (*pload)(const char *, char **) = ferrous_config_preset_load;
    FerrousConfigCode (*pdel)(const char *) = ferrous_config_preset_delete;
    FerrousConfigCode (*pimp)(const char *, char **) = ferrous_config_preset_import;
    FerrousConfigCode (*pexp)(const char *, const char *) = ferrous_config_preset_export;
    FerrousConfigCode (*redact)(const char *, char **) = ferrous_config_redact_json;
    FerrousConfigCode (*clean)(bool, char **) = ferrous_config_cleanup_json;
    (void)abi; (void)ver; (void)lasterr; (void)sfree; (void)schema; (void)validate; (void)plist;
    (void)psave; (void)pload; (void)pdel; (void)pimp; (void)pexp; (void)redact; (void)clean;
}

int main() {
    signatures();
    char *out = nullptr;
    if (ferrous_config_abi_version() != FERROUS_CONFIG_ABI_VERSION) return 1;
    if (strlen(ferrous_config_version_string()) == 0) return 2;
    if (ferrous_config_schema_json(&out) != FERROUS_CONFIG_OK || out == nullptr) return 3;
    if (strstr(out, "ferrous.config.schema/1") == nullptr) return 4;
    ferrous_config_string_free(out);
    out = nullptr;
    if (ferrous_config_validate_json("{\"video\":{\"fps\":59}}", &out) != FERROUS_CONFIG_OK) return 5;
    if (strstr(out, "\"ok\":false") == nullptr) return 6;
    ferrous_config_string_free(out);
    out = nullptr;
    if (ferrous_config_validate_json(nullptr, &out) != FERROUS_CONFIG_E_INVALID) return 7;
    if (out != nullptr) return 8;
    if (ferrous_config_last_error() == nullptr) return 9;
    if (ferrous_config_redact_json("{\"stream\":{\"key\":\"abc\"}}", &out) != FERROUS_CONFIG_OK) return 10;
    if (strstr(out, "abc") != nullptr || strstr(out, "<redacted>") == nullptr) return 11;
    ferrous_config_string_free(out);
    if (ferrous_config_cleanup_json(false, &out) != FERROUS_CONFIG_OK) return 12;
    if (strstr(out, "\"recordings\"") == nullptr) return 13;
    ferrous_config_string_free(out);
    ferrous_config_string_free(nullptr);
    printf("smoke test ok\n");
    return 0;
}
