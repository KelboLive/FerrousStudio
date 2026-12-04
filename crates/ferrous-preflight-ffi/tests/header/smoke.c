/* Compiled as C11 by tests/header.rs and tests/header/check.bat: every declaration in
 * include/ferrous_preflight.h by exact signature, then a real run through the library. */
#include <stdio.h>
#include <string.h>
#include <time.h>

#include "ferrous_preflight.h"

static int wakes = 0;
static void on_notify(void *user) {
    ++*(int *)user;
}

static void signatures(void) {
    uint32_t (*abi)(void) = ferrous_preflight_abi_version;
    const char *(*ver)(void) = ferrous_preflight_version_string;
    const char *(*lasterr)(void) = ferrous_preflight_last_error;
    void (*sfree)(char *) = ferrous_preflight_string_free;
    FerrousPreflight *(*start)(const char *, FerrousPreflightNotifyFn, void *) = ferrous_preflight_start;
    int32_t (*poll)(FerrousPreflight *, FerrousPreflightEvent *, uint32_t, uint64_t *) = ferrous_preflight_poll_event;
    FerrousPreflightCode (*res)(FerrousPreflight *, char **) = ferrous_preflight_result_json;
    FerrousPreflightCode (*cancel)(FerrousPreflight *) = ferrous_preflight_cancel;
    void (*freeh)(FerrousPreflight *) = ferrous_preflight_free;
    (void)abi; (void)ver; (void)lasterr; (void)sfree; (void)start; (void)poll; (void)res;
    (void)cancel; (void)freeh;
}

int main(void) {
    FerrousPreflightEvent ev[8];
    uint64_t dropped = 7;
    char *out = NULL;
    FerrousPreflight *h;
    int done = 0, checks = 0, i, n;
    clock_t t0;
    signatures();
    if (ferrous_preflight_abi_version() != FERROUS_PREFLIGHT_ABI_VERSION) return 1;
    if (FERROUS_PREFLIGHT_ABI_VERSION != 0x00010000) return 2;
    if (strlen(ferrous_preflight_version_string()) == 0) return 3;
    if (sizeof(FerrousPreflightEvent) < 4 * 4 + 8 + 32 + 256) return 4;

    if (ferrous_preflight_start(NULL, NULL, NULL) != NULL) return 5;
    if (ferrous_preflight_start("{\"video\":{\"fps\":0}}", NULL, NULL) != NULL) return 6;
    if (ferrous_preflight_last_error() == NULL) return 7;

    h = ferrous_preflight_start("{\"checks\":[\"obs_host\"]}", on_notify, &wakes);
    if (h == NULL) return 8;
    memset(ev, 0, sizeof ev);
    t0 = clock();
    while (!done && (clock() - t0) < 10 * CLOCKS_PER_SEC) {
        n = ferrous_preflight_poll_event(h, ev, 8, &dropped);
        if (n < 0) return 9;
        for (i = 0; i < n; ++i) {
            if (ev[i].struct_size != sizeof(FerrousPreflightEvent)) return 10;
            if (ev[i].kind == FERROUS_PREFLIGHT_EVENT_CHECK && strcmp(ev[i].id, "obs_host") == 0) ++checks;
            if (ev[i].kind == FERROUS_PREFLIGHT_EVENT_DONE) done = 1;
            if (ev[i].kind == FERROUS_PREFLIGHT_EVENT_FAILED) return 11;
        }
    }
    if (!done || checks != 1 || dropped != 0) return 12;
    if (ferrous_preflight_result_json(h, &out) != FERROUS_PREFLIGHT_OK || out == NULL) return 13;
    if (strstr(out, "\"schema\":\"ferrous.preflight/1\"") == NULL) return 14;
    ferrous_preflight_string_free(out);
    if (ferrous_preflight_cancel(h) != FERROUS_PREFLIGHT_OK) return 15;
    ferrous_preflight_free(h);
    if (ferrous_preflight_cancel(h) != FERROUS_PREFLIGHT_E_INVALID) return 16;
    if (wakes < 3) return 17;
    ferrous_preflight_string_free(NULL);
    printf("smoke test ok\n");
    return 0;
}
