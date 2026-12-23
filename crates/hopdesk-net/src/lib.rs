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

pub use links::{LinkEvent, Links};
pub use node::{Device, Event, Node, Settings, LINKED_ALREADY};
pub use offline_protocol::realtime::{RealtimeBody, RealtimeSignal};

use std::sync::{Mutex, MutexGuard, PoisonError};

/// A thread that panicked holding the lock leaves state that is still whole
/// enough to release input with, which matters more than stopping.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Enough of an address to tell devices apart in a log.
pub fn short(address: &str) -> &str {
    address.get(..12).unwrap_or(address)
}
