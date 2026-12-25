# w1c — toast, toast stack, inline banner

**Status:** new, unregistered. Nothing imports these files yet and no build lists them; they are inert until a
later task copies them into `ui-qt/` and wires them into `Main.qml`. They were written against
`ui-qt/Theme.qml` and the mockups, not compiled — see *When this is registered* at the end.

Sources: `docs/mockups/ui-kit.html` (Toast cell, Banner cell), `docs/mockups/ui-chrome.html` (§03 status bar,
§04 toast — timing, stacking, "NO TOAST"), `docs/mockups/README.md` (palette, 9 px floor, radius scale,
motion, honesty).

---

## Public surface

### `FerrousToast.qml` — one receipt, no lifetime of its own

| | |
|---|---|
| `string kind` | `"success"` · `"warning"` · `"info"` (default `info`; anything else falls back to info) |
| `string message` | one line, elided at the toast's width (12 px body) |
| `string actionText` | optional; drawn uppercase in 10 px mono (`UNDO`). Empty hides the slot |
| `signal actionClicked()` | the text action was clicked or activated from the keyboard |
| `signal dismissed()` | the close button was clicked |
| geometry | `implicitWidth: 420` (the kit's ceiling), `implicitHeight: Theme.controlMd` (28 px), radius `radiusSm` |

Enforces: **no timer, no shadow, no error kind.** A toast never starts a clock (that would be idle work for a
timer nobody reads), never owns the leave fade, and has no error variant — the kind enum simply does not contain
one, so an error cannot be expressed in it.

### `FerrousToastStack.qml` — the column

| | |
|---|---|
| `function show(kind, message, actionText) -> int` | appends a toast, evicts the oldest past the ceiling, returns the new toast id, or `-1` if refused |
| `function dismiss(toastId)` | removes one toast |
| `function clear()` | removes all |
| `signal actionClicked(string actionText)` | forwarded from whichever toast was clicked |
| `int maxToasts` (default 3) | clamped to 1–3; the ceiling is policy, not a preference |
| `int toastCount` (read-only) | how many are showing |
| `var toasts` | the model, oldest first; read it, do not write it — use `show`/`dismiss`/`clear` |
| geometry | `implicitWidth: 420`, `spacing: Theme.space3`; anchor **horizontalCenter + bottom** (a Column with a bottom anchor grows upward; do not anchor left/right, it binds `width` as well) |

Enforces: **at most 3, oldest evicted first, newest nearest the mixer.** `show()` **refuses** error kinds —
`error`, `danger`, `fatal`, `critical` return `-1` and log why, instead of quietly becoming a toast. No timer, no
entrance/exit animation, nothing running while the stack is empty.

### `FerrousBanner.qml` — the inline surface

| | |
|---|---|
| `string kind` | `"error"` · `"warning"` · `"info"` (default `info`) |
| `string message` | wrapped (3 lines max), 11 px / 16 px line height |
| `string actionText` | optional remedy label (`RE-PICK`, `RETRY`); empty hides the slot |
| `signal actionClicked()` | the action was clicked or activated from the keyboard |
| geometry | `implicitWidth: 420`, height from content (floor `controlLg`), radius `radiusSm`, 1 px tinted border |

Enforces: **an error has a place that does not move and does not time out.** Tinted fill *and* 1 px tinted border
per kind (live .10/.40, warn .08/.38, accent .09/.35), ink lifted from the kind colour towards `text` so it clears
AA at 11 px on all three shells.

---

## Rules encoded, and where

| Rule (mockup / README) | Component | How |
|---|---|---|
| Errors never toast; an error is inline with the engine's own text and a Retry | stack, toast, banner | no error kind in the toast; `show()` refuses and logs; banner is the surface |
| 4 s dwell, hover pauses, no countdown bar | caller | nothing in these files owns a clock; the stack has no `Timer` at all |
| max 3, oldest evicted, newest lowest | stack | `toasts.slice()`, `push`, `shift` past the ceiling; Column order |
| No ambient or looping animation | all | zero animations; no Behavior, no RotationAnimator, no pulsing edge |
| No fake depth | toast | no shadow/`MultiEffect`; 1 px `lineSoft` border on `panel` |
| 9 px minimum, integer sizes | all | smallest text is 10 px (action), body 11–12 px; every metric is an int token |
| A dead action is worse than none | toast, banner | the action slot is `visible: actionText !== ""`, never greyed out |
| Meaning by colour, not colour alone | all | kind also drives the glyph (check / warning triangle / info) |
| Accessible names on interactive parts | all | action = `Accessible.Button` + `name` + `onPressAction`; close = `FerrousButton` + `Dismiss notification`; roots expose `AlertMessage` |

## Token mapping (please keep this honest)

`docs/mockups/README.md` describes the wave-1 token *names*; `ui-qt/Theme.qml` today exposes slightly different
ones. These files bind only to what exists, so copying them into `ui-qt/` cannot break on a missing property:

| Asked for | Used here |
|---|---|
| `Theme.line` | `Theme.lineSoft` (the 1 px hairline token; `border` where a stronger rule is wanted) |
| `Theme.good` | `Theme.ok` (`#46c97a`) |
| `Theme.radiusMd` / `radiusLg` | `Theme.radiusSm` (toast/banner, 8 in Graphite) and `Theme.radius` for a panel if ever needed |
| `Theme.radiusSm` | `Theme.radiusSm` |
| `fontMicro..Body`, `space1..4` | as named |

If wave 1 renames `ok`→`good` or adds `line`/`radiusMd`, it is a one-line find/replace per file, not a redesign.
Structural colours are always tokens; only the banner's tint alphas and the ink mix are computed
(`Qt.rgba(tone.r, …)` / `Theme.lerp(tone, Theme.text, …)`), and those numbers are the mockup's.

## Deliberate omissions (flag these in review)

- **No 2 px kind stripe on the toast.** `ui-chrome.html` shows `inset 2px 0 0` on a 42 px toast; at the kit's
  28 px body a full-height stripe has to be clipped to the 8 px corner (extra clip layer) and reads as a stray
  mark. The kind is carried by the icon colour instead.
- **No entrance/leave animation.** The chrome page specifies a 120 ms leave and a 600 ms fade for the status-bar
  line; both are the host's, on an event. A component that animates itself would keep the scene-graph awake for
  a toast that is already leaving (GPU budget: no new passes, no ambient work).
- **No pause-on-hover logic.** The 4 s dwell and hover pause are one `Timer` in the owner. Putting it here would
  mean two owners for one lifetime.
- **Panel fill, not `popupFill`.** The toast is opaque (`Theme.panel`) so it can never sample the backdrop behind
  it; a translucent floating receipt over a live preview is unreadable and costs a blend.
- **Action label is uppercased in the component.** Pass `"Undo"` or `"UNDO"`, it renders `UNDO`: the kit's action
  style is uppercase mono, and it should not depend on the call site remembering.

## When this is registered

1. Copy the three `.qml` files to `ui-qt/` (they resolve `Theme` and `FerrousButton` from that directory).
2. `FerrousToastStack { id: toasts }` anchored bottom-centre, `bottom: mixer.top; bottomMargin: Theme.space4`
   (12 px above the mixer's top rail), `z` above the docks, width clamped to the window.
3. Host the lifetime once:
   `Timer { interval: 4000; onTriggered: root.toasts.dismiss(id) }` — one per shown toast, paused on hover; or a
   single timer for the oldest if the host prefers one object. Never a repeating timer.
4. Replace `ui-qt/Main.qml`'s ad-hoc toast (`root.toastText` / `root.toastError` / `toastTimer`, the 44 px
   `engineToast` Rectangle at y=66): `engineBridge.onEventLogged(kind, message, error)` →
   `error ? banner.show(...) : toasts.show(kind, message, "")`, and `onStartRefused` → a banner, not a toast.
5. Add a `--verify` case: three `show()` calls produce three toasts, a fourth leaves three (the oldest gone), an
   error kind leaves the count unchanged and returns `-1`, and the banner wraps to two lines at 360 px.

## One thing a caller does differently

Today a caller says "here is some text" (`root.toastText = …`) and the shell owns the text, the colour and the
one-at-a-time replacement. From now on a caller says **what kind of thing just happened**
(`toasts.show("success", "Clip saved · 00:38", "UNDO")`), and if it is an **error it is not a toast at all** — it
goes to a `FerrousBanner` in the dock that owns it, which is the only copy that is still on screen ten seconds later.
