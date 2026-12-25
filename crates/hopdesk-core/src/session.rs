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
use crate::keymap::{is_modifier, kind, Here, Out, Translator, ESCAPE, PRINTED};
use crate::layout::{nearest, Desk, Spot};
use crate::wire::{DragStep, Frame, Way, ALT, CTRL, GUI, LATEST_POINTER, LATEST_SCROLL, SCALE};

/// A bumped desk must not take control away: this many pixels, without a
/// pause.
const NUDGE: f64 = 12.0;
const NUDGE_PAUSE: Duration = Duration::from_millis(500);

/// How often to ask whether the button that is held drags files.
const ASK_EVERY: Duration = Duration::from_millis(300);
/// Files that come after the button was let go are still dropped when the
/// pointer has not gone further than this. Else the drop could be anywhere.
const NEAR: i32 = 64;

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
    /// Does what a swipe with three fingers does on this system. Says whether
    /// all windows, or the desktop, are still shown after it.
    fn swipe(&mut self, way: Way) -> bool;
    fn key(&mut self, usage: u16, down: bool, repeat: bool);
    fn text(&mut self, text: &str);

    /// The main button went down here, which may begin a drag.
    fn pressed(&mut self);
    /// Finds out whether files are being dragged here that can go to a device.
    /// If so it ends that drag without a drop and keeps them for
    /// [`Host::haul`]. The answer comes by [`Session::on_drag_taken`].
    fn take_drag(&mut self, to: &str);
    /// The main button, held here, is now held on another device. Says no when
    /// it was let go meanwhile.
    fn button_away(&mut self) -> bool;
    /// Sends what [`Host::take_drag`] took to a device, which knows it by the
    /// session.
    fn haul(&mut self, to: &str, session: u32);
    /// Whether what a session carries has come from a device.
    fn has_files(&self, from: &str, session: u32) -> bool;
    /// Begins a drag here, with the button held, of the files that `came` from a
    /// device for a session or, without one, of those it took. The answer comes
    /// by [`Session::on_drag_started`].
    fn start_drag(&mut self, at: (i32, i32), came: Option<(&str, u32)>);
    /// Ends a drag that began here, without a drop.
    fn cancel_drag(&mut self);
    /// Puts the files that came from a device for a session on the clipboard,
    /// for want of a drop.
    fn keep_files(&mut self, from: &str, session: u32);
    /// The files that a device sends here for a session are of no use any more.
    fn unwanted(&mut self, from: &str, session: u32);
    /// Where this device's pointer is.
    fn pointer(&self) -> (i32, i32);

    /// Why input must not leave this device right now, or `None`.
    fn blocked(&self) -> Option<String>;
    fn translator(&self, peer: &str) -> Translator;
    /// The pointer moved from one device to another.
    fn crossed(&mut self, from: &str, to: &str);
    /// The role, the peer or the notice changed.
    fn changed(&mut self);
}

type Claim = (u32, String);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// The files are on their way.
    Coming,
    /// The system is asked to drag them.
    Starting,
    /// It drags them, and the button is held here.
    Live,
}

/// Files that a pointer carried to this device.
struct Drop {
    session: u32,
    /// The device they are on.
    from: String,
    stage: Stage,
    /// Where the button was let go, before there was anything to drop.
    up: Option<(i32, i32)>,
    /// They must not be dropped any more: the pointer left, or did something
    /// else.
    spoiled: bool,
    /// Where the pointer went while the drag started.
    late: Option<(i32, i32)>,
}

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
    /// The swipe, up or down, that showed all windows or the desktop, while
    /// nothing was chosen there yet.
    shown: Option<Way>,
    /// A pointer frame that overtook its Enter: session, peer, totals.
    early: Option<(u32, String, (i32, i32))>,
    nudge: Option<(f64, Instant)>,

    // Dragging. The main button is held here, by this device's own mouse.
    held: bool,
    /// Where the pointer goes if it turns out that files are dragged.
    want: Option<Spot>,
    asked: Option<Instant>,
    /// Controlling, with files from this device in hand.
    carry: Option<String>,
    /// Who may say where the files that were dragged here go, and in which
    /// sessions: the one that took them, and the next. Each time they go on the
    /// session after that is the only one, so this ends with the drag.
    giving: Option<(String, [u32; 2])>,
    /// The device in control asked what is dragged here.
    asked_by: Option<String>,
    drop: Option<Drop>,
    /// Where another device last put the pointer.
    last: (i32, i32),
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
            shown: None,
            early: None,
            nudge: None,
            held: false,
            want: None,
            asked: None,
            carry: None,
            giving: None,
            asked_by: None,
            drop: None,
            last: (0, 0),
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
            (Event::Held(down), _) => {
                self.held = down;
                if down {
                    host.pressed();
                    // It is a click of its own, and no longer that drop.
                    self.spoil_late_drop();
                } else {
                    self.want = None;
                }
            }
            (event, Role::Controlling) => self.forward(event, now, host),
            (event, Role::Controlled) => self.maybe_take_back(event, now, host),
            (Event::Move { x, y, dx, dy }, Role::Idle) => {
                let Some(to) = self.over_edge(x, y, dx, dy, host) else { return };
                if let Some(why) = host.blocked() {
                    return self.say(Some(&why), host);
                }
                self.leave_from(x, y, host);
                // Files carried here, and not let go of, go on with it.
                let on = self.drop.take_if(|d| d.up.is_none() && !d.spoiled);
                if let Some(Drop { from, stage, .. }) = on {
                    if stage == Stage::Live {
                        host.cancel_drag();
                    }
                    self.carry = Some(from);
                }
                self.take(to, host);
            }
            (Event::Drag { x, y, dx, dy }, Role::Idle) if self.held && self.may_ask(now) => {
                // It may be no drag of files at all, so nothing is said of a block.
                let to = self.over_edge(x, y, dx, dy, host);
                if let Some(to) = to.filter(|_| host.blocked().is_none()) {
                    self.leave_from(x, y, host);
                    let device = to.device.clone();
                    self.asked = Some(now);
                    self.want = Some(to);
                    host.take_drag(&device);
                }
            }
            (Event::Click { button: 1, down: false, .. }, Role::Idle) => {
                let at = host.pointer();
                self.let_drop(at, host);
            }
            _ => {}
        }
    }

    /// Where a push on this device ends, if that is on another which can be
    /// controlled.
    fn over_edge(&self, x: f64, y: f64, dx: f64, dy: f64, host: &dyn Host) -> Option<Spot> {
        let unit = self.desk.scale(&self.me);
        let to = self.desk.step(&Spot::new(&*self.me, x, y), dx / unit, dy / unit, false);
        (to.device != self.me && host.is_up(&to.device)).then_some(to)
    }

    /// The pointer comes back to where it left this device.
    fn leave_from(&mut self, x: f64, y: f64, host: &mut dyn Host) {
        if let Some(here) = nearest(self.desk.monitors(&self.me), x, y) {
            self.set_home(here.clamp(x, y, 3), host);
        }
    }

    fn may_ask(&self, now: Instant) -> bool {
        self.asked.is_none_or(|at| now.duration_since(at) >= ASK_EVERY)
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
        self.want = None;
        self.held = false;
        host.watch(false);
        host.grab();
        self.tell_all(host);
        let (x, y) = self.origin;
        let session = self.claim.0;
        host.reliable(&device, &Frame::Enter { session, x, y });
        self.say(None, host);
        if let Some(source) = self.carry.clone() {
            self.buttons.insert(1);
            let step = DragStep::Carry;
            host.reliable(&device, &Frame::Drag { session, step, device: source.clone() });
            self.send_for(&source, &device, host);
        }
        // After the files in hand: what was copied may have to wait for the user.
        host.crossed(&from, &device);
    }

    /// Has the files that `source` took from a drag sent to a device.
    fn send_for(&self, source: &str, to: &str, host: &mut dyn Host) {
        let session = self.claim.0;
        if source == to {
            return; // they are there
        }
        if source == self.me {
            return host.haul(to, session);
        }
        let step = DragStep::Haul;
        host.reliable(source, &Frame::Drag { session, step, device: to.to_owned() });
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

    fn forward(&mut self, event: Event, now: Instant, host: &mut dyn Host) {
        let session = self.claim.0;
        match event {
            Event::Move { dx, dy, .. } => {
                let unit = self.desk.scale(&self.me);
                let stay = !self.buttons.is_empty() && self.carry.is_none();
                let to = self.desk.step(&self.spot, dx / unit, dy / unit, stay);
                if stay && self.buttons.iter().eq(&[1]) && self.may_ask(now) {
                    let past = self.desk.step(&self.spot, dx / unit, dy / unit, false);
                    let there = &past.device;
                    if *there != self.peer && (*there == self.me || host.is_up(there)) {
                        self.asked = Some(now);
                        let (step, device) = (DragStep::Ask, there.clone());
                        self.want = Some(past);
                        host.reliable(&self.peer, &Frame::Drag { session, step, device });
                    }
                }
                if to.device == self.peer {
                    self.spot = to;
                    let (x, y) = self.totals();
                    host.latest(&self.peer, LATEST_POINTER, &Frame::Pointer { session, x, y });
                } else {
                    self.go_on(to, host);
                }
            }
            Event::Wheel { dx, dy } => {
                self.wheel.0 += dx;
                self.wheel.1 += dy;
                let (x, y) = (round(self.wheel.0), round(self.wheel.1));
                host.latest(&self.peer, LATEST_SCROLL, &Frame::Scroll { session, x, y });
            }
            Event::Swipe(way) => {
                host.reliable(&self.peer, &Frame::Swipe { session, way });
            }
            Event::Click { button, down, mods } => {
                if down {
                    self.buttons.insert(button);
                } else {
                    self.buttons.remove(&button);
                    if button == 1 {
                        (self.carry, self.want) = (None, None);
                    }
                }
                let (x, y) = self.totals();
                host.reliable(&self.peer, &Frame::Button { session, x, y, button, down, mods });
            }
            Event::Key(mut key) => {
                // It ends the drag there, so the files must not go on from it.
                if key.down && key.usage == ESCAPE {
                    (self.carry, self.want) = (None, None);
                }
                // What a shortcut's key has printed on it, so that it is found
                // on a keyboard with another layout.
                let shortcut = key.mods & (CTRL | ALT | GUI) != 0 && PRINTED.contains(&key.usage);
                if key.down && shortcut && key.char.is_empty() && !key.dead {
                    key.char = host.typed(key.usage, false);
                }
                let (x, y) = self.totals();
                host.reliable(&self.peer, &Frame::Key { session, x, y, key });
            }
            Event::Activity | Event::Hotkey | Event::Drag { .. } | Event::Held(_) => {}
        }
    }

    /// From the device it controls to the next one, or home.
    fn go_on(&mut self, to: Spot, host: &mut dyn Host) {
        let session = self.claim.0;
        let home = to.device == self.me;
        if !home && !host.is_up(&to.device) {
            return;
        }
        let carried = self.carry.clone();
        if carried.as_ref().is_some_and(|source| *source != self.peer) {
            let (step, device) = (DragStep::Forget, String::new());
            host.reliable(&self.peer, &Frame::Drag { session, step, device });
        }
        if !home {
            host.reliable(&self.peer, &Frame::Leave { session });
            return self.take(to, host);
        }
        if let Some(here) = nearest(self.desk.monitors(&self.me), to.x, to.y) {
            self.set_home(here.clamp(to.x, to.y, 0), host);
        }
        // Asked for first: a device that is left offers what was copied there.
        if let Some(source) = &carried {
            self.send_for(source, &self.me, host);
        }
        self.release(None, host);
        if let Some(source) = carried {
            self.expect(session, source, self.home, host);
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
        (self.carry, self.want) = (None, None);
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
        self.giving.take_if(|(to, _)| to == peer);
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
            Frame::Drag { session, step, device } => {
                self.on_drag(peer, session, step, device, host);
            }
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
        self.spoil(host); // what was carried here before is not for this pointer
        self.want = None;
        self.role = Role::Controlled;
        self.peer = peer.to_owned();
        self.origin = (x, y);
        self.scrolled = (0, 0);
        self.shown = None;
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

    fn point(&mut self, x: i32, y: i32, host: &mut dyn Host) {
        let px = self.origin.0 as f64 + x as f64 / SCALE;
        let py = self.origin.1 as f64 + y as f64 / SCALE;
        if let Some(monitor) = nearest(self.desk.monitors(&self.me), px, py) {
            let (x, y) = monitor.clamp(px, py, 0);
            self.last = (x, y);
            // While a drag starts, the pointer has to stay where it does.
            match self.drop.as_mut().filter(|d| d.stage == Stage::Starting) {
                Some(drop) => drop.late = Some((x, y)),
                None => host.move_to(x, y),
            }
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
            Frame::Swipe { session, way } if session == current => {
                // It has nothing to do with the modifiers that are held.
                if let Some(keys) = &mut self.keys {
                    let outs = keys.pointer_mods(0, host);
                    perform(outs, host);
                }
                let across = matches!(way, Way::Left | Way::Right);
                self.shown = match self.shown {
                    // What shows all windows, or the desktop, also ends that.
                    Some(shown) if !across => {
                        host.swipe(shown);
                        None
                    }
                    shown => {
                        let stays = host.swipe(way);
                        let shown =
                            if across { shown.filter(|s| *s == Way::Up) } else { Some(way) };
                        shown.filter(|_| stays)
                    }
                };
            }
            Frame::Button { session, x, y, button, down, mods } if session == current => {
                self.point(x, y, host);
                if down {
                    self.shown = None;
                }
                // Not the end of a click, nor of a drag whose files never came.
                let holds = |d: &Drop| d.session == current && !d.spoiled && d.up.is_none();
                let click = self.pressed.contains(&1);
                if button == 1 && !down && !click && self.drop.as_ref().is_some_and(holds) {
                    return self.let_drop(self.last, host);
                }
                if down {
                    self.spoil_late_drop();
                }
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
                // Shift and the like choose nothing by themselves.
                if key.down && (!is_modifier(key.usage) || kind(key.usage) == GUI) {
                    self.shown = None;
                }
                // Escape ends a drag, also one that the system has not begun.
                if key.down && key.usage == ESCAPE {
                    if let Some(drop) = self.drop.take_if(|d| d.stage != Stage::Live) {
                        self.do_without(&drop, host);
                    }
                }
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
        self.spoil(host);
        self.asked_by = None;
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
            Role::Idle => self.spoil(host),
        }
    }

    // -- files dragged from one device to another ---------------------------

    fn on_drag(
        &mut self,
        peer: &str,
        session: u32,
        step: DragStep,
        device: String,
        host: &mut dyn Host,
    ) {
        // It may come after control has left here, for whoever got the files.
        if step == DragStep::Haul {
            let may = |(to, when): &mut (String, [u32; 2])| to == peer && when.contains(&session);
            let current = session == self.claim.0 && peer == self.claim.1;
            if current && device != self.me && self.giving.take_if(may).is_some() {
                self.giving = Some((peer.to_owned(), [session.wrapping_add(1); 2]));
                host.haul(&device, session);
            }
            return;
        }
        if session != self.claim.0 || peer != self.peer {
            return;
        }
        match (step, self.role) {
            (DragStep::Ask, Role::Controlled) if self.pressed.iter().eq(&[1]) => {
                self.asked_by = Some(peer.to_owned());
                host.take_drag(&device);
            }
            (DragStep::Found, Role::Controlling) if self.buttons.contains(&1) => {
                if let Some(to) = self.want.take() {
                    self.carry = Some(peer.to_owned());
                    self.go_on(to, host);
                }
            }
            (DragStep::Carry, Role::Controlled) => {
                // Files of this device's own, which may leave it again.
                if self
                    .giving
                    .as_ref()
                    .is_some_and(|(to, when)| to == peer && when.contains(&session))
                {
                    self.giving = Some((peer.to_owned(), [session, session.wrapping_add(1)]));
                }
                self.expect(session, device, self.last, host);
            }
            (DragStep::Forget, Role::Controlled) => {
                if let Some(drop) = self.drop.take() {
                    if drop.stage == Stage::Live {
                        host.cancel_drag();
                    }
                    self.do_without(&drop, host);
                }
            }
            _ => {}
        }
    }

    /// The answer to [`Host::take_drag`].
    pub fn on_drag_taken(&mut self, found: bool, host: &mut dyn Host) {
        let asked_by = self.asked_by.take();
        let want = self.want.take();
        if !found {
            return;
        }
        match self.role {
            Role::Controlled if asked_by.as_deref() == Some(&*self.peer) => {
                self.pressed.remove(&1); // the drag that it held is over
                let (session, device) = (self.claim.0, String::new());
                self.giving = asked_by.map(|to| (to, [session, session.wrapping_add(1)]));
                let step = DragStep::Found;
                host.reliable(&self.peer, &Frame::Drag { session, step, device });
            }
            Role::Idle if self.held => {
                let want = want.filter(|to| host.is_up(&to.device));
                if let Some(to) = want.filter(|_| host.button_away()) {
                    self.carry = Some(self.me.clone());
                    self.take(to, host);
                }
            }
            _ => {}
        }
    }

    /// Files are carried to this device, with the pointer at `at`.
    fn expect(&mut self, session: u32, from: String, at: (i32, i32), host: &mut dyn Host) {
        self.spoil(host);
        let here = from == self.me || host.has_files(&from, session);
        let (stage, up, spoiled, late) = (Stage::Coming, None, false, None);
        let new = Drop { session, from, stage, up, spoiled, late };
        if let Some(old) = self.drop.replace(new) {
            self.do_without(&old, host);
        }
        if here {
            self.begin_drag(at, host);
        }
    }

    /// Nobody waits for these files any more. They need not come if they have not.
    fn do_without(&self, drop: &Drop, host: &mut dyn Host) {
        if drop.stage == Stage::Coming && drop.from != self.me {
            host.unwanted(&drop.from, drop.session);
        }
    }

    /// The files that a session carried are here, from a device.
    pub fn on_files(&mut self, from: &str, session: u32, host: &mut dyn Host) {
        let waits = |d: &Drop| d.session == session && d.from == from && d.stage == Stage::Coming;
        if self.drop.as_ref().is_some_and(waits) {
            let at = if self.role == Role::Controlled { self.last } else { host.pointer() };
            self.begin_drag(at, host);
        }
    }

    /// The files of a session will not come. Whether somebody waited for them.
    pub fn on_files_lost(&mut self, from: &str, session: u32) -> bool {
        let waits =
            |d: &mut Drop| d.session == session && d.from == from && d.stage == Stage::Coming;
        self.drop.take_if(waits).is_some_and(|d| !d.spoiled)
    }

    fn begin_drag(&mut self, at: (i32, i32), host: &mut dyn Host) {
        let Some(drop) = &mut self.drop else { return };
        let own = drop.from == self.me;
        let far = |up: (i32, i32)| (up.0 - at.0).abs().max((up.1 - at.1).abs()) > NEAR;
        if drop.spoiled || drop.up.is_some_and(far) {
            if !own {
                host.keep_files(&drop.from, drop.session);
            }
            self.drop = None;
            return;
        }
        drop.stage = Stage::Starting;
        let came = (!own).then_some((&*drop.from, drop.session));
        host.start_drag(drop.up.unwrap_or(at), came);
    }

    /// The answer to [`Host::start_drag`]. The button is held here if it did.
    pub fn on_drag_started(&mut self, started: bool, host: &mut dyn Host) {
        let Some(drop) = self.drop.as_mut().filter(|d| d.stage == Stage::Starting) else {
            if started {
                host.cancel_drag(); // it is not wanted any more
            }
            return;
        };
        let late = drop.late.take();
        if started && !drop.spoiled {
            if let Some((x, y)) = drop.up {
                self.drop = None;
                host.move_to(x, y);
                host.button(1, false);
            } else {
                drop.stage = Stage::Live;
            }
        } else {
            if started {
                host.cancel_drag();
            }
            if drop.from != self.me {
                host.keep_files(&drop.from, drop.session);
            }
            self.drop = None;
        }
        if let Some((x, y)) = late.filter(|_| self.role == Role::Controlled) {
            host.move_to(x, y);
        }
    }

    /// The button that holds the files was let go.
    fn let_drop(&mut self, at: (i32, i32), host: &mut dyn Host) {
        if self.drop.as_ref().is_some_and(|d| d.from == self.me) {
            self.giving = None; // they are where they were, and stay
        }
        match &mut self.drop {
            Some(drop) if drop.stage == Stage::Live => {
                self.drop = None;
                // This device's own mouse may have carried them since they began,
                // and a button is let go where the pointer was last put.
                host.move_to(at.0, at.1);
                host.button(1, false);
            }
            Some(drop) => drop.up = Some(at),
            None => {}
        }
    }

    /// Whoever clicks before the files have come has gone on to other things.
    fn spoil_late_drop(&mut self) {
        if let Some(drop) = self.drop.as_mut().filter(|d| d.up.is_some()) {
            drop.spoiled = true;
        }
    }

    /// The pointer that held the files is gone. One that was let go before
    /// still drops them.
    fn spoil(&mut self, host: &mut dyn Host) {
        let me = &self.me;
        if let Some(drop) = self.drop.take_if(|d| d.stage == Stage::Live) {
            host.cancel_drag();
            if drop.from != *me {
                host.keep_files(&drop.from, drop.session);
            }
        } else if let Some(drop) = self.drop.as_mut().filter(|d| d.up.is_none()) {
            drop.spoiled = true;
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
