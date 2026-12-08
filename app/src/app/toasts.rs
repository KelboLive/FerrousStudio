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
    Open { label: String, url: String },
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

    /// A message with a button that opens a page (the update check).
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
