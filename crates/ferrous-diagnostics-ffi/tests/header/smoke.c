/* Compiled as C11 by tests/header.rs and tests/header/check.bat: every declaration in
 * include/ferrous_diagnostics.h by exact signature, then a real run through the library. The run
 * writes one bundle into ./fdiag_smoke_out and deletes it again. */
#define _POSIX_C_SOURCE 200809L
#ifdef _WIN32
/* MSVC marks fopen as deprecated under /W4 /WX; the smoke test only reads the archive. */
#define _CRT_SECURE_NO_WARNINGS
#endif
#include <stdio.h>
#include <string.h>
#ifdef _WIN32
#include <direct.h>
#define RMDIR _rmdir
#else
#include <unistd.h>
#define RMDIR rmdir
#endif

#include "ferrous_diagnostics.h"

#define CONFIG                                                                                   \
    "{\"output_dir\":\"fdiag_smoke_out\","                                                       \
    "\"settings_json\":{\"stream\":{\"server\":\"rtmp://live.example/app\","                    \
    "\"key\":\"live_SMOKEKEY_0123456789\"},\"fps\":60},"                                        \
    "\"gpu\":\"Smoke GPU\",\"notes\":\"smoke\",\"versions\":{\"app\":\"0.0.0\"},"               \
    "\"engine_running\":false}"

static void signatures(void) {
    uint32_t (*abi)(void) = ferrous_diagnostics_abi_version;
    const char *(*ver)(void) = ferrous_diagnostics_version_string;
    const char *(*lasterr)(void) = ferrous_diagnostics_last_error;
    void (*sfree)(char *) = ferrous_diagnostics_string_free;
    FerrousDiagnosticsCode (*preview)(const char *, char **) = ferrous_diag_preview_json;
    FerrousDiagnosticsCode (*write)(const char *, char **) = ferrous_diag_write_bundle;
    (void)abi; (void)ver; (void)lasterr; (void)sfree; (void)preview; (void)write;
}

int main(void) {
    char *out = NULL;
    char first[3] = {0, 0, 0};
    FILE *f;
    signatures();
    if (ferrous_diagnostics_abi_version() != FERROUS_DIAGNOSTICS_ABI_VERSION) return 1;
    if (FERROUS_DIAGNOSTICS_ABI_VERSION != 0x00010000) return 2;
    if (strlen(ferrous_diagnostics_version_string()) == 0) return 3;

    if (ferrous_diag_preview_json(NULL, &out) != FERROUS_DIAGNOSTICS_E_INVALID || out != NULL) return 4;
    if (ferrous_diag_write_bundle("", &out) != FERROUS_DIAGNOSTICS_E_INVALID || out != NULL) return 5;
    if (ferrous_diag_write_bundle("{\"max_log_bytes\":5}", &out) != FERROUS_DIAGNOSTICS_E_INVALID) return 6;
    if (ferrous_diagnostics_last_error() == NULL) return 7;

    if (ferrous_diag_preview_json(CONFIG, &out) != FERROUS_DIAGNOSTICS_OK || out == NULL) return 8;
    if (strstr(out, "\"settings.redacted.json\"") == NULL) return 9;
    if (strstr(out, "settings.stream.key") == NULL) return 10;
    if (strstr(out, "SMOKEKEY") != NULL) return 11;
    ferrous_diagnostics_string_free(out);
    out = NULL;

    if (ferrous_diag_write_bundle(CONFIG, &out) != FERROUS_DIAGNOSTICS_OK || out == NULL) return 12;
    f = fopen(out, "rb");
    if (f == NULL) return 13;
    if (fread(first, 1, 2, f) != 2 || strcmp(first, "PK") != 0) return 14;
    fclose(f);
    if (remove(out) != 0) return 15;
    ferrous_diagnostics_string_free(out);
    if (RMDIR("fdiag_smoke_out") != 0) return 16;
    ferrous_diagnostics_string_free(NULL);
    printf("smoke test ok\n");
    return 0;
}
