// Moved verbatim from app/mod.rs (APP-SPLIT-PLAN-2, commit 3).
use super::*;

/// Kind, duration and the kind's own options.
pub(super) fn transition_editor(ui: &mut egui::Ui, salt: &str, t: &mut ferrous_core::Transition) {
    egui::ComboBox::from_id_salt(salt)
        .selected_text(t.kind.label())
        .width(ui.available_width())
        .height(400.0)
        .show_ui(ui, |ui| {
            for k in TransitionKind::all() {
                let same = std::mem::discriminant(&k) == std::mem::discriminant(&t.kind);
                if ui.selectable_label(same, k.label()).clicked() && !same {
                    t.kind = k;
                }
            }
        });
    ui.add(
        egui::DragValue::new(&mut t.duration_ms)
            .range(0..=10_000)
            .speed(10)
            .suffix(" ms"),
    );
    transition_options(ui, &mut t.kind);
}

pub(super) fn transition_options(ui: &mut egui::Ui, kind: &mut TransitionKind) {
    match kind {
        TransitionKind::FadeToColor { bgra } => {
            let mut rgb = [bgra[2], bgra[1], bgra[0]];
            if ui.color_edit_button_srgb(&mut rgb).changed() {
                *bgra = [rgb[2], rgb[1], rgb[0], 255];
            }
        }
        TransitionKind::Swipe { direction } | TransitionKind::Slide { direction } => {
            egui::ComboBox::from_id_salt("tdir")
                .selected_text(format!("{direction:?}"))
                .show_ui(ui, |ui| {
                    for d in [
                        TransitionDirection::Left,
                        TransitionDirection::Right,
                        TransitionDirection::Up,
                        TransitionDirection::Down,
                    ] {
                        ui.selectable_value(direction, d, format!("{d:?}"));
                    }
                });
        }
        TransitionKind::Luma {
            wipe,
            image,
            softness,
            invert,
        } => {
            let current = image
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_else(|| wipe.clone());
            ui.horizontal(|ui| {
                ui.image(egui::load::SizedTexture::new(
                    wipe_thumb(ui.ctx(), wipe, image.as_deref()).id(),
                    Vec2::new(48.0, 27.0),
                ));
                ui.menu_button(RichText::new(current).small(), |ui| {
                    ui.set_max_width(6.0 * 70.0);
                    egui::Grid::new("wipes").spacing([6.0, 6.0]).show(ui, |ui| {
                        for (i, name) in ferrous_core::import_obs::LUMA_WIPES.iter().enumerate() {
                            let tex = wipe_thumb(ui.ctx(), name, None);
                            let selected = image.is_none() && wipe == name;
                            let b = egui::Button::image(egui::load::SizedTexture::new(
                                tex.id(),
                                Vec2::new(64.0, 36.0),
                            ))
                            .selected(selected);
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
                        if let Some(p) = rfd::FileDialog::new()
                            .add_filter("Image", &["png", "jpg", "jpeg", "bmp", "webp"])
                            .pick_file()
                        {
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
                if let Some(p) = rfd::FileDialog::new()
                    .add_filter("Video", &["webm", "mov", "mp4", "mkv"])
                    .pick_file()
                {
                    *path = p;
                }
            }
            ui.label(
                RichText::new(
                    path.file_name()
                        .map(|f| f.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                )
                .small(),
            );
            ui.add(
                egui::DragValue::new(cut_point_ms)
                    .range(0..=10_000)
                    .prefix("cut at ")
                    .suffix(" ms"),
            );
        }
        TransitionKind::Matte {
            path,
            layout,
            invert,
        } => {
            if ui.small_button("Choose matte video…").clicked() {
                if let Some(p) = rfd::FileDialog::new()
                    .add_filter("Video", &["webm", "mov", "mp4", "mkv"])
                    .pick_file()
                {
                    *path = p;
                }
            }
            ui.label(
                RichText::new(
                    path.file_name()
                        .map(|f| f.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                )
                .small(),
            );
            egui::ComboBox::from_id_salt("matte_layout")
                .selected_text(layout.label())
                .show_ui(ui, |ui| {
                    for l in ferrous_core::scene::MatteLayout::ALL {
                        ui.selectable_value(layout, l, l.label());
                    }
                });
            ui.checkbox(invert, "Invert (white = outgoing)");
            ui.label(RichText::new("White parts of the video show the new scene, black parts the old one. Set the duration to the video's length.").small().color(theme::muted()));
        }
        _ => {}
    }
}

/// A small preview of a luma wipe (cached in egui's memory).
pub(super) fn wipe_thumb(
    ctx: &egui::Context,
    wipe: &str,
    image: Option<&std::path::Path>,
) -> egui::TextureHandle {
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
            [
                (theme::accent().r() as f32 * k) as u8,
                (theme::accent().g() as f32 * k) as u8,
                (theme::accent().b() as f32 * k) as u8,
                255,
            ]
        })
        .collect();
    let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
    let tex = ctx.load_texture(format!("wipe-{wipe}"), img, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, tex.clone()));
    tex
}

pub(super) fn open_folder(path: &std::path::Path) {
    let _ = std::fs::create_dir_all(path);
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(path).spawn();
    #[cfg(not(windows))]
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
}

/// The longest everyday label in the action columns: it sets one text size for every row.
const WIDEST_ACTION: &str = "Start Virtual Camera";

/// What sits in an action row's icon gutter.
#[derive(Clone, Copy)]
pub(super) enum Lead {
    /// An icon on a tile washed in its own colour, as the Sources list has them.
    Icon(Icon, Color32),
    /// Nothing: the label still starts after the gutter, so the column holds.
    None,
}

/// The one secondary action style: surface fill and a hairline at rest, the
/// hover/pressed fills, a wash and ring of the icon's colour while it runs, the icon tile in
/// its gutter and the label 8 pt after it, disabled ink at 40 %.
pub(super) fn secondary_action(
    ui: &mut egui::Ui,
    lead: Lead,
    label: &str,
    selected: bool,
    enabled: bool,
    size: Vec2,
) -> egui::Response {
    secondary_action_with(ui, lead, label, "", selected, enabled, size)
}

/// [`secondary_action`] with a short value at its right end (a running time).
pub(super) fn secondary_action_with(
    ui: &mut egui::Ui,
    lead: Lead,
    label: &str,
    trail: &str,
    selected: bool,
    enabled: bool,
    size: Vec2,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(
        size,
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let radius = theme::radius_control();
    let hover = enabled && resp.hovered();
    let down = enabled && resp.is_pointer_button_down_on();
    let fill = if !enabled {
        theme::control_fill()
    } else if down {
        theme::pressed_fill()
    } else if hover {
        theme::hover_fill()
    } else if selected {
        match lead {
            Lead::Icon(_, hue) if !theme::high_contrast() => {
                theme::surface().lerp_to_gamma(hue, 0.13)
            }
            _ => theme::selected_fill(),
        }
    } else {
        theme::control_fill()
    };
    let ink = if enabled {
        theme::text()
    } else {
        theme::disabled(theme::text())
    };
    let p = ui.painter();
    p.rect_filled(rect, radius, fill);
    // One separator per surface: selected rows carry the rail instead of a border.
    if selected {
        theme::selection_rail(p, rect, radius, theme::accent());
    }
    theme::raise(p, rect, radius);
    if let (true, Lead::Icon(_, hue)) = (selected, lead) {
        let ring = Stroke::new(1.0, hue.gamma_multiply(0.45));
        p.rect_stroke(rect, radius, ring, StrokeKind::Inside);
    }
    if resp.has_focus() {
        p.rect_stroke(rect, radius, theme::focus_ring(), StrokeKind::Inside);
    }
    // In a narrow dock the padding gives way first, then the label shrinks a step and at last ends
    // in "…" (see `fitted_label`). It never runs past the button's edge.
    let pad = icons::lead_pad(rect.width());
    let lead_w = icons::lead_gutter(rect.width());
    let text_left = rect.left() + pad + lead_w + pad;
    let whole = rect.right() - pad - text_left;
    let mut room = whole;
    if !trail.is_empty() {
        let galley = p.layout_no_wrap(trail.to_owned(), theme::font_display(theme::TYPE_BODY), ink);
        let at = egui::pos2(
            rect.right() - pad - galley.size().x,
            rect.center().y - galley.size().y / 2.0,
        );
        room -= galley.size().x + theme::SPACE_S;
        p.galley(at, galley, ink);
    }
    let gutter = Rect::from_min_size(
        egui::pos2(rect.left() + pad, rect.top()),
        Vec2::new(lead_w, size.y),
    );
    match lead {
        Lead::Icon(icon, hue) => icons::lead_tile(p, gutter, icon, hue, enabled),
        Lead::None => {}
    }
    let galley = widgets::fitted_label_as(p, label, (WIDEST_ACTION, whole), room.max(1.0), ink);
    let cut = galley.text() != label;
    p.galley(
        egui::pos2(text_left, rect.center().y - galley.size().y / 2.0),
        galley,
        ink,
    );
    let resp = if cut { resp.on_hover_text(label) } else { resp };
    if hover {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, selected, label));
    resp
}

/// A disclosure row on the action grid: the chevron in the icon gutter, the
/// label where action labels start, hover as a fill, the focus ring. The caller
/// owns the open state (it is per-dock temp data).
pub(super) fn disclosure_row(
    ui: &mut egui::Ui,
    label: &str,
    open: bool,
    height: f32,
) -> egui::Response {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let ink = if resp.hovered() {
        theme::text()
    } else {
        theme::muted()
    };
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(rect, theme::radius_control(), theme::hover_fill());
    }
    if resp.has_focus() {
        p.rect_stroke(
            rect,
            theme::radius_control(),
            theme::focus_ring(),
            StrokeKind::Inside,
        );
    }
    // The chevron: two arms of one 4 pt step, pointing right when closed and
    // down when open.
    let lead_w = icons::lead_gutter(rect.width());
    let pad = icons::lead_pad(rect.width());
    let cx = rect.left() + pad + lead_w / 2.0;
    let cy = rect.center().y;
    let a = theme::SPACE_XS;
    let stroke = Stroke::new(1.7, ink);
    if open {
        p.line_segment(
            [
                egui::pos2(cx - a, cy - a / 2.0),
                egui::pos2(cx, cy + a / 2.0),
            ],
            stroke,
        );
        p.line_segment(
            [
                egui::pos2(cx, cy + a / 2.0),
                egui::pos2(cx + a, cy - a / 2.0),
            ],
            stroke,
        );
    } else {
        p.line_segment(
            [
                egui::pos2(cx - a / 2.0, cy - a),
                egui::pos2(cx + a / 2.0, cy),
            ],
            stroke,
        );
        p.line_segment(
            [
                egui::pos2(cx + a / 2.0, cy),
                egui::pos2(cx - a / 2.0, cy + a),
            ],
            stroke,
        );
    }
    p.text(
        egui::pos2(rect.left() + pad + lead_w + pad, cy),
        Align2::LEFT_CENTER,
        label,
        theme::font_ui(theme::TYPE_BODY),
        ink,
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, open, label));
    resp
}

/// The `Simple | Advanced` segmented control: the one `settings_ui::segmented` component, with the
/// same equal segments, selected fill + 2 pt rail, hover lift, focus ring and arrow-key handling as
/// the canvas header's mode switch. Returns the mode the user picked.
pub(super) fn mode_switch(ui: &mut egui::Ui, simple: bool) -> Option<bool> {
    let labels = ["Simple", "Advanced"];
    let tips = [
        Some("Just scenes, sources, the preview, the mixer and the big buttons."),
        Some("Every panel and menu: studio mode, transitions, filters, stats, more."),
    ];
    crate::settings_ui::segmented(
        ui,
        "title_mode",
        "Mode",
        None,
        &labels,
        usize::from(!simple),
        &[true, true],
        &tips,
        theme::font_ui(theme::TYPE_BODY),
        theme::control_height(),
    )
    .map(|index| index == 0)
}

/// "Fit to screen" that respects rotation: the rotated box's bounds are
/// scaled to fit the canvas and centred.
pub(super) fn fit_rotated(t: &Transform, src_w: u32, src_h: u32, cw: f32, ch: f32) -> Transform {
    let w = src_w.saturating_sub(t.crop[0] + t.crop[2]).max(1) as f32;
    let h = src_h.saturating_sub(t.crop[1] + t.crop[3]).max(1) as f32;
    let (c, s) = t.rotation_cs();
    let (bw, bh) = (w * c.abs() + h * s.abs(), w * s.abs() + h * c.abs());
    let k = (cw / bw).min(ch / bh);
    let (ow, oh) = (w * k, h * k);
    Transform {
        x: (cw - ow) / 2.0,
        y: (ch - oh) / 2.0,
        scale_x: k,
        scale_y: k,
        ..*t
    }
}

/// The eye's write on the canvas being edited. Vertical toggles that item's
/// [`ferrous_core::VerticalPlacement`] (created from the automatic layout on first use) and leaves
/// `SceneItem.visible` alone; landscape is the item's own visible flag and leaves the vertical
/// placement alone. Returns whether a value was toggled.
#[cfg(test)]
pub(super) fn toggle_source_visibility(
    scenes: &mut SceneCollection,
    edit_scene: usize,
    id: u64,
    editing_vertical: bool,
    vertical: Option<(u32, u32)>,
    main: (u32, u32),
) -> bool {
    if editing_vertical {
        let Some((vw, vh)) = vertical else {
            return false;
        };
        let Some(scene) = scenes.scenes.get_mut(edit_scene) else {
            return false;
        };
        if let Some(placement) = scene.vertical_placement_mut(id, (vw, vh), main) {
            placement.visible = !placement.visible;
            return true;
        }
        false
    } else if let Some(item) = scenes
        .scenes
        .iter_mut()
        .flat_map(|scene| scene.items.iter_mut())
        .find(|item| item.id == id)
    {
        item.visible = !item.visible;
        true
    } else {
        false
    }
}
