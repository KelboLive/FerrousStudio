# Ferrous Studio remote control: protocol reference

For authors of obs-websocket clients (Stream Deck plugins, Touch Portal, Streamer.bot and similar).
Everything here was read from the code at `acb5927`: the transport in `crates/ferrous-remote`, the
queue and limits in `crates/ferrous-remote-ffi`, the request handlers and events in
`crates/ferrous-remote-dispatch`, and the Qt host in `ui-qt/remotebridge.cpp`. A request type that is not
in the table in §4 is **not handled** and answers 204. Where this document says "Qt shell" it means the
host in `remotebridge.cpp`; the egui shell shares the transport and dispatcher but has its own host.

## 1. Connecting

| | |
| --- | --- |
| URL | `ws://127.0.0.1:4455` (default). **No `wss://`**, see §6. |
| Subprotocol | `obswebsocket.json` is echoed back **if you offer it**. MessagePack is not offered. |
| Port | setting `remote.port`; `0` lets the OS pick; the bound port is in the bridge status. |
| Bind address | `127.0.0.1` by default; `0.0.0.0` (every interface) only with `allow_network` **and** a password. |
| Clients | at most 8 at once. A ninth TCP connection is closed without a handshake. |
| Text only | binary frames are ignored; non-JSON text closes the socket with 4002. |

Handshake (obs-websocket 5.x, RPC version 1):

1. Server sends op 0 `Hello`: `{ obsWebSocketVersion: "5.5.0", rpcVersion: 1 }`, plus
   `authentication: { challenge, salt }` **only when a password is set**.
2. Client sends op 1 `Identify` within **10 s** (else close 4007). `rpcVersion` must be exactly `1`
   (else close **4010**; there is no negotiation down). With a password,
   `authentication = base64(sha256( base64(sha256(password + salt)) + challenge ))`; a wrong or missing
   value closes with **4009**. `eventSubscriptions` (a bitmask, §5) defaults to all bits (2047).
3. Server sends op 2 `Identified` `{ negotiatedRpcVersion: 1 }`. Op 3 `Reidentify` updates the
   subscription mask of an identified session; before Identify it closes with 4007.

Other close codes: **4002** message not JSON, **4004** unknown op code, **4007** any op other than
Identify before identifying. Requests are op 6 → op 7 response; batches are op 8 → op 9 (§3).

## 2. Request and response

A request is `{ op: 6, d: { requestType, requestId, requestData? } }`. The reply is op 7 with
`requestStatus: { result, code, comment? }` and `responseData` when there is data. `requestId` is echoed
as sent (`null` if you omitted it). A missing `requestType` answers code **203**.

### Status codes (all that this server produces)

| Code | Meaning here |
| --- | --- |
| 100 | success |
| 203 | missing `requestType` |
| **204** | **unknown request type**: not in §4. Comment: `<type> isn't supported by Ferrous Studio`. Never a transient condition. |
| **205** | **generic failure**: the host refused or failed (engine not running, scene missing in the host, a start that returned an engine error), a panic inside the handler, `app is shutting down`, or `request timed out` (10 s transport limit). The comment carries the host's text, cut to 1024 characters. Retrying is sensible only if the comment says the engine was not ready. |
| 300 | a required field is missing **or has the wrong type** (`missing field \`sceneName\``) |
| 400 | invalid field value (`inputVolumeMul` not finite; a settings change this input kind does not allow); also the whole request exceeds 256 KiB (`the request is too large`) |
| 500 | `Start*` while that output is already running. **Also** sent by the transport when the app does not answer in 5 s, when 64 calls are already pending (`the app is busy; try again`) or when remote control is stopping. Read the comment: the same number means two things. |
| 501 | `Stop*` while that output is not running |
| 506 | studio mode is off (see §4, the studio-mode rows) |
| 600 | named scene, scene item, source or audio input does not exist |

Codes 101-999 returned by a host operation are passed through unchanged; anything else becomes 205.
Requests are identified by **names**. The UUID forms (`sceneUuid`, `inputUuid`, …) are not read, so a
client that sends only a UUID gets 300.

## 3. Batches

Op 8 `{ requestId, haltOnFailure?, requests: [...] }` runs the requests **one after another** on the
connection's thread and replies with op 9 `{ requestId, results: [...] }`. `executionType` is ignored
(always serial). `haltOnFailure: true` stops at the first non-100. `Sleep` with `sleepMillis` (capped at
50,000) is handled by the server itself, **is not in the §4 list** and never appears in
`availableRequests`; it blocks that connection (events for it queue, up to 256) until it finishes.

## 4. Supported request types (36)

`GetVersion` reports exactly this list as `availableRequests`. Field names are case-sensitive.

| Request | Needs | Returns / notes |
| --- | --- | --- |
| `GetVersion` | | `obsVersion`, `obsWebSocketVersion`, `rpcVersion`, `availableRequests`, `supportedImageFormats` (empty), `platform`, `platformDescription` (`Ferrous Studio <version>`) |
| `GetStats` | | `activeFps`, `averageFrameRenderTime`, `renderSkippedFrames`, `outputSkippedFrames`, `outputTotalFrames`; the rest are zero (§7) |
| `GetSceneList` | | `currentProgramSceneName`, `currentPreviewSceneName` (null), `scenes[]` with `sceneName`, `sceneIndex`, `sceneUuid`; listed bottom-to-top as OBS does |
| `GetCurrentProgramScene` | | `sceneName`, `currentProgramSceneName`; 600 if no scenes |
| `SetCurrentProgramScene` | `sceneName` | 600 if unknown; 205 if the engine is not running |
| `GetCurrentPreviewScene` | | **506** in the Qt shell (studio mode is always off) |
| `SetCurrentPreviewScene` | `sceneName` | **506** in the Qt shell |
| `GetStudioModeEnabled` | | `studioModeEnabled: false` in the Qt shell |
| `SetStudioModeEnabled` | `studioModeEnabled` | `false` is a successful no-op; `true` answers **205** ("studio mode is not available in the Ferrous Qt shell") |
| `TriggerStudioModeTransition` | | **506** in the Qt shell |
| `GetSceneItemList` | `sceneName` | `sceneItems[]`: `sceneItemId`, `sceneItemIndex`, `sourceName`, `sceneItemEnabled`, `sceneItemLocked`, `inputKind`, `isGroup` (always false), `sourceType` |
| `GetSceneItemId` | `sceneName`, `sourceName` | `sceneItemId`; `searchOffset` is ignored (first match) |
| `GetSceneItemEnabled` | `sceneName`, `sceneItemId` (number) | `sceneItemEnabled` |
| `SetSceneItemEnabled` | `sceneName`, `sceneItemId`, `sceneItemEnabled` | |
| `GetInputList` | | the `desktop` and `mic` audio channels plus every non-scene source in every scene. Other audio channels are **not listed** but still answer the mute/volume requests by name |
| `GetInputSettings` | `inputName` | `inputSettings` is Ferrous's own source JSON, not OBS's schema; `inputKind` |
| `SetInputSettings` | `inputName`, `inputSettings` | only Text (`text`), Browser (`url`, `css`), Media (`local_file` or `input`, `looping`) and Image (`file`) sources; wrong-typed keys are ignored; other kinds 400 |
| `GetInputMute` / `SetInputMute` / `ToggleInputMute` | `inputName` (+ `inputMuted` for Set) | Toggle returns the muted state read back from the host |
| `GetInputVolume` | `inputName` | `inputVolumeMul`, `inputVolumeDb` (silence reports −100 dB) |
| `SetInputVolume` | `inputName` + `inputVolumeMul` **or** `inputVolumeDb` | `Mul` wins if both; `db` is converted as 10^(dB/20), so −100 dB is 1e-5, not 0 |
| `GetRecordStatus` | | `outputActive`, `outputPaused` (false), `outputTimecode`, `outputDuration` (ms), `outputBytes` (0) |
| `StartRecord` / `StopRecord` / `ToggleRecord` | | 500/501 per §2; `StopRecord` returns `outputPath` as it was before the stop; `ToggleRecord` returns the *requested* state `outputActive` |
| `GetStreamStatus` | | `outputActive`, `outputReconnecting`, timecode, duration, skipped/total frames, `outputBytes` (0), `outputCongestion` (0.0) |
| `StartStream` / `StopStream` / `ToggleStream` | | as record |
| `GetReplayBufferStatus` | | `outputActive` |
| `StartReplayBuffer` / `StopReplayBuffer` / `ToggleReplayBuffer` | | as record |
| `SaveReplayBuffer` | | 501 when the buffer is not running (any host failure here maps to 501) |
| `BroadcastCustomEvent` | `eventData` (object) | emits `CustomEvent` to subscribed clients; larger than 64 KiB or not an object → 205 |

**Starts and stops are queued.** `Start*`/`Stop*` answer 100 when the engine *accepted* the request, not
when the output is running. Poll the matching `Get*Status` or wait for the output event (§5).

Not handled (answer 204): virtual camera requests, transitions other than the studio trigger, filters,
transforms, media transport, scene-item order, screenshots, hotkey triggers, profile/collection requests.

## 5. Events

Op 5 `{ eventType, eventIntent, eventData }`. A client receives an event when its subscription mask has
the event's intent bit. Events are queued per client (256 deep); a client that does not read loses new
events silently. Nothing is sent before Identify.

| Intent | Bit | Value |
| --- | --- | --- |
| General | 0 | 1 |
| Scenes | 2 | 4 |
| Inputs | 3 | 8 |
| Transitions | 4 | 16 |
| Outputs | 6 | 64 |
| SceneItems | 7 | 128 |
| Ui | 10 | 1024 |
| All | 0-10 | 2047 |

Events the **Qt shell emits** (from a 30 Hz tick that diffs engine state, with a 250 ms snapshot cache, so
expect up to roughly 0.3 s of delay; the first observation after a (re)start emits nothing):

| Event | Intent | Data |
| --- | --- | --- |
| `CurrentProgramSceneChanged` | Scenes | `sceneName` |
| `RecordStateChanged` | Outputs | `outputActive`, `outputState`, `outputPath` |
| `StreamStateChanged` | Outputs | `outputActive`, `outputState` |
| `ReplayBufferStateChanged` | Outputs | `outputActive`, `outputState` |
| `VirtualcamStateChanged` | Outputs | `outputActive`, `outputState` |
| `StudioModeStateChanged` | Ui | `studioModeEnabled` (cannot fire in the Qt shell: studio mode is fixed off) |
| `CustomEvent` | General | whatever `BroadcastCustomEvent` was given |

`outputState` is only ever `OBS_WEBSOCKET_OUTPUT_STARTED` or `..._STOPPED`: **no `STARTING`, `STOPPING`,
`RECONNECTING` or `RECONNECTED` events are produced**, although `GetStreamStatus.outputReconnecting` does
report a reconnect. Within one tick the order is scene, record, stream, replay, virtual camera, studio.

The dispatcher can build `InputMuteStateChanged`, `InputVolumeChanged` and `ReplayBufferSaved`, but I found
no emit site for them in `remotebridge.cpp` or the dispatch FFI, so **do not rely on them**; read
`GetInputMute`/`GetInputVolume` after a change instead. No Transitions, SceneItems or SceneList events exist.

## 6. Authentication and network exposure

- **Default: loopback only**, password optional. Any program on the same PC (any user) can connect when
  no password is set.
- **`allow_network`** listens on `0.0.0.0`. It **requires a password**: the engine refuses to start without
  one, and the Qt settings refuse to turn it on without one, and refuse to clear the password while it is on.
- The password is never sent: it is a salted SHA-256 challenge-response (§1). The comparison is constant
  time. The password is not logged by the transport.
- **There is no TLS.** The server speaks `ws://` only; there is no `wss://` option. Over a network the
  challenge-response protects the password but **not the session**: requests, responses and events can be
  read, and an attacker on the path can act after you authenticate. Treat `allow_network` as LAN-only, or
  carry it over a VPN/SSH tunnel; a TLS-terminating proxy in front would need the client to speak `wss://`.
  (The tunnel/proxy advice is a recommendation, not something Ferrous provides.)

## 7. Answers that are not facts

Fields a client must not trust or display as measurements:

| Where | What it says | Truth |
| --- | --- | --- |
| `GetVersion.obsVersion` | `30.2.0` | constant; Ferrous is not OBS. `obsWebSocketVersion` `5.5.0` is the protocol it implements |
| `GetVersion.platformDescription` | `Ferrous Studio <v>` | the Qt shell reports `0.2.0` if its application version is unset |
| `sceneUuid` | `ferrous-scene-<index>` | **synthetic and positional**: it changes when scenes are reordered or removed; there are no input or scene-item UUIDs |
| `GetStats` `renderTotalFrames`, `cpuUsage`, `memoryUsage`, `availableDiskSpace`, `webSocketSession*Messages` | `0` | not measured |
| `outputBytes`, `outputCongestion`, `outputPaused` | `0`, `0.0`, `false` | not measured / not supported |
| `outputTimecode` | `HH:MM:SS.000` | whole seconds; use `outputDuration` (ms) for more |
| `Start*`/`Stop*` reply 100 | "it worked" | "it was queued"; the state may still change or fail |
| `ToggleRecord/Stream/ReplayBuffer` `outputActive` | new state | the **requested** state, not confirmed |
| `isGroup` | `false` | groups do not exist |
| studio-mode requests | `GetStudioModeEnabled` false | true for the Qt shell; there is no preview/program pair |
| `currentPreviewSceneName` | `null` | studio mode off |
| `inputVolumeDb` at 0 | −100 | OBS reports −inf; Ferrous reports −100 |
| `500` status | "output running" | can also mean timeout, overload or shutdown (§2) |
