# Tooltips (ui-kit parity)

The mockup specifies one tooltip surface (`docs/mockups/ui-kit.html:53-60, 242, 255-257`):

| Token | Mockup |
|---|---|
| delay | 400 ms |
| size | 238 px wide card, 7/9 px padding, 8 px radius |
| fill / edge | `#12151f` / 1 px `--line` |
| type | 11 px / 1.45, `--muted` ink |
| notch | 8x8 rotated square, 14 px in from the leading edge |

## Why a component and not a style

Qt's attached `ToolTip` renders Basic's frame: radius 0, `palette.toolTipBase`
fill, 6 px padding, no notch, no width, cursor-relative. The attached API
exposes only `text`, `delay`, `timeout` and `visible`, so there is no per-site
hook for the frame.

The supported global route is a Qt Quick Controls *style* module. Two facts
ruled it out here:

1. `QQuickStyle::setStyle("Basic")` is deliberate (main.cpp): the app draws
   every control itself from `Theme.qml`.
2. Setting the style to a QML-only directory (the app's own
   `:/qt/qml/FerrousShell/style` with one `ToolTip.qml`) makes Qt treat it as a
   **native** style, and every `background`/`contentItem` customization in the
   shell then fails with *"The current style does not support customization of
   this control"* (`FerrousButton.qml:135`, `FerrousField.qml:78`, ...). A
   non-native custom style needs a `QQuickStylePlugin` DLL, which would add a
   packaging/startup surface for one hover frame.

So the frame is `ui-qt/FerrousToolTip.qml`, a `Popup` component with the same
API shape as the attached properties:

```qml
FerrousToolTip {
    text: qsTr("Save")
    shown: hovered          // the old ToolTip.visible binding
    hoverDelay: 400         // default; only non-400 sites state it
}
```

Placement: above the owning control (Basic's own default), flipped below when
there is no room, horizontally clamped inside the window; the notch sits on the
edge facing the control, so it points at the control in both placements. The
bubble opens after `hoverDelay`, closes when `shown` falls, takes no focus, and
cannot be dismissed by an outside click (a click ends the hover anyway).

## Sweep

All **135** attached sites across **35** files were converted in the same
change; no site was left behind. 45 `ToolTip.delay: 400` lines were dropped
(the default) and the 18 non-400 delays (200/300/500/600 ms) map to `hoverDelay`.

Attached bindings resolved unqualified names against the control they were
written on. The new object is that control's lexical child, so those references
are qualified (`parent.hovered`, `parent.text`, `parent.enabled`, `parent.live`)
and re-evaluate when the parent is assigned. The old popup's automatic
`CloseOnPressOutside` is not needed because the same condition closes it.

Decorative-only: no new Tab stops, no new accessible names (the controls keep
their `Accessible.description`; the bubble is a visual restatement).

## Validation

- `qmlformat` parses all 35 edited files (exit 0).
- **Bindings**: the 69 `parent.hovered` sites sit inside `FerrousButton` (60),
  `FerrousCombo` (7), `FerrousMenuItem` (1) and `FerrousSlider` (1) - every one
  is a Control with its own `hovered`. A temporary runtime probe (removed)
  confirmed a Popup declared inside a control gets that control as `parent`;
  the remaining tooltips bind to their hover-handler ids or
  `MouseArea.containsMouse`, exactly as before.
- Full suite on the swept tree: **656 ticks / 0 failures / 814.8 s**, 174
  assertions, composition 176/226/186/182 (`verify-tooltip.err.log`). Hover
  itself is not simulated by the harness (it injects no pointer events), so the
  gate proves load/evaluation, not the visible frame.
- Frame evidence: `ui-qt/build/verify/tooltip-frame-1440x860.png`, captured by
  forcing one tooltip's `shown` in a diagnostic build (reverted before commit),
  because this desktop refuses to give the app the foreground and hover needs
  the pointer over the focused window. The bubble is the 238 px, 8 px-radius,
  7/9-padding card with the two-line wrap; it flips below the toolbar control
  and clamps to the window edge as designed.
- Residual: the notch is at the bubble's leading edge (the mockup's own
  position), not centred on the control; Basic's own tooltip is centred on the
  control, so a very narrow control can show the notch off its edge.
