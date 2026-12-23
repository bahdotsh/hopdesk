//! What a phone's touch screen and keyboard do to the device it controls.

use std::sync::{Arc, Mutex};

use hopdesk_core::gate::Gate;
use hopdesk_core::keymap::{is_modifier, kind, named};
use hopdesk_core::wire::{Key, SHIFT};

use crate::lock;

/// What one key frame may carry.
const MOST: usize = 8;

pub struct Touch {
    gate: Arc<Gate>,
    /// The modifier keys that are down.
    held: Mutex<Vec<u16>>,
}

impl Touch {
    pub fn new(gate: Arc<Gate>) -> Touch {
        Touch { gate, held: Mutex::default() }
    }

    /// By this many points of the device's screen.
    pub fn moved(&self, dx: f64, dy: f64) {
        self.gate.moved(0.0, 0.0, dx, dy);
    }

    /// 120 to a notch.
    pub fn scrolled(&self, dx: f64, dy: f64) {
        self.gate.wheel(dx, dy);
    }

    pub fn button(&self, button: u8, down: bool) {
        self.gate.button(button, down, mods(&lock(&self.held)));
    }

    /// A key by its name, for as long as it is held.
    pub fn key(&self, name: &str, down: bool) {
        let Some(usage) = named(name) else { return };
        let mut held = lock(&self.held);
        if is_modifier(usage) {
            held.retain(|u| *u != usage);
            if down {
                held.push(usage);
            }
        }
        self.send(usage, down, mods(&held), "");
    }

    /// What the phone's keyboard typed: one character, or a few that belong
    /// together. With Ctrl or the like held it is a shortcut.
    pub fn text(&self, text: &str) {
        let mods = mods(&lock(&self.held));
        for line in text.split_inclusive('\n') {
            let (line, enter) = match line.strip_suffix('\n') {
                Some(line) => (line, true),
                None => (line, false),
            };
            let chars: Vec<char> = line.chars().filter(|c| !c.is_control()).collect();
            for part in chars.chunks(MOST) {
                let part: String = part.iter().collect();
                let name = if part == " " { "Space".into() } else { part.to_uppercase() };
                let usage = named(&name).unwrap_or(0);
                let part = if mods & SHIFT != 0 { part.to_uppercase() } else { part };
                self.send(usage, true, mods, &part);
                self.send(usage, false, mods, "");
            }
            if enter {
                self.key("Enter", true);
                self.key("Enter", false);
            }
        }
    }

    /// Lets go of the modifiers, as after a shortcut or when control ends.
    pub fn let_go(&self) {
        for usage in std::mem::take(&mut *lock(&self.held)) {
            self.send(usage, false, 0, "");
        }
    }

    fn send(&self, usage: u16, down: bool, mods: u8, char: &str) {
        let char = char.to_owned();
        self.gate.key(Key { usage, down, repeat: false, dead: false, mods, char });
    }
}

fn mods(held: &[u16]) -> u8 {
    held.iter().fold(0, |all, usage| all | kind(*usage))
}
