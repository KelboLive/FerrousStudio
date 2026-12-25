# w3f — TikTok LIVE and TikTok chat

**Status:** replacement files, **not applied**. `docs/wip/w3f/TikTokDock.qml` and
`docs/wip/w3f/TikTokChatDock.qml` are drop-ins for `ui-qt/TikTokDock.qml` and
`ui-qt/TikTokChatDock.qml`. Nothing else has to change: both files are already in
`ui-qt/CMakeLists.txt` (lines 151–152), `Main.qml` only instantiates the types, and no new import
is added (all three imports are the ones the files already had).

Written against `docs/mockups/ui-tiktok.html` (all three LIVE states, the six metrics, the chat
event stream), `docs/mockups/README.md` (palette, 9 px floor, radius ladder, state and honesty
rules), `ui-qt/Theme.qml` (including the `line` / `good` / `bad` / `warn` / `radiusMd` / `radiusLg`
aliases) and the bridge contract in `ui-qt/tiktokbridge.h` + `ui-qt/tiktokchatmodel.h`.

Checked with `qmllint` 6.8.3 against a copy of `ui-qt/` with a generated `qmldir`: **only
`unqualified access` warnings for the context properties** (`tiktokBridge`, `tiktokChat`, `qsTr`) —
the same class both files already had, plus zero warnings of any other kind (the originals also
produced five `Quick.layout-positioning` warnings between them, now gone).

---

## 1. Public surface — preserved exactly

`Main.qml` instantiates both docks with no bindings and reads no member of either one:

```
Main.qml:1568  TikTokDock { id: tiktokPanel }
Main.qml:1579  TikTokChatDock { id: tiktokChatPanel }
Main.qml:915   case "tiktok": return tiktokPanel        // the panel report / dock layout
Main.qml:916   case "tiktok-chat": return tiktokChatPanel
Main.qml:7866  tiktok: tiktokPanel, tiktokChat: tiktokChatPanel   // case 381 stock-control audit
```

Everything below is therefore the dock's contract rather than a call site's requirement — and it is
kept verbatim anyway (same names, same types, same meaning). **Nothing was added to either root
either**: every new derived value and helper is a member of a private `QtObject` (`phase` in the
LIVE dock, `room` in chat), so `panel.<member>` still lists exactly what it listed before.

### `TikTokDock.qml`

| Member | Line (new) | Meaning / kept from |
|---|---|---|
| `readonly property bool available` | 26 | `tiktokBridge.available` |
| `readonly property bool ready` | 27 | `signedIn && canBeLive` |
| `readonly property bool busy` | 28 | `startPending \|\| signingIn \|\| accountState === 2` (unused before and now; kept) |
| `readonly property bool canGoLive` | 30 | `ready && !live && !startPending` — still the only gate on Go Live |
| `function openLogin()` | 33 | opens `tiktokBridge.loginUrl` externally |

### `TikTokChatDock.qml`

| Member | Line (new) | Meaning / kept from |
|---|---|---|
| `readonly property int kindCount` | 24 | `tiktokChat.count` (now also the DockRail fact) |
| `function glyph(kind)` | 32 | the bridge's kind → glyph map, byte for byte |
| `function tint(kind)` | 47 | the bridge's kind → colour map, byte for byte |

The file-local inline components are not part of any contract: `Field` is the same
`FerrousField` wrapper in both files; the LIVE dock's `Toggle` (`FerrousButton` "On/Off") is
replaced by the shared `FerrousCheck`; the chat dock's `Stat` is reimplemented as a tile (same name,
same purpose, still file-local).

---

## 2. What changed — TikTok LIVE (`TikTokDock.qml`)

**Three states, not one form.** `phase` (lines 42–169) reduces the bridge to `onAir`, `starting`,
`ending`, `failed`, `signedIn`, `signingIn`, `checking`, `expired`, `accountFailed`; the body shows
exactly the parts that apply:

| State | What the dock shows |
|---|---|
| Bridge missing | `TikTok bridge unavailable` + "The dock is disabled; the rest of the shell works as usual." + the bridge's `detail` in mono (lines 354–389) |
| Signed out | state pill (`not connected` / `checking the sign-in` / `signing in` / `sign-in expired` / `account check failed`), account card **No account / sign in to start a LIVE**, the sign-in sentence, the read-only login URL + `Open page`, a full-width **Sign in to TikTok**, then the room form with a **disabled** Go LIVE and its reason |
| Ready | account card **@handle / can create a LIVE room** with `Check` + `Sign out`, green `ready` pill, title with counter, game/topic search + results, `Mature content · 18+ viewers only`, `Use TikTok for the next stream`, then **Go LIVE on TikTok** |
| Creating | `creating room` pill, button text `Creating room…` (disabled) beside `Cancel` |
| On air | red live card: dot + `HH:MM:SS` timer + handle pill, six metrics in two 3-tile rows, room line, `ending…` while `liveStatus === 3`; then **End LIVE** (danger, disabled while ending) and the title read-only (lines 748–861) |
| Failure | inline note in the mockup's red recipe carrying the bridge's own `liveError` (or `LIVE room error`) + `Try again` when retrying is meaningful; a second note carries `accountError` + `Retry` (lines 863–877) |

**The six metrics.** WATCHING, PEAK, LIKES, DIAMONDS, FOLLOWS, GIFTS (`tiktokBridge.viewers`,
`peakViewers`, `likes`, `diamonds`, `follows`, `gifts`), mono 13 over a 9 px tracked key, in the
mockup's 3 × 2 grid. They read `—` whenever the dock is not on air, because those numbers belong to
a room and "0" would be a claim (README "a number is never invented").

**Honest availability.** A disabled Go LIVE always says why (`Unavailable until you sign in.` /
`Unavailable: this account cannot create a LIVE room.`). The "Use TikTok for the next stream" row
keeps its explanatory `creates the room and fills the key when you go live`. The account card names
the state in the bridge's own words (`accountStateText` is no longer used verbatim, but every label
is derived from the same five states).

**Scroll instead of clip.** The body is a `Flickable` with a 10 px `ScrollBar` (lines 311–319), so a
560 × 620 float — the size verify case 40 uses — never cuts the Go LIVE row off. The ready state
keeps the same controls as before; the signed-out state is taller than it was because it now carries
the account card *and* the room form.

**Chrome.** `DockRail` replaces the duplicated `TIKTOK LIVE` kicker (KDDW already owns the title
bar) and carries the fact: `Not connected` / `Ready` / `On air` + the handle. **No ⋯ menu**: `Main.qml`
has no `dockCommand` wiring for `"tiktok"` (or `"tiktok-chat"`), so a menu whose Float/Close entries
did nothing would be a dead action. When Main wires it, `showMenu: true` plus
`onFloatRequested/onCloseRequested → root.dockCommand(...)` is the two-line change.

**Same behaviour kept.** Setter calls, debounce (450 ms category search), `onEditingFinished` for the
title, the `Connections` re-sync of the fields when neither has focus, the category result rows, the
`Read-only login field` focus reset (`cursorPosition = 0`), and the output/status/footer lines
(`liveStatusText`, `outputStatus`, `lastError`, `tiktokBridge.detail`) are all unchanged.

---

## 3. What changed — TikTok chat (`TikTokChatDock.qml`)

**Six live stats in one strip** (lines 360–377): 1 px `Theme.line` gaps between six tiles on
`panelFill`, mono 13 value over a 9 px tracked key, `—` until the feed is live. Same six bridge
properties as the LIVE dock, so the two docks never disagree.

**Rows are events, not a log** (delegate at 463–623):

- **60 px row pitch** — a 57 px row plus the mockup's 3 px gap, built into the delegate
  (`height: visible ? 60 : 0`, line 487) so a hidden row takes exactly no space in the ListView.
- **20 px kind chip** (lines 512–530) with one letter (C/G/J/F/L/S/V/·) in the kind's `tint()`
  colour at 20 % fill — the mockup's C/G/J/F/L.
- **Who line at 13 px demi-bold**, then **the message at 13 px** (lines 533–565), one line each,
  elided rather than wrapped so the 60 px pitch holds. `Theme.text` on `Theme.bg` is ~16:1, above
  the mockup's 14.5:1 figure.
- **Gift rows** get the only highlight (10 % tint wash + 1 px 28 % border) and the **gem pill**:
  `◆ count × diamonds` in an accent-2 pill (lines 583–590) — the number people watch.
- **Right column** is the bridge's `kindLabel` in mono 9 (chat/likes/viewer/gift/…), replaced on
  hover by the row actions.
- **Moderation on the row** (lines 593–622): `Copy` (the row's own `summary`) and `Hide` (mute that
  sender for this session). Hiding is client-side only and the footer says how many are hidden
  (`N hidden`, which resets them) — no server call, no dialog. Footer also has `Pause`/`Resume`
  (stop following new rows — the mockup's Pause, implemented as the only thing it can honestly do
  here), `Copy` (whole feed via `summaryAt`) and `Clear` (`tiktokChat.clear()`).
- **States**: off → `Chat opens with the LIVE` + `Watch @handle` (only when the account has a
  handle); waiting/connecting/reconnecting → the bridge's status text, spinner while connecting;
  live with no rows → `Connected` / `Nothing has happened in the room yet.`; problem → the empty
  state names `chatProblem` with `Retry`, or an inline warn note above the footer when rows already
  exist (lines 624–683).

**Copy** uses one off-screen `TextEdit` (`id: copyBuffer`, line 338) with `selectAll()` + `copy()`:
QML still has no clipboard object. It is not a form control, so the case-381 stock-control audit
stays at 0; it is invisible and not in the tab chain.

**Feed chrome.** `DockRail` carries `N rows` + `@handle`/status; a state pill (`● live`, `not live`,
`room feed problem`, …) sits above the feed with a `N dropped` pill when `droppedEvents > 0`. The
old `TIKTOK LIVE CHAT` kicker is gone for the same reason as above.

---

## 4. The secure hand-off, preserved and cited

Today the dock only ever calls the bridge; the key is created by the service and handed by
`TikTokBridge::takeStartResult()` straight to the engine output, which then wipes it
(`ui-qt/tiktokbridge.h:96-110, 328-334`, `ui-qt/README.md:95-98`).

- **Original line:** `ui-qt/TikTokDock.qml:485` — `onClicked: tiktokBridge.goLive()`
- **New line:** `docs/wip/w3f/TikTokDock.qml:718` — `onClicked: tiktokBridge.goLive()`
  (identical call, identical arguments: none)
- Marked comment above it: `TikTokDock.qml:705-711`
- The same statement in the UI, for the streamer: `TikTokDock.qml:730` —
  *"The room and its key are created on Go Live. The key goes straight to the encoder and never
  appears here."*

`grep -in "key\|rtmp\|secret\|token\|password\|echoMode"` over both new files returns **only comment
text and those two sentences**: there is no key property, no key field, no echo mode, no log line
and no settings write in either dock. The only two calls that can start or stop a stream are
`tiktokBridge.goLive()` (line 718, and the `Try again` retry at 876) and `tiktokBridge.endLive()`
(line 841) — neither passes a credential.

---

## 5. Tokens and sizing

- **Colours:** `panelFill`, `bg`, `surface`, `line`, `lineSoft`, `border`, `text`, `muted`, `faint`,
  `accent`, `accentSoft`, `accentDim`, `accentInk`, `accent2`, `ok`, `warn`, `live`, `hover`, `scrim`
  — plus alpha shades of those tokens (`Qt.rgba(Theme.live.r, …, 0.06)` for the on-air card, 0.10 for
  a gift row, 0.20/0.45 for a kind chip and a pill). No colour literal anywhere in either file. Red
  is used for on air (`live` pill filled, live card, end action) and for the failure note only.
- **Type:** every `font.pixelSize` is a `Theme` integer; nothing below `Theme.fontMicro` (9). Chat
  message and who are `Theme.fontTitle` (13). The LIVE timer uses `Theme.fontHeading` (16) because
  the mockup's 17 is not on the ramp.
- **Radii:** `Theme.radius`, `radiusSm`, `radiusXs`, `radiusControl`, and `Theme.pill(h)` for chips
  and pills. No numeric radius literal.
- **Space:** `space1…space6`, `borderWidth`, `dividerWidth`, `controlSm`; heights are integers
  (20 pill, 22 gem pill, 24 list row / check, 26 avatar, 40 metric, 46 account card, 50 stat strip,
  57+3 = 60 chat row, 28 rail, 30/36 buttons).
- **Motion:** none added. Hover/press/focus are `FerrousButton`/`FerrousField`/`FerrousCheck`'s own
  token behaviour; no animations, nothing ambient (GPU/idle rule).

---

## 6. Deliberate omissions (flag these in review)

1. **No viewer sparkline on the live card.** The mockup's 12-bar strip needs history; the bridge
   publishes one folded `viewers` value. Inventing a curve would break the "a number is never
   invented" rule. The card shows the room line instead.
2. **No follower count on the account card.** The mockup says "1 240 followers"; `TikTokBridge` has
   no follower property, so `accountDetail` says what it knows ("can create a LIVE room").
3. **No "gifts only" chip.** The model has kinds but the bridge exposes no filter, and a local-only
   filter is not what the mockup's chip implies. The row is there for it if the bridge grows one.
4. **No per-sender *block*.** Moderation is `Hide` (session mute) + `N hidden` to undo; there is no
   server-side mute in the ABI, so nothing claims to be one.
5. **No ⋯ menu in either `DockRail`.** `Main.qml` has no `dockCommand` handler for `"tiktok"` /
   `"tiktok-chat"` (every other refreshed dock has one). Add the signal + the two connections when
   Main is next touched; `showMenu` flips back on then.
6. **No session persist for Pause or the hidden senders.** There is no settings key for either, so
   they are session state like the mixer's view toggles.
7. **The category results list survives the refresh.** The mockup shows picked chips only; the list
   is the bridge's real `searchCategories` output and verify case 40 injects it, so it stays — but
   restyled to 24 px rows on `bg`, with the emoji removed (no emoji in the icon vocabulary).
8. **Room settings stay visible while signed out.** The mockup's signed-out card has the title only;
   title/category/mature/"Use TikTok" persist in `tiktok.json` before sign-in and are what the room
   is created from, so hiding them would hide the settings the user came to set. Go LIVE is the one
   control that is unavailable, and it says why.
9. **The chat row message is one line, elided.** Two 13 px lines do not fit a 60 px pitch with the
   who line; the mockup's rows are single-line too.
10. **All rows hidden is not an empty state.** If every sender is muted the list is blank; the footer
    still offers `N hidden` to bring them back. Cheap to add a dedicated state if review wants one.

## 7. When this is applied

1. Copy both files over `ui-qt/`. No `CMakeLists.txt`, `Main.qml` or C++ change; no new import.
2. Re-run the two TikTok verify blocks unchanged: case 40 (`40-tiktok-dock.png`, `40b-…`,
   `float tiktok` at 560 × 620) and case 41 (`41-tiktok-chat-dock.png`, `41b-…`,
   `injectDemoFeed()`, `tiktokChat.summaryAt(count - 1)`). Both captures will differ — that is the
   point — and the log lines they print are bridge values, untouched.
3. Case 381 (no stock Qt control in any dock) must stay at `stock 0`: both files use only
   `FerrousButton` / `FerrousField` / `FerrousCheck` / `FerrousEmptyState` / `DockRail` plus plain
   `Text`, `Rectangle`, `ListView`, `Flickable`, `ScrollBar`, `HoverHandler`, `MouseArea`, `Timer`,
   `Connections` — and one `TextEdit` that is the clipboard sink and is not on
   `VerifyAudit.stockPattern`'s list of form controls.
4. Things I could not run (no build allowed in this lane), in the order worth checking:
   - **`TextEdit.copy()` on the hidden buffer.** Select-all + copy is the documented path for
     `QQuickTextEdit`; if the clipboard stays empty on the target machine, the two `Copy` entries
     are the only affected code (row action line 608, footer line 707).
   - **Flickable body in a KDDW guest** (LIVE dock): scrollbar placement and wheel-over-inner-list
     behaviour; both lists use `StopAtBounds`.
   - **The 60 px row pitch at 150 % DPI**: all sizes are device-independent pixels, so the pitch
     should hold, but this is the one place a font-metric surprise would show.
5. No GPU or startup effect: two docks that are closed by default, no animation, no image, no
   shader, no timer beyond the existing 450 ms category debounce.
