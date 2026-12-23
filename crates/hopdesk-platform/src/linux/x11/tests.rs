//! Against a real X server. Skipped without one:
//! `xvfb-run -a -s "-screen 0 1280x1024x24 -noreset" cargo test`.

use std::time::Instant;

use hopdesk_core::gate::Event as Did;
use hopdesk_core::keymap::named;

use super::*;
use crate::Clip;

/// They share one keyboard, one pointer and one clipboard.
static ONE: Mutex<()> = Mutex::new(());

fn desk() -> Option<(X11, Arc<Gate>)> {
    if std::env::var_os("DISPLAY").is_none() {
        eprintln!("skipped: no X server");
        return None;
    }
    let gate = Arc::new(Gate::default());
    let x11 = X11::with(gate.clone(), false).unwrap();
    gate.set_monitors(x11.monitors());
    Some((x11, gate))
}

#[track_caller]
fn wait<T>(mut look: impl FnMut() -> Option<T>) -> T {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(found) = look() {
            return found;
        }
        assert!(Instant::now() < until, "it never came");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn pointer(x11: &X11) -> (i16, i16) {
    let at = x11.conn.query_pointer(x11.root).unwrap().reply().unwrap();
    (at.root_x, at.root_y)
}

fn nudge(x11: &X11, dx: i16, dy: i16) {
    // 1 means by this much, rather than to there.
    x11.conn.xtest_fake_input(MOTION_NOTIFY_EVENT, 1, CURRENT_TIME, 0, dx, dy, 0).unwrap();
    x11.conn.flush().unwrap();
}

#[test]
fn the_pointer_goes_where_it_is_told() {
    let _one = lock(&ONE);
    let Some((x11, _)) = desk() else { return };
    assert!(!x11.monitors().is_empty());
    let mut hand = x11.injector();
    for at in [(10, 20), (300, 200), (0, 0)] {
        hand.move_to(at.0, at.1);
        wait(|| (pointer(&x11) == (at.0 as i16, at.1 as i16)).then_some(()));
    }
}

#[test]
fn a_push_past_the_edge_is_seen_and_then_kept() {
    let _one = lock(&ONE);
    let Some((x11, gate)) = desk() else { return };
    x11.start_capture().unwrap();
    x11.injector().move_to(1, 100);
    gate.drain();
    nudge(&x11, -30, 0);
    let (x, dx) = wait(|| {
        gate.drain().into_iter().find_map(|e| match e {
            Did::Move { x, dx, .. } if dx < 0.0 => Some((x, dx)),
            _ => None,
        })
    });
    assert_eq!((x, dx), (0.0, -30.0));

    gate.set_remote(true);
    x11.grab();
    assert!(gate.remote(), "the grab was refused");
    nudge(&x11, 25, 7);
    let moved = wait(|| {
        gate.drain().into_iter().find_map(|e| match e {
            Did::Move { dx, dy, .. } => Some((dx, dy)),
            _ => None,
        })
    });
    assert_eq!(moved, (25.0, 7.0));

    let mut hand = x11.injector();
    let a = named("A").unwrap();
    hand.key(a, true, false);
    hand.key(a, false, false);
    hand.button(3, true);
    hand.button(3, false);
    hand.scroll(0, 60);
    hand.scroll(0, 60);
    let mut seen = Vec::new();
    wait(|| {
        seen.extend(gate.drain());
        seen.iter().any(|e| matches!(e, Did::Wheel { .. })).then_some(())
    });
    let keys: Vec<_> = seen
        .iter()
        .filter_map(|e| match e {
            Did::Key(k) => Some((k.usage, k.down, k.char.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(keys, [(a, true, "a".into()), (a, false, String::new())]);
    assert!(seen.contains(&Did::Click { button: 3, down: true, mods: 0 }));
    assert!(seen.contains(&Did::Wheel { dx: 0.0, dy: 120.0 }));

    gate.set_remote(false);
    x11.ungrab(50, 60);
    wait(|| (pointer(&x11) == (50, 60)).then_some(()));
    x11.stop_capture();
}

#[test]
fn a_held_key_repeats_while_it_is_away() {
    let _one = lock(&ONE);
    let Some((x11, gate)) = desk() else { return };
    x11.start_capture().unwrap();
    gate.set_remote(true);
    x11.grab();
    let mut hand = x11.injector();
    let b = named("B").unwrap();
    hand.key(b, true, false);
    let repeats = |e: &Did| matches!(e, Did::Key(k) if k.usage == b && k.repeat && k.char == "b");
    wait(|| gate.drain().iter().any(repeats).then_some(()));
    hand.key(b, false, false);
    gate.set_remote(false);
    x11.ungrab(5, 5);
    x11.stop_capture();
}

#[test]
fn input_we_made_is_not_captured() {
    let _one = lock(&ONE);
    let Some((mut x11, gate)) = desk() else { return };
    x11.skip_made = true;
    x11.start_capture().unwrap();
    gate.set_watching(true);
    let mut hand = x11.injector();
    hand.move_to(7, 7);
    hand.key(named("A").unwrap(), true, false);
    hand.key(named("A").unwrap(), false, false);
    wait(|| (pointer(&x11) == (7, 7)).then_some(()));
    std::thread::sleep(Duration::from_millis(100));
    assert!(gate.drain().is_empty());
}

#[test]
fn a_grab_somebody_else_has_gives_the_input_back() {
    let _one = lock(&ONE);
    let (Some((x11, gate)), Some((other, _))) = (desk(), desk()) else { return };
    assert!(other.try_grab().unwrap());
    gate.set_remote(true);
    x11.grab();
    assert!(!gate.remote());
    other.try_ungrab(1, 1).unwrap();
}

/// A window with the keyboard, and what is typed into it as xkb reads it.
#[test]
fn any_character_can_be_typed() {
    let _one = lock(&ONE);
    let Some((x11, _)) = desk() else { return };
    let (reader, screen) = RustConnection::connect(None).unwrap();
    let screen = &reader.setup().roots[screen];
    let window = reader.generate_id().unwrap();
    let look = CreateWindowAux::new().event_mask(CoreMask::KEY_PRESS).override_redirect(1);
    let (class, visual) = (WindowClass::INPUT_OUTPUT, screen.root_visual);
    reader.create_window(0, window, screen.root, 0, 0, 9, 9, 0, class, visual, &look).unwrap();
    reader.map_window(window).unwrap().check().unwrap();
    let to = x11rb::protocol::xproto::InputFocus::POINTER_ROOT;
    reader.set_input_focus(to, window, CURRENT_TIME).unwrap().check().unwrap();

    let mut hand = x11.injector();
    hand.key(named("LShift").unwrap(), true, false);
    hand.text("aB2字é");
    hand.key(named("LShift").unwrap(), false, false);
    let mut typed = String::new();
    wait(|| {
        while let Some(event) = reader.poll_for_event().unwrap() {
            let Event::KeyPress(e) = event else { continue };
            let map = reader.get_keyboard_mapping(e.detail, 1).unwrap().reply().unwrap();
            let shift = usize::from(u16::from(e.state) & 1);
            let sym = map.keysyms[shift];
            let text = xkbcommon::xkb::keysym_to_utf8(sym.into());
            typed.push_str(text.trim_end_matches('\0'));
        }
        (typed.chars().count() >= 5).then_some(())
    });
    assert_eq!(typed, "aB2字é");
}

#[test]
fn copied_text_files_and_large_pictures_go_from_one_program_to_another() {
    let _one = lock(&ONE);
    let (Some((a, _)), Some((b, _))) = (desk(), desk()) else { return };
    let (a, b) = (a.clipboard(), b.clipboard());
    let picture = (0..3_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let files = Clip::Files(vec!["/a b/ü%.txt".into(), "/c".into()]);
    for clip in [Clip::Text("grüße\n字".into()), Clip::Png(picture), files] {
        let before = b.change();
        a.write(&clip);
        wait(|| (b.change() != before).then_some(()));
        assert!(b.read() == Some(clip), "it came out different");
    }
    b.write(&Clip::Text("mine".into()));
    wait(|| (a.read() == Some(Clip::Text("mine".into()))).then_some(()));
}
