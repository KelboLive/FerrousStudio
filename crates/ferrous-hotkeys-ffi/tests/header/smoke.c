/* Compiled as C11 by tests/header.rs and tests/header/check.bat: every declaration in
 * include/ferrous_hotkeys.h by exact signature, then a real run through the library. */
#include <stdio.h>
#include <string.h>

#include "ferrous_hotkeys.h"

static void signatures(void) {
    uint32_t (*abi)(void) = ferrous_hotkeys_abi_version;
    const char *(*ver)(void) = ferrous_hotkeys_version_string;
    const char *(*lasterr)(void) = ferrous_hotkeys_last_error;
    void (*sfree)(char *) = ferrous_hotkeys_string_free;
    FerrousHotkeysCode (*actions)(char **) = ferrous_hotkeys_actions_json;
    FerrousHotkeysCode (*fmt)(const char *, char **) = ferrous_hotkeys_format;
    FerrousHotkeysCode (*validate)(const char *, char **) = ferrous_hotkeys_validate;
    FerrousHotkeysCode (*conflicts)(const char *, const char *, char **) = ferrous_hotkeys_conflicts_json;
    FerrousHotkeysCode (*match)(const char *, const char *, const char *, char **) = ferrous_hotkeys_match;
    FerrousHotkeysCode (*defaults)(char **) = ferrous_hotkeys_defaults_json;
    (void)abi; (void)ver; (void)lasterr; (void)sfree; (void)actions; (void)fmt; (void)validate;
    (void)conflicts; (void)match; (void)defaults;
}

int main(void) {
    char *a = NULL;
    signatures();
    if (ferrous_hotkeys_abi_version() != FERROUS_HOTKEYS_ABI_VERSION) return 1;
    if (FERROUS_HOTKEYS_ABI_VERSION != 0x00010000) return 2;
    if (strlen(ferrous_hotkeys_version_string()) == 0) return 3;

    if (ferrous_hotkeys_format(NULL, &a) != FERROUS_HOTKEYS_E_INVALID || a != NULL) return 4;
    if (ferrous_hotkeys_format("Ctrl+Banana", &a) != FERROUS_HOTKEYS_E_INVALID) return 5;
    if (ferrous_hotkeys_last_error() == NULL) return 6;

    if (ferrous_hotkeys_format("ctrl + shift + f9", &a) != FERROUS_HOTKEYS_OK || a == NULL) return 7;
    if (strstr(a, "\"canonical\":\"Ctrl+Shift+F9\"") == NULL) return 8;
    ferrous_hotkeys_string_free(a);
    a = NULL;

    if (ferrous_hotkeys_validate("Ctrl+Alt+Delete", &a) != FERROUS_HOTKEYS_OK) return 9;
    if (strstr(a, "\"valid\":false") == NULL || strstr(a, "\"reserved\"") == NULL) return 10;
    ferrous_hotkeys_string_free(a);
    a = NULL;

    if (ferrous_hotkeys_actions_json(&a) != FERROUS_HOTKEYS_OK) return 11;
    if (strstr(a, "\"toggle_recording\"") == NULL || strstr(a, "\"play_sound\"") == NULL) return 12;
    ferrous_hotkeys_string_free(a);
    a = NULL;

    if (ferrous_hotkeys_conflicts_json(
            "[{\"keys\":\"F9\",\"action\":\"save_replay\"},{\"keys\":\"f9\",\"action\":\"transition\"}]",
            NULL, &a) != FERROUS_HOTKEYS_OK) return 13;
    if (strstr(a, "\"duplicate_chord\"") == NULL || strstr(a, "\"ok\":false") == NULL) return 14;
    ferrous_hotkeys_string_free(a);
    a = NULL;

    if (ferrous_hotkeys_match(
            "{\"modifiers\":[],\"key\":\"f9\",\"pressed\":false}",
            "[{\"keys\":\"F9\",\"action\":\"save_replay\"}]", NULL, &a) != FERROUS_HOTKEYS_OK) return 15;
    if (strstr(a, "\"released\":[{") == NULL) return 16;
    ferrous_hotkeys_string_free(a);
    a = NULL;

    if (ferrous_hotkeys_defaults_json(&a) != FERROUS_HOTKEYS_OK || strcmp(a, "[]") != 0) return 17;
    ferrous_hotkeys_string_free(a);
    ferrous_hotkeys_string_free(NULL);
    printf("smoke test ok\n");
    return 0;
}
