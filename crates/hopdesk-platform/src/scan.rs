//! The parts of the Windows code that need no Windows, so that they are
//! tested everywhere.

use hopdesk_core::keymap::{named, WINDOWS_CODES};

/// AltGr arrives as this made-up left Ctrl, then the right Alt.
pub const FAKE_CTRL: u32 = 0x21D;

/// The physical key of a hook event.
pub fn usage_of(scan: u32, extended: bool) -> Option<u16> {
    match scan {
        0x36 => named("RShift"),      // reported as extended, and is not
        0x54 => named("PrintScreen"), // with Alt
        1..=0xFF => WINDOWS_CODES.usage(scan as u16 | if extended { 0xE000 } else { 0 }),
        _ => None,
    }
}

/// How to send a key.
#[derive(Debug, PartialEq, Eq)]
pub struct Send {
    /// Only for the keys whose scan codes are shared.
    pub vk: u16,
    pub scan: u16,
    pub extended: bool,
}

pub fn send_of(usage: u16) -> Option<Send> {
    let scan = WINDOWS_CODES.code(usage)?;
    let vk = match usage {
        _ if Some(usage) == named("Pause") => 0x13,
        _ if Some(usage) == named("NumLock") => 0x90,
        _ => 0,
    };
    Some(Send { vk, scan: scan & 0xFF, extended: scan & 0xE000 != 0 })
}

/// How far a wheel turned, or which X button, from a hook's `mouseData`.
pub fn high_word(value: u32) -> i16 {
    (value >> 16) as i16
}

/// A pixel as SendInput wants it: 0 to 65535 across the whole desktop, aimed
/// at the pixel's middle so that rounding cannot miss it.
pub fn absolute(at: i32, start: i32, size: i32) -> i32 {
    let size = i64::from(size.max(1));
    (((i64::from(at) - i64::from(start)) * 65536 + 32768) / size) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_codes_become_keys() {
        assert_eq!(usage_of(0x1E, false), named("A"));
        assert_eq!(usage_of(0x4B, true), named("Left"));
        assert_eq!(usage_of(0x4B, false), named("KP4"));
        assert_eq!(usage_of(0x36, true), named("RShift"));
        assert_eq!(usage_of(0x54, false), named("PrintScreen"));
        assert_eq!(usage_of(0x30, true), named("VolumeUp"));
        assert_eq!(usage_of(FAKE_CTRL, false), None);
        assert_eq!(usage_of(0, false), None);
    }

    #[test]
    fn every_key_can_be_sent_and_comes_back_the_same() {
        for usage in 0..0x200 {
            let Some(send) = send_of(usage) else { continue };
            assert_eq!(usage_of(send.scan.into(), send.extended), Some(usage));
        }
        assert_eq!(send_of(named("Pause").unwrap()).unwrap().vk, 0x13);
        assert_eq!(send_of(0xFFF), None);
    }

    #[test]
    fn wheel_turns_have_a_sign() {
        assert_eq!(high_word(120 << 16), 120);
        assert_eq!(high_word((-120i16 as u16 as u32) << 16), -120);
    }

    #[test]
    fn every_pixel_survives_the_trip_through_absolute() {
        for (left, width) in [(0, 1920), (-1920, 5760), (0, 7680), (-3, 1367)] {
            for x in left..left + width {
                let got = absolute(x, left, width);
                assert!((0..=65535).contains(&got));
                assert_eq!(left + got * width / 65536, x);
            }
        }
    }
}
