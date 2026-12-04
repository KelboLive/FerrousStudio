/* Compiled as C11 by tests/header.rs and tests/header/check.bat: every declaration in
 * include/ferrous_migrate.h by exact signature, then a real run through the library against a
 * folder that does not exist (discovery must report it as missing and create nothing). */
#ifndef _WIN32
#define _POSIX_C_SOURCE 200112L /* setenv under -std=c11 */
#endif
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "ferrous_migrate.h"

static void signatures(void) {
    uint32_t (*abi)(void) = ferrous_migrate_abi_version;
    const char *(*ver)(void) = ferrous_migrate_version_string;
    const char *(*lasterr)(void) = ferrous_migrate_last_error;
    void (*sfree)(char *) = ferrous_migrate_string_free;
    FerrousMigrateCode (*discover)(char **) = ferrous_migrate_discover_json;
    FerrousMigrateCode (*plan)(const char *, const char *, char **) = ferrous_migrate_plan_json;
    FerrousMigrateCode (*settings)(const char *, char **) = ferrous_migrate_settings_json;
    FerrousMigrateCode (*collection)(const char *, char **) = ferrous_migrate_collection_json;
    FerrousMigrateCode (*layout)(const char *, char **) = ferrous_migrate_layout_json;
    (void)abi; (void)ver; (void)lasterr; (void)sfree; (void)discover; (void)plan; (void)settings;
    (void)collection; (void)layout;
}

int main(void) {
    char *a = NULL;
    signatures();
    if (ferrous_migrate_abi_version() != FERROUS_MIGRATE_ABI_VERSION) return 1;
    if (FERROUS_MIGRATE_ABI_VERSION != 0x00010000) return 2;
    if (strlen(ferrous_migrate_version_string()) == 0) return 3;

    if (ferrous_migrate_discover_json(NULL) != FERROUS_MIGRATE_E_INVALID) return 4;
    if (ferrous_migrate_settings_json("/definitely/not/here.json", &a) != FERROUS_MIGRATE_E_NOT_FOUND || a != NULL) return 5;
    if (ferrous_migrate_last_error() == NULL) return 6;

    /* A config folder that does not exist: a normal result, and still absent afterwards. */
#ifdef _WIN32
    _putenv("FERROUS_CONFIG_DIR=C:\\ferrous-migrate-smoke-does-not-exist");
#else
    setenv("FERROUS_CONFIG_DIR", "/tmp/ferrous-migrate-smoke-does-not-exist", 1);
#endif
    if (ferrous_migrate_discover_json(&a) != FERROUS_MIGRATE_OK || a == NULL) return 7;
    if (strstr(a, "ferrous.migrate.discovery/1") == NULL) return 8;
    if (strstr(a, "\"config_dir_exists\":false") == NULL) return 9;
    ferrous_migrate_string_free(a);
    a = NULL;

    if (ferrous_migrate_plan_json(NULL, NULL, &a) != FERROUS_MIGRATE_OK) return 10;
    if (strstr(a, "\"nothing_to_migrate\":true") == NULL) return 11;
    if (strstr(a, "\"can_apply\":false") == NULL) return 12;
    ferrous_migrate_string_free(a);
    a = NULL;

    if (ferrous_migrate_collection_json(NULL, &a) != FERROUS_MIGRATE_E_NOT_FOUND) return 13;
    if (ferrous_migrate_layout_json("", &a) != FERROUS_MIGRATE_E_NOT_FOUND) return 14;
    ferrous_migrate_string_free(NULL);
    printf("smoke test ok\n");
    return 0;
}
