//! Key cases per pair of systems and layouts.

use std::collections::BTreeSet;

use hopdesk_core::keymap::{
    is_modifier, kind, name_of, named, Here, Out, Translator, LINUX_CODES, MAC_CODES, WINDOWS_CODES,
};
use hopdesk_core::wire::Os::{Linux, Macos, Windows};
use hopdesk_core::wire::{Key, Os, ALT, ALTGR, CTRL, GUI, SHIFT};

const GERMAN: &[(&str, &str)] = &[
    ("Y", "zZ"),
    ("Z", "yY"),
    (";", "öÖ"),
    ("'", "äÄ"),
    ("[", "üÜ"),
    ("2", "2\""),
    ("-", "ß?"),
    ("7", "7/"),
];
const FRENCH: &[(&str, &str)] =
    &[("Q", "aA"), ("A", "qQ"), ("W", "zZ"), ("Z", "wW"), ("1", "&1"), ("2", "é2"), (";", "mM")];
const RUSSIAN: &[(&str, &str)] =
    &[("C", "сС"), ("Z", "яЯ"), ("Y", "нН"), ("Q", "йЙ"), ("X", "чЧ"), ("V", "мМ")];
const DVORAK: &[(&str, &str)] = &[("Q", "'\""), ("X", "qQ"), ("'", "-_")];
const US: &[(&str, &str)] = &[];
const LAYOUTS: [&[(&str, &str)]; 3] = [&[], GERMAN, FRENCH];

fn us(usage: u16, shift: bool) -> String {
    let plain = "abcdefghijklmnopqrstuvwxyz1234567890";
    let shifted = "ABCDEFGHIJKLMNOPQRSTUVWXYZ!@#$%^&*()";
    let from = if shift { shifted } else { plain };
    let c = match (usage, shift) {
        (0x04..=0x27, _) => from.chars().nth(usage as usize - 4),
        (0x2C, _) => Some(' '),
        (0x2D..=0x31, false) => "-=[]\\".chars().nth(usage as usize - 0x2D),
        (0x2D..=0x31, true) => "_+{}|".chars().nth(usage as usize - 0x2D),
        (0x33..=0x38, false) => ";'`,./".chars().nth(usage as usize - 0x33),
        (0x33..=0x38, true) => ":\"~<>?".chars().nth(usage as usize - 0x33),
        _ => None,
    };
    c.map(String::from).unwrap_or_default()
}

fn typed(layout: &[(&str, &str)], usage: u16, shift: bool) -> String {
    let own = layout.iter().find(|(name, _)| named(name) == Some(usage));
    own.map_or_else(|| us(usage, shift), |(_, c)| c.chars().nth(shift as usize).unwrap().into())
}

struct There {
    layout: &'static [(&'static str, &'static str)],
    terminal: bool,
}

impl Here for There {
    fn typed(&self, usage: u16, shift: bool) -> String {
        typed(self.layout, usage, shift)
    }
    fn in_terminal(&self) -> bool {
        self.terminal
    }
}

fn name(usage: u16) -> &'static str {
    name_of(usage).unwrap()
}

fn mod_key(text: &str) -> &'static str {
    match text {
        "ctrl" => "LCtrl",
        "shift" => "LShift",
        "alt" => "LAlt",
        _ => "LGui",
    }
}

/// Types on one layout and keeps what the other device holds.
struct Typist {
    layout: &'static [(&'static str, &'static str)],
    there: There,
    t: Translator,
    mods: u8,
    /// A version that says nothing of what a shortcut's key types.
    old: bool,
    down: BTreeSet<u16>,
    texts: String,
    events: Vec<String>,
    chords: Vec<String>,
}

#[derive(Default)]
struct How {
    repeat: bool,
    dead: bool,
    char: Option<&'static str>,
    altgr: bool,
}

impl Typist {
    fn new(source: Os, target: Os) -> Typist {
        Typist::with(source, target, LAYOUTS[0], LAYOUTS[0], false, true)
    }

    fn with(
        source: Os,
        target: Os,
        layout: &'static [(&'static str, &'static str)],
        there: &'static [(&'static str, &'static str)],
        terminal: bool,
        shortcuts: bool,
    ) -> Typist {
        Typist {
            layout,
            there: There { layout: there, terminal },
            t: Translator::new(source, target, shortcuts),
            mods: 0,
            old: false,
            down: BTreeSet::new(),
            texts: String::new(),
            events: vec![],
            chords: vec![],
        }
    }

    fn take(&mut self, outs: Vec<Out>) {
        for out in outs {
            match out {
                Out::Text(text) => {
                    assert!(!self.down.iter().any(|u| is_modifier(*u) && kind(*u) != SHIFT));
                    self.texts += &text;
                }
                Out::Press { usage, down, repeat } => {
                    if !repeat {
                        assert_ne!(down, self.down.contains(&usage), "pressed twice or never");
                    }
                    if down {
                        self.down.insert(usage);
                    } else {
                        self.down.remove(&usage);
                    }
                    self.events.push(format!("{}{}", if down { '+' } else { '-' }, name(usage)));
                    if down && !is_modifier(usage) {
                        let held = self.down.iter().filter(|u| is_modifier(**u));
                        let mut held: Vec<_> = held.map(|u| name(*u)[1..].to_lowercase()).collect();
                        held.sort();
                        held.push(name(usage).into());
                        self.chords.push(held.join("+"));
                    }
                }
            }
        }
    }

    fn key(&mut self, name: &str, down: bool, how: How) {
        let usage = named(name).unwrap();
        if is_modifier(usage) {
            self.mods = if down { self.mods | kind(usage) } else { self.mods & !kind(usage) };
        }
        let mods = self.mods | if how.altgr { ALTGR } else { 0 };
        let char = match how.char {
            _ if !down => String::new(),
            Some(char) => char.into(),
            None if mods & (CTRL | ALT | GUI) != 0 => {
                if self.old {
                    String::new()
                } else {
                    typed(self.layout, usage, false)
                }
            }
            None => typed(self.layout, usage, mods & SHIFT != 0),
        };
        let key = Key { usage, down, repeat: how.repeat, dead: how.dead, mods, char };
        let outs = self.t.key(&key, &self.there);
        self.take(outs);
    }

    fn press(&mut self, name: &str) {
        self.key(name, true, How::default());
    }

    fn lift(&mut self, name: &str) {
        self.key(name, false, How::default());
    }

    /// Presses a shortcut and lets it all go; returns what arrived.
    fn chord(&mut self, text: &str) -> String {
        let mut mods: Vec<&str> = text.split('+').collect();
        let key = mods.pop().unwrap();
        self.chords.clear();
        for m in &mods {
            self.press(mod_key(m));
        }
        self.press(key);
        self.lift(key);
        for m in mods.iter().rev() {
            self.lift(mod_key(m));
        }
        assert!(self.down.is_empty(), "still held after {text}");
        self.chords.first().cloned().unwrap_or_default()
    }
}

#[test]
fn windows_shortcuts_on_a_mac() {
    for (sent, arrives) in [
        ("ctrl+C", "gui+C"),
        ("ctrl+shift+T", "gui+shift+T"),
        ("ctrl+Y", "gui+shift+Z"),
        ("ctrl+Z", "gui+Z"),
        ("ctrl+Left", "alt+Left"),
        ("ctrl+shift+Right", "alt+shift+Right"),
        ("ctrl+Backspace", "alt+Backspace"),
        ("Home", "gui+Left"),
        ("shift+End", "gui+shift+Right"),
        ("ctrl+Home", "gui+Up"),
        ("alt+F4", "gui+Q"),
        ("ctrl+Tab", "ctrl+Tab"),
        ("ctrl+shift+Tab", "ctrl+shift+Tab"),
        ("alt+Tab", "gui+Tab"),
        ("win+C", "ctrl+C"),
        ("F5", "F5"),
        ("Enter", "Enter"),
        ("shift+Tab", "shift+Tab"),
    ] {
        assert_eq!(Typist::new(Windows, Macos).chord(sent), arrives, "{sent}");
    }
}

#[test]
fn mac_shortcuts_on_windows() {
    for (sent, arrives) in [
        ("cmd+C", "ctrl+C"),
        ("cmd+shift+T", "ctrl+shift+T"),
        ("cmd+shift+Z", "ctrl+Y"),
        ("cmd+Left", "Home"),
        ("cmd+shift+Left", "shift+Home"),
        ("cmd+Down", "ctrl+End"),
        ("alt+Left", "ctrl+Left"),
        ("alt+shift+Right", "ctrl+shift+Right"),
        ("alt+Backspace", "ctrl+Backspace"),
        ("cmd+Tab", "alt+Tab"),
        ("cmd+Q", "alt+F4"),
        ("ctrl+C", "ctrl+C"),
        ("Home", "Home"),
    ] {
        assert_eq!(Typist::new(Macos, Windows).chord(sent), arrives, "{sent}");
    }
    let mut typist = Typist::new(Macos, Windows);
    typist.chord("cmd+Space");
    assert!(typist.events.contains(&"+LGui".to_owned()));
}

#[test]
fn linux_shares_its_shortcuts_with_windows() {
    for (source, target, sent, arrives) in [
        (Linux, Macos, "ctrl+C", "gui+C"),
        (Linux, Macos, "alt+Tab", "gui+Tab"),
        (Linux, Macos, "Home", "gui+Left"),
        (Macos, Linux, "cmd+C", "ctrl+C"),
        (Macos, Linux, "cmd+Q", "alt+F4"),
        (Macos, Linux, "alt+Left", "ctrl+Left"),
        (Macos, Linux, "cmd+shift+Z", "ctrl+shift+Z"),
        (Linux, Windows, "ctrl+C", "ctrl+C"),
        (Linux, Windows, "win+Left", "gui+Left"),
        (Windows, Linux, "ctrl+Y", "ctrl+Y"),
        (Windows, Linux, "alt+Tab", "alt+Tab"),
        (Linux, Linux, "Home", "Home"),
    ] {
        assert_eq!(Typist::new(source, target).chord(sent), arrives, "{sent} to {target:?}");
    }
    let mut typist = Typist::with(Macos, Linux, &[], &[], true, true);
    assert_eq!(typist.chord("cmd+V"), "ctrl+shift+V");
}

#[test]
fn letting_go_of_super_for_text_does_not_open_the_linux_overview() {
    let mut typist = Typist::new(Windows, Linux);
    typist.press("LGui");
    typist.mods = 0;
    typist.press("A");
    assert_eq!(typist.events, ["+LGui", "+LCtrl", "-LCtrl", "-LGui", "+A"]);
}

#[test]
fn terminals_are_the_exception() {
    for (source, target, sent, arrives) in [
        (Windows, Macos, "ctrl+C", "ctrl+C"),
        (Windows, Macos, "ctrl+shift+C", "gui+C"),
        (Windows, Macos, "ctrl+shift+V", "gui+V"),
        (Windows, Macos, "alt+Tab", "gui+Tab"),
        (Windows, Macos, "Home", "Home"),
        (Macos, Windows, "ctrl+C", "ctrl+C"),
        (Macos, Windows, "cmd+C", "ctrl+shift+C"),
        (Macos, Windows, "cmd+V", "ctrl+shift+V"),
    ] {
        let mut typist = Typist::with(source, target, &[], &[], true, true);
        assert_eq!(typist.chord(sent), arrives, "{sent}");
    }
}

#[test]
fn a_shortcut_goes_by_the_letter_not_the_place() {
    for (source, target, a, b, sent, arrives) in [
        // The key a German keyboard has Z on is a US keyboard's Y.
        (Windows, Windows, GERMAN, US, "ctrl+Y", "ctrl+Z"),
        (Windows, Windows, US, GERMAN, "ctrl+Z", "ctrl+Y"),
        (Windows, Windows, GERMAN, GERMAN, "ctrl+Y", "ctrl+Y"),
        (Macos, Macos, FRENCH, US, "cmd+Q", "gui+A"),
        (Windows, Linux, FRENCH, GERMAN, "ctrl+W", "ctrl+Y"),
        // The tables too: undo stays undo, redo becomes the Mac's.
        (Windows, Macos, GERMAN, US, "ctrl+Y", "gui+Z"),
        (Windows, Macos, GERMAN, US, "ctrl+Z", "gui+shift+Z"),
        (Windows, Macos, US, GERMAN, "ctrl+Y", "gui+shift+Y"),
        (Macos, Windows, FRENCH, US, "cmd+A", "alt+F4"),
        (Macos, Windows, FRENCH, US, "cmd+Q", "ctrl+A"),
        // What is not on the other keyboard goes by its place.
        (Windows, Macos, FRENCH, US, "ctrl+1", "gui+1"),
        (Windows, Macos, US, FRENCH, "ctrl+1", "gui+1"),
        (Windows, Macos, RUSSIAN, US, "ctrl+C", "gui+C"),
        (Windows, Macos, US, RUSSIAN, "ctrl+C", "gui+C"),
        (Windows, Macos, GERMAN, RUSSIAN, "ctrl+Y", "gui+Z"),
        (Windows, Macos, RUSSIAN, GERMAN, "ctrl+Z", "gui+Y"),
        (Windows, Macos, RUSSIAN, GERMAN, "ctrl+Y", "gui+shift+Y"),
        // A key that types no letter is not the one the tables mean.
        (Macos, Windows, DVORAK, US, "cmd+Q", "ctrl+'"),
        (Macos, Windows, DVORAK, US, "cmd+X", "alt+F4"),
    ] {
        let mut typist = Typist::with(source, target, a, b, false, true);
        assert_eq!(typist.chord(sent), arrives, "{sent} from {source:?} to {target:?}");
    }
    let mut typist = Typist::with(Windows, Macos, GERMAN, US, false, false);
    assert_eq!(typist.chord("ctrl+Y"), "ctrl+Z", "also with translation off");
}

#[test]
fn an_older_sender_is_still_understood() {
    for (sent, arrives) in [("ctrl+C", "gui+C"), ("ctrl+Y", "gui+shift+Z"), ("Home", "gui+Left")] {
        let mut typist = Typist::with(Windows, Macos, US, GERMAN, false, true);
        typist.old = true;
        assert_eq!(typist.chord(sent), arrives, "{sent}");
    }
}

#[test]
fn nothing_changes_between_two_of_a_kind_or_when_turned_off() {
    for sent in ["ctrl+C", "alt+Tab", "win+Left", "Home"] {
        let same = sent.replace("win", "gui");
        assert_eq!(Typist::new(Windows, Windows).chord(sent), same);
        assert_eq!(Typist::new(Macos, Macos).chord(sent), same);
        assert_eq!(Typist::with(Windows, Macos, &[], &[], false, false).chord(sent), same);
    }
}

#[test]
fn every_layout_pair_types_the_senders_character() {
    for (source, target) in [(Windows, Macos), (Macos, Windows)] {
        for a in LAYOUTS {
            for b in LAYOUTS {
                let mut typist = Typist::with(source, target, a, b, false, true);
                for key in ["Q", "A", "Z", "W", "Y", "1", "2", ";", "-", "Space"] {
                    for shift in [false, true] {
                        if shift {
                            typist.press("LShift");
                        }
                        let (events, texts) = (typist.events.len(), typist.texts.clone());
                        typist.press(key);
                        let want = typed(a, named(key).unwrap(), shift);
                        if typed(b, named(key).unwrap(), shift) == want {
                            // The same key: games and held keys work.
                            assert_eq!(typist.events[events..], [format!("+{key}")]);
                        } else {
                            assert_eq!(typist.texts, texts + &want);
                        }
                        typist.lift(key);
                        if shift {
                            typist.lift("LShift");
                        }
                    }
                }
                assert!(typist.down.is_empty());
            }
        }
    }
}

#[test]
fn a_dead_key_types_nothing_until_it_is_finished() {
    let mut typist = Typist::with(Macos, Windows, FRENCH, &[], false, true);
    typist.key("[", true, How { dead: true, char: Some(""), ..How::default() });
    typist.lift("[");
    typist.key("E", true, How { char: Some("ê"), ..How::default() });
    typist.lift("E");
    assert_eq!(typist.texts, "ê");
    assert!(typist.events.is_empty());
}

#[test]
fn altgr_types_its_character_with_no_alt_held() {
    for (source, target) in [(Windows, Macos), (Macos, Windows)] {
        let mut typist = Typist::with(source, target, GERMAN, &[], false, true);
        typist.press("RAlt");
        typist.mods = 0;
        typist.key("Q", true, How { char: Some("@"), altgr: true, ..How::default() });
        assert_eq!(typist.texts, "@");
        typist.lift("Q");
        typist.lift("RAlt");
        assert!(typist.down.is_empty());
    }
}

#[test]
fn letting_go_of_alt_for_text_does_not_open_a_windows_menu() {
    let mut typist = Typist::new(Macos, Windows);
    typist.press("LAlt");
    typist.mods = 0;
    typist.key("L", true, How { char: Some("@"), altgr: true, ..How::default() });
    assert_eq!(typist.events, ["+LAlt", "+LCtrl", "-LCtrl", "-LAlt"]);
}

#[test]
fn the_app_switcher_stays_open_while_alt_is_held() {
    let mut typist = Typist::new(Windows, Macos);
    typist.press("LAlt");
    for _ in 0..2 {
        typist.press("Tab");
        typist.lift("Tab");
    }
    typist.press("LShift");
    typist.press("Tab");
    typist.lift("Tab");
    typist.lift("LShift");
    assert_eq!(typist.chords, ["gui+Tab", "gui+Tab", "gui+shift+Tab"]);
    assert_eq!(typist.events.iter().filter(|e| *e == "+LGui").count(), 1);
    assert!(!typist.events.contains(&"-LGui".to_owned()));
    typist.lift("LAlt");
    assert!(typist.down.is_empty());
    assert_eq!(typist.chord("alt+C"), "alt+C");
}

#[test]
fn a_borrowed_modifier_goes_back_with_its_key() {
    let mut typist = Typist::new(Windows, Macos);
    typist.press("Home");
    assert_eq!(typist.down.len(), 2);
    typist.lift("Home");
    assert!(typist.down.is_empty());
}

#[test]
fn word_moves_do_not_leave_a_lone_alt_on_windows() {
    let mut typist = Typist::new(Macos, Windows);
    typist.chord("alt+Left");
    assert_eq!(typist.events, ["+LAlt", "+LCtrl", "-LAlt", "+Left", "-Left", "-LCtrl"]);
}

#[test]
fn caps_lock_on_the_sender_types_capitals() {
    let mut typist = Typist::new(Macos, Windows);
    typist.key("A", true, How { char: Some("A"), ..How::default() });
    assert_eq!(typist.texts, "A");
}

#[test]
fn a_repeat_repeats_what_the_press_did() {
    let mut typist = Typist::with(Windows, Macos, GERMAN, &[], false, true);
    for key in ["Backspace", "Y"] {
        typist.press(key);
        typist.key(key, true, How { repeat: true, ..How::default() });
    }
    assert_eq!(typist.events, ["+Backspace", "+Backspace"]);
    assert_eq!(typist.texts, "zz");
}

#[test]
fn a_shift_held_since_before_the_pointer_came_counts() {
    let mut typist = Typist::new(Macos, Windows);
    typist.mods = SHIFT;
    typist.press("Left");
    assert_eq!(typist.chords, ["shift+Left"]);
    typist.lift("Left");
    typist.mods = 0;
    typist.press("Left");
    assert_eq!(typist.chords.last().unwrap(), "Left");
}

#[test]
fn release_all_leaves_nothing_held() {
    let mut typist = Typist::new(Windows, Macos);
    for key in ["LShift", "LCtrl", "X", "Left"] {
        typist.press(key);
    }
    assert!(!typist.down.is_empty());
    let outs = typist.t.release_all();
    typist.take(outs);
    assert!(typist.down.is_empty() && typist.t.release_all().is_empty());
}

#[test]
fn the_number_pad_without_num_lock_moves_on_a_mac() {
    let moves = [
        ("KP7", "Home"),
        ("KP8", "Up"),
        ("KP9", "PageUp"),
        ("KP4", "Left"),
        ("KP6", "Right"),
        ("KP1", "End"),
        ("KP2", "Down"),
        ("KP3", "PageDown"),
        ("KP0", "Insert"),
        ("KP.", "Delete"),
    ];
    for (pad, key) in moves {
        let mut typist = Typist::with(Windows, Macos, &[], &[], true, true);
        typist.key(pad, true, How { char: Some(""), ..How::default() });
        assert_eq!(typist.chords, [key]);
    }
}

#[test]
fn the_key_tables_agree() {
    assert_eq!(MAC_CODES.sizes(), (115, 115));
    assert_eq!(WINDOWS_CODES.sizes(), (129, 129));
    let (codes, usages) = LINUX_CODES.sizes();
    assert_eq!(codes, usages);
    for name in "A B C X Y Z 0 1 8 9 - = [ ] ; ' , . / ` \\ Enter Tab Left F12 RAlt".split(' ') {
        let usage = named(name).unwrap();
        for codes in [&MAC_CODES, &WINDOWS_CODES, &LINUX_CODES] {
            assert!(codes.code(usage).is_some(), "{name}");
        }
    }
}

/// Linux took the numbers of its first 83 keys from the scan codes.
#[test]
fn linux_and_windows_name_the_same_places() {
    for code in (1..=83).filter(|c| *c != 69) {
        assert_eq!(LINUX_CODES.usage(code), WINDOWS_CODES.usage(code), "{code}");
    }
    for usage in 0..0x200 {
        if WINDOWS_CODES.code(usage).is_some() {
            assert!(LINUX_CODES.code(usage).is_some(), "{}", name(usage));
        }
    }
}

#[test]
fn a_phone_sends_characters_and_the_key_for_them_is_found_here() {
    // On this layout the key that is Q elsewhere types an A.
    struct French;
    impl Here for French {
        fn typed(&self, usage: u16, shift: bool) -> String {
            let char = if Some(usage) == named("Q") { "a" } else { "" };
            if shift {
                char.to_uppercase()
            } else {
                char.into()
            }
        }
        fn in_terminal(&self) -> bool {
            false
        }
    }
    let mut t = Translator::new(Os::Android, Os::Macos, true);
    let mut key = |name: &str, down, mods, char: &str| {
        let usage = named(name).unwrap();
        let key = Key { usage, down, repeat: false, dead: false, mods, char: char.into() };
        t.key(&key, &French)
    };
    let press = |name, down| Out::Press { usage: named(name).unwrap(), down, repeat: false };
    // Ctrl stays Ctrl on a Mac too: the phone shows the Mac's own keys.
    assert_eq!(key("LCtrl", true, CTRL, ""), [press("LCtrl", true)]);
    assert_eq!(key("A", true, CTRL, "a"), [press("Q", true)]);
    assert_eq!(key("A", false, CTRL, ""), [press("Q", false)]);
    assert_eq!(key("LCtrl", false, 0, ""), [press("LCtrl", false)]);
    assert_eq!(key("A", true, 0, "a"), [Out::Text("a".into())]);
}
