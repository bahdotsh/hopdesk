use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::Arc;

use hopdesk_core::gate::{Event, Gate};
use hopdesk_core::keymap::named;
use hopdesk_core::layout::Monitor;
use hopdesk_core::wire::{Key, Way, ALT, CTRL, SHIFT};

fn key(name: &str, down: bool, repeat: bool, mods: u8) -> Key {
    Key { usage: named(name).unwrap(), down, repeat, dead: false, mods, char: String::new() }
}

fn gate(remote: bool, watching: bool) -> Gate {
    let g = Gate::default();
    g.set_monitors(vec![Monitor::new(0, 0, 100, 100, 1.0)]);
    g.set_remote(remote);
    g.set_watching(watching);
    g
}

fn moved(x: f64, dx: f64) -> Event {
    Event::Move { x, y: 50.0, dx, dy: 0.0 }
}

#[test]
fn local_typing_is_never_even_queued() {
    let g = gate(false, false);
    assert!(!g.key(key("A", true, false, 0)) && !g.key(key("A", false, false, 0)));
    assert!(!g.button(1, true, 0) && !g.moved(50., 50., 3., 3.));
    assert!(g.drain().is_empty());
}

#[test]
fn a_controlled_device_learns_of_activity_but_not_of_the_key() {
    let g = gate(false, true);
    assert!(!g.key(key("A", true, false, 0)));
    assert_eq!(g.drain(), [Event::Activity]);
}

#[test]
fn a_swipe_goes_where_the_input_goes() {
    assert!(gate(true, false).swipe(Way::Up));
    for (remote, watching, event) in [
        (true, false, Some(Event::Swipe(Way::Up))),
        (false, true, Some(Event::Activity)),
        (false, false, None),
    ] {
        let g = gate(remote, watching);
        assert_eq!(g.swipe(Way::Up), remote);
        assert_eq!(g.drain().into_iter().next(), event);
    }
}

#[test]
fn only_a_push_at_an_edge_is_reported() {
    let g = gate(false, false);
    g.moved(99.9, 50., -3., 0.);
    assert!(g.drain().is_empty());
    g.moved(99.9, 50., 3., 0.);
    assert_eq!(g.drain(), [moved(99.9, 3.)]);
    g.button(1, true, 0); // a drag against the edge stays
    g.moved(99.9, 50., 3., 0.);
    assert!(g.drain().is_empty());
}

#[test]
fn a_drag_against_an_edge_is_reported_where_drags_can_be_taken() {
    let g = gate(false, false);
    g.set_drags(true);
    g.button(1, true, 0);
    g.moved(50., 50., 3., 0.);
    g.moved(99.9, 50., 3., 0.);
    g.moved(99.9, 50., 2., 0.);
    let push = Event::Drag { x: 99.9, y: 50., dx: 5., dy: 0. };
    assert_eq!(g.drain(), [Event::Held(true), push]);
    g.button(2, true, 0); // two buttons are no drag of files
    g.moved(99.9, 50., 3., 0.);
    g.button(2, false, 0);
    assert!(!g.button(1, false, 0));
    assert_eq!(g.drain(), [Event::Held(false)]);

    // It goes to another device, comes back, and is let go of here.
    g.button(1, true, 0);
    assert!(g.send_button_away());
    g.drain();
    assert!(g.button(1, false, 0), "the release belongs to the press");
    assert_eq!(g.drain(), [Event::Click { button: 1, down: false, mods: 0 }]);

    // Let go of just before: nothing is held there.
    g.button(1, true, 0);
    g.button(1, false, 0);
    assert!(!g.send_button_away() && g.held_away().1.is_empty());
}

#[test]
fn a_release_goes_where_its_press_went() {
    let g = gate(false, false);
    assert!(!g.key(key("LShift", true, false, 0))); // pressed here
    g.set_remote(true);
    assert!(g.key(key("LShift", true, true, 0)));
    assert!(g.key(key("B", true, false, 0))); // pressed there
    assert!(!g.key(key("LShift", false, false, 0))); // let go here, and there too
    g.set_remote(false);
    assert!(g.key(key("B", true, true, 0))); // must not start typing here
    assert!(g.key(key("B", false, false, 0)));
    let want = [Event::Key(key("B", true, false, 0)), Event::Key(key("LShift", false, false, 0))];
    assert_eq!(g.drain(), want);
}

#[test]
fn the_hotkey_gives_input_back_before_anything_else_runs() {
    let g = Arc::new(gate(true, false));
    let calls = Arc::new(AtomicUsize::new(0));
    let (seen, inner) = (calls.clone(), Arc::downgrade(&g));
    g.connect(
        || {},
        move || {
            assert!(!inner.upgrade().unwrap().remote());
            seen.fetch_add(1, SeqCst);
        },
    );
    assert!(g.key(key("Esc", true, false, CTRL | ALT | SHIFT)));
    assert_eq!(calls.load(SeqCst), 1);
    assert!(!g.remote());
    assert_eq!(g.drain(), [Event::Hotkey]);
    assert!(!g.key(key("A", true, false, 0)));
    assert!(g.key(key("Esc", false, false, 0)));
}

#[test]
fn moves_pile_up_into_one_but_never_past_a_click() {
    let g = gate(true, false);
    let wakes = Arc::new(AtomicUsize::new(0));
    let count = wakes.clone();
    g.connect(
        move || {
            count.fetch_add(1, SeqCst);
        },
        || {},
    );
    g.moved(5., 50., 1., 0.);
    g.moved(5., 50., 2., 0.);
    g.button(1, true, 0);
    g.moved(5., 50., 4., 0.);
    let click = Event::Click { button: 1, down: true, mods: 0 };
    assert_eq!(g.drain(), [moved(5., 3.), click, moved(5., 4.)]);
    assert_eq!(wakes.load(SeqCst), 1);
}

#[test]
fn caps_lock_stays_with_its_keyboard() {
    let g = gate(true, false);
    assert!(!g.key(key("CapsLock", true, false, 0)));
    assert!(g.drain().is_empty());
}

#[test]
fn a_system_that_takes_the_input_back_ends_control_once() {
    let gate = Gate::default();
    gate.taken_back();
    assert!(gate.drain().is_empty());
    gate.set_remote(true);
    gate.taken_back();
    gate.taken_back();
    assert!(!gate.remote());
    assert_eq!(gate.drain(), [Event::Hotkey]);
}
