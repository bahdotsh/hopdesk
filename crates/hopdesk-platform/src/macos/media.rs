//! The volume and play keys. macOS has no key codes for them, only an event
//! AppKit packs and unpacks.

use hopdesk_core::keymap::named;
use objc2::rc::{autoreleasepool, Retained};
use objc2::{msg_send, ClassType};
use objc2_app_kit::NSEvent;

use super::ffi::{Owned, Ref};

/// Of a system-defined event: a key of this kind.
const AUX_KEY: i16 = 8;
const DOWN: isize = 0x0A;
const UP: isize = 0x0B;

/// IOKit's hidsystem/ev_keymap.h: NX_KEYTYPE_*.
const TYPES: [(isize, &str); 8] = [
    (0, "VolumeUp"),
    (1, "VolumeDown"),
    (7, "Mute"),
    (16, "Play"),
    (17, "Next"),
    (18, "Previous"),
    // What these two send from Apple's own keyboards.
    (19, "Next"),
    (20, "Previous"),
];

/// Which key it was, whether it went down, and whether it is a repeat.
pub fn read(event: Ref) -> Option<(u16, bool, bool)> {
    autoreleasepool(|_| {
        // SAFETY: a live CGEvent, which AppKit copies what it needs from.
        let event: Option<Retained<NSEvent>> =
            unsafe { msg_send![NSEvent::class(), eventWithCGEvent: event.cast::<CgEvent>()] };
        let event = event?;
        // SAFETY: both are valid for a system-defined event.
        let (subtype, data): (i16, isize) =
            unsafe { (msg_send![&event, subtype], msg_send![&event, data1]) };
        if subtype != AUX_KEY {
            return None;
        }
        let kind = data >> 16 & 0xFFFF;
        let name = TYPES.iter().find(|(k, _)| *k == kind)?.1;
        Some((named(name)?, data >> 8 & 0xFF == DOWN, data & 1 != 0))
    })
}

/// The event for a key, or `None` when it is not one of these.
pub fn make(usage: u16, down: bool, repeat: bool) -> Option<Owned> {
    let kind = TYPES.iter().find(|(_, n)| named(n) == Some(usage))?.0;
    let state = if down { DOWN } else { UP };
    let data = kind << 16 | state << 8 | isize::from(repeat);
    autoreleasepool(|_| {
        // SAFETY: the arguments have the types the method declares, and the
        // CGEvent is retained before AppKit's event goes.
        unsafe {
            let event: Option<Retained<NSEvent>> = msg_send![
                NSEvent::class(),
                otherEventWithType: 14usize,
                location: objc2_foundation::NSPoint::new(0.0, 0.0),
                modifierFlags: (state << 8) as usize,
                timestamp: 0.0f64,
                windowNumber: 0isize,
                context: std::ptr::null::<objc2::runtime::AnyObject>(),
                subtype: AUX_KEY,
                data1: data,
                data2: -1isize,
            ];
            let made: *const CgEvent = msg_send![&event?, CGEvent];
            CFRetain(made.cast());
            Some(Owned(made.cast()))
        }
    })
}

unsafe extern "C-unwind" {
    fn CFRetain(object: Ref) -> Ref;
}

/// What the Objective-C runtime calls a CGEvent, which it checks.
#[repr(C)]
struct CgEvent([u8; 0]);

// SAFETY: the name of the struct in CGEventTypes.h.
unsafe impl objc2::encode::RefEncode for CgEvent {
    const ENCODING_REF: objc2::encode::Encoding =
        objc2::encode::Encoding::Pointer(&objc2::encode::Encoding::Struct("__CGEvent", &[]));
}
