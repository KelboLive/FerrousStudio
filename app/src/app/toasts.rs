//! Toast notification management.
//!
//! This module handles toast notification management.

// Moved verbatim from app/mod.rs (APP-SPLIT-PLAN-2, commit 3).
use super::*;

pub(super) struct Toast {
    pub(super) text: String,
    /// The raw message, when `text` is a plain-language version of it.
    pub(super) detail: Option<String>,
    pub(super) error: bool,
    pub(super) action: Option<ToastAction>,
    pub(super) at: Instant,
}

/// A button on a toast.
#[derive(Clone, PartialEq)]
pub(super) enum ToastAction {
    Undo,
    Fix(crate::preflight::Fix),
    Open {
        label: String,
        url: String,
    },
    /// Opens a panel that was just closed.
    Reopen(crate::layout::Dock),
    /// Switch to the stacked layout for a tall window.
    TallLayout,
    /// Download and install the verified release in-app.
    UpdateNow(crate::update::Release),
}

impl FerrousApp {
    /// A message with an Undo button, for things that were just removed.
    pub(super) fn toast_undo(&mut self, text: impl Into<String>) {
        // One Undo at a time is enough; older ones would undo the wrong thing.
        self.toasts.retain(|t| t.action != Some(ToastAction::Undo));
        self.toasts.push(Toast {
            text: text.into(),
            detail: None,
            error: false,
            action: Some(ToastAction::Undo),
            at: Instant::now(),
        });
    }

    /// "Closed Audio Mixer", with a way back.
    pub(super) fn toast_closed(&mut self, dock: crate::layout::Dock, name: &str) {
        self.toasts
            .retain(|t| !matches!(t.action, Some(ToastAction::Reopen(_))));
        self.toasts.push(Toast {
            text: format!("Closed {name}. It is also in the Docks menu."),
            detail: None,
            error: false,
            action: Some(ToastAction::Reopen(dock)),
            at: Instant::now(),
        });
    }

    /// A message with a button that opens a page (the update check).
    /// The window is on a monitor turned on its side: offers the layout made for it.
    pub(super) fn toast_tall_layout(&mut self) {
        self.toasts.push(Toast {
            text: "This looks like a vertical monitor. There is a layout made for it, with everything stacked at full width. You can also find it under Docks, Layout presets.".into(),
            detail: None,
            error: false,
            action: Some(ToastAction::TallLayout),
            at: Instant::now(),
        });
    }

    /// A verified release with a downloadable asset: "Update now" installs it in-app.
    pub(super) fn toast_update(&mut self, release: crate::update::Release) {
        let text = format!(
            "Ferrous Studio {} is available. You have {}.",
            release.version,
            crate::update::CURRENT
        );
        self.toasts.retain(|t| t.text != text || t.action.is_some());
        self.toasts.push(Toast {
            text,
            detail: None,
            error: false,
            action: Some(ToastAction::UpdateNow(release)),
            at: Instant::now(),
        });
        let extra = self.toasts.len().saturating_sub(5);
        self.toasts.drain(..extra);
    }

    pub(super) fn toast_open(&mut self, text: impl Into<String>, label: String, url: String) {
        let text = text.into();
        self.toasts.retain(|t| t.text != text || t.action.is_some());
        self.toasts.push(Toast {
            text,
            detail: None,
            error: false,
            action: Some(ToastAction::Open { label, url }),
            at: Instant::now(),
        });
        let extra = self.toasts.len().saturating_sub(5);
        self.toasts.drain(..extra);
    }

    pub(super) fn toast(&mut self, text: impl Into<String>, error: bool) {
        let text = text.into();
        self.toasts.retain(|t| t.text != text || t.action.is_some());
        if error {
            log::error!("{text}");
            // Say what to do about it, not what the encoder said.
            if let Some((plain, fix)) = crate::preflight::friendly(&text) {
                self.toasts.push(Toast {
                    text: plain,
                    detail: Some(text),
                    error,
                    action: fix.map(ToastAction::Fix),
                    at: Instant::now(),
                });
                return;
            }
        }
        self.toasts.push(Toast {
            text,
            detail: None,
            error,
            action: None,
            at: Instant::now(),
        });
        let extra = self.toasts.len().saturating_sub(5);
        self.toasts.drain(..extra);
    }
}
