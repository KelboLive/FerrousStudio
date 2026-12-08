// Moved verbatim from settings_ui.rs (APP-SPLIT-PLAN-2, commit 2).
use super::*;

impl SettingsWindow {
    /// Video, split into the four sections its sub-nav declares. Each one is a normal field grid;
    /// moving between them never changes the label column or the control column.
    pub(in crate::settings_ui) fn video_tab(&mut self, ui: &mut egui::Ui) {
        let focus = self.pending_field_path();
        pub(in crate::settings_ui) const PRESETS: &[(u32, u32)] = &[
            (3840, 2160),
            (2560, 1440),
            (1920, 1080),
            (1600, 900),
            (1280, 720),
            (854, 480),
        ];
        match self.sub {
            1 => self.video_output(ui, focus.as_deref(), PRESETS),
            2 => self.video_compositor(ui, focus.as_deref()),
            3 => self.video_performance(ui, focus.as_deref()),
            _ => self.video_canvas(ui, focus.as_deref(), PRESETS),
        }
        // Encoders want even dimensions for 4:2:0 chroma.
        self.draft.video.output_width &= !1;
        self.draft.video.output_height &= !1;
        if self.sub == 0 {
            ui.add_space(theme::SPACE_S);
            // Is this canvas something the machine can actually keep up with? The model's own
            // sentence, beside the numbers it is about. It never blocks Apply.
            self.capability_warning(ui);
        }
        ui.add_space(theme::SPACE_S);
        self.recommended_card(ui);
    }

    pub(in crate::settings_ui) fn video_canvas(
        &mut self,
        ui: &mut egui::Ui,
        focus: Option<&str>,
        presets: &[(u32, u32)],
    ) {
        let v = &mut self.draft.video;
        egui::Grid::new("video_canvas")
            .num_columns(2)
            .spacing([theme::SPACE_L, theme::SPACE_S])
            .show(ui, |ui| {
                focus_row_label(
                    ui,
                    "video.base_width",
                    "Base (canvas) resolution",
                    focus,
                );
                res_picker(
                    ui,
                    "base",
                    "Canvas resolution",
                    &mut v.base_width,
                    &mut v.base_height,
                    presets,
                );
                ui.end_row();
                focus_row_label(ui, "video.fps", "Frame rate", focus);
                ComboBox::from_id_salt("fps")
                    .selected_text(format!("{} fps", v.fps))
                    .show_ui(ui, |ui| {
                        for f in [24, 25, 30, 48, 50, 60, 120, 144] {
                            ui.selectable_value(&mut v.fps, f, format!("{f} fps"));
                        }
                    })
                    .response
                    .accessible_name("Frame rate");
                ui.end_row();
                focus_row_label(ui, "video.vertical", "Vertical canvas", focus);
                ui.horizontal(|ui| {
                    let mut on = v.vertical.is_some();
                    if ui
                        .checkbox(&mut on, "For TikTok / Shorts / Reels")
                        .changed()
                    {
                        v.vertical = on.then_some((1080, 1920));
                    }
                    if let Some((w, h)) = &mut v.vertical {
                        ui.add(DragValue::new(w).range(240..=2160))
                            .accessible_name("Vertical canvas width");
                        ui.label("×");
                        ui.add(DragValue::new(h).range(426..=3840))
                            .accessible_name("Vertical canvas height");
                        for (pw, ph) in [(1080, 1920), (720, 1280)] {
                            if button(
                                ui,
                                &format!("{pw}×{ph}"),
                                Btn::Secondary,
                                true,
                                theme::control_height_compact(),
                                None,
                            ) {
                                *w = pw;
                                *h = ph;
                            }
                        }
                    }
                });
                ui.end_row();
                hint_row(
                    ui,
                    "The canvas everything is composed on. Sources keep their positions when it changes.",
                );
            });
    }

    pub(in crate::settings_ui) fn video_output(
        &mut self,
        ui: &mut egui::Ui,
        focus: Option<&str>,
        presets: &[(u32, u32)],
    ) {
        let v = &mut self.draft.video;
        egui::Grid::new("video_output")
            .num_columns(2)
            .spacing([theme::SPACE_L, theme::SPACE_S])
            .show(ui, |ui| {
                focus_row_label(
                    ui,
                    "video.output_width",
                    "Output (scaled) resolution",
                    focus,
                );
                res_picker(
                    ui,
                    "out",
                    "Output resolution",
                    &mut v.output_width,
                    &mut v.output_height,
                    presets,
                );
                ui.end_row();
                hint_row(
                    ui,
                    "The size encoders receive. Same as the canvas unless you scale it.",
                );
            });
        if v.base_width == v.output_width && v.base_height == v.output_height {
            ui.add_space(theme::SPACE_XS);
            ui.label(
                RichText::new("Same as canvas.")
                    .font(theme::font_ui(theme::TYPE_MICRO))
                    .color(theme::faint()),
            );
        }
    }

    pub(in crate::settings_ui) fn video_compositor(
        &mut self,
        ui: &mut egui::Ui,
        focus: Option<&str>,
    ) {
        let v = &mut self.draft.video;
        egui::Grid::new("video_compositor")
            .num_columns(2)
            .spacing([theme::SPACE_L, theme::SPACE_S])
            .show(ui, |ui| {
                focus_row_label(ui, "video.renderer", "Compositor", focus);
                ComboBox::from_id_salt("renderer")
                    .selected_text(match v.renderer {
                        RendererMode::Auto => "GPU (fall back to CPU)",
                        RendererMode::Cpu => "CPU only",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut v.renderer,
                            RendererMode::Auto,
                            "GPU (fall back to CPU)",
                        );
                        ui.selectable_value(&mut v.renderer, RendererMode::Cpu, "CPU only");
                    })
                    .response
                    .accessible_name("Compositor");
                ui.end_row();
                hint_row(
                    ui,
                    "GPU is the measured zero-copy path; CPU is the fallback for machines without a usable adapter.",
                );
            });
    }

    pub(in crate::settings_ui) fn video_performance(
        &mut self,
        ui: &mut egui::Ui,
        focus: Option<&str>,
    ) {
        let v = &mut self.draft.video;
        egui::Grid::new("video_advanced")
            .num_columns(2)
            .spacing([theme::SPACE_L, theme::SPACE_S])
            .show(ui, |ui| {
                focus_row_label(ui, "cpu_mode", "CPU placement (X3D)", focus);
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.selectable_value(
                            &mut self.draft.cpu_mode,
                            ferrous_core::cpu::CpuMode::Auto,
                            "Auto (while a game is focused)",
                        )
                        .accessible_name("CPU placement: Auto (while a game is focused)");
                        ui.selectable_value(
                            &mut self.draft.cpu_mode,
                            ferrous_core::cpu::CpuMode::Always,
                            "Always",
                        )
                        .accessible_name("CPU placement: Always");
                        ui.selectable_value(
                            &mut self.draft.cpu_mode,
                            ferrous_core::cpu::CpuMode::Off,
                            "Off",
                        )
                        .accessible_name("CPU placement: Off");
                    });
                    ui.label(
                        RichText::new(
                            "Auto keeps Ferrous's threads on the CCD without the extra 3D \
                             V-Cache while a fullscreen game is focused, leaving the cache \
                             CCD to the game. Always splits whenever the CPU has that layout; \
                             Off leaves affinity alone (normally all cores). Changes apply immediately.",
                        )
                        .font(theme::font_ui(theme::TYPE_MICRO))
                        .color(theme::muted()),
                    );
                    match ferrous_core::cpu::describe() {
                        Some(text) => {
                            ui.label(
                                RichText::new(format!("Detected: {text}"))
                                    .font(theme::font_ui(theme::TYPE_MICRO))
                                    .color(theme::faint()),
                            );
                        }
                        None => {
                            ui.label(
                                RichText::new("No dual-cache X3D CPU detected; all cores are used.")
                                    .font(theme::font_ui(theme::TYPE_MICRO))
                                    .color(theme::faint()),
                            );
                        }
                    }
                });
                ui.end_row();
                crate::widgets::row_label(ui, "GPU priority");
                let gpu_priority = ui.checkbox(&mut v.gpu_priority, "Schedule Ferrous Studio's GPU work ahead of other programs")
                    .on_hover_text(GPU_PRIORITY_TIP);
                focus_mark(ui, gpu_priority, "video.gpu_priority", focus);
                ui.end_row();
                crate::widgets::row_label(ui, "Zero-copy encoding");
                let zero_copy = ui.checkbox(&mut v.zero_copy_encoding, "Encode on the GPU without copying frames (NVIDIA)")
                    .on_hover_text("Recording, streaming and the replay buffer encode with NVENC inside Ferrous Studio, straight from the picture on the graphics card, the way OBS does; FFmpeg only writes the file or sends the stream. Much less CPU and memory traffic. Used with NVIDIA encoders on the GPU renderer; anything else, or any problem starting it, uses the FFmpeg path automatically. Turn off if a recording misbehaves. Applies to the next recording or stream.");
                focus_mark(ui, zero_copy, "video.zero_copy_encoding", focus);
                ui.end_row();
                crate::widgets::row_label(ui, "Link pictures");
                let link_frames = ui.checkbox(&mut v.gpu_link_frames, "Keep Ferrous Link pictures on the GPU (experimental)")
                    .on_hover_text(GPU_LINK_FRAMES_TIP);
                focus_mark(ui, link_frames, "video.gpu_link_frames", focus);
                ui.end_row();
                crate::widgets::row_label(ui, "GPU preview");
                let gpu_preview = ui.checkbox(&mut v.gpu_preview, "Show the preview straight from the GPU (experimental)")
                    .on_hover_text("The window and the renderer share one graphics device, so the preview is drawn where the window shows it and never copied to system memory, as in OBS. Turn off if the preview looks wrong or the window misbehaves. Takes effect on restart.");
                focus_mark(ui, gpu_preview, "video.gpu_preview", focus);
                ui.end_row();
            });
    }
}
