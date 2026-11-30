//! Transition kind editor and luma-wipe thumbnails.

use eframe::egui::{self, RichText, Vec2};
use ferrous_core::{Transition, TransitionDirection, TransitionKind};

use crate::theme;

/// Kind, duration and the kind's own options.
pub(crate) fn transition_editor(ui: &mut egui::Ui, salt: &str, t: &mut Transition) {
    egui::ComboBox::from_id_salt(salt).selected_text(t.kind.label()).width(ui.available_width()).height(400.0).show_ui(ui, |ui| {
        for k in TransitionKind::all() {
            let same = std::mem::discriminant(&k) == std::mem::discriminant(&t.kind);
            if ui.selectable_label(same, k.label()).clicked() && !same {
                t.kind = k;
            }
        }
    });
    ui.add(egui::DragValue::new(&mut t.duration_ms).range(0..=10_000).speed(10).suffix(" ms"));
    transition_options(ui, &mut t.kind);
}

fn transition_options(ui: &mut egui::Ui, kind: &mut TransitionKind) {
    match kind {
        TransitionKind::FadeToColor { bgra } => {
            let mut rgb = [bgra[2], bgra[1], bgra[0]];
            if ui.color_edit_button_srgb(&mut rgb).changed() {
                *bgra = [rgb[2], rgb[1], rgb[0], 255];
            }
        }
        TransitionKind::Swipe { direction } | TransitionKind::Slide { direction } => {
            egui::ComboBox::from_id_salt("tdir").selected_text(format!("{direction:?}")).show_ui(ui, |ui| {
                for d in [TransitionDirection::Left, TransitionDirection::Right, TransitionDirection::Up, TransitionDirection::Down] {
                    ui.selectable_value(direction, d, format!("{d:?}"));
                }
            });
        }
        TransitionKind::Luma { wipe, image, softness, invert } => {
            let current = image.as_ref().and_then(|p| p.file_name()).map(|f| f.to_string_lossy().into_owned()).unwrap_or_else(|| wipe.clone());
            ui.horizontal(|ui| {
                ui.image(egui::load::SizedTexture::new(wipe_thumb(ui.ctx(), wipe, image.as_deref()).id(), Vec2::new(48.0, 27.0)));
                ui.menu_button(RichText::new(current).small(), |ui| {
                    ui.set_max_width(6.0 * 70.0);
                    egui::Grid::new("wipes").spacing([6.0, 6.0]).show(ui, |ui| {
                        for (i, name) in ferrous_core::import_obs::LUMA_WIPES.iter().enumerate() {
                            let tex = wipe_thumb(ui.ctx(), name, None);
                            let selected = image.is_none() && wipe == name;
                            let b = egui::Button::image(egui::load::SizedTexture::new(tex.id(), Vec2::new(64.0, 36.0))).selected(selected);
                            if ui.add(b).on_hover_text(*name).clicked() {
                                *wipe = name.to_string();
                                *image = None;
                                ui.close();
                            }
                            if i % 6 == 5 {
                                ui.end_row();
                            }
                        }
                    });
                    ui.separator();
                    if ui.button("Custom image…").clicked() {
                        if let Some(p) = rfd::FileDialog::new().add_filter("Image", &["png", "jpg", "jpeg", "bmp", "webp"]).pick_file() {
                            *image = Some(p);
                        }
                        ui.close();
                    }
                });
            });
            ui.label(RichText::new("Softness").small().color(theme::muted()));
            ui.spacing_mut().slider_width = (ui.available_width() - 50.0).max(40.0);
            ui.add(egui::Slider::new(softness, 0.0..=1.0).max_decimals(2));
            ui.checkbox(invert, "Invert");
        }
        TransitionKind::Stinger { path, cut_point_ms } => {
            if ui.small_button("Choose video…").clicked() {
                if let Some(p) = rfd::FileDialog::new().add_filter("Video", &["webm", "mov", "mp4", "mkv"]).pick_file() {
                    *path = p;
                }
            }
            ui.label(RichText::new(path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()).small());
            ui.add(egui::DragValue::new(cut_point_ms).range(0..=10_000).prefix("cut at ").suffix(" ms"));
        }
        TransitionKind::Matte { path, layout, invert } => {
            if ui.small_button("Choose matte video…").clicked() {
                if let Some(p) = rfd::FileDialog::new().add_filter("Video", &["webm", "mov", "mp4", "mkv"]).pick_file() {
                    *path = p;
                }
            }
            ui.label(RichText::new(path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()).small());
            egui::ComboBox::from_id_salt("matte_layout").selected_text(layout.label()).show_ui(ui, |ui| {
                for l in ferrous_core::scene::MatteLayout::ALL {
                    ui.selectable_value(layout, l, l.label());
                }
            });
            ui.checkbox(invert, "Invert (white = outgoing)");
            ui.label(
                RichText::new("White parts of the video show the new scene, black parts the old one. Set the duration to the video's length.")
                    .small()
                    .color(theme::muted()),
            );
        }
        _ => {}
    }
}

/// A small preview of a luma wipe (cached in egui's memory).
fn wipe_thumb(ctx: &egui::Context, wipe: &str, image: Option<&std::path::Path>) -> egui::TextureHandle {
    let id = egui::Id::new(("wipe_thumb", wipe, image));
    if let Some(t) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return t;
    }
    let (w, h) = (96u32, 54u32);
    let map = ferrous_render::transitions::luma_map(wipe, image, w, h);
    // Show it as the wipe looks a third of the way in: switched area in the accent colour.
    let rgba: Vec<u8> = map
        .iter()
        .flat_map(|l| {
            let v = *l as f32 / 255.0;
            let k = 0.12 + 0.88 * (1.0 - v);
            [(theme::accent().r() as f32 * k) as u8, (theme::accent().g() as f32 * k) as u8, (theme::accent().b() as f32 * k) as u8, 255]
        })
        .collect();
    let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
    let tex = ctx.load_texture(format!("wipe-{wipe}"), img, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, tex.clone()));
    tex
}
