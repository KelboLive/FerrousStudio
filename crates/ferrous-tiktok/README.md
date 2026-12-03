# ferrous-tiktok

TikTok LIVE stream keys for Ferrous Studio via the Streamlabs API. GPL-3.0 (derived from
Loukious/StreamLabsTikTokStreamKeyGenerator). The user's account needs Streamlabs TikTok LIVE access.

```toml
ferrous-tiktok = { path = "../ferrous-tiktok", features = ["egui", "keyring-store", "live"] }
```

## Features

| Feature | Default | What it adds |
| --- | --- | --- |
| `egui` | yes | The ready-made egui dock (`TikTokDock`, `LiveChat`, `PanelHost`). |
| `live` | no | The public room feed: chat, gifts, likes, follows, shares, viewers. |
| `keyring-store` | no | `KeyringStore` (Windows Credential Manager, etc.). |

The headless service (`TikTokService`, `ServiceEvent`, `Command`) is available with **no features at
all**. `--no-default-features --features live` builds the whole service + room feed without egui.

## Headless service (the Qt bridge API)

`TikTokService` is the UI-agnostic state machine: sign-in, room title/category, go/end live, category
search, errors, and (with `live`) the room feed and counters. It has no egui types and no UI-thread
assumptions.

```rust
use std::sync::Arc;
use ferrous_tiktok::{
    Command, DockConfig, DockSettings, MemoryStore, ServiceEvent, TikTokService, TokenStore,
};

let store: Arc<dyn TokenStore> = Arc::new(MemoryStore::default());
let service = TikTokService::new_with_notify(
    rt.handle().clone(),          // caller-owned Tokio runtime (must outlive the service)
    store,
    DockSettings::default(),
    DockConfig::default(),
    Arc::new(move || wake_qt_gui()), // optional; called after events are queued
);

// Commands are non-blocking except Shutdown.
service.execute(Command::SetTitle("Tonight's build".into()));
service.execute(Command::SetCategory { name: "Software".into(), id: "42".into() });
service.execute(Command::ConnectChat("kelbolive".into()));
service.go_live();
service.shutdown();               // call from a non-async thread

// On the GUI thread: drain events, then render from the snapshot.
for event in service.poll_events(256) {
    match event {
        ServiceEvent::LoginUrl(url) => open_browser(&url),
        ServiceEvent::Categories { query, result } => show_categories(&query, result),
        ServiceEvent::LiveStarted { credentials, room_id } => {
            set_custom_rtmp(&credentials.server, &credentials.key);
            remember_room(&room_id);
        }
        ServiceEvent::LiveStartFailed { error } => show_error(error),
        ServiceEvent::StartCancelled => clear_pending(),
        ServiceEvent::LiveEnded { error } => clear_room(error),
        ServiceEvent::Recovered { ended_orphan } => note_recovered(ended_orphan),
        ServiceEvent::State(snapshot) => render(snapshot),
        ServiceEvent::Room(room_event) => append_feed(room_event),
    }
}
let snapshot = service.snapshot();
// Also available once: `service.take_start_result()` -> Option<Result<RtmpCredentials>>.
```

Threading / runtime rules:

* The service is `Send + Sync`; commands may be called from any thread. It never assumes a UI
  thread and never creates a runtime — pass a `tokio::runtime::Handle` whose runtime stays alive.
* `poll_events` is the single consumer side of a bounded queue (1024). A stalled consumer loses new
  events; the count is reported in `ServiceSnapshot::dropped_events`.
* `end_blocking_within` / `shutdown` block and must not be called from inside a Tokio runtime. Use
  `stream_stopped` for the normal async path.
* Call `shutdown` before dropping the service to close the Streamlabs room. Dropping the handle
  aborts the chat poll/login tasks only.

### Event shapes

| Event | Payload |
| --- | --- |
| `State` | `ServiceSnapshot { account, status, settings, start_pending, categories, dropped_events, chat }` |
| `LoginUrl` | `String` URL to open in the browser |
| `Categories` | `{ query: String, result: Result<Vec<Category>, String> }` |
| `LiveStarted` | `{ credentials: RtmpCredentials { server, key }, room_id: String }` |
| `LiveStartFailed` | `{ error: String }` |
| `StartCancelled` | no payload |
| `LiveEnded` | `{ error: Option<String> }` |
| `Recovered` | `{ ended_orphan: bool }` |
| `Room` (`live`) | `live::Event`: `Connected`, `Waiting`, `Reconnecting`, `Blocked`, `Error`, `Chat`, `Gift`, `Like`, `Join`, `Follow`, `Share`, `Viewers`, `LiveEnded` |

`AccountState` is `SignedOut | SigningIn { url } | Checking | Ready(AccountInfo) | Failed(String) |
Expired`. `LiveStatus` is `Idle | Starting | Live | Ending | Error(String)`. With `live`,
`ServiceSnapshot::chat` carries `ChatStatus`, the watched account, aggregate `ChatStats` (viewers,
peak, likes, follows, shares, diamonds, gifts) and `live_since`.

## Integration (egui dock)

```rust
let mut dock = TikTokDock::new(ctx.clone(), rt_handle, store,
                               saved_settings, DockConfig { session_file: Some(data_dir.join("tiktok.session")), ..Default::default() });

// inside your dock/tile body, every frame:
dock.ui(ui, &PanelHost { streaming, stream_connected, chat_connected, live_since });

// Start Streaming pressed:
if dock.tiktok_enabled() { dock.request_start(); /* hold the output back */ }
// every frame while waiting:
if let Some(res) = dock.poll_start() {
    match res { Ok(c) => { set_custom_rtmp(&c.server, &c.key); start_output(); }
                Err(e) => show_error(e) }
}
// output stopped OR failed to connect:
dock.stream_stopped();
// app exit, from a non-async thread:
dock.end_blocking();
// persist dock.settings() (serde) with the rest of Ferrous' settings.
```

Without egui, use the `TikTokService` above (or `TikTokLive` + the `RtmpHost` trait directly).
Crash recovery: pass a `session_file`; a room left open by a crash is ended automatically on the
next launch (only the room id is stored).

`cargo test` covers the default egui build; `cargo test --no-default-features --features live` proves
the service and room feed run without the UI.

