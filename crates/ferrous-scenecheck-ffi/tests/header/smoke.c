/* Compiled as C11 by tests/header.rs and tests/header/check.bat: every declaration in
 * include/ferrous_scenecheck.h by exact signature, then a real run through the library: a
 * collection with a duplicate scene name and an unnamed source is checked, one repair is applied
 * by finding id, and the result is checked again. */
#include <stdio.h>
#include <string.h>

#include "ferrous_scenecheck.h"

#define TRANSFORM "{\"x\":0.0,\"y\":0.0,\"scale_x\":1.0,\"scale_y\":1.0}"
#define ITEM(id, name)                                                                         \
    "{\"id\":" #id ",\"name\":\"" name "\",\"source\":{\"kind\":\"test_pattern\",\"width\":8," \
    "\"height\":8},\"visible\":true,\"transform\":" TRANSFORM "}"

static const char *COLLECTION =
    "{\"scenes\":[{\"name\":\"Main\",\"items\":[" ITEM(1, "Cam") "," ITEM(2, "") "]},"
    "{\"name\":\"Main\",\"items\":[" ITEM(3, "Box") "]}],\"current\":0}";

static void signatures(void) {
    uint32_t (*abi)(void) = ferrous_scenecheck_abi_version;
    const char *(*ver)(void) = ferrous_scenecheck_version_string;
    const char *(*lasterr)(void) = ferrous_scenecheck_last_error;
    void (*sfree)(char *) = ferrous_scenecheck_string_free;
    FerrousScenecheckCode (*check)(const char *, const char *, char **) = ferrous_scenecheck_json;
    FerrousScenecheckCode (*fix)(const char *, const char *, const char *, char **) =
        ferrous_scenecheck_fix_json;
    (void)abi; (void)ver; (void)lasterr; (void)sfree; (void)check; (void)fix;
}

int main(void) {
    char *out = NULL;
    signatures();
    if (ferrous_scenecheck_abi_version() != FERROUS_SCENECHECK_ABI_VERSION) return 1;
    if (FERROUS_SCENECHECK_ABI_VERSION != 0x00010000) return 2;
    if (strlen(ferrous_scenecheck_version_string()) == 0) return 3;

    /* Null options are the defaults. */
    if (ferrous_scenecheck_json(COLLECTION, NULL, &out) != FERROUS_SCENECHECK_OK || out == NULL) return 4;
    if (strstr(out, "\"ok\":false") == NULL) return 5;
    if (strstr(out, "\"id\":\"scene_name_duplicate@scenes[1].name\"") == NULL) return 6;
    if (strstr(out, "\"code\":\"source_name_empty\"") == NULL) return 7;
    if (strstr(out, "\"kind\":\"rename_scene\"") == NULL) return 8;
    if (strstr(out, "\"counts\":{\"error\":1,\"info\":0,\"warn\":1}") == NULL) return 9;
    ferrous_scenecheck_string_free(out);
    out = NULL;

    /* Repair only the named finding. */
    if (ferrous_scenecheck_fix_json(COLLECTION, "[\"scene_name_duplicate@scenes[1].name\"]", NULL, &out)
        != FERROUS_SCENECHECK_OK || out == NULL) return 10;
    if (strstr(out, "\"name\":\"Main (2)\"") == NULL) return 11;
    if (strstr(out, "\"skipped\":[]") == NULL) return 12;
    if (strstr(out, "\"name\":\"\"") == NULL) return 13; /* the unnamed source was not named */
    ferrous_scenecheck_string_free(out);
    out = NULL;

    /* An id that is not a finding is skipped, with a reason. */
    if (ferrous_scenecheck_fix_json(COLLECTION, "[\"nope@x\"]", "{\"check_paths\":false}", &out)
        != FERROUS_SCENECHECK_OK) return 14;
    if (strstr(out, "\"reason\"") == NULL) return 15;
    ferrous_scenecheck_string_free(out);
    out = NULL;

    /* Errors: malformed collection, unknown option, null collection. */
    if (ferrous_scenecheck_json("{}", NULL, &out) != FERROUS_SCENECHECK_E_MALFORMED || out != NULL) return 16;
    if (ferrous_scenecheck_json(COLLECTION, "{\"nope\":1}", &out) != FERROUS_SCENECHECK_E_INVALID) return 17;
    if (ferrous_scenecheck_json(NULL, NULL, &out) != FERROUS_SCENECHECK_E_INVALID) return 18;
    if (ferrous_scenecheck_last_error() == NULL) return 19;
    ferrous_scenecheck_string_free(NULL);
    printf("smoke test ok\n");
    return 0;
}
