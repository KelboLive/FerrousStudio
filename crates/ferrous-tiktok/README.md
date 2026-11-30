# ferrous-tiktok

TikTok LIVE stream keys for Ferrous Studio via the Streamlabs API. GPL-3.0 (derived from
Loukious/StreamLabsTikTokStreamKeyGenerator). The user's account needs Streamlabs TikTok LIVE access.

```toml
ferrous-tiktok = { path = "../ferrous-tiktok", features = ["egui", "keyring-store"] }
```

## Integration (egui dock)

```rust
let mut dock = TikTokDock::new(ctx.clone(), rt_handle, Arc::new(KeyringStore::new("ferrous","tiktok")?),
                               saved_settings, DockConfig { session_file: Some(data_dir.join("tiktok.session")), ..Default::default() });

// inside your dock/tile body, every frame:
dock.ui(ui);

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

Without egui, use `TikTokLive` + the `RtmpHost` trait directly. Crash recovery: pass a `session_file`;
a room left open by a crash is ended automatically on the next launch (only the room id is stored).

`cargo test --features egui` runs everything against mocked Streamlabs endpoints.
