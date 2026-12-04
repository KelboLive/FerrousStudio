/* Compiled as C11 by tests/header.rs and tests/header/check.bat: every declaration in
 * include/ferrous_multiview.h by exact signature, then a real run through the library. */
#include <stdio.h>
#include <string.h>

#include "ferrous_multiview.h"

static void signatures(void) {
    uint32_t (*abi)(void) = ferrous_multiview_abi_version;
    const char *(*ver)(void) = ferrous_multiview_version_string;
    const char *(*lasterr)(void) = ferrous_multiview_last_error;
    void (*sfree)(char *) = ferrous_multiview_string_free;
    FerrousMultiviewCode (*config)(char **) = ferrous_multiview_config_json;
    FerrousMultiviewCode (*validate)(const char *, char **) = ferrous_multiview_validate_json;
    FerrousMultiviewCode (*geometry)(const char *, uint32_t, uint32_t, char **) =
        ferrous_multiview_geometry_json;
    (void)abi; (void)ver; (void)lasterr; (void)sfree; (void)config; (void)validate; (void)geometry;
}

int main(void) {
    char *cfg = NULL;
    char *out = NULL;
    signatures();
    if (ferrous_multiview_abi_version() != FERROUS_MULTIVIEW_ABI_VERSION) return 1;
    if (FERROUS_MULTIVIEW_ABI_VERSION != 0x00010000) return 2;
    if (strlen(ferrous_multiview_version_string()) == 0) return 3;

    if (ferrous_multiview_config_json(&cfg) != FERROUS_MULTIVIEW_OK || cfg == NULL) return 4;
    if (strstr(cfg, "ferrous.multiview/1") == NULL) return 5;

    if (ferrous_multiview_validate_json(cfg, &out) != FERROUS_MULTIVIEW_OK || out == NULL) return 6;
    if (strstr(out, "\"ok\":true") == NULL) return 7;
    ferrous_multiview_string_free(out);
    out = NULL;

    if (ferrous_multiview_geometry_json(cfg, 1920, 1080, &out) != FERROUS_MULTIVIEW_OK) return 8;
    if (strstr(out, "\"columns\":1") == NULL) return 9;
    ferrous_multiview_string_free(out);
    out = NULL;

    if (ferrous_multiview_geometry_json(cfg, 10, 10, &out) != FERROUS_MULTIVIEW_E_RANGE || out != NULL) return 10;
    if (ferrous_multiview_geometry_json("{\"columns\":9}", 1920, 1080, &out) != FERROUS_MULTIVIEW_E_CONFIG) return 11;
    if (ferrous_multiview_last_error() == NULL) return 12;
    if (ferrous_multiview_validate_json(NULL, &out) != FERROUS_MULTIVIEW_E_INVALID) return 13;
    ferrous_multiview_string_free(cfg);
    ferrous_multiview_string_free(NULL);
    printf("smoke test ok\n");
    return 0;
}
