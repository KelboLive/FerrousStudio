/* Compiled as C11 by tests/header.rs and tests/header/check.bat: every declaration in
 * include/ferrous_loudness.h by exact signature, then a real run through the library:
 * a 1 kHz stereo sine at -23 dBFS must read -23 LUFS. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "ferrous_loudness.h"

static void signatures(void) {
    uint32_t (*abi)(void) = ferrous_loudness_abi_version;
    const char *(*ver)(void) = ferrous_loudness_version_string;
    const char *(*lasterr)(void) = ferrous_loudness_last_error;
    void (*sfree)(char *) = ferrous_loudness_string_free;
    struct FerrousLoudness *(*mk)(uint32_t, uint32_t) = ferrous_loudness_new;
    void (*rm)(struct FerrousLoudness *) = ferrous_loudness_free;
    FerrousLoudnessCode (*push)(const struct FerrousLoudness *, const float *, uint32_t) =
        ferrous_loudness_push;
    FerrousLoudnessCode (*fin)(const struct FerrousLoudness *, char **) =
        ferrous_loudness_finish_json;
    FerrousLoudnessCode (*adv)(const struct FerrousLoudness *, double, double, char **) =
        ferrous_loudness_advice_json;
    FerrousLoudnessCode (*rst)(const struct FerrousLoudness *) = ferrous_loudness_reset;
    (void)abi; (void)ver; (void)lasterr; (void)sfree; (void)mk; (void)rm;
    (void)push; (void)fin; (void)adv; (void)rst;
}

/* The number after `"key":` in a compact JSON object, or `fallback` for null / missing. */
static double field(const char *json, const char *key, double fallback) {
    char pat[64];
    const char *p;
    snprintf(pat, sizeof pat, "\"%s\":", key);
    p = strstr(json, pat);
    if (p == NULL) return fallback;
    p += strlen(pat);
    if (strncmp(p, "null", 4) == 0) return fallback;
    return strtod(p, NULL);
}

int main(void) {
    enum { RATE = 48000, CHUNK = 480, SECONDS = 3 };
    static float buf[CHUNK * 2];
    struct FerrousLoudness *h;
    char *out = NULL;
    double x0 = 0.0, x1 = 0.0707945784 * 0.130526192220052; /* -23 dBFS peak, 1 kHz at 48 kHz */
    const double k = 2.0 * 0.991444861373810;
    int chunk, i;

    signatures();
    if (ferrous_loudness_abi_version() != FERROUS_LOUDNESS_ABI_VERSION) return 1;
    if (FERROUS_LOUDNESS_ABI_VERSION != 0x00010000) return 2;
    if (strlen(ferrous_loudness_version_string()) == 0) return 3;

    if (ferrous_loudness_new(0, 2) != NULL || ferrous_loudness_last_error() == NULL) return 4;
    h = ferrous_loudness_new(RATE, 2);
    if (h == NULL) return 5;

    for (chunk = 0; chunk < SECONDS * RATE / CHUNK; chunk++) {
        for (i = 0; i < CHUNK; i++) {
            double x2 = k * x1 - x0; /* sine by recurrence: no libm */
            x0 = x1;
            x1 = x2;
            buf[2 * i] = (float)x0;
            buf[2 * i + 1] = (float)x0;
        }
        if (ferrous_loudness_push(h, buf, CHUNK) != FERROUS_LOUDNESS_OK) return 6;
    }

    if (ferrous_loudness_finish_json(h, &out) != FERROUS_LOUDNESS_OK || out == NULL) return 7;
    if (field(out, "integrated_lufs", 99.0) > -22.9 || field(out, "integrated_lufs", 99.0) < -23.1) return 8;
    if (field(out, "frames", 0.0) != (double)(SECONDS * RATE)) return 9;
    if (field(out, "non_finite_samples", -1.0) != 0.0) return 10;
    if (field(out, "true_peak_dbtp", 99.0) > -22.8 || field(out, "true_peak_dbtp", 99.0) < -23.2) return 11;
    ferrous_loudness_string_free(out);
    out = NULL;

    if (ferrous_loudness_advice_json(h, -14.0, -1.0, &out) != FERROUS_LOUDNESS_OK || out == NULL) return 12;
    if (field(out, "gain_db", 99.0) < 8.8 || field(out, "gain_db", 99.0) > 9.2) return 13;
    if (strstr(out, "\"limiter_needed\":false") == NULL) return 14;
    ferrous_loudness_string_free(out);
    out = NULL;

    if (ferrous_loudness_advice_json(h, 5.0, -1.0, &out) != FERROUS_LOUDNESS_E_RANGE || out != NULL) return 15;
    if (ferrous_loudness_push(h, NULL, 1) != FERROUS_LOUDNESS_E_INVALID) return 16;
    if (ferrous_loudness_push(h, buf, RATE + 1) != FERROUS_LOUDNESS_E_TOO_LARGE) return 17;
    if (ferrous_loudness_push(NULL, buf, 1) != FERROUS_LOUDNESS_E_INVALID) return 18;

    if (ferrous_loudness_reset(h) != FERROUS_LOUDNESS_OK) return 19;
    if (ferrous_loudness_advice_json(h, -14.0, -1.0, &out) != FERROUS_LOUDNESS_E_NO_DATA) return 20;
    if (ferrous_loudness_finish_json(h, &out) != FERROUS_LOUDNESS_OK) return 21;
    if (strstr(out, "\"integrated_lufs\":null") == NULL) return 22;
    ferrous_loudness_string_free(out);

    ferrous_loudness_free(h);
    ferrous_loudness_free(NULL);
    ferrous_loudness_string_free(NULL);
    printf("smoke test ok\n");
    return 0;
}
