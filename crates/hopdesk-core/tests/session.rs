//! Several devices in one process, joined by a pretend network.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use hopdesk_core::gate::{Event, Gate};
use hopdesk_core::keymap::{named, Here, Translator};
use hopdesk_core::layout::{Desk, Monitor, Places};
use hopdesk_core::session::Role::{Controlled, Controlling, Idle};
use hopdesk_core::session::{Host, Role, Session};
use hopdesk_core::wire::{DragStep, Frame, Hello, Key, Os, Way, ALT, CTRL, LATEST_POINTER, SHIFT};

type Wire = (usize, usize);

/// Reliable frames keep their order; latest values may be lost.
#[derive(Default)]
struct Air {
    wires: BTreeMap<Wire, Vec<Vec<u8>>>,
    values: BTreeMap<(Wire, u8), Vec<u8>>,
    cut: BTreeSet<Wire>,
    names: Vec<&'static str>,
}

struct World<'a> {
    air: &'a mut Air,
    me: usize,
    body: &'a mut Body,
}

/// What a pretend device has: its input state and what was done to it.
struct Body {
    gate: Arc<Gate>,
    grabbed: bool,
    at: (i32, i32),
    pointer: (i32, i32),
    keys: BTreeSet<u16>,
    buttons: BTreeSet<u8>,
    log: Vec<String>,
    why: Option<&'static str>,
    crossed: Vec<(String, String)>,
    /// What became of dragged files, in order.
    drag: Vec<String>,
    /// The device and session whose files have come.
    files: Vec<(String, u32)>,
    unwanted: Vec<(String, u32)>,
}

impl World<'_> {
    fn index(&self, name: &str) -> usize {
        self.air.names.iter().position(|n| *n == name).unwrap()
    }
    fn joined(&self, to: usize) -> bool {
        to != self.me && !self.air.cut.contains(&(self.me.min(to), self.me.max(to)))
    }
}

impl Here for World<'_> {
    /// The first has a German keyboard, where Y and Z trade places.
    fn typed(&self, usage: u16, _: bool) -> String {
        let german = self.me == 0;
        let is = |name| named(name) == Some(usage);
        match (is("Y"), is("Z")) {
            (true, _) => if german { "z" } else { "y" }.into(),
            (_, true) => if german { "y" } else { "z" }.into(),
            _ => String::new(),
        }
    }
    fn in_terminal(&self) -> bool {
        false
    }
}

impl Host for World<'_> {
    fn up(&self) -> Vec<String> {
        let all = 0..self.air.names.len();
        all.filter(|i| self.joined(*i)).map(|i| self.air.names[i].into()).collect()
    }
    fn is_up(&self, peer: &str) -> bool {
        self.joined(self.index(peer))
    }
    fn reliable(&mut self, peer: &str, frame: &Frame) {
        let to = self.index(peer);
        if self.joined(to) {
            self.air.wires.entry((self.me, to)).or_default().push(frame.encode().unwrap());
        }
    }
    fn latest(&mut self, peer: &str, key: u8, frame: &Frame) {
        let to = self.index(peer);
        if self.joined(to) {
            self.air.values.insert(((self.me, to), key), frame.encode().unwrap());
        }
    }
    fn grab(&mut self) {
        self.body.grabbed = true;
        self.body.gate.set_remote(true);
    }
    fn ungrab(&mut self, x: i32, y: i32) {
        self.body.gate.set_remote(false);
        self.body.grabbed = false;
        self.body.at = (x, y);
    }
    fn set_home(&mut self, _: i32, _: i32) {}
    fn watch(&mut self, watching: bool) {
        self.body.gate.set_watching(watching);
    }
    fn move_to(&mut self, x: i32, y: i32) {
        self.body.pointer = (x, y);
        self.body.log.push(format!("move {x} {y}"));
    }
    fn button(&mut self, button: u8, down: bool) {
        self.body.log.push(format!("button {button} {down}"));
        assert_ne!(self.body.buttons.contains(&button), down);
        if down {
            self.body.buttons.insert(button);
        } else {
            self.body.buttons.remove(&button);
        }
    }
    fn scroll(&mut self, dx: i32, dy: i32) {
        self.body.log.push(format!("scroll {dx} {dy}"));
    }
    /// Going to the left ends what is shown here, as on Windows.
    fn swipe(&mut self, way: Way) -> bool {
        assert!(self.body.keys.is_empty(), "a modifier was held");
        self.body.log.push(format!("swipe {way:?}"));
        way != Way::Left
    }
    fn key(&mut self, usage: u16, down: bool, _: bool) {
        self.body.log.push(format!("key {usage} {down}"));
        if down {
            self.body.keys.insert(usage);
        } else {
            self.body.keys.remove(&usage);
        }
    }
    fn text(&mut self, text: &str) {
        self.body.log.push(format!("text {text}"));
    }
    fn pressed(&mut self) {}
    fn take_drag(&mut self, to: &str) {
        self.body.drag.push(format!("take for {to}"));
    }
    fn button_away(&mut self) -> bool {
        self.body.gate.send_button_away()
    }
    fn haul(&mut self, to: &str, session: u32) {
        // Crossing offers what was copied, which must not hold these up.
        let offered = self.body.crossed.last().is_some_and(|(_, last)| last == to);
        assert!(!offered, "what was copied went before the files in hand");
        self.body.drag.push(format!("haul {to} {session}"));
    }
    fn has_files(&self, from: &str, session: u32) -> bool {
        self.body.files.contains(&(from.into(), session))
    }
    fn start_drag(&mut self, at: (i32, i32), came: Option<(&str, u32)>) {
        assert!(came.is_none_or(|(from, session)| self.has_files(from, session)));
        let own = came.is_none();
        self.body.drag.push(format!("start {} {} {own}", at.0, at.1));
        self.body.buttons.insert(1);
    }
    fn cancel_drag(&mut self) {
        self.body.drag.push("cancel".into());
        self.body.buttons.remove(&1);
    }
    fn keep_files(&mut self, from: &str, session: u32) {
        assert!(self.has_files(from, session), "others were kept");
        self.body.drag.push("keep".into());
    }
    fn unwanted(&mut self, from: &str, session: u32) {
        self.body.unwanted.push((from.into(), session));
    }
    fn pointer(&self) -> (i32, i32) {
        self.body.pointer
    }
    fn blocked(&self) -> Option<String> {
        self.body.why.map(Into::into)
    }
    fn translator(&self, _: &str) -> Translator {
        Translator::new(Os::Macos, Os::Macos, true)
    }
    fn crossed(&mut self, from: &str, to: &str) {
        self.body.crossed.push((from.into(), to.into()));
    }
    fn changed(&mut self) {}
}

struct Net {
    air: Air,
    bodies: Vec<Body>,
    sessions: Vec<Session>,
    now: Instant,
}

const A: usize = 0;
const B: usize = 1;
const C: usize = 2;

impl Net {
    fn new(n: usize) -> Net {
        let names = ["a", "b", "c"][..n].to_vec();
        let size = Monitor::new(0, 0, 1000, 1000, 1.0);
        let screens: Vec<_> = names.iter().map(|n| (n.to_string(), vec![size])).collect();
        let places: Places = names
            .iter()
            .enumerate()
            .map(|(i, n)| (n.to_string(), (i as f64 * 1000., 0.)))
            .collect();
        let desk = Desk::new(&screens, &places);
        let body = || {
            let gate = Arc::new(Gate::default());
            gate.set_monitors(vec![size]);
            Body {
                gate,
                grabbed: false,
                at: (0, 0),
                pointer: (0, 0),
                keys: BTreeSet::new(),
                buttons: BTreeSet::new(),
                log: vec![],
                why: None,
                crossed: vec![],
                drag: vec![],
                files: vec![],
                unwanted: vec![],
            }
        };
        Net {
            bodies: names.iter().map(|_| body()).collect(),
            sessions: names.iter().map(|n| Session::new(*n, desk.clone())).collect(),
            air: Air { names, ..Air::default() },
            now: Instant::now(),
        }
    }

    fn with<T>(&mut self, d: usize, f: impl FnOnce(&mut Session, &mut World) -> T) -> T {
        let mut world = World { air: &mut self.air, me: d, body: &mut self.bodies[d] };
        f(&mut self.sessions[d], &mut world)
    }

    fn frame(&mut self, to: usize, from: usize, data: &[u8]) {
        let from = self.air.names[from];
        let frame = Frame::decode(data).unwrap();
        self.with(to, |s, w| s.on_frame(from, frame, w));
    }

    fn give(&mut self, to: usize, from: usize, frame: Frame) {
        self.frame(to, from, &frame.encode().unwrap());
    }

    fn deliver(&mut self, wire: Wire) {
        for data in self.air.wires.remove(&wire).unwrap_or_default() {
            self.frame(wire.1, wire.0, &data);
        }
        for key in 0..3 {
            if let Some(data) = self.air.values.remove(&(wire, key)) {
                self.frame(wire.1, wire.0, &data);
            }
        }
    }

    fn waiting(&self) -> Vec<Wire> {
        let all: BTreeSet<Wire> =
            self.air.wires.keys().copied().chain(self.air.values.keys().map(|k| k.0)).collect();
        all.into_iter().collect()
    }

    fn settle(&mut self) {
        while let Some(wire) = self.waiting().first() {
            self.deliver(*wire);
        }
    }

    fn disconnect(&mut self, a: usize, b: usize) {
        self.air.cut.insert((a.min(b), a.max(b)));
        let gone = |w: &Wire| *w == (a, b) || *w == (b, a);
        self.air.wires.retain(|w, _| !gone(w));
        self.air.values.retain(|(w, _), _| !gone(w));
        let names = self.air.names.clone();
        self.with(a, |s, w| s.on_down(names[b], w));
        self.with(b, |s, w| s.on_down(names[a], w));
    }

    // The person at a device.
    fn drain(&mut self, d: usize) {
        let now = self.now;
        for event in self.bodies[d].gate.drain() {
            self.with(d, |s, w| s.on_local(event, now, w));
        }
    }

    fn push(&mut self, d: usize, x: f64, y: f64, dx: f64, dy: f64) {
        self.bodies[d].gate.moved(x, y, dx, dy);
        self.drain(d);
    }

    fn key(&mut self, d: usize, name: &str, down: bool, mods: u8) {
        let usage = named(name).unwrap();
        let key = Key { usage, down, repeat: false, dead: false, mods, char: String::new() };
        self.bodies[d].gate.key(key);
        self.drain(d);
    }

    fn button(&mut self, d: usize, down: bool, mods: u8) {
        self.bodies[d].gate.button(1, down, mods);
        self.drain(d);
    }

    fn role(&self, d: usize) -> Role {
        self.sessions[d].role()
    }

    fn held(&self, d: usize) -> usize {
        self.bodies[d].keys.len() + self.bodies[d].buttons.len()
    }

    /// The person at A drags files over the edge to B.
    fn carry(&mut self) {
        self.bodies[A].gate.set_drags(true);
        self.button(A, true, 0);
        self.push(A, 999., 400., 11., 0.);
        assert_eq!((self.drag(A), self.role(A)), (vec!["take for b".into()], Idle));
        self.with(A, |s, w| s.on_drag_taken(true, w));
        self.settle();
        assert_eq!((self.role(A), self.role(B)), (Controlling, Controlled));
        assert_eq!(self.drag(A), ["haul b 1"]);
    }

    fn files(&mut self, d: usize, from: usize, session: u32) {
        let from = self.air.names[from];
        self.bodies[d].files.push((from.into(), session));
        self.with(d, |s, w| s.on_files(from, session, w));
    }

    fn started(&mut self, d: usize) {
        self.with(d, |s, w| s.on_drag_started(true, w));
        self.settle();
    }

    fn drag(&mut self, d: usize) -> Vec<String> {
        std::mem::take(&mut self.bodies[d].drag)
    }

    fn cross(&mut self) {
        self.push(A, 999., 400., 11., 0.);
        self.settle();
        assert_eq!((self.role(A), self.role(B)), (Controlling, Controlled));
    }
}

fn pairs(rows: &[(&str, &str)]) -> Vec<(String, String)> {
    rows.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

struct Dice(u64);

impl Dice {
    fn new(seed: u64) -> Dice {
        Dice(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1)
    }
    fn roll(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) as f64 / (1u64 << 31) as f64
    }
    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[(self.roll() * from.len() as f64) as usize]
    }
}

#[test]
fn crossing_an_edge_and_coming_back() {
    let mut net = Net::new(3);
    net.cross();
    assert!(net.bodies[A].grabbed && net.bodies[A].gate.remote());
    assert_eq!(net.bodies[B].pointer, (10, 400));
    net.push(A, 999., 400., 100., 50.);
    net.settle();
    assert_eq!(net.bodies[B].pointer, (110, 450));
    net.push(A, 999., 400., -200., 0.);
    net.settle();
    assert_eq!((net.role(A), net.role(B)), (Idle, Idle));
    assert!(!net.bodies[A].grabbed);
    assert_eq!(net.bodies[A].at, (909, 450));
    assert_eq!(net.bodies[A].crossed, pairs(&[("a", "b"), ("b", "a")]));
    assert_eq!(net.bodies[B].crossed, pairs(&[("b", "a")]));
}

#[test]
fn on_to_a_third_device() {
    let mut net = Net::new(3);
    net.cross();
    net.key(A, "X", true, 0);
    net.push(A, 999., 400., 1500., 0.);
    net.settle();
    assert_eq!((net.role(B), net.role(C)), (Idle, Controlled));
    assert_eq!(net.held(B), 0);
    assert_eq!(net.sessions[A].peer(), Some("c"));
}

#[test]
fn a_lost_move_is_repaired_and_a_click_lands_in_the_right_place() {
    let mut net = Net::new(3);
    net.cross();
    net.push(A, 999., 400., 100., 0.);
    net.air.values.clear(); // lost
    net.push(A, 999., 400., 30., 5.);
    net.air.values.clear();
    net.button(A, true, 0);
    net.settle();
    assert_eq!(net.bodies[B].log[net.bodies[B].log.len() - 2..], ["move 140 405", "button 1 true"]);
}

#[test]
fn silence_brings_the_input_home_and_holds_nothing_down() {
    let mut net = Net::new(2);
    net.cross();
    net.key(A, "X", true, 0);
    net.button(A, true, 0);
    net.settle();
    assert_eq!(net.held(B), 2);
    net.with(B, |s, w| s.on_quiet("a", w));
    assert_eq!((net.role(B), net.held(B)), (Controlled, 0));
    // Only one side heard nothing: the other goes on as if nothing was.
    net.key(A, "X", false, 0);
    net.button(A, false, 0);
    net.key(A, "Q", true, 0);
    net.settle();
    assert_eq!(net.held(B), 1);
    net.key(A, "Q", false, 0);
    net.with(A, |s, w| s.on_quiet("b", w));
    assert_eq!((net.role(A), net.bodies[A].grabbed), (Idle, false));
    assert!(net.bodies[A].log.is_empty());
    // What was on its way arrives once the network is back.
    net.settle();
    assert_eq!((net.role(B), net.held(B)), (Idle, 0));
    net.cross();
}

#[test]
fn a_shortcut_says_what_is_printed_on_its_key() {
    let mut net = Net::new(2);
    net.cross();
    net.key(A, "Y", true, CTRL);
    net.key(A, "Y", false, CTRL);
    net.settle();
    let z = named("Z").unwrap();
    let log = &net.bodies[B].log;
    assert_eq!(log[log.len() - 2..], [format!("key {z} true"), format!("key {z} false")]);
}

#[test]
fn a_move_that_overtakes_enter_is_kept() {
    let mut net = Net::new(3);
    net.push(A, 999., 400., 11., 0.);
    net.push(A, 999., 400., 50., 0.);
    let early = net.air.values.remove(&((A, B), LATEST_POINTER)).unwrap();
    net.frame(B, A, &early);
    assert_eq!(net.role(B), Idle);
    net.settle();
    assert_eq!(net.bodies[B].pointer, (60, 400));
}

#[test]
fn a_drag_does_not_leave_the_device() {
    let mut net = Net::new(3);
    net.cross();
    net.button(A, true, 0);
    net.push(A, 999., 400., -500., 0.);
    net.settle();
    assert_eq!((net.role(B), net.bodies[B].pointer.0), (Controlled, 0));
    net.button(A, false, 0);
    net.push(A, 999., 400., -5., 0.);
    net.settle();
    assert_eq!(net.role(B), Idle);
}

#[test]
fn nothing_stays_held_however_it_ends() {
    for ending in ["cut", "hotkey", "home", "takeover", "end", "third", "again"] {
        let mut net = Net::new(3);
        net.cross();
        net.key(A, "LShift", true, SHIFT);
        net.key(A, "W", true, SHIFT);
        net.button(A, true, SHIFT);
        net.settle();
        assert_eq!(net.held(B), 3);
        match ending {
            "cut" => net.disconnect(A, B),
            "hotkey" => net.key(A, "Esc", true, CTRL | ALT | SHIFT),
            "home" => {
                net.button(A, false, 0);
                net.push(A, 999., 400., -500., 0.);
            }
            "takeover" => net.key(B, "Q", true, 0),
            "third" => net.push(C, 0., 400., -20., 0.),
            "again" => {
                let session = net.sessions[A].claim().0;
                net.give(B, A, Frame::Enter { session, x: 5, y: 5 });
                assert_eq!((net.held(B), net.role(B)), (0, Controlled));
                continue;
            }
            _ => net.with(A, |s, w| s.end(w)),
        }
        net.settle();
        assert_eq!(net.held(B), 0, "{ending}");
        assert!(!net.bodies[A].grabbed && !net.bodies[A].gate.remote());
        assert_eq!(net.role(A), Idle);
        assert_eq!(net.role(B), if ending == "third" { Controlled } else { Idle });
    }
}

#[test]
fn a_nudge_is_not_a_takeover_but_a_real_move_is() {
    let mut net = Net::new(3);
    net.cross();
    for _ in 0..5 {
        net.now += Duration::from_secs(1);
        net.push(B, 10., 400., 5., 0.);
    }
    assert_eq!(net.role(B), Controlled);
    for _ in 0..3 {
        net.push(B, 10., 400., 5., 0.);
    }
    net.settle();
    assert_eq!((net.role(A), net.role(B)), (Idle, Idle));
    net.cross(); // and control can be taken again
}

#[test]
fn two_takeovers_at_once_settle_on_one_winner() {
    for seed in 0..200 {
        let mut net = Net::new(3);
        let mut dice = Dice::new(seed);
        net.push(A, 999., 400., 11., 0.);
        net.push(B, 0., 400., -11., 0.);
        if seed % 2 == 1 {
            net.push(C, 0., 400., -11., 0.);
        }
        while !net.waiting().is_empty() {
            let wire = dice.pick(&net.waiting()); // any order between devices
            net.deliver(wire);
        }
        let winner = if seed % 2 == 1 { C } else { B };
        let controlling: Vec<_> = (0..3).filter(|d| net.role(*d) == Controlling).collect();
        assert_eq!(controlling, [winner]);
        assert_eq!((0..3).filter(|d| net.role(*d) == Controlled).count(), 1);
        let other = net.sessions[winner].peer().unwrap().to_owned();
        let other = net.air.names.iter().position(|n| *n == other).unwrap();
        assert_eq!(net.sessions[other].peer(), Some(net.air.names[winner]));
        assert!((0..3).all(|d| net.sessions[d].claim() == net.sessions[0].claim()));
    }
}

#[test]
fn input_from_an_old_session_or_a_bystander_is_ignored() {
    let mut net = Net::new(3);
    net.cross();
    let number = net.sessions[A].claim().0;
    let before = net.bodies[B].log.clone();
    let press = |session| {
        let key =
            Key { usage: 4, down: true, repeat: false, dead: false, mods: 0, char: "a".into() };
        Frame::Key { session, x: 0, y: 0, key }
    };
    net.give(B, A, press(number - 1));
    net.give(B, C, press(number));
    net.give(B, C, Frame::Pointer { session: number, x: 5000, y: 0 });
    assert_eq!(net.bodies[B].log, before);
    net.give(A, B, press(number));
    assert!(net.bodies[A].log.is_empty());
}

#[test]
fn a_restarted_device_can_take_control_again() {
    let mut net = Net::new(2);
    let monitors = vec![Monitor::new(0, 0, 1000, 1000, 1.0)];
    let hello = Hello { os: Os::Macos, name: "b".into(), session: 40, monitors };
    net.give(B, A, Frame::Claim { session: 40, owner: "b".into() });
    net.give(A, B, Frame::Hello(hello));
    net.cross();
}

#[test]
fn no_crossing_to_a_device_that_is_not_connected() {
    let mut net = Net::new(3);
    net.disconnect(A, B);
    net.push(A, 999., 400., 11., 0.);
    assert_eq!(net.role(A), Idle);
    assert!(!net.bodies[A].grabbed);
}

#[test]
fn a_password_field_keeps_input_here_and_says_why() {
    let why = "secure input is on";
    let mut net = Net::new(3);
    net.bodies[A].why = Some(why);
    net.push(A, 999., 400., 11., 0.);
    assert_eq!((net.role(A), net.sessions[A].notice()), (Idle, Some(why)));
    net.bodies[A].why = None;
    net.cross();
    assert_eq!(net.sessions[A].notice(), None);
    net.bodies[A].why = Some(why);
    net.with(A, |s, w| s.check_blocked(w));
    net.settle();
    assert_eq!((net.role(A), net.role(B)), (Idle, Idle));
    assert_eq!(net.sessions[A].notice(), Some(why));
}

#[test]
fn random_use_never_leaves_a_key_held_or_two_in_control() {
    for seed in 0..400 {
        let mut dice = Dice::new(seed);
        let mut net = Net::new(3);
        for _ in 0..150 {
            let d = dice.pick(&[A, B, C]);
            let act = dice.roll();
            if act < 0.5 {
                let side = dice.pick(&[0., 999.]);
                let (dx, dy) = (dice.roll() * 800. - 400., dice.roll() * 100. - 50.);
                net.push(d, side, 500., dx, dy);
            } else if act < 0.7 {
                let (key, down) = (dice.pick(&["A", "LShift", "Left"]), dice.roll() < 0.6);
                net.key(d, key, down, 0);
            } else if act < 0.8 {
                let down = dice.roll() < 0.5;
                net.button(d, down, 0);
            } else if !net.waiting().is_empty() {
                let wire = dice.pick(&net.waiting());
                net.deliver(wire);
            }
        }
        net.settle();
        assert!((0..3).filter(|d| net.role(*d) == Controlling).count() <= 1, "{seed}");
        for d in 0..3 {
            let (role, body) = (net.role(d), &net.bodies[d]);
            assert_eq!(body.grabbed, role == Controlling, "{seed}");
            assert_eq!(body.gate.remote(), role == Controlling, "{seed}");
            assert_eq!(body.gate.watching(), role == Controlled, "{seed}");
            if role == Controlled {
                let by = net.sessions[d].peer().unwrap();
                let by = net.air.names.iter().position(|n| *n == by).unwrap();
                assert_eq!(net.sessions[by].peer(), Some(net.air.names[d]), "{seed}");
            } else {
                assert_eq!(net.held(d), 0, "{seed}");
            }
        }
        for d in 0..3 {
            net.with(d, |s, w| s.end(w));
        }
        net.settle();
        assert!((0..3).all(|d| net.held(d) == 0 && net.role(d) == Idle), "{seed}");
    }
}

#[test]
fn the_hotkey_is_an_event_of_its_own_and_a_key_goes_nowhere_after_it() {
    let mut net = Net::new(2);
    net.cross();
    net.key(A, "Esc", true, CTRL | ALT | SHIFT);
    assert_eq!(net.sessions[A].notice(), Some("hotkey"));
    net.settle();
    let before = net.bodies[B].log.len();
    net.key(A, "A", true, 0);
    net.settle();
    assert_eq!(net.bodies[B].log.len(), before);
    let now = net.now;
    net.with(A, |s, w| s.on_local(Event::Activity, now, w)); // harmless when idle
}

#[test]
fn a_phone_takes_a_device_without_an_edge_and_finds_the_pointer_where_it_was() {
    let mut net = Net::new(3);
    let control = |net: &mut Net, peer| {
        net.with(A, |s, w| s.control(peer, w));
        net.settle();
    };
    control(&mut net, "c");
    assert_eq!((net.role(A), net.role(C)), (Controlling, Controlled));
    assert_eq!(net.bodies[C].pointer, (500, 500));
    net.push(A, 0.0, 0.0, 30.0, 0.0);
    net.settle();
    net.with(A, |s, w| s.release(None, w));
    net.settle();
    assert_eq!((net.role(A), net.role(C)), (Idle, Idle));
    control(&mut net, "c");
    assert_eq!(net.bodies[C].pointer, (530, 500));

    net.key(A, "LShift", true, SHIFT);
    net.settle();
    control(&mut net, "b"); // straight from one to the other
    assert_eq!((net.role(B), net.role(C), net.held(C)), (Controlled, Idle, 0));

    net.disconnect(A, C);
    control(&mut net, "c");
    assert_eq!(net.sessions[A].peer(), Some("b"), "it is not connected");
}

#[test]
fn dragged_files_go_along_and_are_dropped_where_the_button_is_let_go() {
    let mut net = Net::new(3);
    net.carry();
    net.push(A, 999., 400., 100., 0.);
    net.settle();
    net.files(B, A, 1);
    assert_eq!(net.drag(B), ["start 110 400 false"]);
    // The pointer waits for the drag to begin, and then catches up.
    net.push(A, 999., 400., 50., 0.);
    net.settle();
    assert_eq!(net.bodies[B].pointer, (110, 400));
    net.started(B);
    assert_eq!(net.bodies[B].pointer, (160, 400));
    assert_eq!(net.held(B), 1);
    net.push(A, 999., 400., 40., 0.);
    net.button(A, false, 0);
    net.settle();
    assert_eq!((net.held(B), net.bodies[B].pointer), (0, (200, 400)));
    assert!(net.drag(B).is_empty());
    // An ordinary click works again.
    net.button(A, true, 0);
    net.settle();
    assert_eq!(net.held(B), 1);
}

#[test]
fn files_that_come_after_the_button_was_let_go_drop_there_or_are_kept() {
    for (far, click) in [(20., false), (300., false), (0., true)] {
        let mut net = Net::new(3);
        net.carry();
        net.button(A, false, 0);
        net.push(A, 999., 400., far, 0.);
        if click {
            net.button(A, true, 0);
            net.button(A, false, 0);
        }
        net.settle();
        net.files(B, A, 1);
        if far > 64. || click {
            assert_eq!(net.drag(B), ["keep"]);
            continue;
        }
        assert_eq!(net.drag(B), ["start 10 400 false"]);
        net.started(B);
        assert_eq!(net.held(B), 0);
        let last = net.bodies[B].log.iter().rev().take(2).cloned().collect::<Vec<_>>();
        assert_eq!(last, ["button 1 false", "move 10 400"]);
    }
}

#[test]
fn nothing_is_dropped_when_the_pointer_that_held_the_files_is_gone() {
    for stage in 0..3 {
        for lost in [true, false] {
            let mut net = Net::new(3);
            net.carry();
            if stage > 0 {
                net.files(B, A, 1);
            }
            if stage > 1 {
                net.started(B);
            }
            net.drag(B);
            if lost {
                net.disconnect(A, B);
            } else {
                net.with(A, |s, w| s.on_local(Event::Hotkey, Instant::now(), w));
                net.settle();
            }
            match stage {
                0 => net.files(B, A, 1),
                1 => net.started(B),
                _ => {}
            }
            let want: &[&str] = if stage == 0 { &["keep"] } else { &["cancel", "keep"] };
            assert_eq!(net.drag(B), want, "stage {stage}");
            assert_eq!(net.held(B), 0);
            assert!(!net.bodies[B].log.contains(&"button 1 false".into()), "it was dropped");
        }
    }
}

#[test]
fn files_are_dragged_home_from_the_device_that_is_controlled() {
    let mut net = Net::new(3);
    net.cross();
    net.button(A, true, 0);
    net.push(A, 999., 400., -500., 0.);
    net.settle();
    assert_eq!((net.role(A), net.drag(B)), (Controlling, vec!["take for a".into()]));
    // It is asked again only after a while, however hard the edge is pushed.
    net.push(A, 999., 400., -5., 0.);
    net.settle();
    assert!(net.drag(B).is_empty());
    net.bodies[B].buttons.clear(); // the host lets go of the drag it took
    net.with(B, |s, w| s.on_drag_taken(true, w));
    net.settle();
    assert_eq!((net.role(A), net.role(B)), (Idle, Idle));
    assert_eq!(net.drag(B), ["haul a 1"]);
    net.bodies[A].pointer = (900, 400);
    net.files(A, B, 1);
    assert_eq!(net.drag(A), ["start 900 400 false"]);
    net.started(A);
    net.bodies[A].pointer = (300, 200); // carried on by the mouse that is here
    net.bodies[A].log.clear();
    net.button(A, false, 0);
    assert_eq!(net.bodies[A].log, ["move 300 200", "button 1 false"]);
    assert_eq!(net.held(A), 0);
    assert!(net.drag(A).is_empty());
}

#[test]
fn files_go_on_to_a_third_device_and_the_one_between_forgets_them() {
    let mut net = Net::new(3);
    net.carry();
    net.files(B, A, 1);
    net.started(B);
    net.drag(B);
    net.push(A, 999., 400., 1500., 0.);
    net.settle();
    assert_eq!((net.role(B), net.role(C)), (Idle, Controlled));
    assert_eq!((net.drag(B), net.drag(A)), (vec!["cancel".into()], vec!["haul c 2".into()]));
    net.files(C, A, 2);
    assert_eq!(net.drag(C).len(), 1);
}

#[test]
fn files_brought_back_to_where_they_were_need_no_copy() {
    let mut net = Net::new(3);
    net.carry();
    net.push(A, 999., 400., -200., 0.);
    net.settle();
    assert_eq!((net.role(A), net.role(B)), (Idle, Idle));
    assert_eq!(net.drag(A), ["start 809 400 true"]);
    net.files(B, A, 1); // too late: nobody wants them there
    assert!(net.drag(B).is_empty());
    // And over again.
    net.started(A);
    net.push(A, 999., 400., 11., 0.);
    net.settle();
    assert_eq!(net.role(B), Controlled);
    assert_eq!(net.drag(A), ["cancel", "haul b 2"]);
}

#[test]
fn a_held_button_that_drags_no_files_stays() {
    let mut net = Net::new(3);
    net.bodies[A].gate.set_drags(true);
    net.button(A, true, 0);
    net.push(A, 999., 400., 11., 0.);
    net.with(A, |s, w| s.on_drag_taken(false, w));
    assert_eq!(net.role(A), Idle);
    // Let go of before the answer came.
    net.now += Duration::from_secs(1);
    net.push(A, 999., 400., 11., 0.);
    net.button(A, false, 0);
    net.with(A, |s, w| s.on_drag_taken(true, w));
    assert_eq!(net.role(A), Idle);
}

#[test]
fn only_the_device_that_was_given_the_files_says_where_they_go() {
    let mut net = Net::new(3);
    let haul = Frame::Drag { session: 9, step: DragStep::Haul, device: "c".into() };
    net.give(B, A, haul);
    assert!(net.drag(B).is_empty());
}

#[test]
fn files_that_nobody_waits_for_any_more_are_called_off() {
    // Escape, carried back, carried on, and replaced by another drag.
    for how in 0..4 {
        for came in [false, true] {
            let mut net = Net::new(3);
            net.carry();
            if came {
                net.files(B, A, 1);
            }
            match how {
                0 => net.key(A, "Esc", true, 0),
                1 => net.push(A, 999., 400., -200., 0.),
                2 => net.push(A, 999., 400., 1500., 0.),
                _ => {
                    net.button(A, false, 0);
                    let step = DragStep::Carry;
                    net.settle();
                    net.give(B, A, Frame::Drag { session: 1, step, device: "c".into() });
                }
            }
            net.settle();
            let want = if came { vec![] } else { vec![("a".to_owned(), 1)] };
            assert_eq!(net.bodies[B].unwanted, want, "case {how}");
        }
    }
    // Those that can still be pasted are wanted.
    let mut net = Net::new(3);
    net.carry();
    net.with(A, |s, w| s.on_local(Event::Hotkey, Instant::now(), w));
    net.settle();
    assert!(net.bodies[B].unwanted.is_empty());
}

#[test]
fn files_that_come_while_others_are_dragged_do_not_take_their_place() {
    let mut net = Net::new(3);
    net.carry();
    net.files(B, A, 1);
    net.files(B, C, 5);
    net.drag(B);
    // The system refuses, and the right ones are kept: see `keep_files`.
    net.bodies[B].files.reverse();
    net.with(B, |s, w| s.on_drag_started(false, w));
    assert_eq!(net.drag(B), ["keep"]);
}

#[test]
fn a_click_ends_though_dragged_files_never_came() {
    for lost in [true, false] {
        let mut net = Net::new(3);
        net.carry();
        if lost {
            net.disconnect(A, B);
            net.air.cut.clear();
        } else {
            net.with(A, |s, w| s.on_local(Event::Hotkey, Instant::now(), w));
            net.settle();
        }
        net.button(A, false, 0);
        net.cross();
        net.button(A, true, 0);
        net.settle();
        assert_eq!(net.held(B), 1);
        net.button(A, false, 0);
        net.settle();
        assert_eq!(net.held(B), 0, "the button stays held");
    }
}

#[test]
fn files_from_another_device_than_the_one_they_are_on_are_not_dropped() {
    let mut net = Net::new(3);
    net.carry();
    net.files(B, C, 1);
    assert!(net.drag(B).is_empty());
    net.files(B, A, 1);
    assert_eq!(net.drag(B).len(), 1);
}

/// A takes files off B, which it controls, and brings them home.
fn fetched() -> Net {
    let mut net = Net::new(3);
    net.cross();
    net.button(A, true, 0);
    net.push(A, 999., 400., -500., 0.);
    net.settle();
    net.drag(B);
    net.bodies[B].buttons.clear();
    net.with(B, |s, w| s.on_drag_taken(true, w));
    net.settle();
    assert_eq!(net.drag(B), ["haul a 1"]);
    net
}

#[test]
fn files_go_on_and_back_as_long_as_they_are_carried() {
    let mut net = fetched();
    // Back to where they are, and from there to a third device.
    net.push(A, 999., 400., 11., 0.);
    net.settle();
    assert_eq!(net.drag(B), ["start 10 400 true"]);
    net.started(B);
    net.push(A, 999., 400., 1500., 0.);
    net.settle();
    assert_eq!(net.drag(B), ["cancel", "haul c 3"]);
}

#[test]
fn files_do_not_go_on_after_escape() {
    for begun in [false, true] {
        let mut net = Net::new(3);
        net.carry();
        if begun {
            net.files(B, A, 1);
            net.started(B);
        }
        net.key(A, "Esc", true, 0);
        net.key(A, "Esc", false, 0);
        net.push(A, 999., 400., -200., 0.);
        net.settle();
        assert!(net.drag(A).is_empty(), "begun: {begun}");
        // Once the button is let go, the pointer crosses as ever.
        net.button(A, false, 0);
        net.push(A, 999., 400., -200., 0.);
        net.settle();
        assert_eq!((net.role(A), net.held(B)), (Idle, 0));
        assert!(net.drag(A).is_empty());
    }
}

#[test]
fn files_go_nowhere_once_they_are_not_carried_any_more() {
    let haul = |session| Frame::Drag { session, step: DragStep::Haul, device: "c".into() };
    let mut net = fetched();
    net.give(B, A, haul(1));
    assert!(net.drag(B).is_empty(), "the same session asks twice");
    net.give(B, A, haul(2));
    assert!(net.drag(B).is_empty(), "nobody claimed that session");
    net.button(A, false, 0);
    for _ in 0..2 {
        net.cross();
        net.push(A, 999., 400., -500., 0.);
        net.settle();
    }
    net.give(B, A, haul(3));
    assert!(net.drag(B).is_empty(), "another drag, or none, was between");
}

#[test]
fn a_release_that_overtakes_the_answer_keeps_the_pointer_here() {
    let mut net = Net::new(3);
    net.bodies[A].gate.set_drags(true);
    net.button(A, true, 0);
    net.push(A, 999., 400., 11., 0.);
    // The hook knows of it, and the session does not yet.
    net.bodies[A].gate.button(1, false, 0);
    net.with(A, |s, w| s.on_drag_taken(true, w));
    assert_eq!(net.role(A), Idle);
    assert!(net.bodies[A].gate.held_away().1.is_empty());
}

#[test]
fn files_that_will_not_come_are_not_waited_for() {
    let mut net = Net::new(3);
    net.carry();
    let lost = |net: &mut Net, from, session| {
        let mut waited = false;
        net.with(B, |s, _| waited = s.on_files_lost(from, session));
        waited
    };
    assert!(!lost(&mut net, "c", 1) && !lost(&mut net, "a", 2));
    assert!(lost(&mut net, "a", 1));
    net.files(B, A, 1);
    net.button(A, false, 0);
    net.settle();
    assert!(net.drag(B).is_empty() && net.held(B) == 0);
}

#[test]
fn a_push_with_the_button_held_says_nothing_of_a_block() {
    let mut net = Net::new(3);
    net.bodies[A].gate.set_drags(true);
    net.bodies[A].why = Some("locked");
    net.button(A, true, 0);
    net.push(A, 999., 400., 11., 0.);
    assert!(net.drag(A).is_empty() && net.sessions[A].notice().is_none());
    net.button(A, false, 0);
    net.push(A, 999., 400., 11., 0.);
    assert_eq!(net.sessions[A].notice(), Some("locked"));
}

#[test]
fn files_dropped_where_they_were_go_nowhere_after() {
    let mut net = fetched();
    net.push(A, 999., 400., 11., 0.);
    net.settle();
    net.started(B);
    net.button(A, false, 0);
    net.settle();
    net.drag(B);
    let haul = Frame::Drag { session: 2, step: DragStep::Haul, device: "c".into() };
    net.give(B, A, haul);
    assert!(net.drag(B).is_empty());
}

#[test]
fn a_swipe_goes_back_from_what_another_showed() {
    let mut net = Net::new(2);
    net.push(A, 999., 400., 11., 0.);
    net.settle();
    assert_eq!(net.role(B), Controlled);
    let swipe = |net: &mut Net, way| {
        net.bodies[B].log.clear();
        assert!(net.bodies[A].gate.swipe(way));
        net.drain(A);
        net.settle();
        let swipes = net.bodies[B].log.iter().filter(|l| l.starts_with("swipe"));
        swipes.cloned().collect::<Vec<_>>()
    };
    net.key(A, "LCtrl", true, CTRL);
    assert_eq!(swipe(&mut net, Way::Down), ["swipe Down"]);
    net.key(A, "LCtrl", false, 0);
    // From the desktop with a swipe up, and from all windows with one down.
    assert_eq!(swipe(&mut net, Way::Up), ["swipe Down"]);
    assert_eq!(swipe(&mut net, Way::Up), ["swipe Up"]);
    assert_eq!(swipe(&mut net, Way::Right), ["swipe Right"]);
    assert_eq!(swipe(&mut net, Way::Down), ["swipe Up"]);
    // Not when the way across ended it, or left the desktop.
    swipe(&mut net, Way::Up);
    swipe(&mut net, Way::Left);
    assert_eq!(swipe(&mut net, Way::Down), ["swipe Down"]);
    swipe(&mut net, Way::Right);
    assert_eq!(swipe(&mut net, Way::Up), ["swipe Up"]);
    // Shift alone chooses nothing. A key and a click do.
    net.key(A, "LShift", true, SHIFT);
    net.key(A, "LShift", false, 0);
    assert_eq!(swipe(&mut net, Way::Down), ["swipe Up"]);
    swipe(&mut net, Way::Up);
    net.key(A, "Enter", true, 0);
    net.key(A, "Enter", false, 0);
    assert_eq!(swipe(&mut net, Way::Down), ["swipe Down"]);
    net.button(A, true, 0);
    net.button(A, false, 0);
    assert_eq!(swipe(&mut net, Way::Up), ["swipe Up"]);
}
