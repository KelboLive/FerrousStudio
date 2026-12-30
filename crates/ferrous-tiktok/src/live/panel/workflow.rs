//! Reading anchors, local message actions, and switching the watched LIVE.

use super::*;

#[derive(Clone, Copy)]
pub(super) struct Anchor {
    pub id: u64,
    pub screen_y: f32,
}

#[derive(Default)]
pub(super) struct Workflow {
    pub anchor: Option<Anchor>,
    pub paused: bool,
    pub filter: Option<(i64, String)>,
    pub pinned: Option<(u64, String, String)>,
    pub undo: Option<(u64, bool, bool)>,
    pub switch_open: bool,
    pub switch_username: String,
}

#[derive(Clone, Copy)]
pub(super) enum MessageAction {
    Copy,
    CopyHandle,
    Reply,
    Pin,
    Filter,
    Question,
    Answer,
    Dismiss,
    Pause,
}

pub(super) fn username(input: &str) -> Option<String> {
    let name = input.trim().trim_start_matches('@');
    (!name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._".contains(&c)))
    .then(|| name.to_owned())
}

pub(super) fn spotlight_duration(seconds: u32, queued: usize) -> Duration {
    let seconds = seconds.clamp(3, 20);
    Duration::from_secs(u64::from(match queued {
        0..=2 => seconds,
        3..=5 => seconds.min(5),
        _ => seconds.min(3),
    }))
}

impl LiveChat {
    pub(super) fn resume_feed(&mut self) {
        self.follow = true;
        self.workflow.paused = false;
        self.workflow.anchor = None;
        self.unseen = 0;
        self.eased_target = self.shown_offset;
        self.velocity = 0.0;
    }

    pub(super) fn reset_feed_position(&mut self) {
        self.shown_offset = 0.0;
        self.resume_feed();
    }

    pub(super) fn clear_celebrations(&mut self) {
        while !self.big.is_empty() {
            self.next_big();
        }
        // Also recover any pending receipt whose queued gift was already evicted.
        for item in &mut self.feed {
            if item.receipt_pending {
                item.receipt_pending = false;
                item.born = Instant::now();
            }
        }
        self.big_since = None;
    }

    pub(super) fn message_action(&mut self, id: u64, action: MessageAction) {
        if matches!(action, MessageAction::Pause) {
            self.follow = false;
            self.workflow.paused = true;
            self.velocity = 0.0;
            return;
        }
        let Some(item) = self.feed.iter_mut().find(|item| item.id == id) else {
            return;
        };
        let Kind::Chat {
            viewer,
            text,
            question,
            answered,
            ..
        } = &mut item.kind
        else {
            return;
        };
        match action {
            MessageAction::Copy => self.ctx.copy_text(text.clone()),
            MessageAction::CopyHandle => self.ctx.copy_text(format!("@{}", viewer.handle)),
            MessageAction::Reply => {
                self.draft = if viewer.handle.is_empty() {
                    String::new()
                } else {
                    format!("@{} ", viewer.handle)
                };
            }
            MessageAction::Pin => {
                self.workflow.pinned = Some((id, viewer.display().to_owned(), text.clone()));
            }
            MessageAction::Filter => {
                self.workflow.filter = Some((viewer.id, viewer.display().to_owned()));
                self.settings.tab = Tab::All;
                self.reset_feed_position();
            }
            MessageAction::Question | MessageAction::Answer | MessageAction::Dismiss => {
                self.workflow.undo = Some((id, *question, *answered));
                match action {
                    MessageAction::Question => {
                        *question = true;
                        *answered = false;
                    }
                    MessageAction::Answer => *answered = true,
                    MessageAction::Dismiss => *question = false,
                    _ => unreachable!(),
                }
                self.feed_rev = self.feed_rev.wrapping_add(1);
            }
            MessageAction::Pause => {}
        }
    }

    pub(super) fn undo_question(&mut self) {
        if let Some((id, old_question, old_answered)) = self.workflow.undo.take() {
            if let Some(Item {
                kind: Kind::Chat {
                    question, answered, ..
                },
                ..
            }) = self.feed.iter_mut().find(|item| item.id == id)
            {
                *question = old_question;
                *answered = old_answered;
                self.feed_rev = self.feed_rev.wrapping_add(1);
            }
        }
    }

    pub(super) fn workflow_bar(&mut self, ui: &mut egui::Ui, rect: egui::Rect) -> f32 {
        if self.workflow.pinned.is_none()
            && self.workflow.filter.is_none()
            && self.workflow.undo.is_none()
        {
            return 0.0;
        }
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        child.set_clip_rect(rect.intersect(ui.clip_rect()));
        child.set_width(rect.width());
        if let Some((_, name, text)) = self.workflow.pinned.clone() {
            egui::Frame::new()
                .fill(Color32::from_rgb(38, 30, 47))
                .corner_radius(8)
                .inner_margin(8)
                .show(&mut child, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("Pinned · {name}"))
                                .small()
                                .color(paint::PINK),
                        );
                        if ui.small_button("Unpin").clicked() {
                            self.workflow.pinned = None;
                        }
                    });
                    ui.add(egui::Label::new(text).truncate());
                });
        }
        if let Some((_, name)) = self.workflow.filter.clone() {
            child.horizontal(|ui| {
                ui.add(egui::Label::new(format!("Messages from {name}")).truncate());
                if ui.small_button("Show everyone").clicked() {
                    self.workflow.filter = None;
                    self.reset_feed_position();
                }
            });
        }
        if let Some((id, _, _)) = self.workflow.undo {
            if self.feed.iter().any(|item| item.id == id) {
                child.horizontal(|ui| {
                    ui.label(RichText::new("Question updated").small().weak());
                    if ui.small_button("Undo").clicked() {
                        self.undo_question();
                    }
                    if ui.small_button("Dismiss notice").clicked() {
                        self.workflow.undo = None;
                    }
                });
            } else {
                self.workflow.undo = None;
            }
        }
        child.min_rect().height() + 6.0
    }

    pub(super) fn switcher(
        &mut self,
        ctx: &egui::Context,
        account: Option<&str>,
    ) -> Option<String> {
        if !self.workflow.switch_open {
            return None;
        }
        let mut open = true;
        let mut selected = None;
        egui::Window::new("Watch a LIVE").id(egui::Id::unique("tiktok-switch-live"))
            .open(&mut open).collapsible(false).resizable(false).default_width(320.0)
            .show(ctx, |ui| {
                super::menu::style(ui);
                ui.label("Enter a username. Accounts that are offline will be watched until they go LIVE.");
                let field = ui.add(egui::TextEdit::singleline(&mut self.workflow.switch_username).hint_text("@username").desired_width(f32::INFINITY));
                let user = username(&self.workflow.switch_username);
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.add_enabled(user.is_some(), egui::Button::new("Watch LIVE").min_size(egui::vec2(ui.available_width(), 34.0))).clicked() || (enter && user.is_some()) {
                    selected = user;
                }
                if !self.workflow.switch_username.trim().is_empty() && username(&self.workflow.switch_username).is_none() {
                    ui.label(RichText::new("Use a username with letters, numbers, periods or underscores.").small().color(paint::PINK));
                }
                if let Some(account) = account {
                    if ui.button(format!("My LIVE · @{account}")).clicked() { selected = Some(account.to_owned()); }
                }
                if !self.settings.recent_accounts.is_empty() {
                    ui.separator();
                    ui.label(RichText::new("RECENT ACCOUNTS").small().weak());
                    for name in &self.settings.recent_accounts {
                        if ui.selectable_label(self.watching.eq_ignore_ascii_case(name), format!("@{name}")).clicked() { selected = Some(name.clone()); }
                    }
                }
            });
        self.workflow.switch_open = open && selected.is_none();
        selected
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tokio::runtime::Runtime, LiveChat) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let chat = LiveChat::new(
            egui::Context::default(),
            rt.handle().clone(),
            ChatSettings::default(),
        );
        (rt, chat)
    }

    fn viewer(id: i64) -> Viewer {
        Viewer {
            id,
            handle: format!("viewer{id}"),
            nickname: format!("Viewer {id}"),
            ..Default::default()
        }
    }

    fn gift(chat: &mut LiveChat, group: u64) {
        chat.apply(Event::Gift {
            viewer: viewer(1),
            gift: GiftInfo {
                id: 1,
                diamonds: 1000,
                name: "Star".into(),
                ..Default::default()
            },
            count: 1,
            streak_done: true,
            group_id: group,
        });
    }

    #[test]
    fn answered_and_dismissed_questions_leave_the_cached_view_and_can_be_undone() {
        let (_rt, mut chat) = setup();
        chat.settings.tab = Tab::Questions;
        chat.apply(Event::Chat {
            viewer: viewer(1),
            text: "What game is this?".into(),
        });
        let id = chat.feed[0].id;
        chat.visible
            .refresh(&chat.feed, &chat.settings, chat.feed_rev, None);
        assert_eq!(chat.visible.indices.len(), 1);
        for action in [MessageAction::Answer, MessageAction::Dismiss] {
            chat.message_action(id, action);
            chat.visible
                .refresh(&chat.feed, &chat.settings, chat.feed_rev, None);
            assert!(chat.visible.indices.is_empty());
            assert_eq!(chat.open_questions(), 0);
            chat.undo_question();
            chat.visible
                .refresh(&chat.feed, &chat.settings, chat.feed_rev, None);
            assert_eq!(chat.visible.indices.len(), 1);
        }
        chat.apply(Event::Chat {
            viewer: viewer(2),
            text: "tell me your settings".into(),
        });
        chat.message_action(chat.feed[1].id, MessageAction::Question);
        assert_eq!(chat.open_questions(), 2);
    }

    #[test]
    fn skipping_and_clearing_gifts_releases_each_receipt_without_changing_totals() {
        let (_rt, mut chat) = setup();
        for group in 0..25 {
            gift(&mut chat, group);
        }
        assert_eq!(chat.big.len(), BIG_MAX);
        assert_eq!(
            chat.feed.iter().filter(|item| item.receipt_pending).count(),
            BIG_MAX
        );
        chat.next_big();
        assert_eq!(
            chat.feed.iter().filter(|item| item.receipt_pending).count(),
            BIG_MAX - 1
        );
        chat.clear_celebrations();
        assert!(chat.big.is_empty());
        assert!(chat.feed.iter().all(|item| !item.receipt_pending));
        assert_eq!((chat.stats.gifts, chat.stats.diamonds), (25, 25_000));
    }

    #[test]
    fn queued_gift_receipts_use_the_combo_identity() {
        let (_rt, mut chat) = setup();
        gift(&mut chat, 12);
        gift(&mut chat, 13);
        chat.next_big();
        assert!(!chat.feed[0].receipt_pending);
        assert!(chat.feed[1].receipt_pending);
        chat.next_big();
        assert!(!chat.feed[1].receipt_pending);
    }

    #[test]
    fn gifts_with_a_shared_group_id_do_not_hide_unrelated_receipts() {
        let (_rt, mut chat) = setup();
        gift(&mut chat, 0);
        chat.apply(Event::Gift {
            viewer: viewer(1),
            gift: GiftInfo {
                id: 2,
                diamonds: 1,
                name: "Rose".into(),
                ..Default::default()
            },
            count: 1,
            streak_done: true,
            group_id: 0,
        });
        assert!(chat.feed[0].receipt_pending);
        assert!(!chat.feed[1].receipt_pending);
        chat.next_big();
        assert!(chat.feed.iter().all(|item| !item.receipt_pending));
    }

    #[test]
    fn duration_is_bounded_and_speeds_up_when_busy() {
        assert_eq!(spotlight_duration(7, 1).as_secs(), 7);
        assert_eq!(spotlight_duration(7, 4).as_secs(), 5);
        assert_eq!(spotlight_duration(7, 9).as_secs(), 3);
        assert_eq!(spotlight_duration(0, 1).as_secs(), 3);
        assert_eq!(spotlight_duration(u32::MAX, 1).as_secs(), 20);
        let old: ChatSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(old.spotlight_secs, 7);
        assert!(old.recent_accounts.is_empty());
    }

    #[test]
    fn handles_validate_and_switching_resets_reading_state() {
        assert_eq!(username(" @KelboLive ").as_deref(), Some("KelboLive"));
        for invalid in ["", "@", "name with spaces", "https://tiktok.com/@name"] {
            assert!(username(invalid).is_none());
        }
        let (_rt, mut chat) = setup();
        chat.workflow.paused = true;
        chat.follow = false;
        chat.unseen = 9;
        chat.shown_offset = 600.0;
        for i in 0..12 {
            chat.connect(&format!("viewer{i}"));
        }
        chat.connect("@VIEWER11");
        assert_eq!(chat.settings.recent_accounts.len(), 8);
        assert_eq!(chat.settings.recent_accounts[0], "VIEWER11");
        assert_eq!(chat.watching, "VIEWER11");
        assert!(chat.follow && !chat.workflow.paused);
        assert_eq!((chat.shown_offset, chat.unseen), (0.0, 0));
    }

    #[test]
    fn viewer_filter_pin_and_reply_use_the_selected_message() {
        let (_rt, mut chat) = setup();
        for id in 1..=3 {
            chat.apply(Event::Chat {
                viewer: viewer(id),
                text: format!("message {id}"),
            });
        }
        let id = chat.feed[1].id;
        chat.message_action(id, MessageAction::Reply);
        assert_eq!(chat.draft, "@viewer2 ");
        chat.message_action(id, MessageAction::Pin);
        assert_eq!(chat.workflow.pinned.as_ref().unwrap().2, "message 2");
        chat.message_action(id, MessageAction::Filter);
        chat.visible.refresh(
            &chat.feed,
            &chat.settings,
            chat.feed_rev,
            chat.workflow.filter.as_ref().map(|v| v.0),
        );
        assert_eq!(chat.visible.indices, [1]);
    }

    #[test]
    fn opening_a_message_context_menu_pauses_the_feed() {
        let (_rt, mut chat) = setup();
        chat.animate = false;
        chat.apply(Event::Chat {
            viewer: viewer(1),
            text: "A readable message".into(),
        });
        let ctx = chat.ctx.clone();
        let mut fonts = egui::FontDefinitions::empty();
        fonts.font_data.insert(
            "regular".into(),
            egui::FontData::from_static(include_bytes!(
                "../../../../../app/assets/fonts/FerrousUI-Regular.ttf"
            ))
            .into(),
        );
        fonts
            .families
            .insert(egui::FontFamily::Proportional, vec!["regular".into()]);
        ctx.set_fonts(fonts);
        let pos = egui::pos2(100.0, 28.0);
        for phase in 0..4 {
            let mut events = vec![egui::Event::PointerMoved(pos)];
            if phase == 1 || phase == 2 {
                events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Secondary,
                    pressed: phase == 1,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(470.0, 500.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let mut view = View::default();
                    let mut motion = paint::Motion {
                        dt: 1.0 / 60.0,
                        animate: false,
                        moving: false,
                    };
                    chat.feed_ui(ui, ui.max_rect(), 15.0, &mut view, &mut motion);
                },
            );
            output.textures_delta.clear();
        }
        assert!(chat.workflow.paused);
        assert!(!chat.follow);
        assert_eq!(chat.workflow.anchor.unwrap().id, chat.feed[0].id);
    }

    #[test]
    fn paused_message_stays_put_when_a_receipt_appears_and_header_moves() {
        let (_rt, mut chat) = setup();
        chat.animate = false;
        gift(&mut chat, 1);
        for id in 1..=30 {
            chat.apply(Event::Chat {
                viewer: viewer(id),
                text: "A chat message".into(),
            });
        }
        chat.follow = false;
        chat.workflow.paused = true;
        chat.shown_offset = 280.0;
        let ctx = chat.ctx.clone();
        let draw = |chat: &mut LiveChat, top: f32| {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(470.0, 836.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    let mut view = View::default();
                    let mut motion = paint::Motion {
                        dt: 1.0 / 60.0,
                        animate: false,
                        moving: false,
                    };
                    chat.feed_ui(
                        ui,
                        egui::Rect::from_min_max(egui::pos2(0.0, top), egui::pos2(470.0, 780.0)),
                        15.0,
                        &mut view,
                        &mut motion,
                    );
                },
            )
        };
        for _ in 0..3 {
            let mut out = draw(&mut chat, 200.0);
            out.textures_delta.clear();
        }
        let anchor = chat.workflow.anchor.unwrap();
        chat.clear_celebrations();
        for _ in 0..3 {
            let mut out = draw(&mut chat, 120.0);
            out.textures_delta.clear();
        }
        let after = chat.workflow.anchor.unwrap();
        // The first visible row can change as more space opens above it. The original row's
        // screen coordinate, however, must remain fixed.
        let pos = chat
            .visible
            .indices
            .iter()
            .position(|&i| chat.feed[i].id == anchor.id)
            .unwrap();
        let y = 120.0 + row_top(&chat.row_heights, 0.0, pos) - chat.shown_offset;
        assert!(
            (y - anchor.screen_y).abs() < 1.0,
            "anchor moved {} pixels",
            y - anchor.screen_y
        );
        assert!(!chat.follow);
        assert!(after.screen_y <= 120.0);
        chat.resume_feed();
        assert!(chat.follow && !chat.workflow.paused && chat.workflow.anchor.is_none());
    }
}
