// Compiled as C++17 by tests/header.rs and tests/header/check.bat: the same header, plus a run.
#include <cstdio>
#include <cstring>
#include <string>

#include "ferrous_templates.h"

namespace {
bool contains(const char *haystack, const char *needle) {
    return haystack != nullptr && std::strstr(haystack, needle) != nullptr;
}

const char *kCollection =
    "{\"scenes\":[{\"name\":\"Alerts\",\"items\":[{\"id\":1,\"name\":\"Box\","
    "\"source\":{\"kind\":\"color\",\"bgra\":[0,0,0,255],\"width\":8,\"height\":8},\"visible\":true,"
    "\"transform\":{\"x\":0.0,\"y\":0.0,\"scale_x\":1.0,\"scale_y\":1.0}}]},"
    "{\"name\":\"Main\",\"items\":[{\"id\":2,\"name\":\"Nested\","
    "\"source\":{\"kind\":\"scene\",\"name\":\"Alerts\"},\"visible\":true,"
    "\"transform\":{\"x\":0.0,\"y\":0.0,\"scale_x\":1.0,\"scale_y\":1.0}}]}],\"current\":1,\"next_id\":3}";
}  // namespace

int main() {
    if (ferrous_templates_abi_version() != FERROUS_TEMPLATES_ABI_VERSION) return 1;

    char *tpl = nullptr;
    if (ferrous_templates_from_scene_json(kCollection, "#1", &tpl) != FERROUS_TEMPLATES_OK) return 2;
    // The nested scene travels with the template.
    if (!contains(tpl, "\"nested_scenes\":[{") || !contains(tpl, "\"requires\":[\"color\",\"scene\"]")) return 3;

    // Keep the nested reference but drop the scene it points at: validation says so.
    std::string broken(tpl);
    const std::string key = "\"nested_scenes\":[{";
    auto at = broken.find(key);
    if (at == std::string::npos) return 4;
    // Cut the nested scenes array out of the document.
    auto end = broken.find("\"external\"");
    if (end == std::string::npos) return 5;
    broken.replace(at, end - at, "\"nested_scenes\":[],");
    char *report = nullptr;
    if (ferrous_templates_validate_json(broken.c_str(), &report) != FERROUS_TEMPLATES_OK) return 6;
    if (!contains(report, "nested_outside") || !contains(report, "\"ok\":false")) return 7;
    ferrous_templates_string_free(report);

    // Applying the broken one is refused; applying the good one renames what collides.
    char *out = nullptr;
    if (ferrous_templates_apply_json(kCollection, broken.c_str(), "", &out) != FERROUS_TEMPLATES_E_VALIDATION) return 8;
    if (out != nullptr) return 9;
    if (ferrous_templates_apply_json(kCollection, tpl, "{\"scene_name\":\"Stage\",\"make_current\":true}", &out) != FERROUS_TEMPLATES_OK) return 10;
    if (!contains(out, "\"Alerts (2)\"") || !contains(out, "\"scene_name\":\"Stage\"")) return 11;
    ferrous_templates_string_free(out);
    out = nullptr;

    if (ferrous_templates_apply_json(kCollection, tpl, "{\"scene_name\":\"Main\",\"derive_name\":false}", &out) != FERROUS_TEMPLATES_E_CONFLICT) return 12;
    if (ferrous_templates_merge_json(kCollection, kCollection, "{\"conflict\":\"skip\"}", &out) != FERROUS_TEMPLATES_OK) return 13;
    if (!contains(out, "\"scenes_added\":0")) return 14;
    ferrous_templates_string_free(out);
    ferrous_templates_string_free(tpl);
    std::puts("smoke test ok");
    return 0;
}
