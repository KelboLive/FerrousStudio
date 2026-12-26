# Remote control

Stream Deck, Touch Portal, Streamer.bot, TikFinity and other tools made for OBS can control Ferrous Studio. It speaks the
same language they already use: **obs-websocket 5**.

## Turning it on

1. Open **Settings → Advanced** and turn on **Let apps control Ferrous Studio**.
2. In the other app, choose OBS (WebSocket 5) and use the address `127.0.0.1` and port `4455`.
3. If the other app is on another PC, also turn on **Also from other PCs** and set a **password**. Use this PC's address
   instead of `127.0.0.1`.

The connection isn't encrypted, so only open it to a network you trust. Anyone with the password can start and stop your
stream.

## What it can do

| Area | Requests |
|---|---|
| General | `GetVersion`, `GetStats`, `BroadcastCustomEvent` |
| Scenes | `GetSceneList`, `GetCurrentProgramScene`, `SetCurrentProgramScene` |
| Studio Mode | `GetStudioModeEnabled`, `SetStudioModeEnabled`, `GetCurrentPreviewScene`, `SetCurrentPreviewScene`, `TriggerStudioModeTransition` |
| Sources in a scene | `GetSceneItemList`, `GetSceneItemId`, `GetSceneItemEnabled`, `SetSceneItemEnabled` |
| Sound and sources | `GetInputList`, `GetInputMute`, `SetInputMute`, `ToggleInputMute`, `GetInputVolume`, `SetInputVolume`, `GetInputSettings`, `SetInputSettings` |
| Streaming | `GetStreamStatus`, `StartStream`, `StopStream`, `ToggleStream` |
| Recording | `GetRecordStatus`, `StartRecord`, `StopRecord`, `ToggleRecord` |
| Replay buffer | `GetReplayBufferStatus`, `StartReplayBuffer`, `StopReplayBuffer`, `ToggleReplayBuffer`, `SaveReplayBuffer` |

Anything else gets the standard "unknown request" answer. Buttons for filters, moving sources, the virtual camera or media
playback won't do anything yet.

## For developers

The protocol lives in `crates/ferrous-remote`, and what each request does is in `app/src/remote.rs`, where `REQUESTS` is
the list `GetVersion` reports. The protocol itself is described by
[obs-websocket](https://github.com/obsproject/obs-websocket/blob/master/docs/generated/protocol.md).
