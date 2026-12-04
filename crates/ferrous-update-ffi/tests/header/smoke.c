/* Compiled as C11 by tests/header.rs and tests/header/check.bat: every declaration in
 * include/ferrous_update.h by exact signature, then a real run through the library. */
#ifdef _WIN32
#define _CRT_SECURE_NO_WARNINGS
#endif
#include <stdio.h>
#include <string.h>

#include "ferrous_update.h"

static void signatures(void) {
    uint32_t (*abi)(void) = ferrous_update_abi_version;
    const char *(*ver)(void) = ferrous_update_version_string;
    const char *(*lasterr)(void) = ferrous_update_last_error;
    void (*sfree)(char *) = ferrous_update_string_free;
    FerrousUpdateCode (*example)(char **) = ferrous_update_manifest_example_json;
    FerrousUpdateCode (*verify)(const char *, const char *, const char *, char **) =
        ferrous_update_verify_manifest_json;
    FerrousUpdateCode (*check)(const char *, const char *, const char *, const char *, const char *, char **) =
        ferrous_update_check_json;
    FerrousUpdateCode (*check_for)(const char *, const char *, const char *, const char *, const char *,
                                   const char *, const char *, const char *, char **) =
        ferrous_update_check_for_json;
    FerrousUpdateCode (*asset)(const char *, const char *, uint64_t, char **) =
        ferrous_update_verify_asset_json;
    (void)abi; (void)ver; (void)lasterr; (void)sfree; (void)example; (void)verify; (void)check;
    (void)check_for; (void)asset;
}

int main(void) {
    char *out = NULL;
    const char *file = "ferrous_update_smoke.bin";
    /* SHA-256("hello") */
    const char *hello_sha = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
    FILE *f;
    signatures();
    if (ferrous_update_abi_version() != FERROUS_UPDATE_ABI_VERSION) return 1;
    if (FERROUS_UPDATE_ABI_VERSION != 0x00010000) return 2;
    if (strlen(ferrous_update_version_string()) == 0) return 3;

    if (ferrous_update_manifest_example_json(&out) != FERROUS_UPDATE_OK || out == NULL) return 4;
    if (strstr(out, "ferrous.update/1") == NULL || strstr(out, "manifest_text") == NULL) return 5;
    ferrous_update_string_free(out);
    out = NULL;

    /* A hash of a file written here: matches, then a wrong hash and a wrong size are specific codes. */
    f = fopen(file, "wb");
    if (f == NULL) return 6;
    fwrite("hello", 1, 5, f);
    fclose(f);
    if (ferrous_update_verify_asset_json(file, hello_sha, 5, &out) != FERROUS_UPDATE_OK || out == NULL) return 7;
    if (strstr(out, "\"ok\":true") == NULL) return 8;
    ferrous_update_string_free(out);
    out = NULL;
    if (ferrous_update_verify_asset_json(file, hello_sha, 6, &out) != FERROUS_UPDATE_E_SIZE_MISMATCH || out != NULL) return 9;
    if (ferrous_update_verify_asset_json(file, "0000000000000000000000000000000000000000000000000000000000000000", 5, &out)
        != FERROUS_UPDATE_E_HASH_MISMATCH) return 10;
    if (ferrous_update_last_error() == NULL) return 11;
    remove(file);

    /* Errors, not crashes. */
    if (ferrous_update_verify_manifest_json(NULL, "x", "y", &out) != FERROUS_UPDATE_E_INVALID) return 12;
    if (ferrous_update_check_json("1.0.0", "stable", "missing.json", "missing.sig",
                                  "0000000000000000000000000000000000000000000000000000000000000000", &out)
        != FERROUS_UPDATE_E_NOT_FOUND) return 13;
    if (ferrous_update_verify_manifest_json("missing.json", "missing.sig", "abcd", &out)
        != FERROUS_UPDATE_E_KEY_LENGTH) return 14;
    ferrous_update_string_free(NULL);
    printf("smoke test ok\n");
    return 0;
}
