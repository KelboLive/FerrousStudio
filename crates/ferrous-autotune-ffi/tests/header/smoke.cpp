// Compiled as C++ by tests/header.rs and tests/header/check.bat: the same checks as smoke.c
// through the extern "C" block, with RAII wrappers like the Qt shell would use.
#include <cstdio>
#include <cstring>
#include <string>

#include "ferrous_autotune.h"

namespace {

struct Str {
    char *p;
    explicit Str(char *s = nullptr) : p(s) {}
    ~Str() { ferrous_autotune_string_free(p); }
    Str(const Str &) = delete;
    Str &operator=(const Str &) = delete;
};

struct Run {
    FerrousAutotune *h;
    explicit Run(FerrousAutotune *handle) : h(handle) {}
    ~Run() { ferrous_autotune_free(h); }
    Run(const Run &) = delete;
    Run &operator=(const Run &) = delete;
};

int g_notified = 0;

void on_notify(void *) { ++g_notified; }

bool check(bool ok, const char *what) {
    if (!ok) {
        std::fprintf(stderr, "FAILED: %s\n", what);
    }
    return ok;
}

} // namespace

int main() {
    static_assert(sizeof(FerrousAutotuneEvent) >= 24, "event layout");

    if (!check(ferrous_autotune_abi_version() == 0x00010000u, "abi version")) return 1;
    if (!check(std::strstr(ferrous_autotune_version_string(), "ferrous-autotune-ffi") != nullptr,
               "version string"))
        return 1;

    {
        Str cfg;
        if (!check(ferrous_autotune_default_config_json(&cfg.p) == FERROUS_AUTOTUNE_OK && cfg.p,
                   "default config"))
            return 1;
        if (!check(std::strstr(cfg.p, "\"fps\"") != nullptr, "default config content")) return 1;
    }

    if (!check(ferrous_autotune_start("nope", nullptr, nullptr) == nullptr, "bad json")) return 1;
    {
        Str err(ferrous_autotune_last_error());
        if (!check(err.p != nullptr, "error message")) return 1;
    }

    Run run(ferrous_autotune_start("{\"enabled\": false}", &on_notify, nullptr));
    if (!check(run.h != nullptr, "start disabled")) return 1;
    for (unsigned long spin = 0; ferrous_autotune_state(run.h) == FERROUS_AUTOTUNE_STATE_RUNNING;
         ++spin) {
        if (!check(spin < 4000000000ul, "run never finished")) return 1;
    }

    FerrousAutotuneEvent ev{};
    ev.struct_size = static_cast<uint32_t>(sizeof ev);
    if (!check(ferrous_autotune_poll_event(run.h, &ev, 1) == 1, "poll one event")) return 1;
    Str text(ev.text);
    if (!check(ev.kind == FERROUS_AUTOTUNE_EV_DONE && text.p != nullptr, "done event")) return 1;

    Str result;
    if (!check(ferrous_autotune_result_json(run.h, &result.p) == FERROUS_AUTOTUNE_OK && result.p,
               "result_json"))
        return 1;
    if (!check(std::string(result.p) == std::string(text.p), "result equals the DONE payload"))
        return 1;
    if (!check(g_notified >= 1, "notify was called")) return 1;

    std::printf("smoke test ok\n");
    return 0;
}
