//! TikTok integration tick.
//!
//! This module handles tiktok integration tick.

// Moved verbatim from app/mod.rs (APP-SPLIT-PLAN-2, commit 3).
use super::*;

impl FerrousApp {
    /// Builds the TikTok stack the first time something needs it: its dock shown, or a saved "use
    /// TikTok for the next stream". Most launches never need it, and building a Tokio runtime, an
    /// HTTP client and a Windows Credential Manager handle at startup was pure cost for them.
    pub(super) fn ensure_tiktok(&mut self, ctx: &egui::Context) {
        if self.tiktok_built {
            return;
        }
        self.tiktok_built = true;
        self.tiktok = crate::tiktok::TikTok::new(ctx);
    }

    /// Takes in what the TikTok LIVE chat received. Also runs while the window is hidden: only
    /// drawing used to do it, so a minimised window filled the queue (4,096 events) and lost the rest,
    /// gifts and diamonds included.
    pub fn poll_tiktok_chat(&mut self) {
        if let Some(t) = &mut self.tiktok {
            t.chat.poll();
        }
    }

    /// Once a frame: start the stream when its TikTok LIVE room is ready, end the room when the stream
    /// stops, and keep the dock's settings saved.
    pub(super) fn tiktok_tick(&mut self) {
        let streaming = self.engine.is_streaming()
            || self.is_starting(StartKind::Stream)
            || self.session_prompt.is_some();
        let Some(t) = &mut self.tiktok else { return };
        t.watch_stream(streaming);
        // The dock follows Ferrous's explicit Animations switch even when Windows effects are off.
        t.chat.animate = self.settings.ui.animations;
        t.chat.poll();
        t.persist(false);
        let Some(result) = t.poll_start() else { return };
        match result {
            Ok(creds) => match (t.fill.take(), &mut self.session_prompt) {
                (Some(i), Some(entries)) if i < entries.len() => {
                    entries[i].1 = creds.server.clone();
                    entries[i].2 = creds.key.clone();
                }
                // The popup was closed meanwhile: the room isn't used.
                _ => t.watch_stream(false),
            },
            // An expired sign-in is fixed in the dock (it offers Sign in again); a manual key
            // paste would just fail the same way.
            Err(ferrous_tiktok::Error::Login(msg)) => {
                t.fill = None;
                self.toast(format!("TikTok LIVE: {msg}"), true);
            }
            Err(e) => {
                t.fill = None;
                self.toast(
                    format!(
                        "TikTok LIVE: {e}. Paste the server URL and key yourself, or try again."
                    ),
                    true,
                );
            }
        }
    }

    /// Writes the profile when its settings changed since the last successful save.
    pub(super) fn save_settings(&mut self) {
        let Ok(json) = serde_json::to_string(&self.settings) else {
            return;
        };
        if self.saved_settings.as_deref() == Some(json.as_str()) {
            return;
        }
        if self
            .library
            .save_profile(&self.active.profile, &self.settings)
            .is_ok()
        {
            self.saved_settings = Some(json);
        }
    }
}
