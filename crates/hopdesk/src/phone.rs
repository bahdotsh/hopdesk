//! What a phone's touch screen and keyboard do to the device it controls, and
//! how its app and hopdesk hand files to each other.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use hopdesk_core::gate::Gate;
use hopdesk_core::keymap::{is_modifier, kind, named};
use hopdesk_core::wire::{Key, Way, SHIFT};

use crate::lock;

/// What one key frame may carry.
const MOST: usize = 8;

/// What lies in a folder, but not deeper. None when it is empty or gone.
pub fn within(folder: &Path) -> Option<Vec<PathBuf>> {
    let all: std::io::Result<Vec<_>> =
        std::fs::read_dir(folder).ok()?.map(|e| e.map(|e| e.path())).collect();
    let mut all = all.ok().filter(|all| !all.is_empty())?;
    all.sort();
    Some(all)
}

/// The folder that the app may take over with these files in it: one of those
/// in `received`, where each copy that comes has its own.
pub fn folder_of<'a>(files: &'a [PathBuf], received: &Path) -> Option<&'a Path> {
    let folder = files.first()?.parent()?;
    let own = folder.parent() == Some(received) && folder.file_name().is_some();
    (own && files.iter().all(|file| file.parent() == Some(folder))).then_some(folder)
}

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

    /// Three fingers went this way.
    pub fn swiped(&self, way: Way) {
        self.gate.swipe(way);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_gives_what_lies_in_it() {
        let place = tempfile::tempdir().unwrap();
        assert_eq!(within(place.path()), None);
        assert_eq!(within(&place.path().join("gone")), None);
        std::fs::create_dir(place.path().join("b")).unwrap();
        std::fs::write(place.path().join("b/deep.txt"), "").unwrap();
        std::fs::write(place.path().join("a.txt"), "").unwrap();
        let all = ["a.txt", "b"].map(|name| place.path().join(name));
        assert_eq!(within(place.path()), Some(all.to_vec()));
    }

    #[test]
    fn only_a_folder_of_received_files_is_handed_over() {
        let received = Path::new("root/received");
        let of = |files: &[&str]| {
            let files: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
            folder_of(&files, received).map(Path::to_owned)
        };
        let own = Some(received.join("7"));
        assert_eq!(of(&["root/received/7/a.txt", "root/received/7/photos"]), own);
        assert_eq!(of(&[]), None);
        assert_eq!(of(&["root/received/a.txt"]), None);
        assert_eq!(of(&["root/received/../a.txt"]), None);
        assert_eq!(of(&["home/photos/a.txt"]), None);
        assert_eq!(of(&["root/received/7/a.txt", "root/received/8/b.txt"]), None);
    }
}
