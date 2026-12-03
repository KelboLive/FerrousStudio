/* Compiled as C11 by tests/header.rs and tests/header/check.bat: every declaration in
 * include/ferrous_obsimport.h by exact signature, then real calls through the library. */
#include <stdio.h>
#include <string.h>

#include "ferrous_obsimport.h"

static void signatures(void) {
    uint32_t (*abi)(void) = ferrous_obsimport_abi_version;
    const char *(*ver)(void) = ferrous_obsimport_version_string;
    const char *(*lasterr)(void) = ferrous_obsimport_last_error;
    void (*sfree)(char *) = ferrous_obsimport_string_free;
    FerrousObsimportCode (*detect)(char **) = ferrous_obs_detect_json;
    FerrousObsimportCode (*scan)(const char *, char **) = ferrous_obs_scan_json;
    FerrousObsimportCode (*ifile)(const char *, char **) = ferrous_obs_import_file;
    FerrousObsimportCode (*ijson)(const char *, char **) = ferrous_obs_import_json;
    FerrousObsimportCode (*prof)(const char *, char **) = ferrous_obs_apply_profile;
    FerrousObsimportCode (*onto)(const char *, const char *, char **) = ferrous_obs_apply_profile_onto;
    (void)abi; (void)ver; (void)lasterr; (void)sfree; (void)detect; (void)scan; (void)ifile;
    (void)ijson; (void)prof; (void)onto;
}

static const char *COLLECTION =
    "{\"name\":\"t\",\"scene_order\":[{\"name\":\"S\"}],\"sources\":["
    "{\"id\":\"scene\",\"name\":\"S\",\"settings\":{\"items\":[{\"name\":\"C\"}]}},"
    "{\"id\":\"color_source_v3\",\"name\":\"C\",\"settings\":{}}]}";

int main(void) {
    char *out = NULL;
    signatures();
    if (ferrous_obsimport_abi_version() != FERROUS_OBSIMPORT_ABI_VERSION) return 1;
    if (FERROUS_OBSIMPORT_ABI_VERSION != 0x00010000) return 2;
    if (strlen(ferrous_obsimport_version_string()) == 0) return 3;

    if (ferrous_obs_import_json(COLLECTION, &out) != FERROUS_OBSIMPORT_OK || out == NULL) return 4;
    if (strstr(out, "\"collection\"") == NULL || strstr(out, "\"report\"") == NULL) return 5;
    ferrous_obsimport_string_free(out);
    out = NULL;

    if (ferrous_obs_import_json("not json", &out) != FERROUS_OBSIMPORT_E_FORMAT) return 6;
    if (out != NULL) return 7;
    if (ferrous_obsimport_last_error() == NULL) return 8;
    if (ferrous_obs_import_file(NULL, &out) != FERROUS_OBSIMPORT_E_INVALID) return 9;

    if (ferrous_obs_scan_json("/nonexistent/obs-studio", &out) != FERROUS_OBSIMPORT_OK) return 10;
    if (out == NULL || strstr(out, "\"found\":false") == NULL) return 11;
    ferrous_obsimport_string_free(out);
    out = NULL;

    if (ferrous_obs_detect_json(&out) != FERROUS_OBSIMPORT_OK || out == NULL) return 12;
    ferrous_obsimport_string_free(out);

    ferrous_obsimport_string_free(NULL);
    printf("smoke test ok\n");
    return 0;
}
