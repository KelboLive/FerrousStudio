/* Compiled as C11 by tests/header.rs and tests/header/check.bat: every declaration in
 * include/ferrous_templates.h by exact signature, then a real run through the library. */
#include <stdio.h>
#include <string.h>

#include "ferrous_templates.h"

#define ITEM(id, name, source) \
    "{\"id\":" #id ",\"name\":\"" name "\",\"source\":" source ",\"visible\":true," \
    "\"transform\":{\"x\":0.0,\"y\":0.0,\"scale_x\":1.0,\"scale_y\":1.0}}"

static const char *COLLECTION =
    "{\"scenes\":[{\"name\":\"Main\",\"items\":["
    ITEM(5, "Cam", "{\"kind\":\"video_device\",\"device\":\"Cam\"}") ","
    ITEM(6, "Cam copy", "{\"kind\":\"clone\",\"source\":5}")
    "]}],\"current\":0,\"next_id\":7}";

static void signatures(void) {
    uint32_t (*abi)(void) = ferrous_templates_abi_version;
    const char *(*ver)(void) = ferrous_templates_version_string;
    const char *(*lasterr)(void) = ferrous_templates_last_error;
    void (*sfree)(char *) = ferrous_templates_string_free;
    FerrousTemplatesCode (*from_scene)(const char *, const char *, char **) =
        ferrous_templates_from_scene_json;
    FerrousTemplatesCode (*meta)(const char *, const char *, char **) = ferrous_templates_set_meta_json;
    FerrousTemplatesCode (*validate)(const char *, char **) = ferrous_templates_validate_json;
    FerrousTemplatesCode (*apply)(const char *, const char *, const char *, char **) =
        ferrous_templates_apply_json;
    FerrousTemplatesCode (*merge)(const char *, const char *, const char *, char **) =
        ferrous_templates_merge_json;
    FerrousTemplatesCode (*list)(char **) = ferrous_templates_list_json;
    FerrousTemplatesCode (*save)(const char *, const char *) = ferrous_templates_save;
    FerrousTemplatesCode (*load)(const char *, char **) = ferrous_templates_load;
    FerrousTemplatesCode (*del)(const char *) = ferrous_templates_delete;
    FerrousTemplatesCode (*imp)(const char *, char **) = ferrous_templates_import;
    FerrousTemplatesCode (*exp)(const char *, const char *) = ferrous_templates_export;
    (void)abi; (void)ver; (void)lasterr; (void)sfree; (void)from_scene; (void)meta; (void)validate;
    (void)apply; (void)merge; (void)list; (void)save; (void)load; (void)del; (void)imp; (void)exp;
}

int main(void) {
    char *tpl = NULL;
    char *out = NULL;
    signatures();
    if (ferrous_templates_abi_version() != FERROUS_TEMPLATES_ABI_VERSION) return 1;
    if (FERROUS_TEMPLATES_ABI_VERSION != 0x00010000) return 2;
    if (strlen(ferrous_templates_version_string()) == 0) return 3;

    /* Scene -> template. The template has local ids and no collection id. */
    if (ferrous_templates_from_scene_json(COLLECTION, "Main", &tpl) != FERROUS_TEMPLATES_OK || tpl == NULL) return 4;
    if (strncmp(tpl, "{\"schema\":\"ferrous.template/1\"", 30) != 0) return 5;
    if (strstr(tpl, "\"source_count\":2") == NULL || strstr(tpl, "video_device") == NULL) return 6;
    if (strstr(tpl, "\"id\":5") != NULL) return 7;

    if (ferrous_templates_validate_json(tpl, &out) != FERROUS_TEMPLATES_OK) return 8;
    if (strstr(out, "\"ok\":true") == NULL) return 9;
    ferrous_templates_string_free(out);
    out = NULL;

    /* Apply: the name collides, so the scene becomes "Main (2)" with fresh ids. */
    if (ferrous_templates_apply_json(COLLECTION, tpl, NULL, &out) != FERROUS_TEMPLATES_OK) return 10;
    if (strstr(out, "Main (2)") == NULL || strstr(out, "\"scene_index\":1") == NULL) return 11;
    if (strstr(out, "\"missing_kinds\":[]") == NULL) return 12;
    ferrous_templates_string_free(out);
    out = NULL;

    /* A kind this build does not have is reported and skipped. */
    if (ferrous_templates_apply_json(COLLECTION, tpl, "{\"supported_kinds\":[\"clone\"]}", &out) != FERROUS_TEMPLATES_OK) return 13;
    if (strstr(out, "\"missing_kinds\":[\"video_device\"]") == NULL) return 14;
    ferrous_templates_string_free(out);
    out = NULL;

    /* Merge. */
    if (ferrous_templates_merge_json(COLLECTION, COLLECTION, "{\"conflict\":\"rename\"}", &out) != FERROUS_TEMPLATES_OK) return 15;
    if (strstr(out, "Main (2)") == NULL || strstr(out, "\"policy\":\"rename\"") == NULL) return 16;
    ferrous_templates_string_free(out);
    out = NULL;

    /* Store (the test sets FERROUS_TEMPLATES_DIR to a throwaway folder). */
    if (ferrous_templates_save("Smoke", tpl) != FERROUS_TEMPLATES_OK) return 17;
    if (ferrous_templates_save("smoke", tpl) != FERROUS_TEMPLATES_E_CONFLICT) return 18;
    if (ferrous_templates_save("../evil", tpl) != FERROUS_TEMPLATES_E_UNSAFE_NAME) return 19;
    if (ferrous_templates_list_json(&out) != FERROUS_TEMPLATES_OK || strstr(out, "\"Smoke\"") == NULL) return 20;
    ferrous_templates_string_free(out);
    out = NULL;
    if (ferrous_templates_load("Smoke", &out) != FERROUS_TEMPLATES_OK || strcmp(out, tpl) != 0) return 21;
    ferrous_templates_string_free(out);
    out = NULL;
    if (ferrous_templates_delete("Smoke") != FERROUS_TEMPLATES_OK) return 22;
    if (ferrous_templates_load("Smoke", &out) != FERROUS_TEMPLATES_E_NOT_FOUND) return 23;

    /* Errors, not crashes. */
    if (ferrous_templates_apply_json(NULL, tpl, NULL, &out) != FERROUS_TEMPLATES_E_INVALID) return 24;
    if (ferrous_templates_from_scene_json(COLLECTION, "Nope", &out) != FERROUS_TEMPLATES_E_NOT_FOUND) return 25;
    if (ferrous_templates_last_error() == NULL) return 26;
    if (ferrous_templates_validate_json(tpl, NULL) != FERROUS_TEMPLATES_E_INVALID) return 27;
    ferrous_templates_string_free(tpl);
    ferrous_templates_string_free(NULL);
    puts("smoke test ok");
    return 0;
}
