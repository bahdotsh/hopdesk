use hopdesk_core::layout::{nearest, Desk, Monitor, Places, Side, Spot};

fn m(x: i32, y: i32, w: i32, h: i32, scale: f64) -> Monitor {
    Monitor::new(x, y, w, h, scale)
}

fn mac() -> Vec<Monitor> {
    vec![m(0, 0, 1500, 1000, 1.0)]
}

fn pc() -> Vec<Monitor> {
    vec![m(0, 0, 3840, 2160, 2.0)] // looks 1920 by 1080
}

type Row = (&'static str, Vec<Monitor>, Option<(f64, f64)>);

fn make(rows: Vec<Row>) -> Desk {
    let places: Places = rows.iter().filter_map(|(n, _, p)| Some((n.to_string(), (*p)?))).collect();
    let screens: Vec<_> = rows.into_iter().map(|(n, m, _)| (n.to_string(), m)).collect();
    Desk::new(&screens, &places)
}

fn desk(place: Option<(f64, f64)>) -> Desk {
    make(vec![("mac", mac(), Some((0.0, 0.0))), ("pc", pc(), place)])
}

fn near(a: f64, b: f64, by: f64) {
    assert!((a - b).abs() <= by, "{a} is not within {by} of {b}");
}

#[test]
fn a_new_device_goes_on_the_right() {
    assert_eq!(desk(None).place("pc"), Some((1500.0, 0.0)));
}

#[test]
fn it_crosses_only_where_screens_touch() {
    for (place, start, push, device) in [
        ((1500., 0.), (1499., 500.), (5., 0.), "pc"),
        ((-1920., 0.), (0., 500.), (-5., 0.), "pc"),
        ((0., -1080.), (700., 0.), (0., -5.), "pc"),
        ((0., 1000.), (700., 999.), (0., 5.), "pc"),
        ((1500., 0.), (0., 500.), (-5., 0.), "mac"), // nothing on that side
        ((1500., 600.), (1499., 500.), (5., 0.), "mac"), // it starts lower down
        ((1503., 0.), (1499., 500.), (5., 0.), "pc"), // dragged not quite against
        ((1600., 0.), (1499., 500.), (5., 0.), "mac"), // a real gap
    ] {
        let to = desk(Some(place)).step(&Spot::new("mac", start.0, start.1), push.0, push.1, false);
        assert_eq!(to.device, device, "{place:?} {start:?} {push:?}");
    }
}

#[test]
fn it_lands_at_the_same_height_and_in_the_other_devices_pixels() {
    let spot = desk(None).step(&Spot::new("mac", 1499., 500.), 11., 0., false);
    assert_eq!(spot.device, "pc");
    near(spot.x, 20., 2.5);
    near(spot.y, 1000., 0.001);
}

#[test]
fn there_and_back_is_where_it_started() {
    let d = desk(None);
    let there = d.step(&Spot::new("mac", 1490., 321.), 60., 7., false);
    let back = d.step(&there, -60., -7., false);
    assert_eq!(back.device, "mac");
    near(back.x, 1490., 1.1); // an edge costs a pixel
    near(back.y, 321., 1.1);
}

#[test]
fn it_slides_along_an_edge() {
    let spot = desk(None).step(&Spot::new("mac", 5., 500.), -50., 40., false);
    assert_eq!((spot.device.as_str(), spot.x, spot.y.round()), ("mac", 0., 540.));
}

#[test]
fn a_drag_stays_on_its_device() {
    let spot = desk(None).step(&Spot::new("mac", 1499., 500.), 200., 0., true);
    assert_eq!((spot.device.as_str(), spot.x.round()), ("mac", 1499.));
}

#[test]
fn a_flick_goes_through_a_whole_screen() {
    let three = make(vec![
        ("a", mac(), Some((0., 0.))),
        ("b", vec![m(0, 0, 100, 1000, 1.)], Some((1500., 0.))),
        ("c", mac(), Some((1600., 0.))),
    ]);
    assert_eq!(three.step(&Spot::new("a", 1490., 10.), 300., 0., false).device, "c");
}

fn two() -> Vec<Monitor> {
    vec![m(0, 0, 1500, 1000, 1.), m(-1000, 200, 1000, 800, 1.)]
}

#[test]
fn several_monitors_of_one_device() {
    let d = make(vec![("mac", two(), Some((0., 0.))), ("pc", pc(), Some((-1920., 0.)))]);
    let inner = d.step(&Spot::new("mac", 2., 500.), -10., 0., false);
    assert_eq!(inner.device, "mac");
    near(inner.x, -8., 1.);
    assert_eq!(d.step(&Spot::new("mac", -999., 500.), -10., 0., false).device, "pc");
    // Left of the main monitor there is nothing above y=200 on this device.
    let top = d.step(&Spot::new("mac", 2., 50.), -10., 0., false);
    assert_eq!((top.device.as_str(), top.x), ("mac", 0.));
}

#[test]
fn nothing_ever_lands_outside_a_monitor() {
    let d = make(vec![
        ("mac", two(), Some((0., 0.))),
        ("pc", pc(), Some((2500., 30.))),
        ("x", mac(), Some((400., -1000.))),
    ]);
    let mut seed = 4u64;
    let mut push = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((seed >> 33) as f64 / (1u64 << 31) as f64) * 1800. - 900.
    };
    let mut spot = Spot::new("mac", 10., 10.);
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..20_000 {
        spot = d.step(&spot, push(), push(), false);
        let on = nearest(d.monitors(&spot.device), spot.x, spot.y).unwrap();
        assert!(on.distance(spot.x, spot.y) < 1.01, "{spot:?}");
        seen.insert(spot.device.clone());
    }
    assert_eq!(seen.len(), 3);
}

#[test]
fn only_sides_with_a_device_past_them_are_open() {
    for (place, sides) in [
        ((1500., 0.), vec![Side::Right]),
        ((1503., 900.), vec![Side::Right]), // only part of it, and a small gap
        ((-1920., 0.), vec![Side::Left]),
        ((0., -1080.), vec![Side::Top]),
        ((0., 1000.), vec![Side::Bottom]),
        ((1600., 0.), vec![]),
        ((1500., 1000.), vec![]), // corner to corner
    ] {
        let open = desk(Some(place)).open_sides("mac");
        assert_eq!(open.iter().map(|(_, side)| *side).collect::<Vec<_>>(), sides, "{place:?}");
    }
    let d = make(vec![("mac", two(), Some((0., 0.))), ("pc", pc(), Some((-1920., 0.)))]);
    assert_eq!(d.open_sides("mac"), [(two()[1], Side::Left)]);
    assert_eq!(d.open_sides("pc"), [(pc()[0], Side::Right)]);
    assert_eq!(d.open_sides("nobody"), []);
}

#[test]
fn a_desk_with_nothing_on_it_moves_nothing() {
    let spot = Spot::new("mac", 1., 2.);
    assert_eq!(Desk::default().step(&spot, 5., 5., false), spot);
}
