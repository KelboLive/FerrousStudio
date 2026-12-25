//! Ferrous patch: repaints for a picture that changed on its own.
//!
//! A live preview is a texture the application redraws many times a second. The window has to be
//! painted again to show it, but the ui around it is the same, and running and tessellating all of
//! it for every video frame is most of what an open preview costs the CPU. A pass that was asked for
//! only by [`Context::request_picture_repaint`] hands the integration what the last real pass
//! painted: same shapes, same texture ids, new contents.
//!
//! Anything else (input, a widget's or an animation's repaint, a resize, a second window) runs the
//! ui as always.
use crate::{ClippedPrimitive, FullOutput, OutputCommand, RawInput, TexturesDelta, ViewportId};
use core::time::Duration;
use std::time::Instant;

/// The ui is run now, not again a moment later, when it was due this soon anyway.
const SOON: Duration = Duration::from_millis(12);

#[derive(Default)]
pub(crate) struct PictureRepaint {
    /// The feature is in use: worth keeping the last pass.
    used: bool,
    /// A picture repaint was asked for since the last pass of either kind.
    wanted: bool,
    /// When the ui itself next wants to run.
    ui_due: Option<Instant>,
    input: Option<RawInput>,
    output: Option<FullOutput>,
    painted: Option<Vec<ClippedPrimitive>>,
    /// What the next tessellation of the root viewport is for.
    next: Next,
}

#[derive(Default, PartialEq, Eq)]
enum Next {
    #[default]
    Other,
    Keep,
    Repeat,
}

impl PictureRepaint {
    pub(crate) fn want(&mut self) {
        self.used = true;
        self.wanted = true;
    }

    /// The ui asked to run after `delay`.
    pub(crate) fn ui_wants(&mut self, delay: Duration) {
        if let Some(at) = Instant::now().checked_add(delay) {
            self.ui_due = Some(self.ui_due.map_or(at, |due| due.min(at)));
        }
    }

    /// The output that repeats the last pass, if nothing but the picture can have changed, and how
    /// long until the ui wants to run.
    pub(crate) fn repeat(&mut self, input: &RawInput) -> Option<(FullOutput, Option<Duration>)> {
        let now = Instant::now();
        let wanted = core::mem::take(&mut self.wanted);
        if !wanted
            || input.viewport_id != ViewportId::ROOT
            || self.painted.is_none()
            || self.ui_due.is_some_and(|due| due <= now + SOON)
            || !self.input.as_ref().is_some_and(|last| same(last, input))
        {
            return None;
        }
        let output = self.output.as_ref()?;
        self.next = Next::Repeat;
        Some((
            copy_of(output),
            self.ui_due.map(|due| due.saturating_duration_since(now)),
        ))
    }

    /// A real pass of the root viewport starts.
    pub(crate) fn begin(&mut self, input: &RawInput) {
        self.wanted = false;
        self.ui_due = None;
        self.next = Next::Other;
        self.painted = None;
        self.output = None;
        self.input = self.used.then(|| RawInput {
            events: Vec::new(),
            ..input.clone()
        });
    }

    /// It ended.
    pub(crate) fn end(&mut self, output: &FullOutput) {
        // A second window is painted from within the ui code.
        if self.used && output.viewport_output.len() == 1 {
            self.output = Some(copy_of(output));
            self.next = Next::Keep;
        }
    }

    /// The root viewport's shapes are about to be tessellated: the last result, if this repeats it.
    pub(crate) fn painted(&mut self) -> Option<Vec<ClippedPrimitive>> {
        if self.next != Next::Repeat {
            return None;
        }
        self.next = Next::Other;
        self.painted.clone()
    }

    pub(crate) fn keep(&mut self, primitives: &[ClippedPrimitive]) {
        if self.next == Next::Keep {
            self.next = Next::Other;
            self.painted = Some(primitives.to_vec());
        }
    }
}

/// `output` without what must happen once: commands, events, uploads, the shapes themselves.
fn copy_of(output: &FullOutput) -> FullOutput {
    let mut platform_output = output.platform_output.clone();
    platform_output.commands = Vec::<OutputCommand>::new();
    platform_output.events = Vec::new();
    platform_output.accesskit_update = None;
    platform_output.request_discard_reasons = Vec::new();
    platform_output.num_completed_passes = 1;
    let mut viewport_output = output.viewport_output.clone();
    for v in viewport_output.values_mut() {
        v.commands = Vec::new();
    }
    FullOutput {
        platform_output,
        textures_delta: TexturesDelta::default(),
        shapes: Vec::new(),
        pixels_per_point: output.pixels_per_point,
        viewport_output,
    }
}

/// Whether the ui would see the same world as last time, apart from the clock.
fn same(last: &RawInput, now: &RawInput) -> bool {
    now.events.is_empty()
        && now.hovered_files.is_empty()
        && now.dropped_files.is_empty()
        && now.viewports.values().all(|v| v.events.is_empty())
        && last.screen_rect == now.screen_rect
        && last.safe_area_insets == now.safe_area_insets
        && last.max_texture_side == now.max_texture_side
        && last.focused == now.focused
        && last.system_theme == now.system_theme
        && last.viewports.len() == now.viewports.len()
        && now.viewports.iter().all(|(id, v)| {
            last.viewports.get(id).is_some_and(|l| {
                let mut l = l.clone();
                l.events.clear();
                l == *v
            })
        })
}

#[cfg(test)]
mod tests {
    use crate::{Context, Event, FullOutput, Pos2, RawInput, Rect, ViewportId, ViewportInfo};
    use core::time::Duration;

    struct Window {
        ctx: Context,
        runs: u32,
    }

    impl Window {
        fn frame(&mut self, events: Vec<Event>, animate: bool) -> (FullOutput, usize) {
            let mut input = RawInput {
                events,
                screen_rect: Some(Rect::from_min_max(Pos2::ZERO, Pos2::new(300.0, 200.0))),
                ..Default::default()
            };
            input
                .viewports
                .insert(ViewportId::ROOT, ViewportInfo::default());
            let runs = &mut self.runs;
            let mut out = self.ctx.run_ui(input, |ui| {
                *runs += 1;
                ui.label("hello");
                if animate {
                    ui.ctx().request_repaint();
                }
            });
            let shapes = core::mem::take(&mut out.shapes);
            let painted = self.ctx.tessellate(shapes, 1.0).len();
            out.textures_delta.clear();
            (out, painted)
        }
    }

    #[test]
    fn a_new_picture_repaints_without_running_the_ui() {
        let mut w = Window {
            ctx: Context::default(),
            runs: 0,
        };
        w.ctx.request_picture_repaint(Duration::ZERO);
        // The first frames settle (fonts, sizes).
        for _ in 0..3 {
            let _ = w.frame(Vec::new(), false);
        }
        let (_, painted) = w.frame(Vec::new(), false);
        assert!(painted > 0);
        let runs = w.runs;

        w.ctx.request_picture_repaint(Duration::ZERO);
        let (_, again) = w.frame(Vec::new(), false);
        assert_eq!((w.runs, again), (runs, painted), "the same paint, no ui");

        // Without a picture it is an ordinary frame.
        let _ = w.frame(Vec::new(), false);
        assert_eq!(w.runs, runs + 1);

        // Input runs the ui.
        w.ctx.request_picture_repaint(Duration::ZERO);
        let _ = w.frame(vec![Event::PointerMoved(Pos2::new(5.0, 5.0))], false);
        assert_eq!(w.runs, runs + 2);

        // So does an animation, for as long as it asks.
        let _ = w.frame(Vec::new(), true);
        w.ctx.request_picture_repaint(Duration::ZERO);
        let _ = w.frame(Vec::new(), false);
        assert_eq!(w.runs, runs + 4);
    }

    #[test]
    fn the_ui_still_runs_when_it_asked_to() {
        let mut w = Window {
            ctx: Context::default(),
            runs: 0,
        };
        for _ in 0..4 {
            w.ctx.request_picture_repaint(Duration::ZERO);
            let _ = w.frame(vec![Event::PointerGone], false);
        }
        for _ in 0..3 {
            let _ = w.frame(Vec::new(), false);
        }
        let runs = w.runs;
        let asked = std::sync::Arc::new(crate::mutex::Mutex::new(Vec::new()));
        let log = asked.clone();
        w.ctx
            .set_request_repaint_callback(move |info| log.lock().push(info.delay));
        w.ctx.request_repaint_after(Duration::from_millis(60));
        w.ctx.request_picture_repaint(Duration::ZERO);
        let _ = w.frame(Vec::new(), false);
        assert_eq!(w.runs, runs, "not due yet");
        let last = *asked.lock().last().unwrap();
        assert!(
            last > Duration::ZERO && last <= Duration::from_millis(60),
            "the ui's own wake is asked for again: {last:?}"
        );
        std::thread::sleep(Duration::from_millis(55));
        w.ctx.request_picture_repaint(Duration::ZERO);
        let _ = w.frame(Vec::new(), false);
        assert_eq!(w.runs, runs + 1, "due now");
    }
}
