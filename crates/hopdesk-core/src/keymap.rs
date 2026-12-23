//! Which physical key is which, and what a shortcut becomes.
//!
//! Keys travel as USB HID usages (page 7), which name a place on the keyboard,
//! not what is printed there.
//!
//! [`Translator`] runs on the device being controlled, because only it knows
//! which app is in front. It turns the sender's keys into this device's:
//!
//! * A key that typed something types the same character here, whatever the two
//!   layouts are: by pressing the same physical key when that gives the same
//!   character, otherwise as text.
//! * A shortcut presses the key that has the same letter here, with the
//!   modifiers this system uses for it: Ctrl+C from Windows is Cmd+C on a Mac.
//!   With no such key, as between Latin and Cyrillic, it goes by the place.
//! * A release undoes what its press did, whatever has changed since.

use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;

use crate::wire::{Key, Os, ALT, ALTGR, CTRL, GUI, SHIFT};

pub const CAPS_LOCK: u16 = 0x39;
pub const ESCAPE: u16 = 0x29;
pub const TAB: u16 = 0x2B;
pub const LEFT_CTRL: u16 = 0xE0;

static NAMES: LazyLock<HashMap<String, u16>> = LazyLock::new(|| {
    let mut names = HashMap::new();
    let mut add = |name: &str, usage: u16| names.insert(name.to_owned(), usage);
    for i in 0..26u16 {
        add(&((b'A' + i as u8) as char).to_string(), 0x04 + i);
    }
    for i in 0..10u16 {
        add(&((i + 1) % 10).to_string(), 0x1E + i);
    }
    for i in 1..=12u16 {
        add(&format!("F{i}"), 0x39 + i);
        add(&format!("F{}", i + 12), 0x67 + i);
    }
    for i in 1..10u16 {
        add(&format!("KP{i}"), 0x58 + i);
    }
    #[rustfmt::skip]
    let rest = [
        ("Enter", 0x28), ("Esc", 0x29), ("Backspace", 0x2A), ("Tab", 0x2B), ("Space", 0x2C),
        ("-", 0x2D), ("=", 0x2E), ("[", 0x2F), ("]", 0x30), ("\\", 0x31), ("NonUS#", 0x32),
        (";", 0x33), ("'", 0x34), ("`", 0x35), (",", 0x36), (".", 0x37), ("/", 0x38),
        ("CapsLock", 0x39), ("PrintScreen", 0x46), ("ScrollLock", 0x47), ("Pause", 0x48),
        ("Insert", 0x49), ("Home", 0x4A), ("PageUp", 0x4B), ("Delete", 0x4C), ("End", 0x4D),
        ("PageDown", 0x4E), ("Right", 0x4F), ("Left", 0x50), ("Down", 0x51), ("Up", 0x52),
        ("NumLock", 0x53), ("KP/", 0x54), ("KP*", 0x55), ("KP-", 0x56), ("KP+", 0x57),
        ("KPEnter", 0x58), ("KP0", 0x62), ("KP.", 0x63), ("NonUS\\", 0x64), ("Menu", 0x65),
        ("KP=", 0x67), ("Ro", 0x87), ("Kana", 0x88), ("Yen", 0x89), ("Henkan", 0x8A),
        ("Muhenkan", 0x8B), ("Lang1", 0x90), ("Lang2", 0x91),
        ("Mute", 0x7F), ("VolumeUp", 0x80), ("VolumeDown", 0x81),
        // Not in the standard's table, but where keyboards that send them on
        // this page put them.
        ("Play", 0xE8), ("Stop", 0xE9), ("Previous", 0xEA), ("Next", 0xEB),
        ("LCtrl", 0xE0), ("LShift", 0xE1), ("LAlt", 0xE2), ("LGui", 0xE3),
        ("RCtrl", 0xE4), ("RShift", 0xE5), ("RAlt", 0xE6), ("RGui", 0xE7),
    ];
    for (name, usage) in rest {
        add(name, usage);
    }
    names
});

/// The usage of a key by its name in this file's tables.
pub fn named(name: &str) -> Option<u16> {
    NAMES.get(name).copied()
}

/// The name of a usage, for tests and messages about settings. Never for a key
/// somebody pressed.
pub fn name_of(usage: u16) -> Option<&'static str> {
    NAMES.iter().find(|(_, u)| **u == usage).map(|(n, _)| n.as_str())
}

/// macOS virtual key codes.
#[rustfmt::skip]
const MAC: &[(u16, &str)] = &[
    (0x00, "A"), (0x01, "S"), (0x02, "D"), (0x03, "F"), (0x04, "H"), (0x05, "G"),
    (0x06, "Z"), (0x07, "X"), (0x08, "C"), (0x09, "V"), (0x0A, "NonUS\\"), (0x0B, "B"),
    (0x0C, "Q"), (0x0D, "W"), (0x0E, "E"), (0x0F, "R"), (0x10, "Y"), (0x11, "T"),
    (0x12, "1"), (0x13, "2"), (0x14, "3"), (0x15, "4"), (0x16, "6"), (0x17, "5"),
    (0x18, "="), (0x19, "9"), (0x1A, "7"), (0x1B, "-"), (0x1C, "8"), (0x1D, "0"),
    (0x1E, "]"), (0x1F, "O"), (0x20, "U"), (0x21, "["), (0x22, "I"), (0x23, "P"),
    (0x24, "Enter"), (0x25, "L"), (0x26, "J"), (0x27, "'"), (0x28, "K"), (0x29, ";"),
    (0x2A, "\\"), (0x2B, ","), (0x2C, "/"), (0x2D, "N"), (0x2E, "M"), (0x2F, "."),
    (0x30, "Tab"), (0x31, "Space"), (0x32, "`"), (0x33, "Backspace"), (0x35, "Esc"),
    (0x36, "RGui"), (0x37, "LGui"), (0x38, "LShift"), (0x39, "CapsLock"),
    (0x3A, "LAlt"), (0x3B, "LCtrl"), (0x3C, "RShift"), (0x3D, "RAlt"),
    (0x3E, "RCtrl"), (0x40, "F17"), (0x41, "KP."), (0x43, "KP*"), (0x45, "KP+"),
    (0x47, "NumLock"), (0x4B, "KP/"), (0x4C, "KPEnter"), (0x4E, "KP-"),
    (0x4F, "F18"), (0x50, "F19"), (0x51, "KP="), (0x52, "KP0"), (0x53, "KP1"),
    (0x54, "KP2"), (0x55, "KP3"), (0x56, "KP4"), (0x57, "KP5"), (0x58, "KP6"),
    (0x59, "KP7"), (0x5A, "F20"), (0x5B, "KP8"), (0x5C, "KP9"), (0x5D, "Yen"),
    (0x5E, "Ro"), (0x60, "F5"), (0x61, "F6"), (0x62, "F7"), (0x63, "F3"),
    (0x64, "F8"), (0x65, "F9"), (0x66, "Lang2"), (0x67, "F11"), (0x68, "Lang1"),
    (0x69, "F13"), (0x6A, "F16"), (0x6B, "F14"), (0x6D, "F10"), (0x6E, "Menu"),
    (0x6F, "F12"), (0x71, "F15"), (0x72, "Insert"), (0x73, "Home"), (0x74, "PageUp"),
    (0x75, "Delete"), (0x76, "F4"), (0x77, "End"), (0x78, "F2"), (0x79, "PageDown"),
    (0x7A, "F1"), (0x7B, "Left"), (0x7C, "Right"), (0x7D, "Down"), (0x7E, "Up"),
];

/// Windows scan codes, set 1. An extended key has 0xE000 added.
#[rustfmt::skip]
const WINDOWS: &[(u16, &str)] = &[
    (0xE010, "Previous"), (0xE019, "Next"), (0xE020, "Mute"), (0xE022, "Play"),
    (0xE024, "Stop"), (0xE02E, "VolumeDown"), (0xE030, "VolumeUp"),
    (0x01, "Esc"), (0x02, "1"), (0x03, "2"), (0x04, "3"), (0x05, "4"), (0x06, "5"),
    (0x07, "6"), (0x08, "7"), (0x09, "8"), (0x0A, "9"), (0x0B, "0"),
    (0x0C, "-"), (0x0D, "="), (0x0E, "Backspace"), (0x0F, "Tab"),
    (0x10, "Q"), (0x11, "W"), (0x12, "E"), (0x13, "R"), (0x14, "T"), (0x15, "Y"),
    (0x16, "U"), (0x17, "I"), (0x18, "O"), (0x19, "P"),
    (0x1A, "["), (0x1B, "]"), (0x1C, "Enter"), (0x1D, "LCtrl"),
    (0x1E, "A"), (0x1F, "S"), (0x20, "D"), (0x21, "F"), (0x22, "G"), (0x23, "H"),
    (0x24, "J"), (0x25, "K"), (0x26, "L"),
    (0x27, ";"), (0x28, "'"), (0x29, "`"), (0x2A, "LShift"), (0x2B, "\\"),
    (0x2C, "Z"), (0x2D, "X"), (0x2E, "C"), (0x2F, "V"), (0x30, "B"), (0x31, "N"), (0x32, "M"),
    (0x33, ","), (0x34, "."), (0x35, "/"), (0x36, "RShift"), (0x37, "KP*"),
    (0x38, "LAlt"), (0x39, "Space"), (0x3A, "CapsLock"),
    (0x3B, "F1"), (0x3C, "F2"), (0x3D, "F3"), (0x3E, "F4"), (0x3F, "F5"),
    (0x40, "F6"), (0x41, "F7"), (0x42, "F8"), (0x43, "F9"), (0x44, "F10"),
    (0x45, "Pause"), (0x46, "ScrollLock"), (0x47, "KP7"), (0x48, "KP8"),
    (0x49, "KP9"), (0x4A, "KP-"), (0x4B, "KP4"), (0x4C, "KP5"), (0x4D, "KP6"),
    (0x4E, "KP+"), (0x4F, "KP1"), (0x50, "KP2"), (0x51, "KP3"), (0x52, "KP0"),
    (0x53, "KP."), (0x56, "NonUS\\"), (0x57, "F11"), (0x58, "F12"),
    (0x64, "F13"), (0x65, "F14"), (0x66, "F15"), (0x67, "F16"), (0x68, "F17"),
    (0x69, "F18"), (0x6A, "F19"), (0x6B, "F20"), (0x6C, "F21"), (0x6D, "F22"),
    (0x6E, "F23"), (0x76, "F24"),
    (0x70, "Kana"), (0x73, "Ro"), (0x79, "Henkan"), (0x7B, "Muhenkan"), (0x7D, "Yen"),
    (0xE01C, "KPEnter"), (0xE01D, "RCtrl"), (0xE035, "KP/"), (0xE037, "PrintScreen"),
    (0xE038, "RAlt"), (0xE045, "NumLock"), (0xE047, "Home"), (0xE048, "Up"),
    (0xE049, "PageUp"), (0xE04B, "Left"), (0xE04D, "Right"), (0xE04F, "End"),
    (0xE050, "Down"), (0xE051, "PageDown"), (0xE052, "Insert"), (0xE053, "Delete"),
    (0xE05B, "LGui"), (0xE05C, "RGui"), (0xE05D, "Menu"),
];

/// Linux key codes, from linux/input-event-codes.h. X11 adds 8 to each.
#[rustfmt::skip]
const LINUX: &[(u16, &str)] = &[
    (1, "Esc"), (2, "1"), (3, "2"), (4, "3"), (5, "4"), (6, "5"), (7, "6"), (8, "7"),
    (9, "8"), (10, "9"), (11, "0"), (12, "-"), (13, "="), (14, "Backspace"), (15, "Tab"),
    (16, "Q"), (17, "W"), (18, "E"), (19, "R"), (20, "T"), (21, "Y"), (22, "U"), (23, "I"),
    (24, "O"), (25, "P"), (26, "["), (27, "]"), (28, "Enter"), (29, "LCtrl"),
    (30, "A"), (31, "S"), (32, "D"), (33, "F"), (34, "G"), (35, "H"), (36, "J"), (37, "K"),
    (38, "L"), (39, ";"), (40, "'"), (41, "`"), (42, "LShift"), (43, "\\"),
    (44, "Z"), (45, "X"), (46, "C"), (47, "V"), (48, "B"), (49, "N"), (50, "M"),
    (51, ","), (52, "."), (53, "/"), (54, "RShift"), (55, "KP*"), (56, "LAlt"),
    (57, "Space"), (58, "CapsLock"), (59, "F1"), (60, "F2"), (61, "F3"), (62, "F4"),
    (63, "F5"), (64, "F6"), (65, "F7"), (66, "F8"), (67, "F9"), (68, "F10"),
    (69, "NumLock"), (70, "ScrollLock"), (71, "KP7"), (72, "KP8"), (73, "KP9"), (74, "KP-"),
    (75, "KP4"), (76, "KP5"), (77, "KP6"), (78, "KP+"), (79, "KP1"), (80, "KP2"),
    (81, "KP3"), (82, "KP0"), (83, "KP."), (86, "NonUS\\"), (87, "F11"), (88, "F12"),
    (89, "Ro"), (92, "Henkan"), (93, "Kana"), (94, "Muhenkan"), (96, "KPEnter"),
    (97, "RCtrl"), (98, "KP/"), (99, "PrintScreen"), (100, "RAlt"), (102, "Home"),
    (103, "Up"), (104, "PageUp"), (105, "Left"), (106, "Right"), (107, "End"),
    (108, "Down"), (109, "PageDown"), (110, "Insert"), (111, "Delete"), (113, "Mute"),
    (114, "VolumeDown"), (115, "VolumeUp"), (117, "KP="), (119, "Pause"), (122, "Lang1"),
    (123, "Lang2"), (124, "Yen"), (125, "LGui"), (126, "RGui"), (127, "Menu"),
    (163, "Next"), (164, "Play"), (165, "Previous"), (166, "Stop"),
    (183, "F13"), (184, "F14"), (185, "F15"), (186, "F16"), (187, "F17"), (188, "F18"),
    (189, "F19"), (190, "F20"), (191, "F21"), (192, "F22"), (193, "F23"), (194, "F24"),
];

/// One system's key codes and the usages they stand for, both ways.
pub struct Codes {
    usages: HashMap<u16, u16>,
    codes: HashMap<u16, u16>,
}

impl Codes {
    fn new(rows: &[(u16, &str)]) -> Codes {
        let rows: Vec<(u16, u16)> =
            rows.iter().filter_map(|(code, name)| Some((*code, named(name)?))).collect();
        Codes {
            usages: rows.iter().copied().collect(),
            codes: rows.iter().map(|(code, usage)| (*usage, *code)).collect(),
        }
    }

    pub fn usage(&self, code: u16) -> Option<u16> {
        self.usages.get(&code).copied()
    }

    pub fn code(&self, usage: u16) -> Option<u16> {
        self.codes.get(&usage).copied()
    }

    /// Every code, lowest first.
    pub fn all(&self) -> Vec<u16> {
        let mut codes: Vec<u16> = self.usages.keys().copied().collect();
        codes.sort_unstable();
        codes
    }

    /// How many codes and how many usages: equal when neither side repeats.
    pub fn sizes(&self) -> (usize, usize) {
        (self.usages.len(), self.codes.len())
    }
}

pub static MAC_CODES: LazyLock<Codes> = LazyLock::new(|| Codes::new(MAC));
pub static WINDOWS_CODES: LazyLock<Codes> = LazyLock::new(|| Codes::new(WINDOWS));
pub static LINUX_CODES: LazyLock<Codes> = LazyLock::new(|| Codes::new(LINUX));

pub fn is_modifier(usage: u16) -> bool {
    (0xE0..=0xE7).contains(&usage)
}

/// In the order of usages 0xE0 to 0xE3.
const KINDS: [u8; 4] = [CTRL, SHIFT, ALT, GUI];

/// The modifier bit of a modifier key.
pub fn kind(usage: u16) -> u8 {
    KINDS[(usage & 3) as usize]
}

type Combo = (u8, u16);
type Table = HashMap<Combo, Combo>;

/// `ctrl+shift+Z` as modifier bits and a usage.
pub fn combo(text: &str) -> Option<Combo> {
    let mut parts: Vec<&str> = text.split('+').collect();
    let key = named(parts.pop()?)?;
    let mut mods = 0;
    for part in parts {
        mods |= match part {
            "ctrl" => CTRL,
            "shift" => SHIFT,
            "alt" => ALT,
            "cmd" | "win" => GUI,
            _ => return None,
        };
    }
    Some((mods, key))
}

fn table(rows: &[&[(&str, &str)]]) -> Table {
    rows.iter().copied().flatten().filter_map(|(a, b)| Some((combo(a)?, combo(b)?))).collect()
}

// Linux and Windows are both a PC here: they share their shortcuts.
//
// A shortcut not listed only has its modifiers changed. Shift is carried over
// unless the row names it.
const PC_TO_MAC: &[(&str, &str)] = &[
    ("alt+Tab", "cmd+Tab"),
    ("ctrl+Tab", "ctrl+Tab"),
    ("alt+F4", "cmd+Q"),
    ("ctrl+F4", "cmd+W"),
    ("ctrl+Y", "cmd+shift+Z"),
    ("ctrl+Left", "alt+Left"),
    ("ctrl+Right", "alt+Right"),
    ("ctrl+Backspace", "alt+Backspace"),
    ("ctrl+Delete", "alt+Delete"),
    ("ctrl+Home", "cmd+Up"),
    ("ctrl+End", "cmd+Down"),
    ("Home", "cmd+Left"),
    ("End", "cmd+Right"),
    ("alt+Left", "cmd+Left"),
    ("alt+Right", "cmd+Right"),
];
const PC_TO_MAC_TERMINAL: &[(&str, &str)] = &[
    ("alt+Tab", "cmd+Tab"),
    ("alt+F4", "cmd+Q"),
    ("ctrl+shift+C", "cmd+C"),
    ("ctrl+shift+V", "cmd+V"),
];
const MAC_TO_PC: &[(&str, &str)] = &[
    ("cmd+Tab", "alt+Tab"),
    ("cmd+Q", "alt+F4"),
    ("cmd+Space", "LGui"),
    ("cmd+shift+Z", "ctrl+Y"),
    ("cmd+Left", "Home"),
    ("cmd+Right", "End"),
    ("cmd+Up", "ctrl+Home"),
    ("cmd+Down", "ctrl+End"),
    ("alt+Left", "ctrl+Left"),
    ("alt+Right", "ctrl+Right"),
    ("alt+Backspace", "ctrl+Backspace"),
    ("alt+Delete", "ctrl+Delete"),
];
const MAC_TO_PC_TERMINAL: &[(&str, &str)] = &[("cmd+C", "ctrl+shift+C"), ("cmd+V", "ctrl+shift+V")];

/// Where Linux differs. A later row wins.
const MAC_TO_LINUX: &[(&str, &str)] = &[("cmd+shift+Z", "ctrl+shift+Z")];

struct Tables {
    to_mac: Table,
    to_mac_terminal: Table,
    to_pc: Table,
    to_pc_terminal: Table,
    to_linux: Table,
    to_linux_terminal: Table,
}

static TABLES: LazyLock<Tables> = LazyLock::new(|| Tables {
    to_mac: table(&[PC_TO_MAC]),
    to_mac_terminal: table(&[PC_TO_MAC_TERMINAL]),
    to_pc: table(&[MAC_TO_PC]),
    to_pc_terminal: table(&[MAC_TO_PC, MAC_TO_PC_TERMINAL]),
    to_linux: table(&[MAC_TO_PC, MAC_TO_LINUX]),
    to_linux_terminal: table(&[MAC_TO_PC, MAC_TO_LINUX, MAC_TO_PC_TERMINAL]),
});

/// The number pad with Num Lock off. A Mac's pad has no such state.
fn pad_move(usage: u16) -> u16 {
    match usage {
        0x59 => 0x4D, // 1 End
        0x5A => 0x51, // 2 Down
        0x5B => 0x4E, // 3 PageDown
        0x5C => 0x50, // 4 Left
        0x5E => 0x4F, // 6 Right
        0x5F => 0x4A, // 7 Home
        0x60 => 0x52, // 8 Up
        0x61 => 0x4B, // 9 PageUp
        0x62 => 0x49, // 0 Insert
        0x63 => 0x4C, // . Delete
        other => other,
    }
}

/// Apps where Ctrl+C is not a copy: macOS bundle ids, Windows programs, and
/// Linux app ids or window classes.
const TERMINALS: &[&str] = &[
    "com.apple.terminal",
    "com.googlecode.iterm2",
    "com.mitchellh.ghostty",
    "net.kovidgoyal.kitty",
    "org.alacritty",
    "io.alacritty",
    "com.github.wez.wezterm",
    "dev.warp.warp-stable",
    "co.zeit.hyper",
    "windowsterminal.exe",
    "conhost.exe",
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
    "wezterm-gui.exe",
    "alacritty.exe",
    "mintty.exe",
    "putty.exe",
    "org.gnome.terminal",
    "gnome-terminal-server",
    "org.gnome.console",
    "org.gnome.ptyxis",
    "org.kde.konsole",
    "konsole",
    "kitty",
    "alacritty",
    "foot",
    "xterm",
    "uxterm",
    "urxvt",
    "xfce4-terminal",
    "mate-terminal",
    "lxterminal",
    "qterminal",
    "tilix",
    "com.gexperts.tilix",
    "terminator",
    "org.wezfurlong.wezterm",
];

pub fn is_terminal(app: &str, more: &[String]) -> bool {
    let app = app.to_lowercase();
    TERMINALS.contains(&app.as_str()) || more.iter().any(|m| m.to_lowercase() == app)
}

const LETTERS: std::ops::RangeInclusive<u16> = 0x04..=0x1D;

/// The letter on a key of the US layout, which the tables above go by.
fn letter_at(usage: u16) -> Option<String> {
    let at = LETTERS.contains(&usage).then(|| (usage - LETTERS.start()) as u8)?;
    Some(char::from(b'a' + at).into())
}

/// The key of the US layout with this letter.
fn key_of(letter: &str) -> Option<u16> {
    LETTERS.into_iter().find(|usage| letter_at(*usage).as_deref() == Some(letter))
}

/// The key to look for in the tables when `usage` types `char` on the sender.
/// `None` when the tables' letter there is not what the user pressed.
fn meant(usage: u16, char: &str) -> Option<u16> {
    // A Cyrillic or Greek keyboard has the Latin letters at the US places.
    let by_place = char.is_empty() || !char.is_ascii() || !LETTERS.contains(&usage);
    key_of(char).or(by_place.then_some(usage))
}

/// The key that types `char` here. Without one, the key with the Latin letter
/// that stands for it, and else the same place.
fn key_here(usage: u16, char: &str, here: &dyn Here) -> u16 {
    if char.is_empty() {
        return usage;
    }
    let find = |char: &str| {
        let types = |u: &u16| here.typed(*u, false) == char;
        Some(usage).filter(types).or_else(|| PRINTED.into_iter().find(types))
    };
    let place = key_of(char).unwrap_or(usage);
    let latin = || letter_at(place).filter(|_| !char.is_ascii());
    find(char).or_else(|| find(&latin()?)).unwrap_or(place)
}

/// The keys that type something, apart from the number pad.
pub const PRINTED: std::ops::RangeInclusive<u16> = 0x04..=0x38;

/// What to do on this device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Out {
    Press { usage: u16, down: bool, repeat: bool },
    Text(String),
}

fn press(usage: u16, down: bool) -> Out {
    Out::Press { usage, down, repeat: false }
}

/// What the translator asks this device while a key is on its way.
pub trait Here {
    /// What a physical key types on the layout in use, or an empty string.
    fn typed(&self, usage: u16, shift: bool) -> String;
    fn in_terminal(&self) -> bool;
}

/// What a held key of the sender did here.
enum Did {
    Nothing,
    Press(u16),
    Text(String),
}

/// What one sender holds, and what this device holds because of it.
pub struct Translator {
    /// Source and target, unless shortcuts are left alone.
    pair: Option<(Os, Os)>,
    target: Os,
    source_mods: BTreeSet<u16>,
    target_mods: BTreeSet<u16>,
    held: Vec<(u16, Did)>,
    /// Alt+Tab holds Cmd until Alt goes, or the app switcher would close.
    instead: Vec<(u8, u8)>,
}

impl Translator {
    pub fn new(source: Os, target: Os, shortcuts: bool) -> Translator {
        Translator {
            // A phone shows the keys of the device it controls.
            pair: (shortcuts && !source.is_phone()).then_some((source, target)),
            target,
            source_mods: BTreeSet::new(),
            target_mods: BTreeSet::new(),
            held: Vec::new(),
            instead: Vec::new(),
        }
    }

    pub fn key(&mut self, key: &Key, here: &dyn Here) -> Vec<Out> {
        if is_modifier(key.usage) {
            return self.modifier(key.usage, key.down, here);
        }
        if !key.down {
            return self.let_go(key.usage, here);
        }
        let held = self.held.iter().find(|(usage, _)| *usage == key.usage).map(|(_, did)| did);
        let mut out = Vec::new();
        match held {
            Some(did) if key.repeat => {
                return match did {
                    Did::Press(usage) => {
                        vec![Out::Press { usage: *usage, down: true, repeat: true }]
                    }
                    Did::Text(text) => vec![Out::Text(text.clone())],
                    Did::Nothing => vec![],
                }
            }
            Some(_) => out = self.let_go(key.usage, here), // its release never came
            None => {}
        }
        self.reconcile(key.mods);
        self.press(key, here, &mut out);
        out
    }

    /// Holds the sender's modifiers for a click: Shift+click, Ctrl+drag.
    pub fn pointer_mods(&mut self, mods: u8, here: &dyn Here) -> Vec<Out> {
        self.reconcile(mods);
        let want = self.base(here);
        self.hold(want, false)
    }

    pub fn release_all(&mut self) -> Vec<Out> {
        let mut out = Vec::new();
        for (_, did) in self.held.drain(..) {
            if let Did::Press(usage) = did {
                out.push(press(usage, false));
            }
        }
        out.extend(self.target_mods.iter().map(|u| press(*u, false)));
        self.source_mods.clear();
        self.target_mods.clear();
        self.instead.clear();
        out
    }

    fn let_go(&mut self, usage: u16, here: &dyn Here) -> Vec<Out> {
        let Some(at) = self.held.iter().position(|(u, _)| *u == usage) else { return vec![] };
        let Did::Press(did) = self.held.remove(at).1 else { return vec![] };
        // A shortcut may have borrowed modifiers the sender does not hold (Home
        // is Cmd+Left). Ones it put down are not picked up again: Alt going
        // down and up by itself opens a menu on Windows.
        let base = self.base(here);
        let want = self.target_mods.intersection(&base).copied().collect();
        let mut out = vec![press(did, false)];
        out.extend(self.hold(want, false));
        out
    }

    // -- modifiers ----------------------------------------------------------

    fn modifier(&mut self, usage: u16, down: bool, here: &dyn Here) -> Vec<Out> {
        if down {
            self.source_mods.insert(usage);
        } else {
            self.source_mods.remove(&usage);
            if !self.source_mods.iter().any(|u| kind(*u) == kind(usage)) {
                self.instead.retain(|(bit, _)| *bit != kind(usage));
            }
        }
        let want = self.base(here);
        self.hold(want, true)
    }

    /// Takes the sender's word for what it holds. A modifier pressed before
    /// the pointer came here was never sent as a key.
    fn reconcile(&mut self, mods: u8) {
        let mods = if mods & ALTGR != 0 { mods | ALT } else { mods };
        for usage in 0xE0..0xE4 {
            let bit = kind(usage);
            if mods & bit == 0 {
                self.source_mods.retain(|u| kind(*u) != bit);
                self.instead.retain(|(b, _)| *b != bit);
            } else if !self.source_mods.iter().any(|u| kind(*u) == bit) {
                self.source_mods.insert(usage);
            }
        }
    }

    fn map(&self, bit: u8, here: &dyn Here) -> u8 {
        if let Some((_, instead)) = self.instead.iter().find(|(b, _)| *b == bit) {
            return *instead;
        }
        match (self.pair.map(|(from, to)| (from.uses_cmd(), to.uses_cmd())), bit) {
            (Some((false, true)), CTRL) if !here.in_terminal() => GUI,
            (Some((false, true)), GUI) => CTRL,
            (Some((true, false)), GUI) => CTRL,
            _ => bit,
        }
    }

    fn base(&self, here: &dyn Here) -> BTreeSet<u16> {
        self.source_mods
            .iter()
            .map(|usage| {
                let mut side = usage & 4;
                if !self.target.uses_cmd() && self.pair.is_some() && kind(*usage) == ALT {
                    side = 0; // a right Alt can be AltGr there
                }
                let bit = self.map(kind(*usage), here);
                0xE0 + side + KINDS.iter().position(|k| *k == bit).unwrap_or(0) as u16
            })
            .collect()
    }

    /// Changes what is held here into `want`. Presses go first: Windows opens
    /// a menu when Alt goes up with nothing pressed since it went down, and
    /// GNOME its overview for Super. When
    /// we let go of Alt or Win and the user did not (`asked`), a tap of Ctrl
    /// does that job.
    fn hold(&mut self, want: BTreeSet<u16>, asked: bool) -> Vec<Out> {
        let have = &self.target_mods;
        let mut out: Vec<Out> = want.difference(have).map(|u| press(*u, true)).collect();
        let up: Vec<u16> = have.difference(&want).copied().collect();
        let opens_a_menu = up.iter().any(|u| kind(*u) & (ALT | GUI) != 0);
        if !self.target.uses_cmd()
            && !asked
            && out.is_empty()
            && opens_a_menu
            && !have.contains(&LEFT_CTRL)
        {
            out.extend([press(LEFT_CTRL, true), press(LEFT_CTRL, false)]);
        }
        out.extend(up.into_iter().map(|u| press(u, false)));
        self.target_mods = want;
        out
    }

    /// Holds exactly these modifiers, keeping the side of one already held.
    fn hold_bits(&mut self, bits: u8) -> Vec<Out> {
        let mut want: BTreeSet<u16> =
            self.target_mods.iter().copied().filter(|u| kind(*u) & bits != 0).collect();
        for usage in 0xE0..0xE4 {
            if kind(usage) & bits != 0 && !want.iter().any(|u| kind(*u) == kind(usage)) {
                want.insert(usage);
            }
        }
        self.hold(want, false)
    }

    // -- other keys ---------------------------------------------------------

    fn press(&mut self, key: &Key, here: &dyn Here, out: &mut Vec<Out>) {
        let (mut usage, mods) = (key.usage, key.mods);
        if key.dead {
            self.held.push((usage, Did::Nothing)); // the next key brings the character
            return;
        }
        if !key.char.is_empty() && mods & (CTRL | ALT | GUI) == 0 {
            let shift = mods & SHIFT != 0;
            out.extend(self.hold_bits(mods & SHIFT));
            if mods & ALTGR == 0 && here.typed(usage, shift) == key.char {
                self.held.push((usage, Did::Press(usage)));
                out.push(press(usage, true));
            } else {
                self.held.push((usage, Did::Text(key.char.clone())));
                out.push(Out::Text(key.char.clone()));
            }
            return;
        }
        if self.pair.is_some_and(|(from, to)| !from.uses_cmd() && to.uses_cmd())
            && key.char.is_empty()
        {
            usage = pad_move(usage);
        }
        let held = mods & (CTRL | SHIFT | ALT | GUI);
        let char = key.char.to_lowercase();
        let known = meant(usage, &char).and_then(|usage| self.shortcut(held, usage, here));
        match known {
            None => {
                usage = key_here(usage, &char, here);
                let base = self.base(here);
                out.extend(self.hold(base, false));
            }
            Some((bits, to)) => {
                usage = match char.is_empty() {
                    true => to,
                    false => key_here(to, &letter_at(to).unwrap_or_default(), here),
                };
                if usage == TAB && held & CTRL == 0 {
                    self.instead.retain(|(bit, _)| *bit != held & !SHIFT);
                    self.instead.push((held & !SHIFT, bits & !SHIFT));
                    let base = self.base(here);
                    out.extend(self.hold(base, false));
                } else {
                    out.extend(self.hold_bits(bits));
                }
            }
        }
        self.held.push((key.usage, Did::Press(usage)));
        out.push(press(usage, true));
    }

    fn shortcut(&self, mods: u8, usage: u16, here: &dyn Here) -> Option<Combo> {
        let table = match (self.pair?, here.in_terminal()) {
            ((Os::Windows | Os::Linux, Os::Macos), false) => &TABLES.to_mac,
            ((Os::Windows | Os::Linux, Os::Macos), true) => &TABLES.to_mac_terminal,
            ((Os::Macos, Os::Windows), false) => &TABLES.to_pc,
            ((Os::Macos, Os::Windows), true) => &TABLES.to_pc_terminal,
            ((Os::Macos, Os::Linux), false) => &TABLES.to_linux,
            ((Os::Macos, Os::Linux), true) => &TABLES.to_linux_terminal,
            _ => return None,
        };
        if let Some(found) = table.get(&(mods, usage)) {
            return Some(*found);
        }
        let (bits, to) = table.get(&(mods & !SHIFT, usage)).filter(|_| mods & SHIFT != 0)?;
        Some((bits | SHIFT, *to))
    }
}
