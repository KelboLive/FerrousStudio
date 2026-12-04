/* Compiled as C11 by tests/header.rs and tests/header/check.bat: every declaration in
 * include/ferrous_automation.h by exact signature, then a real run through the library. */
#include <stdio.h>
#include <string.h>

#include "ferrous_automation.h"

static void signatures(void) {
    uint32_t (*abi)(void) = ferrous_automation_abi_version;
    const char *(*ver)(void) = ferrous_automation_version_string;
    const char *(*lasterr)(void) = ferrous_automation_last_error;
    void (*sfree)(char *) = ferrous_automation_string_free;
    FerrousAutomationCode (*defcfg)(char **) = ferrous_automation_config_json;
    FerrousAutomationCode (*validate)(const char *, char **) = ferrous_automation_validate_json;
    FerrousAutomationCode (*evaluate)(const char *, const char *, const char *, char **) =
        ferrous_automation_evaluate_json;
    (void)abi;
    (void)ver;
    (void)lasterr;
    (void)sfree;
    (void)defcfg;
    (void)validate;
    (void)evaluate;
}

int main(void) {
    static const char *config =
        "{\"schema\":\"ferrous.automation/1\",\"rules\":["
        "{\"id\":\"hello\",\"trigger\":{\"type\":\"on_startup\"},"
        "\"action\":{\"type\":\"notify\",\"text\":\"welcome\"}}]}";
    static const char *startup = "{\"now_ms\":1000,\"kind\":\"startup\"}";
    char *cfg = NULL;
    char *out = NULL;

    signatures();
    if (ferrous_automation_abi_version() != FERROUS_AUTOMATION_ABI_VERSION) return 1;
    if (FERROUS_AUTOMATION_ABI_VERSION != 0x00010000) return 2;
    if (strlen(ferrous_automation_version_string()) == 0) return 3;

    if (ferrous_automation_config_json(&cfg) != FERROUS_AUTOMATION_OK || cfg == NULL) return 4;
    if (strstr(cfg, "ferrous.automation/1") == NULL) return 5;

    if (ferrous_automation_validate_json(cfg, &out) != FERROUS_AUTOMATION_OK || out == NULL)
        return 6;
    if (strstr(out, "\"ok\":true") == NULL) return 7;
    ferrous_automation_string_free(out);
    out = NULL;
    ferrous_automation_string_free(cfg);
    cfg = NULL;

    /* The startup event fires the on_startup rule; a null state is a first run. */
    if (ferrous_automation_evaluate_json(config, startup, NULL, &out) != FERROUS_AUTOMATION_OK)
        return 8;
    if (out == NULL) return 9;
    if (strstr(out, "\"rule_id\":\"hello\"") == NULL) return 10;
    if (strstr(out, "ferrous.automation-state/1") == NULL) return 11;
    ferrous_automation_string_free(out);
    out = NULL;

    /* A tick does not fire a startup rule. */
    if (ferrous_automation_evaluate_json(config, "{\"now_ms\":2000,\"kind\":\"tick\"}", NULL,
                                         &out) != FERROUS_AUTOMATION_OK)
        return 12;
    if (out == NULL) return 13;
    if (strstr(out, "\"rule_id\"") != NULL) return 14;
    ferrous_automation_string_free(out);
    out = NULL;

    /* Null arguments and a bad rule document. */
    if (ferrous_automation_evaluate_json(NULL, startup, NULL, &out) != FERROUS_AUTOMATION_E_INVALID)
        return 15;
    if (ferrous_automation_evaluate_json(config, NULL, NULL, &out) != FERROUS_AUTOMATION_E_INVALID)
        return 16;
    if (ferrous_automation_validate_json(NULL, &out) != FERROUS_AUTOMATION_E_INVALID) return 17;
    if (ferrous_automation_config_json(NULL) != FERROUS_AUTOMATION_E_INVALID) return 18;
    if (ferrous_automation_evaluate_json("{}", "{\"kind\":\"tick\"}", NULL, &out) !=
        FERROUS_AUTOMATION_E_MALFORMED)
        return 19;
    if (ferrous_automation_last_error() == NULL) return 20;

    ferrous_automation_string_free(NULL);
    printf("smoke test ok\n");
    return 0;
}
