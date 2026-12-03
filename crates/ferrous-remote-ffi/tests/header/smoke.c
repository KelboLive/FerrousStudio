/* Compiled as C11 by tests/header.rs and tests/header/check.bat: every declaration in
 * include/ferrous_remote.h by exact signature, then real calls through the library. */
#include <stdio.h>
#include <string.h>
#include <time.h>

#include "ferrous_remote.h"

static void on_wake(void *user) {
    ++*(int *)user;
}

static void signatures(void) {
    uint32_t (*abi)(void) = ferrous_remote_abi_version;
    const char *(*ver)(void) = ferrous_remote_version_string;
    const char *(*lasterr)(void) = ferrous_remote_last_error;
    void (*sfree)(char *) = ferrous_remote_string_free;
    FerrousRemote *(*start)(const char *, FerrousRemoteWakeFn, void *) = ferrous_remote_start;
    FerrousRemoteCode (*stop)(FerrousRemote *) = ferrous_remote_stop;
    void (*freeh)(FerrousRemote *) = ferrous_remote_free;
    int32_t (*state)(FerrousRemote *) = ferrous_remote_poll_state;
    FerrousRemoteCode (*status)(FerrousRemote *, char **) = ferrous_remote_status_json;
    int32_t (*poll)(FerrousRemote *, FerrousRemoteCall *, uint32_t, uint64_t *) = ferrous_remote_poll_call;
    FerrousRemoteCode (*reply)(FerrousRemote *, uint64_t, const char *) = ferrous_remote_reply;
    FerrousRemoteCode (*emit)(FerrousRemote *, const char *, uint64_t, const char *) = ferrous_remote_emit;
    (void)abi; (void)ver; (void)lasterr; (void)sfree; (void)start; (void)stop; (void)freeh;
    (void)state; (void)status; (void)poll; (void)reply; (void)emit;
}

int main(void) {
    signatures();
    int wakes = 0;
    char *out = NULL;
    FerrousRemote *h;
    FerrousRemoteCall call;
    uint64_t dropped = 7;
    clock_t t0;
    if (ferrous_remote_abi_version() != FERROUS_REMOTE_ABI_VERSION) return 1;
    if (strlen(ferrous_remote_version_string()) == 0) return 2;
    if (sizeof(FerrousRemoteCall) < 16 + sizeof(void *)) return 3;
    /* A bad config and the allow_network rule are refused up front. */
    if (ferrous_remote_start("{\"allow_network\":true}", NULL, NULL) != NULL) return 4;
    if (ferrous_remote_last_error() == NULL) return 5;
    if (ferrous_remote_start(NULL, NULL, NULL) != NULL) return 6;
    h = ferrous_remote_start("{\"port\":0,\"password\":\"smoke-secret\"}", on_wake, &wakes);
    if (h == NULL) return 7;
    t0 = clock();
    while (ferrous_remote_poll_state(h) != FERROUS_REMOTE_STATE_RUNNING) {
        if (ferrous_remote_poll_state(h) == FERROUS_REMOTE_STATE_FAILED) return 8;
        if ((clock() - t0) / CLOCKS_PER_SEC > 5) return 9;
    }
    if (ferrous_remote_status_json(h, &out) != FERROUS_REMOTE_OK) return 10;
    if (strstr(out, "\"running\"") == NULL || strstr(out, "\"has_password\":true") == NULL) return 11;
    if (strstr(out, "smoke-secret") != NULL) return 12;
    ferrous_remote_string_free(out);
    memset(&call, 0, sizeof call);
    if (ferrous_remote_poll_call(h, &call, 1, &dropped) != 0 || dropped != 0) return 13;
    if (ferrous_remote_reply(h, 12345, "{\"ok\":true}") != FERROUS_REMOTE_E_UNKNOWN_CALL) return 14;
    if (ferrous_remote_emit(h, "CurrentProgramSceneChanged", 4, "{}") != FERROUS_REMOTE_OK) return 15;
    if (ferrous_remote_emit(h, "X", 3, "{}") != FERROUS_REMOTE_E_INVALID) return 16;
    if (ferrous_remote_stop(h) != FERROUS_REMOTE_OK) return 17;
    if (ferrous_remote_poll_state(h) != FERROUS_REMOTE_STATE_STOPPED) return 18;
    ferrous_remote_free(h);
    if (ferrous_remote_poll_state(h) != FERROUS_REMOTE_E_INVALID) return 19;
    ferrous_remote_string_free(NULL);
    printf("smoke test ok\n");
    return 0;
}
