// Compile check: the generated header must build as MSVC C++ (`cl /TP /W4 /WX /EHsc`).
#include "ferrous_webdock.h"

#include <cstring>

extern "C" int ferrous_webdock_header_cpp_probe(void) {
    FerrousWebdock *handle = nullptr;
    FerrousWebdockEvent event;
    intptr_t native = 0;

    std::memset(&event, 0, sizeof event);
    event.struct_size = static_cast<uint32_t>(sizeof event);

    if (handle != nullptr) {
        native = ferrous_webdock_hwnd(handle);
        (void)ferrous_webdock_set_bounds(handle, 0, 0, 640, 360, 1.25);
        (void)ferrous_webdock_set_visible(handle, true);
        (void)ferrous_webdock_can_go_back(handle);
        (void)ferrous_webdock_can_go_forward(handle);
        (void)ferrous_webdock_poll_event(handle, &event, 1);
        ferrous_webdock_event_free(&event);
        ferrous_webdock_destroy(handle);
    }

    return static_cast<int>(ferrous_webdock_abi_version() == FERROUS_WEBDOCK_ABI_VERSION) +
           static_cast<int>(native);
}
