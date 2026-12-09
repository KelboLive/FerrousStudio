# ferrous-webdock

> **The Qt host this crate was written for was removed on 2026-12-09.** The live browser path is
> `app/src/webdock.rs`; this crate and its ABI remain as the documented alternative and are not built
> into the classic app.

The production browser-dock host for the Qt shell: a Rust C ABI over **wry 0.58.2 / WebView2**,
parenting the page to a caller-provided HWND. It replaces the raw C++ WebView2 host in
`ui-qt/webviewhost.cpp` eventually (`docs/QT-DECISIONS.md`, "Browser docks: keep `wry`").

The DLL is `ferrous_webdock.dll`; the header is [`include/ferrous_webdock.h`](include/ferrous_webdock.h).
There are no Qt types in the ABI. The caller owns the Qt top-level; the crate owns the WebView2
controller, the profile environment and the child window.

## Build

From the repository root:

```powershell
cargo build -p ferrous-webdock --release
```

Outputs (MSVC, `x86_64-pc-windows-msvc`):

| File | Purpose |
|---|---|
| `target/release/ferrous_webdock.dll` | The DLL the Qt shell loads or links |
| `target/release/ferrous_webdock.dll.lib` | Import library for link-time loading |
| `target/release/ferrous_webdock.lib` | Static library (`staticlib` crate type) |
| `target/release/libferrous_webdock.rlib` | Rust library for tests |

`wry` links the **static** WebView2 loader (`WebView2LoaderStatic.lib`), so no
`WebView2Loader.dll` is staged. A `dumpbin /DEPENDENTS target/release/ferrous_webdock.dll` shows
only Windows system DLLs. The Microsoft Edge **WebView2 Runtime** (Evergreen) is still required at
run time, exactly like the egui shell. `wry = "=0.58.2"` is pinned: the HWND plumbing and the
`WRY_WEBVIEW` container class are implementation details this ABI relies on.

## Regenerate the header

`cbindgen` 0.29 generated the committed header; it is checked in so the shell builds without a
Rust toolchain.

```powershell
# once, if cbindgen is not on PATH:
cargo install cbindgen --locked

cd crates/ferrous-webdock
cbindgen --config cbindgen.toml --crate ferrous-webdock --output include/ferrous_webdock.h
```

`build.rs` compiles `tests/header/abi.c` and `tests/header/abi.cpp` with `/W4 /WX` (and `/EHsc`
for C++) on every build, so a stale or malformed header fails `cargo test`/`cargo build`.
To reproduce the check by hand:

```bat
call "C:\Program Files\Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvars64.bat"
cl /nologo /TC /W4 /WX /I include /c tests\header\abi.c /Fo%TEMP%\ferrous_webdock_abi_c.obj
cl /nologo /TP /W4 /WX /EHsc /I include /c tests\header\abi.cpp /Fo%TEMP%\ferrous_webdock_abi_cpp.obj
```

## Threading and lifecycle (read this first)

**Every entry point must run on the Qt GUI thread** — the thread that created the parent HWND.
`wry::WebView` is not `Send`, WebView2 requires an STA apartment and a running message pump, and
the internal event queue is a plain `RefCell`. Do not create the dock on an engine or capture
worker.

- `ferrous_webdock_create` calls `CoInitializeEx(COINIT_APARTMENTTHREADED)` (nested initialisation
  is fine when Qt already did it) and pumps messages while WebView2 creates the environment and
  controller. Budget ~0.2–0.5 s on a warm profile, ~0.5 s cold. Create lazily, when the Browser
  dock is first shown.
- `ferrous_webdock_destroy` closes the controller, destroys the child HWND and balances
  `CoUninitialize`. Call it **before Qt destroys the top-level window**. Destroying from another
  thread is refused and leaks the handle rather than tearing down COM in the wrong apartment.
- Poll from a 60 Hz `QTimer`. `ferrous_webdock_poll_event` never blocks; it also applies deferred
  visibility, samples the Win32 focus bridge and checks the browser surface.
- The child is a native `WS_CHILD` of the Qt top-level. Add `WS_CLIPCHILDREN` to the top-level so
  Qt does not paint over it (the current `webviewhost.cpp` already does this).

## API

```c
typedef struct FerrousWebdock FerrousWebdock;   /* opaque */

FerrousWebdock *ferrous_webdock_create(ptrdiff_t parent_hwnd, const char *url,
                                       const char *profile_dir, uint32_t background_rgb);

void      ferrous_webdock_destroy(FerrousWebdock *handle);
ptrdiff_t ferrous_webdock_hwnd(const FerrousWebdock *handle);

FerrousWebdockCode ferrous_webdock_set_bounds(FerrousWebdock *handle, int32_t x, int32_t y,
                                              int32_t width, int32_t height, double dpr);
FerrousWebdockCode ferrous_webdock_set_visible(FerrousWebdock *handle, bool visible);

FerrousWebdockCode ferrous_webdock_focus(FerrousWebdock *handle);
FerrousWebdockCode ferrous_webdock_clear_focus(FerrousWebdock *handle);

FerrousWebdockCode ferrous_webdock_load_url(FerrousWebdock *handle, const char *url);
FerrousWebdockCode ferrous_webdock_reload(FerrousWebdock *handle);
FerrousWebdockCode ferrous_webdock_go_back(FerrousWebdock *handle);
FerrousWebdockCode ferrous_webdock_go_forward(FerrousWebdock *handle);
FerrousWebdockCode ferrous_webdock_can_go_back(FerrousWebdock *handle);     /* 1/0 */
FerrousWebdockCode ferrous_webdock_can_go_forward(FerrousWebdock *handle);  /* 1/0 */

FerrousWebdockCode ferrous_webdock_poll_event(FerrousWebdock *handle,
                                              FerrousWebdockEvent *events, uint32_t max);
void               ferrous_webdock_event_free(FerrousWebdockEvent *event);
void               ferrous_webdock_string_free(char *text);

uint32_t ferrous_webdock_abi_version(void);
int32_t  ferrous_webdock_last_error(char *out, size_t cap);
```

Codes: `FERROUS_WEBDOCK_OK` 0, `_E_INVALID` -1, `_E_FAILED` -4, `_E_PANIC` -5,
`_E_UNSUPPORTED` -6, `_E_AGAIN` -8.

`ferrous_webdock_create`:

- `parent_hwnd` is `QQuickWindow::winId()` (or a host child) as a pointer-sized signed integer.
  `winId()` is a `WId` (`quintptr`); cast it. The parent must be a live `IsWindow` HWND.
- `url` may be null/empty to create the dock without navigating.
- `profile_dir` is required. Use one folder for all docks (`QStandardPaths::AppConfigLocation` +
  `/webview`) so sign-ins persist. The crate creates the directory if needed.
- `background_rgb` is `0xRRGGBB`; alpha is forced to 255. `DefaultBackgroundColor` does **not**
  prevent the white flash (measured in `qt-webview-spike/README.md`), which is why the child is
  hidden until first paint.

`ferrous_webdock_hwnd` returns the `WRY_WEBVIEW` container child. Apply `SetWindowRgn` there for
rounded corners; its client origin is the dock's upper-left. Nested Chrome windows are children of
this host, so the parent region clips them too. The function returns 0 if a future wry version
changes the container class; clipping is then unavailable but the page still works.

`ferrous_webdock_set_bounds` takes **physical pixels relative to the parent client area**.
`dpr` must be finite and positive; it is validated for the shell, while the rectangle is applied
verbatim because it is already physical. WebView2 derives its CSS rasterization scale from the
parent HWND's monitor DPI, which Qt keeps in sync. Call it from the QML item's geometry signals
**and** a 16 ms watchdog: a SplitView drag moves the item without a window resize.

`ferrous_webdock_set_visible`:

- Hiding is immediate.
- Showing before the first `NavigationCompleted` is remembered but returns
  `FERROUS_WEBDOCK_E_AGAIN`; the child stays hidden.
- After the first completion the crate waits a paint delay (default **180 ms**, override with
  `FERROUS_WEBDOCK_SHOW_DELAY_MS`) before showing, because WebView2 paints the host white for
  ~120–180 ms after navigation. A show requested inside the delay returns `OK` and is applied by a
  later poll.

## Events

`ferrous_webdock_poll_event` drains up to `max` initialised structs and returns the count, 0, or a
negative code. Free each written event with `ferrous_webdock_event_free`.

```c
typedef struct FerrousWebdockEvent {
    uint32_t struct_size;   /* 0 or sizeof on input; sizeof on output */
    uint32_t kind;          /* FERROUS_WEBDOCK_EV_* */
    uint32_t flags;         /* reserved, 0 */
    int32_t  status;        /* 0, or an error/dropped count */
    char    *url;           /* Rust-owned, may be null */
    char    *text;          /* Rust-owned, may be null */
} FerrousWebdockEvent;
```

| Kind | Value | `url` | `text` | Notes |
|---|---|---|---|---|
| `FERROUS_WEBDOCK_EV_NAV_STARTED` | 1 | target | — | `ContentLoading` |
| `FERROUS_WEBDOCK_EV_NAV_COMPLETED` | 2 | final | — | main document finished |
| `FERROUS_WEBDOCK_EV_TITLE_CHANGED` | 3 | current | title | deduplicated |
| `FERROUS_WEBDOCK_EV_URL_CHANGED` | 4 | new URL | — | loads only, not SPA/hash changes |
| `FERROUS_WEBDOCK_EV_FOCUS_GAINED` | 5 | — | — | OS focus entered the child |
| `FERROUS_WEBDOCK_EV_FOCUS_LOST` | 6 | — | — | OS focus left the child |
| `FERROUS_WEBDOCK_EV_NEW_WINDOW` | 7 | requested | size/position | request was **denied**; report only |
| `FERROUS_WEBDOCK_EV_PROCESS_FAILED` | 8 | — | diagnosis | browser surface disappeared |
| `FERROUS_WEBDOCK_EV_EVENTS_DROPPED` | 9 | — | — | `status` = dropped count |

The queue holds 256 events; overflow drops the oldest and reports one coalesced warning before
the remaining events. A 60 Hz poll keeps it empty.

**New windows are never opened by the crate.** `window.open`/`target=_blank` is answered with
`Deny`; the event carries the requested address. The shell decides whether to load it in the same
dock, open another dock, or hand it to the external browser (the egui shell's
`is_sign_in_popup`/`open_external` policy is the reference).

**Focus** is sampled on the Win32 side because wry 0.58 does not expose WebView2 `GotFocus`.
Two transitions between polls collapse to the final state. Qt and Win32 keep independent focus:
use the two bridge calls plus the events, as the spike documents.

**Process failure** is best-effort: after the first navigation, the crate checks twice per second
whether the `Chrome_*` browser-host child under `ferrous_webdock_hwnd` still exists. wry does not
expose `ICoreWebView2::add_ProcessFailed`, so this detects a dead browser surface rather than
delivering WebView2's detailed failure reason. On this event, destroy and recreate the dock.

## Qt integration recipe

The current `ui-qt/webviewhost.cpp` is the raw C++ WebView2 version of this; the steps below are
the same lifecycle with the COM code replaced by the ABI.

### 1. Load the DLL

Link-time (preferred once `ui-qt` is migrated):

```cmake
add_library(ferrous_webdock SHARED IMPORTED)
set_target_properties(ferrous_webdock PROPERTIES
    IMPORTED_LOCATION "${FERROUS_WEBDOCK_DLL}"
    IMPORTED_IMPLIB   "${FERROUS_WEBDOCK_DLL}.lib")
target_link_libraries(ferrous_qt PRIVATE ferrous_webdock)
```

Or resolve the symbols with `QLibrary` if the browser stays optional (same pattern as
`EngineBridge`). Include `ferrous_webdock.h`; never include WebView2 headers.

### 2. Create on the GUI thread, lazily

```cpp
// keep the QObject/property surface from webviewhost.h; this replaces the COM members
FerrousWebdock *m_handle = nullptr;

void WebViewHost::ensureStarted()
{
    if (m_handle || !m_window || !m_dockItem) return;

    const QByteArray profile = m_userDataDir.toUtf8();      // one folder for all docks
    const QByteArray startUrl = m_url.toUtf8();
    m_handle = ferrous_webdock_create(
        static_cast<ptrdiff_t>(m_rootWindow->winId()),
        startUrl.isEmpty() ? nullptr : startUrl.constData(),
        profile.constData(), 0x14151A);
    if (!m_handle) {
        char message[512];
        ferrous_webdock_last_error(message, sizeof message);
        setStatus(QString::fromUtf8(message));
        return;
    }
    m_trackTimer.start();           // 16 ms watchdog, as today
    updateGeometry();
}
```

`winId()` creates the native window; call after `QQuickWindow::sceneGraphInitialized` /
`Component.onCompleted`. `WS_CLIPCHILDREN` must already be on the top-level (the current
`addClipChildren` helper does this).

### 3. Bounds and rounded clipping

```cpp
void WebViewHost::updateGeometry()
{
    if (!m_handle || !m_dockItem || !m_window) return;

    const QRectF scene = m_dockItem->mapRectToScene(
        QRectF(0, 0, m_dockItem->width(), m_dockItem->height()));
    const qreal dpr = m_window->effectiveDevicePixelRatio();
    const QRect px(qRound(scene.x() * dpr), qRound(scene.y() * dpr),
                   qMax(1, qRound(scene.width() * dpr)),
                   qMax(1, qRound(scene.height() * dpr)));

    ferrous_webdock_set_bounds(m_handle, px.x(), px.y(), px.width(), px.height(), dpr);

    // Region in the child's own coordinates; Windows owns `rgn` after a successful call.
    const HWND child = reinterpret_cast<HWND>(ferrous_webdock_hwnd(m_handle));
    if (child) {
        const int radius = qRound(m_dockItem->property("cornerRadius").toReal() * dpr);
        HRGN rgn = CreateRoundRectRgn(0, 0, px.width() + 1, px.height() + 1,
                                      radius * 2, radius * 2);
        if (rgn && !SetWindowRgn(child, rgn, TRUE)) DeleteObject(rgn);
    }

    ferrous_webdock_set_visible(m_handle, shouldBeVisible());
}
```

Keep the existing target/applied distinction if you like, but the crate applies each call
immediately; there is no controller-arrival race to cache around. `shouldBeVisible()` should
include `!m_covered && m_ready && dockItem visible`.

### 4. Poll events at 60 Hz

```cpp
void WebViewHost::pollEvents()
{
    FerrousWebdockEvent events[16];
    std::memset(events, 0, sizeof events);
    for (auto &e : events) e.struct_size = sizeof e;

    const int count = ferrous_webdock_poll_event(m_handle, events, 16);
    if (count < 0) return;
    for (int i = 0; i < count; ++i) {
        const auto &e = events[i];
        switch (e.kind) {
        case FERROUS_WEBDOCK_EV_NAV_COMPLETED:
            m_ready = true;
            m_url = QString::fromUtf8(e.url ? e.url : "");
            emit urlChanged();
            m_canGoBack = ferrous_webdock_can_go_back(m_handle) == 1;
            m_canGoForward = ferrous_webdock_can_go_forward(m_handle) == 1;
            emit statsChanged();
            break;
        case FERROUS_WEBDOCK_EV_URL_CHANGED:
            m_url = QString::fromUtf8(e.url ? e.url : "");
            emit urlChanged();
            break;
        case FERROUS_WEBDOCK_EV_FOCUS_GAINED:
            // Qt keeps its own focus item: drop the stale QML focus ring/cursor.
            if (auto *item = m_window->activeFocusItem()) item->setFocus(false);
            break;
        case FERROUS_WEBDOCK_EV_NEW_WINDOW:
            navigate(QString::fromUtf8(e.url ? e.url : "")); // or open externally
            break;
        case FERROUS_WEBDOCK_EV_PROCESS_FAILED:
            shutdown();          // recreate on next dock show
            break;
        default:
            break;
        }
        ferrous_webdock_event_free(&events[i]);
    }
}
```

Free every event, including kinds you do not handle.

### 5. Focus bridge

```cpp
void WebViewHost::focusWeb()   { ferrous_webdock_focus(m_handle); }
void WebViewHost::returnFocusToQt() { ferrous_webdock_clear_focus(m_handle); }
```

- QML dock press / "Focus web" action → `focusWeb()`.
- QML control gaining focus while the page owns the OS focus → `returnFocusToQt()`.
- `FERROUS_WEBDOCK_EV_FOCUS_GAINED` → clear the QML `activeFocusItem` (above).

Without both directions, typing leaks between QML and the page while focus rings lie. IME,
clipboard, drag/drop and accessibility were not covered by the spike.

### 6. Navigation and shutdown

```cpp
void WebViewHost::navigate(const QString &text)
{
    const QByteArray url = normalize_url(text).toUtf8();   // existing helper
    ferrous_webdock_load_url(m_handle, url.constData());
}

void WebViewHost::shutdown()
{
    m_trackTimer.stop();
    if (m_handle) {
        ferrous_webdock_destroy(m_handle);                 // before Qt destroys the top-level
        m_handle = nullptr;
    }
}
```

`main.cpp` already calls `browser.shutdown()` before the window closes (line ~367). Keep that
order; do not let the Qt window die first.

## Airspace and limits

- The page is an ordinary native child and composites **above all in-scene QML**, regardless of
  `z`. Keep the `covered` policy: hide the dock when an in-scene toast/menu/tooltip overlaps it.
  Native top-level popups (`QML Menu`/`Dialog` on the `Popup.Window` path, KDDW floating windows)
  are separate HWNDs and may overlap normally.
- `SetWindowRgn` clips correctly (the parent region clips nested Chrome windows) but edges are
  aliased. No per-pixel alpha, QML transforms, blur or effects over the page.
- Clicks on the page never reach QML underneath; design the dock hit area accordingly.
- `wry` 0.58 does not expose `RasterizationScale` or `ProcessFailed`. The crate relies on the
  parent HWND's monitor DPI and the best-effort process check described above.
- URL changes from `history.pushState`/hash-only navigation are not observed (wry exposes no
  `SourceChanged` callback). Full loads and redirects are.
- Only DPR 1.0/1.25 were proven in the spike; a mixed-DPI move between monitors was not.
- `ferrous_webdock_hwnd` is for clipping (and `PrintWindow` capture). If a future wry changes the
  container class, clipping/capture need the `Chrome_WidgetWin_0` child found by `EnumChildWindows`.

## Tests

```powershell
cargo test -p ferrous-webdock
cargo clippy -p ferrous-webdock --all-targets -- -D warnings
cargo fmt -p ferrous-webdock -- --check
```

The live test creates a hidden Win32 top-level window, creates a real WebView2 dock against it,
loads a local `file://` page, waits for `NAV_COMPLETED`/`TITLE_CHANGED`, exercises bounds,
visibility, focus, reload/back/forward, then destroys the dock and checks the child HWND is gone.
It skips with a message when the WebView2 Runtime is unavailable; force it with
`$env:FERROUS_WEBDOCK_REQUIRE_RUNTIME="1"` for evidence runs. Other tests cover null/error paths,
the event layout, and the header compile probes.

## Packaging (`tools/package-qt.ps1`)

This crate does not modify `package-qt.ps1` (that file belongs to the packaging task). When the Qt
shell starts linking `ferrous_webdock.dll`, add the same pattern the TikTok FFI already uses:

```powershell
# build first: cargo build --release -p ferrous-webdock
$webdockDll = Join-Path $RepoRoot 'target\release\ferrous_webdock.dll'
Assert-PathExists $webdockDll 'ferrous_webdock.dll (run cargo build --release -p ferrous-webdock)'

Copy-Item -LiteralPath $webdockDll -Destination (Join-Path $Staging 'ferrous_webdock.dll') -Force
Assert-StagedFile $Staging 'ferrous_webdock.dll' 'ferrous_webdock.dll'
```

Optionally verify it is loaded by the staged process:

```powershell
$webdockModule = $modules | Where-Object { $_.ModuleName -ieq 'ferrous_webdock.dll' } |
    Select-Object -First 1
if (-not $webdockModule) { throw 'ferrous_webdock.dll was not loaded by the staged process.' }
```

No `WebView2Loader.dll` is staged: the static loader is linked into `ferrous_webdock.dll`. The
Evergreen WebView2 Runtime is a machine prerequisite (document it in the installer/readme). Add
wry's MIT/Apache notice to `THIRD-PARTY-NOTICES.md` when the DLL ships.

## Replacing `ui-qt/webviewhost.cpp` (migration checklist)

1. Remove `#include <WebView2.h>`, `<wrl.h>` and every `ICoreWebView2*`/`ComPtr` member from
   `webviewhost.h`; add `#include "ferrous_webdock.h"` and one `FerrousWebdock *m_handle`.
2. Delete `createEnvironment`, `onEnvironmentCreated`, `onControllerCreated`,
   `locateWebViewHwnd`, `applyRoundedRegion`'s `EnumChildWindows` search and the COM release in
   `shutdown`. `ensureStarted`/`shutdown` become the two calls above.
3. Keep `attach`, the QObject properties/signals, the 16 ms `m_trackTimer`, `setCovered`,
   `shouldBeVisible`, `bindWindow`/`onDockWindowChanged`, and the `WS_CLIPCHILDREN` helper.
   `updateGeometry` keeps the same target rect but calls `ferrous_webdock_set_bounds`.
4. Replace `onNavigationCompleted`/`onSourceChanged` with `pollEvents`; set `m_url`, `m_ready`,
   `m_canGoBack`, `m_canGoForward`, and emit the existing signals.
5. Replace `focusWeb`/`returnFocusToQt` with `ferrous_webdock_focus`/`_clear_focus`; clear the QML
   `activeFocusItem` on `FOCUS_GAINED`.
6. Keep `capture()` as `PrintWindow` on `ferrous_webdock_hwnd`; if the container does not capture
   the page on the target runtime, find its `Chrome_WidgetWin_0` child for capture only (the ABI
   still returns the container for `SetWindowRgn`).
7. Drop the WebView2 NuGet SDK, the static loader and the `WebView2Loader.dll` copy from
   `ui-qt/CMakeLists.txt`/post-build; link `ferrous_webdock.dll.lib` (or load it with `QLibrary`).
8. Keep `browser.shutdown()` in `main.cpp` before the window closes, and add `ferrous_webdock.dll`
   to the staging/launch checks (above).
9. Re-run the spike evidence matrix: input/focus both ways, DPR 1.25, window resize, SplitView
   drag, popup overlap (airspace guard), white-flash first frame, dock float/re-dock, and clean
   shutdown with no leftover `msedgewebview2.exe` for the profile.
10. `runtimeVersion` has no ABI call yet: keep it "unknown", read it separately in C++ via the
    WebView2 loader, or add a small `ferrous_webdock_runtime_version` entry point later.

## What this crate deliberately does not do

- Open new windows, downloads, permission prompts or external links.
- Draw QML above the page or remove the native-child airspace limit.
- Provide IME/clipboard/drag-drop/accessibility policy (unproven in the spike).
- Capture the page (use `PrintWindow` from Qt) or manage the profile's cookies.
- Initialize the Qt application, create the parent HWND, or own its lifetime.
