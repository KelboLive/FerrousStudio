# Cursor overlay (DXGI display capture)

Status: implemented (code + unit tests), **live measurement owed**. Owner files:
`crates/ferrous-capture/src/{cursor.rs,dxgi.rs}`, `crates/ferrous-render/src/{lib.rs,gpu.rs}`,
`crates/ferrous-engine/src/lib.rs`.

## The problem

DXGI Desktop Duplication returns the composed desktop **without** the pointer (the pointer is a
separate hardware-composited plane). A display capture therefore has to draw the cursor itself.
Until this change it did: `CursorCapture` drew the shape into the captured texture before publish.

That made the pointer part of the picture, which was correct while every desktop frame was
published — and wrong after the pointer-only filter (`docs/archive/POLISH-LEDGER.md` §2, first row). A
frame whose `LastPresentTime == 0` carries only a pointer update; the capture releases it without a
copy or a publish. On a desktop with nothing animating (no video, no clock, no typing) the picture
therefore stops advancing while the pointer keeps moving, so the baked-in pointer froze at its last
published position. `POINTER_STALL_WARN` logged it after 2 s; it could not fix it.

Republishing the last desktop frame on every pointer-only tick would fix the picture at the cost of
copying and composing the whole desktop at the mouse's event rate (a 1000 Hz mouse is ~16× a 60 Hz
picture). The cursor is a few hundred bytes and moves independently of the picture, so it belongs in
the compositor, not in the capture.

## Design

**Capture (`ferrous-capture`).** `CursorSource::poll(origin)` runs on every capture tick, before
`AcquireNextFrame`, so pointer-only ticks update it too:

- `GetCursorInfo` every tick — a few microseconds — for position, visibility and the `HCURSOR`.
- The shape is re-read only when the `(HCURSOR, displayed pixel size)` cache key changes: a new
  cursor shape, a display-scaling change, or an accessibility pointer-size change. A moving pointer
  never re-reads it.
- The displayed size is the monitor's (`GetDpiForMonitor` of the captured output), not the primary's:
  `pixel_size = round(CursorBaseSize * dpi / 96)`, with `CursorBaseSize` read from
  `HKCU\Control Panel\Cursors` (32 at 100 %, the pointer-size slider writes 48…256). The two inputs
  are re-read at most every 2 s. The resource is rendered at that size with `DrawIconEx` into a
  32-bpp DIB, which scales the real bitmap the cursor scheme selected and leaves premultiplied BGRA
  (GDI's `AC_SRC_OVER`), unpremultiplied once for the compositor:
  - colour cursors take that path; a legacy colour bitmap whose render leaves no alpha falls back to
    the AND-mask extraction, scaled to the same size;
  - monochrome cursors (no colour bitmap; `DrawIconEx` leaves no alpha for them) have their AND/XOR
    masks scaled with nearest sampling and encoded as the four pixel kinds, flagged `invert`
    (transparent / black / white / invert-the-desktop).
- One `Arc<CursorImage>` per rendered shape, shared on `Shared::cursor`;
  `DxgiDisplaySource::cursor_overlay()` hands it out. A moving cursor reuses the same image, so
  nothing is converted or uploaded again.

`capture_cursor` keeps its meaning — "the pointer is visible in the picture". For DXGI it now means
"the compositor draws the overlay"; WGC still bakes it in with `SetIsCursorCaptureEnabled` and
returns no overlay, so there is one cursor either way.

Because the cursor is no longer drawn into the captured texture, `capture_cursor` no longer forces
the copy ring: `FERROUS_CAPTURE_HOLD_DXGI=1` (zero-copy held surface) is now compatible with it.

### Size, DPI and hotspot

`GetIconInfo`/`GetDIBits` returns the bitmap at the *resource* size (typically 32x32, already scaled
to the primary display's DPI), not what Windows draws. Windows draws the pointer at
`round(CursorBaseSize * monitor_dpi / 96)` physical pixels, so a 150 % user expects 48x48 and a
200 % user 64x64 (and a bigger pointer-size setting multiplies that):

| Scale | Base 32 (default) | Base 48 (slider step 2) |
|---|---|---|
| 100 % (96 dpi) | 32 | 48 |
| 125 % (120 dpi) | 40 | 60 |
| 150 % (144 dpi) | 48 | 72 |
| 175 % (168 dpi) | 56 | 84 |
| 200 % (192 dpi) | 64 | 96 |

The overlay draws the image top-left at `screen_position - capture_origin - displayed_hotspot`, with
`displayed_hotspot = round(stored_hotspot * pixel_size / stored_size)`. Both terms are in physical
pixels, so the pointer lands where Windows puts it. `DrawIconEx` itself places the image's
upper-left at the requested point and does not use the hotspot; that is why the hotspot is scaled
separately. The DPI is the captured monitor's effective DPI, so a mixed-DPI desktop draws the
pointer at each monitor's own size (the size inputs are re-read within 2 s if scaling changes).

Why not the obvious APIs: `SPI_GETICONMETRICS` reports *icon* metrics (`iIconWidth`/`iIconHeight`),
not the pointer; `GetSystemMetricsForDpi(SM_CXCURSOR, dpi)` is quantised to the resource sizes the
cursor scheme ships (on this machine it returns 32 at 96, 32 at 120, 48 at 144, 48 at 168, 64 at
192), so it would give a 125 % user 32 px instead of the 40 px Windows draws. `CursorBaseSize` is
DPI-independent and the rule above reproduces the display size at every scale step.

The DIB is zeroed and GDI blends the cursor into it; the result is premultiplied, so
`unpremultiply()` converts it to the straight alpha `VideoFrame` expects before it reaches the
compositor.

**Compositor (`ferrous-render`).** A new `Sprite` is an ordinary textured quad plus its placement:

```rust
pub struct Sprite {
    pub after: usize,          // the layer it draws over (draws before any later layer)
    pub frame: VideoFrame,     // the cursor image, a few KB
    pub transform: Transform,  // canvas-space placement (already scaled/rotated with the source)
    pub invert: bool,          // monochrome: destination-inverting blend
}
```

`Renderer::compose_timed_sprites(&layers, &sprites)` threads them through both backends;
`compose_timed` is the same call with an empty list.

- CPU: after drawing layer *i* it draws that layer's sprites. A monochrome sprite uses
  `blend_invert` (`src * (1 - dst) + dst * (1 - srcA)`), which reproduces the hardware cursor;
  colour sprites use the ordinary layer path.
- GPU: `prepare_with_sprites` stages each sprite as one extra `DrawnLayer`. Sprites **never enter
  the static prefix**: a cached display layer stays cached while the pointer moves, so the cost is
  one tiny quad, not a full source redraw. Sprites of prefix layers are drawn right above the
  prefix; dynamic layers' sprites right after their layer. A monochrome sprite selects a second
  composite pipeline with the inverting blend (`OneMinusDst`, `OneMinusSrcAlpha`); everything else
  is the existing pipeline.
- Damage/tiles (B3): the B3 plan remembers the previous frame's sprite keys; a moved or reshaped
  cursor marks the old and new sprite boxes, so a tile compose redraws only the tiles the pointer
  crossed (typically 1–4). A sprite appearing/disappearing changes the sprite count and falls back
  to a full compose for that frame.
- The memo is bypassed whenever sprites are present: the memo key is the layer set, and the cursor
  moves independently of it.

**Engine (`ferrous-engine`).** `scene_layers` asks each cached source for `cursor_overlay()` after
it samples the source's frame, builds the sprite from the item's final transform (group mapping and
`scale_transform` already applied) and hands the sprites to `compose_timed_sprites`. The source's
layer and the sprite share one `SceneLayers` entry, so the pointer sits directly above its source
and below later layers. The cursor image is cached in `CachedSource` by `Arc` identity: a moving
pointer allocates nothing per frame, and the GPU texture is uploaded once per shape.

`cursor_transform` is pure and unit-tested: it places the image at
`position - capture origin - hotspot` in source pixels, clips it to the source's crop (so a pointer
half off a cropped source shows only its visible part), scales it with the source, and — when the
source is rotated — rotates it about the same centre. Point sampling keeps it crisp when the capture
is scaled. It returns `None` when the pointer is outside the capture (another monitor, or outside a
crop), so a full-screen capture draws nothing when the pointer is elsewhere and a window capture
only draws when the pointer is over that window's area.

## Cost

| Event | Before | After |
|---|---|---|
| pointer-only tick | release frame, **no** picture update; baked cursor frozen | `GetCursorInfo` (µs); no frame copy, no publish, no GPU work |
| cursor shape change | GDI read + texture update **on the capture device** (only on new desktop frames) | one `DrawIconEx` render at the displayed size, one `Arc` handed over; compositor uploads the texture once |
| cursor move over a static desktop | frozen until something else presents | one small quad per compose, plus the damaged 32 px tiles it crossed; source layer stays in the static prefix |
| captured desktop frame with `capture_cursor` on | forced copy ring (full-frame `CopyResource`), cursor draw into the ring | held/zero-copy path available again; no cursor draw into the capture |

The pass count is unchanged except for the sprite quad (and a few damaged tiles). There is no
read-back, no extra full-canvas pass, and no republish of the desktop. On the CPU fallback the opaque
bottom-layer shortcut is skipped when a sprite is present (the canvas is painted and the layer drawn
normally) — a CPU-only cost, never on the GPU path.

## Tests

- `ferrous-capture` `cursor::tests`: the DPI size rule (100/125/150/175/200 % → 32/40/48/56/64,
  larger bases, rounding), hotspot scaling, and the `(HCURSOR, pixel size)` cache rule; a real
  synthetic-cursor DIB render at 48x48 (`CreateIconIndirect` → `DrawIconEx` → `GetIconInfo` →
  straight-alpha red, hotspot 16→48 = (6,9)); a scaled monochrome mask keeps its two halves and
  kinds; DIB→BGRA mask-as-alpha; placement / clipping / off-monitor rules; DIB stride. `dxgi::tests`
  keep the pointer-only classification and prove a pointer-only tick is counted and carries no
  picture.
- `ferrous-render` `tests`: a moving cursor sprite changes exactly the cursor's pixels and nothing
  else; a monochrome sprite inverts the desktop under it; the existing prefix/damage/parity suites
  run unchanged (sprites empty).
- `ferrous-engine` `cursor_overlay_tests`: `cursor_transform` mapping (hotspot, monitor origin,
  scale), edge clipping, and off-source / cropped-out rejection. (The first version of this test
  expected `position.y - 100` instead of `position.y - hotspot.y`; the transform was right and the
  test was corrected to 117, not weakened.)

Commands run for this lane: `cargo test -p ferrous-capture --lib`,
`cargo clippy -p ferrous-capture --no-deps -- -D warnings`, `rustfmt --check`,
`cargo test -p ferrous-engine --lib cursor_overlay_tests`.

## What must be measured on a live desktop

The script does the first item end to end (launch/attach, foreground check, square sweep, log
assertions, screenshot) and prints `RESULT=PASS|FAIL` in the probe style:

```powershell
pwsh -File tools/cursor-probe.ps1                 # 20 s sweep, ~200 Hz, screenshot in %TEMP%
pwsh -File tools/cursor-probe.ps1 -DryRun          # plan only, launches nothing
pwsh -File tools/cursor-probe.ps1 -SweepSeconds 30 -OutDir D:\perf\cursor
```

It needs a DXGI display capture source on the monitor with an empty desktop area outside the app
window (hovering the app would repaint and legitimately publish frames); it refuses/warns otherwise.
The log must contain `dxgi capture:` lines, so `FERROUS_CAPTURE_STATS=1` must be set before the app
starts (the script sets it when it launches the app itself).

1. **Static desktop, moving mouse** (the whole point): `tools/cursor-probe.ps1` asserts
   `pointer-only N/s > 0`, `published 0/s`, `copies 0.0/frame`, no stall warning and no `cursor:`
   line, and saves `cursor.png` (PrintWindow) showing the pointer in the app's preview.
2. **GPU cost** with `pwsh -File tools/gpu-probe.ps1 -Launch` and `tools/pipeline-budget.ps1`:
   compare a mouse sweep against idle. Expected: a small delta on the compose pass (one quad), no
   change in compose passes, no read-backs. The row in `POLISH-LEDGER.md` §2 is owed these numbers.
3. **Cursor appearance**: colour arrow, I-beam, hand, a monochrome crosshair if available, and an
   animated (busy/hourglass) cursor. Check hotspot alignment at 100 %, 125 %, 150 %, 175 % and
   200 % and with the source scaled/rotated/cropped on the canvas; the probe's screenshot is the
   quick look, the DPI-graded check is manual (this machine is 100 %).
4. **Monochrome invert**: a monochrome cursor over light and dark pixels must invert, not paint
   white. This is the one visual path with a dedicated blend; screenshot parity against the old
   baked draw is the check.
5. **Held path**: `FERROUS_CAPTURE_HOLD_DXGI=1 FERROUS_CAPTURE_STATS=1` with the cursor on. The
   stats should show `path held`, `copies 0.0/frame`, and the pointer must still move.

## Known limits / owed later

- **Animated cursors (`.ani`) do not animate.** `DrawIconEx` renders the frame selected by
  `istepIfAniCur`; we pass 0, and Windows exposes **no API for the frame currently animating**
  (the accepted answer to the long-standing "which step of an animated cursor is being shown"
  question is that there is none; OBS' cursor capture is likewise a static image). A busy/wait
  cursor therefore shows its first frame. Fixing it means reading the cursor file from
  `HKCU\Control Panel\Cursors` and running the `.ani` frame clock ourselves — a follow-up, not done.
- The size rule assumes `CursorBaseSize` is the pointer-size setting (it is what Windows' own
  pointer-size control writes). A third-party scheme that ships a larger resource without changing
  `CursorBaseSize` would draw at the base size × DPI, which may be smaller than Windows' render.
- The bitmap being scaled is whatever `GetIconInfo` exposes, which is already the *primary*
  display's resource size; a captured monitor at a **higher** scale than the primary therefore
  upscales that bitmap rather than loading the larger resource from the cursor file
  (`LoadIconWithScaleDown` on the registry path would be needed for that). The *size* is always the
  capture monitor's, so it is never small — only marginally softer in that mixed-DPI direction.
- **WGC window/game capture** still bakes the cursor (it asks the compositor for it:
  `SetIsCursorCaptureEnabled`). It returns no overlay, so no double draw. Moving the window overlay
  to `WGC` as well would need the window rect (`GetWindowRect`) and is not done here.
- **Nested scenes, the studio preview side-render, the multiview sheet and GPU transitions** take
  the layer list without sprites, so a display capture nested or shown there lacks the overlay.
  The program and vertical canvases have it.
- The cursor does **not** go through the source's video filters or its blend mode; it is drawn as a
  normal sprite above the source's unfiltered frame. OBS filters the baked cursor with the source;
  matching that would mean drawing sprites through the filter chain (a pass per filtered layer —
  `GPU-BUDGET.md` says no).
- The CPU compositor paints the background before an opaque bottom layer when a sprite exists (the
  opaque shortcut is disabled); the GPU path keeps its prefix.
