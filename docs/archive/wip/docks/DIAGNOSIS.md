# Blank dock area at startup — diagnosis

Scope: `ui-qt/Main.qml`, `ui-qt/docklayoutcontroller.{h,cpp}`, KDDW 2.5.1
(`D:\KDDockWidgets`). Read-only analysis; no build, no run, nothing outside this
folder was modified.

## Root cause (one sentence)

`buildDefaultLayout()` only fills KDDW's **registry/model**; no step in the boot
sequence ever **applies** that layout (`restoreOnStartup()` is the only applier,
and it returns early — no file, or the file refused by the all-closed guard), so
the dock area reaches its first real layout pass with nothing attached, the
workspace reports zero open panels from then on, every save is refused by the
empty-workspace guard, no envelope is ever written, and every launch repeats the
blank window.

> Line numbers for `Main.qml` cite the 07:45 tree that was read for this
> analysis; the working tree was changed by another lane at 07:59-08:05
> (`ui-qt/Main.qml` 08:05, `ui-qt/docklayoutcontroller.cpp` 07:59) with the fix
> described below. See "Working-tree status".

## Evidence used (read-only, on this machine)

| File | What it is |
|---|---|
| `%LOCALAPPDATA%\Temp\ferrous-soak-config-20261205-074024\ferrous-qt.stderr.log` | **normal** launch, 63 s, no layout file (`[migrate] discovery: none`) |
| `target\qt-package\verify\launch-stderr.log` | **normal** launch of the packaged 2026-12-05 build, ~5 s, no layout file |
| `%LOCALAPPDATA%\Temp\opencode\seed-test{2,3,4}.err` | normal launches **with** a layout file (restore succeeds) |
| `ui-qt\build\verify-preview-after\shell.log` | older normal launch, restore **and** save succeed |
| `%LOCALAPPDATA%\Temp\opencode\boot*.err`, `lc*.err`, `layout-check*.err` | the runs behind "the timer never logs" — all launched with `--quit-after 7…9` |
| `ui-qt\build\verify\13-docked-default.png` | verify case 23: docks present |
| `%LOCALAPPDATA%\Temp\opencode\fix-layout-wipe.ps1` | the three guards that were added to this code (confirms the empty workspace at exit is the reproduced fact) |

The three startup lines that matter, side by side:

```
# failing: no envelope on disk  (soak log, packaged launch)
[layout] resize preview 1010x580 -> 840x580          <- fitDefaultColumns() ran
[layout] captured default layout 31503 bytes         <- captureDefault() ran
[layout] no saved layout at …\dock-layout.json - keeping the default
[layout] save skipped: no open panels (file left as it was)

# working: envelope on disk  (verify-preview-after/shell.log, seed-test2/3/4)
[layout] resize preview 1010x580 -> 840x580
[layout] captured default layout 30808 bytes
[layout] restored …\dock-layout.json version 16      <- LayoutSaver applied a layout
[layout] saved …\dock-layout.json 34029 bytes, version 17
```

Same binary, same timer, same default builder. The only difference between the
two states is **whether a `LayoutSaver` pass ran**.

---

## 1. Why `panelReport()` says `open: true` and `openCount` is 0 seconds later

They measure two different things, and the boot only ever does the first.

* `Main.qml:528-579` `buildDefaultLayout()` calls `DockingArea.addDockWidget()` /
  `addDockWidgetAsTab()`. That reaches
  `MainWindowInstantiator::addDockWidget()` →
  `Core::MainWindow::addDockWidget()` → `DropArea::_addDockWidget()`
  (`D:\KDDockWidgets\src\core\DropArea.cpp:202-255`), which creates a
  `Core::Group`, calls `group->addTab(dw)` and then `addWidget(group->view(), …)`.
* `Group::insertWidget()` (`core\Group.cpp:259-300`) ends with
  `dockWidget->d->setIsOpen(true)` (**`Group.cpp:289`**).
* `DockWidget::isOpen()` is nothing but that flag:
  `return d->m_isOpen;` (**`core\DockWidget.cpp:423-426`**), cleared only by
  `setIsOpen(false)` (`:1155-1188`) ← `Private::close()` (`:805-855`).

So the report at `Main.qml:1765` (`qml: [boot] after buildDefaultLayout: …`,
see `boot3.err:118`) is a report of the **model**, taken while the QML
`KDDW.DockingArea` has not been laid out at all: the embedded `MainWindow` view
is created in `MainWindowInstantiator::componentComplete()`
(`src\qtquick\MainWindowInstantiator.cpp:190-231`) and only gets a real geometry
from its first layout pass (which the same log shows happening ~60 ms later, in
the `[layout] resize preview 1010x580 -> 840x580` line — `panelWidth()` reads
`dock->sizeInLayout()`).

The only operation in the whole stack that turns that model into **attached dock
views** is `LayoutSaver::restoreLayout()`
(`D:\KDDockWidgets\src\LayoutSaver.cpp:602-729`): it clears the live layout
(`:654` → `DockRegistry::clear()` → `dw->forceClose()`,
`core\DockRegistry.cpp:676-698`), then re-inserts every dock from the JSON
(`mainWindow->deserialize(mw)`, `DockWidget::deserialize`, `Group::insertWidget`
→ `setIsOpen(true)`). The boot captures the default
(`docklayoutcontroller.cpp:1169-1177`) but never feeds it back to `restoreLayout`
— see §4.

Consequence, exactly as observed: dozens of "open" model flags at
`Component.onCompleted`, and by the first save the registry no longer reports an
open dock, because those docks were inserted into a not-yet-laid-out dock area
and the frontend's first real layout pass is what decides what survives. (The
exact pruning inside KDDW's QtQuick frontend is inferred from the code above;
what is *measured* is the flag flip, and that any run where a `LayoutSaver` pass
ran does not have it — hence the fix and the check in "First thing to check".)

## 2. Why the 60 ms `startupLayoutTimer` "never fires"

It fires. It has always fired. The `console.log` you added is not the timer's
only output — `fitDefaultColumns()`, `captureDefault()` and `restoreOnStartup()`
each print a C++ line, and every long-lived normal launch contains all three
(`seed-test*.err:167-168`, soak log, packaged `launch-stderr.log:3799-3801`):

```
[layout] resize preview 1010x580 -> 840x580      <- Main.qml:1811 fitDefaultColumns()
[layout] captured default layout 31503 bytes     <- Main.qml:1813 captureDefault()
[layout] no saved layout at …                    <- Main.qml:1816 restoreOnStartup()
```

The `[boot] startupLayoutTimer` line only appears in a run that lives past the
first frame. The logs that lack it are either the lifecycle stress runs, which
cannot reach it, or the earlier `seed-test*` runs, whose `[boot]` logs did not
exist yet:

* `%TEMP%\opencode\boot.err :  [test] quitting after 8 ms` (`boot3.err`: 7 ms,
  `lc1..3.err`: 8-9 ms).
* `--quit-after` becomes `QTimer::singleShot(quitAfterMs, …)` at
  `ui-qt\main.cpp:296-301`, which runs **before** the QML engine loads
  (`qml.loadFromModule()` at `main.cpp:691`). Its 7 ms deadline is therefore
  spent *before* the ~450 ms QML construction, so it is long overdue when
  `app.exec()` starts (`main.cpp:993`) and fires on the first event-loop
  iteration — that is the `[test] quitting after 7 ms` line printed 7 ms after
  `[startup] window shown at 456 ms`.
* `Component.onCompleted` armed the 60 ms timer at the end of that same
  construction (`Main.qml:1799`), i.e. due roughly 60 ms *after* the loop starts.
  `QCoreApplication::quit()` ends the loop first, so the timer is never reached.
* The same runs save only **twice** (`boot3.err:144-145` = `onClosing` +
  `aboutToQuit`) and never at 3 s — which is why "every save reports openCount 0"
  in those logs: they are shutdown saves, and KDDW closes every dock during
  window close (the very behaviour documented at `Main.qml:1737-1738`).

So both "the timer never logs" and "the 3 s autosave sees 0" were measured on
runs that exited 7-9 ms after the window appeared and never ran the timer or the
autosave. In a run that reaches the first frame (>= ~600 ms) the timer's C++
effect lines are present every time.

(Runs `seed-test2/3` show `qml:` lines for `[settings]` but no `[boot]` lines:
those logs predate the `[boot]` `console.log`s, which is consistent with the
"we added a console.log" note. `console.log` does reach stderr in this setup —
`boot3.err:71,118` — so this is not a logging-category problem.)

## 3. Is the dock area given a real size? Are the panels open but zero-sized?

The dock area is sized, and no, this is not a zero-size layout:

* `Main.qml:1436-1440` `KDDW.DockingArea { Layout.fillWidth: true; Layout.fillHeight: true }`
  inside the `ColumnLayout` at `Main.qml:1149-1735`, with only the 54 px toolbar,
  a `visible:false` banner and the 26 px status bar around it.
* The dock area's own size is proven by the very first thing the timer does:
  `[layout] resize preview 1010x580 -> 840x580` — `fitDefaultColumns()`
  (`Main.qml:585-592`) measured `dockLayout.panelWidth("preview") == 1010` and
  resized it with `dock->resizeInLayout()` (`docklayoutcontroller.cpp:1657-1674`).
* The preview guest then asks the shared ring for `QSize(814, 458)` /
  `QSize(857, 482)` (`[texture] requested producer size …` in the soak and
  packaged logs), i.e. it has a real rect in a real layout.
* `View::View()` seeds `_setSize({800, 800})` (`src\qtquick\views\View.cpp:160`)
  and `MainWindow::makeItemFillParent(this)` (`src\qtquick\views\MainWindow.cpp:72`)
  fills the `DockingArea` item, so the KDDW main window is not an unsized orphan.

What *is* true is timing: at `Component.onCompleted` (`Main.qml:1762-1800`) the
dock area has **not** had its first layout pass yet — that happens later, in the
same window, which is why the C++ sizing lines appear *after* the first frame in
every log. That is precisely why building a layout there can only ever be a
model operation.

## 4. What actually "closes" the docks between startup and the first autosave

Nothing closes them. The four candidates in the brief, checked against the logs:

| Candidate | Verdict |
|---|---|
| `close()` calls at startup | Only the seven deliberately closed-by-default tabs — `Browser`, `TikTok`, `Ferrous Link`, `Soundboard`, `TikTok Chat`, `Multiview`, `Vertical` (`Main.qml:548, 551, 560, 565, 568, 573, 578`). They are closed *by design* and the report at `[boot] after buildDefaultLayout` shows exactly those seven `open:false` (`boot3.err:118`). |
| `visible: false` on panels | None. The only `visible: false` items are the verify-only `SourcePicker` (`Main.qml:8091`) and a `PreviewPanel` overlay child. |
| `updateStatsVisibility()` | Only flips `StatsBridge::setDockVisible()` (`Main.qml:504-508` → `statsbridge.h:441`). The `[stats] docks opened/closed | sampling on/off` lines in every log are that bridge's sampling state, not KDDW closes. |
| migration prompting | Not the cause: the soak (and the packaged launch) log `[migrate] discovery: none`, and `applyPlanJson()` (`docklayoutcontroller.cpp:1206-1435`, which *does* `forceClose()` every open dock at `:1310-1316`) only runs on an explicit **Import** (`migratebridge.cpp:988`). It can make it worse, but it is not required. |
| layout restores | **This is the one that matters — by its absence.** `restoreOnStartup()` (`docklayoutcontroller.cpp:1057-1071`) is the only call in the boot that could apply a layout (`Main.qml:1816`), and it returns early in two silent cases:<br>• `if (!available())` at `:1063-1068` — no envelope on disk (the clean case, soak log);<br>• the all-closed refusal at `:1097-1106` — the envelope a previous exit wrote (the case the user saw: "a layout file written earlier had all 17 panels open:false").<br>Both returns leave the freshly built default **unapplied**, and nothing else in the boot applies it. `captureDefault()` is a snapshot; `applyDefault()` (`:956-973`) is only ever reached from a *failed* restore (`:1131-1143`) or the Layout→Reset menu item (`Main.qml:1246`). |

The proof that the divergence is exactly "did a layout get applied" is the
`verify-preview-after` log above: with an envelope, `[layout] restored …` and
then `[layout] saved …`; without one, no restore line and
`[layout] save skipped: no open panels` — the save guard at
`docklayoutcontroller.cpp:1005-1018` then keeps the file from ever being
(re)written, so the next launch starts in the same state. Note this also means
the three guards from `fix-layout-wipe.ps1` (isolated path, refuse empty save,
refuse empty restore) can never heal a launch that never had a layout applied:
the guard protects the *file*, not the *current session*, which never had a
layout in the first place.

An earlier note in `docs/archive/wip/startup/DIFF.md` reaches the same "nothing applies
the captured default" conclusion. Two corrections to it: the timer does run (and
its C++ lines are the evidence), and the `console.log` is not a
logging-category artefact — it is the `--quit-after` runs.

---

## Working-tree status (important)

This analysis started against the 12/5 07:45 tree. **While it was being written,
another lane landed the same ordering fix** in the working tree
(`ui-qt/Main.qml` 08:05, `ui-qt/docklayoutcontroller.cpp` 07:59): `layoutReady`,
an autosave gated on it, `captureDefault()` before the restore, and

```qml
            const restored = !verifyMode && !benchMode && dockLayout.restoreOnStartup()
            if (!restored)
                dockLayout.resetToDefault()
            root.layoutReady = true
            migrateBridge.startAutoPrompt()
```

plus the `restoreOnStartup()` guard for an empty `m_defaultLayout`. That is the
root-cause fix (apply the captured default when there is nothing to restore) and
the four answers above are what justifies it. The `[boot]` `console.log`s have
also been dropped from `Component.onCompleted`.

What is therefore **left** to do is the observability that makes the fix
verifiable without a screenshot, and two behavioural consequences to check.

### Remaining minimal diff (proof line only)

```diff
--- a/ui-qt/docklayoutcontroller.cpp
+++ b/ui-qt/docklayoutcontroller.cpp
@@ -1196,7 +1196,19 @@
     }
     setStatus(QStringLiteral("default layout applied"));
-    qInfo().noquote() << "[layout] reset to default";
+    // The startup sequence now ends here on a launch with nothing to restore, so
+    // this line is the assertion that the layout was really materialised: an
+    // applied default must report the ten open docks it was captured with (seven
+    // tabs are closed by design). "open 0 of 17" means the snapshot itself was
+    // empty and the capture, not the apply, is what to fix next.
+    int open = 0;
+    if (auto *registry = KDDockWidgets::DockRegistry::self()) {
+        for (const QString &name : panelNames()) {
+            if (auto *dock = registry->dockByName(name); dock && dock->isOpen())
+                ++open;
+        }
+    }
+    qInfo().noquote() << "[layout] reset to default | open" << open << "of"
+                      << panelNames().size() << "|" << layoutSummary();
     return true;
 }
```

(`DockRegistry.h` is already included at `docklayoutcontroller.cpp:7`, and
`layoutSummary()` exists at `:1676-1689`.)

### Two consequences of the landed change to check

1. **`captureDefault()` can capture an empty layout.** It runs at +60 ms, i.e.
   while the dock area is getting its first real geometry (the sizing lines in
   every log appear at about the same moment). If the capture loses that race,
   `m_defaultLayout` holds a layout with no frames, `resetToDefault()` fails with
   *"default layout was not captured"* (status `reset failed`), and the window is
   blank again — only now with a `[layout] reset failed` status instead of a blank
   one. The `[layout] captured default layout <N> bytes` line is the canary: `N`
   must be ~30000 (measured: 31503 on this machine), never two digits.
2. **`--verify` no longer restores a fixture** (`!verifyMode` in the new
   condition), which is what its own comment always claimed. Verify's case 23 now
   screenshots the captured default, so a verify run is the cheapest regression
   test for point 1: if the capture were empty, case 23 would be a dark
   rectangle.

---

## Verification plan

Run from a console (a GUI-subsystem exe prints `qml:` only with this set):

```powershell
$env:QT_ASSUME_STDERR_HAS_CONSOLE = "1"
Remove-Item "$env:APPDATA\Ferrous\Ferrous Studio Qt Shell\dock-layout.json" -ErrorAction SilentlyContinue
ui-qt\build\ferrous_qt.exe 2> boot-fixed.err
```

Do **not** pass `--quit-after`: it is a lifecycle stress hook whose single-shot
(7-9 ms in the logs that "proved" the timer never fires) is due long before the
60 ms `startupLayoutTimer`, so the process exits without ever running it
(`main.cpp:296-301`, `Main.qml` `startupLayoutTimer.start()`). Let the app live
>= 5 s, then close it.

### 1. First launch, no envelope — the fix

`boot-fixed.err` must contain, in this order:

```
[layout] resize preview ... -> ...
[layout] captured default layout <N> bytes           N ~30000, never ~100
[layout] no saved layout at ... - keeping the default
[layout] reset to default | open 10 of 17 | panels=17/17 groups=7 floating=0
[layout] saved C:\...\dock-layout.json <bytes> bytes, version 1    <- after ~3 s
```

* `open 10 of 17` is the assertion: ten open is the default, the other seven are
  the closed tabs from `Main.qml:548-578` (see the report in `boot3.err:118`).
* `[layout] saved ... version 1` **replaces** `[layout] save skipped: no open
  panels`. Still seeing "save skipped" means step 2 of "first thing to check".
* Visually: Scenes / Sources / Preview / Controls / Properties (VST3 + Filters
  tabs) / Mixer / Stats (Performance tab), with tabs and title bars — not a dark
  rectangle.

### 2. Second launch — the envelope round-trips

```powershell
(Get-Content "$env:APPDATA\Ferrous\Ferrous Studio Qt Shell\dock-layout.json" -Raw |
   ConvertFrom-Json).workspace.openCount          # expected 10
```

and the log shows `[layout] restored ...\dock-layout.json version 1` with **no**
`reset to default` line (the apply is not reached, as intended).

### 3. The refused-file case (the one that produced the blank window)

Make the envelope say everything is closed, then launch:

```powershell
$p = "$env:APPDATA\Ferrous\Ferrous Studio Qt Shell\dock-layout.json"
$j = Get-Content $p -Raw | ConvertFrom-Json
$j.workspace.panels | ForEach-Object { $_.open = $false }
$j.workspace.openCount = 0
$j | ConvertTo-Json -Depth 32 | Set-Content $p -Encoding utf8
ui-qt\build\ferrous_qt.exe 2> boot-refused.err
```

Expected: `[layout] refused: saved layout has no open panels` **followed by**
`[layout] reset to default | open 10 of 17` and `[layout] saved ...`. Before the
fix the last two lines are absent and the window stays empty.

### 4. Evidence tier (no screenshots regress)

```powershell
$env:QT_ASSUME_STDERR_HAS_CONSOLE = "1"
Remove-Item ui-qt\build\verify\ferrous-dock-layout.json -ErrorAction SilentlyContinue
ui-qt\build\ferrous_qt.exe --verify-smoke --verify-from 23 --verify-to 28 --verify-dir ui-qt\build\verify-dockfix
```

* `[verify] default layout: {…}` (case 23) must show ten panels `"open":true`,
  seven `"open":false`, seven groups — the same shape as `boot3.err:118`, not a
  restored fixture.
* `ui-qt\build\verify-dockfix\13-docked-default.png` must look like
  `ui-qt\build\verify\13-docked-default.png` (docks, no dark rectangle).
* The pair that must keep restoring: `--verify-restore` still logs
  `[layout] restored ... version ...` and case 16c keeps its docked layout;
  `--verify-bad` logs the refusal and now shows the default layout instead of an
  empty window.
* Note the autosave is now gated off in verify/bench (`Main.qml:1757`), so a
  verify run writes its fixture only at case 28 — unchanged from before.

### First thing to check if it still fails

**The byte count on `[layout] captured default layout … bytes`, and the `open N
of 17` on `[layout] reset to default`.**

* `captured default layout` with ~100 bytes (or `[layout] reset failed` / status
  `default layout was not captured`) means the *snapshot* is empty: the 60 ms
  capture is still racing the first layout pass. Fix the ordering there
  (`captureDefault()` after the pass, or re-capture on the first
  `frameSwapped`/`Qt.callLater`), not the apply.
* Bytes ~30 000 and `open 10 of 17`, but the 3 s autosave still prints
  `save skipped: no open panels`: then something *after* the apply closes the
  docks. Next probe: log `dockLayout.panelReport()` in the autosave right before
  `save()` (`Main.qml:1758-1764`) and compare it with the `reset to default` line,
  then check `[migrate] first-run migration prompt queued` — an **Import** in the
  prompt force-closes every dock before rebuilding
  (`docklayoutcontroller.cpp:1310-1316`), which is the only remaining closer in
  the normal path.