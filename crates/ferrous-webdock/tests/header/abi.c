/* Compile check: the generated header must build as MSVC C (`cl /TC /W4 /WX`). */
#include "ferrous_webdock.h"

#include <string.h>

/* No `main`: this object is linked into the Rust test binary, not executed. The calls keep every
 * declaration in the header type-checked. */
int ferrous_webdock_header_c_probe(void) {
    FerrousWebdock *handle = NULL;
    FerrousWebdockEvent event;
    intptr_t native = 0;

    memset(&event, 0, sizeof event);
    event.struct_size = (uint32_t)sizeof event;

    if (handle != NULL) {
        int32_t code;
        native = ferrous_webdock_hwnd(handle);
        code = ferrous_webdock_set_bounds(handle, 0, 0, 640, 360, 1.25);
        code = ferrous_webdock_set_visible(handle, true);
        code = ferrous_webdock_focus(handle);
        code = ferrous_webdock_clear_focus(handle);
        code = ferrous_webdock_load_url(handle, "https://example.test/");
        code = ferrous_webdock_reload(handle);
        code = ferrous_webdock_go_back(handle);
        code = ferrous_webdock_go_forward(handle);
        code = ferrous_webdock_can_go_back(handle);
        code = ferrous_webdock_can_go_forward(handle);
        code = ferrous_webdock_poll_event(handle, &event, 1);
        ferrous_webdock_event_free(&event);
        ferrous_webdock_destroy(handle);
        (void)code;
    }

    return (int)(ferrous_webdock_abi_version() == FERROUS_WEBDOCK_ABI_VERSION) + (int)native;
}
