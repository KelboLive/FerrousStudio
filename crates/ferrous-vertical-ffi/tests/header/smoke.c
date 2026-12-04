/* Compiled as C11 by tests/header.rs and tests/header/check.bat: every declaration in
 * include/ferrous_vertical.h by exact signature, then a real run through the library. */
#include <stdio.h>
#include <string.h>

#include "ferrous_vertical.h"

static const char *SCENE =
    "{\"name\":\"Main\",\"items\":["
    "{\"id\":1,\"name\":\"Game\",\"source\":{\"kind\":\"game_capture\",\"program\":\"g.exe\","
    "\"capture_cursor\":true},\"visible\":true,"
    "\"transform\":{\"x\":0.0,\"y\":0.0,\"scale_x\":1.0,\"scale_y\":1.0}},"
    "{\"id\":2,\"name\":\"Cam\",\"source\":{\"kind\":\"video_device\",\"device\":\"Cam\","
    "\"resolution\":[1920,1080]},\"visible\":true,"
    "\"transform\":{\"x\":1400.0,\"y\":700.0,\"scale_x\":0.25,\"scale_y\":0.25}}]}";

static void signatures(void) {
    uint32_t (*abi)(void) = ferrous_vertical_abi_version;
    const char *(*ver)(void) = ferrous_vertical_version_string;
    const char *(*lasterr)(void) = ferrous_vertical_last_error;
    void (*sfree)(char *) = ferrous_vertical_string_free;
    FerrousVerticalCode (*presets)(char **) = ferrous_vertical_presets_json;
    FerrousVerticalCode (*defaults)(const char *, uint32_t, uint32_t, const char *, char **) =
        ferrous_vertical_defaults_json;
    FerrousVerticalCode (*validate)(const char *, uint32_t, uint32_t, char **) =
        ferrous_vertical_validate_json;
    FerrousVerticalCode (*plan)(const char *, uint32_t, uint32_t, char **) =
        ferrous_vertical_plan_json;
    (void)abi; (void)ver; (void)lasterr; (void)sfree; (void)presets; (void)defaults;
    (void)validate; (void)plan;
}

int main(void) {
    char *out = NULL;
    signatures();
    if (ferrous_vertical_abi_version() != FERROUS_VERTICAL_ABI_VERSION) return 1;
    if (FERROUS_VERTICAL_ABI_VERSION != 0x00010000) return 2;
    if (strlen(ferrous_vertical_version_string()) == 0) return 3;

    if (ferrous_vertical_presets_json(&out) != FERROUS_VERTICAL_OK || out == NULL) return 4;
    if (strstr(out, "9x16-1080") == NULL || strstr(out, "\"advisory\":true") == NULL) return 5;
    ferrous_vertical_string_free(out);
    out = NULL;

    if (ferrous_vertical_defaults_json(SCENE, 1080, 1920, "fit", &out) != FERROUS_VERTICAL_OK) return 6;
    if (strstr(out, "ferrous.vertical.defaults/1") == NULL || strstr(out, "\"placements\":[") == NULL) return 7;
    if (strstr(out, "camera_safe") == NULL && strstr(out, "\"role\":\"camera\"") == NULL) return 8;
    ferrous_vertical_string_free(out);
    out = NULL;

    if (ferrous_vertical_validate_json(SCENE, 1080, 1920, &out) != FERROUS_VERTICAL_OK) return 9;
    if (strstr(out, "\"ok\":true") == NULL) return 10;
    ferrous_vertical_string_free(out);
    out = NULL;

    if (ferrous_vertical_validate_json(SCENE, 0, 1920, &out) != FERROUS_VERTICAL_OK) return 11;
    if (strstr(out, "canvas_zero") == NULL) return 12;
    ferrous_vertical_string_free(out);
    out = NULL;

    if (ferrous_vertical_plan_json(SCENE, 720, 1280, &out) != FERROUS_VERTICAL_OK) return 13;
    if (strstr(out, "ferrous.vertical.plan/1") == NULL || strstr(out, "\"cropped\":[") == NULL) return 14;
    ferrous_vertical_string_free(out);
    out = NULL;

    /* Errors, not crashes. */
    if (ferrous_vertical_defaults_json(SCENE, 1080, 1920, "zoom", &out) != FERROUS_VERTICAL_E_MODE) return 15;
    if (ferrous_vertical_defaults_json(SCENE, 10, 10, "fit", &out) != FERROUS_VERTICAL_E_RANGE) return 16;
    if (ferrous_vertical_defaults_json("{}", 1080, 1920, "fit", &out) != FERROUS_VERTICAL_E_SCENE) return 17;
    if (ferrous_vertical_defaults_json(NULL, 1080, 1920, "fit", &out) != FERROUS_VERTICAL_E_INVALID) return 18;
    if (ferrous_vertical_last_error() == NULL) return 19;
    if (out != NULL) return 20;
    ferrous_vertical_string_free(NULL);
    puts("smoke test ok");
    return 0;
}
