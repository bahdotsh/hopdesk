//! This computer's keyboard, mouse, screens and clipboard.

#[cfg(any(windows, test))]
mod drop_list;
pub mod fake;
pub mod image;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod phone;
#[cfg(any(windows, test))]
mod scan;
#[cfg(windows)]
pub mod windows;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use hopdesk_core::layout::{Monitor, Side};
use hopdesk_core::wire::{Os, Way};

/// Marks the events this app sends, so its own hooks let them by.
pub const MARK: i64 = 0x486F_7064;

/// A computer. Everything may be called from any thread except where it says.
pub trait Platform: Send + Sync {
    fn os(&self) -> Os;
    fn monitors(&self) -> Vec<Monitor>;

    /// What the user must allow first, or `None`.
    fn permission(&self) -> Option<String>;
    fn ask_permission(&self);
    /// Why input must not leave this device right now, or `None`.
    fn blocked(&self) -> Option<String>;

    /// Hooks the keyboard and mouse. The hook has a thread of its own and asks
    /// the gate about each event. Does nothing when it already runs.
    fn start_capture(&self) -> Result<(), String>;
    fn stop_capture(&self);
    /// Which sides of the monitors lead to another device. Only a system that
    /// watches those and nothing else needs to know.
    /// `maybe` has those too that lead to a device which is not connected.
    fn set_open_sides(&self, _open: Vec<(Monitor, Side)>, _maybe: Vec<(Monitor, Side)>) {}
    /// Holds the pointer still and hides it.
    fn grab(&self);
    /// Shows the pointer again, here.
    fn ungrab(&self, x: i32, y: i32);

    /// Acts as this device's keyboard and mouse, for one thread. Everything it
    /// sends is marked, so the hook ignores it.
    fn injector(&self) -> Box<dyn Inject>;
    /// The keys that do here what a swipe with three fingers does, by their
    /// names, in the order they go down.
    fn swipe_keys(&self, way: Way) -> &'static [&'static str] {
        swipe_keys(self.os(), way)
    }
    /// Whether all windows, or the desktop, are still shown after a swipe this
    /// way, so that the same keys end that.
    fn swipe_stays(&self, way: Way) -> bool {
        swipe_stays(self.os(), way)
    }
    /// How long those keys stay down before they are let go.
    fn swipe_hold(&self) -> Duration {
        swipe_hold(self.os())
    }
    /// What this key types on the layout in use, or an empty string.
    fn typed(&self, usage: u16, shift: bool) -> String;
    /// The app in front, as it is named in the list of terminals.
    fn front_app(&self) -> String;
    fn clipboard(&self) -> Arc<dyn Clipboard>;

    /// Whether files can be dragged from here to another device. Without it
    /// those from another go on the clipboard.
    fn can_drag(&self) -> bool {
        false
    }
    /// The main button is about to go down, or just did. A drag that is there
    /// later began after this.
    fn note_press(&self) {}
    /// Finds the files that are being dragged here, if any, and ends that drag
    /// so that nothing is dropped. The user's drag goes on as it was when
    /// `may`, which can take its time, says no to them, and when it cannot be
    /// ended safely. Does not wait: `done` is called later, on any thread, or
    /// dropped if that fails.
    fn take_drag(&self, _may: May, done: Taken) {
        done(None);
    }
    /// Ends the drag that [`Platform::start_drag`] began, so that nothing is
    /// dropped when the button is let go after `done` was called.
    fn cancel_drag(&self, done: Box<dyn FnOnce() + Send>) {
        done();
    }
    /// Drags files from `at`, as if the user had begun it there. They may be
    /// moved, and not only copied, when they are the user's `own`. Does not
    /// wait: `step` is called as it goes, on any thread, and last with
    /// [`Dragging::Began`] or [`Dragging::Failed`], or dropped before that.
    fn start_drag(&self, _files: Vec<PathBuf>, _at: (i32, i32), _own: bool, step: Step) {
        step(Dragging::Failed);
    }
    /// Where the pointer is.
    fn pointer(&self) -> (i32, i32) {
        (0, 0)
    }
    /// The app that the system asks about when this one reads the user's
    /// folders, or `None` where it does not ask.
    fn files_app(&self) -> Option<String> {
        None
    }
    /// Opens the system's settings for that.
    fn ask_files_permission(&self) {}

    /// Gives the calling thread, which moves input, what the system has for
    /// work that must not wait.
    fn hurry(&self);
    /// Runs the main thread, and must be called on it, until
    /// [`Platform::quit`].
    fn run(&self, app: Arc<dyn Shell>);
    fn quit(&self);

    /// The pretend screen, when this is a pretend computer.
    fn fake(&self) -> Option<&fake::Fake> {
        None
    }
}

fn swipe_keys(os: Os, way: Way) -> &'static [&'static str] {
    match (os, way) {
        // Mission Control, App Exposé, and the next desktop. With natural
        // scrolling, what is on the screen goes with the fingers.
        (Os::Macos, Way::Up) => &["LCtrl", "Up"],
        (Os::Macos, Way::Down) => &["LCtrl", "Down"],
        (Os::Macos, Way::Left) => &["LCtrl", "Right"],
        (Os::Macos, Way::Right) => &["LCtrl", "Left"],
        // Task View, the desktop, and the app used before. With Shift it would
        // be the one not used for longest, which is not the way back.
        (Os::Windows, Way::Up) => &["LGui", "Tab"],
        (Os::Windows, Way::Down) => &["LGui", "D"],
        (Os::Windows, Way::Left | Way::Right) => &["LAlt", "Tab"],
        // GNOME, and what most others share with it.
        (Os::Linux, Way::Up) => &["LGui"],
        (Os::Linux, Way::Down) => &["LGui", "D"],
        (Os::Linux, Way::Left) => &["LCtrl", "LAlt", "Right"],
        (Os::Linux, Way::Right) => &["LCtrl", "LAlt", "Left"],
        (Os::Android, _) => &[],
    }
}

fn swipe_stays(os: Os, way: Way) -> bool {
    match (os, way) {
        // Another app closes Task View.
        (Os::Windows, Way::Left | Way::Right) => false,
        // Not every desktop has a shortcut for this, so it may not be shown.
        (Os::Linux, Way::Down) => false,
        _ => true,
    }
}

/// How long the keys of a swipe stay down. A Mac takes no notice of them when
/// they are let go at once: macOS 27 never changed the desktop then. It did each
/// time when they were down for 70 ms or more, and only at some times for 40 ms
/// and 60 ms. Elsewhere this was not measured, and they go up as soon as they
/// are down.
fn swipe_hold(os: Os) -> Duration {
    match os {
        Os::Macos => Duration::from_millis(150),
        _ => Duration::ZERO,
    }
}

/// Whether these files may be taken from their drag.
pub type May = Box<dyn FnOnce(&[PathBuf]) -> bool + Send>;
pub type Taken = Box<dyn FnOnce(Option<Vec<PathBuf>>) + Send>;
pub type Step = Arc<dyn Fn(Dragging) + Send + Sync>;

/// How the start of a drag goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dragging {
    /// Press the main button now, where the drag is to start.
    Press,
    /// Files hang on the pointer until the button is let go.
    Began,
    Failed,
}

pub trait Inject: Send {
    /// Another device takes control of this one, or lets it go.
    fn watched(&mut self, _watched: bool) {}
    fn move_to(&mut self, x: i32, y: i32);
    fn button(&mut self, button: u8, down: bool);
    /// 120 to a notch.
    fn scroll(&mut self, dx: i32, dy: i32);
    fn key(&mut self, usage: u16, down: bool, repeat: bool);
    fn text(&mut self, text: &str);
}

/// What the menu by the clock shows and does.
pub trait Shell: Send + Sync {
    fn status_line(&self) -> String;
    fn bring_back(&self);
    fn open_settings(&self);
    fn quit(&self);
    fn on_sleep(&self);
    fn on_wake(&self);
}

#[derive(Clone, PartialEq, Eq)]
pub enum Clip {
    Text(String),
    Png(Vec<u8>),
    /// Files and folders on this computer.
    Files(Vec<PathBuf>),
}

/// Never lets the clipboard reach a log.
impl std::fmt::Debug for Clip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Clip::Text(_) => "Clip::Text(...)",
            Clip::Png(_) => "Clip::Png(...)",
            Clip::Files(_) => "Clip::Files(...)",
        })
    }
}

pub trait Clipboard: Send + Sync {
    /// A number that changes whenever the clipboard does.
    fn change(&self) -> i64;
    /// What it holds, or `None` when that is nothing this app carries, or it
    /// is marked secret. May wait for the user, whom macOS may ask first.
    fn read(&self) -> Option<Clip>;
    fn write(&self, clip: &Clip);
}

/// This computer, reporting to `gate`.
#[cfg(target_os = "macos")]
pub fn native(gate: Arc<hopdesk_core::gate::Gate>) -> Arc<dyn Platform> {
    Arc::new(macos::Mac::new(gate))
}

/// This computer, reporting to `gate`.
#[cfg(windows)]
pub fn native(gate: Arc<hopdesk_core::gate::Gate>) -> Arc<dyn Platform> {
    Arc::new(windows::Windows::new(gate))
}

/// This computer, reporting to `gate`. `state` is a folder for what the
/// desktop gives this app to be let in again.
#[cfg(target_os = "linux")]
pub fn native(
    gate: Arc<hopdesk_core::gate::Gate>,
    state: &std::path::Path,
) -> Result<Arc<dyn Platform>, String> {
    linux::native(gate, state)
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hopdesk_core::keymap::named;

    #[test]
    fn every_swipe_has_keys_that_there_are() {
        for os in [Os::Macos, Os::Windows, Os::Linux] {
            for way in [Way::Up, Way::Down, Way::Left, Way::Right] {
                let keys = swipe_keys(os, way);
                assert!(!keys.is_empty() && keys.iter().all(|k| named(k).is_some()), "{keys:?}");
            }
        }
        // With natural scrolling, the next desktop comes from the right.
        assert_eq!(swipe_keys(Os::Macos, Way::Left), ["LCtrl", "Right"]);
        assert_eq!(swipe_keys(Os::Linux, Way::Left), ["LCtrl", "LAlt", "Right"]);
    }

    #[test]
    fn only_a_mac_needs_the_keys_of_a_swipe_held() {
        assert!(swipe_hold(Os::Macos) >= Duration::from_millis(100));
        for os in [Os::Windows, Os::Linux, Os::Android] {
            assert_eq!(swipe_hold(os), Duration::ZERO);
        }
    }
}
