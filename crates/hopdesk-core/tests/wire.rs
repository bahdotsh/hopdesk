use hopdesk_core::wire::{DragStep, Frame, Hello, Key, Os, Screen, Way, ALT, SHIFT};

fn key(char: &str) -> Key {
    Key { usage: 4, down: true, repeat: true, dead: false, mods: SHIFT, char: char.into() }
}

fn frames() -> Vec<Frame> {
    let released =
        Key { usage: 0xE0, down: false, repeat: false, dead: true, mods: 0, char: "".into() };
    let screen = |x, w, h, scale| Screen { x, y: 0, w, h, scale };
    vec![
        Frame::Pointer { session: 7, x: -640, y: i32::MAX },
        Frame::Scroll { session: 7, x: 0, y: -120 },
        Frame::Key { session: u32::MAX, x: 1, y: 2, key: key("Ä") },
        Frame::Key { session: 1, x: 0, y: 0, key: released },
        Frame::Button { session: 1, x: 5, y: 6, button: 3, down: true, mods: ALT },
        Frame::Enter { session: 9, x: 10, y: 20 },
        Frame::Leave { session: 9 },
        Frame::Claim { session: 9, owner: "off1abc".into() },
        Frame::Hello(Hello {
            os: Os::Macos,
            name: "Büro".into(),
            session: 3,
            monitors: vec![screen(0, 1512, 982, 2.0), screen(-1920, 1920, 1080, 1.0)],
        }),
        Frame::Ping { echo: true, reliable: false, n: 5, stamp: 1 << 63 },
    ]
}

#[test]
fn a_frame_survives_the_wire() {
    for frame in frames() {
        assert_eq!(Frame::decode(&frame.encode().unwrap()), Some(frame));
    }
}

/// The bytes the Python version writes, so the two can talk to each other.
#[test]
fn the_bytes_are_the_ones_version_one_has_always_had() {
    let hex =
        |f: &Frame| f.encode().unwrap().iter().map(|b| format!("{b:02x}")).collect::<String>();
    let all = frames();
    let want = include_str!("frames.txt");
    let got: Vec<String> = all[..8].iter().chain(&all[9..]).map(hex).collect();
    assert_eq!(got, want.lines().take(9).collect::<Vec<_>>());
    let hello: Vec<u8> = {
        let line = want.lines().nth(9).unwrap();
        (0..line.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&line[i..i + 2], 16).unwrap())
            .collect()
    };
    assert_eq!(Frame::decode(&hello).as_ref(), Some(&all[8]));
}

#[test]
fn what_is_said_about_a_drag_reads_as_it_was_written() {
    for step in [DragStep::Ask, DragStep::Found, DragStep::Haul, DragStep::Carry, DragStep::Forget]
    {
        let frame = Frame::Drag { session: 7, step, device: "off1abc".into() };
        let bytes = frame.encode().unwrap();
        assert_eq!(Frame::decode(&bytes), Some(frame));
        assert_eq!(Frame::decode(&bytes[..6]), None);
    }
    assert_eq!(Frame::decode(&[1, 10, 0, 0, 0, 7, 5]), None);
}

#[test]
fn a_swipe_reads_as_it_was_written() {
    for (n, way) in [Way::Up, Way::Down, Way::Left, Way::Right].into_iter().enumerate() {
        let frame = Frame::Swipe { session: 7, way };
        assert_eq!(frame.encode().unwrap(), [1, 11, 0, 0, 0, 7, n as u8]);
        assert_eq!(Frame::decode(&frame.encode().unwrap()), Some(frame));
    }
    assert_eq!(Frame::decode(&[1, 11, 0, 0, 0, 7, 4]), None);
    assert_eq!(Frame::decode(&[1, 11, 0, 0, 0, 7]), None);
}

#[test]
fn only_a_phone_has_no_screens() {
    let hello = |os, monitors| {
        Frame::decode(&Frame::Hello(Hello { os, name: "x".into(), session: 0, monitors }).encode()?)
    };
    let one = || vec![Screen { x: 0, y: 0, w: 10, h: 10, scale: 1.0 }];
    assert!(hello(Os::Android, vec![]).is_some() && hello(Os::Linux, one()).is_some());
    assert!(hello(Os::Android, one()).is_none() && hello(Os::Linux, vec![]).is_none());
}

#[test]
fn a_cut_or_newer_frame_is_dropped_not_guessed() {
    for frame in frames() {
        let mut data = frame.encode().unwrap();
        for size in 0..if matches!(frame, Frame::Claim { .. }) { 6 } else { 2 } {
            assert_eq!(Frame::decode(&data[..size]), None);
        }
        if !matches!(frame, Frame::Claim { .. } | Frame::Key { .. }) {
            assert_eq!(Frame::decode(&data[..data.len() - 1]), None);
            let longer: Vec<u8> = data.iter().copied().chain([0]).collect();
            assert_eq!(Frame::decode(&longer), None);
        }
        data[0] = 2;
        assert_eq!(Frame::decode(&data), None);
    }
}

#[test]
fn junk_never_panics() {
    let mut seed = 1u64;
    for kind in 0..12u8 {
        for size in [0, 1, 4, 12, 40, 200] {
            let mut data = vec![1, kind];
            for _ in 0..size {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                data.push((seed >> 33) as u8);
            }
            Frame::decode(&data);
        }
    }
    let deep = "[".repeat(900);
    for text in [
        "[]",
        "{}",
        "null",
        r#"["macos","x",1,[[0,0,1e999,1,1]]]"#,
        &deep,
        r#"["macos","x",1,[[0,0,0,1,1]]]"#,
        r#"["macos","x",1,[]]"#,
        r#"["beos","x",1,[[0,0,9,9,1]]]"#,
    ] {
        assert_eq!(Frame::decode(&[&[1, 8], text.as_bytes()].concat()), None, "{text}");
    }
}

#[test]
fn a_key_never_shows_in_a_log() {
    let shown = format!("{:?}", frames()[2]);
    assert!(!shown.contains('Ä') && !shown.contains("usage"), "{shown}");
}

#[test]
fn every_system_has_a_name_on_the_wire() {
    for os in [Os::Macos, Os::Windows, Os::Linux] {
        assert_eq!(Os::from_name(os.name()), Some(os));
    }
    assert_eq!(Os::from_name("beos"), None);
}
