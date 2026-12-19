//! Global hotkeys. A low-level keyboard and mouse hook sees presses and
//! releases even while a game has focus. `RegisterHotKey` can't report
//! releases, and hold-style actions such as Time-Warp need them.
//!
//! Keys are never swallowed: the game still receives them.

use std::sync::mpsc::Sender;
use std::sync::{Mutex, OnceLock};

use serde::Serialize;

/// Mouse buttons are encoded above the virtual-key range.
pub const MOUSE_BASE: u32 = 0x1_0000;

/// Most non-modifier keys in one chord, e.g. `Ctrl+A+S+D`.
pub const MAX_KEYS: usize = 3;

/// Modifiers plus one to [`MAX_KEYS`] other keys or mouse buttons. `keys`
/// is sorted with unused slots 0 at the end, so equal chords compare equal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Chord {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub win: bool,
    pub keys: [u32; MAX_KEYS],
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum HotkeyEvent {
    Pressed { action: String },
    Released { action: String },
    /// Capture mode: the next chord the user pressed, for rebinding.
    Captured { chord: String },
    /// A MIDI note or CC (value 0..1), from a connected controller.
    Midi { msg: String, ch: u8, value: f32 },
}

const NAMED: &[(&str, u32)] = &[
    ("Backspace", 0x08), ("Tab", 0x09), ("Enter", 0x0D), ("Pause", 0x13), ("CapsLock", 0x14), ("Esc", 0x1B),
    ("Space", 0x20), ("PageUp", 0x21), ("PageDown", 0x22), ("End", 0x23), ("Home", 0x24), ("Left", 0x25),
    ("Up", 0x26), ("Right", 0x27), ("Down", 0x28), ("Insert", 0x2D), ("Delete", 0x2E),
    ("Num0", 0x60), ("Num1", 0x61), ("Num2", 0x62), ("Num3", 0x63), ("Num4", 0x64), ("Num5", 0x65),
    ("Num6", 0x66), ("Num7", 0x67), ("Num8", 0x68), ("Num9", 0x69), ("Num*", 0x6A), ("Num+", 0x6B),
    ("Num-", 0x6D), ("Num.", 0x6E), ("Num/", 0x6F), ("ScrollLock", 0x91),
    (";", 0xBA), ("=", 0xBB), (",", 0xBC), ("-", 0xBD), (".", 0xBE), ("/", 0xBF), ("`", 0xC0),
    ("[", 0xDB), ("\\", 0xDC), ("]", 0xDD), ("'", 0xDE),
    ("MouseMiddle", MOUSE_BASE + 3), ("Mouse4", MOUSE_BASE + 4), ("Mouse5", MOUSE_BASE + 5),
];

fn key_name(vk: u32) -> String {
    if let Some((n, _)) = NAMED.iter().find(|(_, v)| *v == vk) {
        return n.to_string();
    }
    match vk {
        0x30..=0x39 | 0x41..=0x5A => char::from_u32(vk).unwrap().to_string(),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        _ => format!("Key{vk:#04X}"),
    }
}

fn key_code(name: &str) -> Option<u32> {
    if let Some((_, v)) = NAMED.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
        return Some(*v);
    }
    let up = name.to_ascii_uppercase();
    if up.len() == 1 {
        let c = up.chars().next().unwrap();
        if c.is_ascii_alphanumeric() {
            return Some(c as u32);
        }
    }
    if let Some(n) = up.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
        if (1..=24).contains(&n) {
            return Some(0x6F + n);
        }
    }
    up.strip_prefix("KEY0X").and_then(|h| u32::from_str_radix(h, 16).ok())
}

impl Chord {
    /// The same modifiers with these keys (sorted, at most [`MAX_KEYS`]).
    pub fn with_keys(&self, keys: &[u32]) -> Chord {
        let mut k: Vec<u32> = keys.iter().copied().filter(|&k| k != 0).collect();
        k.sort_unstable();
        k.dedup();
        let mut c = Chord { keys: [0; MAX_KEYS], ..*self };
        for (slot, v) in c.keys.iter_mut().zip(k) {
            *slot = v;
        }
        c
    }

    pub fn key_list(&self) -> impl Iterator<Item = u32> + '_ {
        self.keys.iter().copied().filter(|&k| k != 0)
    }

    fn same_mods(&self, o: &Chord) -> bool {
        (self.ctrl, self.shift, self.alt, self.win) == (o.ctrl, o.shift, o.alt, o.win)
    }

    pub fn parse(s: &str) -> Option<Chord> {
        let mut c = Chord::default();
        let mut keys = Vec::new();
        // "Num+" contains the separator, so glue it back together.
        let mut parts: Vec<String> = Vec::new();
        for p in s.split('+').map(str::trim) {
            if p.is_empty() && parts.last().is_some_and(|l| l.eq_ignore_ascii_case("num")) {
                parts.last_mut().unwrap().push('+');
            } else {
                parts.push(p.to_string());
            }
        }
        for part in &parts {
            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => c.ctrl = true,
                "shift" => c.shift = true,
                "alt" => c.alt = true,
                "win" | "meta" => c.win = true,
                "" => return None,
                _ => keys.push(key_code(part)?),
            }
        }
        if keys.is_empty() || keys.len() > MAX_KEYS {
            return None;
        }
        Some(c.with_keys(&keys))
    }

    pub fn format(&self) -> String {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".to_string());
        }
        if self.shift {
            parts.push("Shift".to_string());
        }
        if self.alt {
            parts.push("Alt".to_string());
        }
        if self.win {
            parts.push("Win".to_string());
        }
        parts.extend(self.key_list().map(key_name));
        parts.join("+")
    }
}

fn is_modifier(vk: u32) -> bool {
    matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5)
}

struct HookState {
    bindings: Vec<(Chord, String)>,
    /// (chord, action) for actions currently held down.
    held: Vec<(Chord, String)>,
    /// Non-modifier keys and buttons held right now.
    down: Vec<u32>,
    capture: bool,
    /// While capturing: the biggest chord held so far, reported on release.
    best: Option<Chord>,
    tx: Option<Sender<HotkeyEvent>>,
}

static STATE: OnceLock<Mutex<HookState>> = OnceLock::new();

fn state() -> &'static Mutex<HookState> {
    STATE.get_or_init(|| Mutex::new(HookState { bindings: Vec::new(), held: Vec::new(), down: Vec::new(), capture: false, best: None, tx: None }))
}

/// Replaces all bindings. Unparseable chords are returned.
pub fn set_bindings(list: &[(String, String)]) -> Vec<String> {
    let mut bad = Vec::new();
    let mut b = Vec::new();
    for (action, chord) in list {
        match Chord::parse(chord) {
            Some(c) => b.push((c, action.clone())),
            None => bad.push(chord.clone()),
        }
    }
    let mut s = state().lock().unwrap();
    s.bindings = b;
    s.held.clear();
    bad
}

/// The next chord pressed is reported as [`HotkeyEvent::Captured`] instead of firing actions.
pub fn capture_next() {
    let mut s = state().lock().unwrap();
    s.capture = true;
    s.best = None;
}

pub fn cancel_capture() {
    state().lock().unwrap().capture = false;
}

/// Forgets held keys that `still_down` says were let go: a key-up can be
/// missed (the lock screen, a UAC prompt), which would block later chords.
pub fn prune_down(still_down: impl Fn(u32) -> bool) {
    state().lock().unwrap().down.retain(|&k| still_down(k));
}

/// Feeds one key or button event through the matcher. Used by the hook
/// and directly by tests. `mods` carries the modifiers held (its keys are ignored).
pub fn handle(key: u32, down: bool, mods: Chord) {
    let mut s = state().lock().unwrap();
    let mut out = Vec::new();
    if is_modifier(key) {
        return;
    }
    if down {
        if !s.down.contains(&key) {
            s.down.push(key);
        }
        if s.capture {
            let now = mods.with_keys(&s.down);
            if s.best.is_none_or(|b| now.key_list().count() >= b.key_list().count()) {
                s.best = Some(now);
            }
        } else {
            // A binding fires when its last key goes down with the rest held.
            // Other held keys don't stop it (walking with W while you press
            // F9), but when several bindings match, the biggest chord wins.
            let held_now = s.down.clone();
            let hits: Vec<(Chord, String)> = s
                .bindings
                .iter()
                .filter(|(c, _)| c.same_mods(&mods) && c.key_list().any(|k| k == key) && c.key_list().all(|k| held_now.contains(&k)))
                .cloned()
                .collect();
            let most = hits.iter().map(|(c, _)| c.key_list().count()).max().unwrap_or(0);
            for (chord, action) in hits.into_iter().filter(|(c, _)| c.key_list().count() == most) {
                // Auto-repeat sends more key-downs while held: fire once.
                if !s.held.iter().any(|(_, a)| *a == action) {
                    s.held.push((chord, action.clone()));
                    out.push(HotkeyEvent::Pressed { action });
                }
            }
        }
    } else {
        s.down.retain(|&k| k != key);
        if s.capture && s.down.is_empty() {
            if let Some(best) = s.best.take() {
                s.capture = false;
                out.push(HotkeyEvent::Captured { chord: best.format() });
            }
        }
        // Release by key alone, so letting go of Ctrl first still ends a hold.
        let mut i = 0;
        while i < s.held.len() {
            if s.held[i].0.key_list().any(|k| k == key) {
                let (_, action) = s.held.remove(i);
                out.push(HotkeyEvent::Released { action });
            } else {
                i += 1;
            }
        }
    }
    if let Some(tx) = &s.tx {
        for e in out {
            let _ = tx.send(e);
        }
    }
}

/// Starts the hook thread (once). Events go to `tx`.
pub fn start(tx: Sender<HotkeyEvent>) {
    state().lock().unwrap().tx = Some(tx);
    #[cfg(windows)]
    win::start();
}

#[cfg(windows)]
mod win {
    use std::sync::Once;

    use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    use super::{handle, Chord, MOUSE_BASE};

    static START: Once = Once::new();

    fn pressed(vk: i32) -> bool {
        unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
    }

    fn mods() -> Chord {
        Chord { ctrl: pressed(0x11), shift: pressed(0x10), alt: pressed(0x12), win: pressed(0x5B) || pressed(0x5C), ..Chord::default() }
    }

    /// Drops keys Windows says are up, before a new key-down is matched.
    fn prune() {
        super::prune_down(|k| match k {
            k if k == MOUSE_BASE + 3 => pressed(0x04),
            k if k == MOUSE_BASE + 4 => pressed(0x05),
            k if k == MOUSE_BASE + 5 => pressed(0x06),
            k => pressed(k as i32),
        });
    }

    unsafe extern "system" fn kb_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code == HC_ACTION as i32 {
            let info = &*(lparam as *const KBDLLHOOKSTRUCT);
            let msg = wparam as u32;
            let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
            let up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
            if down || up {
                if down {
                    prune();
                }
                handle(info.vkCode, down, mods());
            }
        }
        CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
    }

    unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code == HC_ACTION as i32 {
            let info = &*(lparam as *const MSLLHOOKSTRUCT);
            let msg = wparam as u32;
            let x = (info.mouseData >> 16) & 0xFFFF; // XBUTTON1 = 1, XBUTTON2 = 2
            let ev = match msg {
                WM_MBUTTONDOWN => Some((3, true)),
                WM_MBUTTONUP => Some((3, false)),
                WM_XBUTTONDOWN => Some((3 + x, true)),
                WM_XBUTTONUP => Some((3 + x, false)),
                _ => None,
            };
            if let Some((b, down)) = ev {
                if down {
                    prune();
                }
                handle(MOUSE_BASE + b, down, mods());
            }
        }
        CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
    }

    pub fn start() {
        START.call_once(|| {
            std::thread::Builder::new()
                .name("ditto-hotkeys".into())
                .spawn(|| unsafe {
                    let kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(kb_proc), std::ptr::null_mut(), 0);
                    let ms = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), std::ptr::null_mut(), 0);
                    if kb.is_null() || ms.is_null() {
                        eprintln!("hotkeys: could not install hooks");
                    }
                    let mut msg: MSG = std::mem::zeroed();
                    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                })
                .expect("spawn hotkey thread");
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn parse_and_format_round_trip() {
        for s in ["Ctrl+Shift+R", "F13", "Mouse4", "Num1", "Alt+Space", "Ctrl+Alt+B", "MouseMiddle", "Win+F24"] {
            assert_eq!(Chord::parse(s).map(|c| c.format()).as_deref(), Some(s));
        }
        assert_eq!(Chord::parse("ctrl+shift+r").unwrap().format(), "Ctrl+Shift+R");
        assert!(Chord::parse("Ctrl+").is_none());
        assert!(Chord::parse("Ctrl+Banana").is_none());
    }

    // One test touches the global hook state so ordering is deterministic.
    #[test]
    fn press_hold_release_and_capture() {
        let (tx, rx) = channel();
        state().lock().unwrap().tx = Some(tx);
        set_bindings(&[("tw.fast".into(), "Mouse4".into()), ("lib.rec".into(), "Ctrl+Shift+R".into())]);
        let none = Chord::default();
        let ctrl_shift = Chord { ctrl: true, shift: true, ..none };

        handle(MOUSE_BASE + 4, true, none);
        handle(MOUSE_BASE + 4, true, none); // repeat: ignored
        handle(MOUSE_BASE + 4, false, none);
        handle(0x52, true, none); // R without modifiers: no match
        handle(0x52, true, ctrl_shift);
        handle(0x11, false, none); // Ctrl released first
        handle(0x52, false, none);
        let got: Vec<_> = rx.try_iter().collect();
        assert_eq!(
            got,
            vec![
                HotkeyEvent::Pressed { action: "tw.fast".into() },
                HotkeyEvent::Released { action: "tw.fast".into() },
                HotkeyEvent::Pressed { action: "lib.rec".into() },
                HotkeyEvent::Released { action: "lib.rec".into() },
            ]
        );

        capture_next();
        let ctrl = Chord { ctrl: true, ..none };
        handle(0x11, true, ctrl); // modifier alone: keep waiting
        handle(0x70 + 12, true, ctrl);
        assert!(rx.try_iter().next().is_none(), "reported on release, not press");
        handle(0x70 + 12, false, ctrl);
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), vec![HotkeyEvent::Captured { chord: "Ctrl+F13".into() }]);

        // Three keys at once are captured as one chord, whatever order they're let go.
        capture_next();
        for k in [0x41, 0x53, 0x44] {
            handle(k, true, ctrl); // A, S, D
        }
        handle(0x53, false, ctrl);
        handle(0x41, false, ctrl);
        assert!(rx.try_iter().next().is_none());
        handle(0x44, false, ctrl);
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), vec![HotkeyEvent::Captured { chord: "Ctrl+A+D+S".into() }]);

        // Multi-key bindings fire on the last key; single keys still work while
        // something else is held (walking with W), and the bigger chord wins.
        set_bindings(&[("combo".into(), "Ctrl+A+S".into()), ("single".into(), "Ctrl+S".into()), ("f9".into(), "F9".into())]);
        handle(0x57, true, none); // W held
        handle(0x78, true, none); // F9
        handle(0x78, false, none);
        handle(0x57, false, none);
        handle(0x41, true, ctrl);
        handle(0x53, true, ctrl);
        handle(0x53, false, ctrl);
        handle(0x41, false, ctrl);
        handle(0x53, true, ctrl);
        handle(0x53, false, ctrl);
        assert_eq!(
            rx.try_iter().collect::<Vec<_>>(),
            vec![
                HotkeyEvent::Pressed { action: "f9".into() },
                HotkeyEvent::Released { action: "f9".into() },
                HotkeyEvent::Pressed { action: "combo".into() },
                HotkeyEvent::Released { action: "combo".into() },
                HotkeyEvent::Pressed { action: "single".into() },
                HotkeyEvent::Released { action: "single".into() },
            ]
        );
    }

    #[test]
    fn multi_key_chords_parse_in_any_order() {
        assert_eq!(Chord::parse("Ctrl+S+A"), Chord::parse("ctrl+a+s"));
        assert_eq!(Chord::parse("Ctrl+S+A").unwrap().format(), "Ctrl+A+S");
        assert_eq!(Chord::parse("Num+").unwrap().format(), "Num+");
        assert_eq!(Chord::parse("Ctrl+Num+").unwrap().format(), "Ctrl+Num+");
        assert!(Chord::parse("A+B+C+D").is_none(), "at most three keys");
    }
}
