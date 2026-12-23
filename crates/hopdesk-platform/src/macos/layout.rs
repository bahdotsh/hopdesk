//! What each key types on the keyboard layout in use.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use hopdesk_core::keymap::MAC_CODES;

use super::ffi::*;
use crate::lock;

/// 'ISO ', a keyboard with a key left of Z.
const ISO: u32 = 0x4953_4F20;

#[derive(Default)]
struct State {
    /// The layout's own table, as 32-bit words so that it is aligned.
    table: Arc<[u32]>,
    keyboard: u8,
    iso: bool,
    cache: HashMap<(u16, bool), String>,
}

#[derive(Default)]
pub struct KeyboardLayout(Mutex<State>);

/// Text to type, without the control characters some keys give.
pub fn printable(units: &[u16]) -> String {
    let text = String::from_utf16_lossy(units);
    // The private range is what function and arrow keys give.
    let bad = |c: char| c.is_control() || ('\u{F700}'..='\u{F8FF}').contains(&c);
    if text.contains(bad) {
        String::new()
    } else {
        text
    }
}

fn swap(code: u16) -> u16 {
    match code {
        0x32 => 0x0A,
        0x0A => 0x32,
        code => code,
    }
}

impl KeyboardLayout {
    /// Reads the layout in use. Only on the main thread: Text Input Sources
    /// aborts the process anywhere else.
    pub fn refresh(&self) {
        // SAFETY: the source is released once, and the data it lends is copied
        // before that.
        let (table, keyboard, iso) = unsafe {
            let source = Owned(TISCopyCurrentKeyboardLayoutInputSource());
            if source.0.is_null() {
                return;
            }
            let data = TISGetInputSourceProperty(source.0, kTISPropertyUnicodeKeyLayoutData);
            if data.is_null() {
                return;
            }
            let length = CFDataGetLength(data) as usize;
            let bytes = std::slice::from_raw_parts(CFDataGetBytePtr(data), length);
            let words = bytes.chunks(4).map(|c| {
                let mut word = [0; 4];
                word[..c.len()].copy_from_slice(c);
                u32::from_ne_bytes(word)
            });
            let keyboard = LMGetKbdType();
            let iso = KBGetLayoutType(keyboard.into()) == ISO;
            (words.collect::<Arc<[u32]>>(), keyboard, iso)
        };
        let mut state = lock(&self.0);
        if state.table != table || state.keyboard != keyboard {
            *state = State { table, keyboard, iso, cache: HashMap::new() };
        }
    }

    /// The text a key types. `dead` carries an unfinished accent from one call
    /// to the next. `mods` is Carbon's, shifted right by 8.
    pub fn translate(&self, code: u16, mods: u32, dead: &mut u32, repeat: bool) -> String {
        let (table, keyboard) = {
            let state = lock(&self.0);
            (state.table.clone(), state.keyboard)
        };
        if table.is_empty() {
            return String::new();
        }
        let mut text = [0u16; 8];
        let mut length = 0;
        let action = if repeat { 2 } else { 0 };
        // SAFETY: the table is a whole layout as the system gave it, and the
        // other pointers are to live locals of the sizes given.
        let error = unsafe {
            UCKeyTranslate(
                table.as_ptr().cast(),
                code,
                action,
                mods,
                keyboard.into(),
                0,
                dead,
                text.len() as _,
                &mut length,
                text.as_mut_ptr(),
            )
        };
        if error != 0 {
            return String::new();
        }
        printable(&text[..(length as usize).min(text.len())])
    }

    pub fn typed(&self, usage: u16, shift: bool) -> String {
        if let Some(found) = lock(&self.0).cache.get(&(usage, shift)) {
            return found.clone();
        }
        let mut dead = 0;
        let mods = if shift { 2 } else { 0 };
        let mut text = match self.code(usage) {
            Some(code) => self.translate(code, mods, &mut dead, false),
            None => String::new(),
        };
        if dead != 0 {
            text.clear();
        }
        lock(&self.0).cache.insert((usage, shift), text.clone());
        text
    }

    // On a European Mac keyboard the key left of 1 and the key left of Z have
    // each other's codes.

    pub fn code(&self, usage: u16) -> Option<u16> {
        let code = MAC_CODES.code(usage)?;
        Some(if lock(&self.0).iso { swap(code) } else { code })
    }

    pub fn usage(&self, code: u16) -> Option<u16> {
        MAC_CODES.usage(if lock(&self.0).iso { swap(code) } else { code })
    }
}
