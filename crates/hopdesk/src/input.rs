//! The thread that moves input. It owns the session, the real-time links and
//! this device's pretend hands, so between a hook and a socket, or a socket
//! and the pointer, nothing waits for anything else in the app.

use std::collections::{BTreeSet, HashMap};
use std::io;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use hopdesk_core::gate::Gate;
use hopdesk_core::keymap::{is_terminal, named, Here, Translator};
use hopdesk_core::layout::{Desk, Monitor, Side};
use hopdesk_core::session::{Host, Role, Session};
use hopdesk_core::wire::{Frame, Hello, Os, Way};
use hopdesk_net::lan::Near;
use hopdesk_net::{LinkEvent, Links, RealtimeSignal};
use hopdesk_platform::{Dragging, Inject, Platform};
use mio::{Events, Poll, Token, Waker};

use crate::clips::{self, trouble, Able, Moving};
use crate::files;
use crate::lock;
use crate::speedtest::{on_ping, Answer, SpeedTest};

const WAKE: Token = Token(0);
pub const LOCKED: &str = "the pointer is set to stay on this device";

/// What the rest of the app asks of the thread.
pub enum Do {
    Near(Vec<Near>),
    Signal(RealtimeSignal),
    SignalFailed(String),
    Linked(BTreeSet<String>),
    /// The devices that are connected, and the sides of this one's screens
    /// that would lead to a device if all were.
    Desk(Desk, Vec<(Monitor, Side)>),
    /// This device's monitors changed: tell the others.
    Screens(Vec<Monitor>),
    Keys(Keys),
    CheckBlocked,
    Release,
    Control(String),
    /// Lets go of everything, then says so.
    End(SyncSender<()>),
    EndLinks,
    /// This computer now has these addresses, and no others.
    Moved(BTreeSet<IpAddr>),
    /// Files that were dragged on another device have come from it.
    Files(String, u32, Vec<PathBuf>),
    /// They will not come.
    FilesLost(String, u32),
    /// Files are dragged here that cannot go, for this reason.
    DragStays(Moving),
    /// What was dragged here, which is no longer.
    DragTaken(Option<Vec<PathBuf>>),
    DragCancelled,
    /// How the start of the drag with this number goes.
    DragStep(u32, Dragging),
    Speed(String, Duration, SyncSender<Answer>),
    #[doc(hidden)]
    Mute,
    Stop,
}

/// The settings that matter while keys are on their way.
#[derive(Clone, Default)]
pub struct Keys {
    pub shortcuts: bool,
    pub terminals: Vec<String>,
    pub locked: bool,
    /// Files can be dragged to other devices, and from them.
    pub files: bool,
}

/// What the thread tells the rest of the app.
pub enum Note {
    Up(String),
    Down(String),
    Hello(String, Hello),
    Crossed(String),
    /// Send these files, which were dragged here, for a session.
    Haul(String, u32, Vec<PathBuf>),
    /// These came, but could not be dropped.
    Keep(Vec<PathBuf>),
    /// Nobody waits any more for what this device sends for a session.
    Unwanted(String, u32),
    /// Files are dragged here that cannot go, for this reason.
    Stays(Moving),
    /// The thread is gone, and input is this device's again.
    Failed,
}

/// Who has control, for anyone who wants to show it.
#[derive(Clone)]
pub struct Live {
    pub role: Role,
    pub peer: Option<String>,
    pub notice: Option<String>,
    pub up: BTreeSet<String>,
    pub near: BTreeSet<String>,
}

pub struct Input {
    todo: Sender<Do>,
    waker: Arc<Waker>,
    live: Arc<Mutex<Live>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

/// A way to ask, which may exist before the thread does.
#[derive(Clone)]
pub struct Asker(Sender<Do>, Arc<Waker>);

impl Asker {
    pub fn ask(&self, what: Do) {
        if self.0.send(what).is_ok() {
            if let Err(error) = self.1.wake() {
                log::error!("the input thread was not woken: {error}");
            }
        }
    }
}

/// How long a system may take to begin a drag, which is more than any does. The
/// pointer is held still meanwhile.
const LONGEST_START: Duration = Duration::from_secs(5);

/// How far the pointer may go while dragged files are looked at. Further, and
/// the user has turned back to drop them here.
const TURNED_BACK: i32 = 64;

/// An answer that the thread waits for. If whoever was to give it is gone
/// without a word, as when a thread could not start, it is the one given here.
struct Reply {
    asker: Asker,
    or: Mutex<Option<Do>>,
}

impl Reply {
    fn new(asker: Asker, or: Do) -> Reply {
        Reply { asker, or: Mutex::new(Some(or)) }
    }

    fn say(&self, what: Do) {
        *lock(&self.or) = None;
        self.asker.ask(what);
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if let Some(or) = lock(&self.or).take() {
            log::warn!("the system gave no answer about a drag");
            self.asker.ask(or);
        }
    }
}

/// What the thread starts from, made first so that events may queue.
pub struct Seat {
    poll: Poll,
    waiting: Receiver<Do>,
    pub asker: Asker,
}

impl Seat {
    pub fn new() -> io::Result<Seat> {
        let poll = Poll::new()?;
        let waker = Arc::new(Waker::new(poll.registry(), WAKE)?);
        let (todo, waiting) = mpsc::channel();
        Ok(Seat { poll, waiting, asker: Asker(todo, waker) })
    }
}

pub struct Start {
    pub me: String,
    pub name: String,
    pub monitors: Vec<Monitor>,
    pub desk: Desk,
    pub keys: Keys,
    pub able: Able,
    pub gate: Arc<Gate>,
    pub platform: Arc<dyn Platform>,
    pub signals: hopdesk_net::node::Signaller,
    pub notes: Box<dyn Fn(Note) + Send>,
}

/// The session's way to the world.
struct Hands {
    links: Links,
    platform: Arc<dyn Platform>,
    inject: Box<dyn Inject>,
    gate: Arc<Gate>,
    home: Arc<Mutex<(i32, i32)>>,
    keys: Keys,
    oses: HashMap<String, Os>,
    /// What this thread holds down here, to let go of if it fails.
    held: BTreeSet<u16>,
    pressed: BTreeSet<u8>,
    /// The keys of a swipe that are still down, and when they go up.
    swiping: Option<(Vec<u16>, Instant)>,
    notes: Box<dyn Fn(Note) + Send>,
    changed: bool,
    asker: Asker,
    /// The files last dragged from here.
    taken: Vec<PathBuf>,
    /// Files that sessions carried here, and the devices they came from. The
    /// last few: those of one may come while another's are being dragged.
    arrived: Vec<(String, u32, Vec<PathBuf>)>,
    able: Able,
    /// The system was asked what is dragged, and has not answered.
    asking: bool,
    /// How many drags were to begin here.
    starts: u32,
    /// The one that the system is asked to begin, and until when it may.
    starting: Option<(u32, Instant)>,
    drag_from: (i32, i32),
}

impl Here for Hands {
    fn typed(&self, usage: u16, shift: bool) -> String {
        self.platform.typed(usage, shift)
    }

    fn in_terminal(&self) -> bool {
        is_terminal(&self.platform.front_app(), &self.keys.terminals)
    }
}

impl Hands {
    fn press(&mut self, usage: u16, down: bool, repeat: bool) {
        if down {
            self.held.insert(usage);
        } else {
            self.held.remove(&usage);
        }
        self.inject.key(usage, down, repeat);
    }

    /// Lets go of the keys of a swipe. Whatever else is pressed, turned or
    /// typed comes after this, so that those keys are no part of it.
    fn end_swipe(&mut self) {
        let Some((keys, _)) = self.swiping.take() else { return };
        for usage in keys.iter().rev() {
            self.press(*usage, false, false);
        }
    }

    fn end_swipe_if_due(&mut self, now: Instant) {
        if self.swiping.as_ref().is_some_and(|(_, until)| *until <= now) {
            self.end_swipe();
        }
    }
}

impl Host for Hands {
    fn up(&self) -> Vec<String> {
        self.links.up()
    }

    fn is_up(&self, peer: &str) -> bool {
        self.links.is_heard(peer)
    }

    fn reliable(&mut self, peer: &str, frame: &Frame) {
        self.links.reliable(peer, frame);
    }

    fn latest(&mut self, peer: &str, key: u8, frame: &Frame) {
        self.links.latest(peer, key, frame);
    }

    fn grab(&mut self) {
        self.gate.set_remote(true);
        self.platform.grab();
    }

    fn ungrab(&mut self, x: i32, y: i32) {
        self.gate.set_remote(false);
        self.platform.ungrab(x, y);
    }

    fn set_home(&mut self, x: i32, y: i32) {
        *lock(&self.home) = (x, y);
    }

    fn watch(&mut self, watching: bool) {
        self.gate.set_watching(watching);
        self.inject.watched(watching);
    }

    fn move_to(&mut self, x: i32, y: i32) {
        self.inject.move_to(x, y);
    }

    fn button(&mut self, button: u8, down: bool) {
        self.end_swipe();
        if down {
            if button == 1 && self.keys.files {
                self.platform.note_press();
            }
            self.pressed.insert(button);
        } else {
            self.pressed.remove(&button);
        }
        self.inject.button(button, down);
    }

    fn scroll(&mut self, dx: i32, dy: i32) {
        self.end_swipe();
        self.inject.scroll(dx, dy);
    }

    fn swipe(&mut self, way: Way) -> bool {
        self.end_swipe();
        let keys = self.platform.swipe_keys(way).iter().filter_map(|name| named(name));
        let keys: Vec<u16> = keys.collect();
        for usage in &keys {
            self.press(*usage, true, false);
        }
        self.swiping = Some((keys, Instant::now() + self.platform.swipe_hold()));
        self.end_swipe_if_due(Instant::now());
        self.platform.swipe_stays(way)
    }

    fn key(&mut self, usage: u16, down: bool, repeat: bool) {
        self.end_swipe();
        self.press(usage, down, repeat);
    }

    fn text(&mut self, text: &str) {
        self.end_swipe();
        self.inject.text(text);
    }

    fn pressed(&mut self) {
        self.platform.note_press();
    }

    fn take_drag(&mut self, to: &str) {
        if self.asking {
            return; // that answer does for this too
        }
        let asker = self.asker.clone();
        // Before the user's drag is ended, for it cannot be given back.
        if !self.keys.files || lock(&self.able).get(to) != Some(&true) {
            return asker.ask(Do::DragTaken(None));
        }
        self.asking = true;
        let stays = asker.clone();
        let (platform, from) = (self.platform.clone(), self.platform.pointer());
        let may = move |files: &[PathBuf]| match files::check(files) {
            Ok(()) => {
                let at = platform.pointer();
                (at.0 - from.0).abs().max((at.1 - from.1).abs()) <= TURNED_BACK
            }
            Err(error) => {
                stays.ask(Do::DragStays(trouble(&error, files)));
                false
            }
        };
        let reply = Reply::new(asker, Do::DragTaken(None));
        let done = move |files| reply.say(Do::DragTaken(files));
        self.platform.take_drag(Box::new(may), Box::new(done));
    }

    fn button_away(&mut self) -> bool {
        self.gate.send_button_away()
    }

    fn haul(&mut self, to: &str, session: u32) {
        (self.notes)(Note::Haul(to.to_owned(), session, self.taken.clone()));
    }

    fn has_files(&self, from: &str, session: u32) -> bool {
        self.arrival(from, session).is_some()
    }

    fn start_drag(&mut self, at: (i32, i32), came: Option<(&str, u32)>) {
        let asker = self.asker.clone();
        self.starts = self.starts.wrapping_add(1);
        let number = self.starts;
        let files = match came {
            _ if !self.keys.files => None,
            // The system still begins another, which is to end first.
            _ if self.starting.is_some() => None,
            None => Some(self.taken.clone()),
            Some((from, session)) => {
                self.arrival(from, session).map(|at| self.arrived[at].2.clone())
            }
        };
        // The session waits for an answer, with the pointer held still.
        let Some(files) = files else {
            return asker.ask(Do::DragStep(number, Dragging::Failed));
        };
        self.drag_from = at;
        self.starting = Some((number, Instant::now() + LONGEST_START));
        let reply = Reply::new(asker, Do::DragStep(number, Dragging::Failed));
        let step = move |step| match step {
            Dragging::Press => reply.asker.ask(Do::DragStep(number, step)),
            Dragging::Began | Dragging::Failed => reply.say(Do::DragStep(number, step)),
        };
        self.platform.start_drag(files, at, came.is_none(), Arc::new(step));
    }

    fn cancel_drag(&mut self) {
        let reply = Reply::new(self.asker.clone(), Do::DragCancelled);
        self.platform.cancel_drag(Box::new(move || reply.say(Do::DragCancelled)));
    }

    fn keep_files(&mut self, from: &str, session: u32) {
        if let Some(at) = self.arrival(from, session) {
            (self.notes)(Note::Keep(self.arrived.remove(at).2));
        }
    }

    fn unwanted(&mut self, from: &str, session: u32) {
        (self.notes)(Note::Unwanted(from.to_owned(), session));
    }

    fn pointer(&self) -> (i32, i32) {
        self.platform.pointer()
    }

    fn blocked(&self) -> Option<String> {
        if self.keys.locked {
            return Some(LOCKED.into());
        }
        self.platform.blocked()
    }

    fn translator(&self, peer: &str) -> Translator {
        let here = self.platform.os();
        let there = self.oses.get(peer).copied().unwrap_or(here);
        Translator::new(there, here, self.keys.shortcuts)
    }

    fn crossed(&mut self, _from: &str, to: &str) {
        (self.notes)(Note::Crossed(to.to_owned()));
    }

    fn changed(&mut self) {
        self.changed = true;
    }
}

impl Hands {
    fn arrival(&self, from: &str, session: u32) -> Option<usize> {
        self.arrived.iter().position(|(peer, of, _)| peer == from && *of == session)
    }

    /// Lets go of the main button if this thread holds it.
    fn lift_main(&mut self) {
        if self.pressed.contains(&1) {
            self.button(1, false);
        }
    }
}

struct Worker {
    me: String,
    session: Session,
    hands: Hands,
    name: String,
    monitors: Vec<Monitor>,
    speed: Option<SpeedTest>,
    live: Arc<Mutex<Live>>,
    poll: Poll,
    waiting: Receiver<Do>,
}

impl Input {
    pub fn start(seat: Seat, start: Start) -> io::Result<Input> {
        let Seat { poll, waiting, asker } = seat;
        let live = Arc::new(Mutex::new(Live {
            role: Role::Idle,
            peer: None,
            notice: None,
            up: BTreeSet::new(),
            near: BTreeSet::new(),
        }));
        let home = Arc::new(Mutex::new((0, 0)));
        // The platform holds the gate, so the gate must not hold the platform.
        let (platform, back) = (Arc::downgrade(&start.platform), home.clone());
        let waker = asker.1.clone();
        let asks = asker.clone();
        start.gate.set_drags(start.keys.files && start.platform.can_drag());
        start.gate.set_monitors(start.monitors.clone());
        start.gate.connect(
            move || {
                let _ = waker.wake();
            },
            move || {
                if let Some(platform) = platform.upgrade() {
                    let (x, y) = *lock(&back);
                    platform.ungrab(x, y);
                }
            },
        );
        let registry = poll.registry().try_clone()?;
        let shown = live.clone();
        let thread = std::thread::Builder::new().name("input".into()).spawn(move || {
            start.platform.hurry();
            let open = start.desk.open_sides(&start.me);
            start.platform.set_open_sides(open.clone(), open);
            let mut worker = Worker {
                me: start.me.clone(),
                session: Session::new(start.me.clone(), start.desk),
                hands: Hands {
                    links: Links::new(&start.me, registry, WAKE.0 + 1, start.signals),
                    inject: start.platform.injector(),
                    platform: start.platform,
                    gate: start.gate,
                    home,
                    keys: start.keys,
                    oses: HashMap::new(),
                    held: BTreeSet::new(),
                    pressed: BTreeSet::new(),
                    swiping: None,
                    notes: start.notes,
                    changed: false,
                    asker: asks,
                    taken: Vec::new(),
                    arrived: Vec::new(),
                    able: start.able,
                    asking: false,
                    starts: 0,
                    starting: None,
                    drag_from: (0, 0),
                },
                name: start.name,
                monitors: start.monitors,
                speed: None,
                live: shown,
                poll,
                waiting,
            };
            let run = std::panic::AssertUnwindSafe(|| worker.run());
            let failed = !matches!(std::panic::catch_unwind(run), Ok(Ok(())));
            if failed {
                log::error!("the input thread failed");
                worker.let_go();
                (worker.hands.notes)(Note::Failed);
            }
        })?;
        Ok(Input { todo: asker.0, waker: asker.1, live, thread: Mutex::new(Some(thread)) })
    }

    pub fn ask(&self, what: Do) {
        Asker(self.todo.clone(), self.waker.clone()).ask(what);
    }

    /// Lets go of everything here and there, and gives that time to leave.
    pub fn end(&self) {
        let (done, wait) = mpsc::sync_channel(1);
        self.ask(Do::End(done));
        if wait.recv_timeout(Duration::from_millis(500)).is_ok() {
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn live(&self) -> Live {
        lock(&self.live).clone()
    }

    /// Whose screen the pointer of this device is on.
    pub fn controlling(&self) -> Option<String> {
        let live = lock(&self.live);
        live.peer.clone().filter(|_| live.role == Role::Controlling)
    }

    pub fn stop(&self) {
        self.ask(Do::Stop);
        if let Some(thread) = lock(&self.thread).take() {
            let _ = thread.join();
        }
    }
}

impl Worker {
    fn run(&mut self) -> io::Result<()> {
        let mut events = Events::with_capacity(64);
        loop {
            let now = Instant::now();
            let next = [
                self.hands.links.next_timeout(),
                self.speed.as_ref().map(SpeedTest::next),
                self.hands.starting.map(|(_, until)| until),
                self.hands.swiping.as_ref().map(|(_, until)| *until),
            ];
            let wait = next.into_iter().flatten().min();
            let wait = wait.map(|at| at.saturating_duration_since(now));
            match self.poll.poll(&mut events, wait) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                done => done?,
            }
            for event in &events {
                if event.token() != WAKE {
                    self.hands.links.on_readable(event.token());
                }
            }
            let now = Instant::now();
            for event in self.hands.gate.clone().drain() {
                self.session.on_local(event, now, &mut self.hands);
            }
            while let Ok(what) = self.waiting.try_recv() {
                if matches!(what, Do::Stop) {
                    self.session.end(&mut self.hands);
                    self.hands.links.end_all();
                    self.let_go();
                    return Ok(());
                }
                self.act(what);
            }
            let now = Instant::now();
            self.hands.end_swipe_if_due(now);
            self.end_late_start(now);
            self.hands.links.tick(now);
            if self.speed.as_mut().is_some_and(|test| test.tick(now, &mut self.hands.links)) {
                self.speed = None;
            }
            while let Some(event) = self.hands.links.poll_event() {
                self.on_link(event);
            }
            if std::mem::take(&mut self.hands.changed) {
                let mut live = lock(&self.live);
                live.role = self.session.role();
                live.peer = self.session.peer().map(str::to_owned);
                live.notice = self.session.notice().map(str::to_owned);
            }
        }
    }

    fn act(&mut self, what: Do) {
        let hands = &mut self.hands;
        match what {
            Do::Near(near) => {
                lock(&self.live).near = near.iter().map(|n| n.peer.clone()).collect();
                hands.links.set_nearby(near);
            }
            Do::Signal(signal) => hands.links.on_signal(signal),
            Do::SignalFailed(id) => hands.links.on_signal_failed(&id),
            Do::Linked(linked) => hands.links.set_linked(linked),
            Do::Desk(desk, maybe) => {
                hands.platform.set_open_sides(desk.open_sides(&self.me), maybe);
                self.session.set_desk(desk, hands);
            }
            Do::Screens(monitors) => {
                hands.gate.set_monitors(monitors.clone());
                self.monitors = monitors;
                for peer in self.hands.links.up() {
                    self.say_hello(&peer);
                }
            }
            Do::Keys(keys) => {
                hands.gate.set_drags(keys.files && hands.platform.can_drag());
                hands.keys = keys;
                self.session.check_blocked(hands);
            }
            Do::CheckBlocked => self.session.check_blocked(hands),
            Do::Release => self.session.release(None, hands),
            Do::Control(peer) => self.session.control(&peer, hands),
            Do::End(done) => {
                self.session.end(hands);
                let _ = done.send(());
            }
            Do::EndLinks => {
                self.session.end(hands);
                hands.links.end_all();
            }
            Do::Files(peer, session, files) => {
                if hands.arrived.len() >= clips::KEPT {
                    hands.arrived.remove(0);
                }
                hands.arrived.push((peer.clone(), session, files));
                self.session.on_files(&peer, session, hands);
            }
            Do::FilesLost(peer, session) => {
                if self.session.on_files_lost(&peer, session) {
                    (hands.notes)(Note::Stays(Moving::Failed));
                }
            }
            Do::DragStays(why) => (hands.notes)(Note::Stays(why)),
            Do::DragTaken(files) => {
                hands.asking = false;
                let found = files.is_some();
                if let Some(files) = files {
                    hands.taken = files;
                    hands.lift_main();
                }
                self.session.on_drag_taken(found, hands);
            }
            Do::DragCancelled => hands.lift_main(),
            Do::DragStep(number, step) => self.on_drag_step(number, step),
            Do::Moved(held) => hands.links.end_gone(&held),
            Do::Speed(peer, length, done) => {
                if self.speed.is_some() {
                    let _ = done.send(Err("a speed test is already running".into()));
                } else if !hands.links.is_up(&peer) {
                    let _ = done.send(Err("that device is not connected".into()));
                } else {
                    self.speed = Some(SpeedTest::new(peer, length, done));
                }
            }
            Do::Mute => hands.links.mute(),
            Do::Stop => {}
        }
    }

    fn on_drag_step(&mut self, number: u32, step: Dragging) {
        let hands = &mut self.hands;
        let expected = hands.starting.is_some_and(|(n, _)| n == number);
        // Else the session has gone on to another since.
        let wanted = number == hands.starts;
        if step == Dragging::Press {
            if expected && wanted {
                let (x, y) = hands.drag_from;
                hands.move_to(x, y);
                hands.button(1, true);
            }
            return;
        }
        let began = step == Dragging::Began;
        if expected {
            hands.starting = None;
            if !began {
                hands.lift_main();
            }
        } else if began {
            return; // it took too long, and was cancelled
        }
        if wanted {
            self.session.on_drag_started(began, hands);
        } else if began {
            hands.cancel_drag();
        }
    }

    /// Gives up on a drag that the system neither began nor refused.
    fn end_late_start(&mut self, now: Instant) {
        let hands = &mut self.hands;
        let Some((number, _)) = hands.starting.take_if(|(_, until)| *until <= now) else { return };
        log::warn!("the system did not say whether a drag began");
        if hands.pressed.contains(&1) {
            hands.cancel_drag();
        }
        if number == hands.starts {
            self.session.on_drag_started(false, hands);
        }
    }

    fn say_hello(&mut self, peer: &str) {
        let hello = Hello {
            os: self.hands.platform.os(),
            name: self.name.chars().take(64).collect(),
            session: self.session.claim().0,
            monitors: self.monitors.iter().take(16).copied().collect(),
        };
        self.hands.links.reliable(peer, &Frame::Hello(hello));
    }

    fn on_link(&mut self, event: LinkEvent) {
        match event {
            LinkEvent::Up(peer) => {
                lock(&self.live).up.insert(peer.clone());
                self.say_hello(&peer);
                (self.hands.notes)(Note::Up(peer));
            }
            LinkEvent::Down(peer, _) => {
                lock(&self.live).up.remove(&peer);
                self.session.on_down(&peer, &mut self.hands);
                self.hands.oses.remove(&peer);
                (self.hands.notes)(Note::Down(peer));
            }
            LinkEvent::Quiet(peer) => self.session.on_quiet(&peer, &mut self.hands),
            LinkEvent::Frame(peer, Frame::Ping { echo, reliable, n, stamp }) => {
                let ping = (echo, reliable, n, stamp);
                on_ping(self.speed.as_mut(), &mut self.hands.links, &peer, ping);
            }
            LinkEvent::Frame(peer, frame) => {
                if let Frame::Hello(hello) = &frame {
                    self.hands.oses.insert(peer.clone(), hello.os);
                    (self.hands.notes)(Note::Hello(peer.clone(), hello.clone()));
                }
                self.session.on_frame(&peer, frame, &mut self.hands);
            }
        }
    }

    /// Whatever happened, nothing stays held here and input is ours again.
    fn let_go(&mut self) {
        self.hands.swiping = None; // its keys are among those held
        for usage in std::mem::take(&mut self.hands.held) {
            self.hands.inject.key(usage, false, false);
        }
        for button in std::mem::take(&mut self.hands.pressed) {
            self.hands.inject.button(button, false);
        }
        self.hands.gate.set_watching(false);
        if self.hands.gate.remote() {
            let (x, y) = *lock(&self.hands.home);
            self.hands.ungrab(x, y);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_about_a_drag_comes_once_also_when_nobody_gives_it() {
        let seat = Seat::new().unwrap();
        let reply = || Reply::new(seat.asker.clone(), Do::DragTaken(None));
        let answers = || seat.waiting.try_iter().collect::<Vec<_>>();

        reply().say(Do::DragTaken(Some(vec![])));
        assert!(matches!(answers()[..], [Do::DragTaken(Some(_))]));

        drop(reply()); // as when the thread for it was not made
        assert!(matches!(answers()[..], [Do::DragTaken(None)]));

        let lost = reply();
        let failed = std::thread::spawn(move || {
            let _lost = lost;
            panic!("on purpose");
        });
        assert!(failed.join().is_err());
        assert!(matches!(answers()[..], [Do::DragTaken(None)]));
    }
}
