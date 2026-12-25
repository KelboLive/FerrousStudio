# Remote control protocol (obs-websocket v5)

This is the reference for an obs-websocket v5 client author connecting to the **Qt shell**
(`ui-qt/`, 0.2.0). It is not a tutorial: it states the wire behaviour, every request the shell
answers, where each answer comes from, and what is deliberately absent.

The implementation is split across a few Rust crates and one C++ bridge:

| Layer | Crate or file | What it owns |
|---|---|---|
| Transport | `crates/ferrous-remote` | listener, WebSocket handshake, Hello/Identify, op 5/6/7/8/9 framing, 8-client cap, event intents, opt-in TLS (`wss://`) |
| Queue and budget | `crates/ferrous-remote-ffi` | `poll_call`/`reply` table, 5 s reply budget, 256 KiB request cap, `emit` |
| Requests and events | `crates/ferrous-remote-dispatch` (+ `-ffi`) | the 49 request types, response shapes, status codes, event builders and the change tracker |
| Host | `ui-qt/remotebridge.cpp` | reads the engine, performs actions, forwards tracker events |

Verified against branch `ui/modern-shell` at `d26d3bd`. Where this page and a crate README
disagree, the code is authoritative; the discrepancies are listed in "Corrections to earlier
docs" at the end. The shipping egui shell implements the same request semantics with its own
host, but it has working studio mode; this page describes the Qt shell.

## 1. Transport

| Item | Value |
|---|---|
| Default endpoint | `ws://127.0.0.1:4455` |
| Default listener | `127.0.0.1` (loopback only) |
| Network listener | `0.0.0.0` when Settings → Remote control → "Let other PCs on my network connect" is on (IPv4 only; there is no IPv6 listener) |
| Default state | **off**. The server starts only after `remote.enabled` is set (the Settings toggle). Changing the port, network or password restarts it |
| Port | `remote.port`, default 4455. The Settings field accepts 1024–65535; the library also accepts 0 ("pick a free port") and reports the bound port in its status. A port change restarts the listener |
| Path | not checked; any path is accepted (`/` is conventional) |
| Subprotocol | `obswebsocket.json` is echoed when offered. JSON text frames only; binary (MessagePack) frames are **ignored**, not rejected |
| Encryption | none by default: plain `ws://`, no certificate. **Opt-in TLS**: when the server config carries a certificate and key, the same listener speaks `wss://` (see §1.7) |
| Clients | 8 concurrent connections, identified or not |
| Request size | 256 KiB of `{requestType, requestData}` JSON; larger is refused with 400 and never queued |
| Reply budget | 5 s from the moment a request is queued, whether or not the shell has polled it |
| Request table | 64 slots (defence in depth; 8 clients × 1 outstanding request cannot fill it) |

### 1.1 Hello (op 0)

The server sends this immediately after the WebSocket upgrade:

```json
{"op":0,"d":{"obsWebSocketVersion":"5.5.0","rpcVersion":1}}
```

`authentication` is added **only** when a password is configured:

```json
{"op":0,"d":{"obsWebSocketVersion":"5.5.0","rpcVersion":1,
             "authentication":{"challenge":"…32 chars…","salt":"…32 chars…"}}}
```

`challenge` and `salt` are fresh random tokens per connection.

### 1.2 Identify (op 1)

```json
{"op":1,"d":{"rpcVersion":1,"authentication":"…","eventSubscriptions":4}}
```

- `rpcVersion` is required. Missing or any value other than `1` closes the connection with
  **4010** `unsupported RPC version`. The connection dies; the client must reconnect and start
  from Hello.
- `authentication` is required when Hello carried an `authentication` object. Wrong, missing or
  non-string values close with **4009** `authentication failed`. There is no retry count and no
  lockout; each attempt needs a new connection and therefore a new challenge.
- `eventSubscriptions` is optional. Omitted or not a JSON number: the client is subscribed to
  **all** intents (`2047`). Explicit `0` subscribes to nothing. The value is stored as sent; bits
  that no event uses (`2`, `16`, `32`, `128`, `256`, `512`) are harmless.
- Identify before a password is verified is what the auth check above is for; there is no way to
  skip it.

### 1.3 Identified (op 2)

```json
{"op":2,"d":{"negotiatedRpcVersion":1}}
```

From this point requests and events flow. A second Identify on an already identified connection
is **accepted** and answered with another op 2 (obs-websocket would close 4008); a Reidentify
(op 3) before the first Identify closes **4007** `not identified`, so it cannot bypass the
password. A Reidentify after Identify updates `eventSubscriptions` (when present) and is answered
with op 2. A second Identify re-runs the authentication check, so it must carry the auth string
again when a password is set.

### 1.4 Deadlines and close codes

| Condition | Result |
|---|---|
| No Identify within 10 s of the WebSocket upgrade | close **4007** `not identified in time` |
| Any op other than 1, 3 before Identify (including 6) | close **4007** `not identified` |
| Text frame that is not valid JSON | close **4002** `message is not valid JSON` |
| `op` absent, or any op the server does not accept from a client after Identify (only 1, 3, 6, 8 are accepted) | close **4004** `unknown op code` |
| `rpcVersion` ≠ 1 in Identify | close **4010** |
| Bad `authentication` in Identify | close **4009** |
| Server stopped (Settings toggle off, restart, app exit) | TCP connection closed; **no WebSocket close frame**, so a client sees an abnormal closure (1006) and must reconnect |

Note the op-code close uses **4004**, which obs-websocket defines as `InvalidDataFieldType`; its
`UnknownOpCode` value is **4006**. Clients that branch on the numeric code should treat 4004 here
as "bad op".

An op 6 without a string `requestType` is **not** a close: it is answered with op 7 and status
**203** `missing requestType`, echoing the empty type.

### 1.5 Passwords

- No password: allowed on the loopback listener. This is the default.
- `allow_network: true` **requires** a non-empty password. The Settings checkbox refuses to turn
  on without one, and `ferrous_remote_start` refuses the configuration again with
  `a password is required to let other PCs connect`.
- Empty string and `null` both mean "no password". A password longer than 1024 characters is
  refused at start.
- Setting, clearing or changing the password restarts the listener, dropping every connected
  client. You cannot clear the password while network access is on.
- The password is never returned by any API or status, never logged, and the status object
  exposes only `has_password`. It is not sent in the clear: Identify carries
  `base64(sha256(base64(sha256(password + salt)) + challenge))`, compared in constant time.
- With no password on the loopback listener, **any process (and any user) on the same PC** can
  connect and control the studio.

### 1.6 Client cap, queue and the 5 s budget

- The 9th concurrent connection is accepted at TCP level and closed before the WebSocket
  handshake: no HTTP error, no close frame. A client that needs a slot must retry later.
- A connection that fails a handshake (including the TLS handshake on a `wss://` listener) never
  reaches Hello, authentication or the request table, and its slot is released as soon as the
  failed connection's thread ends. A plain `ws://` client on a `wss://` port therefore buys
  nothing: it is refused during the TLS handshake, not served unencrypted.
- Every request the shell does not answer within **5 s of being queued** is answered by the
  transport with `requestStatus {result:false, code:500, comment:"the app did not handle the
  request"}`, and the slot is freed. A late reply from the shell becomes `UNKNOWN_CALL` and is
  discarded. The action may still have happened: re-read state or wait for the event.
- If the request channel is already closed (shutdown race), the transport answers 205 `app is
  shutting down`. The core also has a 10 s fallback (`request timed out`), but the queue's 5 s
  budget answers first while the shell is running.
- Queue full (64 queued or handed-out requests): immediate 500 `the app is busy; try again`;
  counted in the transport's `dropped_calls`.
- Server stop: every queued or handed-out call gets 500 `remote control stopped`.
- A malformed reply from the shell is refused by the transport and the call stays pending until
  it is answered correctly or the budget expires.

### 1.7 Plain `ws://` is the default; TLS is opt-in

By default there is no TLS listener. The session — scene names, source names, settings, every
action — is unencrypted on the wire. With network access enabled the listener is plain `0.0.0.0`,
so anybody who can reach the port can attempt a password and, with it, control the studio. There is
no request rate limiting, and the challenge-response protects the password, not the session: every
request, response and event can be read by anything on the path once the client has identified.
Treat the network setting as a LAN-only feature, firewall the port, and use a strong password.

**An operator can turn the listener into `wss://`** by giving it a PEM certificate chain and its
private key. The Rust API is `RemoteServer::start_on_with_tls(..., Some(TlsConfig { cert_pem,
key_pem }), ...)`; through `ferrous-remote-ffi` it is one optional key of the start config:

```json
{ "port": 4455, "password": "…", "allow_network": true,
  "tls": { "cert_pem": "C:\\certs\\remote.pem", "key_pem": "C:\\certs\\remote-key.pem" } }
```

- `null` or absent `tls` is plain `ws://`, exactly as before. `status_json` reports `"tls":
  true|false`, so a shell can show which scheme is bound (`wss://host:port` when `state` is
  `running` and `tls` is true).
- The listener is TLS 1.2/1.3 (rustls, `ring` provider). The same WebSocket handshake, subprotocol,
  Hello, Identify, password check, 8-client cap, request table, events and close codes apply inside
  TLS; nothing after the handshake changes.
- Both files are read **before the port is bound**. A missing or unreadable path, a file with no
  certificate, a file with no private key, or a certificate/key pair rustls rejects makes the start
  fail with an error naming the file and the state `failed`; the listener is never opened. There is
  **no silent fallback to plain `ws://`**.
- A connection that fails the TLS handshake gets no Hello and releases its client slot at once; a
  plain `ws://` client on a TLS port is simply refused. Changing the certificate needs a restart.
- The certificate is the **operator's responsibility**: Ferrous does not generate, renew, chain or
  validate it, does not check the host name a client used, and does not offer client certificates.
  Clients must trust the issuing CA themselves (a self-signed certificate has to be imported on the
  client, or issued by a CA the client already trusts).
- A reverse proxy or a VPN that terminates TLS in front of a plain listener is still a valid
  alternative.

Encryption does not add authorisation: an identified client still has full studio control (§1.8).

### 1.8 What an authenticated client can change

Remote control is full studio control, with no per-request permissions. In particular
`SetInputSettings` can change a browser source's URL or CSS and a media or image source's file
path. The engine does not validate URL schemes or paths for these changes, so a client with the
password (or any local process when no password is set) can point a source at anything the
engine can load. Protect the password accordingly.

## 2. Requests

### 2.1 Framing

Request (op 6):

```json
{"op":6,"d":{"requestType":"GetSceneList","requestId":"s1","requestData":{}}}
```

Response (op 7):

```json
{"op":7,"d":{"requestType":"GetSceneList","requestId":"s1",
             "requestStatus":{"result":true,"code":100},
             "responseData":{ … }}}
```

- `requestId` is echoed verbatim (`null` when the client sent none); it is not required to be a
  string.
- `requestData` defaults to `{}` when absent. Requests that take no fields ignore it.
- Success with no data has **no** `responseData` key (it is not `null`).
- Failure is `{"result":false,"code":<101–999>,"comment":"…"}` with no `responseData`.
- `comment` is at most 1024 characters; a longer host message is cut and ends with `…`.
- `requestType` is case-sensitive and not trimmed: `getversion` and `"GetVersion "` are 204.
- A request that reaches the host can be delayed by the GUI thread. The transport's 5 s budget
  (§1.6) is the client-visible limit.

Batches (op 8) run **serially** on the client's connection thread:

```json
{"op":8,"d":{"requestId":"b1","haltOnFailure":false,"requests":[
  {"requestType":"SetCurrentProgramScene","requestId":"b1-1","requestData":{"sceneName":"BRB"}},
  {"requestType":"Sleep","requestId":"b1-2","requestData":{"sleepMillis":500}},
  {"requestType":"BroadcastCustomEvent","requestId":"b1-3","requestData":{"eventData":{"n":1}}}
]}}
```

The answer is op 9 `{"requestId":"b1","results":[ …response objects… ]}` in the same order.
`executionType` is ignored: batches are always serial. `Sleep` is handled **only** inside a batch
(top-level `Sleep` is 204 and never appears in `availableRequests`); `sleepMillis` is capped at
50 000 ms, blocks that connection (its events queue, up to 256) and does not count against the 5 s
budget. With `haltOnFailure:true` the batch stops after the first failing step and the remaining
steps are omitted from `results`. Every other step is a normal request with its own 5 s budget and
its own `requestStatus`.

### 2.2 Where answers come from

The Qt host reads these sources. "Cached" means `RemoteBridge` caches the JSON for 250 ms, so a
read can lag the engine by up to a quarter second.

| Shorthand | Source in the Qt shell |
|---|---|
| `collection` | `ferrous_engine_collection_json`, the engine's scene collection: `scenes[].items[]` with `id`, `name`, `visible`, `locked`, `source` (a `SourceConfig`) |
| `mixer` | `ferrous_audio_state_json`: `channels[]` with `id`, `name`, `muted`, `volume` (linear multiplier). Cached 250 ms |
| `outputs` | `ferrous_outputs_get_json`: `record`, `stream`, `replay`, `vcam` slots with `active`, `path`, `elapsed_secs`, `frames`, `frames_skipped`, `reconnecting`, `state`, `bytes`. Cached 250 ms |
| `stats` | `ferrous_engine_stats_json`: `fps`, `render_ms`, `lagged_frames`. Read per request, not cached |
| `version` | `QCoreApplication::applicationVersion()` — `0.2.0` |
| `constant` | a literal in the dispatcher or the bridge, listed in §5 |

Read requests go through a JSON-host adapter that **swallows host failures**: if a read cannot be
answered, the request succeeds with empty/zero data rather than a 205. Only actions can return a
host error, and it is always 205 in the Qt shell (the bridge never supplies a custom code).

The mixer has two permanent channels, `Desktop Audio` (`desktop`) and `Mic/Aux` (`mic`), plus any
per-source or application channels the engine creates.

### 2.3 Read requests (16)

`requestData` is `{}` unless listed. "none" under response means success with no `responseData`.

| Request | `requestData` | `responseData` | Answered from | Errors |
|---|---|---|---|---|
| `GetVersion` | none | `obsVersion` `"30.2.0"`, `obsWebSocketVersion` `"5.5.0"`, `rpcVersion` 1, `availableRequests` (the 49 names, §2.5), `supportedImageFormats` `[]`, `platform` `"windows"`, `platformDescription` `"Ferrous Studio 0.2.0"` | `constant`, `version` | none |
| `GetStats` | none | `activeFps`, `averageFrameRenderTime` (ms), `renderSkippedFrames`, `renderTotalFrames` 0, `outputSkippedFrames`, `outputTotalFrames`, `cpuUsage` 0.0, `memoryUsage` 0.0, `availableDiskSpace` 0.0, `webSocketSessionIncomingMessages` 0, `webSocketSessionOutgoingMessages` 0 | `stats`; output counters summed from `outputs`; rest `constant` | none |
| `GetSceneList` | none | `currentProgramSceneName` (string or null), `currentPreviewSceneName` (null in the Qt shell: studio mode is off), `currentPreviewSceneIndex` (the preview scene's `sceneIndex`, null whenever `currentPreviewSceneName` is null), `scenes[]` of `{sceneName, sceneIndex, sceneUuid}` | `collection`, `program_scene`, studio state (§5: a constant with both preview fields null in the Qt shell) | none |
| `GetCurrentProgramScene` | none | `sceneName`, `currentProgramSceneName`, plus `currentPreviewSceneName` and `currentPreviewSceneIndex` (both null in the Qt shell; additive to OBS's two fields) | `collection` (`current` index), `program_scene`, studio state | 600 when the collection is empty |
| `GetCurrentPreviewScene` | none | — (always fails in the Qt shell) | `constant` studio off | **506** |
| `GetStudioModeEnabled` | none | `studioModeEnabled` `false` | `constant` | none |
| `GetSceneItemList` | `sceneName` | `sceneItems[]` of `{sceneItemId, sceneItemIndex, sourceName, sceneItemEnabled, sceneItemLocked, inputKind, isGroup:false, sourceType}` | `collection` items | 300, 600 |
| `GetSceneItemId` | `sceneName`, `sourceName` | `sceneItemId` | `collection` | 300, 600 |
| `GetSceneItemEnabled` | `sceneName`, `sceneItemId` (u64) | `sceneItemEnabled` | `collection` | 300, 600 |
| `GetInputList` | none | `inputs[]` of `{inputName, inputKind, unversionedInputKind}` | `mixer` (only ids `desktop`/`mic`) + every non-scene item of every scene in `collection` | none |
| `GetInputSettings` | `inputName` | `inputSettings` (Ferrous `SourceConfig` JSON, `{"kind": …}`), `inputKind` | `collection`, first item with that name | 300, 600 |
| `GetInputMute` | `inputName` | `inputMuted` | `mixer` | 300, 600 |
| `GetInputVolume` | `inputName` | `inputVolumeMul`, `inputVolumeDb` | `mixer` + the dB conversion in §2.4 | 300, 600 |
| `GetRecordStatus` | none | `outputActive`, `outputPaused` `false`, `outputTimecode` `HH:MM:SS.000`, `outputDuration` (ms), `outputBytes` 0 | `outputs.record` | none |
| `GetStreamStatus` | none | `outputActive`, `outputReconnecting`, `outputTimecode`, `outputDuration` (ms), `outputSkippedFrames`, `outputTotalFrames`, `outputBytes` 0, `outputCongestion` 0.0 | `outputs.stream` | none |
| `GetReplayBufferStatus` | none | `outputActive` | `outputs.replay` | none |

Details that are easy to get wrong:

- `GetSceneList` is ordered **bottom-to-top**: `scenes[0]` is the last row of the Scenes dock
  and has `sceneIndex` 0. `sceneIndex` is the index in this array, not the dock row. Address
  scenes by name.
- The preview fields are additive and always present: `currentPreviewSceneName` and
  `currentPreviewSceneIndex` are both null while studio mode is off (there is no preview scene),
  and `currentPreviewSceneIndex` is the same number the preview scene's `sceneIndex` has in
  `scenes[]`. A preview name that no longer exists in the collection also reports both as null.
  `GetCurrentProgramScene` carries the same pair so a client does not have to call `GetSceneList`
  to learn the preview.
- `sceneUuid` is `ferrous-scene-<collection index>` — synthetic and unstable (§5).
  `currentProgramSceneUuid` and `currentPreviewSceneUuid` are not sent.
- `GetSceneItemList` uses collection order (`sceneItemIndex` 0 is the first item in the
  collection, the one drawn first at the bottom). `inputKind` of a scene source is `"scene"`
  (OBS sends `null`); `isGroup` is always `false`; there are no transform, blend, filter or
  group fields.
- `GetInputList` is not an OBS input list: the two mixer channels first, then every non-scene
  scene item of every scene. A source used in two scenes appears twice, and per-source mixer
  channels other than `desktop`/`mic` are absent even though the mute/volume requests accept
  them. `unversionedInputKind` is `"wasapi"` for the two mixer channels and equal to
  `inputKind` for scene items.
- `GetSceneItemId` returns the engine's collection item id, which is opaque and not an OBS
  `sceneItemId` from another app. `searchOffset` is not read; the first match wins.
- `GetInputSettings` finds the **first** item with that name across scenes; mixer channels are
  not scene items and get 600. The settings object is Ferrous's per-kind `SourceConfig`
  (`{"kind":"browser","url":…,"css":…}`, `{"kind":"image","path":…}`, …), not OBS's per-kind
  settings dictionary.
- `GetInputVolume` reports `-100.0` dB and `inputVolumeMul` 0 for a zero, negative, NaN or
  infinite multiplier.

### 2.4 Action requests (20)

Every action in this table can also return **205** when it reaches the host and the engine is not
running or refuses (the `comment` is the host's message). Codes below are the request-specific
ones; 300/400/600 are checked before the host is called.

| Request | `requestData` | `responseData` | Effect in the Qt shell | Errors |
|---|---|---|---|---|
| `SetCurrentProgramScene` | `sceneName` | none | `ferrous_scene_set_current` (no transition, no studio mode) | 300, 600, 205 |
| `SetCurrentPreviewScene` | `sceneName` | none | unreachable: the dispatcher's 506 gate refuses before the field is read | **506** (then 300/600/205 would apply) |
| `SetStudioModeEnabled` | `studioModeEnabled` (bool) | none | `false` is a successful no-op (already false); `true` calls the host, which refuses | 300; **205** for `true` |
| `TriggerStudioModeTransition` | none | none | unreachable: refused by the 506 gate | **506** |
| `SetSceneItemEnabled` | `sceneName`, `sceneItemId` (u64), `sceneItemEnabled` (bool) | none | `ferrous_source_set_visible` | 300, 600, 205 |
| `SetInputSettings` | `inputName`, `inputSettings` (optional object) | none | `ferrous_source_update_json` on the first item with that name, only when the value changed | 300, 600, 400, 205 |
| `SetInputMute` | `inputName`, `inputMuted` (bool) | none | `ferrous_audio_set_muted` by mixer channel id | 300, 600, 205 |
| `ToggleInputMute` | `inputName` | `inputMuted` (a second read; see §5) | `ferrous_audio_set_muted` with the inverse | 300, 600, 205 |
| `SetInputVolume` | `inputName`, `inputVolumeMul` **or** `inputVolumeDb` | none | `ferrous_audio_set_volume` by mixer channel id | 300, 600, 400, 205 |
| `StartRecord` | none | none | `ferrous_record_start` | 500 if already recording, 205 |
| `StopRecord` | none | `outputPath` (string or null) | `ferrous_record_stop` | 501 if not recording, 205 |
| `ToggleRecord` | none | `outputActive` (prediction) | start or stop | 205 |
| `StartStream` | none | none | `ferrous_stream_start` | 500 if already streaming, 205 |
| `StopStream` | none | none | `ferrous_stream_stop` | 501 if not streaming, 205 |
| `ToggleStream` | none | `outputActive` (prediction) | start or stop | 205 |
| `StartReplayBuffer` | none | none | `ferrous_replay_start` | 500 if already running, 205 |
| `StopReplayBuffer` | none | none | `ferrous_replay_stop` | 501 if not running, 205 |
| `ToggleReplayBuffer` | none | `outputActive` (prediction) | start or stop | 205 |
| `SaveReplayBuffer` | none | none | `ferrous_replay_save` | **501 for every failure** (message is the host's), 205 |
| `BroadcastCustomEvent` | `eventData` (object or null; optional) | none | `ferrous_remote_emit("CustomEvent", General 1, …)` | 205 if remote control is stopping, the value is not an object/null, or it exceeds 64 KiB |

Action details:

- **Check order.** The studio gate (506) comes before any field check; a scene/input lookup
  (600) comes before the request's own fields (so a missing name beats a missing boolean); a
  start of a running output (500) or stop of an idle one (501) is refused before the host is
  called. Toggles are never refused on state.
- The 506 comment tells the client what to do, not just what is wrong: studio mode is off and
  there is no preview scene yet, so enable it (or wait for someone else to) and retry after
  `StudioModeStateChanged`. Do not poll these three while studio mode is off.
- `SetStudioModeEnabled(false)` returns success even though the shell has no studio mode. Only
  `true` fails. `GetStudioModeEnabled` truthfully reports `false`.
- `SetInputSettings` only changes four source kinds: Text (`text`), Browser (`url`, `css`), Media
  (`local_file` or `input`, `looping`) and Image (`file`). Unknown keys and wrong value types are
  ignored and the request succeeds; any other source kind is 400, even with an empty
  `inputSettings`. For those four kinds an absent or empty `inputSettings` is a successful no-op
  (300 is only for a missing `inputName`). There is no default merging; the settings object is
  the whole `SourceConfig`.
- `SetInputVolume`: `inputVolumeMul` wins when both are sent; a wrong-typed `Mul` falls through to
  `Db`; neither usable is 300 `missing field inputVolumeMul`. The engine clamps to 0.0–2.0
  (about +6 dB) silently, and the request still succeeds. Only a value that is not finite after
  conversion (for example `inputVolumeDb: 1e308`) is 400.
- `StopRecord` reports the path read **before** the stop; it is null when the engine has not
  reported one yet.
- `BroadcastCustomEvent` with no `eventData` emits `CustomEvent` with `eventData: null`. The
  emitting client receives its own event if it subscribed to General.

### 2.5 The 49 supported types

`GetVersion.availableRequests` is exactly this list, in this order:

```
GetVersion, GetStats, GetSceneList, GetCurrentProgramScene, SetCurrentProgramScene,
GetCurrentPreviewScene, SetCurrentPreviewScene, GetStudioModeEnabled, SetStudioModeEnabled,
TriggerStudioModeTransition, GetSceneItemList, GetSceneItemId, GetSceneItemEnabled,
SetSceneItemEnabled, GetInputList, GetInputSettings, SetInputSettings, GetInputMute,
SetInputMute, ToggleInputMute, GetInputVolume, SetInputVolume, GetRecordStatus, StartRecord,
StopRecord, ToggleRecord, GetStreamStatus, StartStream, StopStream, ToggleStream,
GetReplayBufferStatus, StartReplayBuffer, StopReplayBuffer, ToggleReplayBuffer,
SaveReplayBuffer, BroadcastCustomEvent,
GetSceneItemTransform, SetSceneItemTransform, GetSceneTransitionList, GetCurrentSceneTransition,
SetCurrentSceneTransition, SetCurrentSceneTransitionDuration, GetInputAudioTracks,
SetInputAudioTracks, GetSourceFilterList, SetSourceFilterEnabled, SetSourceFilterSettings,
TriggerHotkeyByName, GetHotkeyList
```

The first 36 are unchanged; the last 13 were added for Stream Deck / Touch Portal (§2.7).

### 2.6 Everything else

| Request | Reply |
|---|---|
| `GetCurrentPreviewScene`, `SetCurrentPreviewScene`, `TriggerStudioModeTransition` | **506** `studio mode is off: there is no preview scene yet; enable studio mode and wait for StudioModeStateChanged, then retry` — these three *are* handled but always refuse in the Qt shell |
| `SetStudioModeEnabled` with `true` | **205** `studio mode is not available in the Ferrous Qt shell (there is no preview/program scene pair yet), so set_studio_mode cannot be performed` |
| Any other type, including `Sleep` outside a batch, `GetVirtualCamStatus`, `TriggerHotkeyByKeySequence`, `GetSceneItemSource` | **204** `<requestType> isn't supported by Ferrous Studio` |

`requestType` that differs only in case or whitespace is a different, unknown type.

### 2.7 Requests added for Stream Deck / Touch Portal

These are the 13 requests those clients use that the first 36 lacked. Field names are obs-websocket
v5's. What Ferrous cannot represent is refused (**400**) or reported as a constant (§5), never
silently dropped. A host that predates them answers the new *actions* **205** and the new *reads*
as "not reported" (205), never with made-up values; the original 36 are unchanged.

| Request | `requestData` | `responseData` | Errors |
|---|---|---|---|
| `GetSceneItemTransform` | `sceneName`, `sceneItemId` | `sceneItemTransform`: `positionX/Y`, `rotation`, `scaleX/Y`, `cropLeft/Top/Right/Bottom`, `sourceWidth/Height`, `width/height`, `alignment` (5), `boundsType` (`OBS_BOUNDS_NONE`), `boundsAlignment` (0), `boundsWidth/Height` (1.0) | 300, 600, 205 (host reports no transforms) |
| `SetSceneItemTransform` | `sceneName`, `sceneItemId`, `sceneItemTransform` (any of position, rotation, scale, crop) | none | 300, 600, 400, 205 |
| `GetSceneTransitionList` | none | `currentSceneTransitionName/Uuid/Kind`, `transitions[]` | 205 |
| `GetCurrentSceneTransition` | none | `transitionName/Uuid/Kind`, `transitionFixed`, `transitionConfigurable`, `transitionDuration` (null for a cut), `transitionSettings` | 205 |
| `SetCurrentSceneTransition` | `transitionName` | none | 300, 600, 205 |
| `SetCurrentSceneTransitionDuration` | `transitionDuration` (ms, 50 to 20000) | none | 300, 400, 205 |
| `GetInputAudioTracks` | `inputName` | `inputAudioTracks` `{"1".."6": bool}` | 300, 600 |
| `SetInputAudioTracks` | `inputName`, `inputAudioTracks` (any subset of "1".."6") | none | 300, 600, 400, 205 |
| `GetSourceFilterList` | `sourceName` | `filters[]`: `filterEnabled`, `filterIndex`, `filterKind`, `filterName`, `filterSettings` | 300, 600 |
| `SetSourceFilterEnabled` | `sourceName`, `filterName`, `filterEnabled` | none | 300, 600, 205 |
| `SetSourceFilterSettings` | `sourceName`, `filterName`, `filterSettings`, optional `overlay` (must be true) | none | 300, 600, 400, 205 |
| `GetHotkeyList` | none | `hotkeys[]` | none |
| `TriggerHotkeyByName` | `hotkeyName` | none | 300, 600, and the equivalent request's own (500, 501, 506, 205) |

Also changed: `GetSceneItemList` items carry `sceneItemTransform` when the host reports one;
`GetInputMute`, `SetInputMute`, `ToggleInputMute`, `GetInputVolume`, `SetInputVolume` fall back to
a scene item's own audio (volume 0 to 2, mute) when no mixer channel has that name. Mixer channels
still win. The host-op contract (names, arguments, failures) is in
`crates/ferrous-remote-dispatch/README.md`.

## 3. Status codes

A status code is `100` (success) or `101`–`999` (failure). The dispatcher passes any code a host
returns in 101–999 through unchanged; the Qt host never supplies one, so in practice its failures
are **205**.

| Code | Meaning | Who answers | Kind |
|---|---|---|---|
| 100 | success | dispatcher/transport | — |
| 203 | `requestType` missing (op 6 without a string type) | transport | protocol |
| 204 | request type not in the 49 | dispatcher | protocol |
| 205 | the host could not do it; `comment` is the host's message (studio action, engine not running, engine refused, internal panic, bad CustomEvent, remote stopping) | dispatcher or host | host |
| 300 | a required field is missing **or has the wrong JSON type** (the dispatcher does not distinguish) | dispatcher | protocol |
| 400 | a field value is invalid (non-finite volume, settings not changeable) — or, from the transport, the request is over 256 KiB | dispatcher or transport | protocol |
| 500 | two meanings: **output already running** (dispatcher) or **the app did not answer**: 5 s budget expired, queue full, or server stopped (transport) | dispatcher or transport | both |
| 501 | output not running; also **every** `SaveReplayBuffer` failure | dispatcher | protocol |
| 506 | studio mode is not active (always, in the Qt shell) | dispatcher | protocol |
| 600 | scene, scene item, source, program scene or audio input not found | dispatcher | protocol |

Typical comments, so a client can log something useful:

| Code | Comment |
|---|---|
| 203 | `missing requestType` |
| 204 | `<type> isn't supported by Ferrous Studio` |
| 300 | missing field `sceneName` (the same text for a wrong type) |
| 400 | `` `inputVolumeMul` is out of range `` / `this input's settings can't be changed remotely` / `the request is too large` |
| 500 | `already recording` / `already streaming` / `replay buffer already running` / `the app did not handle the request` / `the app is busy; try again` / `remote control stopped` |
| 501 | `not recording` / `not streaming` / `replay buffer not running` (any message for `SaveReplayBuffer`) |
| 506 | `studio mode is off: there is no preview scene yet; enable studio mode and wait for StudioModeStateChanged, then retry` |
| 600 | `scene not found` / `program scene not found` / `preview scene not found` / `scene item not found` / `source not found` / `audio input not found` / `input not found` |

Rule of thumb: **204/300/400/500(output)/501/506/600** mean the request or the studio state was
wrong; **205** and **500(budget/queue/stop)** mean the host could not or did not do it. A client
should not retry a 4xx/6xx; it may retry a 205 after checking state, and a 500-budget only after
re-reading state.

## 4. Events

Events are op 5, pushed to identified clients whose `eventSubscriptions` includes the intent bit:

```json
{"op":5,"d":{"eventType":"CurrentProgramSceneChanged","eventIntent":4,
             "eventData":{"sceneName":"BRB"}}}
```

Subscription bits (obs-websocket v5): General 1, Config 2, Scenes 4, Inputs 8, Transitions 16,
Filters 32, Outputs 64, SceneItems 128, MediaInputs 256, Vendors 512, Ui 1024; all of them 2047.
This server only ever uses 1, 4, 8, 16, 64 and 1024.

| Event | Intent | Fires when | Source |
|---|---|---|---|
| `CurrentProgramSceneChanged` | Scenes 4 | the tracker sees the program scene name differ from the previous tick; `{sceneName}` | tracker-derived |
| `CurrentSceneTransitionChanged` | Transitions 16 | the tracker sees the collection's transition kind differ from the previous tick; `{transitionName}`. A host that reports no transition emits nothing | tracker-derived |
| `CurrentSceneTransitionDurationChanged` | Transitions 16 | the tracker sees the transition duration differ; `{transitionDuration}` | tracker-derived |
| `CurrentPreviewSceneChanged` | Scenes 4 | the tracker sees the preview scene name differ from the previous tick while studio mode is on; `{sceneName}`. Never fires on the first poll (baseline), and not when studio mode turns off (there is no preview scene to name) | tracker-derived |
| `RecordStateChanged` | Outputs 64 | recording `active` flips; `{outputActive, outputState, outputPath}` | tracker-derived |
| `StreamStateChanged` | Outputs 64 | streaming `active` flips; `{outputActive, outputState}` | tracker-derived |
| `ReplayBufferStateChanged` | Outputs 64 | replay buffer `active` flips; `{outputActive, outputState}` | tracker-derived |
| `VirtualcamStateChanged` | Outputs 64 | the virtual camera's active flag flips; `{outputActive, outputState}` | tracker-derived |
| `StudioModeStateChanged` | Ui 1024 | **never in the Qt shell**: studio mode is a constant `false` | tracker-derived (unreachable) |
| `CustomEvent` | General 1 | a `BroadcastCustomEvent` request succeeds; `eventData` is the client's value | direct, from the request handler |
| `InputMuteStateChanged` | Inputs 8 | **never in the Qt shell**; the builder exists but no code path calls it | — |
| `InputVolumeChanged` | Inputs 8 | **never in the Qt shell**, same reason | — |
| `ReplayBufferSaved` | Outputs 64 | **never in the Qt shell**, same reason | — |

`outputState` is `OBS_WEBSOCKET_OUTPUT_STARTING`, `_STARTED`, `_STOPPING`, `_STOPPED`,
`_RECONNECTING` or `_RECONNECTED`; `outputActive` is true only for `STARTED` and `RECONNECTED`.
The Qt shell's tracker only ever produces **STARTED** and **STOPPED** — it diffs a boolean
`active`, so there are no STARTING/STOPPING events even though the outputs JSON has a `state`
field. `outputPath` is the recording's current path (may be null).

How the tracker works, and what that means for a client:

- It runs on the shell's 33 ms poll; the first poll after the server starts (or after a reset)
  only records a baseline and emits nothing. Changes are detected against the previous poll.
  Within one tick the order is program scene, preview scene, record, stream, replay buffer,
  virtual camera, studio mode.
- `mixer` and `outputs` are cached for 250 ms, so a derived event can lag the actual change by
  up to about 250 ms plus engine latency.
- It reports changes made anywhere — the shell's own Scenes/Controls docks as well as remote
  requests — not just the client's own actions.
- Events are queued per client (256 entries); a slow client **drops** events, it is not
  disconnected. Events emitted before a client identifies are discarded, so identify before
  changing anything.
- `StudioModeStateChanged` and `CurrentPreviewSceneChanged` are unreachable until the shell reports
  studio mode on, because `studio.enabled` is always false; do not wait for them. There are no
  Transitions, SceneItems or SceneList events.
- If a client misses events (reconnect, overflow, app restart), re-read `GetSceneList`,
  `GetRecordStatus`, `GetStreamStatus` and `GetReplayBufferStatus`; there is no replay or
  sequence number.

## 5. Answers that are not facts

The dispatcher deliberately reproduces the egui shell's approximations so both shells answer the
same way. Do not present these as measurements.

| Answer | What it really is | What to do instead |
|---|---|---|
| `sceneUuid` (`ferrous-scene-<index>`) | synthetic, derived from the collection position; changes when scenes are reordered, inserted or deleted. `currentProgramSceneUuid` is never sent | address scenes by `sceneName`; never persist the UUID |
| `outputBytes` (record and stream) | constant `0`, although the engine has a real byte counter | do not display bytes or compute bitrate from it; the protocol has no byte count |
| `outputPaused` | constant `false`; there is no pause request | ignore it |
| `outputCongestion` | constant `0.0` | ignore it |
| `outputTimecode` | whole seconds; the fraction is always `.000` | use `outputDuration` (ms) for arithmetic; format the time yourself if you need sub-second |
| `GetStats.cpuUsage`, `memoryUsage`, `availableDiskSpace` | constant `0.0` | not measured; do not chart them |
| `GetStats.renderTotalFrames` | constant `0` | use `renderSkippedFrames`, or nothing |
| `GetStats.webSocketSessionIncomingMessages` / `OutgoingMessages` | constant `0` | count locally |
| `GetStats.outputSkippedFrames` / `outputTotalFrames` | sums of the recording and streaming counters; per-output attribution is lost | use `GetStreamStatus` for streaming; the protocol has no recording frame counters |
| `GetReplayBufferStatus` | only `outputActive`; no timecode, bytes or path | subscribe to `ReplayBufferStateChanged` for state |
| `Start*`, `Stop*`, `Toggle*` success | **request accepted**, not output running. The engine starts asynchronously; the reply is sent when it accepted the command | wait for `RecordStateChanged` / `StreamStateChanged` / `ReplayBufferStateChanged`, or poll the status request |
| `Toggle*.outputActive` | `!active` **at request time**, a prediction | confirm with the status request or the event |
| Queued `STARTING`/`STOPPING` (status reads right after a start/stop) | `outputs` is cached 250 ms and `active` is only true in the engine's `running` phase, so `outputActive` can still be `false` right after a successful `StartRecord`, and no `STARTING`/`STOPPING` event exists | treat the action reply as "queued"; wait for the `STARTED`/`STOPPED` event |
| `StopRecord.outputPath` | the path read **before** the stop; null if the engine has not reported one | it is informational; do not wait for it to become non-null |
| `SaveReplayBuffer` | no `savedReplayPath`; every failure is 501 regardless of cause; `ReplayBufferSaved` is not emitted by the Qt shell | treat success as "save requested"; the file path is only visible in the shell's Controls/Replay UI, not over the protocol |
| `GetVersion.obsVersion` / `obsWebSocketVersion` | compatibility constants (`30.2.0` / `5.5.0`), not the app version | show `platformDescription` (`Ferrous Studio 0.2.0`) when you need the real app version |
| `GetInputList.inputs` | not an OBS input list: two mixer channels plus every non-scene scene item (duplicates included), no per-source audio channels | use `inputName` from this list for mute/volume; settings requests need a scene item name |
| `SetInputVolume` out of range (below 0 or above 2) | the mixer clamps silently to 0.0–2.0 and the request succeeds | read `GetInputVolume` after the 250 ms cache window if you need the applied value |
| `SetInputVolume` at `-100` dB | converts to `1e-5`, not 0 (matching OBS and the egui shell) | use `inputVolumeMul: 0` for true silence |
| `ToggleInputMute.inputMuted` | read back through the 250 ms audio cache that was filled **before** the mute call, so it usually reports the pre-toggle value | read `GetInputMute` after the cache window, or track state yourself |
| `GetStudioModeEnabled` | `false` is a fact: the Qt shell has no preview/program pair | do not offer studio-mode UI for this shell |

The requests added in §2.7 add these approximations:

| Where | What the answer is |
|---|---|
| `GetSceneItemTransform` | `alignment` is constant 5 (top-left) and bounds are constant none (`OBS_BOUNDS_NONE`, alignment 0, size 1.0): Ferrous has no alignment or bounding box. `width`/`height`/`sourceWidth`/`sourceHeight` are 0 until the source has a picture. Setting `alignment` other than 5 or `boundsType` other than none is a 400. |
| `GetSceneTransitionList`, `GetCurrentSceneTransition` | The list is Ferrous's catalogue (one per kind, named by its label), not OBS's configured transitions. `transitionUuid` is `ferrous-transition-<kind id>`, synthetic. `transitionFixed` only for Cut. Only the collection's transition is reported, not a scene's own override. |
| `SetCurrentSceneTransition` | Resets the kind's parameters to its defaults and keeps the duration. |
| Filter requests | Filters have no names: `filterName` is the label (`Gain`, `Gain 2`), video chain first, and changes if the chain is reordered. `filterSettings` are Ferrous's own fields. |
| `TriggerHotkeyByName` | Names are the six catalog actions, not OBS's. Start/stop hotkeys carry the "accepted, not confirmed" caveat of the matching requests. |
| Per-source audio | Applies to scene items (the item's own volume 0 to 2, mute, tracks), not to the desktop/mic channels, which keep their mixer requests. |


## 6. Compatibility notes for OBS-Studio clients

A client written for OBS Studio will connect, identify and get through its usual startup
sequence: `GetVersion`, `GetSceneList`, `GetCurrentProgramScene`, `GetInputList`,
`GetStudioModeEnabled`, `GetRecordStatus`, `GetStreamStatus`, `GetStats` all answer. Everything
below is absent and returns 204 (unless noted), so a client should probe with `GetVersion`'s
`availableRequests` or handle 204 gracefully.

**Absent request families (204 unless noted):**

| Area | Examples |
|---|---|
| Hotkeys | `TriggerHotkeyByKeySequence` (`TriggerHotkeyByName`/`GetHotkeyList` exist: the six parameterless catalog actions, not OBS's `OBSBasic.*` names) |
| Filters | `GetSourceFilter`, `CreateSourceFilter`, `RemoveSourceFilter` (list/enable/settings exist; filter names are derived from labels, §5) |
| Transforms | none missing for position/scale/rotation/crop; no alignment, bounds, `SetSceneItemIndex` or blend |
| Media transport | `TriggerMediaInputAction`, `GetMediaInputStatus`, `SetMediaInputCursor`, `OffsetMediaInputCursor` |
| Scene items | `CreateSceneItem`, `RemoveSceneItem`, `DuplicateSceneItem`, `SetSceneItemIndex` |
| Per-source audio | `GetInputAudioBalance`, `SetInputAudioBalance`, `GetInputAudioSyncOffset`, `SetInputAudioSyncOffset`, `GetInputAudioMonitorType`, `SetInputAudioMonitorType` |
| Virtual camera | `GetVirtualCamStatus`, `StartVirtualCam`, `StopVirtualCam`, `ToggleVirtualCam` |
| Outputs | `GetOutputList`, `GetOutputStatus`, `StartOutput`, `StopOutput`, `ToggleOutput`, `GetOutputSettings` (only record/stream/replay-buffer requests exist; no `outputUuid`) |
| Inputs | `CreateInput`, `RemoveInput`, `GetInputKindList`, `GetInputDefaultSettings`, `GetSpecialInputs` |
| Sources | `GetSourceActive`, `GetSourceScreenshot`, `SaveSourceScreenshot` (`supportedImageFormats` is empty) |
| Groups | `GetGroupList`, `CreateGroup`, `SetSceneItemGroupFilters` (`isGroup` is always false) |
| Transitions | `GetTransitionKindList`, `GetCurrentSceneTransition`, `SetCurrentSceneTransition`, `SetCurrentSceneTransitionDuration` |
| Profiles / collections | `GetProfileList`, `SetCurrentProfile`, `GetSceneCollectionList`, `SetCurrentSceneCollection`, `CreateSceneCollection` |
| Transitions in studio | `TriggerStudioModeTransition` is 506, not 100 |
| Config / vendor | `GetPersistentData`, `SetPersistentData`, `CallVendorRequest` |
| UI dialogs / monitors | `OpenInputPropertiesDialog`, `OpenInputFiltersDialog`, `OpenInputInteractDialog`, `GetMonitorList` |

**Other degradations:**

- **No TLS unless the operator configured it.** The default listener is plain `ws://`, so a client
  configured for `wss://` cannot connect to it, and a client that only speaks plain `ws://` cannot
  connect to a `wss://` listener (it is refused during the TLS handshake). There is no port
  sharing, no HTTP redirect and no protocol negotiation between the two; the scheme is a property
  of the listener, reported as `tls` in the server status. Certificates are the operator's, so a
  self-signed one must be trusted on the client first (§1.7).

- **No UUID addressing.** Request fields are names only: `sceneName`, `sourceName`, `inputName`.
  A request that sends only `sceneUuid` / `inputUuid` gets 300. Responses omit `*Uuid` except the
  synthetic `sceneUuid`.
- **No studio mode.** `GetStudioModeEnabled` is always `false`; preview-scene and transition
  requests are 506; `SetStudioModeEnabled(true)` is 205. There is no preview scene to show.
- **No transition control, but not a hard cut.** `SetCurrentProgramScene` writes the current scene and
  the engine plays the collection transition (Fade, 300 ms by default), exactly as the shell's own UI
  does. A remote client cannot choose or override it, and the Qt picker/per-scene override is missing
  (`docs/archive/DESIGN-TRANSITIONS.md`). A pixel-level test of the default fade is still outstanding; do not
  rely on the wording here as a latency estimate.
- **No scene-item ordering or creation.** The list is read-only except `sceneItemEnabled`.
- **No filters, transforms, crop, scale, rotation, opacity** in any response.
- **No media transport.** Showing a media source starts it; there is no play/pause/restart/seek.
  `SetInputSettings` can change `local_file` and `looping` and will reload the source.
- **No per-source audio.** Only the desktop and mic mixer channels appear in `GetInputList`;
  application-audio channels accept mute/volume by name but are not listed. There are no audio
  tracks, balance, sync offset or monitoring requests.
- **No virtual-camera requests.** The tracker can emit `VirtualcamStateChanged` if the camera is
  toggled in the Controls dock, but there is no request to read or change it.
- **No images/screenshots.** `supportedImageFormats` is empty.
- **No groups.** Scene sources are reported as `inputKind: "scene"`, `sourceType:
  OBS_SOURCE_TYPE_SCENE`, and are excluded from `GetInputList`.
- **No settings merging.** `SetInputSettings` replaces named keys on four source kinds only and
  reports success for ignored keys; there is no per-kind default dictionary.
- **No `Sleep` outside a batch.** A batch can pause up to 50 s; a top-level `Sleep` is 204.
- **Empty collection.** With no scenes (or an engine that is not running), `GetSceneList` is
  empty, `GetCurrentProgramScene` is 600, and scene actions are 600. `GetInputList` still lists
  whatever `collection` contains.
- **Client startup probes.** OBS clients that call `GetSceneItemList` for every scene and then
  `GetSceneItemTransform` per item get an answer from a current bridge; from an older one the second
  call is a 205 (not reported). Treat 205 as "no transform support" rather than a fatal error.

## 7. Minimal exchange

No password, loopback listener, a collection with two scenes (`Main` is live). The client
subscribes to Scenes only (`4`) so it receives the final event; omit `eventSubscriptions` to get
every intent. The `//` lines are direction markers, not wire data.

```text
// server → client
{"op":0,"d":{"obsWebSocketVersion":"5.5.0","rpcVersion":1}}

// client → server
{"op":1,"d":{"rpcVersion":1,"eventSubscriptions":4}}

// server → client
{"op":2,"d":{"negotiatedRpcVersion":1}}

// client → server
{"op":6,"d":{"requestType":"GetVersion","requestId":"v1","requestData":{}}}

// server → client
{"op":7,"d":{"requestType":"GetVersion","requestId":"v1",
  "requestStatus":{"result":true,"code":100},
  "responseData":{
    "obsVersion":"30.2.0","obsWebSocketVersion":"5.5.0","rpcVersion":1,
    "availableRequests":["GetVersion","GetStats","GetSceneList","GetCurrentProgramScene",
      "SetCurrentProgramScene","GetCurrentPreviewScene","SetCurrentPreviewScene",
      "GetStudioModeEnabled","SetStudioModeEnabled","TriggerStudioModeTransition",
      "GetSceneItemList","GetSceneItemId","GetSceneItemEnabled","SetSceneItemEnabled",
      "GetInputList","GetInputSettings","SetInputSettings","GetInputMute","SetInputMute",
      "ToggleInputMute","GetInputVolume","SetInputVolume","GetRecordStatus","StartRecord",
      "StopRecord","ToggleRecord","GetStreamStatus","StartStream","StopStream","ToggleStream",
      "GetReplayBufferStatus","StartReplayBuffer","StopReplayBuffer","ToggleReplayBuffer",
      "SaveReplayBuffer","BroadcastCustomEvent"],
    "supportedImageFormats":[],"platform":"windows",
    "platformDescription":"Ferrous Studio 0.2.0"}}}

// client → server
{"op":6,"d":{"requestType":"GetSceneList","requestId":"s1","requestData":{}}}

// server → client  (scenes are bottom-to-top: BRB is the last row of the dock)
{"op":7,"d":{"requestType":"GetSceneList","requestId":"s1",
  "requestStatus":{"result":true,"code":100},
  "responseData":{
    "currentProgramSceneName":"Main","currentPreviewSceneName":null,
    "currentPreviewSceneIndex":null,
    "scenes":[
      {"sceneName":"BRB","sceneIndex":0,"sceneUuid":"ferrous-scene-1"},
      {"sceneName":"Main","sceneIndex":1,"sceneUuid":"ferrous-scene-0"}]}}}

// client → server
{"op":6,"d":{"requestType":"SetCurrentProgramScene","requestId":"s2",
             "requestData":{"sceneName":"BRB"}}}

// server → client  (no responseData on a successful action)
{"op":7,"d":{"requestType":"SetCurrentProgramScene","requestId":"s2",
             "requestStatus":{"result":true,"code":100}}}

// server → client  (next tracker poll, intent Scenes)
{"op":5,"d":{"eventType":"CurrentProgramSceneChanged","eventIntent":4,
             "eventData":{"sceneName":"BRB"}}}
```

With a password, Hello carries `authentication` and Identify must add the computed value:

```json
{"op":1,"d":{"rpcVersion":1,
  "authentication":"base64(sha256(base64(sha256(password + salt)) + challenge))",
  "eventSubscriptions":4}}
```

A failure at `SetCurrentProgramScene` looks like this (unknown scene):

```json
{"op":7,"d":{"requestType":"SetCurrentProgramScene","requestId":"s2",
  "requestStatus":{"result":false,"code":600,"comment":"scene not found"}}}
```

To control an output, send `StartRecord` / `ToggleStream` and treat the 100 as "accepted"; wait
for `RecordStateChanged` / `StreamStateChanged` before showing "recording"/"live".

## 8. Corrections to earlier docs

Facts on this page that differ from a README in the tree, with the source that wins:

1. **`ui-qt/README.md` (Remote control → Events)** says mute, volume and
   replay-saved changes are emitted by the tracker. The tracker (`crates/ferrous-remote-dispatch/src/events.rs`,
   `Snapshot`) only compares program scene, recording, streaming, replay-buffer active,
   virtual-camera active and studio mode. `InputMuteStateChanged`, `InputVolumeChanged` and
   `ReplayBufferSaved` are built but never emitted by the Qt shell. §4 documents that.
2. **`ui-qt/README.md`** lists `SetCurrentPreviewScene` and `TriggerStudioModeTransition` as
   returning the 205 "studio mode is not available" message. The dispatcher's 506 gate runs
   first (`crates/ferrous-remote-dispatch/src/dispatch.rs`), and the Qt host reports studio mode
   as off, so those two always return **506**. Only `SetStudioModeEnabled(true)` reaches the 205.
3. **`crates/ferrous-remote-dispatch/README.md`** says `ToggleInputMute` reports the mute state
   "read back after" the change. The dispatcher does read again, but the Qt host serves that read
   from a 250 ms audio cache filled before the change (`ui-qt/remotebridge.cpp`,
   `audioInputsJson`), so the reply usually carries the pre-toggle value. §5 documents it.
4. **`crates/ferrous-remote-dispatch/README.md`** suggests a host should answer a non-object
   `CustomEvent` with a 400 `HostError`. The Qt host answers it with a generic host failure,
   which the dispatcher reports as **205**, not 400. §2.4 follows the implementation.
5. **`crates/ferrous-remote-dispatch/README.md`** lists 300 for `SetInputSettings` generally;
   only a missing/wrong-typed `inputName` is 300. `inputSettings` is optional: for the four
   supported source kinds, absent or empty is a successful no-op; for every other kind the
   request is 400 (even when empty). §2.4 states the exact behaviour.
6. **`crates/ferrous-remote-dispatch-ffi/README.md`** documents host op arguments that do not
   match `JsonHost` (`itemId` vs `item_id`, `settings` vs `source`, `volumeDb` vs `mul`,
   `active` vs `on`, `eventData` vs `data`; `scenes` as `[{name, uuid}]`; `stats` as
   `{cpuUsage, …}`; `outputs` as `{streaming, recording, replay, virtualcam}`). Those are
   internal to the shell and invisible to a client; `ui-qt/remotebridge.cpp` follows the
   `JsonHost` names in `crates/ferrous-remote-dispatch/src/json_host.rs`.
