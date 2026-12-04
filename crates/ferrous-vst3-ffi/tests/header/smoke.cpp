/* Compiled as C++ by tests/header.rs and tests/header/check.bat (same source as smoke.c). Exercises every declaration in
 * include/ferrous_vst3.h so a signature mismatch is a compile error, then makes a few real
 * calls through the shared library. */
#include <stdio.h>
#include <string.h>

#include "ferrous_vst3.h"

static void on_resize(void *user, int32_t w, int32_t h) {
    (void)user;
    (void)w;
    (void)h;
}

static void on_scan_progress(void *user, uint32_t scanned, uint32_t total) {
    (void)user;
    (void)scanned;
    (void)total;
}

static int32_t on_scan_cancel(void *user) {
    (void)user;
    return 0;
}

/* Taking each function's address into a typed pointer checks its exact signature. */
static void signatures(void) {
    uint32_t (*abi)(void) = ferrous_vst3_abi_version;
    const char *(*ver)(void) = ferrous_vst3_version_string;
    void (*sfree)(char *) = ferrous_vst3_string_free;
    char *(*lasterr)(void) = ferrous_vst3_last_error;
    FerrousVst3Code (*defpaths)(char **) = ferrous_vst3_default_search_paths_json;
    FerrousVst3Code (*scan)(const char *, char **) = ferrous_vst3_scan_json;
    FerrousVst3Code (*scanex)(const char *, const char *, int32_t, FerrousVst3ScanProgressFn,
                              void *, FerrousVst3ScanCancelFn, void *, char **) =
        ferrous_vst3_scan_ex_json;
    FerrousVst3ScanProgressFn scanprog = on_scan_progress;
    FerrousVst3ScanCancelFn scancel = on_scan_cancel;
    FerrousVst3Code (*load)(const char *, const char *, double, uint32_t, const char *,
                            FerrousVst3Plugin **) = ferrous_vst3_plugin_load;
    void (*destroy)(FerrousVst3Plugin *) = ferrous_vst3_plugin_destroy;
    FerrousVst3Code (*name)(FerrousVst3Plugin *, char **) = ferrous_vst3_plugin_name;
    FerrousVst3Code (*save)(FerrousVst3Plugin *, char **) = ferrous_vst3_plugin_save_state;
    FerrousVst3Code (*params)(FerrousVst3Plugin *, char **) = ferrous_vst3_plugin_params_json;
    FerrousVst3Code (*setp)(FerrousVst3Plugin *, uint32_t, double) = ferrous_vst3_plugin_set_param;
    FerrousVst3Code (*getp)(FerrousVst3Plugin *, uint32_t, double *, char **) =
        ferrous_vst3_plugin_get_param;
    FerrousVst3Code (*progs)(FerrousVst3Plugin *, char **) = ferrous_vst3_plugin_programs_json;
    FerrousVst3Code (*setprog)(FerrousVst3Plugin *, int32_t) = ferrous_vst3_plugin_set_program;
    int32_t (*hased)(FerrousVst3Plugin *) = ferrous_vst3_plugin_has_editor;
    FerrousVst3Code (*open)(FerrousVst3Plugin *, void *, double, FerrousVst3ResizeFn, void *,
                            FerrousVst3Size *) = ferrous_vst3_editor_open;
    FerrousVst3Code (*close)(FerrousVst3Plugin *) = ferrous_vst3_editor_close;
    int32_t (*isopen)(FerrousVst3Plugin *) = ferrous_vst3_editor_is_open;
    FerrousVst3Code (*getsz)(FerrousVst3Plugin *, FerrousVst3Size *) = ferrous_vst3_editor_get_size;
    int32_t (*canrs)(FerrousVst3Plugin *) = ferrous_vst3_editor_can_resize;
    FerrousVst3Code (*setsz)(FerrousVst3Plugin *, int32_t, int32_t, FerrousVst3Size *) =
        ferrous_vst3_editor_set_size;
    FerrousVst3Code (*setdpi)(FerrousVst3Plugin *, double) = ferrous_vst3_editor_set_dpi_scale;
    FerrousVst3ResizeFn cb = on_resize;
    (void)abi; (void)ver; (void)sfree; (void)lasterr; (void)defpaths; (void)scan; (void)scanex;
    (void)scanprog; (void)scancel; (void)load;
    (void)destroy; (void)name; (void)save; (void)params; (void)setp; (void)getp; (void)progs;
    (void)setprog; (void)hased; (void)open; (void)close; (void)isopen; (void)getsz; (void)canrs;
    (void)setsz; (void)setdpi; (void)cb;
}

int main(void) {
    char *paths = NULL;
    char *err = NULL;
    FerrousVst3Plugin *plugin = NULL;
    FerrousVst3Code code;

    signatures();
    if (ferrous_vst3_abi_version() != 0x00010000u) {
        return 1;
    }
    if (strncmp(ferrous_vst3_version_string(), "ferrous-vst3-ffi ", 17) != 0) {
        return 2;
    }
    if (ferrous_vst3_default_search_paths_json(&paths) != FERROUS_VST3_OK || paths == NULL) {
        return 3;
    }
    ferrous_vst3_string_free(paths);
    paths = NULL;

    /* No folders, no cache, no callbacks: the empty scan is a valid, cheap call. */
    if (ferrous_vst3_scan_ex_json("[]", NULL, 0, NULL, NULL, NULL, NULL, &paths) !=
            FERROUS_VST3_OK ||
        paths == NULL) {
        return 6;
    }
    ferrous_vst3_string_free(paths);

    code = ferrous_vst3_plugin_load("no-such-plugin.vst3", "00000000000000000000000000000000",
                                    48000.0, 512, NULL, &plugin);
    if (code != FERROUS_VST3_E_LOAD || plugin != NULL) {
        return 4;
    }
    err = ferrous_vst3_last_error();
    if (err == NULL) {
        return 5;
    }
    ferrous_vst3_string_free(err);
    ferrous_vst3_plugin_destroy(NULL);
    printf("ferrous_vst3.h smoke test ok\n");
    return 0;
}
