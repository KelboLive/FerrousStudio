/* Compiled as C by tests/header.rs and tests/header/check.bat. Exercises every declaration in
 * include/ferrous_autotune.h so a signature mismatch is a compile error, then makes real calls
 * through the shared library using the disabled config (no FFmpeg, no encoder, no GPU). */
#include <stdio.h>
#include <string.h>

#include "ferrous_autotune.h"

static int g_notified = 0;

static void on_notify(void *user) {
    (void)user;
    g_notified++; /* a real shell would post to its GUI thread here */
}

/* Taking each function's address into a typed pointer checks its exact signature. */
static void signatures(void) {
    uint32_t (*abi)(void) = ferrous_autotune_abi_version;
    const char *(*ver)(void) = ferrous_autotune_version_string;
    void (*sfree)(char *) = ferrous_autotune_string_free;
    char *(*lasterr)(void) = ferrous_autotune_last_error;
    FerrousAutotuneCode (*defcfg)(char **) = ferrous_autotune_default_config_json;
    FerrousAutotune *(*start)(const char *, FerrousAutotuneNotifyFn, void *) =
        ferrous_autotune_start;
    FerrousAutotuneCode (*cancel)(FerrousAutotune *) = ferrous_autotune_cancel;
    void (*freeh)(FerrousAutotune *) = ferrous_autotune_free;
    int32_t (*state)(FerrousAutotune *) = ferrous_autotune_state;
    int32_t (*poll)(FerrousAutotune *, FerrousAutotuneEvent *, uint32_t) =
        ferrous_autotune_poll_event;
    FerrousAutotuneCode (*result)(FerrousAutotune *, char **) = ferrous_autotune_result_json;
    (void)abi;
    (void)ver;
    (void)sfree;
    (void)lasterr;
    (void)defcfg;
    (void)start;
    (void)cancel;
    (void)freeh;
    (void)state;
    (void)poll;
    (void)result;
}

static int check(int ok, const char *what) {
    if (!ok) {
        fprintf(stderr, "FAILED: %s\n", what);
    }
    return ok;
}

int main(void) {
    FerrousAutotuneEvent ev;
    FerrousAutotune *h;
    char *json = NULL;
    char *err;
    unsigned long spin;

    signatures();

    if (!check(ferrous_autotune_abi_version() == 0x00010000u, "abi version")) return 1;
    if (!check(strstr(ferrous_autotune_version_string(), "ferrous-autotune-ffi") != NULL,
               "version string"))
        return 1;
    if (!check(FERROUS_AUTOTUNE_EV_DONE == 6 && FERROUS_AUTOTUNE_E_STATE == -2, "constants"))
        return 1;

    /* The default config is JSON and mentions the clip size. */
    if (!check(ferrous_autotune_default_config_json(&json) == FERROUS_AUTOTUNE_OK && json != NULL,
               "default config"))
        return 1;
    if (!check(strstr(json, "\"width\"") != NULL, "default config content")) return 1;
    ferrous_autotune_string_free(json);
    json = NULL;

    /* A bad config fails with a message. */
    if (!check(ferrous_autotune_start("{\"width\": 100}", NULL, NULL) == NULL, "bad config"))
        return 1;
    err = ferrous_autotune_last_error();
    if (!check(err != NULL && strstr(err, "320") != NULL, "error message")) return 1;
    ferrous_autotune_string_free(err);

    /* A disabled run completes at once with one DONE event. */
    h = ferrous_autotune_start("{\"enabled\": false}", on_notify, NULL);
    if (!check(h != NULL, "start disabled")) return 1;
    for (spin = 0; ferrous_autotune_state(h) == FERROUS_AUTOTUNE_STATE_RUNNING; ++spin) {
        if (!check(spin < 4000000000ul, "run never finished")) return 1;
    }
    if (!check(ferrous_autotune_state(h) == FERROUS_AUTOTUNE_STATE_DONE, "state done")) return 1;

    memset(&ev, 0, sizeof ev);
    ev.struct_size = (uint32_t)sizeof ev;
    if (!check(ferrous_autotune_poll_event(h, &ev, 1) == 1, "poll one event")) return 1;
    if (!check(ev.kind == FERROUS_AUTOTUNE_EV_DONE && ev.text != NULL, "done event")) return 1;
    if (!check(strstr(ev.text, "ferrous.autotune/1") != NULL, "event carries the result"))
        return 1;
    ferrous_autotune_string_free(ev.text);

    if (!check(ferrous_autotune_result_json(h, &json) == FERROUS_AUTOTUNE_OK && json != NULL,
               "result_json"))
        return 1;
    if (!check(strstr(json, "ferrous.autotune/1") != NULL, "result schema")) return 1;
    ferrous_autotune_string_free(json);

    if (!check(ferrous_autotune_cancel(h) == FERROUS_AUTOTUNE_OK, "cancel after done")) return 1;
    ferrous_autotune_free(h);
    ferrous_autotune_free(NULL);
    if (!check(g_notified >= 1, "notify was called")) return 1;

    printf("smoke test ok\n");
    return 0;
}
