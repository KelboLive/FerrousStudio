# Commit-charge exhaustion across soak runs — analysis, 2026-12-05

Read-only investigation on `ui/modern-shell`. Nothing outside `docs/wip/leak/` was written; no
`cargo`, `cmake`, `git` or `ferrous_qt.exe` was run (a measurement run owns the single instance).

## 0. The short answer

**Most likely candidate: a D3D12/GPU-driver-backed commit leak, not a heap leak.** The one place in
the tree that commits memory a task list cannot show — GPU-committed, never touched, never in a
working set — and that deliberately outlives the object that created it, is the engine's
process-wide **retired shared-preview ring keeper**
(`crates/ferrous-render/src/gpu.rs:2354-2373` + `:2670-2685`), which pins a whole `wgpu` D3D12 device
(and every heap it owns) per generation that still shows a lease. The shell compounds the same
class of problem on its exit path: `CoUninitialize()` runs at `ui-qt/main.cpp:1026`, *before* the
QML engine / `QQuickWindow` / Qt's D3D11 RHI are destroyed at `main`'s closing brace
(`ui-qt/main.cpp:1006-1027`).

No code path in this tree can leave **multi-GB of process commit behind per launch**: every large
native allocation I found is freed by `ExitProcess` (which returns all private commit). So if
commit really stayed at 139 GB after the shell had exited, the charge was either (a) still live in
a process whose *working set* was small (GPU/driver memory looks exactly like that), or (b) kernel
commit (paged pool / WDDM) that no process row shows. The instrumentation in §5 separates those in
one line.

The log line that proves it (exact code in §5.1):

```
[commit] shutdown private=812.4 MB peak=4210.9 MB ws=396.1 MB pagefile=812.4 MB handles=2210
         | system committed=138776.0/138850.0 MB pagedpool=98211.3 MB nonpagedpool=1210.0 MB
```

- `private` falling back to ~baseline at exit **while `system committed` stays high** ⇒ the leak is
  not the shell's heap: it is the driver/kernel or a process that is not ours.
- `private`/`pagefile` at 4-8 GB at exit with `ws` at 400 MB ⇒ an in-process commit leak with no
  residency (candidate C1/C2 below).
- `pagedpool` in the tens of GB ⇒ WDDM/wgpu kernel commit per launch or per rebuild.

## 1. What "commit" does and does not say (why the observed evidence is ambiguous)

`CommitLimit = RAM + pagefile`; `Committed =` sum of every private commit charge plus kernel pools
plus driver allocations. A process shows up in the "Memory" column of Task Manager by *working
set*, not commit. Consequences that matter here:

* A process can commit 100 GB and show a 40 MB working set by allocating without touching
  (`VirtualAlloc(MEM_COMMIT)`, `Vec::with_capacity`, or — the common case for us — **GPU
  resources**, which are committed but never faulted by the CPU).
* Commit can also be held by **no process row at all**: paged/non-paged pool, WDDM allocations
  owned by the driver, pagefile-backed sections.
* `ExitProcess` returns *all* private commit of that process. Nothing a single run allocates on the
  heap can therefore accumulate across 24 clean exits.

The machine evidence (32 GB RAM + pagefile grown to ~107 GB; 138.78 GB committed; no process with a
large working set; a reboot clears it) fits "committed but not resident" almost perfectly. It does
**not** distinguish those three families; §6 does.

Observed now, for scale (read-only, this session): 32 GB RAM, commit limit 80.4 GB, 9.3 GB
committed, no `ferrous_qt` running, and the only `msedgewebview2.exe` processes on the box belong
to **SearchHost.exe** (`--webview-exe-name=SearchHost.exe`, parent 12912), not to the shell. So
there is no orphan from the 11:22–12:47 soak block sitting on the machine right now.

## 2. Shutdown path, as written

Declarations before `app.exec()` (`ui-qt/main.cpp:250-687`) are destroyed last-first after
`main` returns, i.e. after `CoUninitialize()`:

| # | object | declared | destructor / explicit stop | what it owns |
|---|---|---|---|---|
| 1 | `EngineBridge bridge` | 250 | `~EngineBridge` → `reset()` (`enginebridge.cpp:471-476`) | the FFI handle, all engine threads, the D3D12 compositor |
| 2 | `controls/mixer/stats/hotkeys` | 262-265 | `hotkeys.unregisterAll()` (1003, 1016) | no native memory |
| 3 | `preview` (`PreviewController`) | 303 | `aboutToQuit` → `shutdown()` (`previewcontroller.cpp:153, 501-522`) | child HWND + D3D11 swap chain |
| 4 | `sharedPreview`, `dockLayout`, `probe` | 309-357 | dtor | Qt objects |
| 5 | `browser` (`WebViewHost`) | 362 | `aboutToQuit` → `shutdown()` (`webviewhost.cpp:143, 804-835`) | WebView2 environment + browser processes |
| 6 | `soundboard`, `tiktok`, `vst3` | 375-438 | `tiktok.shutdown()` (`main.cpp:1024`), `vst3.shutdown()` (`main.cpp:1019`) | TikTok service, VST3 plugin + editor HWND |
| 7 | `remote`, `obsImport`, `preflight`, `diagnostics`, `filters`, `multiview`, `vertical` | 486-596 | `remote.stopServer()` (1014), `preflight.stop()` (1011) | workers/threads |
| 8 | `QQmlApplicationEngine qml` | 607 | dtor at end of `main` | **the `QQuickWindow` and Qt's D3D11 RHI device** |

Facts that matter for the leak:

* `ferrous_engine_destroy` does join (`crates/ferrous-ffi/src/engine.rs:459-486`): it drops the
  worker's sender, `join`s the worker, then drops the handle → `EngineSlot::Running(Box<Engine>)`
  → `Engine::drop` (`crates/ferrous-engine/src/lib.rs:3287-3320`) joins the render/audio threads
  and drops the compositor. Logs from a clean soak confirm it: `[engine] destroy/join returned in
  339 ms` (`%TEMP%\ferrous-soak-config-20261205-124539\ferrous-qt.stderr.log:764-765`).
* **Only four `aboutToQuit` handlers exist** — `previewcontroller.cpp:153`,
  `webviewhost.cpp:143`, `vst3editorhost.cpp:167`, `profilestore.cpp:67`, plus `dockLayout.save()`
  and `hotkeys.unregisterAll()` at `main.cpp:996-1004`. The engine has none; it relies on being
  the first-declared stack object.
* `CoUninitialize()` (`main.cpp:1025-1026`) runs **before every destructor above, including `qml`'s**
  — so Qt's D3D11 device and all `TextureNode` COM references are released with COM already torn
  down on that thread. D3D11/DXGI teardown calls COM; a device destroyed after `CoUninitialize` on
  the same apartment is not supported, and a partial release is exactly how driver allocations are
  left for `ExitProcess` (or, on a killed run, never released through our code at all).

## 3. Ranked candidates

Sizes are for the soak's real geometry (`shared program target enabled: 1920x1080 BGRA8 (3 slots, 1
consumer(s), 23 MB)`, preview item 1159×458).

### C1 — retired-ring keeper pins a whole D3D12 device per stuck generation *(top)*

* `crates/ferrous-render/src/gpu.rs:2354-2356` — `static RETIRED_SHARED_RINGS: Mutex<Vec<SharedCanvasRing>>`
* `gpu.rs:2359-2373` — `prune_retired_rings()` / `keep_retired_rings()` retain on
  `SharedCanvasRing::in_use()` only, i.e. **on a refcount, with no age and no ceiling**
* `gpu.rs:2670-2685` — `impl Drop for GpuCompositor` *moves every ring into that static* instead of
  freeing it, "so a Qt frame that still holds a generation can finish sampling"
* `crates/ferrous-render/src/shared.rs:342-351` — `SharedCanvas { texture, view, handle, _resource:
  ID3D12Resource }`; `:290-340` `SharedFence { fence: ID3D12Fence, handle }`. A retained ring keeps
  live D3D12 device children, which keep the **device** alive, which keeps its allocator heaps and
  every committed resource that device ever made alive.
* Acquisition/release: `ferrous-engine/src/lib.rs:3772` (`preview.lifetime.acquire()` publication
  hold), `:2243-2261` (`release_shared_preview` → prune), `:4504-4562` (reconcile/enable/disable).

Commit signature: textures are `CreateCommittedResource` with
`D3D12_HEAP_FLAG_SHARED`-shaped flags and `ALLOW_SIMULTANEOUS_ACCESS` (`shared.rs:376-410`); a
shareable, cross-process resource is system-memory backed, so it is **committed with no working
set**. Per generation: 23 MB of canvas at 1080p (41 MB at 1440p, 95 MB at 4K) *plus* one `wgpu`
D3D12 device (DX12 device + descriptor heaps + wgpu's pinned-memory allocator: tens of MB, all
driver-side).

Arithmetic: this is the only candidate whose unit is "a device", and it is the only one that can
grow without bound *within* one long run — every `disable`→`enable` cycle the shell does
(`EnginePreviewSource::poll` re-requests the ring after a 4 s stall, up to twice:
`ui-qt/enginepreviewsource.cpp:364-384`; pane hide/show at
`ui-qt/sharedpreviewcontroller.cpp:147-192`) mints a new generation
(`gpu.rs:958` `SHARED_PREVIEW_GENERATION.fetch_add`) and retires the old one. 100 churn events =
100 pinned devices. It is bounded only by how long the run keeps going.
**But** a clean exit drops the whole process, so this explains a *runaway during a run*, not 24
tidy exits — which is the reading of the evidence in §5.

Fix (see §7): age the keeper and drop the device with it.

### C2 — exit path: `CoUninitialize()` before Qt's D3D11 RHI teardown

* `ui-qt/main.cpp:1006-1027`: `app.exec()` → explicit stops → `CoUninitialize()` → `return`.
  Every destructor (including `qml`, which owns the `QQuickWindow` and the RHI) runs *after* the
  return value is computed, i.e. after `CoUninitialize()`.
* `ui-qt/textureitem.cpp:120-134` — `~TextureNode` knowingly takes the "leak at process exit"
  branch (`clear(false)`) when the RHI is already gone, and `:579-593` documents it: *"Do NOT call
  setTexture(nullptr)… detach without deleting the QSGTexture (leak at process exit)"*.
* `ui-qt/textureitem.cpp:594-613` — with `deleteTexture == false` the `EngineSlot` textures,
  fences and `m_orphaned` QSGTextures are dropped without deletion, keeping their COM resources
  until `ExitProcess`.

Commit signature: process-exit residue only, i.e. invisible in the task list if you look after the
process is gone, and it is a *per-launch* pattern that repeats 24 times. This is the cleanest
"ordering" bug on the exit path and cheap to fix: uninit COM last (scope + `qAddPostRoutine`, or a
`std::optional`-guarded `CoUninitialize` at the very end of `main`).

### C3 — force-killed runs leave children/helpers, and the shell has no job object for them

* `ui-qt/webviewhost.cpp:278-291` creates the Evergreen environment against the **real** profile
  (`%APPDATA%\Ferrous\Ferrous Studio Qt Shell\webview2-profile`, `main.cpp:363-368`), i.e. one
  Chromium process tree per soak run (browser + gpu + network + storage + renderer + crashpad).
* `ui-qt/webviewhost.cpp:804-835` `shutdown()` calls `controller->Close()` and drops every COM
  reference but **never waits for the browser process to exit**; `main` then returns immediately.
  On a force-stop (`Stop-Process -Force`, `tools/soak-av.ps1:948, 956`) no shutdown runs at all.
* Same shape for `ferrous-obs-host.exe` (`crates/ferrous-obs/src/lib.rs:247-283`,
  `child: Mutex<Child>`), and `ffmpeg.exe` (`crates/ferrous-output/src/lib.rs:582, 1106-1121,
  1158`) — killed on `stop()`/`Drop`, never reached on a force-stop.
* The soak compensates for exactly one of these: `tools/soak-av.ps1:885-926` sweeps **only**
  `ffmpeg.exe`. Nothing sweeps `msedgewebview2` or `ferrous-obs-host`.

Commit signature: other processes' commit, hundreds of MB each, ~5-6 processes per run, surviving
because their parent died. Numerically this is the only family that could plausibly reach
~100 GB over 24 runs *if* they linger. Counter-evidence measured now: WebView2 normally job-objects
its browser process to the host, and the only `msedgewebview2.exe` on this machine belong to
SearchHost, not to a dead `ferrous_qt`. Treat as "possible, needs a counter", not proven.

Fix: one job object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) in `main` at startup with the shell as
the only member before any child is spawned; or `AssignProcessToJobObject` on the WebView2 browser
PID — plus a `TerminateJobObject` in `Stop-OwnApp`.

### C4 — shell-side retired textures are only aged on the engine path

* `ui-qt/textureitem.cpp:232-238` (`adoptLocal`) pushes the previous `ID3D11Texture2D` **and** its
  `IDXGIKeyedMutex` into `m_retired` (`:635`) with the comment *"Keep the previous native texture
  and its keyed mutex alive… Qt does not own them, and the GPU may still be sampling the old
  texture"*. `m_retired` is cleared only in `reset()`/`clear()` (`:164, 618`); there is **no age
  loop**, unlike the engine path (`m_engineRetired` trimmed at >8 frames, `:507-515`) and the
  orphan list (`ageOrphans`, `:551-560`).
* `adoptLocal` runs once per **local producer frame** (`textureitem.cpp:1037-1101`), i.e. 60/s
  whenever the local gradient is the source — startup, ring unsupported, ring stalled, GPU reset.
  The 12:47 run shows exactly that state for its whole life (`path=local gradient (engine shared
  starting)`, `frames=27`, `gen=4`).
* Both age loops live inside `finishEngineFrame()`, so if the item is on the local path they never
  run at all.

Commit signature: 16 bytes per frame for the vector (≈3.5 KB/s), **plus** it pins the previous
texture across a resize/format change. Real, but bytes — rank it as a correctness bug, not the
cause. (The producer itself uses a single `TextureSet`, recreated only on a size change:
`ui-qt/videoproducer.cpp:374-458, 493-497`, so the repeated refs are to the same 2-3 textures.)

### C5 — per-run NVENC/pipeline memory that never gets a clean shutdown on a killed run

* `crates/ferrous-nvenc/src/fabric.rs:108` `BGRA_SLOTS = 3`; `:392-509` allocates 3 shared BGRA
  canvases + an NV12 ring; `crates/ferrous-nvenc/src/lib.rs:466` `input_pool_size_for(lookahead,
  bframes)` (12 input slots at 1080p NV12 ≈ 37 MB/session, as the task says);
  `session.rs:266` `impl Drop for SessionGroup`, `share.rs:474` `impl Drop for Consumer` — all
  correct, all reached only on `stop()`/destroy.
* A force-stopped run never runs any of them; the kernel reclaims the allocations, so this is
  *residue in the driver's bookkeeping*, not a leak that compounds — unless the driver bug in C1's
  family is real.

Commit signature: 25-100 MB/run, reclaimed by `ExitProcess`. Not the 100 GB.

### Also checked and cleared

`ferrous-ffi/src/engine.rs` job queue (`JOB_QUEUE_CAPACITY = 16`, `:307`), event queue
(`EVENT_QUEUE_CAPACITY = 1024`, `events.rs:69`), compositor caches (`shared`/`fences` pruned at 240
frames `gpu.rs:4000-4002`, `layer_binds` retained per used frame `:4353`), `nv12_pool` capped at 6
(`:5537-5540`), shell event log (`kEventLogLimit`, `enginebridge.cpp:4685-4687`), stats ring (120),
TikTok shutdown (joined and `ft_tiktok_free`d, `tiktokbridge.cpp:1098-1132`), VST3 shutdown
(`vst3bridge.cpp:971-985`), FFmpeg output threads (bounded channels, `std::process::Child` killed
on stop/drop), WGC held ring (`MAX_HELD = 3`).

## 4. What the numbers say

Five facts together rule out "a steady ~5.8 GB/run leak that each run leaves behind":

1. `ExitProcess` returns private commit. 24 exits cannot accumulate private commit.
2. Nothing in the tree allocates >~100 MB per run without freeing it in the same process.
3. At the failure moment no `ferrous_qt` was running (a new one had just failed to start with
   1455), so **the 138.78 GB was not that process's heap**.
4. The pagefile had been grown by Windows from its normal size to ~107 GB — demand was real and
   sustained, and it was re-created on the next run block.
5. Every process the operator sampled was measured by working set, which cannot see GPU-committed
   or untouched commit.

⇒ The charge was **live at the time of failure** in one of two places: a process whose commit is
large and whose working set is small (GPU-driven), or the kernel/WDDM pools. Both are "one runaway
process / one runaway launch block", not "24 × 5.8 GB left behind".

A useful shape check: 138.78 GB ÷ 24 ≈ 5.8 GB per run; at 60 fps over a ~60 s record that is
~1.6 MB/frame — suspiciously close to one 1159×458 BGRA canvas (2.1 MB) or half a 1080p BGRA frame
(4.1 MB) per frame. Any per-frame resource leak (a texture, a ring slot, a device generation)
produces exactly this rate, and produces it **in commit, not in working set**.

## 5. Instrumentation to add (cheap, exact)

### 5.1 The shell: one `[commit]` line at startup, at exit, and every 30 s (new)

Add `psapi` to `ui-qt/CMakeLists.txt:236-246` (`d3d11`, `dxgi`, `user32` are already there) and this
helper, which reuses `crates/ferrous-render/src/usage.rs:50-120`'s idea but adds the numbers that
were missing (commit, system commit, pools):

```cpp
// ui-qt/main.cpp (anonymous namespace, next to osAnimationsEnabled)
#include <psapi.h>
#pragma comment(lib, "psapi.lib")

void logCommit(const char *tag)
{
    PROCESS_MEMORY_COUNTERS_EX pmc{};
    if (!GetProcessMemoryInfo(GetCurrentProcess(),
                              reinterpret_cast<PROCESS_MEMORY_COUNTERS *>(&pmc), sizeof(pmc)))
        return;
    PERFORMANCE_INFORMATION pi{sizeof(PERFORMANCE_INFORMATION)};
    GetPerformanceInfo(&pi, sizeof(pi));               // all counts are in pages
    DWORD handles = 0;
    GetProcessHandleCount(GetCurrentProcess(), &handles);
    const double mb = 1024.0 * 1024.0;
    const double pg = double(pi.PageSize);
    qInfo().noquote()
        << QStringLiteral("[commit] %1 private=%2 MB peak=%3 MB ws=%4 MB pagefile=%5 MB handles=%6 "
                          "| system committed=%7/%8 MB pagedpool=%9 MB nonpagedpool=%10 MB")
               .arg(QLatin1String(tag))
               .arg(double(pmc.PrivateUsage) / mb, 0, 'f', 1)      // == "Commit size"
               .arg(double(pmc.PeakPagefileUsage) / mb, 0, 'f', 1)
               .arg(double(pmc.WorkingSetSize) / mb, 0, 'f', 1)    // == "Memory" column
               .arg(double(pmc.PagefileUsage) / mb, 0, 'f', 1)
               .arg(handles)
               .arg(double(pi.CommitTotal) * pg / mb, 0, 'f', 1)
               .arg(double(pi.CommitLimit) * pg / mb, 0, 'f', 1)
               .arg(double(pi.KernelPaged) * pg / mb, 0, 'f', 1)
               .arg(double(pi.KernelNonpaged) * pg / mb, 0, 'f', 1);
}
```

(`pmc.PrivateUsage` is the same number Task Manager's Details → **Commit size** shows, and
`PeakPagefileUsage` is the high-water mark — that alone tells the next run how far it got. The
process-side handles/threads/VRAM equivalent already exists in Rust as
`ferrous_render::process_usage()`; the shell has no Rust link, so handles come from
`GetProcessHandleCount` and VRAM from the DXGI query it already does in `textureitem.cpp`.)

Exact placement:

1. `ui-qt/main.cpp:250`, immediately after `EngineBridge bridge;` → `logCommit("startup")`.
2. `ui-qt/main.cpp:1024`, immediately before `if (comReady) CoUninitialize();` →
   `logCommit("shutdown")` (after every explicit stop, before the destructors — so it measures what
   the code left behind).
3. A 30 s sampler gated on `FERROUS_COMMIT_LOG=1`, next to the existing timers at `main.cpp:289-301`:

```cpp
if (qEnvironmentVariableIsSet("FERROUS_COMMIT_LOG")) {
    auto *commitTimer = new QTimer(&app);
    commitTimer->setInterval(30000);
    QObject::connect(commitTimer, &QTimer::timeout, &app, [] { logCommit("tick"); });
    commitTimer->start();
}
```

This is the line that proves or kills C1 in one 60 s soak: a `private` ramp with a flat `ws` is an
untouched commit leak; a `pagedpool` ramp with a flat `private` is the kernel/driver; a flat
`private` at shutdown with a high `system committed` is *not us*.

### 5.2 The engine: ring keeper counters (new, one line per retire/build)

`crates/ferrous-render/src/gpu.rs:2367-2373` — in `keep_retired_rings`, after `retain`, log
`generation / users / kept.len() / vram_bytes()`; and in `prune_retired_rings`, log when a ring is
dropped. These already exist for the shell (`retired_shared_rings()`); what is missing is a log
line and an age. The natural place is `publish_shared_preview` (`lib.rs:3760-3783`) and the
disable path (`lib.rs:4554-4559`), which already prune.

### 5.3 The harness: per-run commit delta and an orphan counter

`tools/soak-av.ps1`, in `Stop-OwnApp` (`:928-966`), before and after the app:

```powershell
(Get-Counter '\Memory\Committed Bytes','\Memory\Commit Limit',
             '\Memory\Pool Paged Bytes','\Memory\Pool Nonpaged Bytes').CounterSamples |
  % { "{0} = {1:N0} MB" -f $_.Path, ($_.CookedValue / 1MB) }
Get-Process | Sort-Object PagedMemorySize64 -Descending | Select-Object -First 15 Name, Id,
  @{n='CommitMB';e={[math]::Round($_.PagedMemorySize64/1MB)}},
  @{n='WSMB';e={[math]::Round($_.WorkingSet64/1MB)}}
```

`tools/gpu-probe.ps1:169-172` already ranks by `WorkingSet64` — that is precisely why a commit leak
was invisible. Change that row to `PagedMemorySize64` (and add both columns).

## 6. Distinguishing evidence (what to run next time, in order)

| question | tool | what it proves |
|---|---|---|
| Did our process leave commit behind? | the `[commit] shutdown` line (5.1) vs `startup` | heap vs not-us |
| Which process holds it? | Task Manager → Details → add **Commit size**; or `Get-Process \| Select Name,Id,PagedMemorySize64` | the row that WS hid |
| Is it one process's address space? | VMMap on that pid: *Private* vs *Working Set*, *Committed*; the "Shareable"/"Private Data" columns | heap vs graphics |
| Is it graphics? | `Get-Counter '\GPU Process Memory(*)\Local\Total'` and `\GPU Process Memory(*)\Shared\Total` | WDDM commit per process |
| Is it the kernel/driver? | `Get-Counter '\Memory\Pool Paged Bytes','\Memory\Pool Nonpaged Bytes'`; `poolmon -b` sorted by bytes; `!vm` in WinDbg if it hangs | paged pool tags (`Dxgk`, `Ntfs`, …) |
| Is it orphan processes? | `Get-CimInstance Win32_Process \| ? { $_.Name -match 'webview|ffmpeg|obs-host' }` with `CreationDate`/`ParentProcessId` | C3 |

`tasklist /v` is *not* useful here: it reports "Mem Usage" (working set) and has no commit column.
The two counters that answer the question are `\Memory\Committed Bytes` and
`\Memory\Pool Paged Bytes`, plus process `Commit size`.

## 7. Fix for the top candidate (C1), minimal and invariant-preserving

The invariant `docs/archive/PIPELINE-REBUILD-BRIEF.md` §7 must keep is: *a frame the consumer already
acquired must not lose its texture.* That needs a ring to outlive its compositor for the duration
of a lease — not forever. Bound it:

```rust
// crates/ferrous-render/src/gpu.rs
#[cfg(windows)]
const RETIRED_MAX_AGE: u32 = 240;          // 4 s at 60 fps: a lease older than this is a bug
#[cfg(windows)]
const RETIRED_MAX_RINGS: usize = 4;        // hard ceiling: at most 4 pinned devices, ever

#[cfg(windows)]
static RETIRED_SHARED_RINGS: Mutex<Vec<(SharedCanvasRing, u32)>> = Mutex::new(Vec::new());

fn prune_retired_rings() {
    let mut keeper = RETIRED_SHARED_RINGS.lock().unwrap_or_else(|p| p.into_inner());
    keeper.retain_mut(|(ring, age)| {
        *age = age.saturating_add(1);
        if !ring.in_use() {
            log::info!("shared ring gen {} freed (nobody holds it)", ring.generation());
            return false;
        }
        if *age > RETIRED_MAX_AGE {
            log::warn!(
                "shared ring gen {} still leased by {} consumer(s) after {} frames; \
                 freeing it anyway (a consumer is not releasing)",
                ring.generation(), ring.users(), age
            );
            return false;
        }
        true
    });
    // never pin more than N devices
    while keeper.len() > RETIRED_MAX_RINGS {
        let (ring, _) = keeper.remove(0);
        log::warn!("shared ring gen {} evicted by the keeper ceiling", ring.generation());
    }
}
```

`keep_retired_rings` becomes `keeper.extend(rings.into_iter().map(|r| (r, 0)))` before the same
prune. Every exit from the keeper drops the ring, which drops its `ID3D12Resource`s and
`ID3D12Fence`s, which is what finally lets the old `wgpu` device go — that is the actual commit.

Pair it with the C2 fix (cheap, same PR): scope `main`'s body so `CoUninitialize()` happens after
`qml`/the window is destroyed:

```cpp
int exitCode = 1;
{
    // everything that owns a D3D/Qt object, then:
    exitCode = app.exec();
    /* explicit stops ... */
}
if (comReady) CoUninitialize();   // last COM call on this thread
return exitCode;
```

## 8. Files read (for review)

`ui-qt/main.cpp`, `enginebridge.{h,cpp}`, `sharedpreviewcontroller.cpp`, `enginepreviewsource.cpp`,
`textureitem.cpp`, `videoproducer.cpp`, `webviewhost.cpp`, `tiktokbridge.cpp`, `vst3bridge.cpp`,
`previewcontroller.cpp`, `profilestore.cpp`, `statsbridge.cpp`, `CMakeLists.txt`;
`crates/ferrous-ffi/src/{engine,preview,events,outputs}.rs`;
`crates/ferrous-engine/src/lib.rs`;
`crates/ferrous-render/src/{gpu,shared,usage}.rs`;
`crates/ferrous-nvenc/src/{fabric,session,share,lib,encoder}.rs`;
`crates/ferrous-output/src/lib.rs`; `crates/ferrous-capture/src/{wgc,gpu_ring,browser}.rs`;
`crates/ferrous-obs/src/lib.rs`; `tools/soak-av.ps1`, `tools/gpu-probe.ps1`;
soak logs under `%TEMP%\ferrous-soak-config-20261205-*`.

## 9. Confidence and what would change the ranking

* C1 is a real defect (unbounded static, device retention) and the best match for "commit without a
  working set"; its *scale* per run is tens to hundreds of MB per generation, so on its own it
  explains a runaway *within* a run, not 24 × 5.8 GB.
* C2 is a certain ordering defect with unknown magnitude; fixing it is free and removes a plausible
  driver-residue source on every launch.
* C3 is unproven: no Ferrous-owned WebView2/ffmpeg/obs-host process survived the last block on this
  machine. It becomes the leading candidate the moment the harness's orphan counter (§5.3) shows
  one per run.
* If the next soak's `[commit] shutdown` shows `private` at baseline while `system committed` is
  100+ GB, all three code candidates are exonerated and the answer is a driver/kernel leak — and
  `pagedpool` in the same line will say whether it is WDDM.
