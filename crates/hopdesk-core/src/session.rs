//! Who has control. A state machine with no input or output of its own.
//!
//! One device has control at a time. A claim is a number and an address, and
//! the greater pair wins, so two devices that take over at the same moment
//! agree on which of them did. Every input frame carries the number of the
//! claim it belongs to, and one from any other claim is ignored.
//!
//! This device is idle (its input is its own), controlling another, or
//! controlled by another.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use crate::gate::Event;
use crate::keymap::{Here, Out, Translator, PRINTED};
use crate::layout::{nearest, Desk, Spot};
use crate::wire::{Frame, ALT, CTRL, GUI, LATEST_POINTER, LATEST_SCROLL, SCALE};

/// A bumped desk must not take control away: this many pixels, without a
/// pause.
const NUDGE: f64 = 12.0;
const NUDGE_PAUSE: Duration = Duration::from_millis(500);

pub const LOST: &str = "the connection was lost";
pub const TAKEN: &str = "another device took control";
pub const GONE: &str = "that screen is gone";
pub const NOT_YET: &str = "that device has not said what its screens are yet";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Idle,
    Controlling,
    Controlled,
}

/// Everything the session does to the world. It is called while the session
/// decides, so none of it may call the session back.
pub trait Host: Here {
    /// The devices with an open link.
    fn up(&self) -> Vec<String>;
    /// Whether it is connected and answers.
    fn is_up(&self, peer: &str) -> bool;
    /// Every one arrives, in order, or the link ends.
    fn reliable(&mut self, peer: &str, frame: &Frame);
    /// A newer one with the same key replaces it.
    fn latest(&mut self, peer: &str, key: u8, frame: &Frame);

    /// Holds the pointer still and hides it, and sends input away.
    fn grab(&mut self);
    /// Input is this device's again, with the pointer here.
    fn ungrab(&mut self, x: i32, y: i32);
    /// Where [`Host::ungrab`] would put the pointer, for the return hotkey.
    fn set_home(&mut self, x: i32, y: i32);
    /// Another device controls this one, so its own input matters.
    fn watch(&mut self, watching: bool);

    fn move_to(&mut self, x: i32, y: i32);
    fn button(&mut self, button: u8, down: bool);
    fn scroll(&mut self, dx: i32, dy: i32);
    fn key(&mut self, usage: u16, down: bool, repeat: bool);
    fn text(&mut self, text: &str);

    /// Why input must not leave this device right now, or `None`.
    fn blocked(&self) -> Option<String>;
    fn translator(&self, peer: &str) -> Translator;
    /// The pointer moved from one device to another.
    fn crossed(&mut self, from: &str, to: &str);
    /// The role, the peer or the notice changed.
    fn changed(&mut self);
}

type Claim = (u32, String);

pub struct Session {
    me: String,
    desk: Desk,
    role: Role,
    peer: String,
    claim: Claim,
    notice: Option<String>,

    // Controlling: where the pointer is there, where it started, and where to
    // put ours back.
    spot: Spot,
    origin: (i32, i32),
    home: (i32, i32),
    wheel: (f64, f64),
    buttons: BTreeSet<u8>,
    // Controlled.
    keys: Option<Translator>,
    pressed: BTreeSet<u8>,
    scrolled: (i32, i32),
    /// A pointer frame that overtook its Enter: session, peer, totals.
    early: Option<(u32, String, (i32, i32))>,
    nudge: Option<(f64, Instant)>,
}

fn round(v: f64) -> i32 {
    v.round_ties_even() as i32
}

impl Session {
    pub fn new(me: impl Into<String>, desk: Desk) -> Session {
        let me = me.into();
        Session {
            spot: Spot::new(me.clone(), 0.0, 0.0),
            me,
            desk,
            role: Role::Idle,
            peer: String::new(),
            claim: (0, String::new()),
            notice: None,
            origin: (0, 0),
            home: (0, 0),
            wheel: (0.0, 0.0),
            buttons: BTreeSet::new(),
            keys: None,
            pressed: BTreeSet::new(),
            scrolled: (0, 0),
            early: None,
            nudge: None,
        }
    }

    pub fn role(&self) -> Role {
        self.role
    }

    /// The device this one controls, or that controls it.
    pub fn peer(&self) -> Option<&str> {
        (self.role != Role::Idle).then_some(self.peer.as_str())
    }

    /// The greatest claim seen: number, owner.
    pub fn claim(&self) -> (u32, &str) {
        (self.claim.0, &self.claim.1)
    }

    /// Why control last ended or was refused, for the user.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub fn desk(&self) -> &Desk {
        &self.desk
    }

    // -- this device's own input --------------------------------------------

    pub fn on_local(&mut self, event: Event, now: Instant, host: &mut dyn Host) {
        match (event, self.role) {
            (Event::Hotkey, _) => self.release(Some("hotkey"), host),
            (event, Role::Controlling) => self.forward(event, host),
            (event, Role::Controlled) => self.maybe_take_back(event, now, host),
            (Event::Move { x, y, dx, dy }, Role::Idle) => self.maybe_cross(x, y, dx, dy, host),
            _ => {}
        }
    }

    fn maybe_cross(&mut self, x: f64, y: f64, dx: f64, dy: f64, host: &mut dyn Host) {
        let unit = self.desk.scale(&self.me);
        let to = self.desk.step(&Spot::new(&*self.me, x, y), dx / unit, dy / unit, false);
        if to.device == self.me || !host.is_up(&to.device) {
            return;
        }
        if let Some(why) = host.blocked() {
            return self.say(Some(&why), host);
        }
        if let Some(here) = nearest(self.desk.monitors(&self.me), x, y) {
            self.set_home(here.clamp(x, y, 3), host);
        }
        self.take(to, host);
    }

    /// Takes control of a device without an edge to cross, as a phone does.
    pub fn control(&mut self, peer: &str, host: &mut dyn Host) {
        let there = self.role == Role::Controlling && self.peer == peer;
        if there || peer == self.me || !host.is_up(peer) {
            return;
        }
        if let Some(why) = host.blocked() {
            return self.say(Some(&why), host);
        }
        let Some(main) = nearest(self.desk.monitors(peer), 0.0, 0.0) else {
            return self.say(Some(NOT_YET), host);
        };
        // Where it was left, or else the middle of the main screen.
        let to = match self.spot.device == peer {
            true => self.spot.clone(),
            false => {
                let middle = |at: i32, size: i32| (at + size / 2) as f64;
                Spot::new(peer, middle(main.x, main.w), middle(main.y, main.h))
            }
        };
        match self.role {
            Role::Controlling => {
                host.reliable(&self.peer, &Frame::Leave { session: self.claim.0 });
            }
            Role::Controlled => self.let_go(host),
            Role::Idle => {}
        }
        self.take(to, host);
    }

    fn set_home(&mut self, home: (i32, i32), host: &mut dyn Host) {
        self.home = home;
        host.set_home(home.0, home.1);
    }

    /// Claims control and puts the pointer on another device.
    fn take(&mut self, to: Spot, host: &mut dyn Host) {
        let from = if self.role == Role::Controlling { &self.spot.device } else { &self.me };
        let (from, device) = (from.clone(), to.device.clone());
        self.claim = (self.claim.0.wrapping_add(1), self.me.clone());
        self.role = Role::Controlling;
        self.peer.clone_from(&device);
        self.origin = (round(to.x), round(to.y));
        self.spot = to;
        self.wheel = (0.0, 0.0);
        self.buttons.clear();
        host.watch(false);
        host.grab();
        self.tell_all(host);
        let (x, y) = self.origin;
        host.reliable(&device, &Frame::Enter { session: self.claim.0, x, y });
        self.say(None, host);
        host.crossed(&from, &device);
    }

    fn claim_frame(&self) -> Frame {
        Frame::Claim { session: self.claim.0, owner: self.claim.1.clone() }
    }

    fn tell_all(&self, host: &mut dyn Host) {
        for peer in host.up() {
            host.reliable(&peer, &self.claim_frame());
        }
    }

    fn totals(&self) -> (i32, i32) {
        let total = |at: f64, origin: i32| round((at - origin as f64) * SCALE);
        (total(self.spot.x, self.origin.0), total(self.spot.y, self.origin.1))
    }

    fn forward(&mut self, event: Event, host: &mut dyn Host) {
        let session = self.claim.0;
        match event {
            Event::Move { dx, dy, .. } => {
                let unit = self.desk.scale(&self.me);
                let stay = !self.buttons.is_empty();
                let to = self.desk.step(&self.spot, dx / unit, dy / unit, stay);
                if to.device == self.peer {
                    self.spot = to;
                    let (x, y) = self.totals();
                    host.latest(&self.peer, LATEST_POINTER, &Frame::Pointer { session, x, y });
                } else if to.device == self.me {
                    if let Some(here) = nearest(self.desk.monitors(&self.me), to.x, to.y) {
                        self.set_home(here.clamp(to.x, to.y, 0), host);
                    }
                    self.release(None, host);
                } else if host.is_up(&to.device) {
                    host.reliable(&self.peer, &Frame::Leave { session });
                    self.take(to, host);
                }
            }
            Event::Wheel { dx, dy } => {
                self.wheel.0 += dx;
                self.wheel.1 += dy;
                let (x, y) = (round(self.wheel.0), round(self.wheel.1));
                host.latest(&self.peer, LATEST_SCROLL, &Frame::Scroll { session, x, y });
            }
            Event::Click { button, down, mods } => {
                if down {
                    self.buttons.insert(button);
                } else {
                    self.buttons.remove(&button);
                }
                let (x, y) = self.totals();
                host.reliable(&self.peer, &Frame::Button { session, x, y, button, down, mods });
            }
            Event::Key(mut key) => {
                // What a shortcut's key has printed on it, so that it is found
                // on a keyboard with another layout.
                let shortcut = key.mods & (CTRL | ALT | GUI) != 0 && PRINTED.contains(&key.usage);
                if key.down && shortcut && key.char.is_empty() && !key.dead {
                    key.char = host.typed(key.usage, false);
                }
                let (x, y) = self.totals();
                host.reliable(&self.peer, &Frame::Key { session, x, y, key });
            }
            Event::Activity | Event::Hotkey => {}
        }
    }

    /// Stops controlling another device: input is this device's again.
    pub fn release(&mut self, reason: Option<&str>, host: &mut dyn Host) {
        if self.role != Role::Controlling {
            return;
        }
        let peer = self.go_home(reason, host);
        host.reliable(&peer, &Frame::Leave { session: self.claim.0 });
        host.crossed(&peer, &self.me);
    }

    fn go_home(&mut self, reason: Option<&str>, host: &mut dyn Host) -> String {
        host.ungrab(self.home.0, self.home.1);
        self.role = Role::Idle;
        self.buttons.clear();
        self.say(reason, host);
        std::mem::take(&mut self.peer)
    }

    fn maybe_take_back(&mut self, event: Event, now: Instant, host: &mut dyn Host) {
        match event {
            Event::Move { dx, dy, .. } => {
                let so_far = match self.nudge {
                    Some((far, when)) if now.duration_since(when) <= NUDGE_PAUSE => far,
                    _ => 0.0,
                };
                let far = so_far + dx.abs() + dy.abs();
                self.nudge = Some((far, now));
                if far < NUDGE {
                    return;
                }
            }
            Event::Activity => {}
            _ => return,
        }
        self.let_go(host);
        self.claim = (self.claim.0.wrapping_add(1), self.me.clone());
        self.tell_all(host);
    }

    // -- the other devices --------------------------------------------------

    pub fn on_down(&mut self, peer: &str, host: &mut dyn Host) {
        if self.peer != peer {
            return;
        }
        match self.role {
            Role::Controlling => {
                self.go_home(Some(LOST), host);
            }
            Role::Controlled => self.let_go(host),
            Role::Idle => {}
        }
    }

    /// Nothing comes from a device, though the link may recover. Neither side
    /// waits for that: input comes home, and nothing stays held down.
    pub fn on_quiet(&mut self, peer: &str, host: &mut dyn Host) {
        if self.peer != peer {
            return;
        }
        match self.role {
            Role::Controlling => {
                let peer = self.go_home(Some(LOST), host);
                // For when it hears again: until then it thinks we are there.
                host.reliable(&peer, &Frame::Leave { session: self.claim.0 });
            }
            // It may still hear us, and then goes on where it was.
            Role::Controlled => self.lift(host),
            Role::Idle => {}
        }
    }

    pub fn on_frame(&mut self, peer: &str, frame: Frame, host: &mut dyn Host) {
        match frame {
            // A restarted device counts from zero; catch up with it, and it
            // with us, or its first claims would lose.
            Frame::Hello(hello) => {
                if hello.session > self.claim.0 {
                    self.claim = (hello.session, String::new());
                }
            }
            Frame::Enter { session, x, y } => self.on_enter(peer, session, x, y, host),
            Frame::Claim { session, owner } => self.on_claim((session, owner), host),
            Frame::Pointer { session, x, y }
                if self.role != Role::Controlled || session > self.claim.0 =>
            {
                self.early = Some((session, peer.to_owned(), (x, y))); // it overtook Enter
            }
            frame => {
                if self.role == Role::Controlled && peer == self.peer {
                    self.apply(frame, host);
                }
            }
        }
    }

    fn on_enter(&mut self, peer: &str, session: u32, x: i32, y: i32, host: &mut dyn Host) {
        let claim = (session, peer.to_owned());
        if claim < self.claim {
            return host.reliable(peer, &self.claim_frame());
        }
        self.on_claim(claim, host);
        if self.role == Role::Controlled {
            self.let_go(host); // it entered twice: start clean
        }
        self.role = Role::Controlled;
        self.peer = peer.to_owned();
        self.origin = (x, y);
        self.scrolled = (0, 0);
        self.nudge = None;
        self.keys = Some(host.translator(peer));
        host.watch(true);
        self.point(0, 0, host);
        if let Some((early, from, (x, y))) = self.early.take() {
            if early == session && from == peer {
                self.point(x, y, host);
            }
        }
        self.say(None, host);
    }

    fn on_claim(&mut self, claim: Claim, host: &mut dyn Host) {
        if claim <= self.claim {
            return;
        }
        self.claim = claim;
        let old = self.peer.clone();
        match self.role {
            Role::Controlling => {
                self.go_home(Some(TAKEN), host);
                // Its session is over whichever claim it has heard of so far.
                host.reliable(&old, &self.claim_frame());
            }
            Role::Controlled => {
                self.let_go(host);
                if old != self.claim.1 {
                    host.reliable(&old, &self.claim_frame());
                }
            }
            Role::Idle => {}
        }
    }

    fn point(&self, x: i32, y: i32, host: &mut dyn Host) {
        let px = self.origin.0 as f64 + x as f64 / SCALE;
        let py = self.origin.1 as f64 + y as f64 / SCALE;
        if let Some(monitor) = nearest(self.desk.monitors(&self.me), px, py) {
            let (x, y) = monitor.clamp(px, py, 0);
            host.move_to(x, y);
        }
    }

    fn apply(&mut self, frame: Frame, host: &mut dyn Host) {
        let current = self.claim.0;
        match frame {
            Frame::Pointer { session, x, y } if session == current => self.point(x, y, host),
            Frame::Scroll { session, x, y } if session == current => {
                let (dx, dy) = (x.wrapping_sub(self.scrolled.0), y.wrapping_sub(self.scrolled.1));
                self.scrolled = (x, y);
                if (dx, dy) != (0, 0) {
                    host.scroll(dx, dy);
                }
            }
            Frame::Button { session, x, y, button, down, mods } if session == current => {
                self.point(x, y, host);
                if down == self.pressed.contains(&button) {
                    return;
                }
                if let Some(keys) = &mut self.keys {
                    let outs = keys.pointer_mods(mods, host);
                    perform(outs, host);
                }
                if down {
                    self.pressed.insert(button);
                } else {
                    self.pressed.remove(&button);
                }
                host.button(button, down);
            }
            Frame::Key { session, key, .. } if session == current => {
                if let Some(keys) = &mut self.keys {
                    let outs = keys.key(&key, host);
                    perform(outs, host);
                }
            }
            Frame::Leave { session } if session == current => {
                let peer = self.peer.clone();
                self.let_go(host);
                host.crossed(&self.me, &peer);
            }
            _ => {}
        }
    }

    /// Releases every key and button another device holds here.
    fn lift(&mut self, host: &mut dyn Host) {
        if let Some(keys) = &mut self.keys {
            perform(keys.release_all(), host);
        }
        for button in std::mem::take(&mut self.pressed) {
            host.button(button, false);
        }
    }

    /// Ends what another device does here.
    fn let_go(&mut self, host: &mut dyn Host) {
        self.lift(host);
        self.keys = None;
        host.watch(false);
        if self.role == Role::Controlled {
            self.role = Role::Idle;
            self.peer.clear();
        }
        host.changed();
    }

    // -- the rest of the app ------------------------------------------------

    /// The screens or their places changed.
    pub fn set_desk(&mut self, desk: Desk, host: &mut dyn Host) {
        self.desk = desk;
        if self.role == Role::Controlling && !self.desk.has(&self.peer) {
            self.release(Some(GONE), host);
        }
    }

    pub fn check_blocked(&mut self, host: &mut dyn Host) {
        if self.role == Role::Controlling {
            if let Some(why) = host.blocked() {
                self.release(Some(&why), host);
            }
        }
    }

    /// Quit or sleep: nothing stays held, here or there.
    pub fn end(&mut self, host: &mut dyn Host) {
        match self.role {
            Role::Controlling => self.release(None, host),
            Role::Controlled => self.let_go(host),
            Role::Idle => {}
        }
    }

    fn say(&mut self, notice: Option<&str>, host: &mut dyn Host) {
        self.notice = notice.map(str::to_owned);
        host.changed();
    }
}

fn perform(outs: Vec<Out>, host: &mut dyn Host) {
    for out in outs {
        match out {
            Out::Press { usage, down, repeat } => host.key(usage, down, repeat),
            Out::Text(text) => host.text(&text),
        }
    }
}
