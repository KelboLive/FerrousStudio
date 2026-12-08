# System tray (classic app)

Status: implemented in `app/src/tray.rs` (code + pure-logic unit tests). **The tray itself is
manual-only**: a unit test cannot click a notification icon, so the visual/behaviour checklist at
the end is the verification.

## What it does

One notification-area icon for `ferrous.exe`, created at startup and removed on exit
(`Shell_NotifyIconW`: `NIM_ADD` → `NIM_MODIFY` on state changes → `NIM_DELETE`).

| Input | Action |
|---|---|
| Left click | restore the window (and raise it) |
| Double click | restore the window (and raise it) |
| Right click | the context menu at the cursor |
| Close button | hide to the tray **only when the setting is on**, otherwise quit as before |

Menu, top to bottom:

- **Show Ferrous Studio** / **Hide Ferrous Studio** (reflects whether the window is hidden)
- **Start/Stop recording**
- **Start/Stop streaming**
- **Start/Stop replay buffer**
- **Close to tray** (checkable)
- **Quit Ferrous Studio**

Every Start/Stop entry runs the existing `ferrous_core::HotkeyAction` through
`FerrousApp::perform` (`ToggleRecording`, `ToggleStreaming`, `ToggleReplayBuffer`) — the tray adds no
second command path. Show/Hide, the setting and Quit are shell actions.

The tooltip says what is happening: `Idle`, `Recording 00:03:12`, `Live 00:10:00`, `Replay buffer
on`, or a ` · `-joined combination (`Recording 00:03:12 · Live 00:10:00`). It updates at most once a
second; while hidden, that is the only timer (below).

No balloon notifications. The tooltip and the menu already report state, and a balloon on
close-to-tray would fire every time the user does exactly what they configured.

## The setting and its key

**Close to tray** is off by default and persisted as eframe's app storage key
`tray.close_to_tray` (`"true"`/`"false"`), in the same persistence file eframe already uses for
panel sizes. It is read in `ShellApp::new` from `CreationContext::storage` and written in
`ShellApp::save` (eframe calls it every 10 s via `auto_save_interval` and on exit).

Why not `ferrous_core::settings::UiSettings`: that is where it belongs for parity with the Qt shell
(`close_to_tray`, `#[serde(default)]`, next to `preview_enabled`/`simple_mode`). This task's lanes
hold `crates/**`, so the field could not be added; moving the key is a one-line change in
`crates/ferrous-core/src/settings.rs` plus swapping the two storage calls for
`inner.settings.ui.close_to_tray`. The key name and default are already the ones that move would use.

## Where the Win32 message pump goes

`Shell_NotifyIconW` needs a window to receive its callback. The classic app's window is created by
eframe/winit and winit does not expose unknown messages to the app, so:

1. `ShellApp::new` (built from the `AppCreator` in `app/src/main.rs`) takes the main window's HWND
   from `CreationContext::window_handle()` (`raw-window-handle`'s `RawWindowHandle::Win32`).
2. `Tray::new` subclasses that window **once** with
   `SetWindowLongPtrW(hwnd, GWLP_WNDPROC, tray_window_proc)`, keeping the previous procedure.
3. `tray_window_proc` handles `WM_APP + 1` (the tray callback), pushes a `TrayEvent` into a
   `Mutex<Vec<_>>`, calls `egui::Context::request_repaint()` and returns 0. It forwards every other
   message to winit's procedure with `CallWindowProcW`, so the app's own input, DPI and paint paths
   are untouched. It also forwards `WM_SETTINGCHANGE`/`WM_DISPLAYCHANGE` and additionally queues a
   `DisplayChanged` (icon re-size), and re-adds the icon on the `TaskbarCreated` broadcast after an
   Explorer restart.
4. **The pump is eframe/winit's existing message loop.** There is no `PeekMessage`/`GetMessage`
   loop, no thread, no polling. The queue is drained in `eframe::App::logic` on `ShellApp`:
   ```rust
   fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
       self.inner.logic(ctx, frame);
       self.handle_close(ctx);   // CancelClose + hide, or let eframe close
       self.pump_tray(ctx);      // drain TrayEvent, open the menu, perform actions
       // one follow-up SetForegroundWindow after a restore
   }
   ```
   `logic`, not `raw_input`/`WindowEvent` and not `ui`, because:
   - eframe runs `logic` before every `ui` pass **and** while the window is hidden, minimized or
     occluded (`update_logic_only`), which is exactly when the tray is the only way back;
   - actions need `&mut FerrousApp` (`perform`), which only an `App` hook can give;
   - `raw_input` is only a filter over egui input and has no viewport commands / app access.
5. **Cost when idle:** one empty `Mutex` drain in `logic` per frame the app was already drawing; the
   subsystem never asks for a repaint on its own. While hidden *and* recording/streaming/replay it
   asks for one `logic` pass a second so the tooltip's timecode advances — no UI pass, no paint.
   Hidden and idle asks for nothing.

This wrapper is why `app/src/app.rs` is untouched: `ShellApp` implements `eframe::App` and delegates
`ui`, `save`, `auto_save_interval` and `on_exit` to `FerrousApp`.

Exact hook lines at the time of writing (they move as other lanes edit the files; the functions are
the stable part):

- `app/src/main.rs:40` — `#[cfg(windows)] mod tray;`
- `app/src/main.rs:99-104` — `let app = app::FerrousApp::new(cc);` … `let app =
  tray::ShellApp::new(cc, app);` in the `AppCreator`.
- `app/src/tray.rs:97` — `WM_TRAY_CALLBACK = WM_APP + 1`.
- `app/src/tray.rs:563` — `SetWindowLongPtrW(hwnd, GWLP_WNDPROC, tray_window_proc …)`.
- `app/src/tray.rs:949` — `impl eframe::App for ShellApp { fn logic(…) }` (the pump).
- `app/src/tray.rs:898` — `handle_close` (`CancelClose` + `Visible(false)`).
- `eframe/src/native/wgpu_integration.rs:716-726` — the `!show_ui` branch that runs
  `update_logic_only` for an invisible window (and `:686-703` computes `show_ui` from
  `viewport.info.visible()`); `eframe/src/native/epi_integration.rs:401-407` — the hidden-path
  `CancelClose` check (the visible path is at `:366-371`).
- `app/src/app.rs` — `FerrousApp::ui` → `tick` → `hotkeys.poll_with_release()` (currently
  `app/src/app.rs:1011`), the drain that does not run while hidden.

## Close to tray, and what keeps running while hidden

The close hook is `ShellApp::logic` → `handle_close`:

```rust
if self.quitting || !ctx.input(|i| i.viewport().close_requested()) { return; }
if close_action(self.close_to_tray && self.tray.is_some(), true) == CloseAction::Hide {
    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
    self.hide(ctx);                       // ViewportCommand::Visible(false)
}
```

eframe checks `CancelClose` in the same pass, for the visible path (`epi_integration.rs` `update` →
`handle_close_request`) and the hidden/minimized path (`update_logic_only`). `close_action(setting,
is_shell)` is pure and unit-tested: only the root shell window hides; a future child viewport always
closes. **Quit** sets `quitting = true` and sends `ViewportCommand::Close`, so eframe saves settings
and runs `on_exit` normally.

Restoring: `Visible(true)` + `Focus`, then a `SetForegroundWindow` on the next pass (the window must
be visible before the OS will raise it). The icon's last position is preserved by winit.

While hidden:

- **Recording, streaming and the replay buffer keep running.** They are engine threads, independent
  of the UI; the menu and tooltip report their live state, and the one-second `logic` timer keeps
  the tooltip's timecode current.
- **Global hotkeys are not observed.** The app drains its hotkey channel in
  `FerrousApp::ui` → `tick` (`hotkeys.poll_with_release()` in `app/src/app.rs`, currently around
  line 1011), and eframe does not run `ui` for a hidden/minimized/occluded window — only `logic`.
  This is already true of a minimized window; the fix belongs in `app.rs` (move that drain into
  `App::logic`, e.g. a `pub(crate) fn pump_hotkeys` called from a new `fn logic`). The tray lane
  cannot edit `app.rs` (owned by the canvas drag/handles lane); this is called out as a manual
  follow-up rather than hidden.
- The preview's own idle/occluded handling is app.rs's: `sync_preview_config` runs in `ui`, so while
  hidden the last preview config stands. Verify hidden idle GPU (checklist below); if it is not
  flat, the follow-up is to include "viewport invisible" in `FerrousApp::window_hidden` next to
  `minimized`/`occluded`.

## DPI: the icon is sized for the notification area, not the window

The tray lives on the main taskbar, which may be on a different monitor/scale than the app window, so
the icon is **not** sized from the window's DPI:

```text
dpi  = GetDpiForWindow(FindWindowW("Shell_TrayWnd"))   // fallback GetDpiForSystem()
size = GetSystemMetricsForDpi(SM_CXSMICON, dpi)        // 16 at 96 dpi, 20 at 120, 24 at 144, ...
       // fallback: round(16 * dpi / 96), clamped to 16..64
```

The embedded 128x128 RGBA icon (`brand::window_icon`) is box-filtered to that square (alpha-weighted
averaging keeps the rounded corners; no GPU or image-crate work), copied into a top-down 32-bpp DIB as
straight-alpha BGRA, and turned into an `HICON` with `CreateIconIndirect` (1-bpp mask all clear;
Windows uses the alpha channel). `CreateIconIndirect` treats the DIB as straight alpha — verified
separately by drawing a 50 %-alpha red icon, which comes out premultiplied (R=128) — so the icon's
transparent corners stay clean. The icon is re-rendered and `NIM_MODIFY`d only when the computed size
changes: `WM_SETTINGCHANGE`/`WM_DISPLAYCHANGE` (scale/primary-display changes) and every restore. A
window `WM_DPICHANGED` is forwarded to winit but does not resize the tray icon, because the taskbar
did not move.

If `Shell_NotifyIconW(NIM_ADD)` fails (a shell-less session, a policy block), the app logs a warning,
the wrapper keeps no tray, and **close-to-tray is disarmed** (`close_action` is only armed with a live
icon) so the window can never be hidden with no way back.

## Tests (pure logic, run by `cargo test -p ferrous`)

`app/src/tray.rs` unit tests cover:

- menu command → `HotkeyAction` mapping (and that Show/Hide/Close-to-tray/Quit invent none);
- live labels (`Start recording` ↔ `Stop recording`, `Show` ↔ `Hide`, replay);
- the checkable Close-to-tray state round-trip and that only that entry is ever checked;
- `close_action(setting, is_shell)` for all four combinations;
- the persisted key (`tray.close_to_tray`), default off, only affirmative values on;
- menu id round-trip (Show/Hide share id 1 and are resolved from the state);
- tooltip composition and timecodes;
- the icon downscale (4×4 → 2×2 averaging) and the DPI size fallback.

**Manual only** (needs the real shell; no app launch from this lane):

1. Start the app: one icon with the Ferrous mark, tooltip `Idle`.
2. Right click: the menu order above, **Close to tray** unchecked by default.
3. Start recording (from the menu): the icon's tooltip becomes `Recording 00:00:0x`; the entry
   becomes **Stop recording**. Same for streaming/replay.
4. Tick **Close to tray**, close the window: it disappears from the taskbar and screen but the icon
   remains; the tooltip keeps counting if recording/streaming.
5. Left click and double click: the window returns and is raised, with its previous size/position;
   minimize it first and click the icon to confirm the un-minimize path.
6. Right click while hidden: **Show Ferrous Studio** restores; **Quit** exits (check the process is
   gone and settings were saved).
7. Untick **Close to tray** (or restart with it off) and close: the app exits normally.
8. Icon sharpness at 100 %, 125 %, 150 %, 200 % (taskbar on the primary; move the app to another
   monitor and confirm the icon size follows the taskbar, not the app).
9. Kill/restart Explorer (`taskkill /f /im explorer.exe` + start it): the icon returns
   (`TaskbarCreated`).
10. **Hidden idle GPU** (`tools/idle-probe.ps1` or `FERROUS_GPU_STATS=1`): a hidden window with
    nothing recording should stay flat; see the preview note above if it does not.
11. **Hotkeys while hidden**: press a bound global hotkey with the window hidden in the tray. Today it
    is not observed (see above); this is the expected known limitation of this lane, not a bug in
    the tray.

## Files

- `app/src/tray.rs` (new): the icon, menu, subclass, pump, `ShellApp` wrapper, tests.
- `app/src/main.rs`: `#[cfg(windows)] mod tray;` and the `AppCreator` wraps `FerrousApp` in
  `tray::ShellApp` — the only two hunks.
- `app/Cargo.toml`: `raw-window-handle` (Windows target) and the `Win32_UI_Shell` /
  `Win32_UI_HiDpi` features on the existing `windows` dependency.
