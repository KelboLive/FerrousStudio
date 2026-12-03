// Compile check: the generated header must build as MSVC C++ (`cl /TP /W4 /WX /EHsc`).
#include "ferrous_tiktok.h"

#include <cstring>

int main() {
    FtTikTok *handle = nullptr;
    FtTikTokEvent event;
    FtTikTokSnapshot snapshot;

    std::memset(&event, 0, sizeof event);
    event.struct_size = static_cast<uint32_t>(sizeof event);
    std::memset(&snapshot, 0, sizeof snapshot);
    snapshot.struct_size = static_cast<uint32_t>(sizeof snapshot);

    if (handle != nullptr) {
        (void)ft_tiktok_snapshot(handle, &snapshot);
        (void)ft_tiktok_set_category(handle, "Software", "42");
        ft_tiktok_snapshot_free(&snapshot);
    }

    return ft_tiktok_abi_version() == FT_TIKTOK_ABI_VERSION ? 0 : 1;
}
