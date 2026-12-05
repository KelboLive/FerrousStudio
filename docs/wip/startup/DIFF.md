# Startup diff: normal launch vs `--verify` (why one has docks and one does not)

Scope: `ui-qt/Main.qml`, `ui-qt/main.cpp`, `ui-qt/docklayoutcontroller.cpp`. Read-only analysis; no build/run.

Evidence used (read-only):

- `target/qt-package/verify/launch-stderr.log` — a **normal** launch (no `--verify`, `--bench` or
  `--verify-restore`; see the mode lines below) of the 2026-12-05 07:28 binary, 6 s alive.
- `ui-qt/build/verify-preview-after/shell.log` — an older normal launch that both restored and saved.
- `ui-qt/build/verify-final*/verify.log` + `restore.log` — the verify pair (save fixture, then restore it).

---

## 0. First: one premise is wrong, and it matters

> "the startup timer that would run `fitDefaultColumns`/`captureDefault`/`restoreOnStartup` never logs."

It runs. Those three calls each produce a C++ `qInfo()` line, and a normal launch contains all three:

```
[layout] resize preview 1010x580 -> 840x580                 # fitDefaultColumns → resizePanel
[layout] captured default layout 31503 bytes                # captureDefault
[layout] no saved layout at …\ferrous-dock-layout.json - keeping the default   # restoreOnStartup
```

(`launch-stderr.log:3799-3801`.)

What is missing is the **QML `console.log` in front of them** (`[boot] startupLayoutTimer`,
`[layout] default built: …`). That run captured **zero** `qml:` lines — `Select-String '^qml:'` → 0 —
while every `qInfo()`/`qWarning()` from C++ is present. `console.log` needs a console
(`QT_ASSUME_STDERR_HAS_CONSOLE=1`, CLAUDE.md), so "the timer never logs" is a logging-visibility
artefact, not a control-flow fact. Any diagnosis that starts from "the timer never ran" is chasing a
ghost.

So in normal mode the boot sequence is: build default → (60 ms) size it → capture it → try to restore
→ nothing to restore → keep the default. And the KDDW area is still empty. The divergence is therefore
not in *whether* the boot sequence runs, but in **what the boot sequence ends with**.

---

## 1. Step-by-step: the two paths

Legend: **[dock]** touches docks or the layout document; `V` = `verifyMode`, `B` = `benchMode`,
`R` = `restoreMode` (which is `V || V-restore || V-bad || persist*`).

| # | Normal launch | `--verify` | file:line |
|---|---|---|---|
| 1 | layout file = `%APPDATA%\Ferrous\Ferrous Studio Qt Shell\dock-layout.json` | layout file = `<verify-dir>/ferrous-dock-layout.json` **[dock]** | `main.cpp:314-330` |
| 2 | `stats` readouts in `HKCU\…`; browser profile in `%APPDATA%`; migrate store = shell `QSettings` | all inside `<verify-dir>`; migrate store `<verify-dir>/migrate-settings.ini` | `main.cpp:267-271`, `352-357`, `456-462`, `510-511` |
| 3 | **migration auto-prompt armed**: `setAutoPromptAllowed(true)` **[dock-adjacent]** | `setAutoPromptAllowed(false)` | `main.cpp:509` |
| 4 | `dockLayout.setStoragePath(<user file>)` **[dock]** | `setStoragePath(<verify file>)` **[dock]** | `main.cpp:631` |
| 5 | `benchMode=false`, `verifyMode=false` context props | `verifyMode=true`, `verifyDir` | `main.cpp:677-682` |
| 6 | window shown, **not** positioned/activated | `setPosition(40,40)` + `requestActivate()` (restoreMode only) | `main.cpp:714-718` |
| 7 | `aboutToQuit → dockLayout.save()` registered **[dock, save]** | not registered (verify saves explicitly at case 28 etc.) | `main.cpp:982-985` |
| 8 | `Component.onCompleted`: `buildDefaultLayout()` **[dock]** | same | `Main.qml:528-579`, `1764` |
| 9 | `loadSoundboardPads()` (normal only) | skipped | `Main.qml:1782-1783` |
| 10 | no activation request | `root.requestActivate()` (V or V-restore) | `Main.qml:1785-1786` |
| 11 | `updateStatsVisibility()` | same | `Main.qml:1793` |
| 12 | `migrateBridge.startAutoPrompt()` → discovery → `promptWanted` (legacy profile exists on this PC) **[dock-adjacent]** | no-op (`m_autoPromptAllowed == false`) | `Main.qml:1797`, `migratebridge.cpp:444-466`, `533-540` |
| 13 | `startupLayoutTimer.start()` | same | `Main.qml:1799` |
| 14 | +60 ms: `fitDefaultColumns()` **[dock]** | same | `Main.qml:1811`, `585-592` |
| 15 | `captureDefault()` → `m_defaultLayout` **[dock]** | same | `Main.qml:1813`, `cpp:1169-1177` |
| 16 | `console.log` only when `!V && !B` | — | `Main.qml:1814-1815` |
| 17 | **`restoreOnStartup()` unconditionally** **[dock]** — returns `false` (no file), default kept | same call — but `<verify-dir>` usually **has** a fixture (v321), so verify **restores it** | `Main.qml:1816`, `cpp:1057-1071` |
| 18 | autosave every 3 s while visible, save if the report changed **[dock, save]** | same timer (`running: root.visible`) | `Main.qml:1748-1760` |
| 19 | `onClosing → save()` **[dock, save]** | same | `Main.qml:1739-1741` |
| 20 | — | `verifyTimer` (1200 ms) from step 0; dock automation starts at case 23 (`dockPanel`/`tabPanel`/`floatPanel` from case 24) **[dock]** | `Main.qml:1826-1830`, `1943-2011` |
| 21 | — | `verifyFixtures`, `diagnosticsMode = V`, V-only stats text | `Main.qml:355`, `PreviewPanel.qml:42`, `StatsPanel.qml:79`, `PerformancePanel.qml:212` |

**Every branch keyed on `verifyMode` / `benchMode` / `restoreMode` that touches docks or layout is rows
1, 3, 4, 6, 7, 9, 10, 12, 16, 17, 18, 19, 20.** Everything else in the table is non-dock.

Note two things the code comment no longer matches:

- The timer's own comment says *"--verify deliberately keeps the default layout"* (`Main.qml:1803-1804`),
  but row 17 sits **outside** the `if (!verifyMode && !benchMode)` guard (mis-indented at
  `Main.qml:1816`). So verify restores too. That is why verify "shows a full dock layout": on any
  machine that has run verify before, it boots from `v321`, not from the default it just built.
- Row 17 is the only layout-changing call in the normal path, and its **failure branch returns `false`
  and does nothing**. Nothing in either path ever *applies* the default it captured.

---

## 2. Does `restoreOnStartup()` return early in normal mode for a reason that also skips sizing?

No — but it is one caller away from doing exactly that. `restoreOnStartup()` (`cpp:1057-1071`) has two
early returns:

1. `if (m_restoreAttempted) return true;` (line 1059) — a latch. It reports **success** on a second
   call even though nothing was restored.
2. `if (!available()) { setStatus("default layout (no saved layout)"); return false; }` (line 1063) —
   the normal-mode no-file case.

Sizing is a *separate statement before it* (`fitDefaultColumns()` at `Main.qml:1811`), so today the
no-file early return does not skip sizing. The hazard is the latch: if anything ever calls
`restoreOnStartup()` before `captureDefault()`, the latch is set, `m_defaultLayout` stays empty, and
every later fallback dies on `applyDefault()`'s `"default layout was not captured"` (`cpp:956-962`).
At that point a restore that KDDW half-applied leaves the workspace exactly as `LayoutSaver` left it —
which is closed.

## 3. Can `buildDefaultLayout()` succeed and a later startup step close the widgets?

Yes. Ranked by what the code can actually do:

| Candidate | Can it close docks? | Verdict |
|---|---|---|
| `fitDefaultColumns()` (`Main.qml:585-592` → `cpp:1649-1674`) | no — `panelWidth()` + `resizeInLayout()` only | ruled out (and the log shows it firing: `1010x580 -> 840x580`) |
| `updateStatsVisibility()` (`Main.qml:504-508`) | no — `setDockVisible()` flips sampling only | ruled out |
| `requestActivate()` (`Main.qml:1786`, `main.cpp:717`) | no | ruled out as a closer; it is a *materialiser* (see §4) |
| shared-preview attach (`Main.qml:1770-1772`) | no | ruled out |
| `restoreOnStartup()` → `restoreFrom()` (`cpp:1073-1167`) | **yes** — `LayoutSaver::restoreLayout()` clears the live layout before applying, and the rollback is restored **without** a `verifyManifestState()` check (`cpp:1127-1130`) | live risk on any normal launch that *does* have a file; not the clean case |
| first-run migration: prompt → Import → `applyPlanJson()` (`cpp:1206-1435`) | **yes** — it `forceClose()`es every open dock first (`cpp:1310-1316`), then rebuilds from the classic plan; a plan that maps few/no docks leaves an empty (but "verified") workspace | the only *normal-only* startup agent that can empty the workspace; verify disables it (`main.cpp:509`) |
| `onClosing` / `aboutToQuit` save (`Main.qml:1740`, `main.cpp:984`) | does not close, but **saves after** KDDW closed everything — this is how an `openCount: 0` envelope was ever written | guarded now (`cpp:1007-1018`), still the wrong place to save |

So: no benign step closes the docks. The two that can are both *layout document* operations that only
the normal path reaches at startup — and the one that runs on every normal launch is the migration
arm (row 12), which on this PC fires (`[migrate] first-run migration prompt queued`, `launch-stderr.log`).

## 4. The real difference: verify *applies* a layout, normal only *reports* one

`buildDefaultLayout()` is a **registry/model** operation: it leaves 17 docks in 7 groups with
`isOpen() == true` (that is the report you saw at `Main.qml:1765`). It is not a *view* operation.
KDDW's QtQuick dock widget is parented to a window only when it is open and laid out
(`kddockwidgets/core/DockWidget.h:68-69`), and `isOpen()` is literally the toggle action's checked
state (`core/DockWidget.h:279-283`). Until a `LayoutSaver` pass runs, the default exists only in the
registry.

- **verify** ends its boot with `restoreOnStartup()` on a `<verify-dir>` that has a `ferrous-dock-layout.json`
  (v321 from the previous suite): `restoreFrom()` → `LayoutSaver::restoreLayout()` → the docks are
  materialised. The screenshots at case 23 ("docked default") are, in fact, the restored v321.
- **normal** with no file ends with `restoreOnStartup() == false` and **nothing else**. The captured
  default is never applied. The first real layout pass happens when the window is shown; by the 3 s
  autosave the registry no longer reports those docks as open (`openCount 0`), and the autosave's
  empty guard (`cpp:1007-1018`) correctly refuses to write — so the file stays absent and the window
  stays empty. Which is exactly the three facts in the report, reconciled.

That is the whole divergence in one sentence:

> **`--verify` boots from a saved envelope (`restoreOnStartup()` finds `<verify-dir>/ferrous-dock-layout.json`,
> v321), while a normal launch has no file, and the startup sequence has no branch that *applies* the
> `captureDefault()` snapshot — `Main.qml:1816` is the only layout call, it returns `false`, and the
> freshly built default is never materialised.**

And it explains why the guards did not help: refusing empty envelopes fixes the *next* launch, not
the current one, which never had a layout applied.

---

## 5. Recommended order (one sequence, no mode forks)

```
Component.onCompleted
  buildDefaultLayout()                  // registry only
  (attachments, stats seed, soundboard pads — nothing that touches the layout)
  startupLayoutTimer.start()            // 60 ms: let the DockingArea have one layout pass

startupLayoutTimer.onTriggered
  1. fitDefaultColumns()                // first layout pass (measures + nudges columns)
  2. captureDefault()                   // snapshot the pass, not the pre-pass registry
  3. restored = (!verifyMode && restoreOnStartup())   // fixture/user envelope, if any
     if (!restored) resetToDefault()     // applyDefault(): materialise the captured default
  4. layoutReady = true
  5. layoutAutosave.start()              // saving begins only now
  6. migrateBridge.startAutoPrompt()     // migration can no longer race a half-built layout
```

Saving belongs **after step 3 and only after it**: the autosave (3 s, change-detected) plus the
explicit Layout→Save action. Not in `onClosing` and not in `aboutToQuit` — both run after KDDW has
closed every dock (`Main.qml:1737-1741`, `main.cpp:979-985`); they are the source of the empty
envelope, and the empty-file guard only hides the symptom.

## 6. Minimal diff

`ui-qt/Main.qml`

```diff
@@ Main.qml:1748-1760  (autosave must not run before the layout is applied)
     Timer {
         id: layoutAutosave
         interval: 3000
         repeat: true
-        running: root.visible
+        running: false
         onTriggered: {
             const report = dockLayout.panelReport()
             if (report === root.layoutSignature)
                 return
             root.layoutSignature = report
             dockLayout.save()
         }
     }
+    property bool layoutReady: false

@@ Main.qml:1797  (migration must not start before the layout is settled)
-        migrateBridge.startAutoPrompt()
-
         startupLayoutTimer.start()

@@ Main.qml:1811-1816
             root.fitDefaultColumns()
             console.log("[boot] fitDefaultColumns ok")
             dockLayout.captureDefault()
             if (!verifyMode && !benchMode)
                 console.log("[layout] default built: " + dockLayout.panelReport())
-        dockLayout.restoreOnStartup()
+            // A captured default is still only a registry projection. Apply it when
+            // there is nothing to restore, so every mode ends with a materialised layout.
+            const restored = !verifyMode && dockLayout.restoreOnStartup()
+            if (!restored)
+                dockLayout.resetToDefault()
+            root.layoutReady = true
+            layoutAutosave.start()
+            migrateBridge.startAutoPrompt()
         }
     }
```

`ui-qt/docklayoutcontroller.cpp`

```diff
@@ docklayoutcontroller.cpp:1057
 bool DockLayoutController::restoreOnStartup()
 {
+    // Restoring before captureDefault() would latch m_restoreAttempted with an
+    // empty m_defaultLayout, leaving applyDefault() with nothing to fall back to
+    // and allowing a non-transactional LayoutSaver pass to close every dock.
+    if (m_defaultLayout.isEmpty()) {
+        setStatus(QStringLiteral("restore deferred"),
+                  QStringLiteral("default layout was not captured yet"));
+        qWarning().noquote() << "[layout] restoreOnStartup() before captureDefault(); live layout kept";
+        return false;
+    }
     if (m_restoreAttempted)
         return true;
```

Optional (recommended, one line) — make the rollback honest in `restoreFrom()`: after
`rollback.restoreLayout(recovery)` at `cpp:1128-1129`, run `verifyManifestState(workspace, …)`; if it
fails, fall through to `applyDefault()`. Today a rollback that returns `true` but restores an empty
blob is accepted.

Why this is minimal and deterministic: the order becomes build → first pass → capture → restore-or-
apply → save → prompt in **every** mode; verify keeps its fixture behaviour (`--verify` still skips
`restoreOnStartup()` and re-applies the captured default, so its case 23 screenshot is the default
again, matching its own comment); normal mode has no "empty because nothing was applied" state left;
and no code path can save or migrate against a half-built layout.

---

## 7. One-line answer

**Divergent branch:** `Main.qml:1816` — `dockLayout.restoreOnStartup()` is the only layout call both
paths make, `--verify` finds `<verify-dir>/ferrous-dock-layout.json` (v321) and materialises it while a
normal launch finds nothing and keeps a default that was only ever *reported*, never applied — and the
fallback shape of that branch (`if (!restored) resetToDefault()` in the timer, after `captureDefault()`)
is the diff that makes normal mode equal verify mode minus the evidence.
