//! Linux: the desktop's portals under Wayland, the X server itself under X11.

mod board;
mod front;
mod hands;
mod keys;
mod tray;
mod wayland;
mod x11;

use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use hopdesk_core::gate::Gate;
use hopdesk_core::keymap::{is_modifier, CAPS_LOCK, LINUX_CODES};
use hopdesk_core::layout::{Monitor, Side};
use hopdesk_core::wire::{Os, Way};

use crate::{lock, Clipboard, Inject, Platform, Shell};

/// The kernel's names for mouse buttons: left, right, middle, side, extra.
const BUTTONS: [u32; 5] = [0x110, 0x111, 0x112, 0x113, 0x114];

fn button_of(code: u32) -> Option<u8> {
    BUTTONS.iter().position(|c| *c == code).map(|at| at as u8 + 1)
}

fn code_of(button: u8) -> Option<u32> {
    BUTTONS.get(usize::from(button).checked_sub(1)?).copied()
}

fn repeats(code: u16) -> bool {
    LINUX_CODES.usage(code).is_some_and(|u| !is_modifier(u) && u != CAPS_LOCK)
}

/// Asks for a turn on the processor before other programs. Desktops allow a
/// user a little of that at most, so this may do nothing.
fn hurry() {
    // SAFETY: a plain call about this thread.
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, libc::gettid() as libc::id_t, -10);
    }
}

/// Replaces a file in one step, readable by this user only.
fn write_private(path: &Path, text: &str) -> io::Result<()> {
    let new = path.with_extension("new");
    let _ = std::fs::remove_file(&new);
    let mut options = std::fs::OpenOptions::new();
    let mut file = options.write(true).create_new(true).mode(0o600).open(&new)?;
    file.write_all(text.as_bytes())?;
    drop(file);
    std::fs::rename(new, path)
}

fn is_set(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty())
}

/// Such as `ubuntu:GNOME`.
fn desktop() -> String {
    std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default()
}

fn is_desktop(desktop: &str, name: &str) -> bool {
    desktop.split(':').any(|part| part.eq_ignore_ascii_case(name))
}

/// The desktop's own shortcuts, as they are when nobody changed them.
fn swipe_keys(way: Way) -> &'static [&'static str] {
    swipe_keys_on(&desktop(), way)
}

fn swipe_stays(way: Way) -> bool {
    swipe_stays_on(&desktop(), way)
}

/// These two have a shortcut that shows the desktop.
fn swipe_stays_on(desktop: &str, way: Way) -> bool {
    let shows = way == Way::Down && (is_desktop(desktop, "KDE") || is_desktop(desktop, "ubuntu"));
    shows || crate::swipe_stays(Os::Linux, way)
}

fn swipe_keys_on(desktop: &str, way: Way) -> &'static [&'static str] {
    if !is_desktop(desktop, "KDE") {
        return crate::swipe_keys(Os::Linux, way);
    }
    match way {
        Way::Up => &["LGui", "W"],
        Way::Down => &["LGui", "D"],
        Way::Left => &["LGui", "LCtrl", "Right"],
        Way::Right => &["LGui", "LCtrl", "Left"],
    }
}

pub fn native(gate: Arc<Gate>, state: &Path) -> Result<Arc<dyn Platform>, String> {
    // Under Wayland there is an X server too, for old programs. It sees only
    // those, so it is no use here.
    let wayland = is_set("WAYLAND_DISPLAY")
        || std::env::var("XDG_SESSION_TYPE").is_ok_and(|kind| kind == "wayland");
    if wayland {
        return Ok(Arc::new(Wayland::new(gate, state.to_owned())?));
    }
    if is_set("DISPLAY") {
        return Ok(Arc::new(x11::X11::new(gate)?));
    }
    Err("hopdesk needs a desktop: neither WAYLAND_DISPLAY nor DISPLAY is set. Try --virtual \
         here."
        .into())
}

struct Wayland {
    shared: Arc<wayland::Shared>,
    asker: wayland::Asker,
    quit: tray::Quit,
}

impl Wayland {
    fn new(gate: Arc<Gate>, state: PathBuf) -> Result<Wayland, String> {
        let (shared, asker) = wayland::start(gate, &state)?;
        Ok(Wayland { shared, asker, quit: tray::Quit::default() })
    }
}

impl Platform for Wayland {
    fn os(&self) -> Os {
        Os::Linux
    }

    fn monitors(&self) -> Vec<Monitor> {
        lock(&self.shared.state).monitors.clone()
    }

    fn permission(&self) -> Option<String> {
        let state = lock(&self.shared.state);
        for stage in [&state.capture, &state.control] {
            if let wayland::Stage::Failed(why) = stage {
                return Some(why.clone());
            }
        }
        let asking = [&state.capture, &state.control].contains(&&wayland::Stage::Asking);
        asking.then(|| {
            "Your desktop is asking whether hopdesk may share the keyboard and mouse. Allow both \
             of its questions."
                .into()
        })
    }

    fn ask_permission(&self) {
        self.asker.ask(wayland::Do::Ask);
    }

    fn blocked(&self) -> Option<String> {
        None // the desktop never says
    }

    fn start_capture(&self) -> Result<(), String> {
        Ok(()) // it runs from the start
    }

    fn stop_capture(&self) {
        self.asker.ask(wayland::Do::Sides(wayland::Sides::default()));
    }

    fn set_open_sides(&self, open: Vec<(Monitor, Side)>, maybe: Vec<(Monitor, Side)>) {
        self.asker.ask(wayland::Do::Sides(wayland::Sides { open, maybe }));
    }

    fn grab(&self) {
        self.asker.ask(wayland::Do::Grab);
    }

    fn ungrab(&self, x: i32, y: i32) {
        self.asker.ask(wayland::Do::Ungrab(x, y));
    }

    fn injector(&self) -> Box<dyn Inject> {
        let (hands, asker) = (self.shared.hands.clone(), self.asker.clone());
        Box::new(hands::EiInject { hands, shared: self.shared.clone(), asker })
    }

    fn swipe_keys(&self, way: Way) -> &'static [&'static str] {
        swipe_keys(way)
    }

    fn swipe_stays(&self, way: Way) -> bool {
        swipe_stays(way)
    }

    fn typed(&self, usage: u16, shift: bool) -> String {
        self.shared.keys.typed(usage, shift)
    }

    fn front_app(&self) -> String {
        self.shared.front.app()
    }

    fn clipboard(&self) -> Arc<dyn Clipboard> {
        self.shared.board.clone()
    }

    fn hurry(&self) {
        hurry();
    }

    fn run(&self, app: Arc<dyn Shell>) {
        tray::run(app, &self.quit);
    }

    fn quit(&self) {
        self.quit.set();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_have_the_same_numbers_everywhere() {
        for button in 1..=5 {
            assert_eq!(code_of(button).and_then(button_of), Some(button));
        }
        assert_eq!(code_of(0), None);
        assert_eq!(button_of(0x120), None);
    }

    #[test]
    fn kde_has_swipe_keys_of_its_own() {
        assert_eq!(swipe_keys_on("KDE", Way::Up), ["LGui", "W"]);
        for desktop in ["ubuntu:GNOME", "XFCE", ""] {
            assert_eq!(swipe_keys_on(desktop, Way::Up), ["LGui"]);
        }
        for way in [Way::Up, Way::Down, Way::Left, Way::Right] {
            let known = |key: &&str| hopdesk_core::keymap::named(key).is_some();
            assert!(swipe_keys_on("KDE", way).iter().all(known));
        }
    }

    #[test]
    fn a_desktop_is_shown_only_where_there_are_keys_for_it() {
        for (desktop, shown) in [("KDE", true), ("ubuntu:GNOME", true), ("GNOME", false)] {
            assert_eq!(swipe_stays_on(desktop, Way::Down), shown);
            assert!(swipe_stays_on(desktop, Way::Up) && swipe_stays_on(desktop, Way::Left));
        }
    }
}
