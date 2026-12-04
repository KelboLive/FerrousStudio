// Compiled as C++17 by tests/header.rs and tests/header/check.bat.
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string>

#include "ferrous_migrate.h"

namespace {
struct Text {
    char *p = nullptr;
    ~Text() { ferrous_migrate_string_free(p); }
};
}  // namespace

int main() {
    if (ferrous_migrate_abi_version() != FERROUS_MIGRATE_ABI_VERSION) return 1;
    if (std::strlen(ferrous_migrate_version_string()) == 0) return 2;

#ifdef _WIN32
    _putenv("FERROUS_CONFIG_DIR=C:\\ferrous-migrate-smoke-does-not-exist");
#else
    setenv("FERROUS_CONFIG_DIR", "/tmp/ferrous-migrate-smoke-does-not-exist", 1);
#endif
    Text bad;
    if (ferrous_migrate_settings_json(nullptr, &bad.p) != FERROUS_MIGRATE_E_NOT_FOUND || bad.p != nullptr) return 3;
    if (ferrous_migrate_last_error() == nullptr) return 4;

    Text d;
    if (ferrous_migrate_discover_json(&d.p) != FERROUS_MIGRATE_OK) return 5;
    if (std::string(d.p).find("\"settings\":[]") == std::string::npos) return 6;

    Text p;
    if (ferrous_migrate_plan_json(nullptr, nullptr, &p.p) != FERROUS_MIGRATE_OK) return 7;
    if (std::string(p.p).find("\"writes_anything\":false") == std::string::npos) return 8;
    std::puts("smoke test ok");
    return 0;
}
