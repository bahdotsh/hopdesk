//! What keys type, on the layout of the window in front.

use hopdesk_core::keymap::WINDOWS_CODES;
use hopdesk_core::wire::{ALTGR, SHIFT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayout, MapVirtualKeyExW, ToUnicodeEx, HKL, MAPVK_VSC_TO_VK_EX,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

/// Leaves the accent Windows remembers between calls as it is.
const PEEK: u32 = 4;

pub fn layout() -> HKL {
    // SAFETY: plain calls; no window in front gives this thread's layout.
    unsafe {
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), std::ptr::null_mut());
        GetKeyboardLayout(thread)
    }
}

pub fn vk_of(usage: u16) -> Option<u32> {
    let scan = WINDOWS_CODES.code(usage)?;
    // SAFETY: a plain call.
    Some(unsafe { MapVirtualKeyExW(scan.into(), MAPVK_VSC_TO_VK_EX, layout()) })
}

/// The text, and whether this is a dead key. Windows itself remembers an
/// unfinished accent between calls, unless `peek`.
pub fn translate(vk: u32, scan: u32, mods: u8, caps: bool, peek: bool) -> (String, bool) {
    let mut state = [0u8; 256];
    if mods & SHIFT != 0 {
        state[0x10] = 0x80;
    }
    if mods & ALTGR != 0 {
        state[0x11] = 0x80;
        state[0x12] = 0x80;
    }
    if caps {
        state[0x14] = 1;
    }
    let mut out = [0u16; 8];
    let flags = if peek { PEEK } else { 0 };
    // SAFETY: the state and the text have the sizes the call expects.
    let n = unsafe {
        ToUnicodeEx(vk, scan, state.as_ptr(), out.as_mut_ptr(), out.len() as i32, flags, layout())
    };
    if n < 0 {
        return (String::new(), true);
    }
    let text = String::from_utf16_lossy(&out[..(n as usize).min(out.len())]);
    if text.contains(char::is_control) {
        return (String::new(), false);
    }
    (text, false)
}

pub fn typed(usage: u16, shift: bool) -> String {
    let (Some(scan), Some(vk)) = (WINDOWS_CODES.code(usage), vk_of(usage)) else {
        return String::new();
    };
    let mods = if shift { SHIFT } else { 0 };
    translate(vk, u32::from(scan & 0xFF), mods, false, true).0
}
