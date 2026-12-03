/* Compile check: the generated header must build as MSVC C (`cl /TC /W4 /WX`). */
#include "ferrous_tiktok.h"

#include <string.h>

int main(void) {
    FtTikTok *handle = NULL;
    FtTikTokEvent event;
    FtTikTokStartResult result;

    memset(&event, 0, sizeof event);
    event.struct_size = (uint32_t)sizeof event;
    memset(&result, 0, sizeof result);
    result.struct_size = (uint32_t)sizeof result;

    if (handle != NULL) {
        (void)ft_tiktok_set_title(handle, "title");
        (void)ft_tiktok_poll_events(handle, &event, 1);
        (void)ft_tiktok_take_start_result(handle, &result);
        ft_tiktok_event_free(&event);
        ft_tiktok_start_result_free(&result);
    }

    return ft_tiktok_abi_version() == FT_TIKTOK_ABI_VERSION ? 0 : 1;
}
