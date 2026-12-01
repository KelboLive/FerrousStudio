//! Custom browser docks: each one is a WebView2 child window laid exactly
//! over its dock's rectangle (Windows only).
//!
//! A native child window always draws above egui, so the page is hidden
//! whenever something egui draws should be on top of it: a menu, combo box,
//! dialog, floating dock window, or the drop guides while a dock is dragged.
//! The dock underneath shows a placeholder at those moments.

use eframe::egui;

/// Where a custom dock was drawn this frame.
#[cfg_attr(not(windows), allow(dead_code))]
pub struct WebFrame {
    pub id: u32,
    pub url: String,
    pub rect: egui::Rect,
    pub layer: egui::LayerId,
}

/// True when another egui layer is drawn on top of part of this dock.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn covered(ctx: &egui::Context, f: &WebFrame) -> bool {
    ctx.memory(|m| {
        m.areas().visible_layer_ids().into_iter().any(|l| {
            if l == f.layer || l.order == egui::Order::Background {
                return false;
            }
            let Some(r) = m.area_rect(l.id) else {
                return false;
            };
            let overlap = r.intersect(f.rect);
            if !overlap.is_positive() {
                return false;
            }
            match l.order.cmp(&f.layer.order) {
                std::cmp::Ordering::Greater => true,
                std::cmp::Ordering::Less => false,
                // Two windows: whichever is topmost where they overlap.
                std::cmp::Ordering::Equal => m.layer_id_at(overlap.center()) == Some(l),
            }
        })
    })
}

/// Opens a URL in the user's default browser.
/// Whether a page's pop-up is a sign-in window that must share the dock's profile (and its opener):
/// a blank pop-up the page fills in itself, or an account provider's sign-in page.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn is_sign_in_popup(url: &str) -> bool {
    let u = url.trim().to_ascii_lowercase();
    if u.is_empty() || u.starts_with("about:") {
        return true;
    }
    let host = u
        .split("://")
        .nth(1)
        .unwrap_or("")
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("");
    const PROVIDERS: [&str; 14] = [
        "accounts.google.com",
        "appleid.apple.com",
        "facebook.com",
        "twitter.com",
        "x.com",
        "tiktok.com",
        "tiktokv.com",
        "line.me",
        "kakao.com",
        "login.live.com",
        "login.microsoftonline.com",
        "discord.com",
        "twitch.tv",
        "streamlabs.com",
    ];
    PROVIDERS
        .iter()
        .any(|p| host == *p || host.ends_with(&format!(".{p}")))
}

pub fn open_external(url: &str) {
    #[cfg(windows)]
    {
        // The URL handler (not Explorer, which mangles some long addresses).
        let _ = std::process::Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", url])
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

/// Makes a typed address loadable: "twitch.tv/x" becomes "<https://twitch.tv/x>".
pub fn normalize_url(url: &str) -> String {
    let u = url.trim();
    if u.is_empty() || u.contains("://") || u.starts_with("about:") || u.starts_with("data:") {
        u.to_string()
    } else {
        format!("https://{u}")
    }
}

#[cfg(windows)]
pub use imp::WebDocks;

#[cfg(windows)]
mod imp {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use eframe::egui;
    use wry::dpi::{PhysicalPosition, PhysicalSize};
    use wry::{NewWindowResponse, Rect, WebContext, WebView, WebViewBuilder};

    use super::{covered, is_sign_in_popup, open_external, WebFrame};

    /// A dock's page hidden for this long is dropped. Its profile (and so its
    /// sign-in) is kept, and the page is rebuilt when the dock is shown again.
    const HIDDEN_TIMEOUT: Duration = Duration::from_secs(45);
    /// Don't drop a page for a while after it opened a sign-in pop-up: the
    /// pop-up is a separate Chromium window opened by this page, so dropping
    /// the page could close it mid sign-in.
    const SIGN_IN_GRACE: Duration = Duration::from_secs(15 * 60);

    struct View {
        /// `None` after a hidden page was dropped; rebuilt when shown again.
        webview: Option<WebView>,
        url: String,
        visible: bool,
        bounds: [i32; 4],
        /// When the page was last hidden, for [`HIDDEN_TIMEOUT`].
        hidden_since: Option<Instant>,
        /// When a sign-in pop-up was last opened by this page.
        sign_in_at: Arc<Mutex<Option<Instant>>>,
    }

    /// Builds one dock's page as a child of the main window at `rect`.
    fn build_view(
        context: &mut WebContext,
        window: &eframe::Frame,
        url: &str,
        rect: Rect,
        show: bool,
        sign_in_at: Arc<Mutex<Option<Instant>>>,
    ) -> wry::Result<WebView> {
        WebViewBuilder::new_with_web_context(context)
            .with_url(url)
            .with_bounds(rect)
            .with_visible(show)
            .with_background_color((0x14, 0x15, 0x1a, 255))
            // Sign-in pop-ups (Google, Apple, …) open as their own window sharing the
            // docks' profile, so the dock is signed in afterwards; other links go to
            // the real browser.
            .with_new_window_req_handler(move |url, _| {
                if is_sign_in_popup(&url) {
                    if let Ok(mut at) = sign_in_at.lock() {
                        *at = Some(Instant::now());
                    }
                    NewWindowResponse::Allow
                } else {
                    open_external(&url);
                    NewWindowResponse::Deny
                }
            })
            .build_as_child(window)
    }

    /// The live web views, by custom dock id.
    #[derive(Default)]
    pub struct WebDocks {
        views: HashMap<u32, View>,
        errors: HashMap<u32, String>,
        context: Option<WebContext>,
    }

    impl WebDocks {
        /// Why a dock's page couldn't be created, if it couldn't.
        pub fn error(&self, id: u32) -> Option<&str> {
            self.errors.get(&id).map(String::as_str)
        }

        /// Places, shows or hides every dock's page to match this frame.
        /// `configured` are the ids that still exist; others are destroyed.
        pub fn sync(
            &mut self,
            ctx: &egui::Context,
            window: &eframe::Frame,
            frames: Vec<WebFrame>,
            configured: &[u32],
        ) {
            self.views.retain(|id, _| configured.contains(id));
            self.errors.retain(|id, _| configured.contains(id));
            let ppp = ctx.pixels_per_point();
            let now = Instant::now();
            let mut drawn = Vec::new();
            // Pages to build or drop after placing the rest: a map entry is
            // borrowed while its page is used.
            let mut rebuild = Vec::new();
            let mut drop_pages = Vec::new();
            for f in frames {
                drawn.push(f.id);
                let r = f.rect;
                let bounds = [
                    (r.min.x * ppp).round() as i32,
                    (r.min.y * ppp).round() as i32,
                    (r.width() * ppp).round().max(1.0) as i32,
                    (r.height() * ppp).round().max(1.0) as i32,
                ];
                let rect = Rect {
                    position: PhysicalPosition::new(bounds[0], bounds[1]).into(),
                    size: PhysicalSize::new(bounds[2] as u32, bounds[3] as u32).into(),
                };
                let show = r.width() > 8.0 && r.height() > 8.0 && !covered(ctx, &f);
                if !self.views.contains_key(&f.id) {
                    if self.errors.contains_key(&f.id) || f.url.is_empty() {
                        continue;
                    }
                    // One profile folder for all docks, beside the settings, so
                    // sign-ins (e.g. to chat) persist and nothing is written
                    // next to the exe (which may be read-only).
                    let sign_in_at = Arc::new(Mutex::new(None));
                    let built = {
                        let context = self.context.get_or_insert_with(|| {
                            WebContext::new(Some(ferrous_core::paths::config_dir().join("webview")))
                        });
                        build_view(context, window, &f.url, rect, show, Arc::clone(&sign_in_at))
                    };
                    match built {
                        Ok(webview) => {
                            self.views.insert(
                                f.id,
                                View {
                                    webview: Some(webview),
                                    url: f.url.clone(),
                                    visible: show,
                                    bounds,
                                    hidden_since: None,
                                    sign_in_at,
                                },
                            );
                        }
                        Err(e) => {
                            log::warn!("custom dock {}: {e}", f.id);
                            self.errors.insert(
                                f.id,
                                format!("Couldn't create the page: {e}. Custom docks need the Microsoft Edge WebView2 Runtime."),
                            );
                        }
                    }
                    continue;
                }
                let v = self.views.get_mut(&f.id).unwrap();
                if v.url != f.url {
                    v.url = f.url.clone();
                    if let Some(w) = &v.webview {
                        let _ = w.load_url(&f.url);
                    }
                }
                if v.bounds != bounds {
                    v.bounds = bounds;
                    if let Some(w) = &v.webview {
                        let _ = w.set_bounds(rect);
                    }
                }
                if v.visible != show {
                    v.visible = show;
                    if let Some(w) = &v.webview {
                        let _ = w.set_visible(show);
                    }
                }
                // It is drawn this frame (maybe under a menu or dialog), so it is
                // still in use: only another tab being in front counts as hidden.
                v.hidden_since = None;
                if show && v.webview.is_none() {
                    // Dropped while hidden: rebuild on the first frame it is shown.
                    rebuild.push((f.id, f.url.clone(), rect));
                }
            }
            // Docks not drawn this frame (another tab is in front, or closed)
            // keep their page, hidden, so chat history and sign-ins survive. After
            // the timeout the page (its renderer and GPU memory) is dropped and
            // rebuilt when shown; the profile, so the sign-in, stays on disk.
            for (id, v) in self.views.iter_mut() {
                if !drawn.contains(id) {
                    if v.visible {
                        v.visible = false;
                        if let Some(w) = &v.webview {
                            let _ = w.set_visible(false);
                        }
                    }
                    v.hidden_since.get_or_insert(now);
                }
                let sign_in = v.sign_in_at.lock().ok().and_then(|t| *t);
                let sign_in_recent = sign_in.is_some_and(|t| t.elapsed() < SIGN_IN_GRACE);
                if v.webview.is_some()
                    && !v.visible
                    && !sign_in_recent
                    && v.hidden_since
                        .is_some_and(|t| t.elapsed() >= HIDDEN_TIMEOUT)
                {
                    drop_pages.push(*id);
                }
            }
            for id in drop_pages {
                if let Some(v) = self.views.get_mut(&id) {
                    v.webview = None;
                    log::info!(
                        "custom dock {id}: page dropped after being hidden; it will be rebuilt when shown"
                    );
                }
            }
            for (id, url, rect) in rebuild {
                if self.errors.contains_key(&id) || url.is_empty() {
                    continue;
                }
                if self.views.get(&id).is_none_or(|v| v.webview.is_some()) {
                    continue;
                }
                let Some(sign_in_at) = self.views.get(&id).map(|v| Arc::clone(&v.sign_in_at))
                else {
                    continue;
                };
                let built = {
                    let context = self.context.get_or_insert_with(|| {
                        WebContext::new(Some(ferrous_core::paths::config_dir().join("webview")))
                    });
                    build_view(context, window, &url, rect, true, sign_in_at)
                };
                match built {
                    Ok(webview) => {
                        if let Some(v) = self.views.get_mut(&id) {
                            v.webview = Some(webview);
                            v.visible = true;
                            v.hidden_since = None;
                        }
                    }
                    Err(e) => {
                        log::warn!("custom dock {id}: {e}");
                        self.errors.insert(
                            id,
                            format!("Couldn't create the page: {e}. Custom docks need the Microsoft Edge WebView2 Runtime."),
                        );
                    }
                }
            }
        }
    }
}

/// Elsewhere there is no embedded browser; docks offer to open the page.
#[cfg(not(windows))]
#[derive(Default)]
pub struct WebDocks;

#[cfg(not(windows))]
impl WebDocks {
    pub fn error(&self, _id: u32) -> Option<&str> {
        None
    }

    pub fn sync(
        &mut self,
        _ctx: &egui::Context,
        _window: &eframe::Frame,
        _frames: Vec<WebFrame>,
        _configured: &[u32],
    ) {
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_get_a_scheme() {
        assert_eq!(
            normalize_url("twitch.tv/popout/me/chat"),
            "https://twitch.tv/popout/me/chat"
        );
        assert_eq!(
            normalize_url(" http://localhost:8080/x "),
            "http://localhost:8080/x"
        );
        assert_eq!(normalize_url(""), "");
    }

    /// Runs two frames (layer visibility is tracked across frames) with an
    /// optional popup-like area at `popup`, and reports whether the dock is covered.
    fn covered_with(popup: Option<egui::Rect>) -> bool {
        let ctx = egui::Context::default();
        let dock = egui::Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(300.0, 200.0));
        let mut result = false;
        for _ in 0..2 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                if let Some(r) = popup {
                    egui::Area::new(egui::Id::new("popup"))
                        .order(egui::Order::Foreground)
                        .fixed_pos(r.min)
                        .show(ui.ctx(), |ui| {
                            ui.allocate_space(r.size());
                        });
                }
                let f = WebFrame {
                    id: 1,
                    url: String::new(),
                    rect: dock,
                    layer: egui::LayerId::background(),
                };
                result = covered(ui.ctx(), &f);
            });
            out.textures_delta.clear(); // no renderer in tests
        }
        result
    }

    #[test]
    fn pages_hide_only_under_overlapping_layers() {
        assert!(!covered_with(None), "nothing on top");
        let over = egui::Rect::from_min_size(egui::pos2(150.0, 150.0), egui::vec2(80.0, 60.0));
        assert!(
            covered_with(Some(over)),
            "a menu over the dock hides the page"
        );
        let beside = egui::Rect::from_min_size(egui::pos2(500.0, 100.0), egui::vec2(80.0, 60.0));
        assert!(!covered_with(Some(beside)), "a menu elsewhere doesn't");
    }
}
