# Ferrous Link deep audit — behaviour and cost

Read-only audit of `crates/ferrous-link` (protocol v4, branch `ui/modern-shell`) and its engine,
FFI and Qt consumers. No `ferrous_qt.exe`, `cargo`, `cmake` or `git` was run; every number below is
either read from the code or an arithmetic estimate with its assumptions stated. Anything that needs
a measurement is marked *measure* and the command is given.

Files read in full: `crates/ferrous-link/src/{lib,protocol,sender,receiver,codec,pake,quality,timing,ts,tsdemux,native,mfdec,gpu_ring,discovery,fuzz}.rs`, `tests/link_e2e.rs`, `examples/link_bench.rs`, the Link
call sites in `crates/ferrous-engine/src/lib.rs`, `crates/ferrous-render/src/{lib,gpu}.rs` (Link
interaction only), `crates/ferrous-nvenc/src/encoder.rs` (`Idle`/`Repeat`), `crates/ferrous-core/src/{frame,settings,scene}.rs`,
`crates/ferrous-capture/src/lib.rs`, `crates/ferrous-audio/src/lib.rs` (channel buffer),
`crates/ferrous-ffi/src/outputs.rs`, `crates/ferrous-config-ffi/src/schema.rs`,
`ui-qt/{LinkPanel.qml,statsbridge.cpp}`, `docs/{LINK_PROTOCOL_V4,LINK_THREAT_MODEL,PERFORMANCE}.md`.

**Bottom line.** The most important correctness issue is **#1**: there is no liveness check, so a
connection that dies without a FIN/RST leaves the receiver frozen and never reconnecting. The most
important cost issue is **#2**: an FFmpeg-backed Hardware Link re-encodes a still picture at the full
frame rate, and the zero-copy encoder is skipped silently whenever the Link fps differs from the
canvas fps.

**Status (2026-12-08): historical.** This audit predates `AUDIT-LINK-FULL.md` (L1–L17) and the
Phase-1/2 fixes it records; every "Today" paragraph below describes the 2026-12-0x tree. Where a claim
is now false, a dated **Fixed** note follows it. The mapping: #1 liveness → C10/§14.9; #2 static
Hardware re-encode → the engine's held-picture path; §5's BGRA read-back for scaled/4:4:4 JPEG → L3
(§14.16); §8's client cap → `MAX_CLIENTS = 4` plus the handshake limiter; §14's dead-worker wedge →
L16 (§14.10); §15's process-wide GPU switch → L9 (§14.17); the record layer's copies/flush → C7/L2,
rewritten in `protocol.rs` on 2026-12-08 (one staging buffer, in-place seal, one write per batch —
`AUDIT-LINK-FULL` has not recorded that one yet); and `frames_skipped`'s single meaning → L13
(§14.17: `frames_skipped_in_flight` + `frames_encode_shed`, sum kept). Read the newer audit for
current behaviour.

---

## Ranked findings

Severity: **bug** = wrong behaviour; **waste** = correct but costs more than it should;
**risk** = can go wrong under conditions the owner will hit; **fine** = verified good, keep it.

### 1. bug / high — no liveness check: a silently dead link never reconnects and can stay frozen for hours
The receiver clears its read/write timeouts right after the handshake (`receiver.rs:916-917`) and then
blocks in `read_raw` (`receiver.rs:1076`, `protocol.rs:162-164` → `read_exact`) with no deadline. Its
1 Hz pinger (`receiver.rs:928-946`) `break`s on a write error but never signals the session, and the
session never checks for a missing PONG. The sender does the same (`sender.rs:910-911, 927-928`;
reader `sender.rs:994-1008`). A peer that disappears without a FIN/RST (Wi-Fi drop, VPN flap, PC
sleep, switch reboot) therefore leaves: the receiver showing the last picture with `connected=true`
and no error, never reconnecting (`receiver.rs:500-521` only loops after `session` *returns*); and the
sender holding the client until the OS's TCP retransmission gives up (minutes to hours), so
`has_clients()` stays true and the engine keeps composing and encoding for a ghost
(`engine/lib.rs:4352-4358`). A failed PING write does not end the receiver's session either, so its
blocked read can stay wedged indefinitely.
**Fix:** a read deadline (use the existing `read_raw_interruptible` + `Instant` deadline) plus "no
PONG for 3 s ⇒ session error", and the same heartbeat check on the sender's client reader; close the
socket so the existing reconnect loop runs, and log the disconnect.

### 2. bug + waste / high — the FFmpeg Hardware path re-encodes a still picture at the full frame rate, and the zero-copy path is silently skipped
The product rule ("Link must not re-encode a static picture") holds for JPEG and Lossless
(`sender.rs:512-517`, `540-555`), and for the in-process NVENC link: the engine forces one real draw
per second (`engine/lib.rs:4372-4391`) and the encoder turns every unchanged tick into `Job::Idle`,
which encodes nothing (`ferrous-nvenc/src/encoder.rs:386-400, 942-950`). It does **not** hold on the
FFmpeg Hardware path: that thread writes every frame it is given into FFmpeg's stdin and only skips
the BGRA→NV12 conversion when the Arc is unchanged (`sender.rs:713-734`). `push_frame` never filters
unchanged frames (`sender.rs:828-843`), so a static 1080p scene costs 60 encodes/s (or the whole
NVENC session at 60 fps) to send the same picture, plus an IDR every second
(`sender.rs:591 keyframe_interval_secs: 1`).
This path is not exotic: the in-process encoder is only used when
`target == Program && zero_copy_encoding && renderer != Cpu && (encoder == h264_nvenc|hevc_nvenc) &&
link_fps == canvas_fps` (`engine/lib.rs:5839-5847`). Picking a 30 fps Link on a 60 fps canvas, using
`av1_nvenc`, or turning zero-copy encoding off all fall back to FFmpeg **without the UI saying so**
(`sc.external_stream = false`, `engine/lib.rs:5935-5939`), and the user gets a permanently busy
encoder for a still image.
**Fix:** on the FFmpeg path, feed a frame only when the frame identity changes or 1 s has passed
(same test as `sender.rs:512`), and make the in-process encoder independent of "link fps == canvas
fps" (encode at the encoder's rate from the ring, or let the Link fps drive `Job::Idle`/`Repeat`); on
any fallback, surface it in the Link panel.

### 3. risk / high — a slow receiver on a Hardware link gets up to 48 MB / ~19 s of latency before it is cut
Video over JPEG/Lossless goes through the 3-frame slot that replaces the oldest unsent picture
(`sender.rs:77-80, 205-243`). The Hardware codec's MPEG-TS is an *ordered* message, so it uses the
unbounded channel (`sender.rs:940`) with only the pre-enqueue budget check
`sender.rs:156, 178` compared against `QUEUE_BUDGET = 48 MB` (`sender.rs:75`). At a 20 Mbps link that
is ≈19 s of backlog; at 50 Mbps ≈7.7 s. During that whole time the receiver shows pictures ~19 s
old, `frames_dropped` never increments on this path, and only then is the client disconnected. A
receiver that is merely slow (a busy streaming PC) is common.
**Fix:** replace the 48 MB byte budget for stream messages with a time budget (e.g. 500 ms of
encoded data): on overflow drop the queue, set `stream_wait = true` and let the next keyframe's
`join` path (`sender.rs:753-781`) resynchronise; keep `queued` for audio only.

### 4. bug / high — audio and video are not synchronised; video is 1–9 frames behind audio
The receiver deliberately delays pictures: `PlayOut` shows each one a frame period after decode
(`receiver.rs:605-657`) and `Pacer` adds `delay_us`, starting at one frame and growing by half a frame
per second up to **150 ms** under jitter (`receiver.rs:775-839`, `MAX_DELAY_US` at 787, grow at 825-827,
shrink 1 ms per clean second after a 5 s clean run at 830-832). Audio is pushed to the mixer the moment
it is read, and its sender timestamp is discarded (`receiver.rs:1240-1250`; `audio_pcm` keeps only the
PCM, `receiver.rs:593-595`). So audio is ahead of the picture by `delay_us` (+ one `PlayOut` period on
the Hardware codec): ~17 ms when healthy, 150 ms after ~16 s of persistent jitter at 60 fps. The
mixer's own `set_delay_ms` is per channel, capped at 5 s
(`ferrous-audio/src/lib.rs:241-244, 272`), and nothing ever sets it for a Link.
**Fix:** carry the 8-byte audio timestamp into a small per-link audio jitter buffer due at the same
`Pacer` base + delay as video (report the pacer's current delay from the session and schedule the
sink against it), or at minimum set the Link channel's mixer delay to the measured pacer delay.

### 5. waste / high — Lossless, full-chroma JPEG and *every* scaled or Scene/Source link force a full BGRA read-back even as the only consumer *(scaled and 4:4:4 Program: fixed 2026-12-08 — see the note at the end of this section)*
The engine picks the cheapest read-back per frame (`engine/lib.rs:4229-4340`): JPEG 4:2:0 at canvas
size gets the GPU's JFIF YCbCr (`set_nv12_jfif`, `engine/lib.rs:4318-4321`), Hardware at canvas gets
video NV12, Hardware in-process gets nothing (the encoder's own conversion ring). Anything else sets
`links_bgra` and the compositor reads back 8.29 MB at 1080p, 497 MB/s at 60 fps: Lossless
(`engine/lib.rs:4269-4277`; the sender then LZ4s BGRA, `sender.rs:530-572`), JPEG `full_chroma`, any
JPEG/scaled-Hardware Link whose size differs from the canvas (`jpeg_420` requires canvas size,
`engine/lib.rs:4255-4263`), and *all* Scene/Source targets, because the engine unconditionally sets
`compositor.set_bgra(true)` before composing them ("Everything composed after the program picture …
is read back as plain BGRA", `engine/lib.rs:4604-4608`). A scaled JPEG link additionally pays a
full-frame CPU bilinear `codec::scale` (`codec.rs:51-87`) and, if `full_chroma` is off but another
consumer wants NV12, turbojpeg's own BGRA colour conversion.
**Fix:** for a Scene link, compose it with the same NV12/JFIF flag as the program composition instead
of after `set_bgra(true)`; for a scaled JPEG link, ask the NV12/JFIF pass for the target size
(`set_nv12_size` already exists, `engine/lib.rs:4322-4328`); keep BGRA only for Lossless, where alpha
is the point.
**Fixed for the Program JPEG case (2026-12-08, L3/§14.16).** A Program JPEG link now takes the GPU's
YCbCr at its own size and chroma — 4:2:0 *or* full 4:4:4 — with no BGRA read-back and no CPU
`codec::scale` (`frames_from_gpu_yuv` 600/600, `frames_from_bgra` 0, sender ~36 → ~4.7 ms/frame at
1080p→720p q85). The read-back remains for: Lossless, a non-Program (Scene/Source) target, a frame
whose single NV12 pass a video consumer took, two JPEG links at different sizes, the 4:4:4 side of a
mixed 4:2:0/4:4:4 set, and `FERROUS_LINK_GPU_YUV=0`. The "Hardware whose size differs from the canvas"
line above is L3's other half and is unchanged (Hardware still reads back when it must scale).

### 6. risk / low-medium — no in-session size change: the picture is silently scaled, and the decoders are built for one size
`Hello` fixes `width/height/fps` at connect (`protocol.rs:43-52`; the sender's cfg is fixed for its
lifetime, `sender.rs:20-34`), so a resolution change is only ever handled by restarting the Link
(`sync_links` on a settings apply, `engine/lib.rs:2016-2018, 5745-5757`), which forces a 2 s receiver
reconnect. Until that happens the sender scales every frame to the configured size
(`codec::scale`, `sender.rs:460, 557`), so a Link with an explicit width/height whose canvas has
changed softens the picture with no indication in the UI. The decode side has no adaptation at all:
the native decoder builds Media Foundation with a fixed input type (`mfdec.rs:134-140`) and `read()`
refuses a texture smaller than the announced size (`mfdec.rs:214-221`); `MF_E_TRANSFORM_STREAM_CHANGE`
only re-picks the *output* type (`mfdec.rs:183-187`), and the FFmpeg fallback is spawned with
`-s w×h` (`receiver.rs:680-693`). Today the stream size cannot change under it, but any future
in-place encoder resolution change (or an SPS change) would show nothing until the 5 s/3 s watchdogs
force a reconnect (`receiver.rs:1195-1238`).
**Fix:** treat a size change as a new session (tear down and recreate the decoder at the new size,
and update `Hello`/the timeline size), and show the Link's actual size next to the canvas size.

### 7. bug / medium (security, doc mismatch) — the documented per-IP handshake rate limit does not exist
`docs/LINK_THREAT_MODEL.md:65` (L-6) and `docs/LINK_PROTOCOL_V4.md:93` claim "12 attempts per 10 s per
IP, on top of the 8 concurrent handshake cap". The code has only `MAX_PENDING_HANDSHAKES = 8`
(`sender.rs:335-338, 887`) and a map used to *dedupe log lines* (`sender.rs:324-325, 353-357`). Any
peer can retry a PIN handshake as fast as it can connect/disconnect; with 8 slots that is roughly
tens of SPAKE2 attempts per second, so a 4-digit PIN falls in minutes, not the "bounded" claim. (An
open link has no PIN at all and accepts anyone, `sender.rs:900-912`.)
**Fix:** implement the token bucket the docs describe (and a minimum PIN length in the schema), or
correct both documents and state the real bound.

### 8. risk / medium — no client cap, no per-client identity, and an open link is unauthenticated
`add_client` unconditionally appends a `Client` (`sender.rs:1009-1018`); the only limit is 8
*concurrent handshakes* (`sender.rs:887`). Each accepted client costs two threads
(`sender.rs:950-1008`), a 256 KB `BufWriter` (`protocol.rs:132`), 4 MB send/recv socket buffers
(`protocol.rs:114-119`) and up to the 48 MB ordered queue. With no PIN (the default is an empty
`pin`, `ferrous-core/src/settings.rs:920`) anyone on the LAN can attach; there is no UI to see or
kick a client beyond a count (`outputs.rs:824`), and the peer's address is logged only at connect
(`sender.rs:346`).
**Fix:** cap clients (e.g. 8) with a logged rejection, and show the peer address per client.
**Fixed in part (2026-12-08):** `MAX_CLIENTS = 4` (`sender.rs:2284`) with a logged rejection after the
handshake, and the per-client record cost is no longer a 256 KB `BufWriter` + fixed 4 MB kernel
buffers: one record writer stages a batch in a reused buffer and writes it once (L2), and the socket
buffers are left to autotuning with `FERROUS_LINK_SNDBUF`/`RCVBUF` as the opt-in pin (L1). The peer
address per client is still a count in the dock.

### 9. risk / medium — observability stops at a client count; the receiver's own numbers are dropped on the way to the UI
The receiver collects exactly what an operator needs — `kbps`, `fps`, `latency_ms`, `rtt_ms`,
`connected`, `error`, the per-stage p50/p95 and the 300-frame quality window
(`receiver.rs:58-108, 253-297`) — but the FFI's receiver entry exports only `receiver_quality`
(`ferrous-ffi/src/outputs.rs:839-847`), and `statsbridge.cpp:1747-1806` / `LinkPanel.qml:360-460`
render only jitter/loss/late/decode/window. There is no `error` row, no `kbps`, no `fps`, no
`latency_ms`, no `rtt_ms`, and no frame-age. On the sender there is only a client *count*: no
per-client queue depth, drops, RTT or address, and **no disconnect log at all** (the only warnings are
the budget cut, `sender.rs:157, 179`; connect is logged at 346). `frames_displayed` also counts
REPEATs (each repeat gets a new `seq`, `receiver.rs:1129-1146, 405-410`), so a static link reports
60 fps displayed and looks healthy forever even if the sender froze.
**Fix:** add `fps`, `kbps`, `latency_ms`, `rtt_ms`, `connected`, `error` and `last_frame_age_ms` to
the receiver JSON, per-client stats + a disconnect log to the sender, and a "no frames for N s"
health state in the panel.

### 10. risk / low-medium — one large message blocks audio and pings behind it (head-of-line)
`MessageWriter.send` writes a whole message and flushes (`protocol.rs:136-146`); the writer thread
sends one message at a time (`sender.rs:956-988`). A lossless keyframe is one message: a 4K frame is
33 MB raw and its LZ4 payload can approach that (the 64 MB cap exists for it, `protocol.rs:18-19`).
At 1 Gbps that is 264 ms in which no audio (queued *after* it) and no PONG can be written; at
100 Mbps, 2.6 s. Audio chunks are ordered messages, so they wait too.
**Fix:** chunk messages above e.g. 1 MB at the framing layer and interleave pending audio between
chunks, or cap the lossless keyframe size by sending it as several independent deltas.

### 11. bug / low-medium (measurement) — `latency_ms` is stamped at dispatch, not capture
The JPEG dispatcher takes `now_us()` when it dequeues a frame from the 1-slot channel
(`sender.rs:501`), not in `push_frame` (`sender.rs:828-843`), and the Lossless path takes it at encode
time (`sender.rs:559`); the Hardware path stamps each TS chunk at socket time (`sender.rs:772, 777`).
The receiver documents `latency_ms` as "sender capture timestamp to decoded/displayed"
(`receiver.rs:64-67`), so the number silently omits any sender-side queue/encode wait — exactly the
part that grows when the encoder is overloaded (`frames_skipped`).
**Fix:** stamp once in `push_frame` (or carry the engine's frame stamp) and document that the number
is dispatch→display.

### 12. risk / low — wall-clock steps upset pacing; `quality` counts them as reorders
Pacing is `due = sender_wall_ts + min_transit + delay` (`receiver.rs:807-817`), where
`min_transit = min(monotonic_arrival − wall_ts)` over a 2–4 s window. An NTP/manual step on either PC
changes the transit; a forward step makes the next frames already late (pause/skip), a backward step
is counted as `reordered` by `quality.rs:225-245` and produces a jitter spike until the window rolls.
**Fix:** treat |Δtransit| > 1 frame as a discontinuity and re-anchor `min_now`/`min_prev` (the 1 s
`DISCONTINUITY_US` rule already exists for loss, `quality.rs:62`).

### 13. waste / low — uncompressed PCM audio dominates a static link's bandwidth
`push_audio` converts to 16-bit PCM and sends every chunk (`sender.rs:846-860`), 48 kHz stereo =
192,000 B/s = **1.54 Mbps** continuously, whether or not the track is silent. On a static 1080p JPEG
link that is more than the video (one JPEG/s, ~1 Mbps at 150 KB) and about half the total the Link
panel reports. It is also the largest single message stream for AEAD (`to_vec` per client,
`protocol.rs:137-139`).
**Fix:** (post-beta) Opus at 96–128 kbps; until then, skip silent chunks (the mixer knows whether the
track produced samples) and coalesce to 20 ms frames.

### 14. risk / low — a JPEG worker that dies after taking a job wedges all video sends
If a worker thread panics (or otherwise exits) after taking a job, the sequence it took is never
completed. The orderer waits for `next` forever and holds every later frame in `pending`
(`sender.rs:477-492`); the Link stays "connected" and silent with no error. (`with_chroma` failing
before the loop only removes a worker; the remaining ones drain the shared queue —
`sender.rs:443-448`.)
**Fix:** have the worker send an empty result for every job it took before exiting (or send a
sentinel on unwind), and let the orderer skip the gap.
**Fixed (2026-12-08, L16/§14.10):** both orderers are `Orderer`/`SenderOrderer` with a 1 s stall bound,
a counted `skip_ahead`, `orderer_stalls`/`orderer_stall_ms` on both stats types, and a JPEG presenter
that clears the frozen picture and delivers what waited (a lossless link reconnects for a keyframe
instead).

### 15. risk / low — asking one Link source for pixels silently turns GPU Link pictures off for the whole process
`LinkReceiver::latest_frame` finds a GPU-resident picture, logs a warning and calls
`ferrous_link::set_gpu_frames(None)` (`receiver.rs:539-550`). That static is process-global
(`ferrous-link/src/lib.rs:56-67`), and the engine only restores it in `probe_compositor` (start /
device rebuild, `engine/lib.rs:5420-5426`). A Link source inside a nested scene or with a CPU-only
filter calls `latest_frame` (the engine only takes GPU frames at depth 0 with
`gpu_resident_ok`, `engine/lib.rs:6177-6186`) and permanently disables the setting for every Link,
with one log line and no UI state change.
**Fix:** make the decision per receiver (or convert that one picture through a one-off copy) instead
of flipping a global.
**Fixed (2026-12-08, L9/§14.17):** the decision is per picture in `gpu_path::GpuPath`, the adapter
follows the compositor's LUID, a failed publication reads that picture back and retries on a stated
schedule, and `latest_nv12_frame()` is the GPU consumer's poll (a `latest_frame()` call is a request
the engine re-asserts per receiver, not a process-wide switch). The two other halves of the old
finding — "a single failure disables it for the session" and "the 4-picture ring vs a 32-picture
timeline" — are C8 and L10, also logged in the newer audit.

### 16. fine — things that are right and should not be "optimised" away
- **Encode once, fan out**: one JPEG/Lossless encode per frame for all clients, `Arc`-shared payloads
  (`sender.rs:151-243`); no per-client encode.
- **Video latency is bounded per client**: 3-frame slot, newest picture wins, `frames_dropped`
  (`sender.rs:77-80, 215-234`).
- **Static repeat path**: JPEG/Lossless REPEAT is 9 bytes + 4 length (`protocol.rs:28-29`,
  `sender.rs:513-517, 544-552`), and the zero-copy encoder truly does no work (`encoder.rs:386-400,
  942-950`).
- **Transport safety**: length-capped reads (handshake 64 KB, `protocol.rs:155-160, 214-224`), bounded
  `Hello`/codec/lossless parsing (`codec.rs:33-48, 360-427`), bounded discovery maps
  (`discovery.rs:167-199, 278-284`), `MAX_PENDING_HANDSHAKES` and 5 s handshake timeouts
  (`sender.rs:887, 896-897`).
- **Crypto**: SPAKE2 with fresh ephemeral secrets per connection and `Hello` as associated data
  (`pake.rs:1-34`, `sender.rs:915-929`), per-direction ChaCha20-Poly1305 counters
  (`protocol.rs:55-109`), failed RNG fails closed (`protocol.rs:241-248`).
- **Receiver memory is bounded**: timeline 32 pictures (`receiver.rs:331-335`), audio channel 1 s
  (`ferrous-audio/src/lib.rs:302-311`), native decode 256 chunks (`native.rs:67`), JPEG workers
  `workers*2` (`receiver.rs:952-958`).
- **Idle really idles**: no clients ⇒ no composition, no encode (`engine/lib.rs:4349-4358`,
  `sender.rs:837`).
- **Keep-on-GPU is opt-in and falls back** to memory on any failure (`mfdec.rs:224-233`).

---

## 1. Static frames — what happens on an unchanged picture

**Sender side.** The engine only feeds a Link while a receiver is connected
(`engine/lib.rs:4945-4961`; `push_frame` also drops everything with 0 clients, `sender.rs:837`). For
a Program target it keeps composing while the canvas is static: an unchanged composition is a memo
hit (`ferrous-render/src/lib.rs:574-616`) that returns the *same* `Arc<Vec<u8>>` (`frame.rs:5-29`), and
once a second (and on the first client) the engine forces one real draw and a keyframe
(`engine/lib.rs:4372-4391`):

```
if links_on && !in_transition
   && (!link_clients_last || (program_static_last && last_link_refresh.elapsed() >= 1s)) {
    compositor.force_next_draw();
    compositor.force_link_keyframes();
}
```

`program_static_last` is exactly "the last program composition was a memo hit"
(`engine/lib.rs:4614-4615`), and `force_link_keyframes` only makes the *held* GPU sessions emit an IDR
(`ferrous-render/src/gpu.rs:1548-1559`).

- **JPEG**: the dispatcher compares the new frame's pixel Arc with the last one it sent; unchanged ⇒
  `REPEAT` with the send timestamp (`sender.rs:505-524`). No encode, no background buffer, no BGRA.
- **Lossless**: same test on `f.data` (`sender.rs:540-555`); a repeat never displaces a pending
  delta. The 1 s forced redraw encodes a *delta* against the previous real frame, which is all zeroes
  ⇒ a few hundred bytes, not a keyframe (keyframes are forced on join, on a missed delta, on a size
  change, or every 120 *encoded* frames — `codec.rs:289-296`).
- **Hardware, in-process (zero-copy)**: `push_frame` is bypassed entirely (`sender.rs:831-833`); the
  MPEG-TS comes from the GPU encoder. Unchanged ticks become `Job::Idle` and encode nothing
  (`ferrous-nvenc/src/encoder.rs:386-400, 942-950`). The engine's 1 s forced draw produces one real
  frame, which is an IDR because of `force_link_keyframes` (`gpu.rs:1550-1558`); the encoder also has
  its own 2 s GOP (`engine/lib.rs:5867`).
- **Hardware, FFmpeg**: **no static handling at all** — see finding 2. Every tick is written to
  stdin (`sender.rs:713-734`), the encoder runs at `fps`, and the GOP is 1 s (`sender.rs:591`).

**Receiver side.** A REPEAT is turned into a timeline entry with `frame: None` and its own sequence
number (`receiver.rs:1129-1146`); the presenter pushes it (`receiver.rs:1021-1047`), and
`Timeline::take_due` keeps returning `current`, so the picture stays on screen and each repeat is
counted as a display (`receiver.rs:387-415`). On a Hardware stream a static scene simply produces no
new TS chunk, so the decoder is idle and the last picture is held.

**Cost of a static 1080p scene** (one receiver, Program target, canvas 1920×1080@60):

| Codec | Wire per second | Encode per second | GPU per second |
|---|---|---|---|
| JPEG q92 4:2:0, audio off | 60 × 13 B repeats (780 B) + 1 JPEG (≈80–300 KB, assume 150 KB) ≈ **0.6–2.4 Mbps** | 1 JPEG | 1 compose + 1 JFIF conversion + 1 read-back (3.11 MB in that one tick) |
| JPEG + audio on (default) | + 192,000 B/s PCM = **+1.54 Mbps** ⇒ ≈ 2.7 Mbps total | same | same |
| Lossless | 60 repeats + 1 zero-delta/s (hundreds of B); 1 BGRA read-back/s (8.29 MB) | 1 LZ4 delta | 1 compose + 1 BGRA read-back |
| Hardware zero-copy | 1 IDR/s (≈100–300 KB) + PCM = ≈ 2.3–3.9 Mbps | 1 encode/s | 1 compose + 1 slot copy + 1 VP blit + 1 NVENC submit |
| Hardware FFmpeg | 60 encodes/s + PCM | **60 encodes/s** | 60 NVENC (or CPU) encodes/s, 1 IDR/s |

So: a still image costs **one** encode per second on JPEG, Lossless and the in-process Hardware path
(~1/60 of the moving cost, plus one read-back), and **one encode per frame** on the FFmpeg Hardware
path. The 1 s refresh is the only reason the JPEG/Lossless path encodes at all. Note that audio is
1.5 Mbps of the ~2.7 Mbps a static JPEG link shows in the panel; the "1 s refresh" itself is only
~1.2 Mbps at 150 KB.

*Measure:* `cargo run --release -p ferrous-link --example link_bench -- jpeg92 10 1920x1080 60` with
`FERROUS_BENCH_STATIC=1` (the example supports it, `examples/link_bench.rs:82-91`) prints received fps,
Mbps and the sender's drops; run it once with and once without `FERROUS_LINK_FFMPEG=1` for the
hardware comparison, and `tools/gpu-probe.ps1 -Launch` for the GPU split.

---

## 2. Transport

- **Protocol**: `PROTO_VERSION = 4` (`protocol.rs:17`). First message is a plaintext JSON `Hello`
  (proto, name, size, fps, codec, audio, encrypted, `protocol.rs:40-52`); the whole serialized Hello is
  the PAKE associated data. Payload types: AUTH, VIDEO, STREAM, AUDIO, PING, PONG, REPEAT
  (`protocol.rs:21-30`).
- **Framing**: `[u32 big-endian length][u8 type][payload]`, one `write_all` for the length and body so
  Nagle-off does not split a header into its own packet (`protocol.rs:1-2, 121-160`). Since L2
  (2026-12-08) the writer stages a whole batch in a reused buffer and writes it once, so a frame's
  audio + picture records leave in one `write_all` and the 4-byte length is never its own segment.
  `MAX_MESSAGE` 64 MB (`protocol.rs:19`); handshake messages capped at 64 KB *before allocating*
  (`protocol.rs:155, 212-224`).
- **Encryption/auth**: PIN set ⇒ SPAKE2 (ristretto255, fresh ephemeral secrets per connection, both
  confirmation MACs verified) and per-direction ChaCha20-Poly1305 with a 12-byte nonce
  (direction byte + 64-bit counter) (`pake.rs`, `protocol.rs:55-109`, `sender.rs:915-929`). No PIN ⇒
  plaintext and no authentication (`sender.rs:900-912`, `receiver.rs:894-900`). Keys are re-derived per
  connection; there is no rekey (not needed at LAN sizes). `record_keys` uses SHA-256 with fixed labels
  (`protocol.rs:55-65`).
- **TCP vs UDP**: the stream is TCP (`TcpListener`/`TcpStream`); discovery is UDP multicast + subnet
  broadcast + localhost, every second (`discovery.rs:124-163`). So there is no packet loss or
  reordering at the application level: loss becomes TCP retransmission (visible as arrival jitter, not
  missing frames — `quality.rs:19-26`), so `loss_permille` in practice counts frames the sender never
  sent (encoder skips). A receiver whose decode backlog is full still *received* the message, so its
  drop lands in `frames_dropped`/`decode_errors`, not in `loss_permille` (the comment at
  `quality.rs:19-22` says otherwise).
- **MTU/fragmentation**: none at the application level (TCP); socket buffers are raised to 4 MB and
  `TCP_NODELAY` is set (`protocol.rs:112-119`), which is what keeps a multi-hundred-KB frame from
  stalling mid-write. The consequence is head-of-line blocking inside a single message — see finding 10.
- **Reconnect path**: receiver only, in a loop: 2 s pause, `resolve` (discovered name → last-known
  address → `host:port` → name:default), 3 s connect timeout, handshake, then a new session
  (`receiver.rs:431-451, 496-523, 863-917`). A new sender/encoder (settings change) drops the socket,
  the receiver reconnects on the same port because `LinkSender::start` waits up to 3 s for a port it
  just released (`sender.rs:251-291`, `engine/lib.rs:5662-5672`). The sender notices a dead client
  only when a `tx.send` or a socket write fails (`sender.rs:155-167, 984-988`).
- **Unbounded per-client buffering**: no channel is unbounded in the video path (3-frame slot,
  `sender.rs:80`). The *ordered* channel is unbounded (`sender.rs:940`) and only checked against the
  48 MB budget on the next enqueue (`sender.rs:156`), so it can exceed 48 MB by one message; it carries
  audio, PONGs and the whole Hardware stream (finding 3). The receiver's `done` channel and presenter
  map are unbounded in type but bounded in practice by `workers*2` jobs (`receiver.rs:958-959`).

---

## 3. Latency

Capture→display is:

1. **Sender compose**: the canvas tick (≤16.7 ms at 60 fps) plus the Link fps divider
   (`engine/lib.rs:4952-4958`; a Link fps below the canvas drops whole tick slots rather than
   wall-clock gating).
2. **Sender queue**: the frame channel holds one frame (`sender.rs:416`), so at most one frame waits
   while the dispatcher is busy; JPEG then queues into `workers*2` job slots and encodes in parallel
   (`sender.rs:436-438`), Lossless encodes inline, Hardware writes to FFmpeg's pipe (which can block).
   If the encoder cannot keep up, `push_frame` skips and counts `frames_skipped` (`sender.rs:840-842`).
   *(2026-12-08, L13: that total is now the sum of `frames_skipped_in_flight` — the one-frame hand-over
   slot — and `frames_encode_shed` — a queued picture displaced at the 2-picture cap. The old total is
   kept, so a reader of `frames_skipped` alone cannot tell which one moved.)*
3. **Per-client video slot**: 3 frames (`sender.rs:80`), plus TCP.
4. **Receiver socket → decode**: `workers*2` (JPEG: `available_parallelism/2` clamped 2–8;
   Lossless: 1) (`receiver.rs:952-958`); a full job queue drops the frame and counts a decode error
   (`receiver.rs:1117-1126`) rather than queueing.
5. **Presenter → timeline**: a BTreeMap reorders by sequence; timeline holds up to 32 pictures
   (`receiver.rs:1019-1047, 331-335`).
6. **Pacer + PlayOut**: the deliberate delay. `PlayOut` = one frame period (`receiver.rs:630-636`);
   `Pacer.delay_us` starts at one frame, grows by half a frame per second while >1 % late or ≥3 late
   frames/s, and shrinks 1 ms per clean second once a clean run has lasted 5 s (floor half a frame,
   ceiling **150 ms**) (`receiver.rs:787, 807-838`).
7. **Consumer tick**: up to the engine/render period (16.7 ms at 60 fps).

Typical healthy LAN p50 is therefore ~2–3 frame periods (one encode, one decode, one pacer frame, one
render tick) ≈ 35–50 ms at 60 fps, with `latency_ms` reporting what the pacer actually did
(`receiver.rs:1050-1055`). p95 grows with the pacer delay up to 150 ms + one frame; a bad link is
mostly *this* delay adapting, not the network. Knobs: codec (JPEG q vs Hardware), Link fps (lower fps
is cheaper but the receiver's cadence follows the advertised fps), worker count (automatic), the pacer
(automatic, no user setting), and the encode queue (1 frame).

`latency_ms` itself is measured from the sender's *dispatch* stamp, not capture (finding 11), so any
sender-side encode backlog is invisible to it. The honest receive-side numbers are
`recv_to_decode_percentiles` and `recv_to_display_percentiles` (`receiver.rs:253-266`), and the UI does
not show either (finding 9).

**Queues that can grow under a slow client**: the per-client ordered channel (48 MB, ~19 s at
20 Mbps; finding 3); the native decoder's 256-chunk channel, which blocks the socket thread
(`native.rs:67, 92-96`) and pushes back through TCP; the audio mixer's 1 s cap
(`ferrous-audio/src/lib.rs:302-311`), which drops the *oldest* audio (audio races ahead of a stalled
video). The 3-frame video slot and 32-picture timeline are hard bounds; nothing is truly unbounded,
but 48 MB and 1 s are the bounds an operator will feel.

---

## 4. GPU / CPU cost

**Encode once, fan out.** One encode per frame for all clients (`sender.rs:151-243`); the payload is
an `Arc<Vec<u8>>` per message, so extra clients cost no pixel copies. With a PIN each client stages the
body once into its own reused record buffer and seals it in place — one copy + one ChaCha20 pass per
client per message, and no per-message allocation since L2 (2026-12-08, `protocol.rs::MessageWriter`);
without a PIN the same staging buffer is written unsealed.

**Does Link force a BGRA read-back or extra copy when it is the only consumer?** Depends on the codec
and size, and the engine's plan is explicit (`engine/lib.rs:4229-4340`):

| Link | Compositor output | Read-back per 1080p frame | Extra copy |
|---|---|---|---|
| JPEG 4:2:0, canvas size, Program | GPU JFIF YCbCr (`set_nv12_jfif`) | 3.11 MB, JPEG encoded straight from it (`sender.rs:452-461`) | none |
| JPEG 4:2:0, scaled or Scene/Source target | BGRA for Scene/Source; a **scaled Program** link now takes GPU JFIF YCbCr at its own size (L3, 2026-12-08) | 8.29 MB for Scene/Source; none for scaled Program | CPU `codec::scale` only on the BGRA path |
| JPEG 4:4:4 (`full_chroma`) | GPU JFIF YCbCr, full-resolution chroma (L3, 2026-12-08) | none (3 bytes/pixel written by the NV12 pass) | none |
| Lossless | BGRA (alpha) | 8.29 MB | XOR/LZ4 over it |
| Hardware, in-process NVENC, Program, fps == canvas | none (the encoder's own BGRA→NV12 ring) | none | one slot copy + one VP blit (shared with any output on the same group) |
| Hardware, FFmpeg, canvas | video NV12 (`plan_nv12`) | 3.11 MB, written straight to stdin | none |
| Hardware, FFmpeg, scaled | BGRA | 8.29 MB | CPU BGRA→NV12 scale |

So at 1080p60 the cheap paths move ~187 MB/s of read-back and the expensive ones ~497 MB/s (plus
CPU), a 2.7× difference for the same picture; the wrong choice is made silently by the codec/size
combination (finding 5). For a *moving* scene the encode itself dominates: JPEG uses up to 14 worker
threads on the compositor's frequency CCD (`sender.rs:435`, `ferrous_core::cpu::software_worker_count(16)`),
Lossless one thread plus rayon chunks (`codec.rs:304-338`).

**Session sharing (P0-1).** The zero-copy Hardware Link requests an NVENC session with
`hold_static = true` (`engine/lib.rs:5898-5900`), while recording/streaming request `false`
(`engine/lib.rs:1684`). `group_accepts` refuses to share when hold-static differs, when the config
hash differs, or when the keyframe cadence differs (`ferrous-render/src/gpu.rs:737-750`). The Link's
GOP is 2 s and its rate is VBR at the Link bitrate (`engine/lib.rs:5861-5874`), so in practice a Link
and a simultaneous stream/record **do not share a session**: the same composed picture is encoded
twice (one extra NVENC run + the session's private input/bitstream buffers). The BGRA→NV12 conversion
ring *is* shared, because that is keyed by input size/format (`gpu.rs:713-750`), so the saving missed
is the encode itself. A Link with a different fps than the canvas falls all the way back to a second
FFmpeg process (`engine/lib.rs:5844-5847, 5939`).

**Per client cost**: two threads (`link-send`, reader; `sender.rs:950-1008`), one record writer with a
reused staging buffer instead of the old 256 KB `BufWriter` (`protocol.rs`, L2, 2026-12-08), error- and
autotuned kernel send/recv buffers instead of the old fixed 4 MB (`protocol.rs:170-194`, L1), a 3-frame
video queue (sharing the payload Arcs, so ~3 pointers), and up to the 48 MB ordered queue. No per-client
encode, no per-client VRAM. On the *receiver*, one thread per connection plus decode workers; with
"Keep Link pictures on the GPU" the native decoder publishes into a 4-slot BGRA ring (4 × 8.29 MB ≈
33 MB VRAM, `gpu_ring.rs:20-22`) and the video-processor blit writes the ring slot directly (L10,
2026-12-08); without it, it maps a staging NV12 texture and copies it to memory (`mfdec.rs`). The
setting is off by default (`settings.rs:225`).

**Receiver-side allocation not pooled**: `LosslessDecoder::decode` allocates a fresh `vec![0u8; w*h*4]`
per frame (`codec.rs:389`), 8.29 MB × 60 = ~500 MB/s of allocation/first-touch at 1080p60, while JPEG
and the stream decoder use a `FramePool` (`codec.rs:207-240`, `receiver.rs:707-721`). Worth fixing on
the receive PC of a lossless link.
**Fixed (2026-12-08, C6):** the decoder decompresses into a reusable buffer that only grows
(`codec.rs:456-460`) and hands the picture out with the one copy the frame owns; the per-chunk `Vec`
and its copy are gone (`decompress_into`, `codec.rs:476-481`). One allocation remains per picture for
the frame the caller keeps — that one is the payload, not overhead.

---

## 5. Correctness risks

- **Multiple clients**: correct by construction (one encode, per-client slot, a join sets
  `force_key` so the next frame is a key/full JPEG; `sender.rs:229-237, 345-349`). A second client on
  an already-running Hardware zero-copy link waits for the next IDR (up to the 2 s GOP; 1 s if the
  scene is static), which is the documented trade (`sender.rs:64-69`, `engine/lib.rs:5865-5867`).
- **A client that stalls**: video sheds to the newest picture (good); audio and the Hardware stream
  pile up to 48 MB and then the client is cut (finding 3). No keepalive, so a client that stops
  reading but keeps the socket open is only caught by the budget.
- **A client that disappears**: not detected at all (finding 1). The engine keeps a Program link
  `links_on` because `has_clients()` still returns true, so "idle stays idle" is defeated by a ghost.
- **Device loss during a stream**: the render loop spawns `restart_gpu_links`, which restarts every
  link that held an `EncoderLease` on the old device and sets `link_keyframe_due`
  (`engine/lib.rs:3966-4001, 5759-5827`); receivers reconnect in 2 s (`receiver.rs:500-521`). A
  receiver whose GPU-compositor adapter changes falls back to memory pictures (`mfdec.rs:89-91,
  224-233`). Untested here (needs a TDR), but the hooks are present.
- **Clock/PTS**: video pacing uses sender wall-clock µs (`protocol.rs:233-239`) with a min-transit
  base on the receiver's monotonic clock (`receiver.rs:807-838`); a clock step perturbs it
  (finding 12). The Hardware stream's `StreamDecoder` cannot attribute a decoded picture to the
  chunk that produced it and uses the newest chunk's arrival as the receive stamp
  (`receiver.rs:662-669, 719`), and `tsdemux`/Media Foundation use a synthetic 60 fps PTS
  (`mfdec.rs:447-448`), not the stream's. Fine for pacing, useless for A/V sync.
- **Audio sync**: the largest real-world risk after liveness; see finding 4. The audio message carries
  a timestamp (`sender.rs:850`) that is parsed only for its length and thrown away (`receiver.rs:593-595,
  1242-1247`). The mixer caps the backlog at 1 s and drops the oldest (`ferrous-audio/src/lib.rs:302-311`),
  so after a video stall audio has already moved on.
- **Resolution change mid-session**: unsupported; see finding 6.
- **Ordering/nonce**: the AEAD counter is implicit and must advance in lockstep; TCP guarantees it,
  but any future datagram transport needs an explicit nonce or sequence (`protocol.rs:83-89, 141`).
- **Engine-side timestamp**: `frames_displayed` counts repeats, so a frozen sender still reads as
  60 fps displayed (finding 9); the only honest "is it live" signal is `quality.window_ms` not
  advancing, which the UI does not surface.

---

## 6. Observability

**What the operator can see**
- Sender (`outputs.rs:816-831`, `LinkPanel.qml:146-231`): name, port, clients, frames_sent,
  frames_dropped, frames_skipped, bytes_sent, kbps, JPEG quality. Codec/fps/target come from *saved
  settings*, not the live sender (`statsbridge.cpp:1882-1892`).
- Receiver (`receiver.rs:268-297`; `outputs.rs:839-847`; `LinkPanel.qml:360-460`): jitter p95/std,
  loss ‰, late ‰, reordered count, window ms, samples, displayed, decodes, decode p50/p95/p99, and a
  good/warn/poor health band (`statsbridge.cpp:84-92, 1906-1922`). `FERROUS_PERF_LOG=1` logs the same
  line every 5 s (`receiver.rs:1275-1282`); `FERROUS_LINK_STATS=0` turns the measurement off.
- Discovery: one warning when UDP 47777 is busy (`discovery.rs:216-221`); connect / rejected-handshake
  lines with a per-IP/minute dedupe (`sender.rs:346, 353-367`).

**What is missing** (all cheap to add; the data already exists)
1. Receiver `kbps`, `fps`, `latency_ms`, `rtt_ms`, `connected`, `error` are not in the JSON
   (`outputs.rs:839-847`) even though `ReceiverStats` has them (`receiver.rs:58-108`).
2. No frame age: `last_received_us`/`last_displayed_us` exist but nothing converts them to "no frames
   for 12 s". The health band stays good through a freeze.
3. Sender has no per-client view: no peer address, queue depth, drop count or RTT per client; no
   disconnect log. `frames_dropped`/`frames_skipped` are summed across clients.
4. No sender-side latency or RTT (it only echoes PING; it could compute RTT from the PING's own
   timestamp, `sender.rs:998-1001`).
5. No audio statistics at all (arrival rate, buffer depth, underruns).
6. No keyframe/IDR counters for the Hardware path, no "waiting for keyframe" flag, no GOP age.
7. `frames_displayed` and `fps` include REPEATs, so a static link looks like 60 fps of new pictures
   (`receiver.rs:80-82, 1129-1146`); the bench's "new picture on % of ticks" is the honest metric
   (`examples/link_bench.rs:119-134`) and is not in the UI. Conversely, a receiver too slow to decode
   shows up only as `decode_errors`/`frames_dropped`, not in `loss_permille` (see §2).
8. The 1 s refresh, the static-repeat path, and any FFmpeg fallback of a Hardware link are invisible;
   the operator cannot tell a zero-copy Link from a second FFmpeg encode.

---

## Three highest-value fixes

1. **Make every session prove it is alive, on both sides.** Add a read deadline / PONG-staleness
   check (3 s) to the receiver's session and a PING-staleness check (or socket send timeout) to every
   sender client; on failure close the socket, log one line, and let the receiver's existing 2 s
   reconnect run. This fixes the frozen picture after sleep/Wi-Fi/VPN, stops a ghost client from
   keeping the whole pipeline encoding, and is the prerequisite for trusting any of the other
   statistics. (Finding 1; `read_raw_interruptible` already exists, `protocol.rs:169-210`.)

2. **Enforce the static-picture rule on the path that actually runs.** Feed the FFmpeg Hardware path
   only changed pictures plus one per second (the identity test already exists at `sender.rs:512`),
   and stop gating the in-process NVENC encoder on `link fps == canvas fps` — let the Link's own tick
   gate the session's submissions (the encoder already knows how to hold/repeat a picture), so a
   30 fps Link on a 60 fps canvas still uses the zero-copy session. Make a fallback visible in the
   Link panel. A still 1080p scene then costs 1 encode/s on every codec
   instead of 60, and the owner's most likely configuration (30 fps link, or AV1, or zero-copy off)
   stops silently burning a whole encoder for an unchanging picture.

3. **Put the audio on the same clock as the video.** Carry the audio timestamp into a per-link
   jitter buffer and schedule it against the same `Pacer` base + delay the video uses (or, as a
   one-line stopgap, set the Link mixer channel's `delay_ms` from the pacer's current delay). Today
   the video is deliberately held 1–9 frames while audio plays on arrival, so lip sync drifts with
   the pacer from ~17 ms to 150 ms — invisible in the low-jitter case and clearly wrong exactly when
   the link is struggling, which is when an operator is looking at it.

Deliberately *not* in the top three: the BGRA read-back for Lossless/scaled/Scene links (finding 5,
biggest raw GPU number but a deliberate quality/alpha trade and cheap to decide later), the 48 MB
stream budget (finding 3, a two-line policy change once liveness exists), and the observability gaps
(finding 9, no behaviour change but the fastest way to *see* all of the above — do it alongside fix 1).

---

## How to confirm the estimates (not run here)

- Static cost, JPEG vs Hardware: `cargo run --release -p ferrous-link --example link_bench -- jpeg92 10 1920x1080 60`
  with `FERROUS_BENCH_STATIC=1`, then the same with `x264:8000` / `FERROUS_LINK_FFMPEG=1`; compare
  `sender skipped/dropped`, Mbps and `receive timing`.
- GPU split for a static zero-copy link: `pwsh -File tools/gpu-probe.ps1 -Launch` (and
  `FERROUS_GPU_STATS=1`), expecting `repeats`/`idle` to rise and Video Encode to fall to the 1 Hz IDR.
- Receiver latency under jitter: `FERROUS_PERF_LOG=1` and watch `recv->display p50/p95` plus
  `jitter p95`; the pacer's 150 ms ceiling is the number to look for after a bad minute.
- Liveness: pull the cable / sleep the sender for 10 s and watch whether `connected` ever clears and
  whether a reconnect is logged (it will not, today).
