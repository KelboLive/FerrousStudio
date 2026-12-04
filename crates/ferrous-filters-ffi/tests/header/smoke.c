/* Compiled as C11 by tests/header.rs and tests/header/check.bat: every declaration in
 * include/ferrous_filters.h by exact signature, then a real run through the library. The preset
 * calls are only checked by signature: running them would write to the user's config folder. */
#include <stdio.h>
#include <string.h>

#include "ferrous_filters.h"

static void signatures(void) {
    uint32_t (*abi)(void) = ferrous_filters_abi_version;
    const char *(*ver)(void) = ferrous_filters_version_string;
    const char *(*lasterr)(void) = ferrous_filters_last_error;
    void (*sfree)(char *) = ferrous_filters_string_free;
    FerrousFiltersCode (*schema)(char **) = ferrous_filters_schema_json;
    FerrousFiltersCode (*validate)(const char *, const char *, char **) = ferrous_filters_validate_json;
    FerrousFiltersCode (*paths)(const char *, const char *, char **) = ferrous_filters_check_paths_json;
    FerrousFiltersCode (*add)(const char *, const char *, const char *, char **) = ferrous_filters_add;
    FerrousFiltersCode (*rem)(const char *, const char *, uint32_t, char **) = ferrous_filters_remove;
    FerrousFiltersCode (*mv)(const char *, const char *, uint32_t, uint32_t, char **) = ferrous_filters_move;
    FerrousFiltersCode (*en)(const char *, const char *, uint32_t, bool, char **) = ferrous_filters_set_enabled;
    FerrousFiltersCode (*patch)(const char *, const char *, uint32_t, const char *, char **) = ferrous_filters_patch;
    FerrousFiltersCode (*desc)(const char *, const char *, char **) = ferrous_filters_describe_json;
    FerrousFiltersCode (*plist)(char **) = ferrous_filters_presets_json;
    FerrousFiltersCode (*psave)(const char *, const char *, const char *) = ferrous_filters_preset_save;
    FerrousFiltersCode (*pload)(const char *, char **) = ferrous_filters_preset_load;
    FerrousFiltersCode (*pdel)(const char *) = ferrous_filters_preset_delete;
    FerrousFiltersCode (*pimp)(const char *, char **) = ferrous_filters_preset_import;
    FerrousFiltersCode (*pexp)(const char *, const char *) = ferrous_filters_preset_export;
    (void)abi; (void)ver; (void)lasterr; (void)sfree; (void)schema; (void)validate; (void)paths;
    (void)add; (void)rem; (void)mv; (void)en; (void)patch; (void)desc; (void)plist; (void)psave;
    (void)pload; (void)pdel; (void)pimp; (void)pexp;
}

int main(void) {
    char *a = NULL;
    char *b = NULL;
    signatures();
    if (ferrous_filters_abi_version() != FERROUS_FILTERS_ABI_VERSION) return 1;
    if (FERROUS_FILTERS_ABI_VERSION != 0x00010000) return 2;
    if (strlen(ferrous_filters_version_string()) == 0) return 3;

    if (ferrous_filters_validate_json(NULL, "[]", &a) != FERROUS_FILTERS_E_INVALID || a != NULL) return 4;
    if (ferrous_filters_validate_json("video", "", &a) != FERROUS_FILTERS_E_INVALID) return 5;
    if (ferrous_filters_validate_json("both", "[]", &a) != FERROUS_FILTERS_E_INVALID) return 6;
    if (ferrous_filters_last_error() == NULL) return 7;

    if (ferrous_filters_schema_json(&a) != FERROUS_FILTERS_OK || a == NULL) return 8;
    if (strstr(a, "ferrous.filters.schema/1") == NULL) return 9;
    if (strstr(a, "\"chroma_key\"") == NULL || strstr(a, "\"vst3\"") == NULL) return 10;
    ferrous_filters_string_free(a);
    a = NULL;

    if (ferrous_filters_validate_json("video", "[]", &a) != FERROUS_FILTERS_OK) return 11;
    if (strstr(a, "\"ok\":true") == NULL) return 12;
    ferrous_filters_string_free(a);
    a = NULL;

    if (ferrous_filters_add("video", "[]", "{\"kind\":\"chroma_key\"}", &a) != FERROUS_FILTERS_OK) return 13;
    if (ferrous_filters_add("video", a, "{\"kind\":\"scroll\"}", &b) != FERROUS_FILTERS_OK) return 14;
    ferrous_filters_string_free(a);
    a = NULL;
    if (ferrous_filters_move("video", b, 1, 0, &a) != FERROUS_FILTERS_OK) return 15;
    ferrous_filters_string_free(b);
    b = NULL;
    if (ferrous_filters_set_enabled("video", a, 0, false, &b) != FERROUS_FILTERS_OK) return 16;
    ferrous_filters_string_free(a);
    a = NULL;
    if (ferrous_filters_remove("video", b, 5, &a) != FERROUS_FILTERS_E_RANGE || a != NULL) return 17;
    if (ferrous_filters_describe_json("video", b, &a) != FERROUS_FILTERS_OK) return 18;
    if (strstr(a, "Chroma Key \xC2\xB7 similarity 400") == NULL) return 19;
    if (strstr(a, "\"enabled\":false") == NULL) return 20;
    ferrous_filters_string_free(a);
    ferrous_filters_string_free(b);
    ferrous_filters_string_free(NULL);
    printf("smoke test ok\n");
    return 0;
}
