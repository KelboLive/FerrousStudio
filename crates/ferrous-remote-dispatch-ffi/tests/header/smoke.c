/* Compiles include/ferrous_remote_dispatch.h as C11 with /W4 /WX: every declaration by exact
 * signature. Compile-only; nothing is linked or run. */
#ifdef _WIN32
#define _CRT_SECURE_NO_WARNINGS
#endif
#include <stdint.h>
#include <string.h>

#include "ferrous_remote_dispatch.h"

static int32_t host(void *user, const char *op, const char *args_json, char *result_json,
                    uint32_t capacity) {
    (void)user;
    (void)op;
    (void)args_json;
    if (capacity > 0) {
        result_json[0] = 'n';
        if (capacity > 1) result_json[1] = 'u';
        if (capacity > 2) result_json[2] = 'l';
        if (capacity > 3) result_json[3] = 'l';
        if (capacity > 4) result_json[4] = 0;
    }
    return 4;
}

int main(void) {
    FerrousRemoteHostCall call;
    char *reply = NULL;
    FerrousRemoteTracker *tracker;
    call.call = host;
    call.user = NULL;
    if (ferrous_remote_dispatch_ffi_abi_version() != FERROUS_DISPATCH_ABI_VERSION) return 1;
    if (ferrous_remote_dispatch_ffi_version_string() == NULL) return 2;
    if (ferrous_remote_dispatch_json("{}", &call, &reply) != FERROUS_DISPATCH_OK) return 3;
    if (reply == NULL) return 4;
    ferrous_remote_dispatch_string_free(reply);
    tracker = ferrous_remote_tracker_new();
    if (tracker == NULL) return 5;
    if (ferrous_remote_tracker_poll(tracker, &call, &reply) != FERROUS_DISPATCH_OK) return 6;
    ferrous_remote_dispatch_string_free(reply);
    ferrous_remote_tracker_reset(tracker);
    ferrous_remote_tracker_free(tracker);
    (void)ferrous_remote_dispatch_last_error();
    return 0;
}
