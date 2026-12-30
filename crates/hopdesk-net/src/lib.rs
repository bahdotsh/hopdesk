//! Finding, linking and reaching the user's other devices.
//!
//! [`Node`] holds the Offline Protocol engine: this device's identity, which
//! devices are linked, and ordinary sealed messages, carried by [`lan`]
//! streams between devices that [`discovery`] finds. [`Links`] holds the
//! real-time links input travels on. It never waits for the engine, so a
//! message being encrypted or saved does not hold up the pointer.

pub mod discovery;
pub mod lan;
pub mod links;
pub mod node;

pub use lan::Found;
pub use links::{LinkEvent, Links};
pub use node::{maker_of, Device, Event, Node, Settings, LINKED_ALREADY, MEET};
pub use offline_protocol::realtime::{RealtimeBody, RealtimeSignal};

use std::sync::{Mutex, MutexGuard, PoisonError};

/// A thread that panicked holding the lock leaves state that is still whole
/// enough to release input with, which matters more than stopping.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A name that a device gave itself, fit to show: nothing in it that is not
/// seen, that turns the text around it, or that ends the quotes around it.
pub fn plain_name(name: &str, address: &str) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c,
                '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
                | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{201c}' | '\u{201d}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{feff}' | '\u{ffa0}'
                | '\u{fff0}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}')
    };
    let name: String = name.chars().filter(|c| !hidden(*c)).take(64).collect();
    match name.trim() {
        "" => short(address).to_owned(),
        name => name.to_owned(),
    }
}

/// Enough of an address to tell devices apart in a log.
pub fn short(address: &str) -> &str {
    address.get(..12).unwrap_or(address)
}

#[cfg(test)]
mod tests {
    use super::plain_name;

    #[test]
    fn a_name_shows_as_it_is_or_not_at_all() {
        assert_eq!(plain_name(" Zoë’s Mac \n", "off1"), "Zoë’s Mac");
        assert_eq!(plain_name("PC\u{202e}cam", "off1"), "PCcam");
        assert_eq!(plain_name("\u{61c}PC\u{ad}", "off1"), "PC");
        assert_eq!(plain_name("PC” is linked. “Mac", "off1"), "PC is linked. Mac");
        assert_eq!(plain_name("\u{3164}\u{2800}\u{e0041}", "off1"), "off1");
        assert_eq!(plain_name("\u{200b} \t", "off1abcdefghijkl"), "off1abcdefgh");
        assert_eq!(plain_name(&"x".repeat(500), "off1").len(), 64);
    }
}
