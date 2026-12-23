//! What keys type, by the layout the desktop uses.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::sync::{Arc, Mutex};

use hopdesk_core::gate::Gate;
use hopdesk_core::keymap::{is_modifier, kind, named, LINUX_CODES};
use hopdesk_core::wire::{Key, ALT, ALTGR, CTRL, GUI};
use xkbcommon::xkb::{self, compose, Keycode, Keysym};

use crate::lock;

/// An X11 or xkb key code is the kernel's and this.
pub const XKB_OFFSET: u32 = 8;

struct Layout {
    keymap: xkb::Keymap,
    state: xkb::State,
    /// Which of the user's layouts is in use.
    group: u32,
    compose: Option<compose::State>,
    /// What dead keys do to the key after them.
    table: Option<compose::Table>,
}

/// The layout, shared by the thread that reads keys and those that ask.
#[derive(Default)]
pub struct Keys(Mutex<Option<Layout>>);

// SAFETY: the library counts references without locking, so everything that
// shares a count (the keymap, its state, their context) stays in one `Layout`,
// which only the holder of the mutex touches. No reference leaves this file.
unsafe impl Send for Keys {}
// SAFETY: as above.
unsafe impl Sync for Keys {}

/// How to type a character: the key, and whether Shift and AltGr are held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stroke {
    pub code: u16,
    pub shift: bool,
    pub altgr: bool,
}

const SHIFTS: [u16; 2] = [42, 54];
const RIGHT_ALT: u16 = 100;

impl Stroke {
    /// The key events that type it while `held` is down, and leave that so.
    pub fn events(self, held: &BTreeSet<u16>) -> Vec<(u16, bool)> {
        let mut around = Vec::new();
        let shifts: Vec<u16> = SHIFTS.into_iter().filter(|s| held.contains(s)).collect();
        if self.shift && shifts.is_empty() {
            around.push((SHIFTS[0], true));
        } else if !self.shift {
            around.extend(shifts.into_iter().map(|s| (s, false)));
        }
        if self.altgr != held.contains(&RIGHT_ALT) {
            around.push((RIGHT_ALT, self.altgr));
        }
        let back: Vec<_> = around.iter().rev().map(|(code, down)| (*code, !down)).collect();
        let key = [(self.code, true), (self.code, false)];
        around.into_iter().chain(key).chain(back).collect()
    }
}

fn locale() -> OsString {
    let set = ["LC_ALL", "LC_CTYPE", "LANG"].into_iter().filter_map(std::env::var_os);
    set.into_iter().find(|v| !v.is_empty()).unwrap_or_else(|| "C.UTF-8".into())
}

fn text_of(sym: Keysym) -> Option<String> {
    let text = xkb::keysym_to_utf8(sym);
    let text = text.trim_end_matches('\0');
    (!text.is_empty() && !text.contains(char::is_control)).then(|| text.to_owned())
}

impl Keys {
    /// Takes the layout as the text every Linux desktop describes it with.
    pub fn set_keymap(&self, text: String) -> bool {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let Some(keymap) = xkb::Keymap::new_from_string(
            &context,
            text,
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        ) else {
            log::warn!("the desktop's keyboard layout was not understood");
            return false;
        };
        self.take(&context, keymap);
        true
    }

    /// Takes the layout by the names X11 keeps: rules, model, layout, variant
    /// and options.
    pub fn set_names(&self, names: &[String; 5]) -> bool {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let [rules, model, layout, variant, options] = names;
        let flags = xkb::KEYMAP_COMPILE_NO_FLAGS;
        let options = Some(options.clone());
        let map =
            xkb::Keymap::new_from_names(&context, rules, model, layout, variant, options, flags);
        let Some(keymap) = map else {
            log::warn!("the keyboard layout {layout} was not understood");
            return false;
        };
        self.take(&context, keymap);
        true
    }

    fn take(&self, context: &xkb::Context, keymap: xkb::Keymap) {
        let table = compose::Table::new_from_locale(context, &locale(), compose::COMPILE_NO_FLAGS);
        let table = table.ok();
        *lock(&self.0) = Some(Layout {
            state: xkb::State::new(&keymap),
            keymap,
            group: 0,
            compose: table.as_ref().map(|t| compose::State::new(t, compose::STATE_NO_FLAGS)),
            table,
        });
    }

    /// What the desktop says is held, locked and in use.
    pub fn set_state(&self, depressed: u32, latched: u32, locked: u32, group: u32) {
        if let Some(layout) = lock(&self.0).as_mut() {
            layout.state.update_mask(depressed, latched, locked, 0, 0, group);
            layout.group = group;
        }
    }

    /// Follows Shift, Caps Lock and the like by their keys. GNOME does not say
    /// what they do while it sends its input here.
    fn follow(&self, code: u16, down: bool) {
        if let Some(layout) = lock(&self.0).as_mut() {
            let way = if down { xkb::KeyDirection::Down } else { xkb::KeyDirection::Up };
            layout.state.update_key(Keycode::new(u32::from(code) + XKB_OFFSET), way);
        }
    }

    /// Nothing is held any more, whatever was when we began to look.
    fn all_up(&self) {
        if let Some(Layout { state, group, .. }) = lock(&self.0).as_mut() {
            let locked = state.serialize_mods(xkb::STATE_MODS_LOCKED);
            let latched = state.serialize_mods(xkb::STATE_MODS_LATCHED);
            state.update_mask(0, latched, locked, 0, 0, *group);
        }
    }

    /// The text a key types now, and whether it is a dead key.
    pub fn translate(&self, code: u16, repeat: bool) -> (String, bool) {
        let mut layout = lock(&self.0);
        let Some(layout) = layout.as_mut() else { return (String::new(), false) };
        let sym = layout.state.key_get_one_sym(Keycode::new(u32::from(code) + XKB_OFFSET));
        if !repeat {
            if let Some(compose) = &mut layout.compose {
                compose.feed(sym);
                match compose.status() {
                    compose::Status::Composing => return (String::new(), true),
                    compose::Status::Composed => {
                        let text = compose.utf8().unwrap_or_default();
                        compose.reset();
                        return (text, false);
                    }
                    compose::Status::Cancelled => {
                        compose.reset();
                        return (String::new(), false);
                    }
                    compose::Status::Nothing => {}
                }
            }
        }
        (text_of(sym).unwrap_or_default(), false)
    }

    /// Whether the right Alt picks a third character on this layout.
    pub fn has_altgr(&self) -> bool {
        let layout = lock(&self.0);
        let (Some(layout), Some(code)) = (layout.as_ref(), right_alt()) else { return false };
        let code = Keycode::new(u32::from(code) + XKB_OFFSET);
        layout
            .keymap
            .key_get_syms_by_level(code, layout.group, 0)
            .contains(&Keysym::ISO_Level3_Shift)
    }

    pub fn typed(&self, usage: u16, shift: bool) -> String {
        let layout = lock(&self.0);
        let (Some(layout), Some(code)) = (layout.as_ref(), LINUX_CODES.code(usage)) else {
            return String::new();
        };
        let code = Keycode::new(u32::from(code) + XKB_OFFSET);
        let syms = layout.keymap.key_get_syms_by_level(code, layout.group, u32::from(shift));
        match syms {
            [sym] => text_of(*sym).unwrap_or_default(),
            _ => String::new(),
        }
    }

    /// The key that types `c` on the layout in use.
    pub fn stroke(&self, c: char) -> Option<Stroke> {
        lock(&self.0).as_ref()?.stroke(c)
    }

    /// The keys that type `c` one after the other: one, or else a dead key and
    /// the one it changes. Empty when there are none.
    pub fn strokes(&self, c: char) -> Vec<Stroke> {
        let layout = lock(&self.0);
        let Some(layout) = layout.as_ref() else { return vec![] };
        match layout.stroke(c) {
            Some(stroke) => vec![stroke],
            None => layout.composed(c).map_or_else(Vec::new, Vec::from),
        }
    }
}

impl Layout {
    /// Every key that gives one symbol, and what it takes to get it. The usual
    /// meaning of the first four levels, lower ones first.
    fn all(&self) -> impl Iterator<Item = (Keysym, Stroke)> + '_ {
        // The number pad depends on Num Lock.
        let pad = |code: &u16| (71..=83).contains(code) || matches!(code, 55 | 96 | 98 | 117);
        let levels = (0..4u32).flat_map(move |level| {
            LINUX_CODES
                .all()
                .into_iter()
                .filter(move |code| !pad(code))
                .map(move |code| (level, code))
        });
        levels.filter_map(|(level, code)| {
            let at = Keycode::new(u32::from(code) + XKB_OFFSET);
            let [sym] = self.keymap.key_get_syms_by_level(at, self.group, level) else {
                return None;
            };
            Some((*sym, Stroke { code, shift: level & 1 != 0, altgr: level & 2 != 0 }))
        })
    }

    /// Caps Lock turns the case of a letter round.
    fn with_caps(&self, c: char, mut stroke: Stroke) -> Stroke {
        let caps = self.state.mod_name_is_active(xkb::MOD_NAME_CAPS, xkb::STATE_MODS_LOCKED);
        stroke.shift ^= caps && c.to_lowercase().ne(c.to_uppercase());
        stroke
    }

    fn stroke(&self, c: char) -> Option<Stroke> {
        let want = c.to_string();
        let found = self.all().find(|(sym, _)| text_of(*sym).as_ref() == Some(&want));
        found.map(|(_, stroke)| self.with_caps(c, stroke))
    }

    fn composed(&self, c: char) -> Option<[Stroke; 2]> {
        let mut state = compose::State::new(self.table.as_ref()?, compose::STATE_NO_FLAGS);
        let want = c.to_string();
        let keys: Vec<_> = self.all().collect();
        let dead = |sym: &Keysym| xkb::keysym_get_name(*sym).starts_with("dead_");
        for (first, accent) in keys.iter().filter(|(sym, _)| dead(sym)) {
            for (second, letter) in &keys {
                let Some(typed) = text_of(*second) else { continue };
                state.reset();
                state.feed(*first);
                state.feed(*second);
                if state.status() == compose::Status::Composed
                    && state.utf8().as_ref() == Some(&want)
                {
                    let letter = self.with_caps(typed.chars().next()?, *letter);
                    return Some([*accent, letter]);
                }
            }
        }
        None
    }
}

fn right_alt() -> Option<u16> {
    LINUX_CODES.code(named("RAlt")?)
}

/// Turns the keys of a hook into the gate's, whichever way they come.
pub struct Reader {
    gate: Arc<Gate>,
    keys: Arc<Keys>,
    down: BTreeSet<u16>,
}

impl Reader {
    pub fn new(gate: Arc<Gate>, keys: Arc<Keys>) -> Reader {
        Reader { gate, keys, down: BTreeSet::new() }
    }

    pub fn mods(&self) -> u8 {
        let mods = self.down.iter().filter(|u| is_modifier(**u)).fold(0, |m, u| m | kind(*u));
        let held = |name| named(name).is_some_and(|u| self.down.contains(&u));
        if held("RAlt") && self.keys.has_altgr() {
            return if held("LAlt") { mods | ALTGR } else { mods & !ALT | ALTGR };
        }
        mods
    }

    pub fn is_down(&self, code: u16) -> bool {
        LINUX_CODES.usage(code).is_some_and(|usage| self.down.contains(&usage))
    }

    /// Whether to keep the key from this computer.
    pub fn key(&mut self, code: u16, down: bool, repeat: bool) -> bool {
        let Some(usage) = LINUX_CODES.usage(code) else {
            return self.gate.remote(); // a key with no name on other systems
        };
        let repeat = down && (repeat || self.down.contains(&usage));
        if down {
            self.down.insert(usage);
        } else {
            self.down.remove(&usage);
        }
        let mods = self.mods();
        let mut key = Key { usage, down, repeat, dead: false, mods, char: String::new() };
        let typing = !is_modifier(usage) && mods & (CTRL | ALT | GUI) == 0;
        if down && typing && self.gate.remote() {
            (key.char, key.dead) = self.keys.translate(code, repeat);
        }
        if !repeat {
            self.keys.follow(code, down);
        }
        if self.down.is_empty() {
            self.keys.all_up();
        }
        self.gate.key(key)
    }

    /// Lets go of everything. What happens to a key next is not ours to see.
    pub fn forget(&mut self) {
        let (keys, buttons) = self.gate.held_away();
        for button in buttons {
            self.gate.button(button, false, 0);
        }
        for usage in keys {
            self.gate.key(Key {
                usage,
                down: false,
                repeat: false,
                dead: false,
                mods: 0,
                char: String::new(),
            });
        }
        self.down.clear();
        self.keys.all_up();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hopdesk_core::wire::SHIFT;

    fn keys(layout: &str) -> Arc<Keys> {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let flags = xkb::KEYMAP_COMPILE_NO_FLAGS;
        let map = xkb::Keymap::new_from_names(&context, "", "", layout, "", None, flags).unwrap();
        let keys = Arc::<Keys>::default();
        assert!(keys.set_keymap(map.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1)));
        keys
    }

    fn usage(name: &str) -> u16 {
        named(name).unwrap()
    }

    #[test]
    fn a_layout_says_what_its_keys_type() {
        let us = keys("us");
        assert_eq!(us.typed(usage("A"), false), "a");
        assert_eq!(us.typed(usage("2"), true), "@");
        assert_eq!(us.typed(usage("Space"), false), " ");
        assert_eq!(us.typed(usage("Enter"), false), "");
        assert!(!us.has_altgr());
        let de = keys("de");
        assert_eq!(de.typed(usage("Y"), false), "z");
        assert_eq!(de.typed(usage(";"), true), "Ö");
        assert!(de.has_altgr());
    }

    #[test]
    fn a_character_finds_its_key() {
        let de = keys("de");
        let code = |name| LINUX_CODES.code(usage(name)).unwrap();
        let stroke = |code, shift, altgr| Some(Stroke { code, shift, altgr });
        assert_eq!(de.stroke('z'), stroke(code("Y"), false, false));
        assert_eq!(de.stroke('Z'), stroke(code("Y"), true, false));
        assert_eq!(de.stroke('@'), stroke(code("Q"), false, true));
        assert_eq!(de.stroke('1'), stroke(code("1"), false, false)); // not the pad
        assert_eq!(de.stroke('字'), None);
    }

    #[test]
    fn a_character_without_a_key_is_made_with_a_dead_one() {
        let fr = keys("fr");
        for c in ['ê', 'Ê', 'ï', 'Ü'] {
            let strokes = fr.strokes(c);
            assert_eq!(strokes.len(), 2, "{c}");
            // Typing them gives the character back.
            let mut typed = String::new();
            for stroke in strokes {
                fr.set_state(u32::from(stroke.shift) | u32::from(stroke.altgr) << 7, 0, 0, 0);
                typed += &fr.translate(stroke.code, false).0;
            }
            assert_eq!(typed, c.to_string());
        }
        fr.set_state(0, 0, 0, 0);
        assert_eq!(fr.strokes('é'), [fr.stroke('é').unwrap()], "it has a key of its own");
        fr.set_state(0, 0, 2, 0);
        let [accent, letter] = fr.strokes('ê')[..] else { panic!() };
        assert_eq!((accent.shift, letter.shift), (false, true), "with Caps Lock on");
        assert!(keys("us").strokes('ê').is_empty() && fr.strokes('字').is_empty());
    }

    #[test]
    fn typing_a_character_leaves_held_keys_as_they_were() {
        let a = |shift, altgr| Stroke { code: 30, shift, altgr };
        let held = |codes: &[u16]| codes.iter().copied().collect::<BTreeSet<_>>();
        let key = [(30, true), (30, false)];
        assert_eq!(a(false, false).events(&held(&[])), key);
        assert_eq!(a(true, false).events(&held(&[54])), key);
        assert_eq!(
            a(true, false).events(&held(&[])),
            [(42, true), (30, true), (30, false), (42, false)]
        );
        assert_eq!(
            a(false, true).events(&held(&[42])),
            [(42, false), (100, true), (30, true), (30, false), (100, false), (42, true)]
        );
    }

    #[test]
    fn caps_lock_does_not_turn_a_typed_letter_round() {
        let us = keys("us");
        us.set_state(0, 0, 2, 0); // 2 is Lock in every layout
        assert!(us.stroke('a').unwrap().shift);
        assert!(!us.stroke('A').unwrap().shift);
        assert!(!us.stroke('1').unwrap().shift);
    }

    #[test]
    fn shift_and_caps_lock_work_when_the_desktop_does_not_mention_them() {
        let gate = Arc::new(Gate::default());
        gate.set_remote(true);
        let us = keys("us");
        let mut reader = Reader::new(gate.clone(), us.clone());
        let mut typed = |keys: &[(&str, bool)]| {
            for (name, down) in keys {
                reader.key(LINUX_CODES.code(usage(name)).unwrap(), *down, false);
            }
            let chars = gate.drain().into_iter().filter_map(|e| match e {
                hopdesk_core::gate::Event::Key(k) => Some(k.char),
                _ => None,
            });
            chars.collect::<String>()
        };
        let a = [("A", true), ("A", false)];
        let caps = [("CapsLock", true), ("CapsLock", false)];
        assert_eq!(typed(&[&[("LShift", true)], &a[..], &[("LShift", false)], &a].concat()), "Aa");
        assert_eq!(typed(&[&caps[..], &a, &caps, &a].concat()), "Aa");
        // Shift was down before we looked, and only its release comes.
        us.set_state(1, 0, 0, 0);
        assert_eq!(typed(&[&a[..], &[("LShift", false)], &a].concat()), "Aa");
    }

    #[test]
    fn a_dead_key_waits_for_its_letter() {
        let fr = keys("fr");
        let code = |name| LINUX_CODES.code(usage(name)).unwrap();
        assert_eq!(fr.translate(code("["), false), (String::new(), true));
        assert_eq!(fr.translate(code("E"), false), ("ê".into(), false));
        assert_eq!(fr.translate(code("E"), false), ("e".into(), false));
    }

    #[test]
    fn a_reader_sends_what_was_typed_and_keeps_it_here() {
        let (gate, keys) = (Arc::new(Gate::default()), keys("de"));
        let mut reader = Reader::new(gate.clone(), keys);
        let code = |name| LINUX_CODES.code(usage(name)).unwrap();
        assert!(!reader.key(code("A"), true, false));
        reader.key(code("A"), false, false);
        gate.set_remote(true);
        gate.drain();
        assert!(reader.key(code("RAlt"), true, false));
        assert!(reader.key(code("Y"), true, false));
        assert!(reader.key(code("Y"), true, false));
        let events: Vec<_> = gate.drain().into_iter().collect();
        let sent: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                hopdesk_core::gate::Event::Key(key) => Some((key.usage, key.mods, key.repeat)),
                _ => None,
            })
            .collect();
        let y = usage("Y");
        assert_eq!(sent, [(usage("RAlt"), ALTGR, false), (y, ALTGR, false), (y, ALTGR, true)]);
        reader.forget();
        assert!(gate.held_away().0.is_empty());
        assert_eq!(reader.mods() & SHIFT, 0);
    }
}
