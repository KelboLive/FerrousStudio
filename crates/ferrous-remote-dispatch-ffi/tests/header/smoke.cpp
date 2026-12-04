// Compiles include/ferrous_remote_dispatch.h as C++17 with /W4 /WX. Compile-only.
#ifdef _WIN32
#define _CRT_SECURE_NO_WARNINGS
#endif
#include <cstdint>
#include <cstring>

#include "ferrous_remote_dispatch.h"

static std::int32_t host(void *user, const char *op, const char *args, char *result,
                         std::uint32_t capacity) {
    (void)user;
    (void)op;
    (void)args;
    if (capacity > 0) {
        result[0] = 'n';
        if (capacity > 1) result[1] = 'u';
        if (capacity > 2) result[2] = 'l';
        if (capacity > 3) result[3] = 'l';
        if (capacity > 4) result[4] = 0;
    }
    return 4;
}

int main() {
    FerrousRemoteHostCall call{};
    char *reply = nullptr;
    call.call = host;
    call.user = nullptr;
    if (ferrous_remote_dispatch_json("{}", &call, &reply) != FERROUS_DISPATCH_OK) return 1;
    ferrous_remote_dispatch_string_free(reply);
    FerrousRemoteTracker *tracker = ferrous_remote_tracker_new();
    if (tracker == nullptr) return 2;
    if (ferrous_remote_tracker_poll(tracker, &call, &reply) != FERROUS_DISPATCH_OK) return 3;
    ferrous_remote_dispatch_string_free(reply);
    ferrous_remote_tracker_free(tracker);
    return 0;
}
