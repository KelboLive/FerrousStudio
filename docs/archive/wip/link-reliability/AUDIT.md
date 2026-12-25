# Ferrous Link — reliability and coverage audit

Read-only audit of `crates/ferrous-link` and its engine/FFI/shell integration, branch
`ui/modern-shell`, 2026-12-05. Nothing outside `docs/wip/link-reliability/` was written; no
`cargo`, `cmake`, `git` or `ferrous_qt.exe` was run. Tests were read, not executed, so every
statement below is about what the code *says* it will do. Where a claim needs a measurement I say so
instead of asserting it.

**Status (2026-12-08): historical.** The C10 reconnect work (`AUDIT-LINK-FULL.md` §14.9) and L5/L16
(§14.3/§14.10) fixed several of the behaviours below; a dated **Fixed** note marks each. In short: the
flat 2 s retry is now 250 ms for the first 10 s then 250/500/1000/2000 ms with ±20 % jitter; the
receiver publishes a `state` (`connecting`/`live`/`recovering`/`stalled`/`reconnecting`/`stopped`)
and a `retry_in_ms` countdown; a session that ends clears `Timeline::current` as well as the queue, so
the last picture cannot outlive the connection; the sender's accept is blocking with a stop wake-up
instead of a 30 ms poll; and the handshake limiter counts outcomes, not attempts. The rest of the
audit — what the suite does and does not pin down — is still a fair read.

Protocol design, wire format evolution and the PAKE construction are another lane. This one is about
what happens when the network, the peers and the users misbehave, and what the test suite does and
does not pin down.

## Files read

| Area | Files |
| --- | --- |
| crate | `src/lib.rs`, `sender.rs`, `receiver.rs`, `protocol.rs`, `codec.rs`, `discovery.rs`, `pake.rs`, `timing.rs`, `quality.rs`, `native.rs`, `mfdec.rs`, `gpu_ring.rs`, `ts.rs`, `tsdemux.rs`, `fuzz.rs` |
| tests | `tests/link_e2e.rs`, every `#[cfg(test)]` module in the crate |
| integration | `crates/ferrous-engine/src/lib.rs` (link start/stop/restart, render-loop push, idle gates), `crates/ferrous-engine/tests/record_e2e.rs`, `crates/ferrous-capture/src/lib.rs` (`LinkSource`), `crates/ferrous-ffi/src/outputs.rs`, `crates/ferrous-config-ffi/src/{schema,validate}.rs` |
| shells | `app/src/app.rs`, `app/src/docks.rs` (egui, shipping), `ui-qt/statsbridge.{h,cpp}`, `ui-qt/LinkPanel.qml`, `ui-qt/enginebridge.{h,cpp}` (Qt) |

---

# 1. What the code actually does

Short version, because the answers depend on it.

**Sender** (`LinkSender`) is one TCP listener plus a fan-out:

* `link-accept` accepts and hands each socket to a `link-handshake` thread (max 8 at once, 5 s
  timeouts). A successful handshake adds a `Client` to `clients`.
* One encoder path per link: JPEG (N workers → `link-order`), lossless (one `link-encode`), or a
  hardware byte stream (`link-encode` → FFmpeg, or the engine's in-process NVENC via
  `stream_input()` → `link-stream`).
* Per client: a `link-send` writer thread that drains an **ordered, byte-budgeted channel**
  (audio, pongs, stream chunks) and a **3-deep video deque** (newest wins), plus a reader thread
  that answers `PING` with `PONG`.
* `push_frame` returns immediately when `stats.clients == 0`; the engine also skips composing for
  such a link (`engine/src/lib.rs:4949`, `4137`, `4249`). Idle really is idle — *as long as the
  count is right* (see §5).

**Receiver** (`LinkReceiver`) is one `link-receive` thread that loops:
`resolve(target) → session() → 2 s sleep`. A session connects (3 s connect timeout), reads the
Hello (5 s timeout), validates the version/size/encryption, runs the PAKE or plaintext AUTH, then
reads messages with **no timeout** until an error. Decoding is off the socket thread (2–8 JPEG
workers, 1 lossless worker, or a TS demuxer feeding Media Foundation / FFmpeg). A `link-present`
thread re-times frames into `Timeline` (32 frames), which the render thread polls.

---

# 2. Test coverage

Every test in the crate, plus the engine-level link tests. "Blind spot" is what the test cannot
catch even though it looks related.

## 2.1 `src/protocol.rs` (6)

| Test | Proves | Blind spot |
| --- | --- | --- |
| `seal_open_roundtrip_and_wrong_pin` | AEAD round-trip, wrong key rejected, counter lock-step | No replay, reorder, nonce wrap, direction separation, tampered tag inside a valid ciphertext |
| `receive_timing_does_not_change_the_wire_protocol` | `PROTO_VERSION == 4`, kinds 1–7, Hello field names frozen | Pure constants; nothing about behaviour |
| `handshake_reads_are_bounded_before_allocating` | A 4 KiB length is refused for a 1 KiB cap *before* allocating; exact size accepted | Only the handshake cap; `read_raw`'s 64 MiB cap is never tested |
| `random_hex_is_not_zero_and_fails_closed` | 16 bytes → 32 hex chars, not all zero | RNG failure path not exercised |
| `interruptible_read_retries_timeouts_and_honours_stop` | `WouldBlock` retries keep framing; deadline and stop both return `Err` | This helper is used by **nothing** in the session path (see §3) |
| `malformed_handshake_and_frame_bytes_never_panic` | 2 000 LCG-random buffers through framing, Hello JSON, AEAD open, `parse_header`: no panic | Deterministic, not a real fuzzer; no decoder, demuxer or session state machine |

## 2.2 `src/codec.rs` (11)

| Test | Proves |
| --- | --- |
| `jpeg_from_ycbcr_planes_decodes_to_the_right_colour` | JFIF-YCbCr → JPEG → BGRA colour is right (blue stays blue) |
| `jpeg_roundtrip_is_close` | Header `(ts,w,h)` preserved, output opaque, mean error < 4, ≥5× compression |
| `lossless_is_exact_and_deltas_are_small` | Byte-exact round-trip incl. alpha; a static delta is >20× smaller than a key |
| `hostile_headers_are_refused_not_fatal` | 0×0, 65535², `u32::MAX²`, 100k², 4-billion chunk count, lying LZ4 size → `None`, no OOM/panic |
| `frame_bytes_checks_sizes` | 1080p/8K accepted; 0, 65535², `u32::MAX²` rejected |
| `scale_down` | Box downscale keeps a solid colour |
| `lossless_bytes_match_the_previous_encoder` | Wire bytes identical to a frozen legacy encoder (9 frames × forced key) |
| `jpeg_bytes_match_the_previous_encoder` | Byte-identical to the legacy turbojpeg path (4:2:0 and 4:4:4, q90/q60) |
| `jpeg_nv12_bytes_match_the_previous_encoder` | GPU-YCbCr path byte-identical to the planar-YUV encode |
| `decoded_jpeg_is_opaque_without_a_scrub` | Alpha is 0xFF without a post-pass |
| `nv12_round_trip_matches_the_encoder_converter` | NV12→BGRA fidelity; grey stays grey |

Blind spot across all of them: every one is single-frame or small-N. None feeds a decoder a stream
with a *hole* (see §9, T4).

## 2.3 `src/timing.rs` (3) and `src/quality.rs` (12)

`percentiles_track_a_synthetic_ramp`, `rolling_window_wraps_and_keeps_the_newest_samples`,
`clock_is_monotonic_and_microseconds`; and for quality: `a_perfect_stream_has_no_jitter_loss_or_reorder`,
`a_constant_delay_is_not_jitter_even_when_it_changes_between_streams`,
`alternating_delay_has_a_known_p95_and_std`, `a_dropped_frame_counts_as_loss_not_reorder`,
`an_out_of_order_frame_is_a_reorder_and_credits_the_gap`, `a_late_picture_is_late_without_loss`,
`decode_percentiles_track_a_ramp_with_a_stall`, `the_window_rolls_over_and_forgets_old_samples`,
`a_pause_is_a_new_segment_not_loss`, `reset_clears_the_window_and_keeps_the_frame_rate`,
`zero_and_duplicate_timestamps_never_count_as_loss`, `a_snapshot_without_samples_reads_as_no_data`.

These are genuinely good: the measurement layer is the best-tested part of the crate. Proves the
arithmetic of jitter/loss/late/decode percentiles, the 300-frame roll, and that a session pause is a
new segment rather than loss. Blind spot: they test the *numbers*, not the *decision* those numbers
should drive (there is no "bad link → tell someone" code anywhere).

## 2.4 Discovery (2), PAKE (3), TS (3)

| Test | Proves | Blind spot |
| --- | --- | --- |
| `last_known_names_are_trimmed_and_bounded` | 64-entry LRU-ish bound, case/space-insensitive keys | `seen()` itself is unbounded between `discovered()` calls (§8) |
| `least_recently_seen_name_is_evicted` | Eviction order | — |
| `matching_codes_agree_and_wrong_codes_fail` | Same PIN → same key + confirmations; different PIN → both reject | Not "unlimited guesses", see §5 |
| `a_tampered_transcript_fails_confirmation` | Hello is PAKE AAD: one changed field ⇒ confirmation rejected | — |
| `a_relayed_mitm_cannot_confirm` | A spliced MITM with a guessed code fails on both legs | — |
| `finds_keyframes_and_remembers_tables_across_odd_chunks` | `ts::Scanner` keeps PAT/PMT and finds keyframes across chunk boundaries | One synthetic stream |
| `pictures_come_out_whole_whatever_the_chunking` | Real x264 TS → every picture whole/in order for 6 chunk sizes, bytes equal to the elementary stream | Needs `ffmpeg` on PATH, else silent skip |
| `garbage_and_cut_streams_never_panic` | 200 junk chunks produce nothing, no panic | Does not check that `pes` is bounded (it is, 32 MiB) |

## 2.5 `src/native.rs` (2)

* `a_real_stream_becomes_frames_in_the_timeline` — real x264 TS → demux → fake decoder → timeline;
  `frames` count matches pictures. **Requires `ffmpeg`**, else skips.
* `a_decoder_error_stops_the_loop_with_the_reason` — a decoder error ends `run()` with the reason.

No test of the real Media Foundation decoder (`mfdec.rs` has **no tests at all**), no test of the
FFmpeg fallback handover, and no test of `write_at`'s blocking send when the decoder is slow (§3).

## 2.6 `src/receiver.rs` (10)

| Test | Proves |
| --- | --- |
| `short_audio_messages_are_empty_not_fatal` | `audio_pcm` never slices out of bounds |
| `stopping_the_session_stops_the_pinger` | `StopOnDrop` clears `alive` |
| `decode_and_display_samples_aggregate_without_allocating_per_frame` | counters and p50/p95 aggregation; `stats_line` text |
| `timeline_counts_new_pictures_dropped_and_late` | 3 due pictures → 1 displayed, 2 dropped, 1 late; re-reading is not a second display |
| `timing_can_be_disabled_for_zero_cost` | with timing off every counter/ring stays untouched |
| `quality_reports_missing_slots_and_late_pictures` | receiver-side quality wiring (samples/loss/late/percentiles) |
| `an_nv12_consumer_does_not_count_a_bgra_picture_as_displayed` | an NV12-only consumer does not consume a BGRA picture |
| `pacer_reports_late_frames` | a frame ready after its due time is clamped and flagged late |
| `names_match_ignoring_case_spaces_and_by_computer_name` | discovery name matching rules |
| `display_names_wait_instead_of_dns_lookup` | `resolve` only treats `[A-Za-z0-9.-]` as a host; bare IP gets `:47778` |

## 2.7 `sender.rs` (0)

There is **no unit test for the sender at all** — not for `broadcast`, `broadcast_video`,
`broadcast_stream`, `add_client`, `handshake`, the port-reuse loop, or `Drop`. Everything the sender
does is only exercised indirectly by the 13 e2e tests.

## 2.8 `tests/link_e2e.rs` (13)

| Test | Proves | Skips when |
| --- | --- | --- |
| `jpeg_link_with_pin_audio_and_stats` | loopback JPEG+PIN+audio; colour, audio samples, `connected`, name, rtt<200 ms, latency<500 ms, all B11 counters >0, quality ordered, sender `clients==1`, `kbps>0` | — |
| `wrong_or_missing_pin_is_refused` | wrong PIN ⇒ no frame, `error` non-empty, not connected; missing PIN ⇒ error contains "PIN" | — |
| `a_pin_receiver_refuses_an_unencrypted_sender` | no frames; error contains "unencrypted" | — |
| `lossless_link_is_exact_including_alpha` | lossless pixels byte-equal through a real connection | — |
| `hardware_codec_stream_decodes` | H.264 (libx264) via FFmpeg decodes to a plausible picture | `ffmpeg` not on PATH |
| `discovered_by_name` | a beacon is heard and a name-only target connects | UDP 47777 already bound |
| `static_scene_repeats_and_late_joiners_get_the_picture` | repeats don't displace a pending frame; a late joiner gets a real picture (JPEG + lossless); static frames <200 B; both drops shut threads down | — |
| `receiver_follows_encoder_switches` | 4 sender swaps on one port; the receiver reconnects and shows the new codec's picture | `ffmpeg` missing |
| `receiver_survives_a_hostile_sender` | zero-length message, short audio, 0×0 video frame; the receiver keeps running and reconnects **twice** | — |
| `each_connection_gets_a_fresh_pake_share` | two handshakes produce different PAKE shares | — |
| `a_tampered_hello_is_refused` | a proxy changing `name` ⇒ no video, error mentions pairing/confirmation | — |
| `a_silent_connection_does_not_block_real_receivers` | 3 silent sockets don't stop a 4th real receiver (cap is 8, so this never reaches it) | — |
| `externally_fed_link_stops_while_its_encoder_still_runs` | `LinkSender::drop` completes in <5 s while the encoder channel is still open; the encoder then sees `Disconnected` | — |
| `externally_fed_hevc_stream_decodes` | in-process-encoder path decodes HEVC from a file | reads `/tmp/tsx/out.ts` — **never present on Windows**, so this test is a permanent no-op |

Engine level (`crates/ferrous-engine/tests/record_e2e.rs`):
`ferrous_link_between_two_engines` (lossless + PIN, engine A → engine B shows the colour),
`jpeg_link_from_gpu_ycbcr` (GPU-JPEG path). Both are happy-path and slow (8 s polls).

## 2.9 Coverage against the failures the owner asked about

| Failure mode | Covered? | What exists | What is missing |
| --- | --- | --- | --- |
| Stalled receiver (connects, then stops reading) | **No** | `a_silent_connection_does_not_block_real_receivers` covers *pre-handshake* silence | Nothing connects and then stops reading. `broadcast_video` never checks the byte budget and no write timeout exists, so a stalled JPEG client is never dropped while the peer's OS is alive (§8, item 2) |
| Mid-stream disconnect | **Partial** | `receiver_survives_a_hostile_sender` drops the socket and counts reconnects; `receiver_follows_encoder_switches` drops a sender 4× | No assertion on `connected`, on what `latest_frame` returns after the drop, on the sender's `clients` after a receiver vanishes, or on the error text |
| Keyframe recovery | **Partial** | Late joiner on a static scene (JPEG + lossless); encoder switch | No test of *losing* a delta and recovering; no test of the `needs_key`/`want_key` path that a full video queue triggers; no test that a suppressed delta is followed by a key |
| Reconnect storm | **No** | 4 sequential sender swaps | No many-receivers-at-once, no flapping client, no >8 pending handshakes, no repeated wrong-PIN attempts, no two receivers at different speeds |
| Corrupt / malicious input | **Partial** | parsers ×2 000 buffers; hostile sender with 3 malformed messages; tampered Hello | No AEAD tag corruption mid-stream, no wrong message kind, no truncated body, no flood, no per-message size abuse, no decoder-desync input |
| Huge frame | **Partial** | `hostile_headers_are_refused_not_fatal` (codec-level only) | Nothing at the wire level: 64 MiB `MAX_MESSAGE` vs 256 MiB `MAX_FRAME_BYTES` is never crossed in a test (§8) |
| Zero-byte | **Partial** | one zero-length message in the hostile test | zero-length AUTH, zero-byte VIDEO payload, `REPEAT` with <8 bytes, `STREAM` with exactly 8 |
| Client that never acknowledges | **No** | — (there is no ack concept; the sender only notices a closed socket) | Everything |
| Two clients at different speeds | **No** | two receivers exist in the static test, both loopback | No slow client, no per-client fairness/drop/queue assertions |
| Port in use / duplicate ports | **No** | — | Nothing |
| Wrong protocol version | **No** | code has a clear message | Untested |
| Sender gone while a session is mid-GOP | **Partial** | encoder switches drop senders | No assertion about what the receiving scene shows |

---

# 3. Threading and lifetimes

## 3.1 Ownership

| Thread | Owns | Ends when |
| --- | --- | --- |
| sender `link-accept` | `TcpListener` | `stop` (a loopback wake-up, C14; the old 30 ms poll is gone) |
| sender `link-handshake` ×≤8 | the accepted `TcpStream` until the handshake finishes | 5 s timeout / success / error |
| sender `link-beacon` | `Announcement` | `stop` (100 ms poll) |
| sender `link-send` (per client) | write-half clone, tx `Cipher`, ordered `rx`, video deque, `wake` | write error or channel close |
| sender *(unnamed)* reader (per client) | read-half clone, rx `Cipher`, `pong_tx` clone | read error |
| sender `link-jpeg-N` / `link-order` / `link-dispatch` / `link-encode` / `link-stream` | encoders, FFmpeg stdio, TS scanner | `frames` channel closed |
| sender *(unnamed)* bandwidth meter | — | `stop` (1 s poll) |
| receiver `link-receive` | reconnect loop **and the session's socket loop** | `stop` + socket shutdown |
| receiver pinger (per session, detached) | `alive`, tx `Cipher`, socket clone | `alive == false` + ≤1 s sleep |
| receiver `link-decode-N` (joined) | `JpegDecoder`/`LosslessDecoder` | `job_tx` closed |
| receiver `link-present` (joined) | pacer, reorder map, `Timeline` handle | `done` closed |
| receiver `link-stream-dec` (FFmpeg, detached) | child `stdout`, pool, `Timeline` | `read_exact` fails (child killed) |
| receiver `link-native-dec` (per session, joined by `NativeDecoder::drop`) | MF decoder, D3D11 device, `Timeline` | channel closed |
| process-global `link-discovery` | UDP socket | never |

## 3.2 Can a late callback touch a freed sender or client?

**No use-after-free.** Everything shared is `Arc`/clone-owned (`clients`, `queued`, `video`, `wake`,
`stats`, `timeline`, `Cipher`), and the thread only touches what it owns. Three caveats:

* `LinkSender::drop` joins only `self.threads` (accept, beacon, encoders, order/present, stream,
  meter). The per-client `link-send` and reader threads are **detached**: `drop` shuts their sockets
  down but never joins them. They exit shortly after (blocked `write`/`read` unblocks on
  `shutdown(Both)`), so this is a live-thread window, not a dangling pointer.
* `drop` kills the FFmpeg child *before* joining `link-encode`/`link-stream`, which is the correct
  order: a thread blocked in `stdin.write_all` is released by the child dying.
* The receiver's per-session pinger is detached and can outlive its session by ≤1 s, holding only
  its own `Cipher` and a clone of the dead socket; it dies on the first write error.

## 3.3 The real teardown hazard: a join that can block forever

The closest analogue to the NVENC teardown bug is not a shared session, it is **two unconditional
blocking sends on the receiver's session thread**:

* `NativeDecoder::write_at` → `tx.send(...)` on `bounded(256)` (`native.rs:67,92-96`).
* `StreamDecoder::write` → `stdin.write_all(...)` on the FFmpeg pipe (`receiver.rs:738-741`).

Both are deliberate backpressure, and both run on `link-receive`. If the decoder stops consuming
(driver hang, device loss, FFmpeg wedged or CPU-starved), that thread is parked inside `send`/
`write_all` and **cannot reach the 3 s / 5 s stall watchdog below it, cannot read the socket, and
cannot observe `stop`**. `LinkReceiver::drop` (`receiver.rs:580-590`) then does
`stream.shutdown()` and `thread.join()` — and `shutdown` does not unblock a channel send or a pipe
write. Result: dropping the source (scene switch, settings apply, closing the engine) blocks the
calling thread indefinitely. The crate already contains the right primitive
(`read_raw_interruptible` with `stop` + `deadline`, `protocol.rs:169-210`) but the session does not
use it.

Same class of hazard exists on the sender side with the port lease:

* `stop_links` (`engine/src/lib.rs:5662-5672`) waits ≤500 ms for the audio thread to release its
  `Arc<LinkSender>`, then drops the last ref so the listener closes on *that* thread and the port is
  recorded as just released. If the audio thread is slower than 500 ms, `LinkSender::drop` runs
  later on another thread, the new sender tries to bind the still-held port, `start` gives up and
  returns an OS error, and the link is silently missing until the next settings apply. That is the
  same shape as the "two sessions on one device" bug: the *release* is not synchronised with the
  *re-acquire*.

## 3.4 Other ordering notes

* `add_client` spawns both per-client threads before pushing the `Client` into the list, so no
  broadcast can see a client whose writer is not running. If the spawn fails (`.ok()`), the client
  is still pushed: `wake` then fills its `bounded(1)` and video stays capped at 3 — capped, but the
  client is a permanent phantom until its socket errors.
* `*stream_slot.lock() = Some(stream.try_clone())` is never cleared at session end; it is overwritten
  by the next session. `Drop` therefore shuts down a stale clone between sessions — harmless.
* `link-receive`'s `resolve` → `to_socket_addrs` (DNS) has **no timeout** and is not covered by the
  3 s `connect_timeout`. A hostname target with a broken DNS server parks the thread; `Drop` waits.
* `MfDecoder` balances `MFStartup`/`MFShutdown` per instance and calls `CoInitializeEx` on the decode
  thread without `CoUninitialize`. Balanced enough; thread-lifetime only.

---

# 4. Configuration validation

| Input | Today's behaviour | Surfaced? |
| --- | --- | --- |
| Port not a `u16`, <0 or >65535 | Rejected by the JSON type and the schema range (`config-ffi/schema.rs:428-430`) as a settings error | Yes — settings dialog |
| Privileged port (1–1023) | Schema accepts (range is 0–65535). `TcpListener::bind` fails with WSAEACCES; `start_active_link` emits `Ferrous Link "x" failed: <os text>` | Only as a transient engine event/toast; the link is absent from the dock, settings still say Enabled |
| Port already in use, explicit port | `start` retries only if *this process* released it <5 s ago (`released()`, `sender.rs:245-291`); otherwise `bind` error is returned | Transient event only; no retry until the next settings apply |
| Port already in use, port 0 (auto) | Silently binds 47779…47827 and announces the new port | Sender UI says "ready on port N"; a receiver configured by **bare IP** still dials `:47778` and gets "refused … check the output is enabled" — the most misleading message in the feature |
| Two outputs with the same explicit port | **Not validated.** The second fails to bind; one link exists, one does not | Transient event; the settings pass validation |
| Link resolution larger than the canvas | Caught (`validate.rs:520-528`) | Yes |
| Odd width/height | Allowed; the engine masks to even (`& !1`) and the receiver makes a ≥2×2 decoder | Silent |
| Client with a different resolution | Impossible mid-session (the size is in the Hello); a sender size change restarts the sender | — |
| Client with a different codec | Same — the codec is in the Hello, not negotiated per frame | — |
| Different protocol version | Refused with a clear message (`receiver.rs:875-882`) | egui panel only; **not in the FFI array**, so invisible in Qt |
| "TLS off" | There is no TLS. An empty PIN = plaintext, unauthenticated link; the Hello (name, size, fps, codec) is always cleartext, encrypted or not | Beacon says `encrypted:false`; UI help says "anyone on the network can watch" |
| Empty PIN | Deliberate open link (`encrypted:false`); a PIN receiver refuses it and an open receiver refuses a PIN sender (`validate_encryption`, tested) | Clear both ways |
| PIN typo (both non-empty, different) | PAKE confirmation fails. The message is `pairing confirmation failed: <crate detail>` — **not** "wrong PIN" | egui only. `receiver.rs:1086-1089`'s `"wrong PIN for …"` branch is **unreachable**: for an encrypted link the handshake fails before the record layer, and for an open link `Cipher::open` never fails |
| PIN strength | Any string, including `"1"`. No minimum, no lockout; the sender accepts a new guess every handshake (≤8 at a time), and the receiver retries every 2 s by itself | Nothing tells the user a 1-digit PIN is weak |
| Duplicate output names | Rejected (`validate.rs:658-664`) | Yes |
| Same sender target used by two sources | Allowed | `stats_for` returns the first match; two receivers both run |

Errors are *surfaced* in the egui shell (source properties: `app/src/app.rs:5133-5143`, stats dock:
`app/src/docks.rs:914-946`) and *swallowed* in Qt: `receiver_link_json` (`ffi/outputs.rs:839-847`)
carries only `role/name/source_id/sender/receiver_quality`. There is no `connected`, no `error`, no
`fps/kbps/latency/rtt` for receivers anywhere in the FFI. Qt can therefore only show the quality
window, and after a drop that window keeps its last values (§7).

---

# 5. Reconnect behaviour

**Sender with no client**

* `push_frame` returns before cloning anything (`sender.rs:829-843`); `push_audio` likewise. The
  engine also skips composing for a clientless link. So no encode and no compose.
* A single exception: a non-external Hardware link still **spawns and keeps its FFmpeg process**
  alive from `start()` onwards, idle on `stdin`. No CPU, but a process per enabled link with nobody
  watching.
* A newly connected client sets `force_key`, and the engine forces one real draw when
  `link_clients_last` flips, so the first picture is a keyframe, not a repeat. Good.
* Cheap: 2 threads per client, one beacon/s, a blocking accept (C14: no poll interval).

**Receiver with no sender**

* Fixed 2 s sleep between attempts (`receiver.rs:515-520`) — no backoff, no jitter, no cap. With a
  `connect_timeout` of 3 s and a DNS lookup it is one attempt every ~2–5 s, forever, on battery too.
  **Fixed (2026-12-08, C10/§14.9):** a flat 250 ms step for the first 10 s of an outage, then
  250/500/1000/2000 ms (cap 2 s) with ±20 % jitter; permanent failures (wrong PIN, version mismatch,
  unusable size) go straight to the 2 s step and are not retried fast.
* Not a spin: the sleep is a real sleep; nothing is logged per attempt (the sender rate-limits to
  one warning per IP per minute).
* `connected` is set false only *after* the failed session returns; the error text is replaced on
  every attempt.
  **Fixed (2026-12-08):** `state` is published while the receiver waits (`connecting`,
  `recovering`, `stalled`, `reconnecting`, `stopped`) with a `retry_in_ms` countdown, and `stalled`
  at 1.5 s of silence clears `connected` without ending the session.
* **It keeps showing the last picture.** `session` ends with `timeline.queue.clear()`
  (`receiver.rs:1290`) but leaves `Timeline::current`. `take_due` returns `current` unconditionally
  (`receiver.rs:403-411`), so `latest_frame()` returns the pre-disconnect frame forever, and the
  engine composes it into the program. This is the frozen-stream failure in §9.
  **Fixed (2026-12-08):** `Timeline::clear` drops the queue *and* `current`, and the session is
  bumped so a decoder that outlives it cannot repaint the next one (§14.10's test
  `2745-2771`). `stale_frame_polls` counts any picture handed over while `connected` is false.
* The quality window is *not* reset on disconnect (only `begin_quality` at the next successful
  handshake), so the last 300 frames' health persists across a dead link.

**Backoff judgement.** For a LAN peer, 2 s is fine; the risk is a hostname target where DNS blocks
longer than the sleep (see §3.4), and the cost of an idle receiver is small. I would not add
exponential backoff before fixing the status reporting.

---

# 6. Resource bounds

| Thing | Bound | Worst case |
| --- | --- | --- |
| sender `clients` | **none** | No cap on *connected* clients (only 8 handshakes at once). 100 receivers = 200 threads + 8 MB kernel buffers each |
| per-sender-client ordered queue (`audio`, `pong`, stream) | 48 MiB checked *before* adding | ≤48 MiB + one message per client |
| per-sender-client video deque | 3 frames | 3 × frame, Arc-shared between clients (so ~3 frames total, not per client) |
| sender socket buffers | 4 MiB send + 4 MiB recv per client | 8 MiB kernel per client |
| sender per-message read | `MAX_MESSAGE` = 64 MiB | A connected receiver can make the sender allocate 64 MiB per message, though only AUTH/PING is legitimate → should be `MAX_HANDSHAKE` (64 KiB) |
| handshake messages | `MAX_HANDSHAKE` = 64 KiB, ≤8 at once | 512 KiB |
| JPEG encoders | `software_worker_count(16)` | background-CPU count capped at 16, minus 2, at least 2; each worker owns a `JpegEncoder` |
| receiver timeline | 32 frames | 1080p BGRA 253 MiB; 1080p NV12 95 MiB; 4K BGRA 1.0 GiB |
| receiver decoded-frame channel (`done`) | **unbounded** | Bounded in practice by the presenter; a stuck presenter grows it without limit |
| receiver JPEG job channel | `workers*2` ≤16 | — |
| receiver native decoder queue | 256 chunks, blocking | ~16 MiB at 64 KiB chunks; blocks the socket thread when full |
| receiver FFmpeg pipe | OS pipe, blocking | — |
| per-decoder allocation | `MAX_FRAME_BYTES` = 256 MiB from the **frame header** | A peer can claim 8000×8000 in a 64 KiB message; `LosslessDecoder`/`JpegDecoder` allocate 256 MiB before checking the payload, ×8 workers = ~2 GiB. Memory-amplification from a paired/open peer |
| receiver `bgra` cache | 1 frame | — |
| GPU-resident link frames | 4 BGRA textures per receiver on the compositor's adapter | 1080p ≈ 32 MiB VRAM, 4K ≈ 127 MiB VRAM, **per receiver**, when "Keep Link pictures on the GPU" is on (default off) |
| discovery `seen` map | **unbounded between `discovered()` calls** | `last_known` is capped at 64, `seen` is only pruned when someone reads it |
| `released()` port list | pruned on every sender drop | small |

**Worst case per client:** at 4K lossless a stalled client can hold 48 MiB of ordered queue plus
three 33 MiB frames ≈ **~150 MiB** and 2 threads. At 1080p JPEG it is ~8 MiB + 3 shared frames.
Because video frames are `Arc`-shared, the marginal cost of the *N*th client is mostly the 8 MiB
socket buffers and 48 MiB queue if it stalls.

---

# 7. Failure UX: what the user actually sees

## 7.1 The three states

| State | Engine/`ReceiverStats` | egui shell | Qt shell |
| --- | --- | --- | --- |
| Not paired (wrong PIN) | `connected=false`, `error="pairing confirmation failed: …"` | Amber text in the source's properties | **Nothing.** `error` is not in the FFI; the receiver keeps its old quality row |
| No listener (refused) | `connected=false`, `error="<addr> refused the connection: no Ferrous Link output is listening there. …"` | Amber text | **Nothing** (row not refreshed, still shows old health) |
| Dropped mid-stream | `connected=false`, `error=<raw io text>`, e.g. "An existing connection was forcibly closed by the remote host. (os error 10054)" | Amber text, but only if the user opens that source's properties | **Nothing**; the dock keeps showing the last window (green) |
| Sender failed to start (port in use, no FFmpeg…) | not in `link_stats` at all | Transient toast/event; the settings still say Enabled | Transient `lastEvent` toast; the dock lists only running senders, so the link simply is not there |
| Sender running, no receivers | `clients=0` | Stats dock shows 0 receivers | Sender card shows 0 clients |

So the *shipping* egui shell can distinguish the three (by reading `connected` + the `error` string,
which differs in wording) but only in a properties panel, not in the stats dock and not as a
structured state. The Qt shell **cannot distinguish them at all**: it has no `connected`/`error`
field to read, and `LinkPanel.qml` presents a receiver as a health card whose numbers are the last
measured window. A link that died ten minutes ago still reads "ok".

Two text-level defects:

* `"wrong PIN for …"` (`receiver.rs:1087`) is unreachable, so a PIN typo never says "PIN"; it says
  `pairing confirmation failed: …`.
* `explain()` maps `ConnectionRefused`/`TimedOut`/`HostUnreachable`/`NetworkUnreachable`; anything
  else (reset, aborted, pipe closed, "failed to fill whole buffer") is shown raw. A mid-stream drop
  is therefore an OS error string, and a 9th simultaneous receiver (dropped by the handshake cap)
  shows "failed to fill whole buffer".

## 7.2 There is no "stale" concept anywhere

Nothing in `ReceiverStats`, the engine's `LinkReceiverQuality`, or either shell records *when* the
last frame arrived. `fps/kbps/latency` keep their last values after a drop; the quality window keeps
its last 300 frames. Whether the link is live is only knowable from `connected`, which Qt does not
receive.

---

# 8. Untested failure modes, ranked by likelihood for someone who uses Link often

1. **The receiver freezes on the last picture and the link still looks healthy.** Any interrupted
   stream (sender app restart, gaming PC shut down, WiFi/USB-NIC blip, sleep) leaves `Timeline.current`
   in place. The engine composes that stale frame, the stream/recording keeps sending it, and the Qt
   dock still shows the last quality window. Very likely over a few months of use, and the failure is
   silent to the audience. (Today's tests would pass: `connected` does go false, and nothing asserts
   what `latest_frame` returns.)
   **Fixed (2026-12-08):** `Timeline::clear` drops `current` as well as the queue, so
   `latest_frame()` returns `None` after the session ends; `stale_frame_polls` (which the soak gates on)
   counts any picture handed over while `connected` is false, and the dock's state chip shows
   `stalled`/`reconnecting` instead of a green "connected".
2. **A receiver that stops reading is never dropped on a JPEG link.** `broadcast_video` has no byte
   budget and there is no write timeout or keepalive. `queued` only grows from audio/pongs/stream, so
   with audio off a stalled client is invisible; with audio on the 48 MiB budget takes minutes at
   192 KiB/s. A *hung process on a live kernel* keeps the TCP connection alive indefinitely (window
   probes are answered with window 0), so this is permanent; only a host that disappears entirely is
   reaped by TCP's retransmission timeout. Meanwhile `has_clients()` stays true, so the sender keeps
   encoding and the engine keeps compositing — an idle-regression in the sense of
   `STARTUP-UI-BUDGET`/`GPU-BUDGET`. Likely whenever a link source's decoder stalls (e.g. a 4K
   hardware link on a machine that cannot keep up) or the receiving process hangs.
3. **Address-only receivers break when the port shifts.** Any second link output, a stale process, or
   the other shell holding 47778 makes `port = 0` silently move to 47779+, while `resolve("192.168.1.20")`
   always dials `:47778`. Discovery also dies in whichever process did not get UDP 47777, so a
   name-based target can fail on one of two running instances. Likely for anyone testing the Qt shell
   next to the egui build. The error blames the sender's output being disabled.
4. **A slow/blocked decoder parks the receiver's session thread** (`write_at`/`write_all`), taking the
   stall watchdog and `stop` with it, and a later source drop joins that thread forever. Plausible on
   a machine that cannot decode the link in real time, or after a GPU driver reset.
5. **PIN/version errors are invisible in the Qt shell**, and a PIN typo's message is SPAKE2 jargon.
   Plausible (people mistype 4 digits), low impact, very cheap to fix.
6. **Handshake-cap exhaustion** (≥9 simultaneous connects) drops the extra socket with no log and
   gives the receiver "failed to fill whole buffer". Rare on a LAN.
7. **Lossless delta desync.** If a delta is ever lost or fails to decode, the decoder XORs the next
   delta onto the wrong base and returns it as a valid frame (`frames_decoded` counts it), so the
   receiver shows garbage until the encoder's next keyframe (≤120 frames ≈ 2 s). Today no test proves
   the decoder refuses a delta whose predecessor is missing. Rare over TCP, but it is one line of
   payload to detect.
8. **8K lossless cannot be relied on.** `frame_bytes` accepts 7680×4320 (126.6 MiB), `MAX_FRAME_BYTES`
   is 256 MiB, but `MAX_MESSAGE` is 64 MiB. An 8K lossless keyframe is up to 127 MiB raw, so on
   anything but easily compressible content it exceeds the message limit, the receiver kills the
   session on that keyframe, and the two reconnect every keyframe interval (≤120 frames). The UI
   offers 8K as a valid link size. Rare (8K), but a hard break when hit.
9. **Memory amplification from the frame header.** A peer can claim a big `w×h` in a small message and
   make the receiver allocate 256 MiB per decode worker. Only matters for an untrusted/hostile peer
   on an open link.
10. **Sender `MAX_MESSAGE` on the reader path** lets any connected peer make the sender allocate 64 MiB
    per message although only 9-byte PINGs are legitimate. Hardening, not a user-facing failure.

---

# 9. Minimal tests to add first

Ordered by (chance it catches something real) ÷ (effort). Each says whether it **fails today**;
those are the ones that prove a gap rather than guarding one.

### T1 — the last picture must not outlive the connection (fails today)

`tests/link_e2e.rs`, ~50 lines, patterned on `receiver_survives_a_hostile_sender`: a one-shot raw
sender writes the Hello, reads the AUTH, sends **one valid lossless keyframe**, waits 150 ms, drops
the socket and the listener.

```rust
// after the socket is closed, poll up to 2 s:
assert!(!r.stats.connected.load(Ordering::Relaxed),
        "connected stayed true after the sender hung up");
assert!(r.latest_frame().is_none(),
        "the receiver kept presenting the last picture as live after the sender was gone");
```

The second assertion **fails today** (`Timeline::current` survives `queue.clear()`). This is the
cheapest test that catches ranked failure #1, and it needs no fix to the codec, only the drop path.

Even cheaper (8 lines, no sockets) if the owner accepts an engine contract test: in
`receiver.rs::receive_timing_tests`, push one frame, take it, then call `timeline.queue.clear()` (what
`session` does on exit) and assert `timeline.take_due(false).is_none()`. **Fails today** for the same
reason.

### T2 — the UI can tell the three states apart (fails today)

`crates/ferrous-ffi/src/outputs.rs::tests`, ~15 lines, plus `LinkReceiverQuality` gaining
`connected: bool` and `error: Option<String>` (filled from `ReceiverStats`).

```rust
let value = receiver_link_json(&info);
assert_eq!(value["connected"], serde_json::json!(false));
assert!(value["error"].as_str().unwrap().contains("refused"));
```

Today both keys are `Null` (absent), which is why the Qt dock cannot show a dead link. Add the same
two fields to `LinkReceiverModel::Row` and one `stateText` (`live` / `reconnecting` / `error`) so a
`--verify` case can assert the card's text.

### T3 — a client that stops reading is disconnected (fails today)

`tests/link_e2e.rs`: start a JPEG sender with audio off; connect a raw client, complete the open-link
handshake, set a small `SO_RCVBUF`, then never read. Push 1080p60 frames for 10 s.

```rust
assert_eq!(s.stats.clients.load(Ordering::Relaxed), 0,
           "a receiver that stopped reading was never disconnected");
```

**Fails today** (nothing ever drops it). To keep the test fast, add a stall seam rather than waiting
for 48 MiB: e.g. `SenderConfig { stall_timeout: Some(Duration::from_secs(2)), .. }` (default
`None`/unchanged) or a `#[cfg(test)]` override of `QUEUE_BUDGET`, and have the writer record
"no byte written in N s" for *both* the ordered queue and the video deque. Assert also that
`s.stats.clients` is back to 1 after a fresh receiver connects, so the fix cannot wedge the port.

### T4 — a lossless delta without its predecessor is refused (fails today)

`codec.rs::tests`, ~15 lines:

```rust
let mut e = LosslessEncoder::default();
let mut d = LosslessDecoder::default();
let (a, _) = e.encode(&pattern(64, 64, 0), 1, true);
let (b, _) = e.encode(&pattern(64, 64, 1), 2, false);
let (c, _) = e.encode(&pattern(64, 64, 2), 3, false);
assert!(d.decode(&a[16..], 64, 64).is_some());
// b is dropped by the network/queue
assert!(d.decode(&c[16..], 64, 64).is_none(),
        "a delta whose predecessor was lost must be refused, not XORed onto the wrong base");
```

**Fails today** (returns `Some(garbage)`). The fix is a frame sequence number in the lossless header
(or a `prev` generation check), which also lets the receiver request/await a keyframe explicitly
instead of waiting up to 120 frames.

### T5 — a bind failure names the port, and duplicate ports are refused at save time (fails today)

Two assertions, two places:

```rust
// tests/link_e2e.rs — bind a listener on 47_996 first
let e = LinkSender::start(cfg_with_port(47_996)).unwrap_err();
assert!(e.to_string().contains("47996"),
        "the error must name the port the user chose: {e}");

// config-ffi validate tests
let r = validate(&json!({"links": [{"name":"a","port":48000},
                                   {"name":"b","port":48000}]}));
assert_eq!(r.errors[0].code, "duplicate_port");
```

Today the first is an OS string with no port, and duplicate ports pass validation. This is the
cheapest guard for ranked failure #3 (it cannot stop the auto-port shift, but it stops the two
ordinary causes and makes the rest explainable).

### T6 — also add, as guards (pass today)

* In the hostile-sender e2e loop, add `REPEAT` with 3 bytes, `STREAM` with exactly 8, `AUDIO` with 0,
  and a `VIDEO` header claiming 8000×8000 with 64 bytes of payload; keep asserting `sessions == 2`
  and add `assert!(r.stats.decode_errors > 0)`.
* In `receiver_survives_a_hostile_sender`, after the second session assert
  `!r.stats.connected.load(Relaxed)` and that a second hostile round still reconnects.
* A `wrong PIN` test that asserts the *message* (`assert!(e.to_lowercase().contains("pin"))`), which
  today fails because the user sees `pairing confirmation failed`.

---

# 10. The single most likely real-world failure, and the cheapest test

**Most likely:** a mid-stream interruption leaves the receiving PC showing — and streaming — the
last frame it received, with no visible "disconnected" state. The sender going away is routine (the
gaming PC is shut down, the app restarts with a settings change, a NIC/WiFi drop, sleep); the
receiver's `Timeline.current` is not cleared when the session ends, so `LinkSource::latest_frame`
keeps returning the stale picture, the engine keeps compositing it into the program, and the Qt Link
dock keeps showing the last quality window as healthy. The audience gets a frozen picture and the
owner has nothing on screen that says so.

**Fixed 2026-12-08 (C10 + L16):** the session's teardown calls `Timeline::clear`, which drops `current`
as well as the queue — `take_due(false)` is `None` after the connection ends, so the stale picture
cannot be composed. The receiver publishes `stalled` at 1.5 s of silence (before the 3 s session
deadline) and `reconnecting` with a countdown, so the shell has something to show. The paragraph above
is the pre-fix state; the test below is the one that now pins it.

**Cheapest test that catches it:** T1's second assertion, or its 8-line `Timeline` unit-test form:

```rust
// after the session is gone (what session() does: queue.clear()):
assert!(timeline.take_due(false).is_none(),
        "the last picture must not outlive the connection");
```

It fails today, it needs no network, no FFmpeg and no new seam, and it pins the exact contract that
makes the frozen-stream failure impossible. Pair it with T2's `connected`/`error` fields if the owner
wants the dock to say *why* the picture went away rather than just blanking.

---

# 11. Notes and non-findings

* The parts that are genuinely strong: the measurement layer (`timing`/`quality`, 15 tests), the
  codec's hostile-input handling and byte-for-byte wire-compatibility tests, the PAKE tests, and the
  handshake's pre-allocation bounds. Reconnect-after-sender-restart and idle-when-no-client are both
  implemented and tested at the engine level.
* `externally_fed_hevc_stream_decodes` reads `/tmp/tsx/out.ts`, so on Windows it is a permanent no-op.
  `hardware_codec_stream_decodes` and `receiver_follows_encoder_switches` silently skip when `ffmpeg`
  is not on PATH (they look for `ffmpeg`, not the configured path), so on a machine without it 3 of
  13 e2e tests prove nothing.
* No test starts two senders or two receivers on the same process with the same port, which is the
  configuration the auto-port fallback and the discovery port are most likely to hit.
* `fuzz.rs` has entry points for framing/Hello/beacon/cipher/header/PAKE; it is a fuzz harness, not
  a test, and there is no target for the decoders, the demuxer or the session state machine.
