/* Compiled as C11 by tests/header.rs and tests/header/check.bat: every declaration in
 * include/ferrous_watchdog.h by exact signature, then a real run through the library. */
#include <stdio.h>
#include <string.h>

#include "ferrous_watchdog.h"

static void signatures(void) {
    uint32_t (*abi)(void) = ferrous_watchdog_abi_version;
    const char *(*ver)(void) = ferrous_watchdog_version_string;
    const char *(*lasterr)(void) = ferrous_watchdog_last_error;
    void (*sfree)(char *) = ferrous_watchdog_string_free;
    FerrousWatchdogCode (*defcfg)(char **) = ferrous_watchdog_config_json;
    FerrousWatchdogCode (*validate)(const char *, char **) = ferrous_watchdog_validate_json;
    FerrousWatchdog *(*create)(const char *) = ferrous_watchdog_new;
    void (*destroy)(FerrousWatchdog *) = ferrous_watchdog_free;
    FerrousWatchdogCode (*reset)(const FerrousWatchdog *) = ferrous_watchdog_reset;
    FerrousWatchdogCode (*getcfg)(const FerrousWatchdog *, char **) =
        ferrous_watchdog_get_config_json;
    FerrousWatchdogCode (*push)(const FerrousWatchdog *, const char *, char **) =
        ferrous_watchdog_push_json;
    FerrousWatchdogCode (*active)(const FerrousWatchdog *, char **) =
        ferrous_watchdog_active_json;
    (void)abi;
    (void)ver;
    (void)lasterr;
    (void)sfree;
    (void)defcfg;
    (void)validate;
    (void)create;
    (void)destroy;
    (void)reset;
    (void)getcfg;
    (void)push;
    (void)active;
}

int main(void) {
    char *cfg = NULL;
    char *out = NULL;
    char *active = NULL;
    char sample[256];
    FerrousWatchdog *wd = NULL;
    int i;

    signatures();
    if (ferrous_watchdog_abi_version() != FERROUS_WATCHDOG_ABI_VERSION) return 1;
    if (FERROUS_WATCHDOG_ABI_VERSION != 0x00010000) return 2;
    if (strlen(ferrous_watchdog_version_string()) == 0) return 3;

    if (ferrous_watchdog_config_json(&cfg) != FERROUS_WATCHDOG_OK || cfg == NULL) return 4;
    if (strstr(cfg, "ferrous.watchdog/1") == NULL) return 5;

    if (ferrous_watchdog_validate_json(cfg, &out) != FERROUS_WATCHDOG_OK || out == NULL) return 6;
    if (strstr(out, "\"ok\":true") == NULL) return 7;
    ferrous_watchdog_string_free(out);
    out = NULL;

    wd = ferrous_watchdog_new(cfg);
    if (wd == NULL) return 8;
    ferrous_watchdog_string_free(cfg);
    cfg = NULL;

    /* Three consecutive bad fps samples start one low_fps incident, not before. */
    for (i = 1; i <= 3; i++) {
        int n = snprintf(sample, sizeof sample,
                         "{\"now_ms\":%d,\"output\":\"running\",\"fps\":30,\"target_fps\":60}",
                         i * 1000);
        if (n <= 0 || (size_t)n >= sizeof sample) return 9;
        if (ferrous_watchdog_push_json(wd, sample, &out) != FERROUS_WATCHDOG_OK) return 10;
        if (out == NULL) return 11;
        if (i < 3 && strstr(out, "low_fps") != NULL) return 12;
        if (i == 3 && strstr(out, "low_fps") == NULL) return 13;
        ferrous_watchdog_string_free(out);
        out = NULL;
    }

    if (ferrous_watchdog_active_json(wd, &active) != FERROUS_WATCHDOG_OK || active == NULL)
        return 14;
    if (strstr(active, "\"id\":\"low_fps\"") == NULL) return 15;
    ferrous_watchdog_string_free(active);
    active = NULL;

    if (ferrous_watchdog_reset(wd) != FERROUS_WATCHDOG_OK) return 16;
    if (ferrous_watchdog_active_json(wd, &active) != FERROUS_WATCHDOG_OK || active == NULL)
        return 17;
    if (strstr(active, "low_fps") != NULL) return 18;
    ferrous_watchdog_string_free(active);
    active = NULL;

    if (ferrous_watchdog_get_config_json(wd, &out) != FERROUS_WATCHDOG_OK || out == NULL)
        return 19;
    if (strstr(out, "min_ratio") == NULL) return 20;
    ferrous_watchdog_string_free(out);
    out = NULL;

    ferrous_watchdog_free(wd);
    wd = NULL;

    if (ferrous_watchdog_validate_json(NULL, &out) != FERROUS_WATCHDOG_E_INVALID || out != NULL)
        return 21;
    if (ferrous_watchdog_active_json(NULL, &out) != FERROUS_WATCHDOG_E_INVALID) return 22;
    if (ferrous_watchdog_push_json(NULL, "{}", &out) != FERROUS_WATCHDOG_E_INVALID) return 23;
    if (ferrous_watchdog_reset(NULL) != FERROUS_WATCHDOG_E_INVALID) return 24;
    if (ferrous_watchdog_new("{\"fps\":{\"min_ratio\":5}}") != NULL) return 25;
    if (ferrous_watchdog_last_error() == NULL) return 26;

    wd = ferrous_watchdog_new(NULL);
    if (wd == NULL) return 27;
    ferrous_watchdog_free(wd);
    wd = NULL;
    ferrous_watchdog_free(NULL);
    ferrous_watchdog_string_free(NULL);
    printf("smoke test ok\n");
    return 0;
}
