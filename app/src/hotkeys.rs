//! Global hotkeys (work while the app is in the background, e.g. in-game).
//!
//! On Windows the keyboard is listened to, not claimed: the game in front gets every key as well, as
//! with OBS, so push to talk on V leaves V to the game. The listener sleeps until a key moves. Where
//! listening is not possible the keys are claimed from the system instead ([`Backend::Claimed`]).

use std::collections::{HashMap, HashSet};
use std::str::FromStr;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;

use ferrous_audio::Mixer;
use ferrous_core::{Hotkey, HotkeyAction};
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use parking_lot::Mutex;

/// Validates a key combination like "Ctrl+Shift+R".
pub fn parse(keys: &str) -> Result<HotKey, String> {
    let normalised = keys.replace(' ', "");
    HotKey::from_str(&normalised).map_err(|e| e.to_string())
}

/// What the app's own window does with the keyboard right now.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Typing {
    /// Hotkeys are free to fire.
    No = 0,
    /// A text field has the keyboard: a letter on its own is text.
    Text = 1,
    /// The Hotkeys page waits for the keys of a new one.
    Recording = 2,
}

/// Which keys are down and what that means.
#[derive(Default)]
struct Matcher {
    bindings: Vec<(HotKey, HotkeyAction)>,
    /// What each key that is down set off, so that letting go ends exactly that.
    down: HashMap<Code, Vec<HotkeyAction>>,
}

/// Keys that write something or move in text.
fn types(code: Code) -> bool {
    !matches!(
        code,
        Code::F1
            | Code::F2
            | Code::F3
            | Code::F4
            | Code::F5
            | Code::F6
            | Code::F7
            | Code::F8
            | Code::F9
            | Code::F10
            | Code::F11
            | Code::F12
            | Code::F13
            | Code::F14
            | Code::F15
            | Code::F16
            | Code::F17
            | Code::F18
            | Code::F19
            | Code::F20
            | Code::F21
            | Code::F22
            | Code::F23
            | Code::F24
            | Code::Pause
            | Code::ScrollLock
            | Code::PrintScreen
    )
}

impl Matcher {
    /// A key went down or up with `mods` held. Returns what starts (`true`) and what ends.
    ///
    /// More modifiers than a hotkey asks for do not stop it: in a game Shift is often down. But
    /// Ctrl+F9 is not also F9 when both are set.
    fn key(
        &mut self,
        code: Code,
        pressed: bool,
        mods: Modifiers,
        typing: Typing,
    ) -> Vec<(HotkeyAction, bool)> {
        if !pressed {
            let ended = self.down.remove(&code).unwrap_or_default();
            return ended.into_iter().map(|a| (a, false)).collect();
        }
        if self.down.contains_key(&code) {
            return Vec::new(); // held down: the same press repeating
        }
        let chord = mods.intersects(Modifiers::CONTROL | Modifiers::ALT | Modifiers::SUPER);
        let quiet = match typing {
            Typing::No => false,
            Typing::Text => types(code) && !chord,
            Typing::Recording => true,
        };
        let fits = |hk: &HotKey| hk.key == code && mods.contains(hk.mods);
        let most = self
            .bindings
            .iter()
            .filter(|(hk, _)| fits(hk))
            .map(|(hk, _)| hk.mods.bits().count_ones())
            .max();
        let started: Vec<HotkeyAction> = match most {
            Some(most) if !quiet => self
                .bindings
                .iter()
                .filter(|(hk, _)| fits(hk) && hk.mods.bits().count_ones() == most)
                .map(|(_, a)| a.clone())
                .collect(),
            _ => Vec::new(),
        };
        self.down.insert(code, started.clone());
        started.into_iter().map(|a| (a, true)).collect()
    }

    /// Takes on other bindings. What is being held ends.
    fn bind(&mut self, bindings: Vec<(HotKey, HotkeyAction)>) -> Vec<(HotkeyAction, bool)> {
        self.bindings = bindings;
        let down = std::mem::take(&mut self.down);
        down.into_values().flatten().map(|a| (a, false)).collect()
    }
}

/// Talk keys act on the listening thread itself: a word must not wait for the window to draw.
fn talk(mixer: &Mixer, action: &HotkeyAction, pressed: bool) -> bool {
    let (channel, muted) = match action {
        HotkeyAction::PushToTalk { channel } => (channel, !pressed),
        HotkeyAction::PushToMute { channel } => (channel, pressed),
        _ => return false,
    };
    for c in mixer.channels() {
        if *c.name.lock() == *channel {
            c.set_muted(muted);
        }
    }
    true
}

/// What the listening thread and the window share.
struct Shared {
    matcher: Mutex<Matcher>,
    typing: AtomicU8,
    events: Sender<(HotkeyAction, bool)>,
    mixer: Arc<Mixer>,
    wake: eframe::egui::Context,
}

impl Shared {
    fn send(&self, events: Vec<(HotkeyAction, bool)>) {
        let mut any = false;
        for (action, pressed) in events {
            talk(&self.mixer, &action, pressed);
            any |= self.events.send((action, pressed)).is_ok();
        }
        if any {
            self.wake.request_repaint();
        }
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    fn key(&self, code: Code, pressed: bool, mods: Modifiers) {
        let typing = match self.typing.load(Ordering::Relaxed) {
            1 => Typing::Text,
            2 => Typing::Recording,
            _ => Typing::No,
        };
        let events = self.matcher.lock().key(code, pressed, mods, typing);
        self.send(events);
    }
}

enum Backend {
    /// The keyboard is listened to.
    #[cfg_attr(not(windows), allow(dead_code))]
    Heard,
    /// The system keeps the keys for this app alone.
    Claimed {
        manager: Option<GlobalHotKeyManager>,
        events: Receiver<GlobalHotKeyEvent>,
        registered: Vec<HotKey>,
    },
}

/// Global hotkey registration and dispatch.
pub struct Hotkeys {
    backend: Backend,
    shared: Arc<Shared>,
    events: Receiver<(HotkeyAction, bool)>,
    actions: HashMap<u32, HotkeyAction>,
    bound: Vec<Hotkey>,
    /// Channels that are quiet because their talk key is up.
    talk_channels: HashSet<String>,
}

impl Hotkeys {
    /// `wake` is repainted when a hotkey fires, so the UI needn't poll
    /// at a high rate just to notice key presses.
    pub fn new(wake: eframe::egui::Context, mixer: Arc<Mixer>) -> Self {
        let (tx, events) = std::sync::mpsc::channel();
        let shared = Arc::new(Shared {
            matcher: Mutex::default(),
            typing: AtomicU8::new(0),
            events: tx,
            mixer,
            wake: wake.clone(),
        });
        #[cfg(windows)]
        let heard = listen::start(shared.clone());
        #[cfg(not(windows))]
        let heard = false;
        let backend = if heard {
            Backend::Heard
        } else {
            let manager = GlobalHotKeyManager::new()
                .map_err(|e| log::warn!("global hotkeys unavailable: {e}"))
                .ok();
            let (tx, events) = std::sync::mpsc::channel();
            GlobalHotKeyEvent::set_event_handler(Some(move |ev| {
                let _ = tx.send(ev);
                wake.request_repaint();
            }));
            Backend::Claimed {
                manager,
                events,
                registered: Vec::new(),
            }
        };
        Self {
            backend,
            shared,
            events,
            actions: HashMap::new(),
            bound: Vec::new(),
            talk_channels: HashSet::new(),
        }
    }

    /// What the app's own window is doing with the keyboard; told every frame.
    pub fn set_typing(&self, typing: Typing) {
        self.shared.typing.store(typing as u8, Ordering::Relaxed);
    }

    /// Re-registers if the bindings changed. Returns problems to show the user.
    pub fn sync(&mut self, bindings: &[Hotkey]) -> Vec<String> {
        self.arm_talk_channels(bindings);
        if bindings == self.bound.as_slice() {
            return Vec::new();
        }
        self.bound = bindings.to_vec();
        let mut problems = Vec::new();
        let mut keys = Vec::new();
        for b in bindings.iter().filter(|b| !b.keys.trim().is_empty()) {
            match parse(&b.keys) {
                Ok(hk) => keys.push((hk, b)),
                Err(e) => problems.push(format!("Hotkey \"{}\" isn't valid: {e}", b.keys)),
            }
        }
        self.actions.clear();
        match &mut self.backend {
            Backend::Heard => {
                for (hk, b) in &keys {
                    self.actions.insert(hk.id(), b.action.clone());
                }
                let keys = keys.into_iter().map(|(hk, b)| (hk, b.action.clone()));
                let ended = self.shared.matcher.lock().bind(keys.collect());
                self.shared.send(ended);
            }
            Backend::Claimed {
                manager,
                registered,
                ..
            } => {
                let Some(m) = manager else {
                    return problems;
                };
                for hk in registered.drain(..) {
                    let _ = m.unregister(hk);
                }
                for (hk, b) in keys {
                    match m.register(hk) {
                        Ok(()) => {
                            self.actions.insert(hk.id(), b.action.clone());
                            registered.push(hk);
                        }
                        Err(e) => problems.push(format!("Hotkey {} unavailable: {e}", b.keys)),
                    }
                }
            }
        }
        problems
    }

    /// A channel with a talk key is quiet until the key is down, from the moment both exist; without
    /// the key it is heard again.
    fn arm_talk_channels(&mut self, bindings: &[Hotkey]) {
        let wants = |name: &str| {
            bindings.iter().any(|b| {
                !b.keys.trim().is_empty()
                    && matches!(&b.action, HotkeyAction::PushToTalk { channel } if channel == name)
            })
        };
        let any = bindings
            .iter()
            .any(|b| matches!(b.action, HotkeyAction::PushToTalk { .. }));
        if !any && self.talk_channels.is_empty() {
            return;
        }
        for c in self.shared.mixer.channels() {
            let name = c.name.lock().clone();
            if wants(&name) {
                if self.talk_channels.insert(name) {
                    c.set_muted(true);
                }
            } else if self.talk_channels.remove(&name) {
                c.set_muted(false);
            }
        }
    }

    /// Every key-down and key-up since the last call, in order (`true` = pressed, `false` =
    /// released). Needed for Soundboard "Hold" pads, which play only while the key is down; other
    /// actions only ever act on the pressed half.
    pub fn poll_with_release(&self) -> Vec<(HotkeyAction, bool)> {
        let mut out: Vec<_> = self.events.try_iter().collect();
        if let Backend::Claimed { events, .. } = &self.backend {
            while let Ok(ev) = events.try_recv() {
                if let Some(a) = self.actions.get(&ev.id) {
                    let pressed = ev.state == HotKeyState::Pressed;
                    talk(&self.shared.mixer, a, pressed);
                    out.push((a.clone(), pressed));
                }
            }
        }
        out
    }

    /// Each bound action and whether its chord is in use. Empty until the bindings are
    /// registered; the Settings dialog shows "state unknown" for an action it does not find.
    pub fn status(&self) -> Vec<(HotkeyAction, bool)> {
        self.bound
            .iter()
            .filter(|b| !b.keys.trim().is_empty())
            .map(|b| {
                let registered = parse(&b.keys)
                    .ok()
                    .is_some_and(|hk| self.actions.contains_key(&hk.id()));
                (b.action.clone(), registered)
            })
            .collect()
    }
}

/// Listens to the keyboard through raw input, which reaches a window in the background too.
#[cfg(windows)]
mod listen {
    use super::*;
    use windows::core::w;
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    use windows::Win32::UI::Input::{
        GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE,
        RAWINPUTHEADER, RIDEV_INPUTSINK, RID_INPUT, RIM_TYPEKEYBOARD,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, GetMessageW, KillTimer, SetTimer, HWND_MESSAGE, MSG,
        WINDOW_EX_STYLE, WINDOW_STYLE, WM_INPUT, WM_TIMER,
    };

    /// How often a key that is down is checked on. Its release never arrives when the PC is locked or
    /// a window of a higher rank takes the keyboard, and a talk key must not stay open.
    const CHECK_MS: u32 = 250;
    const RI_KEY_BREAK: u16 = 1;
    const RI_KEY_E0: u16 = 2;

    /// Starts the listener. False when Windows does not allow it.
    pub(super) fn start(shared: Arc<Shared>) -> bool {
        let (ready, started) = std::sync::mpsc::sync_channel(1);
        let thread = std::thread::Builder::new()
            .name("hotkeys".into())
            .spawn(move || run(&shared, &ready));
        if let Err(e) = &thread {
            log::warn!("hotkeys: no listener thread: {e}");
            return false;
        }
        started
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap_or(false)
    }

    fn run(shared: &Shared, ready: &std::sync::mpsc::SyncSender<bool>) {
        // SAFETY: a message-only window of a system class, used and owned by this thread alone.
        let window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("Ferrous Studio hotkeys"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        };
        let registered = window.and_then(|window| {
            let keyboard = RAWINPUTDEVICE {
                usUsagePage: 1,
                usUsage: 6,
                dwFlags: RIDEV_INPUTSINK,
                hwndTarget: window,
            };
            // SAFETY: one well-formed entry and its size.
            unsafe {
                RegisterRawInputDevices(&[keyboard], size_of::<RAWINPUTDEVICE>() as u32)
                    .map(|()| window)
            }
        });
        let window = match registered {
            Ok(window) => window,
            Err(e) => {
                log::warn!(
                    "hotkeys: can't listen to the keyboard ({e}); claiming the keys instead"
                );
                let _ = ready.send(false);
                return;
            }
        };
        if ready.send(true).is_err() {
            return;
        }
        pump(shared, window);
    }

    fn pump(shared: &Shared, window: HWND) {
        let mut held: HashMap<Code, VIRTUAL_KEY> = HashMap::new();
        let mut message = MSG::default();
        loop {
            // SAFETY: this thread's own queue.
            if unsafe { GetMessageW(&mut message, None, 0, 0) }.0 <= 0 {
                return;
            }
            match message.message {
                WM_INPUT => {
                    if let Some((vk, code, pressed)) = read(message.lParam) {
                        if pressed {
                            held.insert(code, vk);
                        } else {
                            held.remove(&code);
                        }
                        shared.key(code, pressed, modifiers());
                    }
                }
                WM_TIMER => {
                    held.retain(|code, vk| {
                        let down = is_down(*vk);
                        if !down {
                            shared.key(*code, false, Modifiers::empty());
                        }
                        down
                    });
                }
                _ => {}
            }
            // SAFETY: the window belongs to this thread. Nothing ticks while no key is down.
            unsafe {
                if held.is_empty() {
                    let _ = KillTimer(Some(window), 1);
                } else if message.message == WM_INPUT {
                    SetTimer(Some(window), 1, CHECK_MS, None);
                }
                DefWindowProcW(
                    window,
                    message.message,
                    WPARAM(message.wParam.0),
                    message.lParam,
                );
            }
        }
    }

    fn is_down(vk: VIRTUAL_KEY) -> bool {
        // SAFETY: a plain query.
        unsafe { GetAsyncKeyState(i32::from(vk.0)) < 0 }
    }

    fn modifiers() -> Modifiers {
        let mut mods = Modifiers::empty();
        mods.set(Modifiers::CONTROL, is_down(VK_CONTROL));
        mods.set(Modifiers::SHIFT, is_down(VK_SHIFT));
        mods.set(Modifiers::ALT, is_down(VK_MENU));
        mods.set(Modifiers::SUPER, is_down(VK_LWIN) || is_down(VK_RWIN));
        mods
    }

    /// The key of one raw input message and whether it went down. None for keys no hotkey can have.
    fn read(lparam: LPARAM) -> Option<(VIRTUAL_KEY, Code, bool)> {
        let mut input = RAWINPUT::default();
        let mut size = size_of::<RAWINPUT>() as u32;
        // SAFETY: the buffer is a whole RAWINPUT, which is all a keyboard message needs, and `size`
        // says so; the handle came with this message.
        let read = unsafe {
            GetRawInputData(
                HRAWINPUT(lparam.0 as *mut _),
                RID_INPUT,
                Some((&raw mut input).cast()),
                &mut size,
                size_of::<RAWINPUTHEADER>() as u32,
            )
        };
        if read == 0 || read == u32::MAX || input.header.dwType != RIM_TYPEKEYBOARD.0 {
            return None;
        }
        // SAFETY: the header says this is the keyboard part.
        let key = unsafe { input.data.keyboard };
        let vk = VIRTUAL_KEY(key.VKey);
        let code = code_of(key.VKey, key.Flags & RI_KEY_E0 != 0)?;
        Some((vk, code, key.Flags & RI_KEY_BREAK == 0))
    }

    /// The key a virtual key code stands for. `extended` tells the number pad's Enter and the arrow
    /// block apart from what shares their code.
    pub(super) fn code_of(vk: u16, extended: bool) -> Option<Code> {
        let name = match VIRTUAL_KEY(vk) {
            VIRTUAL_KEY(v @ 0x41..=0x5A) => format!("Key{}", char::from(v as u8)),
            VIRTUAL_KEY(v @ 0x30..=0x39) => format!("Digit{}", v - 0x30),
            VIRTUAL_KEY(v @ 0x60..=0x69) => format!("Numpad{}", v - 0x60),
            VIRTUAL_KEY(v @ 0x70..=0x87) => format!("F{}", v - 0x6F),
            vk => match vk {
                VK_SPACE => "Space",
                VK_TAB => "Tab",
                VK_RETURN if extended => "NumpadEnter",
                VK_RETURN => "Enter",
                VK_BACK => "Backspace",
                VK_ESCAPE => "Escape",
                VK_INSERT => "Insert",
                VK_DELETE => "Delete",
                VK_HOME => "Home",
                VK_END => "End",
                VK_PRIOR => "PageUp",
                VK_NEXT => "PageDown",
                VK_UP => "ArrowUp",
                VK_DOWN => "ArrowDown",
                VK_LEFT => "ArrowLeft",
                VK_RIGHT => "ArrowRight",
                VK_MULTIPLY => "NumpadMultiply",
                VK_ADD => "NumpadAdd",
                VK_SUBTRACT => "NumpadSubtract",
                VK_DECIMAL => "NumpadDecimal",
                VK_DIVIDE => "NumpadDivide",
                VK_OEM_1 => "Semicolon",
                VK_OEM_PLUS => "Equal",
                VK_OEM_COMMA => "Comma",
                VK_OEM_MINUS => "Minus",
                VK_OEM_PERIOD => "Period",
                VK_OEM_2 => "Slash",
                VK_OEM_3 => "Backquote",
                VK_OEM_4 => "BracketLeft",
                VK_OEM_5 => "Backslash",
                VK_OEM_6 => "BracketRight",
                VK_OEM_7 => "Quote",
                VK_PAUSE => "Pause",
                VK_SCROLL => "ScrollLock",
                VK_SNAPSHOT => "PrintScreen",
                VK_CAPITAL => "CapsLock",
                VK_MEDIA_PLAY_PAUSE => "MediaPlayPause",
                VK_MEDIA_NEXT_TRACK => "MediaTrackNext",
                VK_MEDIA_PREV_TRACK => "MediaTrackPrevious",
                VK_MEDIA_STOP => "MediaStop",
                _ => return None,
            }
            .to_owned(),
        };
        Code::from_str(&name).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Modifiers = Modifiers::empty();

    fn matcher(bindings: &[(&str, HotkeyAction)]) -> Matcher {
        let mut m = Matcher::default();
        m.bind(
            bindings
                .iter()
                .map(|(k, a)| (parse(k).unwrap(), a.clone()))
                .collect(),
        );
        m
    }

    #[test]
    fn parses_friendly_combos() {
        assert!(parse("Ctrl+Shift+R").is_ok());
        assert!(parse("F9").is_ok());
        assert!(parse("Alt + 1").is_ok());
        assert_ne!(
            parse("Ctrl+R").unwrap().id(),
            parse("Ctrl+Shift+R").unwrap().id()
        );
        assert!(parse("Ctrl+Banana").is_err());
    }

    #[test]
    fn a_key_fires_once_and_ends_when_it_is_let_go() {
        let talk = HotkeyAction::PushToTalk {
            channel: "Mic/Aux".into(),
        };
        let mut m = matcher(&[("V", talk.clone())]);
        let down = m.key(Code::KeyV, true, NONE, Typing::No);
        assert_eq!(down, [(talk.clone(), true)]);
        assert!(
            m.key(Code::KeyV, true, NONE, Typing::No).is_empty(),
            "repeat"
        );
        // A modifier that came or went in between changes nothing.
        let up = m.key(Code::KeyV, false, Modifiers::SHIFT, Typing::No);
        assert_eq!(up, [(talk, false)]);
        assert!(m.key(Code::KeyV, false, NONE, Typing::No).is_empty());
    }

    /// Running with Shift held must not swallow F1, and Ctrl+F1 is its own hotkey.
    #[test]
    fn extra_modifiers_are_fine_but_the_closer_match_wins() {
        let (a, b) = (HotkeyAction::ToggleRecording, HotkeyAction::SaveReplay);
        let mut m = matcher(&[("F1", a.clone()), ("Ctrl+F1", b.clone())]);
        for (mods, want) in [
            (NONE, &a),
            (Modifiers::SHIFT, &a),
            (Modifiers::CONTROL, &b),
            (Modifiers::CONTROL | Modifiers::SHIFT, &b),
        ] {
            assert_eq!(
                m.key(Code::F1, true, mods, Typing::No),
                [(want.clone(), true)]
            );
            m.key(Code::F1, false, mods, Typing::No);
        }
        let mut m = matcher(&[("Ctrl+F1", b)]);
        assert!(m.key(Code::F1, true, NONE, Typing::No).is_empty());
    }

    #[test]
    fn one_key_can_do_two_things() {
        let (a, b) = (HotkeyAction::SaveReplay, HotkeyAction::AddMarker);
        let mut m = matcher(&[("F8", a.clone()), ("F8", b.clone())]);
        let fired = m.key(Code::F8, true, NONE, Typing::No);
        assert_eq!(fired, [(a, true), (b, true)]);
    }

    #[test]
    fn typing_in_the_app_is_not_a_hotkey() {
        let mut m = matcher(&[
            ("V", HotkeyAction::SaveReplay),
            ("F9", HotkeyAction::AddMarker),
            ("Ctrl+V", HotkeyAction::NextScene),
        ]);
        let mut tap = |code, mods, typing| {
            let n = m.key(code, true, mods, typing).len();
            m.key(code, false, mods, typing);
            n
        };
        assert_eq!(tap(Code::KeyV, NONE, Typing::Text), 0);
        assert_eq!(tap(Code::KeyV, Modifiers::SHIFT, Typing::Text), 0);
        assert_eq!(tap(Code::KeyV, Modifiers::CONTROL, Typing::Text), 1);
        assert_eq!(tap(Code::F9, NONE, Typing::Text), 1);
        assert_eq!(tap(Code::F9, NONE, Typing::Recording), 0);
        assert_eq!(tap(Code::KeyV, NONE, Typing::No), 1);
    }

    #[test]
    fn new_bindings_end_what_is_held() {
        let a = HotkeyAction::PushToMute {
            channel: "Mic/Aux".into(),
        };
        let mut m = matcher(&[("B", a.clone())]);
        m.key(Code::KeyB, true, NONE, Typing::No);
        assert_eq!(m.bind(Vec::new()), [(a, false)]);
    }

    /// Every key the Hotkeys page can record is one the listener can hear.
    #[cfg(windows)]
    #[test]
    fn every_key_has_a_code() {
        for (vk, extended, keys) in [
            (0x56, false, "V"),
            (0x31, false, "1"),
            (0x78, false, "F9"),
            (0x87, false, "F24"),
            (0x60, false, "Num0"),
            (0x0D, false, "Enter"),
            (0x0D, true, "NumEnter"),
            (0x20, false, "Space"),
            (0x21, true, "PageUp"),
            (0x26, true, "Up"),
            (0xBB, false, "Equal"),
            (0xDB, false, "BracketLeft"),
            (0xC0, false, "Backquote"),
            (0x6B, false, "NumAdd"),
        ] {
            let want = parse(keys).unwrap_or_else(|e| panic!("{keys}: {e}"));
            assert_eq!(listen::code_of(vk, extended), Some(want.key), "{keys}");
        }
        assert_eq!(
            listen::code_of(0x10, false),
            None,
            "Shift alone is no hotkey"
        );
    }
}
