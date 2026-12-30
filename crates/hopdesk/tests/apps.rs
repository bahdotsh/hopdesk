//! Two whole apps on this computer with pretend keyboards and screens: a Mac
//! and a Windows PC, joined by the real SDK over real sockets.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hopdesk::app::{App, Options};
use hopdesk::phone::Touch;
use hopdesk::web::Web;
use hopdesk_core::gate::Gate;
use hopdesk_core::keymap::named;
use hopdesk_core::layout::Monitor;
use hopdesk_core::session::Role;
use hopdesk_core::wire::{Key, Os, Way, CTRL, GUI, SHIFT};
use hopdesk_net::lan::PeerEntry;
use hopdesk_platform::fake::{Did, Fake, FakeClipboard, Seen};
use hopdesk_platform::phone::Phone;
use hopdesk_platform::{Clip, Clipboard, Shell};
use serde_json::{json, Value};

struct Side {
    app: Arc<App>,
    gate: Arc<Gate>,
    fake: Arc<Fake>,
}

impl Side {
    fn start(root: &Path, os: Os, peers: &[&Side]) -> Side {
        Side::with(root, os, peers, vec![Side::screen(os)])
    }

    fn screen(os: Os) -> Monitor {
        match os {
            Os::Macos => Monitor::new(0, 0, 1500, 1000, 1.0),
            _ => Monitor::new(0, 0, 3840, 2160, 2.0),
        }
    }

    fn with(root: &Path, os: Os, peers: &[&Side], monitors: Vec<Monitor>) -> Side {
        let (gate, fake) = (Arc::new(Gate::default()), Arc::new(Fake::new(os, monitors)));
        let at = |side: &&Side| {
            let port = side.app.listen_port().unwrap();
            PeerEntry::parse(&format!("127.0.0.1:{port}")).unwrap()
        };
        let app = App::start(Options {
            platform: fake.clone(),
            gate: gate.clone(),
            root: root.join(os.name()),
            key: [os as u8 + 1; 32],
            profile: os.name().into(),
            name: os.name().into(),
            listen: ([127, 0, 0, 1], 0).into(),
            peers: peers.iter().map(at).collect(),
            discovery: false,
        })
        .unwrap();
        Side { app, gate, fake }
    }

    fn role(&self) -> Role {
        self.app.live().role
    }

    fn seen(&self) -> Seen {
        self.fake.seen()
    }

    fn key(&self, name: &str, down: bool, mods: u8, char: &str) {
        self.gate.key(Key {
            usage: named(name).unwrap(),
            down,
            repeat: false,
            dead: false,
            mods,
            char: char.into(),
        });
    }

    fn copy(&self, text: &str) {
        self.fake.board.copy(Clip::Text(text.into()), false);
    }

    fn pasted(&self, text: &str) -> bool {
        self.fake.board.read() == Some(Clip::Text(text.into()))
    }

    fn is_up(&self) -> bool {
        !self.app.live().up.is_empty()
    }
}

impl Drop for Side {
    fn drop(&mut self) {
        self.app.stop();
    }
}

#[track_caller]
fn until(what: &str, check: impl FnMut() -> bool) {
    within(20, what, check);
}

/// Seconds to link and connect. It takes about 2 alone, but the engines of all
/// the tests save to one disk, and wait for each other there.
const SETUP: u64 = 60;

#[track_caller]
fn within(seconds: u64, what: &str, mut check: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(seconds);
    while !check() {
        assert!(Instant::now() < end, "never happened: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn keys(names: &[&str]) -> std::collections::BTreeSet<u16> {
    names.iter().map(|n| named(n).unwrap()).collect()
}

/// A Mac on the left of a PC at 200%, linked and connected.
fn desk(root: &Path) -> (Side, Side) {
    let mac = Side::start(root, Os::Macos, &[]);
    let pc = Side::start(root, Os::Windows, &[&mac]);
    within(SETUP, "they meet", || pc.app.state()["nearby"] == 1);
    let code = mac.app.new_code().unwrap();
    within(SETUP, "the code is taken", || pc.app.use_code(&code, false).is_ok());
    within(SETUP, "both connect", || mac.is_up() && pc.is_up());
    let both = |side: &Side| side.app.state()["desk"].as_object().unwrap().len() == 2;
    until("both know both screens", || both(&mac) && both(&pc));
    let places = json!({ mac.app.address(): [0, 0], pc.app.address(): [1500, 0] });
    let at = |side: &Side| {
        let desk = &side.app.state()["desk"];
        [desk[mac.app.address()]["place"].clone(), desk[pc.app.address()]["place"].clone()]
    };
    // Whichever of them did the first placing may still be telling the other.
    until("both agree on the places", || {
        if at(&mac)[1] != json!([1500.0, 0.0]) {
            mac.app.set_places(&places).unwrap();
        }
        std::thread::sleep(Duration::from_millis(100));
        at(&mac) == [json!([0.0, 0.0]), json!([1500.0, 0.0])] && at(&pc) == at(&mac)
    });
    (mac, pc)
}

/// The number that one shows, once the other waits for it to be typed.
fn shown(asks: &Side, other: &Side) -> String {
    let number = |side: &Side| side.app.state()["meet"]["number"].as_str().map(str::to_owned);
    let waits = || other.app.state()["meet"]["type"] == true;
    within(SETUP, "a number", || number(asks).is_some() && waits());
    assert_eq!(number(other), None, "it is not to be read there");
    number(asks).unwrap()
}

#[test]
fn a_device_that_was_found_is_linked_without_a_code() {
    let dir = tempfile::tempdir().unwrap();
    let mac = Side::start(dir.path(), Os::Macos, &[]);
    let pc = Side::start(dir.path(), Os::Windows, &[&mac]);
    let linked = |side: &Side| side.app.state()["devices"].as_array().unwrap().len() == 2;
    within(SETUP, "the PC finds the Mac", || {
        pc.app.state()["found"][0]["address"] == *mac.app.address()
    });
    assert!(pc.app.ask_device("off1nobody").is_err());

    // The one that asked gives up.
    pc.app.ask_device(mac.app.address()).unwrap();
    shown(&pc, &mac);
    assert_eq!(mac.app.state()["meet"]["name"], "windows");
    assert_eq!(mac.app.status_line(), "“windows” wants to link: open Settings");
    // The Mac was not told where the PC is, so it has it in no list. It can take
    // up what the PC asked all the same.
    assert_eq!(mac.app.state()["found"], json!([]));
    mac.app.ask_device(pc.app.address()).unwrap();
    assert_eq!(mac.app.state()["meet"]["wanted"], true);
    pc.app.answer_device(false, "").unwrap();
    until("it is over on the Mac", || mac.app.state()["meet"].is_null());
    assert!(!linked(&mac) && !linked(&pc));

    // Both say yes.
    pc.app.ask_device(mac.app.address()).unwrap();
    let number = shown(&pc, &mac);
    assert!(mac.app.answer_device(true, "another").is_err());
    assert_eq!(mac.app.state()["meet"]["type"], true, "it may be typed again");
    pc.app.answer_device(true, &number).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(!linked(&mac) && !linked(&pc), "one yes is not enough");
    mac.app.answer_device(true, &number).unwrap();
    within(SETUP, "both connect", || mac.is_up() && pc.is_up());
    assert!(linked(&mac) && linked(&pc));
    for side in [&mac, &pc] {
        let state = side.app.state();
        assert!(state["meet"].is_null() && state["link_result"]["ok"] == "yes", "{state}");
        assert_eq!(state["found"], json!([]));
    }

    // A third one that asks a linked one joins both.
    let linux = Side::start(dir.path(), Os::Linux, &[&mac, &pc]);
    within(SETUP, "it finds both", || linux.app.state()["found"].as_array().unwrap().len() == 2);
    linux.app.ask_device(mac.app.address()).unwrap();
    let number = shown(&linux, &mac);
    mac.app.answer_device(true, &number).unwrap();
    linux.app.answer_device(true, &number).unwrap();
    within(SETUP, "all three are linked", || {
        [&mac, &pc, &linux].iter().all(|s| s.app.state()["devices"].as_array().unwrap().len() == 3)
    });
}

#[test]
fn with_requests_off_nothing_shows_until_link_is_pressed_here_too() {
    let dir = tempfile::tempdir().unwrap();
    let mac = Side::start(dir.path(), Os::Macos, &[]);
    let pc = Side::start(dir.path(), Os::Windows, &[&mac]);
    mac.app.change_settings(&json!({ "requests": false }));
    assert_eq!(mac.app.state()["settings"]["requests"], false);
    within(SETUP, "it finds the Mac", || pc.app.ask_device(mac.app.address()).is_ok());
    within(SETUP, "the PC is told", || pc.app.state()["meet"]["busy"] == true);
    assert!(mac.app.state()["meet"].is_null());
    assert_eq!(mac.app.status_line(), "No device connected");
    // The PC goes on asking. It is in no list on the Mac, so let it ask there.
    mac.app.change_settings(&json!({ "requests": true }));
    shown(&pc, &mac);
}

#[test]
fn a_request_that_ends_with_a_wrong_code_counts_as_a_guess() {
    let dir = tempfile::tempdir().unwrap();
    let mac = Side::start(dir.path(), Os::Macos, &[]);
    let pc = Side::start(dir.path(), Os::Windows, &[&mac]);
    let ask = || {
        within(SETUP, "it finds the Mac", || pc.app.ask_device(mac.app.address()).is_ok());
    };
    let over = || until("it is over on the Mac", || mac.app.state()["meet"].is_null());
    // Two come to nothing in the ordinary way.
    for _ in 0..2 {
        ask();
        shown(&pc, &mac);
        pc.app.answer_device(false, "").unwrap();
        over();
    }
    // The third has a code that the Mac never made, which ends it there.
    ask();
    shown(&pc, &mac);
    let soon = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() + 300;
    let code = format!("oplink1.{}.{soon}.{}", mac.app.address(), "A".repeat(22));
    pc.app.use_code(&code, false).unwrap();
    over();
    until("it is over on the PC", || pc.app.state()["meet"].is_null());
    ask();
    until("the PC has to wait", || pc.app.state()["meet"]["busy"] == true);
    assert!(mac.app.state()["meet"].is_null());
}

#[test]
fn one_that_is_in_a_group_leaves_it_for_the_group_it_asks() {
    let dir = tempfile::tempdir().unwrap();
    let mac = Side::start(dir.path(), Os::Macos, &[]);
    let pc = Side::start(dir.path(), Os::Windows, &[&mac]);
    let linux = Side::start(dir.path(), Os::Linux, &[&mac, &pc]);
    let phone = Side::start(dir.path(), Os::Android, &[&linux]);
    let knows = |side: &Side, others: &[&Side]| {
        let state = side.app.state();
        let all = state["devices"].as_array().unwrap();
        let has = |other: &&Side| all.iter().any(|d| d["address"] == *other.app.address());
        all.len() == others.len() + 1 && others.iter().all(has)
    };
    let ask = |asks: &Side, other: &Side| {
        within(SETUP, "it finds the other", || asks.app.ask_device(other.app.address()).is_ok());
        shown(asks, other)
    };
    for (asks, other) in [(&pc, &mac), (&phone, &linux)] {
        let number = ask(asks, other);
        assert_eq!(asks.app.state()["meet"]["leaves"], false);
        asks.app.answer_device(true, &number).unwrap();
        other.app.answer_device(true, &number).unwrap();
        within(SETUP, "two groups", || knows(asks, &[other]) && knows(other, &[asks]));
    }

    // It says so first, and leaves nothing before both said yes.
    let number = ask(&linux, &mac);
    assert_eq!(linux.app.state()["meet"]["leaves"], true);
    assert_eq!(mac.app.state()["meet"]["leaves"], false);
    linux.app.answer_device(true, &number).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(knows(&linux, &[&phone]) && knows(&mac, &[&pc]));
    mac.app.answer_device(true, &number).unwrap();
    within(SETUP, "it is in the other group", || {
        knows(&linux, &[&mac, &pc]) && knows(&mac, &[&linux, &pc]) && knows(&pc, &[&linux, &mac])
    });
    within(SETUP, "the one it left is alone", || knows(&phone, &[]));
    let state = linux.app.state();
    assert!(state["meet"].is_null() && state["link_result"]["ok"] == "yes", "{state}");
}

fn cross(mac: &Side, pc: &Side) {
    mac.gate.moved(1499.0, 500.0, 20.0, 0.0);
    until("the pointer crosses", || pc.role() == Role::Controlled);
}

#[test]
fn a_mac_works_a_pc_and_the_pc_works_back() {
    let dir = tempfile::tempdir().unwrap();
    let (mac, pc) = desk(dir.path());
    mac.copy("from the mac");
    cross(&mac, &pc);
    assert!(mac.fake.grabbed() && mac.gate.remote());
    let (x, y) = pc.seen().pointer; // twenty points on a 200% screen
    assert!((30..=45).contains(&x) && y == 1000, "{x}, {y}");
    until("the text arrives", || pc.pasted("from the mac"));

    for (name, char) in [("H", "h"), ("E", "é")] {
        mac.key(name, true, 0, char);
        mac.key(name, false, 0, "");
    }
    until("typing arrives", || pc.seen().screen == "hé");
    mac.key("LGui", true, GUI, "");
    mac.key("C", true, GUI, "");
    until("Cmd+C is Ctrl+C there", || pc.seen().keys == keys(&["LCtrl", "C"]));
    mac.key("C", false, GUI, "");
    mac.key("LGui", false, 0, "");
    until("the keys are let go", || pc.seen().keys.is_empty());
    pc.copy("from the pc");

    mac.gate.moved(0.0, 0.0, -200.0, 0.0);
    until("the pointer comes home", || mac.role() == Role::Idle && pc.role() == Role::Idle);
    assert!(!mac.fake.grabbed() && !mac.gate.remote());
    until("the text comes with it", || mac.pasted("from the pc"));

    pc.gate.moved(0.0, 1000.0, -40.0, 0.0);
    until("the PC crosses", || mac.role() == Role::Controlled);
    pc.key("LCtrl", true, CTRL, "");
    pc.key("C", true, CTRL, "");
    until("Ctrl+C is Cmd+C there", || mac.seen().keys == keys(&["LGui", "C"]));
    pc.app.on_sleep(); // the PC goes to sleep with both held
    until("the Mac lets go", || mac.seen().keys.is_empty() && mac.role() == Role::Idle);
}

#[test]
fn a_phone_works_a_computer_that_has_no_other_device() {
    let dir = tempfile::tempdir().unwrap();
    let pc = Side::start(dir.path(), Os::Windows, &[]);
    let (gate, board) = (Arc::new(Gate::default()), Arc::new(FakeClipboard::default()));
    let port = pc.app.listen_port().unwrap();
    let phone = App::start(Options {
        platform: Arc::new(Phone::new(Os::Android, board.clone())),
        gate: gate.clone(),
        root: dir.path().join("phone"),
        key: [9; 32],
        profile: "phone".into(),
        name: "phone".into(),
        listen: ([127, 0, 0, 1], 0).into(),
        peers: vec![PeerEntry::parse(&format!("127.0.0.1:{port}")).unwrap()],
        discovery: false,
    })
    .unwrap();
    let touch = Touch::new(gate);
    within(SETUP, "they meet", || phone.state()["nearby"] == 1);
    let code = pc.app.new_code().unwrap();
    within(SETUP, "the code is taken", || phone.use_code(&code, false).is_ok());
    until("the phone knows the PC", || phone.state()["desk"][pc.app.address()].is_object());
    until("the PC knows the phone", || {
        let state = pc.app.state();
        state["devices"].as_array().unwrap().iter().any(|d| d["os"] == "android")
    });
    assert_eq!(pc.app.state()["desk"].as_object().unwrap().len(), 1, "a phone has no screen");
    let before = std::fs::read(pc.app.root().join("config.json")).ok();

    board.copy(Clip::Text("from the phone".into()), false);
    until("the phone takes the PC", || {
        phone.control(pc.app.address());
        pc.role() == Role::Controlled
    });
    assert_eq!(pc.seen().pointer, (1920, 1080));
    until("the text arrives", || pc.pasted("from the phone"));
    touch.moved(10.0, -5.0);
    until("it moves by the point", || pc.seen().pointer == (1940, 1070));
    touch.text("Hé, 字 hello there\n");
    until("typing arrives", || pc.seen().screen == "Hé, 字 hello there\n");
    touch.key("LCtrl", true);
    touch.text("c");
    until("a shortcut arrives", || pc.seen().log.contains(&Did::Key(named("C").unwrap(), true)));
    until("only Ctrl stays held", || pc.seen().keys == keys(&["LCtrl"]));
    touch.let_go();
    touch.scrolled(0.0, 240.0);
    touch.swiped(Way::Right);
    until("a swipe switches apps", || {
        let keys = [("LAlt", true), ("Tab", true), ("Tab", false), ("LAlt", false)];
        let want = keys.map(|(name, down)| Did::Key(named(name).unwrap(), down));
        pc.seen().log.windows(4).any(|did| *did == want)
    });
    touch.button(1, true);
    until("the wheel and a button", || {
        let seen = pc.seen();
        seen.scrolled == (0, 240) && seen.buttons.len() == 1 && seen.keys.is_empty()
    });

    pc.copy("from the pc");
    phone.on_sleep(); // the phone goes into a pocket
    until("the PC lets go", || pc.role() == Role::Idle && pc.seen().buttons.is_empty());
    until("the text comes along", || board.read() == Some(Clip::Text("from the pc".into())));

    // Files go both ways.
    let file = |name: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, name).unwrap();
        Clip::Files(vec![path])
    };
    let has = |clip: Option<Clip>, name: &str| match clip {
        Some(Clip::Files(files)) => {
            files.len() == 1
                && files[0].file_name() == Some(name.as_ref())
                && !files[0].starts_with(dir.path().join(name))
                && std::fs::read(&files[0]).is_ok_and(|data| data == name.as_bytes())
        }
        _ => false,
    };
    board.copy(file("from the phone.txt"), false);
    until("the phone takes the PC again", || {
        phone.control(pc.app.address());
        pc.role() == Role::Controlled
    });
    until("its file arrives", || has(pc.fake.board.read(), "from the phone.txt"));
    pc.fake.board.copy(file("from the pc.txt"), false);
    phone.on_sleep();
    until("the file of the PC comes along", || has(board.read(), "from the pc.txt"));

    let after = std::fs::read(pc.app.root().join("config.json")).ok();
    assert_eq!(before, after, "the PC arranged something");
    phone.stop();
}

/// A Mac takes no notice of a shortcut that is let go at once.
#[test]
fn a_mac_holds_the_keys_of_a_swipe_for_a_moment() {
    let dir = tempfile::tempdir().unwrap();
    let (mac, pc) = desk(dir.path());
    pc.gate.moved(0.0, 1000.0, -40.0, 0.0);
    until("the PC crosses", || mac.role() == Role::Controlled);
    let key = |name: &str, down: bool| Did::Key(named(name).unwrap(), down);
    let pressed = |from: usize| {
        let wanted = |did: &&Did| matches!(did, Did::Key(..) | Did::Button(..));
        mac.seen().log[from..].iter().filter(wanted).cloned().collect::<Vec<Did>>()
    };

    let (start, from) = (Instant::now(), mac.seen().log.len());
    assert!(pc.gate.swipe(Way::Left));
    until("the keys go down", || mac.seen().keys == keys(&["LCtrl", "Right"]));
    until("and up again", || mac.seen().keys.is_empty());
    assert!(start.elapsed() >= Duration::from_millis(100), "too soon for a Mac to notice");
    let swipe = |arrow: &str| {
        vec![key("LCtrl", true), key(arrow, true), key(arrow, false), key("LCtrl", false)]
    };
    assert_eq!(pressed(from), swipe("Right"));

    // A click does not wait for them, and must not be a click with Ctrl.
    let from = mac.seen().log.len();
    pc.gate.swipe(Way::Up);
    pc.gate.button(1, true, 0);
    until("the button goes down", || mac.seen().buttons.len() == 1);
    let mut want = swipe("Up");
    want.push(Did::Button(1, true));
    assert_eq!(pressed(from), want);
    pc.gate.button(1, false, 0);
    until("and up", || mac.seen().buttons.is_empty());
}

/// A Wayland desktop says what its screens are only once it has permission.
#[test]
fn nothing_is_placed_beside_screens_not_known_yet() {
    for blind in [Os::Macos, Os::Linux] {
        let dir = tempfile::tempdir().unwrap();
        let screen = |os| if os == blind { vec![] } else { vec![Side::screen(os)] };
        let a = Side::with(dir.path(), Os::Macos, &[], screen(Os::Macos));
        let b = Side::with(dir.path(), Os::Linux, &[&a], screen(Os::Linux));
        within(SETUP, "they meet", || b.app.state()["nearby"] == 1);
        let code = a.app.new_code().unwrap();
        within(SETUP, "the code is taken", || b.app.use_code(&code, false).is_ok());
        within(SETUP, "both connect", || a.is_up() && b.is_up());
        std::thread::sleep(Duration::from_millis(500)); // enough for a wrong place
        let late = if blind == Os::Macos { &a } else { &b };
        late.fake.set_monitors(vec![Side::screen(blind)]);

        // Whichever has the lower address stands on the left.
        let (left, right) = match a.app.address() < b.app.address() {
            true => (a.app.address(), b.app.address()),
            false => (b.app.address(), a.app.address()),
        };
        let wide = if left == a.app.address() { 1500.0 } else { 1920.0 };
        for side in [&a, &b] {
            until("they stand side by side", || {
                let desk = &side.app.state()["desk"];
                desk[left]["place"] == json!([0.0, 0.0])
                    && desk[right]["place"] == json!([wide, 0.0])
            });
        }
    }
}

#[test]
fn a_dead_link_lets_go_of_everything_on_both_sides_and_comes_back() {
    let dir = tempfile::tempdir().unwrap();
    let (mac, pc) = desk(dir.path());
    cross(&mac, &pc);
    mac.key("LShift", true, SHIFT, "");
    mac.gate.button(1, true, SHIFT);
    until("both are held", || !pc.seen().keys.is_empty() && !pc.seen().buttons.is_empty());
    let cut = Instant::now();
    mac.app.mute();
    pc.app.mute();
    until("both let go", || {
        mac.role() == Role::Idle && pc.seen().keys.is_empty() && pc.seen().buttons.is_empty()
    });
    println!("noticed after {:?}", cut.elapsed());
    assert!(cut.elapsed() < Duration::from_millis(2500), "the link itself ends after 3 s");
    assert!(!mac.fake.grabbed() && !mac.gate.remote());
    assert_eq!(mac.app.live().notice.as_deref(), Some("the connection was lost"));
    until("the link ends", || pc.role() == Role::Idle);
    until("it comes back", || mac.is_up() && pc.is_up());
}

#[test]
fn the_other_device_hears_why_nothing_happens() {
    let dir = tempfile::tempdir().unwrap();
    let (mac, pc) = desk(dir.path());
    let why = "terminal runs as administrator";
    pc.fake.set_secure(Some(why));
    cross(&mac, &pc);
    until("the Mac says why", || mac.app.status_line() == format!("windows: {why}"));
    assert!(pc.app.status_line().contains(why));
    pc.fake.set_secure(None);
    until("it is over", || mac.app.status_line() == "Controlling windows");
    // A password field here brings the pointer home and keeps it.
    mac.fake.set_secure(Some("secure input is on"));
    until("the pointer comes home", || mac.role() == Role::Idle && !mac.gate.remote());
    mac.gate.moved(1499.0, 500.0, 20.0, 0.0);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!((mac.role(), pc.role()), (Role::Idle, Role::Idle));
}

#[test]
fn pictures_and_long_texts_follow_the_pointer_and_secrets_do_not() {
    let dir = tempfile::tempdir().unwrap();
    let (mac, pc) = desk(dir.path());
    let home = || {
        mac.app.bring_back();
        until("home", || pc.role() == Role::Idle);
    };
    mac.fake.board.copy(Clip::Text("hunter2".into()), true);
    cross(&mac, &pc);
    home();
    // Noise, so that it packs into nothing smaller.
    let mut seed = 1u32;
    let noise = (0..700 * 700 * 4).map(|_| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 24) as u8
    });
    let png = hopdesk_platform::image::png(700, 700, &noise.collect::<Vec<_>>()).unwrap();
    assert!(png.len() > 1_500_000);
    for clip in [Clip::Png(png), Clip::Text("long ".repeat(100_000))] {
        mac.fake.board.copy(clip.clone(), false);
        let start = Instant::now();
        cross(&mac, &pc);
        until("it arrives", || pc.fake.board.read().as_ref() == Some(&clip));
        println!("arrived after {:?}", start.elapsed());
        home();
    }
    assert_eq!(pc.fake.board.change(), 2, "the secret or a second copy arrived too");
}

#[test]
fn files_follow_the_pointer_and_do_not_hold_it_up() {
    let dir = tempfile::tempdir().unwrap();
    let (mac, pc) = desk(dir.path());
    let folder = dir.path().join("copied");
    std::fs::create_dir(&folder).unwrap();
    let data: Vec<u8> = (0..40_000_000u32).map(|n| (n % 251) as u8).collect();
    std::fs::write(folder.join("large.bin"), &data).unwrap();
    std::fs::write(folder.join("small.txt"), b"small").unwrap();
    mac.fake.board.copy(Clip::Files(vec![folder]), false);
    let start = Instant::now();
    cross(&mac, &pc);
    until("the copy is shown", || mac.app.status_line().contains("Copying 2 files to"));
    let mut slowest = Duration::ZERO;
    let mut moves = 0;
    while pc.fake.board.read().is_none() {
        let (from, at) = (Instant::now(), pc.seen().pointer);
        mac.gate.moved(0.0, 0.0, if moves % 2 == 0 { 9.0 } else { -9.0 }, 0.0);
        until("the pointer moves", || pc.seen().pointer != at);
        slowest = slowest.max(from.elapsed());
        moves += 1;
        // Only so that it ends. With the other tests beside it, a slow computer
        // takes more than a minute.
        assert!(start.elapsed() < Duration::from_secs(240), "the files never came");
    }
    let took = start.elapsed().as_secs_f64();
    println!("40 MB in {took:.1} s, and the slowest of {moves} moves took {slowest:?}");
    let Some(Clip::Files(files)) = pc.fake.board.read() else { panic!() };
    assert!(files[0].ends_with("copied") && files[0].starts_with(pc.app.root().join("received")));
    assert!(std::fs::read(files[0].join("large.bin")).unwrap() == data);
    assert_eq!(std::fs::read(files[0].join("small.txt")).unwrap(), b"small");
    until("nothing is left to show", || !mac.app.status_line().contains("Copying"));
}

#[test]
fn dragged_files_cross_with_the_pointer_and_back() {
    let dir = tempfile::tempdir().unwrap();
    let (mac, pc) = desk(dir.path());
    let file = dir.path().join("picture.png");
    std::fs::write(&file, vec![7; 3_000_000]).unwrap();
    let before = pc.fake.board.change();
    mac.gate.button(1, true, 0);
    mac.fake.drag(vec![file.clone()]);
    mac.gate.moved(1499.0, 500.0, 20.0, 0.0);
    std::thread::sleep(Duration::from_millis(400));
    assert!(mac.role() == Role::Idle && !mac.seen().dragged.is_empty(), "it is off at first");
    mac.gate.button(1, false, 0);
    for side in [&mac, &pc] {
        side.app.change_settings(&json!({ "drag": true }));
    }
    // Too much to go: the drag stays the user's.
    let big = dir.path().join("big.bin");
    std::fs::File::create(&big).unwrap().set_len(2 << 30).unwrap();
    mac.fake.drag(vec![big.clone()]);
    until("a drag is noticed", || {
        mac.gate.button(1, true, 0);
        mac.gate.moved(1499.0, 500.0, 20.0, 0.0);
        std::thread::sleep(Duration::from_millis(50));
        mac.gate.button(1, false, 0);
        mac.app.status_line().contains("more than 1 GB")
    });
    assert!(mac.role() == Role::Idle && mac.seen().dragged == [big], "the drag was ended");

    std::thread::sleep(Duration::from_millis(300)); // it asks only so often
    mac.gate.button(1, true, 0);
    mac.fake.drag(vec![file.clone()]);
    cross(&mac, &pc);
    until("the files hang on the pointer there", || !pc.seen().dragged.is_empty());
    assert!(pc.seen().buttons.contains(&1) && mac.seen().dropped.is_empty());
    assert!(mac.gate.button(1, false, 0), "the release belongs there");
    until("they are dropped", || !pc.seen().dropped.is_empty());
    let got = pc.seen().dropped;
    assert!(got[0].ends_with("picture.png") && got[0].starts_with(pc.app.root()));
    assert_eq!(std::fs::read(&got[0]).unwrap(), vec![7; 3_000_000]);
    assert_eq!(pc.fake.board.change(), before, "a drag is not a copy");

    // From the PC, with the Mac's mouse.
    mac.gate.button(1, true, 0);
    until("the button is down", || pc.seen().buttons.contains(&1));
    pc.fake.drag(vec![file]);
    mac.gate.moved(0.0, 0.0, -4000.0, 0.0);
    until("they come here", || !mac.seen().dragged.is_empty());
    assert_eq!((mac.role(), pc.seen().buttons.len()), (Role::Idle, 0));
    mac.gate.button(1, false, 0);
    until("they are dropped here", || !mac.seen().dropped.is_empty());
    assert!(mac.seen().dropped[0].starts_with(mac.app.root()));
}

#[test]
fn escape_stops_dragged_files_that_are_on_their_way() {
    let dir = tempfile::tempdir().unwrap();
    let (mac, pc) = desk(dir.path());
    for side in [&mac, &pc] {
        side.app.change_settings(&json!({ "drag": true }));
    }
    // Large enough that it is not there before Escape is.
    let file = dir.path().join("large.bin");
    std::fs::File::create(&file).unwrap().set_len(1 << 30).unwrap();
    std::thread::sleep(Duration::from_millis(300)); // for the setting
    mac.gate.button(1, true, 0);
    mac.fake.drag(vec![file]);
    cross(&mac, &pc);
    until("they are on their way", || pc.app.status_line().contains("Copying"));
    mac.key("Esc", true, 0, "");
    mac.key("Esc", false, 0, "");
    let received = pc.app.root().join("received");
    within(5, "they are stopped, and what came is gone", || {
        std::fs::read_dir(&received).unwrap().count() == 0
            && [&mac, &pc].iter().all(|side| !side.app.status_line().contains("Copying"))
    });
    assert!(pc.seen().dragged.is_empty() && pc.seen().dropped.is_empty());
}

#[test]
fn a_drag_that_the_system_never_begins_does_not_hold_the_pointer() {
    for silent in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (mac, pc) = desk(dir.path());
        for side in [&mac, &pc] {
            side.app.change_settings(&json!({ "drag": true }));
        }
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "a").unwrap();
        pc.fake.break_drags(silent);
        let before = pc.fake.board.change();
        std::thread::sleep(Duration::from_millis(300)); // for the setting
        mac.gate.button(1, true, 0);
        mac.fake.drag(vec![file]);
        cross(&mac, &pc);
        until("the files are kept", || pc.fake.board.change() != before);
        let at = pc.seen().pointer;
        mac.gate.moved(0.0, 0.0, 30.0, 0.0);
        until("the pointer moves", || pc.seen().pointer != at);
        assert!(pc.seen().buttons.is_empty());
    }
}

#[test]
fn a_locked_pointer_stays_and_settings_last() {
    let dir = tempfile::tempdir().unwrap();
    let (mac, pc) = desk(dir.path());
    cross(&mac, &pc);
    mac.app.change_settings(&json!({ "locked": true, "terminals": [" My.App ", 3, ""] }));
    until("it comes home", || mac.role() == Role::Idle && pc.role() == Role::Idle);
    mac.gate.moved(1499.0, 500.0, 20.0, 0.0);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(pc.role(), Role::Idle);
    pc.gate.moved(0.0, 1000.0, -40.0, 0.0);
    until("the PC may still come here", || mac.role() == Role::Controlled);
    let file = std::fs::read(mac.app.root().join("config.json")).unwrap();
    let file: Value = serde_json::from_slice(&file).unwrap();
    assert_eq!((&file["locked"], &file["terminals"]), (&json!(true), &json!(["my.app"])));
    mac.app.change_settings(&json!({ "locked": false }));
    pc.app.bring_back();
    until("home", || mac.role() == Role::Idle);
    cross(&mac, &pc);
}

#[test]
fn unlinking_ends_control_and_forgets_the_device() {
    let dir = tempfile::tempdir().unwrap();
    let (mac, pc) = desk(dir.path());
    let code = mac.app.new_code().unwrap();
    assert!(pc.app.use_code(&code, false).unwrap_err().contains("each other already"));
    cross(&mac, &pc);
    mac.key("A", true, 0, "a");
    until("a key is held", || !pc.seen().keys.is_empty());
    pc.app.unlink(mac.app.address()).unwrap();
    until("both let go", || mac.role() == Role::Idle && pc.role() == Role::Idle);
    assert!(pc.seen().keys.is_empty() && !mac.fake.grabbed());
    until("both forget", || {
        [&mac, &pc].iter().all(|s| s.app.state()["desk"].as_object().unwrap().len() == 1)
    });
    // Either may invite the other again, also when both made a code.
    for (from, to) in [(&mac, &pc), (&pc, &mac)] {
        let (code, _) = (from.app.new_code().unwrap(), to.app.new_code().unwrap());
        within(SETUP, "the code is taken", || to.app.use_code(&code, false).is_ok());
        within(SETUP, "both connect again", || mac.is_up() && pc.is_up());
        to.app.unlink(from.app.address()).unwrap();
        until("both forget again", || !mac.is_up() && !pc.is_up());
    }
}

#[test]
fn if_the_input_thread_breaks_nothing_stays_held() {
    let dir = tempfile::tempdir().unwrap();
    let (mac, pc) = desk(dir.path());
    cross(&mac, &pc);
    mac.key("LShift", true, SHIFT, "");
    mac.gate.button(1, true, SHIFT);
    until("both are held", || !pc.seen().keys.is_empty() && !pc.seen().buttons.is_empty());
    pc.fake.set_broken();
    mac.key("E", true, SHIFT, "é"); // goes as text, which breaks
    until("the PC gives up", || pc.app.failed());
    assert!(pc.seen().keys.is_empty() && pc.seen().buttons.is_empty());
    assert!(!pc.gate.remote() && !pc.gate.watching());
    until("the Mac has its input back", || mac.role() == Role::Idle && !mac.fake.grabbed());
}

#[test]
fn a_speed_test_reports_and_control_goes_on_meanwhile() {
    let dir = tempfile::tempdir().unwrap();
    let (mac, pc) = desk(dir.path());
    let (app, to) = (mac.app.clone(), pc.app.address().to_owned());
    let test = std::thread::spawn(move || app.speedtest(&to, 1.5).unwrap());
    std::thread::sleep(Duration::from_millis(200));
    assert!(mac.app.speedtest(pc.app.address(), 1.0).is_err());
    cross(&mac, &pc);
    let report = test.join().unwrap();
    println!("{report}");
    assert!(report["pointer"]["sent"].as_u64().unwrap() > 150);
    assert!(report["pointer"]["echoed"].as_u64().unwrap() > 140);
    assert_eq!(report["keys"]["sent"], report["keys"]["echoed"]);
    assert_eq!(report["met"], true);
    assert!(mac.app.speedtest("nobody", 1.0).is_err());
}

fn http(port: u16, line: &str, headers: &[(&str, &str)], body: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut text = format!("{line} HTTP/1.1\r\nConnection: close\r\n");
    for (name, value) in headers {
        text += &format!("{name}: {value}\r\n");
    }
    text += &format!("Content-Length: {}\r\n\r\n{body}", body.len());
    stream.write_all(text.as_bytes()).unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    let status = answer.split(' ').nth(1).unwrap().parse().unwrap();
    (status, answer)
}

#[test]
fn the_settings_page_turns_away_other_sites() {
    let dir = tempfile::tempdir().unwrap();
    let side = Side::start(dir.path(), Os::Macos, &[]);
    let web = Web::start(&side.app).unwrap();
    let (base, token) = web.url.split_once("/#").unwrap();
    let port: u16 = base.rsplit(':').next().unwrap().parse().unwrap();
    let host = format!("127.0.0.1:{port}");
    let good = [("Host", host.as_str()), ("X-Hopdesk-Token", token)];
    let with = |more: (&'static str, &str)| {
        http(port, "POST /api/code", &[&good[..], &[more]].concat(), "{}").0
    };

    let (status, page) = http(port, "GET /", &good[..1], "");
    assert!(status == 200 && page.contains("Content-Security-Policy") && page.contains("<h1>"));
    assert_eq!(http(port, "GET /api/state", &good, "").0, 200);
    assert_eq!(http(port, "GET /api/state", &good[..1], "").0, 401);
    let wrong = [good[0], ("X-Hopdesk-Token", "no")];
    assert_eq!(http(port, "POST /api/code", &wrong, "{}").0, 401);
    assert_eq!(with(("Origin", "https://evil.example")), 403);
    assert_eq!(with(("Origin", "null")), 403);
    assert_eq!(with(("Origin", base)), 200);
    let evil = format!("evil.example:{port}");
    assert_eq!(http(port, "GET /", &[("Host", &evil)], "").0, 403);
    assert_eq!(http(port, "GET /api/state", &[("Host", &evil), good[1]], "").0, 403);
    assert_eq!(http(port, "POST /api/places", &good, r#"{"places": {"a": ["nan", 1]}}"#).0, 400);
    assert_eq!(http(port, "POST /api/places", &good, "[]").0, 400);
    assert_eq!(http(port, "POST /api/nothing", &good, "{}").0, 404);
    assert_eq!(http(port, "GET /api/quit", &good, "").0, 405);
    assert_eq!(http(port, "POST /api/settings", &good, &" ".repeat(70_000)).0, 413);
    let (_, state) = http(port, "POST /api/code", &good, "{}");
    let state: Value = serde_json::from_str(state.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert!(state["code"]["text"].as_str().unwrap().starts_with("oplink1."));

    let runtime = side.app.root().join("runtime.json");
    #[cfg(unix)] // on Windows the folder's access list does this
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(runtime.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
    web.stop();
    assert!(!runtime.exists());
}
