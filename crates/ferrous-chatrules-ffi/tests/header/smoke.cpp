// Compiled as C++17 by tests/header.rs and tests/header/check.bat.
#include <cstdio>
#include <cstring>
#include <string>

#include "ferrous_chatrules.h"

namespace {
struct Text {
    char *p = nullptr;
    ~Text() { ferrous_chatrules_string_free(p); }
};
}  // namespace

int main() {
    if (ferrous_chatrules_abi_version() != FERROUS_CHATRULES_ABI_VERSION) return 1;
    if (std::strlen(ferrous_chatrules_version_string()) == 0) return 2;

    Text rules;
    if (ferrous_chatrules_config_json(&rules.p) != FERROUS_CHATRULES_OK) return 3;

    // Feed the returned state back in: the second evaluation sees the first.
    const char *event =
        R"({"kind":"message","user":{"id":"1","name":"Ann","roles":[]},"text":"hello","now_ms":1000})";
    Text first;
    if (ferrous_chatrules_evaluate_json(rules.p, event, "{}", &first.p) != FERROUS_CHATRULES_OK) return 4;
    const std::string body(first.p);
    const auto at = body.find("\"state\":");
    if (at == std::string::npos) return 5;
    // The state is the object after the key: take it by matching braces (no strings in it here).
    const auto open = at + 8;
    int depth = 0;
    std::size_t end = open;
    for (; end < body.size(); ++end) {
        if (body[end] == '{') ++depth;
        if (body[end] == '}' && --depth == 0) break;
    }
    if (depth != 0) return 5;
    const std::string state = body.substr(open, end - open + 1);
    Text second;
    if (ferrous_chatrules_evaluate_json(rules.p, event, state.c_str(), &second.p) != FERROUS_CHATRULES_OK) return 6;

    Text bad;
    if (ferrous_chatrules_validate_json("not json", &bad.p) != FERROUS_CHATRULES_OK) return 7;
    if (std::string(bad.p).find("malformed_json") == std::string::npos) return 8;
    Text none;
    if (ferrous_chatrules_evaluate_json(rules.p, "{}", "{}", &none.p) != FERROUS_CHATRULES_E_MALFORMED) return 9;
    std::puts("smoke test ok");
    return 0;
}
