//! Pure-Rust Windows low-level global keyboard hook (`WH_KEYBOARD_LL`)
//! with key-repeat debounce and Auto Push-to-Talk key sender (`SendInput`).

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Mutex;
use std::thread;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hotkey {
    pub vk: u32,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl Hotkey {
    pub fn display(&self) -> String {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".to_string());
        }
        if self.alt {
            parts.push("Alt".to_string());
        }
        if self.shift {
            parts.push("Shift".to_string());
        }
        parts.push(vk_label(self.vk));
        parts.join("+")
    }
}

pub fn vk_label(vk: u32) -> String {
    match vk {
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        0x30..=0x39 => ((vk as u8) as char).to_string(),
        0x41..=0x5A => ((vk as u8) as char).to_string(),
        0x60..=0x69 => format!("Num {}", vk - 0x60),
        0x6A => "Num *".into(),
        0x6B => "Num +".into(),
        0x6D => "Num -".into(),
        0x6E => "Num .".into(),
        0x6F => "Num /".into(),
        0x14 => "CapsLock".into(),
        0x20 => "Space".into(),
        0x1B => "Esc".into(),
        0x09 => "Tab".into(),
        0x0D => "Enter".into(),
        0x08 => "Backspace".into(),
        0x21 => "PgUp".into(),
        0x22 => "PgDn".into(),
        0x23 => "End".into(),
        0x24 => "Home".into(),
        0x25 => "Left".into(),
        0x26 => "Up".into(),
        0x27 => "Right".into(),
        0x28 => "Down".into(),
        0x2D => "Insert".into(),
        0x2E => "Delete".into(),
        0xBA => ";".into(),
        0xBB => "=".into(),
        0xBC => ",".into(),
        0xBD => "-".into(),
        0xBE => ".".into(),
        0xBF => "/".into(),
        0xC0 => "`".into(),
        0xDB => "[".into(),
        0xDC => "\\".into(),
        0xDD => "]".into(),
        0xDE => "'".into(),
        _ => format!("Key 0x{vk:02X}"),
    }
}

/// Convert an `egui::Key` into a Windows Virtual-Key code as a fallback
/// when binding keys inside the focused app window.
pub fn egui_key_to_vk(key: eframe::egui::Key) -> Option<u32> {
    use eframe::egui::Key;
    let vk = match key {
        Key::A => 0x41, Key::B => 0x42, Key::C => 0x43, Key::D => 0x44, Key::E => 0x45,
        Key::F => 0x46, Key::G => 0x47, Key::H => 0x48, Key::I => 0x49, Key::J => 0x4A,
        Key::K => 0x4B, Key::L => 0x4C, Key::M => 0x4D, Key::N => 0x4E, Key::O => 0x4F,
        Key::P => 0x50, Key::Q => 0x51, Key::R => 0x52, Key::S => 0x53, Key::T => 0x54,
        Key::U => 0x55, Key::V => 0x56, Key::W => 0x57, Key::X => 0x58, Key::Y => 0x59,
        Key::Z => 0x5A,
        Key::Num0 => 0x30, Key::Num1 => 0x31, Key::Num2 => 0x32, Key::Num3 => 0x33,
        Key::Num4 => 0x34, Key::Num5 => 0x35, Key::Num6 => 0x36, Key::Num7 => 0x37,
        Key::Num8 => 0x38, Key::Num9 => 0x39,
        Key::F1 => 0x70, Key::F2 => 0x71, Key::F3 => 0x72, Key::F4 => 0x73,
        Key::F5 => 0x74, Key::F6 => 0x75, Key::F7 => 0x76, Key::F8 => 0x77,
        Key::F9 => 0x78, Key::F10 => 0x79, Key::F11 => 0x7A, Key::F12 => 0x7B,
        Key::Space => 0x20,
        Key::Tab => 0x09,
        Key::Enter => 0x0D,
        Key::Backspace => 0x08,
        Key::Insert => 0x2D,
        Key::Delete => 0x2E,
        Key::Home => 0x24,
        Key::End => 0x23,
        Key::PageUp => 0x21,
        Key::PageDown => 0x22,
        Key::ArrowLeft => 0x25,
        Key::ArrowUp => 0x26,
        Key::ArrowRight => 0x27,
        Key::ArrowDown => 0x28,
        Key::Minus => 0xBD,
        Key::Plus | Key::Equals => 0xBB,
        Key::Backtick => 0xC0,
        Key::OpenBracket => 0xDB,
        Key::CloseBracket => 0xDD,
        Key::Backslash => 0xDC,
        Key::Semicolon => 0xBA,
        Key::Quote => 0xDE,
        Key::Comma => 0xBC,
        Key::Period => 0xBE,
        Key::Slash => 0xBF,
        _ => return None,
    };
    Some(vk)
}

/// Press or release a virtual key for Auto Push-to-Talk synchronization.
#[cfg(windows)]
pub fn send_key_state(vk: u32, down: bool) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
        VIRTUAL_KEY,
    };
    let flags = if down {
        KEYBD_EVENT_FLAGS(0)
    } else {
        KEYEVENTF_KEYUP
    };
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk as u16),
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0x4653_5054, // 'FSPT' marker
            },
        },
    };
    unsafe {
        let _ = SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
    }
}

#[cfg(not(windows))]
pub fn send_key_state(_vk: u32, _down: bool) {}

#[derive(Clone, Debug)]
pub enum HotkeyEvent {
    Pressed(Hotkey),
}

pub struct GlobalHotkeyListener {
    pub rx: Receiver<HotkeyEvent>,
}

#[cfg(windows)]
static HOOK_TX: Mutex<Option<Sender<HotkeyEvent>>> = Mutex::new(None);
#[cfg(windows)]
static HOOK_ACTIVE: AtomicBool = AtomicBool::new(false);
/// Track pressed state of VK 0..255 to ignore OS key-repeat floods.
#[cfg(windows)]
static KEY_DOWN_STATE: [AtomicBool; 256] = [const { AtomicBool::new(false) }; 256];

impl GlobalHotkeyListener {
    pub fn is_active(&self) -> bool {
        #[cfg(windows)]
        {
            HOOK_ACTIVE.load(Ordering::Acquire)
        }
        #[cfg(not(windows))]
        {
            false
        }
    }
}

#[cfg(windows)]
impl GlobalHotkeyListener {
    pub fn start() -> Self {
        let (tx, rx) = mpsc::channel();
        if let Ok(mut slot) = HOOK_TX.lock() {
            *slot = Some(tx);
        }

        thread::Builder::new()
            .name("freesoundpad-hotkeys".into())
            .spawn(|| unsafe {
                use windows::Win32::System::LibraryLoader::GetModuleHandleW;
                use windows::Win32::UI::WindowsAndMessaging::{
                    DispatchMessageW, GetMessageW, SetWindowsHookExW, TranslateMessage,
                    UnhookWindowsHookEx, MSG, WH_KEYBOARD_LL,
                };
                let hmod = GetModuleHandleW(None).ok().map(Into::into);
                let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), hmod, 0);
                let Ok(hhook) = hook else {
                    HOOK_ACTIVE.store(false, Ordering::Release);
                    return;
                };
                HOOK_ACTIVE.store(true, Ordering::Release);
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                HOOK_ACTIVE.store(false, Ordering::Release);
                let _ = UnhookWindowsHookEx(hhook);
            })
            .ok();

        Self { rx }
    }
}

#[cfg(not(windows))]
impl GlobalHotkeyListener {
    pub fn start() -> Self {
        let (_tx, rx) = mpsc::channel();
        Self { rx }
    }
}

#[cfg(windows)]
unsafe extern "system" fn ll_keyboard_proc(
    code: i32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_MENU, VK_RCONTROL,
        VK_RMENU, VK_RSHIFT, VK_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, KBDLLHOOKSTRUCT, LLKHF_INJECTED, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN,
        WM_SYSKEYUP,
    };

    if code >= 0 {
        let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        // Ignore our own synthetic Auto-PTT keystrokes.
        if (kb.flags.0 & LLKHF_INJECTED.0) != 0 && kb.dwExtraInfo == 0x4653_5054 {
            return CallNextHookEx(None, code, wparam, lparam);
        }

        let msg = wparam.0 as u32;
        let vk = kb.vkCode;

        if msg == WM_KEYUP || msg == WM_SYSKEYUP {
            if (vk as usize) < KEY_DOWN_STATE.len() {
                KEY_DOWN_STATE[vk as usize].store(false, Ordering::Relaxed);
            }
        } else if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
            let is_modifier = matches!(
                vk as u16,
                x if x == VK_CONTROL.0
                    || x == VK_LCONTROL.0
                    || x == VK_RCONTROL.0
                    || x == VK_MENU.0
                    || x == VK_LMENU.0
                    || x == VK_RMENU.0
                    || x == VK_SHIFT.0
                    || x == VK_LSHIFT.0
                    || x == VK_RSHIFT.0
            );
            if !is_modifier {
                let already_down = if (vk as usize) < KEY_DOWN_STATE.len() {
                    KEY_DOWN_STATE[vk as usize].swap(true, Ordering::Relaxed)
                } else {
                    false
                };
                if !already_down {
                    let ctrl = (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
                    let alt = (GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0;
                    let shift = (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
                    if let Ok(guard) = HOOK_TX.try_lock() {
                        if let Some(tx) = guard.as_ref() {
                            let _ = tx.send(HotkeyEvent::Pressed(Hotkey {
                                vk,
                                ctrl,
                                alt,
                                shift,
                            }));
                        }
                    }
                }
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_hotkeys_cleanly() {
        let hk = Hotkey {
            vk: 0x70,
            ctrl: true,
            alt: false,
            shift: true,
        };
        assert_eq!(hk.display(), "Ctrl+Shift+F1");
        assert_eq!(egui_key_to_vk(eframe::egui::Key::F5), Some(0x74));
    }
}
