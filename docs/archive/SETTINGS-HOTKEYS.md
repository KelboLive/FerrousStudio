# Hotkeys: rebinding, conflicts and registration state

`app/src/settings_ui.rs` (capture, conflict rules, chips) + `app/src/settings_diff.rs` (the action
label and keycaps for a changed binding). The Hotkeys tab is no longer a raw text field per row.

Nothing about **how** hotkeys are delivered changed: the global-hotkey registration path is still
`app/src/hotkeys.rs` (`Hotkeys::sync` + `poll_with_release`), owned by `app.rs`. Only the value and
its validation are new.

## 1. Capture flow

1. Each row shows its current binding as **keycaps** (`Ctrl + F9`, through the diff panel's
   formatter), an action picker, its registration state chip, and `Rebind`.
2. **Rebind** puts that row into capture mode (a highlighted "Press a chord…" box, with `Esc
   cancels · Backspace clears` under it). The next **non-repeat key press** is consumed from egui's
   input, so it cannot type into a field or trigger the dialog's Esc-to-close.
3. Ctrl/Shift/Alt held at that press become the modifiers; the pressed key becomes the key:
   `Ctrl + F9`, `Shift + F8`, `F9`, `Alt + 1`. The chord is stored in the **existing**
   `Hotkey.keys` string in the `Ctrl+Shift+F9` form the rest of the app already parses
   (`crate::hotkeys::parse`), and drawn as keycaps (`settings_diff::hotkey_value`).
4. **Esc** cancels the capture; the draft is unchanged. **Backspace** or **Delete** clears the
   binding (an empty chord is "unbound"; `Hotkeys::sync` skips it). The row's **action is never
   changed** by a rebind.
5. The `Windows` key is not captured as a modifier: Windows reserves almost every Win chord and
   most never reach the app. A typed/loaded `Win+L` is still refused by the reserved list.
6. Punctuation is mapped to the names `global-hotkey` parses (`=`, `[`, `]`, `` ` ``, `;`, `/`,
   `\`, and their shifted forms), so a captured chord always round-trips through
   `crate::hotkeys::parse`.

## 2. Conflict rules (before saving)

`hotkey_issues(&[Hotkey])` returns one message list per row:

* **Duplicate chord** - two non-empty bindings that normalise to the same chord. Comparison is
  case- and modifier-order-insensitive (`Ctrl+Shift+F9` = `shift+ctrl+f9`). **Both** rows get
  `Also used by <the other action>`, e.g. `Also used by Start/Stop Streaming`. Clearing the second
  binding resolves it.
* **Reserved** - the list in §3, with its reason.
* **Invalid** - a modifier-only binding (`Ctrl`, `Ctrl+Shift`), an incomplete one (`Ctrl+`), or
  anything `crate::hotkeys::parse` rejects.
* Empty bindings are valid and never conflict.

While any row has an issue, **Apply and OK are disabled** (hover explains why) and the button row
shows `Resolve the hotkey warnings first`. The pending-changes panel still shows the value change,
and Revert still works. A conflict is *not* refused at capture time: capturing the second chord
sets it and both rows warn, because the operator may want to see the duplicate and change the other
row.

## 3. The reserved list (small, justified)

Kept deliberately short - only combinations Windows (or this app's own window) consumes before
Ferrous sees them:

| chord | why |
| --- | --- |
| `Alt+F4` | Windows closes the window; it is also **this app's quit**, since there is no separate Quit action. Use File -> Exit or the tray. |
| `Alt+Tab` | Windows window switcher. |
| `Ctrl+Alt+Del` | Windows secure attention; never delivered to an app. |
| `Win+L` | Windows locks the PC. |

Nothing else is guessed. In particular a bare `F4` is allowed; only `Alt+F4` is reserved. Other
OS refusals can only be discovered at registration time; those still appear as a toast from
`Hotkeys::sync` after Apply.

## 4. Pending row and the formatter

A rebind changes only `hotkeys.<i>.keys`. The diff names the row by its action (the new
`settings_diff::label_hotkey_rows`), not by the array index, and the value is drawn as keycaps:

```
Hotkeys · Start/Stop Recording · Ctrl + F9 → F9
```

`settings_diff::hotkey_value(keys)` exposes the same keycap presentation (`text` plus the `keys`
tokens) so the Hotkeys tab and the pending panel agree. Nothing else in the draft moves.

## 5. Re-registration hook

The dialog does **not** call re-registration, and does not need to:

* `app.rs`'s `FerrousApp::tick` calls `self.hotkeys.sync(&self.settings.hotkeys)` every frame.
  `sync` is a no-op once `bound` matches (one slice compare), re-registers on a change, and returns
  problems that `app.rs` toasts.
* After a successful Apply, `app.rs` adopts the new `Settings`; the next `tick` sees the changed
  `hotkeys` and re-registers. The dialog's Apply path is unchanged, so there is **no new app.rs
  call** for the capture flow.
* The dialog's reserved list prevents the known-bad chords; any *other* OS refusal is reported by
  `sync` after Apply, not before.

**Delivery caveat (from the tray lane):** global hotkeys are registered with Windows, but the app
drains the key queue in `FerrousApp::ui` -> `tick` (`poll_with_release`). eframe runs `logic` but
not `ui` while the window is hidden/minimized (close to tray), so a hotkey can be **registered and
still not fire while hidden**. The tab says so under the list and links `docs/archive/APP-TRAY.md`; the
follow-up is to drain `poll_with_release` from `App::logic` (or a `pump_hotkeys`). It is a known gap,
not silently implied as working.

## 6. Registration state chip (reported hook, not reachable today)

Each row ends with a chip:

* `Registered` when `SettingsWindow.hotkey_status` has `(action, true)`;
* `Not registered` when it has `(action, false)`;
* `state unknown` when the status list is empty - which is what this build shows, because the dialog
  cannot see `global-hotkey`'s registration from `app.rs`.

The hook to make the chip real (not applied here; `app.rs`/`hotkeys.rs` are outside this lane):

1. `app/src/hotkeys.rs` - add an accessor over `bound` + `actions`:
   ```rust
   pub fn status(&self) -> Vec<(HotkeyAction, bool)> {
       self.bound
           .iter()
           .filter(|b| !b.keys.trim().is_empty())
           .map(|b| {
               let registered = parse(&b.keys)
                   .ok()
                   .is_some_and(|hk| self.actions.contains_key(&hk.id()));
               (b.action.clone(), registered)
           })
           .collect()
   }
   ```
2. `app/src/app.rs`, in the `if self.settings_win.open { ... }` block where `link_ports` and
   `goxlr` are already copied:
   ```rust
   self.settings_win.hotkey_status = self.hotkeys.status();
   ```
3. `SettingsWindow.hotkey_status` is already the field (empty by default).

`Registered` means Windows accepted the chord, not that a press will be seen while hidden (§5).

## 7. Tests

Pure, in `settings_ui.rs::hotkey_tests`:

* `capture_sets_the_chord_keeps_the_action_and_formats_keycaps` - Ctrl+F9 capture, action preserved,
  `hotkey_value` → `Ctrl + F9` keycaps, `hotkeys::parse` accepts it;
* `duplicate_chords_name_the_other_action_on_both_rows` - case/order-insensitive duplicates, both
  messages, and a unique pair with no issues;
* `the_reserved_list_is_refused_with_its_reason` - Alt+F4/Alt+Tab/Ctrl+Alt+Del/Win+L/Super+L, and
  bare F4 allowed;
* `a_modifier_only_binding_is_refused` - Ctrl/Ctrl+Shift/Alt/Win, and a physical modifier key stays
  pending without changing the row;
* `backspace_clears_and_escape_cancels` - clear and cancel leave the expected state;
* `a_valid_rebind_is_one_pending_row_labelled_by_action` - exactly one diff row,
  `Hotkeys · Start/Stop Recording · Ctrl + F9 → F9`, action unchanged;
* `registration_state_is_only_claimed_when_reported` - Some(true/false)/None.

`cargo test -p ferrous hotkey` covers these (plus the crate's existing hotkey parser test).

## 8. Files

`app/src/settings_ui.rs` (capture model, validation, conflict list, tab UI, chips, Apply gate),
`app/src/settings_diff.rs` (action-labelled hotkey rows + `hotkey_value` keycaps), this document.
`app.rs`, `crates/**`, `ui-qt/**`, `docks.rs` and `presets.rs` were not touched.
