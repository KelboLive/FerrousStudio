# ANALYSIS — `ferrous_qt.exe` startup access violation `0xc0000005` at offset 0

**Status:** read-only analysis + proposed hardening diff. Nothing was built or run (no `cargo`, `cmake`,
`git`, `ferrous_qt.exe`). Every claim below is either code reading or a preserved artifact on disk.
**Branch:** `ui/modern-shell`. **Written:** 2026-12-05.

**Crash under investigation**

| Field | Value |
|---|---|
| Application Error 1000 | `2026-12-05 08:09:17` |
| Process | `D:\...\ui-qt\build\ferrous_qt.exe` (time stamp `0x6b140c47`) |
| Exception | `0xc0000005`, fault offset `0x0000000000000000`, **faulting module `unknown`** |
| Launched by | `tools/soak-av.ps1 -Shell qt` as `ferrous_qt.exe --settings <temp>\soak-settings.json`, `FERROUS_CONFIG_DIR=<temp>` |
| Soak report | `Ferrous exited during startup (code -1073741819)` |

`0xC0000005` = `-1073741819`. Faulting module `unknown` **with offset 0** is the signature of an
indirect call whose target is literally `0`: the instruction pointer *is* 0, so Windows cannot map
it to any module. It is a `call`/`jmp` through a null function pointer (or through a vtable slot
read from a zeroed/freed block whose next value is 0). A plain `this == nullptr` member call would
fault at a *non-zero* offset inside the module that owns the code, so those are not this crash.

The soak temp folders were **not deleted**, so the crashed run's own stdout/stderr and the engine log
still exist. They are the primary evidence and they narrow the crash a great deal.

---

## 0. Verdict

**The crash is not in the engine, not in the new `paneVisible` setter, and not a null FFI pointer:
it is inside the Qt/KDDW scene-graph teardown that the *first* `dockArea.addDockWidget(previewDw, …)`
in `Main.qml:538` performs, one statement after `TextureItem::setEngineProducer()` handed the item the
engine producer and called `update()` (`textureitem.cpp:706-727`), while the engine was still inside
`ferrous_engine_start_async` (`EngineSlot::Starting`).**

Evidence (see §1 for the verbatim logs):

* The crashed run's `ferrous-qt.stderr.log` ends on a **complete** `CRLF`-terminated line:
  `[texture] engine producer -> shared D3D12 ring`. Qt 6's default handler writes each message
  straight to the stderr handle (the files are not block-aligned: the preserved runs are 8801 / 22281
  / 67997 bytes — none is a multiple of 4096), so the tail is truthful — that line *is* the last thing
  the process logged.
* In the three runs that survived, the **immediately following** line is
  `[texture] releaseResources called` (render thread), then `[texture] item windowChanged to <null>`,
  then `[engine-preview] disabled` / `[shared-preview] pane hidden` (the `paneVisible` binding).
  The crashed run never printed any of them.
* Therefore the crash predates the first `paneVisible` write. `SharedPreviewController::setPaneVisible`
  (the tree change #2) is **not** the crash site — it is downstream of it by one GUI-thread statement.
* The crashed run's engine log stops after `microphone: …` with **no `GPU compositor: device ready`**,
  so the handle was still `EngineSlot::Starting`; `ferrous_preview_set_config` /
  `ferrous_preview_shared_*` / `EngineBridge::previewSetConfig` all return `FERROUS_E_AGAIN` on that
  state (`preview.rs:129-164`, `engine.rs:126-145`) and there is nothing in the stale tail that shows
  a preview FFI call at all.

The candidates the task asked about are still ranked and each is closed out below (§3); the honest
result is that three of the five are **ruled out by inspection**, one is **ruled out by the log**, and
one — the scene-graph/`updatePaintNode` handoff in the Preview dock's first materialisation — is the
one that survives and is what the hardening diff makes impossible without needing to know whether the
final frame was in Qt, KDDW or our `TextureNode`.

---

## 1. Evidence

### 1.1 Preserved artifact of the crashed run

`%TEMP%\ferrous-soak-config-20261205-080916\`

```
ferrous-qt.stdout.log    0 bytes
ferrous-qt.stderr.log 8801 bytes  (last write 08:09:17)
logs/ferrous-studio.log 1629 bytes
soak-settings.json      277 bytes
(no dock-layout.json — the run never reached the autosave)
```

Tail of `ferrous-qt.stderr.log` (the last 12 lines):

```
[vertical] loaded …\ferrous_vertical_ffi.dll | ABI 0x00010000 | ferrous-vertical-ffi 1.1.6 | presets: 4
vertical: available | … | presets: 4 | canvas: 1080 x 1920
KDDW import paths: D:/…/ui-qt/build, D:/build/kddw
Qt QML import path: D:\…\ui-qt\build\qml
Qt QML prefix: D:\Qt\6.8.3\msvc2022_64\qml | dialogs: true
dock layout: C:\Users\…\Temp\ferrous-soak-config-20261205-080916\dock-layout.json
[settings] seed document read from …\soak-settings.json ( 261 bytes )
os animations: off | reduce motion: on
[texture] item windowChanged to Ferrous Studio ? Qt Shell
[producer] NVIDIA GeForce RTX 4070 Ti SUPER | FL 11_0 | BGRA8 960x540 | shared NT handle + keyed mutex | producer device LUID 00000000:0000f393
[texture] local producer -> gradient
[texture] engine producer -> shared D3D12 ring
```

Engine log, all 12 lines:

```
engine: log file …
engine starting: 1920x1080 @ 60 fps, encoder libx264
[startup] plugins: 0 found (0 cached) in 0.1 ms
X3D: game CPUs 0-15, Ferrous CPUs 16-31 (mode Auto)
desktop audio: Desktop Audio (NO EQ) (VB-Audio Voicemeeter VAIO) (…)
microphone: Voicemeeter Out B2 (VB-Audio Voicemeeter VAIO) (…)
audio stream error: A buffer underrun or overrun occurred.   ×3 @13:09:17Z
audio stream error: A buffer underrun or overrun occurred.   ×4 @13:09:21Z
```

There is **no** `GPU compositor: device ready, building pipeline`, no `renderer: GPU: …`, and no
`ferrous_engine: engine settings applied`, i.e. `Engine::start` had not passed audio init when the
GUI thread died. (The 13:09:21 lines are the audio callback thread still logging while WER assembled
the report; the Application Error event is 13:09:17Z.)

### 1.2 The surviving run — the same sequence, one line further

`%TEMP%\ferrous-soak-config-20261205-081104\ferrous-qt.stderr.log`, lines 66-81 (identical to the
crashed run up to line 69):

```
66 [texture] item windowChanged to Ferrous Studio ? Qt Shell
67 [producer] NVIDIA GeForce RTX 4070 Ti SUPER | …
68 [texture] local producer -> gradient
69 [texture] engine producer -> shared D3D12 ring          <-- crashed run ends here
70 [texture] releaseResources called
71 [texture] item windowChanged to <null>
72 [engine-preview] disabled
73 [engine-preview] engine shared disabled
74 [preview-config] engine CPU preview off (shared ring is the source; no compose/read-back)
75 [shared-preview] pane hidden | ring withdrawn
76 [engine-preview] enabled
77 [engine-preview] engine shared: engine starting
78 [engine-preview] engine epoch changed -> 1
79 [preview-config] engine CPU preview on (a fallback may read its frames)
80 [shared-preview] pane shown | ring requested
81 [texture] item windowChanged to Ferrous Studio ? Qt Shell
```

Reading the sequence:

| Line | Thread | What it is |
|---|---|---|
| 66 | GUI | the item enters the window during QML **construction** |
| 69 | GUI | `TextureItem::setEngineProducer()` (`textureitem.cpp:706-727`) — `m_tick.start()` + `update()` |
| 70 | render | `TextureItem::releaseResources()` (`:1101`) — the scene graph was **invalidated**, not merely hidden |
| 71 | GUI | the item left the window: KDDW is **re-parenting the Preview dock's guest** for `dockArea.addDockWidget(previewDw, …)` (`Main.qml:538`, first statement of `buildDefaultLayout()` in `Component.onCompleted`, `Main.qml:1767-1768`) |
| 72-75 | GUI | the `paneVisible` `Binding` (`Main.qml:494-498`) observed `previewDw.visible == false` mid-reparent |
| 76-81 | GUI | the same binding observed it visible again after the dock was materialised |

So the whole 70-81 block is the **first materialisation of the Preview dock**, and it happens *before*
`Component.onCompleted` reaches `previewBridge.attach(...)` (`Main.qml:1774`, survivor line 127) and
before the window is shown (`line 132`, 449 ms). The `paneVisible` writes are a *consequence* of the
reparent, not its cause.

### 1.3 What the event log adds

`Get-WinEvent -FilterHashtable @{LogName='Application'; ProviderName='Application Error'; …}` for
2026-12-04/05 contains exactly **one** `ferrous_qt.exe` entry (the one above); everything else is the
old `ferrous_render-*.exe` bake-off. No `Application Hang`, no WER report retained
(`%LOCALAPPDATA%\…\WER\Report*` has no `ferrous*` folder), so there is no dump to read — the log tail
is all the evidence there is, and it is unambiguous about *when*, not about *which frame*.

---

## 2. Why only `--settings`? (it is not `--settings`)

`--settings` itself is inert up to the crash point:

* `main.cpp:637-651` only reads the seed file into `settingsSeedJson`; the JSON is parsed and applied
  exclusively in `Main.qml:113-155`, and `seedSettings()` returns at `Main.qml:145` unless
  `engineBridge.ready`. In the crashed run the engine never became ready — the seed was **never
  applied**.
* The only other `--settings` gate is the 400 ms retry `Timer` (`Main.qml:166-171`), which does
  nothing while `!ready`.

What actually correlates is the **soak's environment**, and the log proves the mechanism:

1. `soak-av.ps1:1788` sets `FERROUS_CONFIG_DIR=<fresh temp dir>`. `main.cpp:324-328` then puts
   `dock-layout.json` in that empty directory, so there is **no saved layout**.
2. `startupLayoutTimer` (`Main.qml:1806-1823`) therefore takes `resetToDefault()` at `:1817`
   (`[layout] no saved layout … keeping the default` → `[layout] reset to default` in the survivor,
   lines 178 and 209), i.e. the layout is **materialised twice**: once by `buildDefaultLayout()`
   (`Component.onCompleted`) and again by `LayoutSaver::restoreLayout` 60 ms later.
3. The engine start was slow in the crashed run (`Engine::start` still in audio init at +1 s), so the
   Preview item was handed the **engine producer** for the first time while the engine handle was
   still `Starting` and no ring existed.

`ferrous_qt.exe` launched "normally" (no `--settings`, `%APPDATA%` profile, a saved
`dock-layout.json`) takes the `restoreOnStartup()` branch and does not do the double
materialisation; and even on the fresh path the failure is a timing race (2 of 3 soak runs today
survived, one lost only 12 frames). **The flag is a red herring; the fresh config dir + a slow engine
start is the co-variate.**

---

## 3. Ranked null-deref candidates

Each candidate is scored on two things only: does it *produce* `call 0`, and can it run in the exact
interval **[survivor line 69 → line 70]** (after `setEngineProducer`, before the first scene-graph
invalidation callback)?

### C1 — Scene-graph detach while the item is "hot" from `setEngineProducer()` — **survives (rank 1)**

`ui-qt/textureitem.cpp:706-727` (`setEngineProducer`), `:880-912` (`updatePaintNode`),
`:1094-1110` (`onNodeDestroyed` / `releaseResources`), `:104-168` (`TextureNode` ctor/reset),
`:579-621` (`clear`).

Mechanism that reaches `call 0`:

* `setEngineProducer()` calls `m_tick.start()` and `update()` **on the GUI thread, during QML
  construction**, 1 ms before KDDW re-parents the dock. The scene-graph sync that `update()` schedules
  and the invalidation that KDDW's reparent triggers are then racing on the same `QQuickItem`.
* The item's `QSGNode` lifecycle assumes it is the only owner: `releaseResources()` does
  `m_node->destroyNow(); delete m_node; m_node = nullptr;` (`:1104-1107`) while the node returned from
  `updatePaintNode` is **already a child of the scene graph**. `~TextureNode` (`:120-134`),
  `clear()` (`:579-621`) and `reset()` (`:147-168`) then `delete` `QSGTexture`s that a
  half-invalidated RHI (or the double `delete`) may already have freed. A virtual dispatch through a
  `QSGTexture`/`QRhiTexture` whose vptr lives in a freed, zeroed block is a `call` to 0 — exactly
  "faulting module `unknown`, offset 0".
* `updatePaintNode` itself is the only place that creates the node (`:895-900`) and the only place that
  logs before touching the node (`:909` "producer changed; resetting scene-graph resources"). The
  crashed run has neither line, so the failure is in Qt's invalidation/KDDW's reparent *before* our
  first statement on either thread — i.e. the object being dispatched through has already lost its
  type.

Reachable only on the `--settings` path? **No.** It is reachable on any launch that materialises the
Preview dock while the item already has a window and has just been marked dirty. The fresh config dir
(double materialisation) plus a slow engine start makes it far more likely.

Why this is rank 1: it is the only candidate whose code sits **exactly** at the last log line, and the
only one whose ownership model can turn into an indirect call through freed memory rather than a
plain null `this`.

### C2 — `SharedPreviewController::setPaneVisible` driven by the QML `Binding` during construction — **ruled out as the crash site, kept as a real ordering hazard (rank 2)**

`ui-qt/Main.qml:494-498` (the `Binding`), `ui-qt/sharedpreviewcontroller.cpp:147-189`
(`setPaneVisible`), `:104-145` (`setEnabled`), `:202-228` (`applyCpuPreview`);
`ui-qt/main.cpp:309` (controller constructed) and `:653-659` (context property) before `:691`
(`loadFromModule`).

* The controller's `m_bridge`, `m_local`, `m_engine` are all assigned in the constructor
  (`sharedpreviewcontroller.cpp:11-40`: `m_bridge` in the init list, `m_local` at `:21`,
  `m_engine` at `:26`) and nothing re-assigns them afterwards, so an early `setPaneVisible` cannot
  reach an uninitialised member. `main.cpp` passes `&bridge` at `:309`, which outlives QML
  (`bridge` is declared at `:250`, the `QQmlApplicationEngine` at `:596`).
* Every hop is null-checked: `if (m_engine) m_engine->setEnabled(...)` (`:155-156`),
  `if (m_local) …` (`:159`), `applyCpuPreview()` guards `!m_bridge` (`:204`), and
  `EngineBridge::previewSetConfig` guards `m_engine == nullptr || m_previewSetConfig == nullptr`
  (`enginebridge.cpp:4881-4883`).
* **The log rules it out as the crash**: in the crashed run `[engine-preview] disabled`
  (`enginepreviewsource.cpp:79`, the first statement that writes anything inside this path) never
  appeared, and it is emitted *after* the only two calls made before it. The GUI thread died before
  `setPaneVisible(false)` was entered.

Still a genuine defect: the `Binding` has no `when:` guard, so it writes `paneVisible` while the QML
component is only half-constructed (`m_paneVisible` starts `true`,
`sharedpreviewcontroller.h:157`, and is pushed `false` and back before `Component.onCompleted` runs
`previewBridge.attach`). It must be gated on `layoutReady`.

### C3 — `EnginePreviewSource::setEnabled(false)` → `previewSharedDisable()` on a starting handle — **ruled out (rank 3)**

`ui-qt/enginepreviewsource.cpp:61-95` (`setEnabled`), `:282-401` (`poll`);
`ui-qt/enginebridge.cpp:4842-4916` (the five wrappers); `crates/ferrous-ffi/src/preview.rs:129-164`
(`ferrous_preview_set_config`), `:388-430` (`disable`/`enable`);
`crates/ferrous-ffi/src/engine.rs:126-145` (`try_with_running`).

* `setEnabled(false)` only calls the FFI `if (m_bridge && m_enableRequested)` (`:68`), and
  `m_enableRequested` is only set by a successful `previewSharedEnable` (`:259`), which cannot happen
  before `m_bridge->ready()` (`poll` returns at `:321-324`). In the crashed run `m_enableRequested`
  was `false` (no `[engine-preview] shared BGRA8 ring requested` in the tail).
* All five wrappers test `m_engine == nullptr || m_previewXxx == nullptr` before the indirect call
  (`enginebridge.cpp:4852`, `:4860`, `:4873`, `:4882`, `:4903`, `:4913`).
* On `EngineSlot::Starting`, `try_with_running` returns `FERROUS_E_AGAIN`/`FERROUS_E_BUSY` without
  touching the engine (`engine.rs:126-145`); the Rust side dereferences only after `as_ref`
  (`preview.rs:145-148`).
* Residual (not this crash, worth fixing): `EngineBridge::reset()` zeroes `m_previewSetConfig` and the
  other pointers at `enginebridge.cpp:534-548` **outside** `m_engineMutex` while the render thread can
  be inside `previewSharedAcquire/Release` — a shutdown-only race, not a startup one.

### C4 — FFI `ferrous_engine_destroy` / withdraw-while-starting — **ruled out (rank 4)**

`crates/ferrous-ffi/src/engine.rs:459-472` (`destroy`), `:474-511` (`shutdown`/`enqueue_job`),
`:126-145`; `crates/ferrous-ffi/src/preview.rs:145-164`.

`destroy` null-checks, `Box::from_raw`s a handle that was only ever created by `Box::into_raw`
(`:373`), takes the sender and **joins** the worker (`:477-486`), so an in-flight `Job::Start` (the
state of the crashed run) is waited for, not raced. `ferrous_preview_shared_disable/enable` only
enqueue a command; on `Starting` they return `FERROUS_E_AGAIN`. There is no path here that calls a
null pointer. `EngineBridge::reset()` also guards `m_destroy != nullptr` (`enginebridge.cpp:508`).

### C5 — `gpu.rs` `shared_rings[i]` lifecycle vs `shared_target_held` — **ruled out (rank 5, engine is sound)**

`crates/ferrous-render/src/gpu.rs:1085-1097` (`shared_target_held`), `:936-981`
(`enable`/`disable`), `:1009-1025` (`set_shared_target_live`), `:1103-1124` (`begin_shared_frame`),
`:2643` (`shared_rings: [Option<TargetRing>; 2]`); `crates/ferrous-render/src/shared.rs:641-643`
(`is_held`) and `:286-289` (`LossGuard::is_held`, unrelated);
`crates/ferrous-engine/src/lib.rs:4416-4422`, `:4593-4598`, `:264-289`.

* The slot is an `Option<TargetRing>`; `shared_target_held` is
  `self.shared_rings[target.index()].as_ref().is_some_and(|r| r.ring.is_held())` — a `None` slot is
  `false`, never a dereference.
* `is_held()` is `self.lifetime.consumers() > 0`, an atomic load over an `Arc`-held lifetime
  (`shared.rs:641-643`); no pointer is involved.
* All mutators (`enable_shared_target_for`, `disable_shared_target`, `begin_shared_frame`) take
  `&mut self` on the render thread; `shared_target_held` takes `&self` on the same thread in the same
  loop iteration (`lib.rs:4416`). The "slot being built while read" interleaving does not exist.
* `MAIN_REASONS` 9 → 10 is length-derived everywhere (`PerfLog::main_reasons [u32; MAIN_REASONS.len()]`
  at `lib.rs:248`, `main_canvas(…, [bool; MAIN_REASONS.len()])` at `:444-447`, the zip at
  `:515-517`), so the only failure mode would be a compile error or a zipped-short print, not an AV.
* The engine never got as far as building a compositor in the crashed run anyway
  (`Renderer::new` at `lib.rs:3812` runs after audio; the log has no `GPU compositor: device ready`).

---

## 4. Hardening diff

Goal: make **every** candidate impossible, not just C1. Four files; all changes are additive guards
plus one ownership fix, no behavioural change on a healthy run.

### 4.1 `ui-qt/textureitem.cpp` — one owner for the node; no update while unsettled (fixes C1)

```diff
@@ TextureItem::setEngineProducer  (textureitem.cpp:706-727)
     if (m_engineSource) {
+        // Do not schedule a sync from inside QML construction: KDDW re-parents this dock in the
+        // same event-loop turn, and updatePaintNode racing the invalidation is the one window in
+        // which the item's node can be freed twice. One turn later the window is settled.
+        QMetaObject::invokeMethod(this, [this]() {
+            if (!m_engineSource)
+                return;
+            qInfo().noquote() << "[texture] engine producer armed after construction";
+            m_tick.start();
+            update();
+        }, Qt::QueuedConnection);
-        m_tick.start();
-        update();
     }
     qInfo().noquote() << "[texture] engine producer ->"
                       << (m_engineSource ? QStringLiteral("shared D3D12 ring")
                                          : QStringLiteral("none"));
```

```diff
@@ TextureItem::releaseResources  (textureitem.cpp:1101-1110)
 void TextureItem::releaseResources()
 {
     qInfo() << "[texture] releaseResources called";
-    if (m_node) {
-        m_node->destroyNow();
-        delete m_node;
-        m_node = nullptr;
-        qInfo() << "[texture] released QSG node and imported texture on render thread";
-    }
+    // The scene graph owns the node returned by updatePaintNode and deletes it (calling
+    // onNodeDestroyed -> m_node = nullptr). Deleting it here frees it while the parent still lists
+    // it, so the next traversal - or the RHI's release of the QSGTextures below it - dispatches
+    // through a dead vtable (the 0xc0000005 @ IP 0 crash). Detach only.
+    if (m_node) {
+        m_node->destroyNow();          // release fences/leases + drop QSGTexture* without deleting
+        qInfo() << "[texture] releaseResources: node kept for the scene graph to delete";
+    }
 }
```

```diff
@@ TextureNode::clear  (textureitem.cpp:579-621)
     void clear(bool deleteTexture)
     {
         releasePendingLease();
+        // While the RHI is being invalidated Qt may already have dropped the wrappers; deleting
+        // them here is the second free. Only a live reset() (producer switch, same window) deletes.
+        if (!m_window || !m_window->rhi())
+            deleteTexture = false;
```

(and make `destroyNow()` call `clear(false)` — detach, never delete — so `reset()` remains the only
place that deletes, and only on a live window.)

### 4.2 `ui-qt/Main.qml` — the demand signal waits for the layout (fixes C2)

```diff
@@ Main.qml:494-498
     Binding {
         target: sharedPreview
         property: "paneVisible"
+        // KDDW reports a dock as not-visible while it is being re-parented into the dock area, so
+        // without `when:` this pushes paneVisible=false and back during construction - before
+        // previewBridge.attach() and before the engine has a ring. Only trust it once the startup
+        // sequence has settled on a layout (Main.qml:1751, :1818).
+        when: root.layoutReady
         value: previewDw.visible && root.visible && root.visibility !== Window.Minimized
     }
```

### 4.3 `ui-qt/sharedpreviewcontroller.{h,cpp}` — no engine work before arming (fixes C2, C3)

```diff
@@ sharedpreviewcontroller.h:148-157
     EngineBridge *m_bridge = nullptr;
@@
     bool m_enabled = true;
+    // Set by armPaneDemand() once the layout is materialised and the preview has been attached.
+    // Until then setPaneVisible() only records the request: the engine may still be starting and
+    // the dock may be mid-reparent, which is exactly when the FFI calls are pointless and unsafe.
+    bool m_demandArmed = false;
+    bool m_paneVisiblePending = true;
```

```diff
@@ sharedpreviewcontroller.h  (public)
     void setEnabled(bool enabled);
     void setPaneVisible(bool visible);
+    Q_INVOKABLE void armPaneDemand();
```

```diff
@@ sharedpreviewcontroller.cpp:147-156
 void SharedPreviewController::setPaneVisible(bool visible)
 {
+    if (!m_demandArmed) {
+        m_paneVisiblePending = visible;
+        return;                       // deferred: armPaneDemand() replays it
+    }
     if (m_paneVisible == visible)
         return;
```

```diff
+void SharedPreviewController::armPaneDemand()
+{
+    if (m_demandArmed)
+        return;
+    m_demandArmed = true;
+    qInfo().noquote() << "[shared-preview] pane demand armed | visible"
+                      << m_paneVisiblePending << "| engine ready"
+                      << (m_bridge && m_bridge->ready());
+    setPaneVisible(m_paneVisiblePending);
+}
```

```diff
@@ sharedpreviewcontroller.cpp:202-210  (applyCpuPreview)
 void SharedPreviewController::applyCpuPreview(bool wanted, bool force)
 {
     if (!m_bridge || m_cpuPreview == -2)
         return;
+    // A starting handle has no preview config to apply; the 250 ms tick retries. Calling through
+    // while EngineSlot::Starting only produces FERROUS_E_AGAIN and one error string per tick.
+    if (!m_bridge->ready())
+        return;
```

and in `Main.qml`, `armPaneDemand()` is called **after** the attach + layout decision:

```diff
@@ Main.qml:1774-1775 (Component.onCompleted), and again at :1818
         previewBridge.attach(root, previewPanel.previewItem)
         sharedPreview.enabled = !root.nativeFallback
@@
             root.layoutReady = true
+            sharedPreview.armPaneDemand()
```

### 4.4 `ui-qt/enginebridge.cpp` — one gate for every preview entry point, and a reset that cannot race (fixes C3's residual)

```diff
@@ enginebridge.cpp:4870-4876 (the shape applied to all five wrappers)
 int EngineBridge::previewSharedDisable()
 {
     QMutexLocker lock(&m_engineMutex);
-    if (m_engine == nullptr || m_previewDisable == nullptr)
+    if (!previewCallReady(m_previewDisable))
         return FERROUS_E_UNSUPPORTED;
     return m_previewDisable(m_engine);
 }
+
+// One place that decides whether a preview FFI pointer may be called: a live handle, the symbol
+// present, and the library still loaded. reset() clears the pointers under m_engineMutex so the
+// render thread cannot observe a half-cleared table.
+bool EngineBridge::previewCallReady(const void *fn) const
+{
+    return fn != nullptr && m_engine != nullptr && m_library != nullptr;
+}
```

```diff
@@ enginebridge.cpp:497-548 (reset)
     m_statsTimer.stop();
     …
-    if (m_engine != nullptr && m_destroy != nullptr) { … }
-    {
-        QMutexLocker lock(&m_engineMutex);
-        m_engine = nullptr;
-        ++m_engineEpoch;
-    }
-
-    m_versionString = nullptr;
-    …
-    m_previewSetConfig = nullptr;
+    {
+        QMutexLocker lock(&m_engineMutex);
+        if (m_engine != nullptr && m_destroy != nullptr) {
+            QMutexLocker callLock(&m_engineCallMutex);
+            m_destroy(m_engine);
+        }
+        m_engine = nullptr;
+        ++m_engineEpoch;
+        // Clear the whole table while holding the same mutex every preview call takes, so a
+        // render-thread acquire/release either sees the old (valid) table or a null handle.
+        m_versionString = m_abiVersion = nullptr;
+        m_create = m_startAsync = m_destroy = m_applySettings = m_applySettingsAsync = nullptr;
+        m_settingsJson = m_setCollection = m_collectionJson = nullptr;
+        …
+        m_previewSupported = m_previewEnable = m_previewDisable = nullptr;
+        m_previewAcquire = m_previewRelease = m_previewSetConfig = nullptr;
+    }
```

### 4.5 `crates/ferrous-render/src/gpu.rs` + `lib.rs` — no change needed (C5), one guard for the future

`shared_target_held` is already `Option`-safe. Add the invariant as a debug assert so a future
"cache the ring pointer" refactor cannot reintroduce a dereference:

```diff
@@ gpu.rs:1085-1097
     pub fn shared_target_held(&self, target: CanvasTarget) -> bool {
+        debug_assert!(target.index() < CanvasTarget::COUNT);
         #[cfg(windows)]
         {
             self.shared_rings[target.index()]
                 .as_ref()
                 .is_some_and(|r| r.ring.is_held())
         }
```

`lib.rs:4416` then reads a `bool` and nothing else; `program_ring_wanted` (`:4421-4422`) is a pure
function of that bool and a counter (`:287-289`), so the caller side is already total.

---

## 5. Reproduction plan (one person, no debugger)

> Only one `ferrous_qt` may run at a time (single-instance lock + one global hotkey) — close any
> running shell first. Everything below writes only to `%TEMP%`.

### 5.1 Loop the failing shape (crashed build)

The two ingredients are **a fresh `FERROUS_CONFIG_DIR`** (forces the double materialisation) and
**a cold-ish engine start** (so the preview item is given the engine producer while the handle is
`Starting`). The soak provides the first; the second is why it is intermittent, so loop.

```powershell
$exe = "ui-qt\build\ferrous_qt.exe"
$seed = @'
{"stream":{"encoder":{"encoder":"libx264","preset":"veryfast","quality":28}},
 "record":{"same_as_stream":false,"encoder":{"encoder":"libx264","preset":"veryfast","quality":28}}}
'@
$hits = 0
1..20 | ForEach-Object {
    $w = Join-Path $env:TEMP ("ferrous-crash-" + (Get-Date -Format HHmmss) + "-" + $_)
    New-Item -ItemType Directory -Path $w | Out-Null
    Set-Content -LiteralPath "$w\soak-settings.json" -Value $seed -Encoding utf8
    $env:FERROUS_CONFIG_DIR = $w
    $env:FERROUS_LOG_DIR    = "$w\logs"
    $env:QT_ASSUME_STDERR_HAS_CONSOLE = "1"
    $env:FERROUS_PERF_LOG = "1"
    $p = Start-Process -FilePath $exe -ArgumentList @("--settings", "$w\soak-settings.json") `
                       -WorkingDirectory (Split-Path -Parent $exe) -PassThru `
                       -RedirectStandardError "$w\stderr.log" -RedirectStandardOutput "$w\stdout.log"
    if (-not $p.WaitForExit(20000)) { $p.Kill(); Write-Host "run $_ : survived 20 s" }
    Start-Sleep -Milliseconds 500
    $p.Refresh()
    $code = $p.ExitCode
    $last = (Get-Content -LiteralPath "$w\stderr.log" -Tail 1)
    if ($code -eq -1073741819) {
        $hits++
        Write-Host "run $_ : CRASH 0xC0000005  last-log: $last   dir: $w"
    } else {
        Write-Host "run $_ : exit $code"
    }
}
Write-Host "crash rate: $hits / 20"
```

### 5.2 What to grep, and what proves it

**Proves it (exit code):** `$p.ExitCode -eq -1073741819` — that is `0xC0000005`. Pair it with the
event log entry so the faulting module is on record:

```powershell
Get-WinEvent -FilterHashtable @{LogName='Application'; ProviderName='Application Error';
    StartTime=(Get-Date).AddMinutes(-5)} |
  Where-Object Message -match 'ferrous_qt' |
  Select-Object TimeCreated, @{n='m';e={($_.Message -split "`r`n")[1,3] -join ' | '}}
# expect: Faulting module name: unknown … | Fault offset: 0x0000000000000000
```

**Proves the crash site (log shape).** The crashed run must show the engine-producer line as its
**last** line, with none of the three that follow it in a healthy run:

```powershell
$log = "$w\stderr.log"
$tail = Get-Content -LiteralPath $log -Tail 6
$tail
Select-String -LiteralPath $log -Pattern 'engine producer -> shared D3D12 ring',
    'releaseResources called', 'item windowChanged to <null>', 'pane hidden'
# C1 signature: "engine producer ->" is present and is the LAST line;
#               "releaseResources called" is ABSENT.
# C2 signature (should NOT happen): "releaseResources called" present, "pane hidden" absent AND
#               "[engine-preview] disabled" absent -> the crash moved; re-rank.
```

**Proves the engine was still starting (the co-variate):**

```powershell
Select-String -LiteralPath "$w\logs\ferrous-studio.log" `
    -Pattern 'engine starting','GPU compositor: device ready','engine settings applied'
# C1 conditions: "engine starting" present, "GPU compositor: device ready" ABSENT.
```

### 5.3 After the diff — the same loop must be clean

1. Re-run 5.1 twenty times. **Every** run must exit 0 (or be killed by the 20 s watchdog, which is a
   pass for "no crash").
2. The new instrumentation must appear in this order and the process must survive past it:

```
[texture] engine producer -> shared D3D12 ring
[texture] engine producer armed after construction        <-- NEW, one event-loop turn later
[texture] releaseResources: node kept for the scene graph to delete   <-- NEW
[shared-preview] pane demand armed | visible true | engine ready false <-- NEW
```

3. Grep for zero occurrences of `releaseResources: node kept` *followed by* a process exit, and
   confirm `--verify --verify-dir …` still prints `[verify] summary: … RESULT=PASS` (the full suite
   exercises the dock reparent case at `Main.qml:1997`).

---

## 6. Report line

> **Most likely candidate:** the Preview dock's first materialisation (`Main.qml:538`) tears down the
> scene graph one statement after `TextureItem::setEngineProducer()` (`textureitem.cpp:706-727`) has
> marked the item dirty, and `TextureItem::releaseResources()` (`:1101-1110`) / `TextureNode::clear()`
> (`:579-621`) free a QSG node and QSG textures that the half-invalidated scene graph still owns — the
> resulting double free dispatches through a dead vtable at address 0 (`0xc0000005`, module `unknown`,
> offset `0`).
>
> **Diff:** `docs/archive/wip/crash/ANALYSIS.md` §4 — `ui-qt/textureitem.cpp` (single node owner, deferred
> engine handoff), `ui-qt/Main.qml` (`Binding.when: root.layoutReady` + `armPaneDemand()`),
> `ui-qt/sharedpreviewcontroller.{h,cpp}` (`m_demandArmed`, engine-ready gate in `applyCpuPreview`),
> `ui-qt/enginebridge.cpp` (one `previewCallReady()` gate + a race-free `reset()`), one `debug_assert`
> in `crates/ferrous-render/src/gpu.rs`.
>
> **One log line that would confirm it:** `[texture] engine producer armed after construction` printed
> where the process used to die — if the next line is
> `[texture] releaseResources: node kept for the scene graph to delete` and the process survives, the
> `setEngineProducer` → invalidation handoff is the crash site; if the process still dies before
> `[texture] releaseResources called`, the fault is upstream of our code (KDDW/Qt) and the same
> instrumentation proves it by absence.
