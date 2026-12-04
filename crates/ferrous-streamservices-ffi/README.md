# ferrous-streamservices-ffi

The streaming-service catalog, server/key validation and bitrate ladder behind the Qt **Setup wizard**
and the streaming settings page. A C ABI (`ferrous_streamservices_ffi.dll`) over pure data and string
logic.

* **No network.** It never resolves a name, probes DNS or opens a socket. Whether an ingest is
  reachable is pre-flight's job (`ferrous-preflight-ffi`). Everything here is string and number work,
  so it builds and tests on Linux.
* **Nothing invented.** Every number in the catalog is either a figure the platform publishes
  (`cap_kind: "documented"`) or is marked `"advisory"`: a published *recommendation*, or a figure from
  a partner's documentation. An advisory cap only ever clamps the recommendation this library makes,
  with a warning; it never rejects what the user typed. A wrong hard cap is worse than a warning.
* **Same types as the settings.** `build_json` returns a `settings` object that deserialises straight
  into `ferrous_core::settings::StreamSettings` (a test does exactly that), and its numbers sit in the
  same ranges `Settings::sanitize` enforces (bitrate 100..=500000 kbps, keyframe 1..=20 s).

Conventions are the house ones: `int32_t` results are 0 or a negative `FERROUS_STREAM_E_*` code with
the reason in `ferrous_stream_last_error()` (a later success does not clear it); strings out are
Rust-owned and freed with `ferrous_stream_string_free`; strings in are NUL-terminated UTF-8 and
bounded (service id 64 B, server 2 KiB, key 4 KiB); every entry point is wrapped in `catch_unwind`.

## Exports

```c
uint32_t    ferrous_stream_abi_version(void);          // major<<16 | minor; the shell refuses a mismatch
const char *ferrous_stream_version_string(void);       // static, do not free
const char *ferrous_stream_last_error(void);           // thread-local, do not free
void        ferrous_stream_string_free(char *s);       // null is fine

FerrousStreamCode ferrous_stream_services_json(char **out_json);
FerrousStreamCode ferrous_stream_build_json(const char *service_id, const char *key,
                                            const char *server_override,   // NULL or "" = default
                                            uint32_t width, uint32_t height, uint32_t fps,
                                            const char *quality,           // "low"|"standard"|"high"
                                            char **out_json);
FerrousStreamCode ferrous_stream_validate_json(const char *service_id, const char *server,
                                               const char *key, char **out_json);
FerrousStreamCode ferrous_stream_ladder_json(uint32_t width, uint32_t height, uint32_t fps,
                                             char **out_json);
```

Result codes: `OK 0`, `E_INVALID -1` (null/empty/non-UTF-8 argument, width/height outside 16..=16384,
fps outside 1..=240, unknown quality), `E_UNKNOWN_SERVICE -2`, `E_MANAGED -3` (TikTok), `E_NEEDS_SERVER
-4` (Kick/Custom with no override), `E_VALIDATION -5` (the pair has errors), `E_TOO_LARGE -7`,
`E_PANIC -8`. A null `server_override` is the one nullable argument; a null `key` is not the same as
an empty key.

## Catalog (`ferrous_stream_services_json`)

`{ "schema": "ferrous.streamservices/1", "services": [ ... ] }`, in this stable order:
`twitch`, `youtube`, `kick`, `tiktok`, `facebook`, `custom`. Each entry has the fields the Setup
wizard asked for (`id`, `label`, `protocol`, `ingest_host`, `ingest_url_template`, `key_hint`,
`key_looks_like`, `key_max_len`, `max_bitrate_kbps`, `supports_hevc`, `supports_av1`, `notes`) and
some extras: `cap_kind`, `settings_name`, `default_server`, `managed`, `needs_server`,
`rtmps_required`, `key_min_len`, `max_long_side`/`max_short_side`, `max_fps`, `keyframe_secs`,
`host_suffixes`.

| id | protocol | default ingest | max bitrate | cap kind | max picture / fps | HEVC / AV1 | key length | key shape (hint only) |
|---|---|---|---|---|---|---|---|---|
| `twitch` | rtmps | `rtmps://ingest.global-contribute.live-video.net:443/app` | 6000 kbps | **advisory** | 1920x1080, 60 | no / no | 8..=128 | `live_<digits>_<chars>` |
| `youtube` | rtmps | `rtmps://a.rtmps.youtube.com:443/live2` | 50000 kbps | **advisory** | none stated, 60 fps | yes / yes | 8..=64 | `xxxx-xxxx-xxxx-xxxx-xxxx` |
| `kick` | rtmps | none: per channel, paste it as `server_override` | 8000 kbps | **documented** | 1920x1080, 60 | no / no | 8..=256 | `sk_<region>_<chars>` |
| `tiktok` | **managed** | none: issued per LIVE session | 10000 kbps | **advisory** | 1920x1080, 60 | no / no | no manual key | (none) |
| `facebook` | rtmps (required) | `rtmps://live-api-s.facebook.com:443/rtmp` | 9000 kbps | **documented** | 1920x1080, 60 | no / no | 8..=512 | `FB-<digits>-<digits>-<chars>` |
| `custom` | from the URL: rtmp, rtmps, srt, whip | none: any URL | 500000 kbps (encoder limit) | none | none | yes / yes (server's call) | 1..=1024 | any |

Where each number comes from:

* **Twitch 6000 kbps (advisory).** Twitch's Broadcasting Guidelines recommend up to 6000 kbps for
  1080p60 H.264 CBR with a 2 s keyframe interval. Ingest tolerates higher (commonly cited at 8500),
  but Twitch does not state that as a limit for this path, so it is advisory. Twitch standard ingest is
  H.264; HEVC and AV1 are only part of Enhanced Broadcasting, which the RTMPS path does not use. The
  default host is Twitch's global ingest; the URL shape is from the Twitch broadcasting docs
  (`rtmp://<ingest-server>/app/<stream-key>`) and the RTMPS form (`rtmps://...:443/app`) from the Amazon
  IVS documentation Twitch's ingest is built on. A regional ingest from Twitch's ingest list can be
  passed as `server_override`.
* **YouTube 50000 kbps (advisory).** YouTube publishes *recommended* ranges per resolution, not a
  maximum. 50 Mbps is the largest recommended H.264 value in that table (2160p60), used as an advisory
  ceiling. From the same page: up to 60 fps; keyframes every 2 s, never over 4 s; H.264, H.265 and AV1;
  RTMP and RTMPS (RTMPS recommended). The RTMPS guide requires port 443.
* **Kick 8000 kbps (documented).** Kick's help centre lists the encoder maximums: H.264 only, CBR only,
  8000 kbps, 1920x1080, 60 fps. Kick issues a per-channel server URL (`rtmps://<id>.global-contribute.live-video.net:443/app`),
  so there is no default. The key prefix is *not* documented by Kick, so the shape is only a hint.
* **Facebook 9000 kbps (documented).** The Live Video API reference: RTMPS required, H.264, up to
  1920x1080 at 30 or 60 fps, keyframes every 2 s (4 s maximum), "max video bitrate 9,000 Kbps".
* **TikTok 10000 kbps (advisory).** TikTok's own limits are not published where we can cite them; the
  figure is what Streamlabs documents for TikTok LIVE (10 Mbps video, 1080p60 maximum). Codec support
  beyond H.264 is undocumented, so it is reported as unsupported.
* **Key lengths.** No platform documents key lengths. Minimums and maximums are sanity bounds that
  catch an empty paste or a pasted URL; they are generous and are not platform limits.

### TikTok is managed

TikTok is **not** a manual key. The app uses the TikTok service's RTMPS hand-off
(`ferrous-tiktok-ffi`: `ft_tiktok_take_start_result`): the server and key are issued per LIVE session
and applied as a custom RTMP destination (`ask_each_time`, nothing is saved). So here:

* the catalog entry has `protocol: "managed"`, `managed: true`, an empty server and no key rules;
* `build_json("tiktok", ...)` returns `E_MANAGED` (`last_error`: "...managed hand-off... Route to the
  TikTok dock") and builds nothing;
* `validate_json("tiktok", ...)` always reports `ok: false` with `managed_service`, plus
  `tiktok_manual_key` (or `key_is_username` for an `@name`) when something was typed in the key box.

The wizard never shows a key field for TikTok.

## Build (`ferrous_stream_build_json`)

Returns what the stream settings need:

```json
{
  "schema": "ferrous.streamservices.build/1",
  "service": "twitch",
  "server": "rtmps://ingest.global-contribute.live-video.net:443/app",
  "key": "live_...",
  "protocol": "rtmps",
  "video":   { "width": 1920, "height": 1080, "fps": 60 },
  "encoder": { "rate_control": "Cbr", "bitrate_kbps": 6000, "keyframe_secs": 2, "keyframe_interval_secs": 2 },
  "quality": "standard",
  "cap":     { "max_bitrate_kbps": 6000, "kind": "advisory" },
  "settings": {
    "service": "Twitch", "server": "...", "key": "...",
    "encoder": { "rate_control": "Cbr", "bitrate_kbps": 6000, "keyframe_interval_secs": 2 }
  },
  "warnings": [ { "code": "...", "message": "..." } ]
}
```

* `server` is the catalog default unless `server_override` is given; an explicit override is honoured
  as given (after validation), which is how Custom, Kick and self-hosted relays work. `protocol` follows
  the scheme of the server that will really be used. RTMPS is the default wherever the service takes it
  and the only choice for Facebook.
* `encoder.keyframe_secs` is the requested name; `keyframe_interval_secs` is the same number under the
  name `EncoderSettings` uses, so the object can be merged into a settings file directly.
* `settings` names only what this library decides (service, server, key, rate control, bitrate,
  keyframe). Merge it over the user's `StreamSettings`; the encoder name, preset and audio bitrate stay
  theirs. `settings.service` is the name the core service list uses (`"Twitch"`, `"YouTube (RTMPS)"`,
  `"Facebook Live"`, `"Custom"`); Kick is not in `STREAM_SERVICES`, so it is `"Kick"`.
* The bitrate is the ladder tier for `video` (below), **clamped to the service cap**. Over-cap requests
  are clamped and reported, never exceeded silently:
  * `resolution_clamped`: the picture is scaled down (aspect kept, even sizes) to fit the service's
    1920x1080 box, in either orientation (1080x1920 is fine);
  * `fps_clamped`: the frame rate is lowered to the service maximum;
  * `bitrate_clamped` (documented cap) / `bitrate_clamped_advisory` (advisory cap): the tier wanted
    more than the cap; the message says how much and, if even the standard tier is over, suggests a
    lower resolution or 30 fps.
* Validation warnings (`rtmps_recommended`, `host_not_in_catalog`, ...) are copied into `warnings`;
  validation *errors* stop the build with `E_VALIDATION`.

## Ladder (`ferrous_stream_ladder_json`)

```text
ideal = round( 4000 * (width * height) / (1920 * 1080) * (1.5 if fps > 30 else 1.0) )
tier  = clamp( round(ideal * multiplier / 50) * 50, 100, 500000 )     multiplier: low 0.6, standard 1.0, high 1.4
```

`ideal` is `ferrous_encode::autoconfig`'s own bitrate formula (that function is private, so it is
repeated here and a test pins it against `autoconfig::recommend`). Units are kbps and seconds and the
range is the encoder settings' (100..=500000 kbps), so the numbers can be offered as "recommended"
values and written to the settings unchanged. Examples: 1080p30 -> 2400 / 4000 / 5600; 1080p60 ->
3600 / 6000 / 8400; 720p30 -> 1050 / 1800 / 2500.

The ladder is monotone in resolution and frame rate (a test sweeps both), and `low <= standard <= high`.
It does not know the service: `build_json` clamps the chosen tier to the cap, and a test proves that
no service, size, frame rate or tier ever comes out above its cap.

## Validation (`ferrous_stream_validate_json`)

`{ "ok": bool, "errors": [ { "path", "code", "message" } ], "warnings": [ same ] }`. `path` is
`service`, `server` or `key`. Problems are data (the call returns 0); the return code is only for
null or over-large arguments. **Messages never contain the key.** An empty `server` means "the
catalog default" and is an error only for Kick and Custom.

| Mistake | Example | Result |
|---|---|---|
| Full ingest URL pasted into the key | key `rtmps://ingest.../app/live_123_abc`, or `live.twitch.tv/app/live_123_abc` | error `key_is_url` |
| Stream key pasted into the server | server `live_123456789_AbCdEf...`, or a YouTube-shaped `abcd-efgh-...` | error `key_in_server` |
| Key appended to the server | server `rtmps://.../app/live_123_abc` | error `server_contains_key` |
| A username instead of a key | key `@streamer_name` | error `key_is_username` |
| TikTok key typed in | any key for `tiktok` | error `managed_service` + `tiktok_manual_key` |
| Space in the key | `live_123 abc` / `"live_123_abc "` | error `key_has_space` / `key_edge_space` |
| CR/LF in the key | `"live_123_abc\r\n"` | error `key_has_newline` |
| Other control or non-ASCII characters | | errors `key_control_char`, `key_not_ascii` (not for Custom) |
| Empty / too short / too long key | `""`, `abc`, 200 chars | errors `key_empty`, `key_too_short`, `key_too_long` (empty is allowed for custom srt/WHIP) |
| Trailing `?`, `&` or `#` in the key | `live_123_abc?` | error `key_trailing_mark` |
| Query in the key | `...?bandwidthtest=true` | warning `twitch_bandwidthtest` (stream not visible); `key_has_query` elsewhere except Facebook, whose keys can carry one |
| No scheme | server `live.twitch.tv/app` | error `server_no_scheme` |
| Wrong scheme | `http://` for Twitch, `srt://` for a catalog service | error `server_scheme` |
| Port out of range / not a number | `:99999`, `:abc` | error `server_port` |
| Bad host, user:password@ | `rtmps:///app`, `rtmps://u:p@host/app` | errors `server_host`, `server_credentials` |
| Trailing `?` or `#` on the server | `rtmps://.../app?` | error `server_trailing_mark` (`server_fragment` for `#text`; a real `?query` is the warning `server_query`) |
| RTMP where RTMPS is required | Facebook over `rtmp://` | error `rtmps_required`; warning `rtmps_recommended` elsewhere |
| Unusual port for the scheme | `rtmps` on 1935, `rtmp` on 443 | warning `port_unusual` |
| Another service's host | Twitch server on `a.rtmps.youtube.com` | error `host_wrong_service` |
| A host that is not in the catalog | a relay or self-hosted server | **warning** `host_not_in_catalog`, never an error |
| SRT without a port | `srt://host` | error `srt_port_missing` |
| Unexpected key shape | a Twitch key not starting `live_` | warning `key_format_unexpected` |

Custom accepts `rtmp://`, `rtmps://`, `srt://` and a WHIP `https://` endpoint (`http://` warns
`whip_insecure`) and never checks the host.

## Qt recipe: the Setup wizard

1. On start, call `ferrous_stream_services_json` once and cache it. Offer the six services by `label`.
2. **Pick a service.** If its entry has `managed: true` (TikTok), do not show a key field: send the
   user to the **TikTok dock** (the `ferrous-tiktok-ffi` hand-off) and stop. Otherwise show `key_hint`
   under the key field. If `needs_server` is true (Kick, Custom), show a server field too; otherwise
   keep it behind an "Advanced" switch with `default_server` as its placeholder.
3. **Paste the key, validate inline.** On every edit (debounced), call `ferrous_stream_validate_json(id,
   server, key)`. Show each `errors[]` entry under the field named by `path` and disable *Next* while
   `ok` is false; show `warnings[]` in a softer style. Never log the key.
4. **Pick a quality.** Call `ferrous_stream_ladder_json(w, h, fps)` with the output size and frame rate
   and offer `tiers[]` (default `recommended`).
5. **Build.** Call `ferrous_stream_build_json(id, key, server_override, w, h, fps, quality)`. Show
   `warnings[]` (a clamp is something the user should read). Merge `settings` over the current
   `StreamSettings` (`service`, `server`, `key`, and the three encoder fields) and apply it through
   `apply_settings_async`, like any other settings change. If `video` differs from what was asked, set
   the output size to it.
6. A `E_MANAGED` result means you reached step 5 for TikTok by mistake: route to the TikTok dock.

## Header and regeneration

`include/ferrous_streamservices.h` is generated and checked in:

```text
cd crates/ferrous-streamservices-ffi
cbindgen --config cbindgen.toml --crate ferrous-streamservices-ffi --output include/ferrous_streamservices.h
```

`tests/header.rs` compiles the header as C11 and C++17 (`-Wall -Wextra -Wpedantic -Werror`), links the
built library and runs `tests/header/smoke.c` and `smoke.cpp`. On Windows run
`crates\ferrous-streamservices-ffi\tests\header\check.bat` (MSVC, same checks).

## Packaging (`tools/package-qt.ps1`)

`tools/package-qt.ps1` is outside this crate's remit, so it is **not** changed here. To ship the DLL:

* add `-p ferrous-streamservices-ffi` to the `cargo build --release ...` line (line 17 documents it;
  the script's own prerequisite message does too);
* follow the `ferrous_tiktok_ffi.dll` pattern: `Assert-PathExists` on
  `target\release\ferrous_streamservices_ffi.dll` (near line 840), `Copy-Item` it into `$Staging` (near
  line 923) and `Assert-StagedFile` it (near line 948);
* if the Qt shell loads it at start-up, add the staged-process module check alongside the TikTok one
  (near line 603).

## Tests

`cargo test -p ferrous-streamservices-ffi` (31 unit tests + the header test): catalog shape and stable
ids; every service builds a valid pair; TikTok refuses a key; Twitch/YouTube choose RTMPS and the right
ingest; over-cap bitrate, resolution and frame rate are clamped with warnings; the ladder is monotone
and never exceeds a cap after clamping; each key and server mistake above; realistic keys per service
are accepted without warnings; unknown service and custom servers; the built JSON deserialises into the
real `StreamSettings`/`EncoderSettings` and survives `Settings::sanitize` unchanged; the ladder formula
equals `ferrous_encode::autoconfig`'s; null/oversized/non-UTF-8 arguments; hostile inputs never panic.
