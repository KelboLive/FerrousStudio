//! Opt-in visual fixture: renders the actual egui meshes without a TikTok connection or GPU.
//! Run `cargo test -p ferrous-tiktok --features live render_dock_review -- --ignored --nocapture`.

use super::*;
use egui::{epaint::Primitive, pos2, vec2, ColorImage, Rect, TextureId};

struct Renderer {
    textures: HashMap<TextureId, ColorImage>,
}

impl Renderer {
    fn frame(&mut self, ctx: &egui::Context, mut output: egui::FullOutput, path: &std::path::Path) {
        for (id, deltas) in &output.textures_delta.set {
            for delta in deltas {
                let egui::ImageData::Color(image) = &delta.image;
                if let Some([x, y]) = delta.pos {
                    let dest = self.textures.get_mut(id).unwrap();
                    for row in 0..image.height() {
                        for col in 0..image.width() {
                            dest[(x + col, y + row)] = image[(col, row)];
                        }
                    }
                } else {
                    self.textures.insert(*id, (**image).clone());
                }
            }
        }
        let size = ctx.content_rect().size();
        let width = size.x as u32;
        let height = size.y as u32;
        let mut canvas =
            image::RgbaImage::from_pixel(width, height, image::Rgba([15, 18, 28, 255]));
        for clipped in ctx.tessellate(output.shapes, 1.0) {
            let Primitive::Mesh(mesh) = clipped.primitive else {
                continue;
            };
            let Some(texture) = self.textures.get(&mesh.texture_id) else {
                continue;
            };
            let clip = clipped
                .clip_rect
                .intersect(Rect::from_min_size(pos2(0.0, 0.0), size));
            for triangle in mesh.indices.as_chunks::<3>().0 {
                let [a, b, c] = [
                    mesh.vertices[triangle[0] as usize],
                    mesh.vertices[triangle[1] as usize],
                    mesh.vertices[triangle[2] as usize],
                ];
                let cross = |u: egui::Vec2, v: egui::Vec2| u.x * v.y - u.y * v.x;
                let area = cross(b.pos - a.pos, c.pos - a.pos);
                if area.abs() < 0.0001 {
                    continue;
                }
                let min = a.pos.min(b.pos).min(c.pos).max(clip.min);
                let max = a.pos.max(b.pos).max(c.pos).min(clip.max);
                for y in min.y.floor().max(0.0) as u32..max.y.ceil().min(height as f32) as u32 {
                    for x in min.x.floor().max(0.0) as u32..max.x.ceil().min(width as f32) as u32 {
                        let pt = pos2(x as f32 + 0.5, y as f32 + 0.5);
                        let wa = cross(b.pos - pt, c.pos - pt) / area;
                        let wb = cross(c.pos - pt, a.pos - pt) / area;
                        let wc = 1.0 - wa - wb;
                        if wa < 0.0 || wb < 0.0 || wc < 0.0 {
                            continue;
                        }
                        let uv = a.uv.to_vec2() * wa + b.uv.to_vec2() * wb + c.uv.to_vec2() * wc;
                        let tx = (uv.x * texture.width() as f32)
                            .floor()
                            .clamp(0.0, (texture.width() - 1) as f32)
                            as usize;
                        let ty = (uv.y * texture.height() as f32)
                            .floor()
                            .clamp(0.0, (texture.height() - 1) as f32)
                            as usize;
                        let tex = texture[(tx, ty)].to_array();
                        let colors = [a.color.to_array(), b.color.to_array(), c.color.to_array()];
                        let mut source = [0.0; 4];
                        for i in 0..4 {
                            source[i] = (f32::from(colors[0][i]) * wa
                                + f32::from(colors[1][i]) * wb
                                + f32::from(colors[2][i]) * wc)
                                * f32::from(tex[i])
                                / 255.0;
                        }
                        let dest = canvas.get_pixel_mut(x, y);
                        for i in 0..3 {
                            dest[i] = (source[i] + f32::from(dest[i]) * (1.0 - source[3] / 255.0))
                                .clamp(0.0, 255.0) as u8;
                        }
                    }
                }
            }
        }
        output.textures_delta.clear();
        canvas.save(path).unwrap();
    }
}

#[test]
#[ignore = "writes opt-in visual review images under docs/wip"]
fn render_dock_review() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = root.join("docs/wip/tiktok-dock-review");
    std::fs::create_dir_all(&output).unwrap();
    let ctx = egui::Context::default();
    let mut fonts = egui::FontDefinitions::empty();
    for (name, file) in [
        ("regular", "FerrousUI-Regular.ttf"),
        ("bold", "FerrousUI-Bold.ttf"),
        ("semibold", "FerrousUI-SemiBold.ttf"),
    ] {
        fonts.font_data.insert(
            name.into(),
            egui::FontData::from_owned(
                std::fs::read(root.join("app/assets/fonts").join(file)).unwrap(),
            )
            .into(),
        );
    }
    fonts
        .families
        .insert(egui::FontFamily::Proportional, vec!["regular".into()]);
    fonts
        .families
        .insert(egui::FontFamily::Monospace, vec!["regular".into()]);
    fonts.families.insert(
        egui::FontFamily::Name("bold".into()),
        vec!["bold".into(), "semibold".into()],
    );
    fonts.families.insert(
        egui::FontFamily::Name("semibold".into()),
        vec!["semibold".into()],
    );
    ctx.set_fonts(fonts);
    ctx.set_visuals(egui::Visuals::dark());
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let mut chat = LiveChat::new(ctx.clone(), rt.handle().clone(), ChatSettings::default());
    chat.look.strong = egui::FontFamily::Name("semibold".into());
    chat.look.numbers = egui::FontFamily::Name("bold".into());
    chat.animate = false;
    chat.state = State::Live;
    chat.watching = "KelboLive".into();
    chat.live_since = Some(Instant::now() - Duration::from_secs(517));
    chat.stats.viewers = 966;
    chat.stats.diamonds = 1211;
    for (id, name, text) in [
        (1, "PixelMaya", "This build is so clean"),
        (2, "RenderNick", "Are you dropping the update today?"),
        (3, "CoderFerret", "That animation is smooth!"),
        (4, "NoraDev", "Can we get a quick demo?"),
        (5, "StreamBuilds", "Loving the new UI"),
    ] {
        chat.apply(Event::Chat {
            viewer: Viewer {
                id,
                nickname: name.into(),
                handle: name.to_lowercase(),
                ..Default::default()
            },
            text: text.into(),
        });
    }
    let gift = Event::Gift {
        viewer: Viewer {
            id: 6,
            nickname: "Liv2bgr8".into(),
            handle: "liv2bgr8".into(),
            ..Default::default()
        },
        gift: GiftInfo {
            id: 1,
            name: "Star Fall".into(),
            diamonds: 1000,
            ..Default::default()
        },
        count: 1,
        streak_done: true,
        group_id: 1,
    };
    let mut renderer = Renderer {
        textures: HashMap::new(),
    };
    if std::env::var_os("FERROUS_REVIEW_MOTION").is_some() {
        chat.animate = true;
        chat.settings.spotlight_secs = 6;
        let mut gift = Some(gift);
        let dir = output.join("frames");
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..540u32 {
            let now = Instant::now();
            let secs = i as f32 / 60.;
            chat.last_frame = now - Duration::from_secs_f32(1. / 60.);
            chat.live_since = Some(now - Duration::from_secs_f32(517. + secs));
            if i == 60 {
                chat.apply(gift.take().unwrap());
            }
            if i >= 60 && !chat.big.is_empty() {
                chat.big_since = Some(now - Duration::from_secs_f32(secs - 1.));
            }
            if i % 48 == 0 {
                chat.stats.viewers += 3;
                chat.apply(Event::Join {
                    viewer: Viewer {
                        id: 100 + i64::from(i),
                        nickname: "Sky".into(),
                        ..Default::default()
                    },
                });
            }
            if let Some((id, nick, msg)) = match i {
                30 => Some((7, "Alex", "Hey Kelbo!")),
                132 => Some((2, "RenderNick", "Look at those wings!")),
                234 => Some((8, "Luna", "How many diamonds was that?")),
                321 => Some((6, "Liv2bgr8", "Much love from Florida!")),
                455 => Some((9, "Ember", "That was beautiful.")),
                _ => None,
            } {
                chat.apply(Event::Chat {
                    viewer: Viewer {
                        id,
                        nickname: nick.into(),
                        handle: nick.to_lowercase(),
                        ..Default::default()
                    },
                    text: msg.into(),
                });
            }
            let result = ctx.run_ui(
                egui::RawInput {
                    time: Some(f64::from(secs)),
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(470., 900.))),
                    ..Default::default()
                },
                |ui| chat.ui(ui, Some("KelboLive")),
            );
            renderer.frame(&ctx, result, &dir.join(format!("{i:04}.png")));
        }
        return;
    }
    chat.apply(gift);
    for (mode_index, mode) in ["dock", "menu", "message-menu", "message-menu-short"]
        .into_iter()
        .enumerate()
    {
        let size = if mode == "message-menu-short" {
            vec2(320.0, 360.0)
        } else {
            vec2(470.0, 836.0)
        };
        for frame in 0..3 {
            let result = ctx.run_ui(
                egui::RawInput {
                    time: Some((mode_index * 3 + frame) as f64),
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), size)),
                    ..Default::default()
                },
                |ui| {
                    chat.ui(ui, Some("KelboLive"));
                    if mode != "dock" {
                        egui::Area::new(egui::Id::unique("review-menu"))
                            .order(egui::Order::Foreground)
                            .fixed_pos(if mode == "message-menu-short" {
                                pos2(4.0, 4.0)
                            } else {
                                pos2(160.0, 205.0)
                            })
                            .show(ui.ctx(), |ui| {
                                super::menu::frame().show(ui, |ui| {
                                    if mode == "menu" {
                                        chat.menu_ui(ui, &mut None);
                                    } else {
                                        super::menu::message_menu(
                                            ui,
                                            "RenderNick",
                                            true,
                                            true,
                                            false,
                                        );
                                    }
                                });
                            });
                    }
                },
            );
            renderer.frame(&ctx, result, &output.join(format!("{mode}.png")));
            if frame == 2 {
                println!("{}", output.join(format!("{mode}.png")).display());
            }
        }
    }
}
