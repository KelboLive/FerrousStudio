# `--verify` impact of the startup-layout reordering

Read-only prediction from the code. Nothing was built or run.

## What tree this was read on (important: it moved twice)

| File | mtime | Lines that decide the answer |
|---|---|---|
| `ui-qt/Main.qml` | 08:14:37 | `startupLayoutTimer` 1806-1825, autosave 1753-1765, verify switch 1844+, case 23 at 1954, case 28 at 1979, case 84/89 at 2532/2558, classic layout 7072+ |
| `ui-qt/docklayoutcontroller.cpp` | 07:59:54 | `restoreOnStartup()` 1057-1081, `captureDefault()` 1179-1187, `resetToDefault()` 1189-1199, `saveTo()` 984-1046 |
| `ui-qt/main.cpp` | 07:33:05 | `verifyMode` 189-201, restore gate 318-319, quit-save gate 982-985 |
| `.github/workflows/qt.yml` | — | restore gate 643-686 |

**The snippet in the brief is no longer what is in the tree.** The brief describes:

```qml
const restored = !verifyMode && !benchMode && dockLayout.restoreOnStartup()
if (!restored)
    dockLayout.resetToDefault()
root.layoutReady = true
```

At 08:14 the apply was moved *inside* the mode gate (`Main.qml:1816-1821`):

```qml
root.fitDefaultColumns()
dockLayout.captureDefault()
// --verify and --bench keep the registry-only default: their dock cases materialise panels
// themselves, and applying a saved/applied layout first wedges the first tabPanel().
if (!verifyMode && !benchMode) {
    if (!dockLayout.restoreOnStartup())
        dockLayout.resetToDefault()
}
root.layoutReady = true
migrateBridge.startAutoPrompt()
```

So there are two candidate behaviours, and they differ exactly where the evidence matters:

* **Variant A** (briefed): in `--verify`, `restoreOnStartup()` is short-circuited (false) and `resetToDefault()` **applies** the captured default.
* **Variant B** (tree at 08:14): in `--verify`, neither restore nor reset runs; the dock area keeps the registry-only default that `buildDefaultLayout()` produced. The comment claims that applying a layout first makes the first `tabPanel()` wedge — i.e. variant A was tried and rolled back.

The per-case table below gives both; the verdicts at the end use B (the tree as it stands) and call out A wherever it differs.

## What each mode does now

| Invocation | `verifyMode` | restore on startup | reset on no/failed restore | autosave 3 s |
|---|---|---|---|---|
| normal launch | false | yes | yes | **on** |
| `--verify` / `--verify-smoke` | true | **no** | **no** (B) / yes (A) | off |
| `--bench` | false | no | no | off |
| `--verify-restore` | **false** | **yes** | yes | **on (bug)** |
| `--verify-bad` | **false** | yes (fixture refused) | yes | **on (bug)** |
| `--verify-sizes` | false | normal path | normal path | on (uses the user layout; not `restoreMode`) |

`--verify-restore` and `--verify-bad` are *not* `verifyMode`, and the autosave guard is `!verifyMode && !benchMode` (`Main.qml:1757`) — so the new autosave runs in both. That is the biggest new hole; see Q2/Q4.

## Q1. Per-case impact

"Old" = the pre-lane unconditional `restoreOnStartup()` in `--verify`. On a reused verify dir that restored the previous run's fixture; on a fresh dir it restored nothing, so case 23 onward ran against the registry-only default.

| Case | Layout call / evidence | Depends on old behaviour? | New outcome (B, current tree) | Pass/fail risk |
|---|---|---|---|---|
| 0-1 | network-style wait for `sharedPreview.enginePath` | indirect: a laid-out preview gets a size and requests the ring | unchanged from old *fresh-dir* runs; stale-fixture runs no longer start from a materialised layout, so the wait may run its 40 ticks | none (bounded; it proceeds anyway) |
| 2-22 | `previewBridge.capture()` = `PrintWindow` of the **whole window** | yes, visual | dock area is the registry-only default, same as old fresh-dir runs; no longer the previously-restored fixture | none asserted; screenshots change (see Q3) |
| 23 | `13-docked-default` capture + `panelReport()` log | yes | registry-only default. After the first real layout pass this is the state `docs/archive/wip/docks/DIAGNOSIS.md` says can report `open:0` — but it only logs | no assert; **evidence risk** (doc expects 10 open) |
| 24 | `tabPanel("stats","controls")` | **yes** | unchanged from old fresh-dir; the suite depends on this materialising the first group | **A: can fail/wedge (08:14 comment); B: low** |
| 25 | capture + `panelReport()` log | yes (state after 24) | depends on 24 | none asserted |
| 26 | `floatPanel("mixer")` | yes | same as 24 | A: cascades from 24; B: low |
| 27 | `captureFloating/Root/Desktop` | yes | `captureFloating` grabs **every** visible non-root `QQuickWindow`; old reused-dir runs could produce `15-floating-group-2.png` etc. from extra restored floats | evidence determinism improved; no assert |
| 28 | `save()` of the fixture | yes (workspace shape) | still saves: by now the stats tab (24) and floated mixer (26) keep `openCount > 0` even when the registry default was pruned, so the new "empty workspace" refusal does not trigger | **low; this is what keeps `--verify-restore` fed** |
| 29 | `dockPanel("mixer")` | yes (state after 26) | unchanged | A: if 26 failed, no-op; B: low |
| 30 | capture + `panelReport()` log | yes | depends on 29 | none asserted |
| 31-34 | float/redock the **preview** dock | yes | default has the preview dock, so the operation exists either way | A: depends on the applied default; B: as old fresh-dir |
| 59-64 | float soundboard, editor, close, `save()` | no (opens its own dock) | envelope content now starts from the default instead of a stale fixture | none |
| 66-70 | open/float TikTok + chat, `save()` (case 70) | no | same | none |
| 72-89 | VST3 scan/load/float/tab/close; `save()` at 84 and 89; case 84 logs `layoutVersion` | no (opens its own dock) | version numbers still start from whatever `saveTo` reads off the existing file (`docklayoutcontroller.cpp:993-1003`), so they remain dir-dependent — but only logged | none asserted |
| 127-139 | float stats/performance per theme | no | explicit float/dock | none |
| 164-181 | float filters / multiview | no | explicit | none |
| 182-189 | float vertical | no | explicit | none |
| 382-394 | `applyLayoutPlan()` (through `applyPlanJson`), `dockSignature()`, `dockPanelState()`, `panelReport()` | **no** | each baseline (`verifyDockSignatureBefore`) is taken inside the case, and the plan is explicit; the startup layout cancels out | none (see caveat below) |
| `--verify-sizes` (separate mode) | resizes, asserts every docked panel is inside the window | partly | no longer restores a stale fixture; but the new autosave is **on** in this mode and can overwrite the layout file with the last size's state | new, out of scope of `--verify` |

Caveat for 382-394: `applyPlanJson` refuses without a valid plan and falls back through `applyDefault`, which needs `m_defaultLayout`. `captureDefault()` still runs before the gate in every mode, so the fallback is available; nothing in these cases reads the *startup* arrangement.

Nothing between case 0 and case 381 calls `verifyAssert` on layout. The dock block only logs and captures; failures of `tabPanel`/`floatPanel` are `console.warn` only. So the *exit code* of `--verify` only changes if a case wedges (watchdog, 3 min, `Main.qml:8067-8083`) or throws.

## Q2. `--verify` and `--verify-restore` still work together — with one new race

* **Case 28 still writes a fixture.** The empty-workspace refusal (`saveTo`, `docklayoutcontroller.cpp:1005-1018`) does not fire: stats was tabbed into controls at 24 and the mixer is floating at 26, so `openCount`/`floatingCount` > 0 regardless of whether the registry default was pruned.
* **Case 28 is not the last writer.** Cases 64, 70, 84 and 89 also call `dockLayout.save()` on the same file. `--verify-restore` therefore consumes the **case 89** state (soundboard/browser/tiktok/vst3 closed, stats tabbed in controls), not case 28's. That is required by restore cases 2-9 ("saved as a closed-dock entry"), so it is correct — but `DIAGNOSIS.md:348-349` ("writes its fixture only at case 28") is wrong and should not be used as a contract.
* **`--verify-restore` still takes the restore branch.** `verifyMode` is false for `--verify-restore` (`main.cpp:189-191`), so `restoreOnStartup()` runs, `restored == true`, no reset, status stays `restored layout vN`.
* **New race (must fix).** The autosave is `root.layoutReady && root.visible && !verifyMode && !benchMode`; in `--verify-restore` all three are true. It first fires ~3,060 ms after `layoutReady` (60 ms after QML load), while `restoreVerifyTimer` (1,600 ms, cases 0 then 1) logs its status at ~3,200 ms. `layoutSignature` starts empty, so that first tick always saves, and `save()` overwrites `statusText` with `saved ferrous-dock-layout.json layout vN`. The required CI string `[verify-restore] status: restored layout` then never appears (`.github/workflows/qt.yml:685`, `docs/QT-CI.md:188`), and the restore run rewrites its own fixture at 3 s and again on every later change (it floats soundboard/tiktok/vst3). `--verify-bad` has the same problem in the opposite direction: at ~3 s it overwrites the deliberately-bad fixture with a good default layout before anything can reuse it.

## Q3. Screenshots, byte counts, versions, `openCount`

* **Pre-case-23 screenshots do change**, but only relative to a *reused* verify dir. Under the old code such a run started from the previous run's envelope; now it starts from the default. On a fresh dir the old code also applied nothing, so the pre-23 shots are unchanged (variant B). Under variant A they would change substantially: the default would be materialised at 60 ms, so cases 2-22 would finally show docks behind the preview.
* `01-default-texture.png` … `12-engine-ready-events.png` are whole-window `PrintWindow(PW_RENDERFULLCONTENT)` grabs (`previewcontroller.cpp:426-457`), so the dock area is in frame; PNG file sizes change, **no byte count is asserted**.
* No assertion compares a layout byte count, `layoutVersion`, or envelope `openCount`. They appear only in logs: `captured default layout <N> bytes` (C++ `qInfo`), `version:` in case 84, and `[verify-restore] open: N` in restore case 1. The real gates are strings, not numbers — and one of those strings is now reachable by the autosave (Q2).
* The classic-layout bytes logged at case 382 are `migrateBridge.validLayoutFixturePlan().length`, unrelated to the layout envelope.

## Q4. Did anything rely on an implicit save?

No. Evidence modes never had an implicit save: the quit save is gated `if (!restoreMode && !benchMode)` (`main.cpp:982-985`), and the autosave is new to this lane and off in `--verify`. Every `--verify` fixture write is explicit (28/64/70/84/89). The failure mode is the inverse: `--verify-restore`, `--verify-bad`, `--verify-sizes` and the `--verify-persist*` modes now get autosaves they were never designed around.

## Q5. Is `layoutReady` observable?

No. It is a plain root property (`Main.qml:1751`); it is not in `panelReport()`, not passed to C++, and its only consumer is the autosave `running` binding. No verify case reads it, and no `panelReport()`/`dockSignature()` baseline is taken before the 60 ms timer: the first layout consumer is case 23 at ~28.8 s (24 × 1.2 s), thousands of times the timer delay. It cannot change an assertion by itself.

## Verdicts

**Highest risk (variant A, the briefed code):** case 24. Applying the default at 60 ms makes the first `tabPanel("stats","controls")` wedge per the 08:14 comment; a wedge is not a warning — it trips the 3-minute watchdog and `--verify` exits 1. The current tree avoids it precisely by *not* applying anything in verify. If variant A is what will be committed, this must be tested first, and the "case 23 shows the applied default" expectation has to be traded against case 24.

**Highest risk (variant B, current tree):** case 23's evidence. The registry-only default is the same state as an old fresh-dir run, i.e. the screenshot/log can still show an empty dock area (`panelReport` may report `open:0` after the first layout pass, per `DIAGNOSIS.md` §1). The fix's own acceptance criterion ("case 23 must show ten `open:true` / look like docks") is then unmet, although no assertion fails. Reused-dir runs are at least deterministic now.

**Highest risk (both, CI):** `--verify-restore` case 1. The ungated autosave can replace `statusText` before the status is logged, breaking `qt.yml:685`; it also mutates the fixture during the restore run.

### Assertions / gates that must change

1. `ui-qt/Main.qml:1757` — add `!verifyRestoreMode && !verifyBadMode` (and the `--verify-sizes` gate) to the autosave `running` expression. This is the correct fix; without it the restore CI step is timing-dependent.
2. `.github/workflows/qt.yml:685` and `docs/QT-CI.md:188` — the literal `status: restored layout` check should only be kept once (1) is fixed; do not relax it to `status:` (that would stop proving the restore branch).
3. `docs/archive/wip/docks/DIAGNOSIS.md` §"Verification plan" 4 and lines 348-349 — case 23 only shows the applied default in variant A; under the current gate it does not, and the fixture is written at 84/89 as well as 28. Update the acceptance text (or the gate) before using it as a receipt.

### Shortest smoke that covers the highest risk

```powershell
$env:QT_ASSUME_STDERR_HAS_CONSOLE = "1"
ui-qt\build\ferrous_qt.exe --verify-smoke --verify-from 23 --verify-to 30 `
  --verify-dir ui-qt\build\verify-layout 2>&1 | Tee-Object ui-qt\build\verify-layout\smoke.log
```

Prelude 0..2 (engine + first shared frame), then 23 (default capture + report), 24 (first tab), 26 (float), 27 (floating captures), 28 (fixture save, which keeps the restore path fed), 29 (redock), 30 (report). ~20 s. Check, in `smoke.log` and the PNGs:

* `[verify] default layout:` — how many `"open":true`; in variant B this is the pass/fail fact for the evidence question.
* any `tabPanel failed` / `floatPanel failed` warnings (case 24/26).
* `[verify] saved: … status: saved …` at case 28 — **no** `save skipped`.
* `13-docked-default.png` — docks or empty rectangle.

Then the restore half, which is not range-limited and is the only way to see the status race:

```powershell
ui-qt\build\ferrous_qt.exe --verify-restore --verify-dir ui-qt\build\verify-layout 2>&1 |
  Select-String '\[verify-restore\] status:'
```

Expected `status: restored layout vN`; `status: saved …` means the autosave beat the log (the guard fix above is needed). Note this smoke fixture is the case-28 state, not the full-run case-89 state, so only the case-1 status line is comparable; the soundboard/tiktok/vst3 restore cases need a full `--verify` fixture.
