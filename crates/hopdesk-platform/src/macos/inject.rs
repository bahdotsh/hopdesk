//! Acts as this Mac's keyboard and mouse by posting Quartz events.

use std::sync::Arc;
use std::time::{Duration, Instant};

use hopdesk_core::keymap::is_modifier;
use objc2_app_kit::NSEvent;

use super::ffi::*;
use super::layout::KeyboardLayout;
use super::tap::POINTS_PER_NOTCH;
use super::{media, DEVICE_BITS};
use crate::{Inject, MARK};

/// How often to say that somebody is here.
const AWAKE_EVERY: Duration = Duration::from_secs(20);

struct Click {
    button: u8,
    when: Instant,
    at: (i32, i32),
}

pub struct MacInject {
    layout: Arc<KeyboardLayout>,
    source: Owned,
    post: Box<dyn FnMut(Owned) + Send>,
    at: (i32, i32),
    /// Held modifier keys, one bit for each usage from 0xE0.
    mods: u8,
    buttons: Vec<u8>,
    clicks: i64,
    last_click: Option<Click>,
    left_over: (i32, i32),
    awake: Option<Instant>,
    assertion: u32,
}

impl MacInject {
    pub fn new(layout: Arc<KeyboardLayout>) -> MacInject {
        // SAFETY: a live event, posted once.
        MacInject::posting(layout, |event| unsafe { CGEventPost(HID_TAP, event.0) })
    }

    pub(super) fn posting(
        layout: Arc<KeyboardLayout>,
        post: impl FnMut(Owned) + Send + 'static,
    ) -> MacInject {
        // SAFETY: the source is this value's own.
        let source = unsafe {
            let source = Owned(CGEventSourceCreate(HID_STATE));
            CGEventSourceSetUserData(source.0, MARK);
            // Without this, each posted event freezes this Mac's own mouse and
            // keyboard for a quarter of a second.
            CGEventSourceSetLocalEventsSuppressionInterval(source.0, 0.0);
            source
        };
        MacInject {
            layout,
            source,
            post: Box::new(post),
            at: (0, 0),
            mods: 0,
            buttons: Vec::new(),
            clicks: 0,
            last_click: None,
            left_over: (0, 0),
            awake: None,
            assertion: 0,
        }
    }

    fn flags(&self) -> u64 {
        let bits = DEVICE_BITS.iter().enumerate();
        bits.filter(|(i, _)| self.mods & 1 << i != 0)
            .fold(0, |flags, (_, (device, general))| flags | device | general)
    }

    fn send(&mut self, event: Owned, flags: u64) {
        if event.0.is_null() {
            return;
        }
        // SAFETY: a live event of this value's own.
        unsafe { CGEventSetFlags(event.0, flags) }
        self.stay_awake();
        (self.post)(event);
    }

    /// Posted events alone let the display sleep under the user's hands.
    fn stay_awake(&mut self) {
        let now = Instant::now();
        if self.awake.is_some_and(|at| now < at + AWAKE_EVERY) {
            return;
        }
        self.awake = Some(now);
        let name = string(c"hopdesk input");
        // SAFETY: the name and the id outlive the call.
        unsafe { IOPMAssertionDeclareUserActivity(name.0, 0, &mut self.assertion) };
    }

    fn point(&self) -> Point {
        Point { x: self.at.0.into(), y: self.at.1.into() }
    }
}

fn set(event: &Owned, field: u32, value: i64) {
    if !event.0.is_null() {
        // SAFETY: a live event.
        unsafe { CGEventSetIntegerValueField(event.0, field, value) }
    }
}

impl Inject for MacInject {
    fn move_to(&mut self, x: i32, y: i32) {
        let held = self.buttons.last().copied().unwrap_or(0);
        let kind = [MOVED, LEFT_DRAGGED, RIGHT_DRAGGED, OTHER_DRAGGED][held.min(3) as usize];
        let was = std::mem::replace(&mut self.at, (x, y));
        let button = u32::from(held.max(1) - 1);
        // SAFETY: the source is live.
        let event =
            Owned(unsafe { CGEventCreateMouseEvent(self.source.0, kind, self.point(), button) });
        set(&event, DELTA_X, i64::from(x) - i64::from(was.0));
        set(&event, DELTA_Y, i64::from(y) - i64::from(was.1));
        let flags = self.flags();
        self.send(event, flags);
    }

    fn button(&mut self, button: u8, down: bool) {
        if !(1..=5).contains(&button) {
            return;
        }
        if down {
            let now = Instant::now();
            let double = Duration::from_secs_f64(NSEvent::doubleClickInterval().clamp(0.0, 5.0));
            let again = self.last_click.as_ref().is_some_and(|last| {
                last.button == button
                    && now - last.when <= double
                    && (last.at.0 - self.at.0).abs() + (last.at.1 - self.at.1).abs() <= 6
            });
            self.clicks = if again { self.clicks + 1 } else { 1 };
            self.last_click = Some(Click { button, when: now, at: self.at });
            self.buttons.push(button);
        } else {
            self.buttons.retain(|b| *b != button);
        }
        let kinds =
            if down { [LEFT_DOWN, RIGHT_DOWN, OTHER_DOWN] } else { [LEFT_UP, RIGHT_UP, OTHER_UP] };
        let kind = kinds[usize::from(button.min(3)) - 1];
        // SAFETY: the source is live.
        let event = Owned(unsafe {
            CGEventCreateMouseEvent(self.source.0, kind, self.point(), u32::from(button) - 1)
        });
        set(&event, CLICK_STATE, self.clicks);
        let flags = self.flags();
        self.send(event, flags);
    }

    fn scroll(&mut self, dx: i32, dy: i32) {
        // What does not make a whole point waits for the next one.
        let points = |value: i32, left: &mut i32| {
            let exact = value.saturating_mul(POINTS_PER_NOTCH).saturating_add(*left);
            *left = exact % 120;
            exact / 120
        };
        let x = points(dx, &mut self.left_over.0);
        let y = points(dy, &mut self.left_over.1);
        if (x, y) != (0, 0) {
            // SAFETY: the source is live.
            let event =
                unsafe { CGEventCreateScrollWheelEvent2(self.source.0, PIXELS, 2, y, x, 0) };
            let flags = self.flags();
            self.send(Owned(event), flags);
        }
    }

    fn key(&mut self, usage: u16, down: bool, repeat: bool) {
        if let Some(event) = media::make(usage, down, repeat) {
            set(&event, USER_DATA, MARK);
            // SAFETY: a live event. Its flags say which key it is.
            let flags = unsafe { CGEventGetFlags(event.0) } | self.flags();
            self.send(event, flags);
            return;
        }
        let Some(code) = self.layout.code(usage) else {
            return;
        };
        if is_modifier(usage) {
            let bit = 1 << (usage - 0xE0);
            self.mods = if down { self.mods | bit } else { self.mods & !bit };
        }
        // SAFETY: the source is live, and so is the event it makes.
        let event = Owned(unsafe { CGEventCreateKeyboardEvent(self.source.0, code, down) });
        if event.0.is_null() {
            return;
        }
        if repeat {
            set(&event, AUTOREPEAT, 1);
        }
        // The arrow and function keys come with flags of their own.
        // SAFETY: a live event.
        let own = unsafe { CGEventGetFlags(event.0) } & (NUMERIC_PAD | FN_FLAG);
        let flags = own | self.flags();
        self.send(event, flags);
    }

    fn text(&mut self, text: &str) {
        let units: Vec<u16> = text.encode_utf16().collect();
        for down in [true, false] {
            // SAFETY: the source is live, and the text is copied.
            let event = unsafe {
                let event = Owned(CGEventCreateKeyboardEvent(self.source.0, 0, down));
                if !event.0.is_null() {
                    CGEventKeyboardSetUnicodeString(event.0, units.len() as _, units.as_ptr());
                }
                event
            };
            self.send(event, 0);
        }
    }
}
