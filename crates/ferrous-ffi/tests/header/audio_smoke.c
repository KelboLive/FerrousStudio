/* Compiled as C and as C++ (same source) by tests/header/check.bat and by hand with gcc/clang.
 * Takes the address of every audio-mixer function into a typed pointer, so a signature that
 * drifts from the header is a compile error, and pins the struct layout the Qt shell relies on.
 * Compile-only: it is never linked or run. */
#include "ferrous.h"

#ifdef __cplusplus
#define LAYOUT_CHECK(cond, name) static_assert(cond, #name)
#else
#define LAYOUT_CHECK(cond, name) _Static_assert(cond, #name)
#endif

LAYOUT_CHECK(sizeof(FerrousAudioChannel) == 216, channel_is_216_bytes);
LAYOUT_CHECK(sizeof(FerrousAudioLevels) == 32, levels_is_32_bytes);
LAYOUT_CHECK(sizeof(FerrousAudioStrip) == 248, strip_is_248_bytes);
LAYOUT_CHECK(sizeof(FerrousAudioMasterLimiter) == 16, master_limiter_is_16_bytes);
LAYOUT_CHECK(FERROUS_AUDIO_ID_LEN == 64, id_len);
LAYOUT_CHECK(FERROUS_AUDIO_NAME_LEN == 128, name_len);

void ferrous_audio_header_signatures(void) {
    uint32_t (*count)(FerrousEngine *) = ferrous_audio_count;
    FerrousCode (*get)(FerrousEngine *, uint32_t, FerrousAudioChannel *) = ferrous_audio_get;
    FerrousCode (*levels)(FerrousEngine *, const char *, FerrousAudioLevels *) =
        ferrous_audio_levels;
    FerrousCode (*master)(FerrousEngine *, FerrousAudioLevels *) = ferrous_audio_master_levels;
    FerrousCode (*snapshot)(FerrousEngine *, FerrousAudioStrip *, uint32_t, uint32_t, uint32_t *,
                            FerrousAudioLevels *) = ferrous_audio_snapshot;
    FerrousCode (*volume)(FerrousEngine *, const char *, float) = ferrous_audio_set_volume;
    FerrousCode (*balance)(FerrousEngine *, const char *, float) = ferrous_audio_set_balance;
    FerrousCode (*muted)(FerrousEngine *, const char *, uint8_t) = ferrous_audio_set_muted;
    FerrousCode (*tracks)(FerrousEngine *, const char *, uint32_t) = ferrous_audio_set_tracks;
    FerrousCode (*monitor)(FerrousEngine *, const char *, uint8_t) = ferrous_audio_set_monitor;
    FerrousCode (*master_monitor)(FerrousEngine *, uint8_t) =
        ferrous_audio_set_master_monitor;
    FerrousCode (*limiter)(FerrousEngine *, FerrousAudioMasterLimiter *) =
        ferrous_audio_master_limiter;
    FerrousCode (*delay)(FerrousEngine *, const char *, uint32_t) = ferrous_audio_set_delay_ms;
    FerrousCode (*state)(FerrousEngine *, char **) = ferrous_audio_state_json;
    FerrousCode (*devices)(char **) = ferrous_audio_devices_json;
    int kinds[] = {FERROUS_AUDIO_KIND_DESKTOP, FERROUS_AUDIO_KIND_MIC,
                   FERROUS_AUDIO_KIND_SOUNDBOARD, FERROUS_AUDIO_KIND_DEVICE,
                   FERROUS_AUDIO_KIND_SOURCE};
    int modes[] = {FERROUS_AUDIO_MONITOR_OFF, FERROUS_AUDIO_MONITOR_ONLY,
                   FERROUS_AUDIO_MONITOR_AND_OUTPUT};
    (void)count; (void)get; (void)levels; (void)master; (void)snapshot; (void)volume;
    (void)balance; (void)muted; (void)tracks; (void)monitor; (void)delay; (void)state;
    (void)devices; (void)master_monitor; (void)limiter;
    (void)kinds; (void)modes;
}
