//! Settings UI video page: video and capture configuration.
//!
//! This file implements the video settings page: video configuration,
//! capture settings, and video quality. Agents working on video settings
//! should read this first.

use super::*;
use crate::kit;

const SIZES: &[(u32, u32)] = &[
    (3840, 2160),
    (2560, 1440),
    (1920, 1080),
    (1600, 900),
    (1280, 720),
    (854, 480),
];
const TALL_SIZES: &[(u32, u32)] = &[(1080, 1920), (720, 1280)];

/// 1080p, 1440p, … as people say them.
fn size_name(w: u32, h: u32) -> String {
    format!("{w} \u{d7} {h}")
}

impl SettingsWindow {
    pub(in crate::settings_ui) fn video_tab(&mut self, ui: &mut egui::Ui) {
        let focus = self.pending_field_path();
        let focus = focus.as_deref();
        title(ui, "Canvases");
        let v = &mut self.draft.video;
        let (cols, w) = grid(ui.available_width(), 280.0, 12.0);
        let w = w.min(460.0);
        let cards = ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(12.0, 12.0);
            let _ = cols;
            canvas_card(
                ui,
                w,
                ("Landscape", theme::accent()),
                Some((&mut v.base_width, &mut v.base_height)),
                None,
                SIZES,
            );
            let mut on = v.vertical.is_some();
            let was = on;
            let (mut tw, mut th) = v.vertical.unwrap_or((1080, 1920));
            canvas_card(
                ui,
                w,
                ("Vertical", theme::hue::pink()),
                Some((&mut tw, &mut th)),
                Some(&mut on),
                TALL_SIZES,
            );
            if on != was || on {
                v.vertical = on.then_some((tw, th));
            }
        });
        if self.draft.video.vertical.is_none() {
            // Its size row only shows once it is on; until then its card is the setting.
            focus_mark(ui, cards.response, "video.vertical", focus);
        }
        let v = &mut self.draft.video;
        ui.add_space(10.0);
        card(ui, |ui| {
            row(
                ui,
                "video.base_width",
                "Landscape size",
                "Your sources keep their places when it changes",
                focus,
                |ui| {
                    size(
                        ui,
                        "Canvas resolution",
                        &mut v.base_width,
                        &mut v.base_height,
                        (7680, 4320),
                        16,
                    );
                },
            );
            if let Some((w, h)) = &mut v.vertical {
                row(
                    ui,
                    "video.vertical",
                    "Vertical size",
                    "For TikTok, Shorts and Reels",
                    focus,
                    |ui| {
                        size(ui, "Vertical canvas", w, h, (2160, 3840), 240);
                    },
                );
            }
            row(ui, "video.fps", "Frame rate", "", focus, |ui| {
                pick(
                    ui,
                    "fps",
                    "Frame rate",
                    &format!("{} fps", v.fps),
                    130.0,
                    |ui| {
                        for f in [24, 25, 30, 48, 50, 60, 120, 144] {
                            ui.selectable_value(&mut v.fps, f, format!("{f} fps"));
                        }
                    },
                );
            });
            let same = v.output_width == v.base_width && v.output_height == v.base_height;
            let what = "The size that is streamed and recorded. Your canvas stays full size";
            row(
                ui,
                "video.output_width",
                "Shrink the video to",
                what,
                focus,
                |ui| {
                    let shown = if same {
                        "Same as canvas".into()
                    } else {
                        size_name(v.output_width, v.output_height)
                    };
                    pick(ui, "out", "Output resolution", &shown, 190.0, |ui| {
                        if ui.selectable_label(same, "Same as canvas").clicked() {
                            (v.output_width, v.output_height) = (v.base_width, v.base_height);
                        }
                        for &(w, h) in SIZES.iter().filter(|s| s.0 < v.base_width) {
                            let on = (v.output_width, v.output_height) == (w, h);
                            if ui.selectable_label(on, size_name(w, h)).clicked() {
                                (v.output_width, v.output_height) = (w, h);
                            }
                        }
                        ui.separator();
                        ui.horizontal(|ui| {
                            size(
                                ui,
                                "Output resolution",
                                &mut v.output_width,
                                &mut v.output_height,
                                (7680, 4320),
                                16,
                            );
                        });
                    });
                },
            );
        });
        // Encoders want even sizes.
        v.output_width &= !1;
        v.output_height &= !1;
        // Whether this PC can keep up with that, beside the numbers it is about.
        self.capability_warning(ui);

        title(ui, "Keep games running smoothly");
        let v = &mut self.draft.video;
        card(ui, |ui| {
            let mut gpu = v.renderer == RendererMode::Auto;
            let what = "Falls back to the processor by itself if it has to";
            if flag(
                ui,
                "video.renderer",
                "Draw with the graphics card",
                what,
                focus,
                &mut gpu,
            )
            .changed()
            {
                v.renderer = if gpu {
                    RendererMode::Auto
                } else {
                    RendererMode::Cpu
                };
            }
            let what = "The lightest way to stream and record on NVIDIA cards";
            flag(ui, "video.zero_copy_encoding", "Encode without copying frames", what, focus, &mut v.zero_copy_encoding)
                .on_hover_text("Recording, streaming and the replay buffer encode inside Ferrous Studio, straight from the picture on the graphics card, the way OBS does. Anything else, or any problem starting it, uses FFmpeg automatically. Turn it off if a recording misbehaves. Applies to the next recording or stream.");
            let what = "Only if your stream stutters while a game is maxed out";
            flag(
                ui,
                "video.gpu_priority",
                "Let Ferrous Studio go first on the graphics card",
                what,
                focus,
                &mut v.gpu_priority,
            )
            .on_hover_text(GPU_PRIORITY_TIP);
            use ferrous_core::cpu::CpuMode;
            let what = match ferrous_core::cpu::describe() {
                Some(text) => format!("Leaves the fast cache to your game. This PC: {text}"),
                None => {
                    "For X3D processors with two halves, like the 7950X3D. This PC doesn't need it"
                        .into()
                }
            };
            row(
                ui,
                "cpu_mode",
                "Keep off your gaming cores",
                &what,
                focus,
                |ui| {
                    let modes = [
                        (CpuMode::Auto, "While gaming"),
                        (CpuMode::Always, "Always"),
                        (CpuMode::Off, "Never"),
                    ];
                    let shown = modes
                        .iter()
                        .find(|m| m.0 == self.draft.cpu_mode)
                        .map_or("", |m| m.1);
                    pick(ui, "cpu_mode", "CPU placement", shown, 160.0, |ui| {
                        for (m, text) in modes {
                            ui.selectable_value(&mut self.draft.cpu_mode, m, text);
                        }
                    });
                },
            );
        });
        title(ui, "Still being tested");
        card(ui, |ui| {
            let what = "Never copied to memory, as in OBS. Turn it off if the preview looks wrong. Needs a restart";
            flag(
                ui,
                "video.gpu_preview",
                "Show the preview straight from the graphics card",
                what,
                focus,
                &mut v.gpu_preview,
            );
            let what = "Saves some memory traffic when you receive from another PC";
            flag(
                ui,
                "video.gpu_link_frames",
                "Keep Ferrous Link pictures on the graphics card",
                what,
                focus,
                &mut v.gpu_link_frames,
            )
            .on_hover_text(GPU_LINK_FRAMES_TIP);
        });
        title(ui, "Best settings for this PC");
        self.recommended_card(ui);
    }
}

/// A canvas drawn in its own shape, with its size and (for the vertical one) its switch.
fn canvas_card(
    ui: &mut egui::Ui,
    w: f32,
    (name, ink): (&str, egui::Color32),
    dims: Option<(&mut u32, &mut u32)>,
    on: Option<&mut bool>,
    sizes: &[(u32, u32)],
) {
    let Some((cw, ch)) = dims else { return };
    let (r, _) = ui.allocate_exact_size(egui::vec2(w, 112.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, theme::radius_card(), theme::card_fill());
    theme::raise(p, r, theme::radius_card());
    let off = on.as_ref().is_some_and(|on| !**on);
    let ink = if off { theme::faint() } else { ink };
    let area = egui::Rect::from_center_size(
        egui::pos2(r.left() + 62.0, r.center().y),
        egui::vec2(92.0, 84.0),
    );
    let aspect = *cw as f32 / (*ch).max(1) as f32;
    let fit = egui::vec2(
        area.width().min(area.height() * aspect),
        area.height().min(area.width() / aspect),
    );
    let shape = egui::Rect::from_center_size(area.center(), fit);
    p.rect_filled(shape, 5.0, ink.gamma_multiply(0.12));
    p.rect_stroke(
        shape,
        5.0,
        egui::Stroke::new(2.0, ink),
        egui::StrokeKind::Inside,
    );
    let x = r.left() + 126.0;
    kit::one_line(
        p,
        egui::pos2(x, r.top() + 28.0),
        name,
        theme::font_display(theme::TYPE_TITLE),
        theme::text(),
        r.right() - x - 60.0,
    );
    if let Some(on) = on {
        let at = egui::Rect::from_center_size(
            egui::pos2(r.right() - 33.0, r.top() + 28.0),
            egui::vec2(38.0, 22.0),
        );
        let mut sw = ui.new_child(egui::UiBuilder::new().max_rect(at));
        kit::toggle(&mut sw, on, &format!("{name} canvas"));
    }
    if off {
        kit::one_line(
            ui.painter(),
            egui::pos2(x, r.top() + 66.0),
            "Off",
            theme::font_ui(theme::TYPE_BODY),
            theme::muted(),
            80.0,
        );
        return;
    }
    let at = egui::Rect::from_min_max(
        egui::pos2(x, r.top() + 54.0),
        egui::pos2((x + 190.0).min(r.right() - 14.0), r.top() + 90.0),
    );
    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(at));
    pick(
        &mut inner,
        ("canvas", name),
        &format!("{name} canvas size"),
        &size_name(*cw, *ch),
        190.0,
        |ui| {
            for &(w, h) in sizes {
                if ui
                    .selectable_label((*cw, *ch) == (w, h), size_name(w, h))
                    .clicked()
                {
                    (*cw, *ch) = (w, h);
                }
            }
        },
    );
}
