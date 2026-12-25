//! Captures input with a Quartz event tap, on a thread and run loop of its own.

use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;

use hopdesk_core::gate::Gate;
use hopdesk_core::keymap::{is_modifier, kind};
use hopdesk_core::wire::{Key, Way, ALT, ALTGR, CTRL, GUI, SHIFT};

use super::ffi::*;
use super::layout::KeyboardLayout;
use super::{media, DEVICE_BITS};
use crate::{lock, MARK};

/// Points to a wheel notch, for devices that scroll by the point.
pub const POINTS_PER_NOTCH: i32 = 40;

/// How far three fingers go before it is a swipe, or how quick they are when
/// they leave sooner than that.
const SWIPE_LEAST: f64 = 0.1;
const FLICK_LEAST: f64 = 1.0;

/// A gesture for the Dock, from its first event to its last.
struct Swipe {
    /// It began with the pointer on another device, so none of it is for this
    /// one, even if the pointer comes back meanwhile.
    away: bool,
    told: bool,
}

/// Lives on the tap's thread.
pub struct Reader {
    gate: Arc<Gate>,
    layout: Arc<KeyboardLayout>,
    /// Held modifier keys, one bit for each usage from 0xE0.
    held: u8,
    dead: u32,
    swipe: Option<Swipe>,
    /// Whether natural scrolling is on.
    pub(super) natural: fn() -> bool,
    tap: Ref,
}

struct Running {
    thread: JoinHandle<()>,
    run_loop: AtomicPtr<c_void>,
}

pub struct Tap {
    gate: Arc<Gate>,
    layout: Arc<KeyboardLayout>,
    running: Mutex<Option<Running>>,
    grabbed: Mutex<bool>,
}

extern "C-unwind" fn on_event(_proxy: Ref, kind: u32, event: Ref, info: *mut c_void) -> Ref {
    // SAFETY: `info` is the reader `run` keeps for as long as the tap lives,
    // and only this thread touches it.
    let reader = unsafe { &mut *info.cast::<Reader>() };
    // A panic here would take the user's keyboard with it.
    let keep = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| reader.keep(kind, event)));
    match keep {
        Ok(true) => std::ptr::null(),
        Ok(false) => event,
        Err(_) => {
            // Never the event itself: it may be a keystroke.
            log::error!("the event tap failed");
            event
        }
    }
}

fn run(mut reader: Reader, ready: &mpsc::Sender<Option<AtomicPtr<c_void>>>) {
    super::hurry();
    let kinds = [
        MOVED,
        LEFT_DRAGGED,
        RIGHT_DRAGGED,
        OTHER_DRAGGED,
        LEFT_DOWN,
        RIGHT_DOWN,
        OTHER_DOWN,
        LEFT_UP,
        RIGHT_UP,
        OTHER_UP,
        KEY_DOWN,
        KEY_UP,
        FLAGS_CHANGED,
        SCROLL,
        SYSTEM_DEFINED,
        DOCK_GESTURE,
    ];
    let mask = kinds.iter().fold(0u64, |mask, kind| mask | 1 << kind);
    // SAFETY: `reader` outlives the tap, which is invalidated below, and the
    // run loop is this thread's own.
    unsafe {
        let info = (&raw mut reader).cast();
        let tap = Owned(CGEventTapCreate(SESSION_TAP, 0, 0, mask, on_event, info));
        if tap.0.is_null() {
            let _ = ready.send(None);
            return;
        }
        (*info.cast::<Reader>()).tap = tap.0;
        let source = Owned(CFMachPortCreateRunLoopSource(std::ptr::null(), tap.0, 0));
        let run_loop = CFRunLoopGetCurrent();
        CFRunLoopAddSource(run_loop, source.0, kCFRunLoopCommonModes);
        CGEventTapEnable(tap.0, true);
        let _ = ready.send(Some(AtomicPtr::new(run_loop.cast_mut())));
        CFRunLoopRun();
        CGEventTapEnable(tap.0, false);
        CFMachPortInvalidate(tap.0);
    }
}

impl Tap {
    pub fn new(gate: Arc<Gate>, layout: Arc<KeyboardLayout>) -> Tap {
        Tap { gate, layout, running: Mutex::new(None), grabbed: Mutex::new(false) }
    }

    pub fn start(&self) -> Result<(), String> {
        let mut running = lock(&self.running);
        if running.as_ref().is_some_and(|r| !r.thread.is_finished()) {
            return Ok(());
        }
        let (gate, layout) = (self.gate.clone(), self.layout.clone());
        let (ready, started) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("tap".into())
            .spawn(move || run(Reader::new(gate, layout), &ready))
            .map_err(|e| e.to_string())?;
        match started.recv() {
            Ok(Some(run_loop)) => {
                *running = Some(Running { thread, run_loop });
                Ok(())
            }
            _ => Err("macOS refused the event tap".into()),
        }
    }

    pub fn stop(&self) {
        if let Some(running) = lock(&self.running).take() {
            // SAFETY: the run loop lives until its thread, joined next, ends.
            unsafe { CFRunLoopStop(running.run_loop.load(Ordering::Relaxed)) }
            let _ = running.thread.join();
        }
    }

    pub fn grab(&self) {
        let mut grabbed = lock(&self.grabbed);
        if !std::mem::replace(&mut *grabbed, true) {
            // SAFETY: plain calls.
            unsafe {
                CGAssociateMouseAndMouseCursorPosition(0);
                CGDisplayHideCursor(CGMainDisplayID());
            }
        }
    }

    pub fn ungrab(&self, x: i32, y: i32) {
        let mut grabbed = lock(&self.grabbed);
        if std::mem::replace(&mut *grabbed, false) {
            let at = Point { x: x.into(), y: y.into() };
            // SAFETY: plain calls.
            unsafe {
                CGWarpMouseCursorPosition(at);
                // After the warp: this also ends the pause macOS puts on the
                // mouse when a program moves the pointer.
                CGAssociateMouseAndMouseCursorPosition(1);
                CGDisplayShowCursor(CGMainDisplayID());
            }
        }
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        self.stop();
        self.ungrab(0, 0);
    }
}

fn field(event: Ref, field: u32) -> i64 {
    // SAFETY: `event` is the event the tap was called with.
    unsafe { CGEventGetIntegerValueField(event, field) }
}

/// The user can change it at any time. Quick enough for the tap, once a swipe.
fn natural_scrolling() -> bool {
    let mut valid = 0;
    let key = string(c"com.apple.swipescrolldirection");
    // SAFETY: plain calls with a live string.
    let on = unsafe {
        CFPreferencesAppSynchronize(kCFPreferencesAnyApplication);
        CFPreferencesGetAppBooleanValue(key.0, kCFPreferencesAnyApplication, &raw mut valid)
    };
    on || valid == 0 // it is on until somebody changes it
}

impl Reader {
    pub fn new(gate: Arc<Gate>, layout: Arc<KeyboardLayout>) -> Reader {
        let tap = std::ptr::null();
        Reader { gate, layout, held: 0, dead: 0, swipe: None, natural: natural_scrolling, tap }
    }

    /// Whether to keep the event from this Mac.
    pub fn keep(&mut self, kind: u32, event: Ref) -> bool {
        match kind {
            TAP_TIMED_OUT | TAP_STOPPED_BY_USER => {
                // SAFETY: the tap is alive, for it called this.
                unsafe { CGEventTapEnable(self.tap, true) }
                self.swipe = None; // its end may have gone by
                self.catch_up();
                false
            }
            _ if field(event, USER_DATA) == MARK => false,
            MOVED | LEFT_DRAGGED | RIGHT_DRAGGED | OTHER_DRAGGED => {
                // SAFETY: a live event.
                let at = unsafe { CGEventGetLocation(event) };
                let (dx, dy) = (field(event, DELTA_X), field(event, DELTA_Y));
                self.gate.moved(at.x, at.y, dx as f64, dy as f64)
            }
            LEFT_DOWN | RIGHT_DOWN | OTHER_DOWN | LEFT_UP | RIGHT_UP | OTHER_UP => {
                let down = matches!(kind, LEFT_DOWN | RIGHT_DOWN | OTHER_DOWN);
                match field(event, BUTTON_NUMBER) + 1 {
                    button @ 1..=5 => self.gate.button(button as u8, down, self.mods()),
                    _ => self.gate.remote(),
                }
            }
            SCROLL => {
                let (dx, dy) = if field(event, SCROLL_CONTINUOUS) != 0 {
                    let notches = 120.0 / f64::from(POINTS_PER_NOTCH);
                    (
                        field(event, SCROLL_POINTS_X) as f64 * notches,
                        field(event, SCROLL_POINTS_Y) as f64 * notches,
                    )
                } else {
                    (
                        field(event, SCROLL_LINES_X) as f64 * 120.0,
                        field(event, SCROLL_LINES_Y) as f64 * 120.0,
                    )
                };
                self.gate.wheel(dx, dy)
            }
            DOCK_GESTURE => self.swipe(event),
            SYSTEM_DEFINED => match media::read(event) {
                Some((usage, down, repeat)) => self.gate.key(Key {
                    usage,
                    down,
                    repeat,
                    dead: false,
                    mods: self.mods(),
                    char: String::new(),
                }),
                None => false,
            },
            KEY_DOWN | KEY_UP | FLAGS_CHANGED => self.key(kind, event),
            _ => false,
        }
    }

    fn swipe(&mut self, event: Ref) -> bool {
        if field(event, GESTURE_KIND) != DOCK_SWIPE {
            return self.gate.remote();
        }
        let phase = field(event, GESTURE_PHASE);
        if phase == PHASE_BEGAN {
            self.swipe = None; // the end of the last one may have been missed
        }
        let remote = self.gate.remote();
        // One whose beginning was missed may have been told already.
        let unseen = Swipe { away: remote, told: phase != PHASE_BEGAN };
        let mut swipe = self.swipe.take().unwrap_or(unseen);
        if !swipe.told && phase != PHASE_CANCELLED {
            if let Some(way) = self.way(event, phase == PHASE_ENDED) {
                swipe.told = true;
                if swipe.away == remote {
                    self.gate.swipe(way);
                }
            }
        }
        let away = swipe.away;
        if phase != PHASE_ENDED && phase != PHASE_CANCELLED {
            self.swipe = Some(swipe);
        }
        away
    }

    /// Which way the fingers go, once that is clear.
    fn way(&self, event: Ref, ended: bool) -> Option<Way> {
        // SAFETY: a live event.
        let value = |field| unsafe { CGEventGetDoubleValueField(event, field) };
        let across = match field(event, SWIPE_AXIS) {
            1 => true,
            2 => false,
            _ => return None,
        };
        let far = value(SWIPE_FAR);
        let speed = value(if across { SWIPE_SPEED_ACROSS } else { SWIPE_SPEED_ALONG });
        let more = if far.abs() >= SWIPE_LEAST {
            far > 0.0
        } else if ended && speed.abs() >= FLICK_LEAST {
            speed > 0.0
        } else {
            return None;
        };
        // Left is to the next desktop, whichever way the fingers went for it.
        Some(match (across, more) {
            (true, true) => Way::Left,
            (true, false) => Way::Right,
            (false, more) if more == (self.natural)() => Way::Down,
            (false, _) => Way::Up,
        })
    }

    fn mods(&self) -> u8 {
        let held = (0..8u16).filter(|i| self.held & 1 << i != 0);
        held.fold(0, |mods, i| mods | kind(0xE0 + i))
    }

    /// While the tap was off, releases may have gone by unseen.
    fn catch_up(&mut self) {
        let (keys, buttons) = self.gate.held_away();
        for button in buttons {
            // SAFETY: a plain call.
            if !unsafe { CGEventSourceButtonState(HID_STATE, u32::from(button) - 1) } {
                self.gate.button(button, false, 0);
            }
        }
        for usage in keys {
            let code = self.layout.code(usage);
            // SAFETY: a plain call.
            if code.is_some_and(|code| unsafe { CGEventSourceKeyState(HID_STATE, code) }) {
                continue;
            }
            if is_modifier(usage) {
                self.held &= !(1 << (usage - 0xE0));
            }
            self.gate.key(Key {
                usage,
                down: false,
                repeat: false,
                dead: false,
                mods: self.mods(),
                char: String::new(),
            });
        }
    }

    fn key(&mut self, kind: u32, event: Ref) -> bool {
        // SAFETY: a live event.
        let flags = unsafe { CGEventGetFlags(event) };
        if kind == FLAGS_CHANGED {
            // Every one says which keys are down, so a missed one mends here.
            let bits = DEVICE_BITS.iter().enumerate();
            self.held =
                bits.fold(0, |held, (i, (device, _))| held | u8::from(flags & device != 0) << i);
        }
        let code = field(event, KEYCODE) as u16;
        let Some(usage) = self.layout.usage(code) else {
            return self.gate.remote(); // fn, and keys with no name elsewhere
        };
        let mut key = Key {
            usage,
            down: kind == KEY_DOWN,
            repeat: kind != FLAGS_CHANGED && field(event, AUTOREPEAT) != 0,
            dead: false,
            mods: self.mods(),
            char: String::new(),
        };
        if kind == FLAGS_CHANGED {
            if !is_modifier(usage) {
                return false; // Caps Lock
            }
            key.down = self.held & 1 << (usage - 0xE0) != 0;
        } else if key.down && self.gate.remote() && key.mods & (CTRL | GUI) == 0 {
            let state = if key.mods & SHIFT != 0 { 2 } else { 0 }
                | if flags & CAPS != 0 { 4 } else { 0 }
                | if key.mods & ALT != 0 { 8 } else { 0 };
            key.char = self.layout.translate(code, state, &mut self.dead, key.repeat);
            key.dead = key.char.is_empty() && self.dead != 0;
            if key.mods & ALT != 0 && (!key.char.is_empty() || key.dead) {
                // Option here is what AltGr is there.
                key.mods = key.mods & !ALT | ALTGR;
            }
        }
        self.gate.key(key)
    }
}
