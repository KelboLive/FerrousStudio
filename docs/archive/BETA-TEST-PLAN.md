# Ferrous Studio Qt beta — manual test plan

A timed, tick-box run of the Qt shell (`ferrous_qt.exe`) for one non-developer tester at a
Windows PC. It tests what this beta actually ships (see [BETA-RELEASE.md](BETA-RELEASE.md) §1)
and nothing that is known absent. Budget: **75 minutes** for sections 1–8; section 9 is the
evidence you collect along the way.

Fill the header before step 1, then work top to bottom. Every step has one action, one expected
result, and a blank result column: tick it, or write `✗` and one line saying what you saw instead.
A tick on a step you skipped is a false pass — write `skipped` and why.

| Field | Value |
|---|---|
| Tester | |
| Date / machine | |
| Build under test (installer or zip file name) | |
| `ferrous_qt.exe` SHA-256 (step 50) | |
| Windows version, GPU, monitors | |
| Desktop audio device, microphone | |
| Started at / finished at | |

## Before the clock starts

- **One instance only.** Close the old egui Ferrous Studio and any earlier `ferrous_qt.exe`.
- **Have ready:** a second monitor (for the failure drill in §8), a working microphone, an OBS
  install with at least one real scene collection (for §7), and a TikTok account you can sign in
  with via Streamlabs (for §5).
- **Do not test these** — they are known absent in this build, and a failure here is not a defect:
  vertical **live output** (the vertical dock is a schematic editor), direct preview manipulation or
  Browser **sources**, **multiview/projector output**, the post-beta **scene-group** feature,
  studio mode, HDR/10-bit, signed update checks, and **VST3 audio routing** (the plugin is hosted and
  editable; no audio passes through it). Grouping **sources** in the Sources dock is in the beta and
  is tested in §4.
- **Do not test scene or settings persistence across a restart.** Only the dock layout, TikTok
  settings, VST3 state and Settings presets survive a restart. Record anything else that vanishes as
  a finding, not as a failed step.

---

## 1. Install — 10 minutes

| # | What to do | What should happen | Result |
|---|---|---|---|
| 1 | Compare the Setup file's hash with the one published next to the download: `Get-FileHash .\FerrousStudio-Qt-<version>-Setup.exe -Algorithm SHA256`. Then run Setup. On the SmartScreen page choose **More info → Run anyway**. Optionally trust the published `.cer` first (`docs/SIGNING.md`) so Properties shows the publisher instead of *Unknown publisher*. | Hashes match. The build is self-signed, not CA-signed: the warning and *Unknown publisher* are expected on a clean machine, and SmartScreen may still warn even after the certificate is trusted. Never disable SmartScreen or add a folder exclusion. | |
| 2 | Accept the default install location; do not choose all-users. Finish, then open **Properties** on the shortcut or the installed exe → **Details**. | Installs per user under `%LOCALAPPDATA%\Programs\Ferrous Studio Qt Preview` with no administrator prompt. A VC++ redistributable note may appear; the file version is recorded in the header table. | |
| 3 | Launch **Ferrous Studio Qt Preview**. Do not touch anything for 15 seconds. | The window opens with the default layout (Scenes/Sources left, Preview centre, Controls/Properties right, Mixer bottom, Stats/Performance right of the mixer). No error dialog, no crash, the toolbar engine chip reaches **Ready**. | |
| 4 | If the first-run **Migrate from the classic Ferrous Studio app** dialog appears, read **WHAT WAS FOUND** and **WHAT WILL BE IMPORTED**, then press **Skip for now**. Note whether a classic profile was found at all. | Nothing changes; the dialog closes and says the answer is saved. If no dialog appeared, the shell found no classic profile — write that down. | |
| 5 | **View → Pre-flight checks…** Wait for **CHECKING** to finish. Read all five rows and the verdict pill. | Five rows: **FFmpeg**, **Video and audio encoders**, **Streaming server**, **Recording folder**, **OBS plugin host**. Verdict is **READY** (or **READY WITH WARNINGS** where the only warning is *Streaming server*, which is fine for a recording run). **BLOCKED** on FFmpeg, encoders or the recording folder ends the run — capture the row text and stop. | |
| 6 | **View → Settings… → Video → Canvas and output**: check **Frame rate**. Then **Recording → File**: note **Folder**, **Format** and the free space on that drive. Close Settings. | Frame rate reads **60 fps** (the engine default). If it is not 60, set 60 fps, press **Apply**, then close and reopen the app once. Record the recording folder path — that is where §2 looks for files. | |

**Time check:** 10 minutes. If step 5 was BLOCKED, stop the run here.

---

## 2. Core streaming — 20 minutes

| # | What to do | What should happen | Result |
|---|---|---|---|
| 7 | In the **Sources** dock press **+** (Add source) and choose **Display Capture**; pick the monitor you are looking at. Then open **Properties** and confirm the source's position and scale are editable there. | The row appears, the preview shows your desktop, and Position/Scale fields exist in Properties. Do not try to move it in the preview — the preview is output only in this build. | |
| 8 | Click the **Stats** tab (right column, beside **Performance**). Find **Encoder dropped frames** and **dropped** under Rendering. | Both read **0** before you start. Leave this panel visible. | |
| 9 | **Controls → Record → Start.** | The card goes **STARTING** then **RUNNING** within a few seconds, shows elapsed time, a frame count, `kbps`, and the output file path. No error line. | |
| 10 | Start a stopwatch and let it record for **5 minutes**. Keep something moving on the captured monitor (play a video) so the capture has real work. | Elapsed time and frame count climb steadily; `kbps` stays non-zero; the Stats rows above stay at **0**. | |
| 11 | After 5 minutes, record the frame count and `kbps`, then press **Stop**. Wait for **IDLE**. | **STOPPING** then **IDLE** within about 10 seconds. No error line. The path on the card still points at the file. | |
| 12 | Open the recording: **View → Pre-flight checks… → Recording folder → Open folder**, then open the newest file. Right-click → **Properties → Details**, then play it. | The file exists, plays start to finish with video and audio, and its length is about **5:00** (±2 s). Details shows a total bit rate in the same ballpark as the card (an MKV may not list a frame rate — that is normal). | |
| 13 | **Controls → Replay → Start**. Wait 30 seconds, then press the **Save** button on that card. Then press **Stop**. | While running, **Save** is enabled. After saving, the card shows `saved <path>` in green; that clip exists in the folder and plays. Stopping returns the card to **IDLE**. | |
| 14 | **Controls → Virtual camera → Start.** If it is now **RUNNING**, open the Windows **Camera** app (or Teams/Zoom) and look for a camera named **Ferrous Studio Virtual Camera**; select it and check you see the scene. Then stop it. | The card reports **RUNNING** without an error. The camera appears in another app if the virtual camera driver is registered (an installer build); if you installed from the portable zip, the driver is not registered — record "not registered (portable)" instead of a failure. | |

**Time check:** 30 minutes total. If the recording did not stop cleanly or the file will not play, go to **Stop the run** at the end.

---

## 3. Audio — 10 minutes

| # | What to do | What should happen | Result |
|---|---|---|---|
| 15 | Look at the **Mixer** dock and play a sound on the PC; then speak into the microphone. | A desktop channel and a mic channel are both present and their meters move with the sound you make. | |
| 16 | Move the desktop fader down and up. Do the same for the mic, then the **Master** fader. | The meters and what you hear follow each fader smoothly; master changes the overall level. No clicks, dropouts or frozen meters. | |
| 17 | Press **M** (mute) on the desktop channel, then on the mic channel; unmute both. | Desktop sound disappears from what you hear and from the meter; mic speech is gone. Unmuting restores both. | |
| 18 | Press **S** (solo) on the mic channel, then release it. | Only the microphone is audible while solo is on; the rail shows a solo status. Releasing restores the mix. | |
| 19 | Deliberately clip: raise **Master** to the top and play something loud or speak close to the mic for a few seconds. **Screenshot the mixer.** Then restore the master to 0 dB. | Peak meters reach the red/hot zone and the held peak marker sits near the top. The fader can be restored without a click. | |
| 20 | On the Mixer rail press the **Audio devices** (pencil) button. Switch the output device to a different one, then the microphone; switch both back. | The popup lists the devices, marks the new one as selected, and the audio actually moves to it. A failed switch keeps the previous device and says so — record that if it happens. | |

**Time check:** 40 minutes total.

---

## 4. Scenes and sources — 10 minutes

| # | What to do | What should happen | Result |
|---|---|---|---|
| 21 | In **Scenes** press **+** twice (you now have three). Click between them. | The list shows three scenes; the clicked row is marked **LIVE** and the preview follows the scene. | |
| 22 | On scene 2, add a **Test Pattern** and a **Color** source. | Both rows appear in Sources and both show in the preview. | |
| 23 | Ctrl+click two rows, then right-click one → **Group selected**. Collapse the group with the chevron on its row (or right-click → **Collapse**) and expand it again. | One group row holds both sources; the group row collapses to hide them and expands again. Nothing is duplicated or lost. | |
| 24 | Select one source. **View → Filters dock** (or **Properties → Filters…**) → **Add filter ▾ → Video → Color Correction**, then change one value. | The filter appears in the chain, the preview changes, and the filter is listed under the source in the **Sources** dock with **on**. | |
| 25 | Right-click scene 2 → **Scene transition…** → pick **Fade**, 300 ms, **OK**. Switch between scenes 1 and 2, then set the same scene to **Cut** and switch again. | The fade is visible when switching and the cut is instant. The dialog reopens showing the saved choice; no crash on rapid switching. | |
| 26 | Click the padlock on one source row, then drag that row's grip up or down. Click the padlock again and drag. | While locked the row will not move or reorder and the lock icon is accent-coloured; after unlocking it drags to a new position. | |
| 27 | Rename a source (double-click its row), then rename a scene the same way. Select a source and press the rail **Remove**; then delete one scene (keep at least one). | The new names appear immediately in the list and in Properties; the removed source and scene disappear, nothing else changes, and the remaining list still selects and previews. | |

**Time check:** 50 minutes total.

---

## 5. TikTok LIVE — 10 minutes

| # | What to do | What should happen | Result |
|---|---|---|---|
| 28 | **View → TikTok LIVE dock**. Record the sign-in chip's text, then press **Sign in** and finish in the browser. | The chip starts as not signed in. After signing in, the dock shows `@yourname` (or *signed in*) and offers **Check** and **Sign out** without a restart. | |
| 29 | Set a **Title** (watch the 120-character counter), pick a **Category** from the search results, leave **Mature content** off, and make sure **Use TikTok for the next stream** is **On**. | The title persists in the field, the category highlights and fills the field, and the toggle stays On. | |
| 30 | Press **Go Live**. If you would rather test with your own key, use **Controls → Stream → Session → Custom server + key** instead and paste the masked key. | **Go Live** shows *Creating room…*, then the room id and a live status line; the **Controls → Stream** card goes **STARTING → RUNNING** and the dock's bottom output line turns green. With a custom key, the stream card reaches **RUNNING** and the key is never echoed back to the screen. | |
| 31 | Open **View → TikTok LIVE Chat dock**. If you can, send a message from a phone; otherwise wait for any viewer/chat event. | Chat rows appear while live; the first event usually arrives within a minute. No duplicate or empty rows. | |
| 32 | Press **End Live** (or stop the stream card if you used a custom key). | **End Live** is replaced by the non-live state, the stream card goes **STOPPING → IDLE**, and the output line stops reporting active. | |
| 33 | Failure check: turn off Wi-Fi (or Airplane mode), press **Go Live**, wait 30 seconds, then reconnect. | The button leaves *Creating room…*, a red status/error line under it names the failure, **Cancel** is available, and the app stays responsive throughout — no hang, no crash. Reconnecting and retrying works. | |

**Time check:** 60 minutes total.

---

## 6. Layout — 5 minutes

| # | What to do | What should happen | Result |
|---|---|---|---|
| 34 | Float a dock: use the float button on the **Performance** dock's rail (or select it and press **Ctrl+Shift+W**). | The dock becomes its own window, keeps updating, and the main window reflows without gaps. | |
| 35 | Make a tab group: drag the **Stats** dock by its title onto the **Mixer** (or Performance) title area. Click each tab. | The two docks become one group with two tabs; each tab shows its own panel and both still refresh. | |
| 36 | Resize the window to about **its minimum size (1100×700 on a 1440 panel)**, then to about **1440×860**. | Nothing is clipped or pushed off-screen; panels reflow and scroll. The Mixer may hide its loudness block in the short layout — that is expected, not a defect. | |
| 37 | **Layout → Save layout**, then close the app with the window's **X** (not Task Manager). | The app reports the layout was saved (status line and/or the log line `saved … layout`). The window closes promptly. | |
| 38 | Launch again. On the way in, check the migration dialog from step 4 does not reappear. | The floating window, the tab group and the sizes come back exactly as saved; nothing is off-screen; the migration dialog stays away. If the layout did not come back, try **Layout → Restore layout** and record the result. | |

**Time check:** 65 minutes total.

---

## 7. OBS import — 5 minutes

| # | What to do | What should happen | Result |
|---|---|---|---|
| 39 | **View → Import from OBS…**, pick a real OBS scene collection, and read the right-hand report before importing: the chips (scenes, items, mapped, unsupported, skipped, warnings) and the per-source mapping rows. | Every source row shows `scene / item`, the OBS kind, and either `→ <Ferrous kind>` or `unsupported`. The counts are plausible for your collection. Nothing is imported yet. | |
| 40 | Conflict/rename check: include a source you renamed in OBS (use a space and one non-ASCII character) and two OBS sources that share the same name. Import, then inspect the Sources list. | Both renamed/shared names appear in the report and after import as separate sources (distinguished by scene or kind). A name collision must not silently drop one — if one is missing, that is a finding. | |
| 41 | Unsupported check: include an OBS source this build does not have (for example a slideshow, or a plugin source). | Its row reads `unsupported (not imported)` with a reason, and the import still completes. **Import collection** is available and the confirmation names that it replaces the live collection. | |
| 42 | Press **Import collection** and confirm. After it finishes, switch through the imported scenes. | The scenes and sources appear, the preview runs, and the import summary text is readable. Record the summary line. | |

**Time check:** 70 minutes total.

---

## 8. Failure drill — 5 minutes

| # | What to do | What should happen | Result |
|---|---|---|---|
| 43 | Capture the **second** monitor with a Display Capture source (add it, pick monitor 2), start **Record**, let it run one minute, then make that display disappear: **Win+P → PC screen only**, or disable it in **Settings → System → Display**. | The captured display is gone from Windows while the recording continues. | |
| 44 | Watch the app for 10 seconds and **screenshot it**. | The Sources row turns to `device not found` (or `error`), Properties shows the engine's message with **Re-pick…**, and a missing-device banner may appear. The app does not crash or hang, the **Record** card stays **RUNNING**, and the file keeps growing on disk. | |
| 45 | Restore the display (**Win+P → Extend**), open **Properties → Source** and press **Re-pick…**, then choose the monitor again. | The row returns to live (no error chip), the preview comes back, and the selection still points at the same source — not a duplicate. | |
| 46 | Stop the recording and open the file. | The card reaches **IDLE**, the file plays to the end, and its length covers the whole window (the failed stretch is either bridged or written as a `(recovered)` segment beside the original). Nothing is deleted. | |

**Time check:** 75 minutes total.

---

## 9. Evidence to attach

Collect these as you go; they are the same evidence the release gate expects.

| # | What to do | What should happen | Result |
|---|---|---|---|
| 47 | Launch once from PowerShell with the four switches set, then leave the window open for the whole run: `$env:FERROUS_PERF_LOG="1"; $env:FERROUS_GPU_STATS="1"; $env:FERROUS_CAPTURE_STATS="1"; $env:FERROUS_STARTUP_LOG="1"; & "$env:LOCALAPPDATA\Programs\Ferrous Studio Qt Preview\ferrous_qt.exe"` | The app starts normally and the console fills with `perf:`/`pipe/frame`/GPU/capture lines during recording and streaming. No secret (stream key, token, password) appears in it. | |
| 48 | Copy the **engine log path** printed at startup (the `engine log:` line) and attach that file and its rotations: `%LOCALAPPDATA%\Ferrous\logs\ferrous-studio.log`, `.1.log`, `.2.log`, `.3.log`. | The file exists, ends at the time you stopped, and contains no stream key or password. | |
| 49 | **View → Save diagnostics…**, read the preview (members, sizes, redacted fields), press **Save bundle**, then **Show in folder**. Attach the zip. | A `diagnostics-YYYYMMDD-HHMMSS.zip` is written under `Documents\Ferrous Studio\Diagnostics`; the dialog says it was saved on this computer only. | |
| 50 | Record the build id: `Get-FileHash "$env:LOCALAPPDATA\Programs\Ferrous Studio Qt Preview\ferrous_qt.exe" -Algorithm SHA256` plus **Properties → Details → File version**. Put both in the header table and name the installer/zip file used. | The hash matches the one published for this build; the version matches the installer name. | |

Screenshots to attach, one each: Pre-flight **READY**; Controls **RUNNING** with Stats showing 0 dropped; the deliberate audio clip; the layout at its minimum size (1100×700 on a 1440 panel); TikTok signed in and (if reached) live; the OBS import report; the failure-drill banner/error; the Save diagnostics dialog.

---

## Stop the run

End the test session immediately — do not finish the remaining sections — if any of these happens.
Write down the step number, take a screenshot, save the diagnostics bundle and keep the log.

1. **A crash or hang.** The shell exits, shows a crash dialog, or stops responding and needs Task
   Manager — on launch, on any step above, or on close.
2. **Recording corruption.** A recording that reports **IDLE** but does not play, has no audio, is
   truncated, is missing the failed stretch with no `(recovered)` segment, or any file is deleted or
   overwritten by the app.
3. **The stream dies with no on-screen reason.** The stream or TikTok LIVE stops while the card and
   the dock still claim it is live, or the output stops and the only explanation is in a log the
   tester cannot see — no error line, no red status, no chip change.

Anything else is a normal finding: record it against the step, quote the nearest
[KNOWN-ISSUES.md](qt/KNOWN-ISSUES.md) ID if one matches, and carry on.
