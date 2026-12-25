//! The C calls used here and the numbers they take, from the system's headers.

#![allow(non_upper_case_globals, non_snake_case)]

use std::ffi::{c_char, c_long, c_ulong, c_void};

pub type Ref = *const c_void;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Rect {
    pub origin: Point,
    pub size: Point,
}

pub type TapCallback = extern "C-unwind" fn(Ref, u32, Ref, *mut c_void) -> Ref;

// CGEventTypes.h
pub const LEFT_DOWN: u32 = 1;
pub const LEFT_UP: u32 = 2;
pub const RIGHT_DOWN: u32 = 3;
pub const RIGHT_UP: u32 = 4;
pub const MOVED: u32 = 5;
pub const LEFT_DRAGGED: u32 = 6;
pub const RIGHT_DRAGGED: u32 = 7;
pub const KEY_DOWN: u32 = 10;
pub const KEY_UP: u32 = 11;
pub const FLAGS_CHANGED: u32 = 12;
/// NX_SYSDEFINED: the volume and play keys, among others.
pub const SYSTEM_DEFINED: u32 = 14;
pub const SCROLL: u32 = 22;
/// Not in the headers: a trackpad gesture for the Dock, such as a swipe with
/// three fingers.
pub const DOCK_GESTURE: u32 = 30;
pub const OTHER_DOWN: u32 = 25;
pub const OTHER_UP: u32 = 26;
pub const OTHER_DRAGGED: u32 = 27;
pub const TAP_TIMED_OUT: u32 = 0xFFFF_FFFE;
pub const TAP_STOPPED_BY_USER: u32 = 0xFFFF_FFFF;

pub const CLICK_STATE: u32 = 1;
pub const BUTTON_NUMBER: u32 = 3;
pub const DELTA_X: u32 = 4;
pub const DELTA_Y: u32 = 5;
pub const AUTOREPEAT: u32 = 8;
pub const KEYCODE: u32 = 9;
pub const SCROLL_LINES_Y: u32 = 11;
pub const SCROLL_LINES_X: u32 = 12;
pub const SCROLL_CONTINUOUS: u32 = 88;
pub const SCROLL_POINTS_Y: u32 = 96;
pub const SCROLL_POINTS_X: u32 = 97;
pub const USER_DATA: u32 = 42;
// Not in the headers either. What a DOCK_GESTURE says, as macOS 27 sends it.
pub const GESTURE_KIND: u32 = 110;
/// 1 across, 2 along. A pinch is another.
pub const SWIPE_AXIS: u32 = 123;
/// How far so far, where 1 is about a whole screen. Across, more than 0 is to
/// the next desktop. Along, it is down with natural scrolling and up without.
pub const SWIPE_FAR: u32 = 124;
/// How quick it was when the fingers left, with the same signs.
pub const SWIPE_SPEED_ACROSS: u32 = 129;
pub const SWIPE_SPEED_ALONG: u32 = 130;
pub const GESTURE_PHASE: u32 = 132;
pub const DOCK_SWIPE: i64 = 23;
pub const PHASE_BEGAN: i64 = 1;
pub const PHASE_ENDED: i64 = 4;
pub const PHASE_CANCELLED: i64 = 8;

pub const CAPS: u64 = 0x1_0000;
pub const SHIFT_FLAG: u64 = 0x2_0000;
pub const CONTROL_FLAG: u64 = 0x4_0000;
pub const OPTION_FLAG: u64 = 0x8_0000;
pub const COMMAND_FLAG: u64 = 0x10_0000;
pub const NUMERIC_PAD: u64 = 0x20_0000;
pub const FN_FLAG: u64 = 0x80_0000;

pub const SESSION_STATE: i32 = 0;
pub const HID_STATE: i32 = 1;
pub const HID_TAP: u32 = 0;
pub const SESSION_TAP: u32 = 1;
pub const PIXELS: u32 = 0;
pub const UTF8: u32 = 0x0800_0100;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C-unwind" {
    pub fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        mask: u64,
        callback: TapCallback,
        info: *mut c_void,
    ) -> Ref;
    pub fn CGEventTapEnable(tap: Ref, enable: bool);
    pub fn CGEventGetIntegerValueField(event: Ref, field: u32) -> i64;
    pub fn CGEventGetDoubleValueField(event: Ref, field: u32) -> f64;
    #[cfg(test)]
    pub fn CGEventSetDoubleValueField(event: Ref, field: u32, value: f64);
    #[cfg(test)]
    pub fn CGEventSetType(event: Ref, kind: u32);
    pub fn CGEventSetIntegerValueField(event: Ref, field: u32, value: i64);
    pub fn CGEventGetFlags(event: Ref) -> u64;
    pub fn CGEventSetFlags(event: Ref, flags: u64);
    #[cfg(test)]
    pub fn CGEventGetType(event: Ref) -> u32;
    pub fn CGEventGetLocation(event: Ref) -> Point;
    pub fn CGEventCreateMouseEvent(source: Ref, kind: u32, at: Point, button: u32) -> Ref;
    pub fn CGEventCreateScrollWheelEvent2(
        source: Ref,
        units: u32,
        count: u32,
        y: i32,
        x: i32,
        z: i32,
    ) -> Ref;
    pub fn CGEventCreateKeyboardEvent(source: Ref, code: u16, down: bool) -> Ref;
    pub fn CGEventKeyboardSetUnicodeString(event: Ref, length: c_ulong, text: *const u16);
    #[cfg(test)]
    pub fn CGEventKeyboardGetUnicodeString(
        event: Ref,
        room: c_ulong,
        length: *mut c_ulong,
        text: *mut u16,
    );
    pub fn CGEventCreate(source: Ref) -> Ref;
    pub fn CGEventPost(tap: u32, event: Ref);
    pub fn CGEventSourceCreate(state: i32) -> Ref;
    pub fn CGEventSourceSetUserData(source: Ref, data: i64);
    pub fn CGEventSourceSetLocalEventsSuppressionInterval(source: Ref, seconds: f64);
    pub fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
    pub fn CGEventSourceKeyState(state: i32, code: u16) -> bool;
    pub fn CGAssociateMouseAndMouseCursorPosition(connected: u32) -> i32;
    pub fn CGDisplayHideCursor(display: u32) -> i32;
    pub fn CGDisplayShowCursor(display: u32) -> i32;
    pub fn CGWarpMouseCursorPosition(at: Point) -> i32;
    pub fn CGMainDisplayID() -> u32;
    pub fn CGGetActiveDisplayList(room: u32, ids: *mut u32, count: *mut u32) -> i32;
    pub fn CGDisplayBounds(display: u32) -> Rect;
    pub fn CGSessionCopyCurrentDictionary() -> Ref;
    pub fn CGRequestPostEventAccess() -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C-unwind" {
    pub static kCFRunLoopCommonModes: Ref;
    pub static kCFBooleanTrue: Ref;
    pub static kCFPreferencesAnyApplication: Ref;
    pub fn CFPreferencesAppSynchronize(app: Ref) -> bool;
    pub fn CFPreferencesGetAppBooleanValue(key: Ref, app: Ref, valid: *mut u8) -> bool;
    pub fn CFRelease(object: Ref);
    pub fn CFMachPortCreateRunLoopSource(allocator: Ref, port: Ref, order: c_long) -> Ref;
    pub fn CFMachPortInvalidate(port: Ref);
    pub fn CFRunLoopGetCurrent() -> Ref;
    pub fn CFRunLoopAddSource(run_loop: Ref, source: Ref, mode: Ref);
    pub fn CFRunLoopRun();
    pub fn CFRunLoopStop(run_loop: Ref);
    pub fn CFDataGetLength(data: Ref) -> c_long;
    pub fn CFDataGetBytePtr(data: Ref) -> *const u8;
    pub fn CFStringCreateWithCString(allocator: Ref, text: *const c_char, encoding: u32) -> Ref;
    pub fn CFDictionaryGetValue(dictionary: Ref, key: Ref) -> Ref;
    pub fn CFNumberGetValue(number: Ref, kind: c_long, value: *mut c_void) -> bool;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C-unwind" {
    pub static kTISPropertyUnicodeKeyLayoutData: Ref;
    pub fn TISCopyCurrentKeyboardLayoutInputSource() -> Ref;
    pub fn TISGetInputSourceProperty(source: Ref, key: Ref) -> Ref;
    pub fn LMGetKbdType() -> u8;
    pub fn KBGetLayoutType(kind: i16) -> u32;
    pub fn IsSecureEventInputEnabled() -> bool;
    pub fn UCKeyTranslate(
        layout: *const c_void,
        code: u16,
        action: u16,
        modifiers: u32,
        keyboard: u32,
        options: u32,
        dead: *mut u32,
        room: c_ulong,
        length: *mut c_ulong,
        text: *mut u16,
    ) -> i32;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C-unwind" {
    pub fn AXIsProcessTrusted() -> bool;
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C-unwind" {
    pub fn IOPMAssertionDeclareUserActivity(name: Ref, kind: u32, id: *mut u32) -> i32;
}

unsafe extern "C-unwind" {
    pub static _dispatch_main_q: c_void;
    pub fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: extern "C-unwind" fn(*mut c_void),
    );
}

/// An object this process holds one count on.
pub struct Owned(pub Ref);

// SAFETY: the Core Foundation objects kept here may be used and released on
// any thread; each is used by one at a time.
unsafe impl Send for Owned {}
unsafe impl Sync for Owned {}

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: this is the count this value holds.
            unsafe { CFRelease(self.0) }
        }
    }
}

pub fn string(text: &std::ffi::CStr) -> Owned {
    // SAFETY: the text ends with a zero and is copied.
    Owned(unsafe { CFStringCreateWithCString(std::ptr::null(), text.as_ptr(), UTF8) })
}
