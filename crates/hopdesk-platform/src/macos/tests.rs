//! The Mac code against the real system, without touching the user's screen:
//! nothing here moves the pointer, clicks, types into an app or uses the
//! general clipboard.
//!
//! Reading the keyboard layout aborts the process off the main thread, and
//! tests do not run there. So these use an empty layout, and
//! `tests/mac_main.rs` covers the real one.

use std::sync::{Arc, Mutex};

use hopdesk_core::gate::{Event, Gate};
use hopdesk_core::keymap::named;
use hopdesk_core::wire::Way;
use objc2_app_kit::NSPasteboardTypeString;
use objc2_foundation::NSString;

use super::clipboard::MacClipboard;
use super::inject::MacInject;
use super::tap::Reader;
use super::*;
use crate::{Clip, MARK};

type Posted = Arc<Mutex<Vec<Owned>>>;

fn injector() -> (MacInject, Posted) {
    let posted = Posted::default();
    let keep = posted.clone();
    let inject = MacInject::posting(Arc::default(), move |event| {
        keep.lock().unwrap().push(event);
    });
    (inject, posted)
}

fn field(event: &Owned, field: u32) -> i64 {
    unsafe { CGEventGetIntegerValueField(event.0, field) }
}

fn usage(name: &str) -> u16 {
    named(name).unwrap()
}

#[test]
fn there_is_a_monitor() {
    let screens = Mac::new(Arc::default()).monitors();
    assert!(!screens.is_empty() && screens.iter().all(|m| m.w > 0 && m.h > 0));
}

#[test]
fn injected_keys_are_marked_and_carry_only_our_modifiers() {
    let (mut inject, posted) = injector();
    inject.key(usage("LShift"), true, false);
    inject.key(usage("Left"), true, true);
    inject.key(usage("LShift"), false, false);
    inject.text("é😀");
    let posted = posted.lock().unwrap();
    assert!(posted.iter().all(|e| field(e, USER_DATA) == MARK));
    let flags = |i: usize| unsafe { CGEventGetFlags(posted[i].0) };
    assert_eq!(unsafe { CGEventGetType(posted[0].0) }, FLAGS_CHANGED);
    assert_ne!(flags(1) & SHIFT_FLAG, 0);
    assert_ne!(flags(1) & NUMERIC_PAD, 0);
    assert_eq!(field(&posted[1], AUTOREPEAT), 1);
    assert_eq!(flags(2) & SHIFT_FLAG, 0);
    let (mut text, mut length) = ([0u16; 8], 0);
    unsafe { CGEventKeyboardGetUnicodeString(posted[3].0, 8, &mut length, text.as_mut_ptr()) };
    assert_eq!(String::from_utf16_lossy(&text[..length as usize]), "é😀");
}

#[test]
fn injected_clicks_count_and_drags_are_drags() {
    let (mut inject, posted) = injector();
    inject.move_to(50, 60);
    for _ in 0..2 {
        inject.button(1, true);
        inject.button(1, false);
    }
    inject.button(1, true);
    inject.move_to(70, 60);
    let posted = posted.lock().unwrap();
    let kinds: Vec<u32> = posted.iter().map(|e| unsafe { CGEventGetType(e.0) }).collect();
    assert_eq!((kinds[0], kinds[6]), (MOVED, LEFT_DRAGGED));
    let counts: Vec<i64> = posted[1..6].iter().map(|e| field(e, CLICK_STATE)).collect();
    assert_eq!(counts, [1, 1, 2, 2, 3]);
    assert_eq!(field(&posted[6], DELTA_X), 20);
}

#[test]
fn small_scrolls_add_up() {
    let (mut inject, posted) = injector();
    for _ in 0..12 {
        inject.scroll(0, -1); // a third of a point each
    }
    let posted = posted.lock().unwrap();
    let total: i64 = posted.iter().map(|e| field(e, SCROLL_POINTS_Y)).sum();
    assert_eq!(total, -4);
}

#[test]
fn a_media_key_survives_the_trip_through_an_event() {
    let (mut inject, posted) = injector();
    inject.key(usage("VolumeUp"), true, false);
    inject.key(usage("Play"), false, false);
    let posted = posted.lock().unwrap();
    assert!(posted.iter().all(|e| field(e, USER_DATA) == MARK));
    assert_eq!(unsafe { CGEventGetType(posted[0].0) }, SYSTEM_DEFINED);
    assert_eq!(media::read(posted[0].0), Some((usage("VolumeUp"), true, false)));
    assert_eq!(media::read(posted[1].0), Some((usage("Play"), false, false)));
}

#[test]
fn the_tap_turns_events_into_keys() {
    let gate = Arc::new(Gate::default());
    gate.set_remote(true);
    let mut reader = Reader::new(gate.clone(), Arc::default());
    let mut feed = |code: u16, flags: u64| {
        let event = Owned(unsafe { CGEventCreateKeyboardEvent(std::ptr::null(), code, true) });
        unsafe { CGEventSetFlags(event.0, flags) };
        reader.keep(unsafe { CGEventGetType(event.0) }, event.0)
    };
    assert!(feed(0x38, SHIFT_FLAG | 0x2));
    assert!(feed(0x00, SHIFT_FLAG | 0x2));
    assert!(feed(0x7B, NUMERIC_PAD));
    let events = gate.drain().into_iter();
    let keys: Vec<(u16, u8)> = events
        .map(|e| match e {
            Event::Key(key) => (key.usage, key.mods),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(keys, [(usage("LShift"), 1), (usage("A"), 1), (usage("Left"), 1)]);
}

fn dock_swipe(axis: i64, phase: i64, far: f64, speed: f64) -> Owned {
    let event = Owned(unsafe { CGEventCreate(std::ptr::null()) });
    unsafe {
        CGEventSetType(event.0, DOCK_GESTURE);
        CGEventSetIntegerValueField(event.0, GESTURE_KIND, DOCK_SWIPE);
        CGEventSetIntegerValueField(event.0, SWIPE_AXIS, axis);
        CGEventSetIntegerValueField(event.0, GESTURE_PHASE, phase);
        CGEventSetDoubleValueField(event.0, SWIPE_FAR, far);
        let field = if axis == 1 { SWIPE_SPEED_ACROSS } else { SWIPE_SPEED_ALONG };
        CGEventSetDoubleValueField(event.0, field, speed);
    }
    event
}

#[test]
fn a_dock_swipe_is_told_once_and_stays_from_this_mac() {
    let gate = Arc::new(Gate::default());
    gate.set_remote(true);
    let mut reader = Reader::new(gate.clone(), Arc::default());
    reader.natural = || true;
    let mut feed =
        |axis, phase, far, speed| reader.keep(DOCK_GESTURE, dock_swipe(axis, phase, far, speed).0);
    // As a real one went.
    assert!(feed(1, PHASE_BEGAN, -0.029, 0.0));
    assert!(feed(1, 2, -0.084, 0.0));
    assert!(gate.drain().is_empty());
    assert!(feed(1, 2, -0.121, 0.0));
    assert!(feed(1, 2, -0.31, 0.0));
    assert!(feed(1, PHASE_ENDED, -0.31, -4.2));
    assert_eq!(gate.drain(), [Event::Swipe(Way::Right)]);
    // Short but quick, and short and slow.
    assert!(feed(2, PHASE_BEGAN, 0.02, 0.0));
    assert!(feed(2, PHASE_ENDED, 0.05, 3.0));
    assert!(feed(2, PHASE_BEGAN, 0.02, 0.0));
    assert!(feed(2, PHASE_ENDED, 0.05, 0.1));
    assert_eq!(gate.drain(), [Event::Swipe(Way::Down)]);
    // Called off, which no speed makes a swipe.
    assert!(feed(2, PHASE_BEGAN, 0.02, 0.0));
    assert!(feed(2, PHASE_CANCELLED, 0.3, 3.0));
    assert!(gate.drain().is_empty());
}

#[test]
fn a_dock_swipe_goes_the_way_that_it_does_here() {
    let ways = |natural| {
        let gate = Arc::new(Gate::default());
        gate.set_remote(true);
        let mut reader = Reader::new(gate.clone(), Arc::default());
        reader.natural = natural;
        for (axis, far) in [(1, 0.3), (1, -0.3), (2, 0.3), (2, -0.3)] {
            reader.keep(DOCK_GESTURE, dock_swipe(axis, PHASE_BEGAN, far, 0.0).0);
            reader.keep(DOCK_GESTURE, dock_swipe(axis, PHASE_ENDED, far, 0.0).0);
        }
        Vec::from(gate.drain())
    };
    let told = |ways: [Way; 4]| ways.map(Event::Swipe);
    assert_eq!(ways(|| true), told([Way::Left, Way::Right, Way::Down, Way::Up]));
    assert_eq!(ways(|| false), told([Way::Left, Way::Right, Way::Up, Way::Down]));
}

#[test]
fn a_swipe_whose_beginning_was_missed_is_not_told() {
    let gate = Arc::new(Gate::default());
    gate.set_remote(true);
    let mut reader = Reader::new(gate.clone(), Arc::default());
    let mut feed = |phase| reader.keep(DOCK_GESTURE, dock_swipe(1, phase, 0.3, 0.0).0);
    assert!(feed(2) && feed(PHASE_ENDED));
    assert!(gate.drain().is_empty());
    assert!(feed(PHASE_BEGAN) && feed(PHASE_ENDED));
    assert_eq!(gate.drain(), [Event::Swipe(Way::Left)]);
}

#[test]
fn a_swipe_ends_on_the_side_where_it_began() {
    let gate = Arc::new(Gate::default());
    let mut reader = Reader::new(gate.clone(), Arc::default());
    let mut feed = |phase, far| reader.keep(DOCK_GESTURE, dock_swipe(1, phase, far, 0.0).0);
    assert!(!feed(PHASE_BEGAN, 0.02));
    gate.set_remote(true);
    assert!(!feed(2, 0.3) && !feed(PHASE_ENDED, 0.3));
    assert!(feed(PHASE_BEGAN, 0.02));
    gate.set_remote(false);
    assert!(feed(2, 0.3) && feed(PHASE_ENDED, 0.3));
    assert!(!feed(PHASE_BEGAN, 0.02));
    assert!(gate.drain().is_empty());
}

#[test]
fn our_own_events_pass_the_tap_untouched() {
    let gate = Arc::new(Gate::default());
    gate.set_remote(true);
    let mut reader = Reader::new(gate.clone(), Arc::default());
    let (mut inject, posted) = injector();
    inject.key(usage("A"), true, false);
    inject.move_to(3, 4);
    for event in posted.lock().unwrap().iter() {
        assert!(!reader.keep(unsafe { CGEventGetType(event.0) }, event.0));
    }
    assert!(gate.drain().is_empty());
}

#[test]
fn text_and_images_survive_the_clipboard_and_a_secret_is_not_read() {
    let clipboard = MacClipboard::named("org.hopdesk.test");
    let before = clipboard.change();
    clipboard.write(&Clip::Text("héllo".into()));
    assert!(clipboard.read() == Some(Clip::Text("héllo".into())));
    assert_ne!(clipboard.change(), before);
    let png = Clip::Png(crate::image::png(1, 1, &[1, 2, 3, 255]).unwrap());
    clipboard.write(&png);
    assert!(clipboard.read() == Some(png));
    // A name that an address has to spell out.
    let folder = std::env::temp_dir().canonicalize().unwrap();
    let files = Clip::Files(vec![folder.join("ü 100%#.txt"), folder.join("b")]);
    clipboard.write(&files);
    assert!(clipboard.read() == Some(files));
    let board = clipboard.board();
    board.clearContents();
    unsafe {
        board.setString_forType(&NSString::from_str("hunter2"), NSPasteboardTypeString);
        let concealed = NSString::from_str("org.nspasteboard.ConcealedType");
        board.setString_forType(&NSString::new(), &concealed);
    }
    assert!(clipboard.read().is_none());
    board.clearContents();
}
