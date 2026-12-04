/* Compiled as C11 by tests/header.rs and tests/header/check.bat: every declaration in
 * include/ferrous_streamservices.h by exact signature, then a real run through the library. */
#include <stdio.h>
#include <string.h>

#include "ferrous_streamservices.h"

static void signatures(void) {
    uint32_t (*abi)(void) = ferrous_stream_abi_version;
    const char *(*ver)(void) = ferrous_stream_version_string;
    const char *(*lasterr)(void) = ferrous_stream_last_error;
    void (*sfree)(char *) = ferrous_stream_string_free;
    FerrousStreamCode (*services)(char **) = ferrous_stream_services_json;
    FerrousStreamCode (*build)(const char *, const char *, const char *, uint32_t, uint32_t,
                               uint32_t, const char *, char **) = ferrous_stream_build_json;
    FerrousStreamCode (*validate)(const char *, const char *, const char *, char **) =
        ferrous_stream_validate_json;
    FerrousStreamCode (*ladder)(uint32_t, uint32_t, uint32_t, char **) = ferrous_stream_ladder_json;
    (void)abi; (void)ver; (void)lasterr; (void)sfree; (void)services; (void)build; (void)validate;
    (void)ladder;
}

int main(void) {
    char *out = NULL;
    signatures();
    if (ferrous_stream_abi_version() != FERROUS_STREAM_ABI_VERSION) return 1;
    if (FERROUS_STREAM_ABI_VERSION != 0x00010000) return 2;
    if (strlen(ferrous_stream_version_string()) == 0) return 3;

    /* Catalog. */
    if (ferrous_stream_services_json(&out) != FERROUS_STREAM_OK || out == NULL) return 4;
    if (strstr(out, "ferrous.streamservices/1") == NULL) return 5;
    if (strstr(out, "\"id\":\"tiktok\"") == NULL || strstr(out, "\"managed\"") == NULL) return 6;
    ferrous_stream_string_free(out);
    out = NULL;

    /* Build for Twitch: RTMPS, default ingest. */
    if (ferrous_stream_build_json("twitch", "live_123456789_AbCdEfGhIjKlMnOp", NULL, 1920, 1080, 60,
                                  "standard", &out) != FERROUS_STREAM_OK || out == NULL) return 7;
    if (strstr(out, "rtmps://ingest.global-contribute.live-video.net:443/app") == NULL) return 8;
    if (strstr(out, "\"bitrate_kbps\":6000") == NULL) return 9;
    ferrous_stream_string_free(out);
    out = NULL;

    /* TikTok has no manual server or key. */
    if (ferrous_stream_build_json("tiktok", "x", NULL, 1080, 1920, 30, "standard", &out)
        != FERROUS_STREAM_E_MANAGED) return 10;
    if (out != NULL) return 11;
    if (ferrous_stream_last_error() == NULL) return 12;

    /* A URL pasted into the key is data, not a call error. */
    if (ferrous_stream_validate_json("twitch", "", "rtmps://live.twitch.tv/app/live_1_abcdefgh", &out)
        != FERROUS_STREAM_OK) return 13;
    if (strstr(out, "\"ok\":false") == NULL || strstr(out, "key_is_url") == NULL) return 14;
    ferrous_stream_string_free(out);
    out = NULL;

    /* Ladder, and errors rather than crashes. */
    if (ferrous_stream_ladder_json(1920, 1080, 30, &out) != FERROUS_STREAM_OK) return 15;
    if (strstr(out, "\"standard\"") == NULL) return 16;
    ferrous_stream_string_free(out);
    out = NULL;
    if (ferrous_stream_ladder_json(0, 1080, 30, &out) != FERROUS_STREAM_E_INVALID) return 17;
    if (ferrous_stream_validate_json(NULL, "", "k", &out) != FERROUS_STREAM_E_INVALID) return 18;
    if (ferrous_stream_validate_json("twitch", "", "k", NULL) != FERROUS_STREAM_E_INVALID) return 19;
    ferrous_stream_string_free(NULL);
    puts("smoke test ok");
    return 0;
}
