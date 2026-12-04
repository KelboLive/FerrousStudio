/* Compiled as C11 by tests/header.rs and tests/header/check.bat: every declaration in
 * include/ferrous_chatrules.h by exact signature, then a real run through the library. */
#include <stdio.h>
#include <string.h>

#include "ferrous_chatrules.h"

static void signatures(void) {
    uint32_t (*abi)(void) = ferrous_chatrules_abi_version;
    const char *(*ver)(void) = ferrous_chatrules_version_string;
    const char *(*lasterr)(void) = ferrous_chatrules_last_error;
    void (*sfree)(char *) = ferrous_chatrules_string_free;
    FerrousChatrulesCode (*config)(char **) = ferrous_chatrules_config_json;
    FerrousChatrulesCode (*validate)(const char *, char **) = ferrous_chatrules_validate_json;
    FerrousChatrulesCode (*evaluate)(const char *, const char *, const char *, char **) =
        ferrous_chatrules_evaluate_json;
    (void)abi; (void)ver; (void)lasterr; (void)sfree; (void)config; (void)validate; (void)evaluate;
}

int main(void) {
    char *rules = NULL;
    char *out = NULL;
    char *next = NULL;
    const char *event =
        "{\"kind\":\"message\",\"user\":{\"id\":\"1\",\"name\":\"Ann\",\"roles\":[]},"
        "\"text\":\"!hi there\",\"now_ms\":1000}";
    const char *bad_rules = "{\"schema\":\"ferrous.chatrules/1\",\"commands\":[{\"trigger\":\"!help\","
                            "\"action\":{\"type\":\"none\"}}]}";
    signatures();
    if (ferrous_chatrules_abi_version() != FERROUS_CHATRULES_ABI_VERSION) return 1;
    if (FERROUS_CHATRULES_ABI_VERSION != 0x00010000) return 2;
    if (strlen(ferrous_chatrules_version_string()) == 0) return 3;

    if (ferrous_chatrules_config_json(&rules) != FERROUS_CHATRULES_OK || rules == NULL) return 4;
    if (strstr(rules, "ferrous.chatrules/1") == NULL) return 5;

    /* The defaults validate, and evaluate leaves a message alone. */
    if (ferrous_chatrules_validate_json(rules, &out) != FERROUS_CHATRULES_OK || out == NULL) return 6;
    if (strstr(out, "\"ok\":true") == NULL) return 7;
    ferrous_chatrules_string_free(out);
    out = NULL;
    if (ferrous_chatrules_evaluate_json(rules, event, "{}", &out) != FERROUS_CHATRULES_OK || out == NULL) return 8;
    if (strstr(out, "\"drop\":false") == NULL || strstr(out, "\"state\"") == NULL) return 9;
    ferrous_chatrules_string_free(out);
    out = NULL;
    ferrous_chatrules_string_free(rules);

    /* A reserved trigger is data in `errors`, not a call error. */
    if (ferrous_chatrules_validate_json(bad_rules, &out) != FERROUS_CHATRULES_OK) return 10;
    if (strstr(out, "reserved_trigger") == NULL) return 11;
    ferrous_chatrules_string_free(out);
    out = NULL;

    /* Errors, not crashes. */
    if (ferrous_chatrules_evaluate_json(NULL, event, "{}", &out) != FERROUS_CHATRULES_E_INVALID) return 12;
    if (ferrous_chatrules_evaluate_json("{\"schema\":\"x/1\"}", event, "{}", &out) != FERROUS_CHATRULES_E_SCHEMA) return 13;
    if (ferrous_chatrules_last_error() == NULL) return 14;
    if (ferrous_chatrules_evaluate_json("{\"schema\":\"ferrous.chatrules/1\"}", "{\"kind\":\"message\"}", "{}", &next)
        != FERROUS_CHATRULES_E_MALFORMED) return 15;
    ferrous_chatrules_string_free(NULL);
    printf("smoke test ok\n");
    return 0;
}
