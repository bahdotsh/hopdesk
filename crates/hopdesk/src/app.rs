//! The background process: joins the engine, the input thread and the
//! computer.
//!
//! The main thread belongs to the platform (AppKit, or a Windows message
//! loop). Input has a thread of its own, in [`crate::input`]. What is here may
//! wait: it follows the devices, their screens and their places.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hopdesk_core::gate::{Gate, HOTKEY};
use hopdesk_core::layout::{Desk, Monitor, Places};
use hopdesk_core::session::Role;
use hopdesk_core::wire::Hello;
use hopdesk_net::lan::PeerEntry;
use hopdesk_net::{short, Device, Event, Node, Settings};
use hopdesk_platform::{Clip, Clipboard, Platform, Shell};
use qrcode::{Color, EcLevel, QrCode};
use serde_json::{json, Value};

use crate::clips::{self, Able, Clips, Job, Moving};
use crate::config::{make_private_dir, valid_places, Config};
use crate::input::{Do, Input, Keys, Live, Note, Seat, Start, LOCKED};
use crate::meet::{quoted, Act, Meet};
use crate::{lock, os};

const POLL: Duration = Duration::from_millis(500);
/// A wall-clock jump this long between two polls means the computer slept.
const SLEPT: Duration = Duration::from_secs(10);
/// A new address that is still there after this long is here to stay.
const SETTLE: Duration = Duration::from_millis(100);
/// One that went may come back, as when Wi-Fi roams.
const ROAM: Duration = Duration::from_secs(2);
const CODE_LIFE: Duration = Duration::from_secs(600);
/// How long to wait before each try to join a network again.
const RETRY: [u64; 5] = [0, 2, 5, 10, 20];

/// The folder in [`Options::root`] that files from other devices come in.
pub const RECEIVED: &str = "received";

pub struct Options {
    pub platform: Arc<dyn Platform>,
    pub gate: Arc<Gate>,
    pub root: PathBuf,
    pub key: [u8; 32],
    pub profile: String,
    pub name: String,
    pub listen: SocketAddr,
    pub peers: Vec<PeerEntry>,
    pub discovery: bool,
}

enum Msg {
    Net(Event),
    Input(Note),
    Wake,
    Stop,
}

/// What the settings page shows, and the menu.
struct State {
    config: Config,
    phone: bool,
    monitors: Vec<Monitor>,
    hellos: HashMap<String, Hello>,
    permission: Option<String>,
    /// Why input cannot come or go right now, here and on other devices.
    blocked: Option<String>,
    blocked_there: HashMap<String, String>,
    code: Option<(String, SystemTime)>,
    link_result: Option<Result<(), String>>,
    /// Linking with a device that was found, without a code.
    meet: Meet,
}

pub struct App {
    platform: Arc<dyn Platform>,
    node: Node,
    input: Input,
    clips: Sender<Job>,
    moving: Arc<Mutex<Option<Moving>>>,
    state: Mutex<State>,
    todo: Sender<Msg>,
    name: String,
    root: PathBuf,
    url: OnceLock<String>,
    threads: Mutex<Vec<JoinHandle<()>>>,
    failed: OnceLock<()>,
    again: AtomicBool,
    /// Whether it makes sense to offer to run as administrator.
    may_elevate: bool,
}

/// Every linked device whose screens are known, connected or not, after this
/// one.
fn screens(me: &str, state: &State, linked: &[Device]) -> Vec<(String, Vec<Monitor>)> {
    let mine = match state.monitors.is_empty() && !state.phone {
        true => vec![Monitor::new(0, 0, 1280, 800, 1.0)],
        false => state.monitors.clone(),
    };
    let others = state
        .config
        .screens
        .iter()
        .filter(|(device, _)| *device != me && linked.iter().any(|d| d.address == **device));
    let others = others.map(|(device, list)| (device.clone(), list.clone()));
    [(me.to_owned(), mine)].into_iter().chain(others).collect()
}

impl App {
    pub fn start(options: Options) -> io::Result<Arc<App>> {
        let Options { platform, gate, root, key, profile, name, listen, peers, discovery } =
            options;
        make_private_dir(&root)?;
        let config = Config::load(&root.join("config.json"));
        let seat = Seat::new()?;
        let (todo, waiting) = mpsc::channel();
        let (asker, tell) = (seat.asker.clone(), todo.clone());
        let may_elevate =
            profile == "default" && platform.fake().is_none() && os::admin::may_elevate();
        let node = Node::start(
            Settings {
                profile,
                root: root.clone(),
                key,
                name: name.clone(),
                os: platform.os(),
                listen,
                peers,
                discovery,
            },
            Arc::new(move |event| match event {
                Event::Nearby(near) => asker.ask(Do::Near(near)),
                Event::Signal(signal) => asker.ask(Do::Signal(signal)),
                Event::SignalFailed(id) => asker.ask(Do::SignalFailed(id)),
                event => {
                    let _ = tell.send(Msg::Net(event));
                }
            }),
        )?;
        let me = node.address().to_owned();
        let meet = Meet::new(&me, &name, config.requests);
        let state = State {
            phone: platform.os().is_phone(),
            monitors: platform.monitors(),
            config,
            hellos: HashMap::new(),
            permission: None,
            blocked: None,
            blocked_there: HashMap::new(),
            code: None,
            link_result: None,
            meet,
        };
        let notes = todo.clone();
        let able = Able::default();
        let input = Input::start(
            seat,
            Start {
                desk: placed_desk(&me, &state, &node.devices(), false),
                me,
                name: name.clone(),
                monitors: state.monitors.clone(),
                keys: keys(&state.config),
                able: able.clone(),
                gate,
                platform: platform.clone(),
                signals: node.signaller(),
                notes: Box::new(move |note| {
                    let _ = notes.send(Msg::Input(note));
                }),
            },
        )?;
        let (clips, jobs) = mpsc::channel();
        let enabled = state.config.clipboard;
        let app = Arc::new(App {
            platform,
            node,
            input,
            clips,
            moving: Arc::default(),
            state: Mutex::new(state),
            todo,
            name,
            root,
            url: OnceLock::new(),
            threads: Mutex::default(),
            failed: OnceLock::new(),
            again: AtomicBool::new(false),
            may_elevate,
        });
        let (sender, asked) = (app.clone(), app.clone());
        let mut sync = Clips::new(
            app.platform.clipboard(),
            enabled,
            Box::new(move |peer, body| sender.node.send(peer, body)),
            Box::new(move || asked.input.controlling()),
            app.root.join(RECEIVED),
        );
        sync.moving = app.moving.clone();
        sync.able = able;
        let told = app.clone();
        sync.dropped = Box::new(move |peer, session, files| {
            told.input.ask(Do::Files(peer.to_owned(), session, files));
        });
        let told = app.clone();
        sync.lost = Box::new(move |peer, session| {
            told.input.ask(Do::FilesLost(peer.to_owned(), session));
        });
        let working = app.clone();
        let spawn = |name: &str, work: Box<dyn FnOnce() + Send>| {
            std::thread::Builder::new().name(name.into()).spawn(work)
        };
        *lock(&app.threads) = vec![
            spawn("clipboard", Box::new(move || sync.run(&jobs)))?,
            spawn("app", Box::new(move || working.work(&waiting)))?,
        ];
        app.follow_devices();
        app.try_capture();
        Ok(app)
    }

    /// Lets go of everything, then of the network, so the releases leave.
    pub fn stop(&self) {
        self.input.end();
        self.input.stop();
        self.platform.stop_capture();
        let _ = self.todo.send(Msg::Stop);
        let _ = self.clips.send(Job::Stop);
        for thread in std::mem::take(&mut *lock(&self.threads)) {
            if thread.join().is_err() {
                log::error!("a thread failed");
            }
        }
    }

    pub fn address(&self) -> &str {
        self.node.address()
    }

    pub fn listen_port(&self) -> Option<u16> {
        self.node.listen_port()
    }

    pub fn root(&self) -> &std::path::Path {
        &self.root
    }

    pub fn live(&self) -> Live {
        self.input.live()
    }

    /// Whether it ended because something in it broke.
    pub fn failed(&self) -> bool {
        self.failed.get().is_some()
    }

    /// Whether it ended to start again with other rights.
    pub fn again(&self) -> bool {
        self.again.load(Ordering::SeqCst)
    }

    /// Lets this app control programs that run as administrator, or not. It
    /// has to start again for that, by itself.
    pub fn set_admin(&self, on: bool) -> Result<(), String> {
        let done = if on { os::admin::turn_on() } else { os::admin::turn_off() };
        done.map_err(|e| e.to_string())?;
        self.again.store(true, Ordering::SeqCst);
        Ok(())
    }

    pub fn set_url(&self, url: String) {
        let _ = self.url.set(url);
    }

    #[doc(hidden)]
    pub fn mute(&self) {
        self.input.ask(Do::Mute);
    }

    fn work(&self, waiting: &Receiver<Msg>) {
        let mut network = Network::new(local_addresses().unwrap_or_default(), Instant::now());
        let mut look = Instant::now() + POLL;
        // Whether the next try starts all of the network again.
        let mut whole = false;
        let (mut last, mut woke) = (SystemTime::now(), None::<Instant>);
        let mut retry: Option<(usize, Instant)> = None;
        let mut next = Instant::now() + POLL;
        let mut count = 0u32;
        loop {
            let due = retry.map_or(next, |(_, at)| at.min(next)).min(look);
            match waiting.recv_timeout(due.saturating_duration_since(Instant::now())) {
                Ok(Msg::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(Msg::Net(event)) => self.on_net(event),
                Ok(Msg::Input(note)) => self.on_note(note),
                Ok(Msg::Wake) => {
                    // The system may say so and the clock may show it: act once.
                    if woke.is_none_or(|at| at.elapsed() > SLEPT) {
                        woke = Some(Instant::now());
                        log::info!("reconnecting: the computer woke");
                        self.input.ask(Do::EndLinks);
                        (retry, whole) = (Some((0, Instant::now())), true);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            let now = Instant::now();
            if now >= look {
                if local_addresses().is_some_and(|held| network.changed(held, now)) {
                    log::info!("the network changed");
                    self.input.ask(Do::Moved(network.held.clone()));
                    retry = Some((0, now));
                }
                look = now + if network.is_new() { SETTLE } else { POLL };
            }
            if let Some((tries, at)) = retry.filter(|(_, at)| *at <= now) {
                let done = if whole {
                    self.node.restart_network()
                } else {
                    self.node.follow_network(&network.held)
                };
                retry = match done {
                    Ok(()) => {
                        whole = false;
                        None
                    }
                    Err(error) => {
                        log::info!("the network is not ready: {error}");
                        let wait = RETRY[(tries + 1).min(RETRY.len() - 1)];
                        Some((tries + 1, at + Duration::from_secs(wait)))
                    }
                };
            }
            if Instant::now() < next {
                continue;
            }
            next = Instant::now() + POLL;
            let clock = SystemTime::now();
            if clock.duration_since(last).is_ok_and(|gap| gap > SLEPT) {
                let _ = self.todo.send(Msg::Wake);
            }
            last = clock;
            self.look_blocked();
            let acts = lock(&self.state).meet.tick(Instant::now());
            self.do_acts(acts);
            count += 1;
            if !count.is_multiple_of(4) {
                continue;
            }
            self.try_capture();
            self.look_monitors();
        }
    }

    fn look_blocked(&self) {
        let why = self.platform.blocked();
        if why.is_some() {
            self.input.ask(Do::CheckBlocked);
        }
        let changed = std::mem::replace(&mut lock(&self.state).blocked, why.clone()) != why;
        if changed {
            for peer in self.input.live().up {
                self.send(&peer, json!({ "t": "blocked", "why": why.as_deref().unwrap_or("") }));
            }
        }
    }

    fn look_monitors(&self) {
        let monitors = self.platform.monitors();
        let mut state = lock(&self.state);
        if monitors.is_empty() || monitors == state.monitors {
            return;
        }
        state.monitors.clone_from(&monitors);
        self.input.ask(Do::Screens(monitors));
        self.place_new(&mut state);
        self.rebuild(&state);
    }

    fn try_capture(&self) {
        let missing = self.platform.permission();
        let missing = missing.or_else(|| self.platform.start_capture().err());
        lock(&self.state).permission = missing;
    }

    // -- events -------------------------------------------------------------

    fn on_net(&self, event: Event) {
        match event {
            Event::Devices => self.follow_devices(),
            Event::Linked(_) => {
                log::info!("linked");
                let mut state = lock(&self.state);
                state.code = None;
                state.link_result = Some(Ok(()));
                drop(state);
                self.follow_devices();
            }
            Event::Refused { peer, reason } => {
                let mut state = lock(&self.state);
                state.meet.done(&peer, Instant::now());
                state.link_result = Some(Err(refused(&reason)));
            }
            Event::Meet { peer, body } => {
                let grouped = self.is_grouped();
                let acts = lock(&self.state).meet.hear(&peer, &body, grouped, Instant::now());
                self.do_acts(acts);
            }
            Event::Message { peer, body } => {
                if clips::route(&self.clips, &peer, &body) {
                    return;
                }
                match body["t"].as_str() {
                    Some("desk") => self.on_places(&body),
                    Some("blocked") => {
                        let why = body["why"].as_str().unwrap_or_default();
                        let mut state = lock(&self.state);
                        if why.is_empty() {
                            state.blocked_there.remove(&peer);
                        } else {
                            state.blocked_there.insert(peer, cut(why, 240));
                        }
                    }
                    _ => {}
                }
            }
            Event::Nearby(_) | Event::Signal(_) | Event::SignalFailed(_) => {}
        }
    }

    fn follow_devices(&self) {
        let devices = self.node.devices();
        let others = devices.iter().filter(|d| !d.this_device);
        self.input.ask(Do::Linked(others.map(|d| d.address.clone()).collect()));
        let mut state = lock(&self.state);
        if let Some(peer) = state.meet.peer().filter(|peer| self.node.is_linked(peer)) {
            let peer = peer.to_owned();
            state.meet.linked(&peer);
        }
        self.rebuild(&state);
    }

    // -- linking with a device that was found --------------------------------

    /// Whether this device is linked with others.
    fn is_grouped(&self) -> bool {
        self.node.devices().iter().any(|d| !d.this_device)
    }

    /// Without holding the state, for the engine may take its time.
    fn do_acts(&self, acts: Vec<Act>) {
        for act in acts {
            match act {
                Act::Send(peer, body) => self.send(&peer, body),
                Act::MakeCode(peer) => match self.node.create_agreed_code() {
                    Ok(code) => {
                        let act = lock(&self.state).meet.made(&peer, code);
                        self.do_acts(act.into_iter().collect());
                    }
                    Err(why) => self.end_meet(&peer, why),
                },
                Act::UseCode { peer, code, leave } => {
                    if let Err(why) = self.node.link_with_code(&code, leave) {
                        self.end_meet(&peer, why);
                    }
                }
                Act::Failed(why) => lock(&self.state).link_result = Some(Err(why)),
            }
        }
    }

    fn end_meet(&self, peer: &str, why: String) {
        let acts = lock(&self.state).meet.fail(peer, why, Instant::now());
        self.do_acts(acts);
    }

    /// Asks a device that was found to link with this one, or takes up what it
    /// asked. Then the one that asked shows a number, to be typed on the other.
    pub fn ask_device(&self, address: &str) -> Result<(), String> {
        let found = self.node.found().into_iter().find(|d| d.address == address);
        let grouped = self.is_grouped();
        let mut state = lock(&self.state);
        // One that asked need not be in the list: it may know where this device
        // is while its own name never got here.
        if found.is_none() && state.meet.peer() != Some(address) {
            return Err("That device is not on the network now.".into());
        }
        let name = found.map(|d| d.name).unwrap_or_default();
        let acts = state.meet.ask(address, &name, grouped, Instant::now())?;
        state.link_result = None;
        drop(state);
        self.do_acts(acts);
        Ok(())
    }

    /// The user's answer. With a yes comes the number that they saw or typed.
    pub fn answer_device(&self, yes: bool, shown: &str) -> Result<(), String> {
        let mut state = lock(&self.state);
        let acts = state.meet.answer(yes, shown, Instant::now())?;
        state.link_result = None;
        drop(state);
        self.do_acts(acts);
        Ok(())
    }

    fn on_note(&self, note: Note) {
        match note {
            Note::Up(peer) => {
                let _ = self.clips.send(Job::Forget(peer.clone()));
                self.send(&peer, json!({ "t": "able", "parts": 1, "files": true }));
                let state = lock(&self.state);
                let (places, why) = (places_body(&state.config), state.blocked.clone());
                drop(state);
                if let Some(body) = places {
                    self.send(&peer, body);
                }
                if let Some(why) = why {
                    self.send(&peer, json!({ "t": "blocked", "why": why }));
                }
            }
            Note::Down(peer) => {
                let mut state = lock(&self.state);
                state.hellos.remove(&peer);
                state.blocked_there.remove(&peer);
                self.rebuild(&state);
            }
            Note::Hello(peer, hello) => {
                let mut state = lock(&self.state);
                let screens = state.config.screens.get(&peer);
                if !hello.os.is_phone() && screens != Some(&hello.monitors) {
                    state.config.screens.insert(peer.clone(), hello.monitors.clone());
                    self.save(&state.config);
                }
                state.hellos.insert(peer, hello);
                self.place_new(&mut state);
                self.rebuild(&state);
            }
            Note::Crossed(to) => {
                if to != self.node.address() {
                    let _ = self.clips.send(Job::Offer(to));
                }
            }
            Note::Haul(to, session, files) => {
                let _ = self.clips.send(Job::Haul(to, session, files));
            }
            Note::Keep(files) => {
                let _ = self.clips.send(Job::Keep(files));
            }
            Note::Unwanted(from, session) => {
                let _ = self.clips.send(Job::Unwanted(from, session));
            }
            Note::Stays(why) => *lock(&self.moving) = Some(why),
            Note::Failed => {
                let _ = self.failed.set(());
                self.platform.quit();
            }
        }
    }

    fn send(&self, peer: &str, body: Value) {
        if let Err(error) = self.node.send(peer, body) {
            log::info!("a message to {} was not sent: {error}", short(peer));
        }
    }

    // -- the arrangement ----------------------------------------------------

    fn full_desk(&self, state: &State) -> Desk {
        let screens = screens(self.node.address(), state, &self.node.devices());
        Desk::new(&screens, &state.config.places)
    }

    fn rebuild(&self, state: &State) {
        let (me, linked) = (self.node.address(), self.node.devices());
        let maybe = placed_desk(me, state, &linked, true).open_sides(me);
        self.input.ask(Do::Desk(placed_desk(me, state, &linked, false), maybe));
    }

    /// Places a device nobody has placed. Of two devices, the one with the
    /// lower address does it, or each would put the other on its right. It has
    /// to know how wide its own screens are.
    fn place_new(&self, state: &mut State) {
        if state.monitors.is_empty() {
            return;
        }
        let (me, places) = (self.node.address(), &state.config.places);
        let new = |(p, hello): (&String, &Hello)| {
            let placed = places.contains_key(p) && places.contains_key(me);
            !hello.os.is_phone() && !placed && *me < **p
        };
        if state.hellos.iter().any(new) {
            let desk = self.full_desk(state);
            let places = desk.names().filter_map(|d| Some((d.to_owned(), desk.place(d)?)));
            self.arrange(state, places.collect());
        }
    }

    fn arrange(&self, state: &mut State, places: Places) {
        state.config.places.extend(places);
        state.config.revision += 1;
        self.node.address().clone_into(&mut state.config.revised_by);
        self.save(&state.config);
        self.rebuild(state);
        if let Some(body) = places_body(&state.config) {
            for peer in self.input.live().up {
                self.send(&peer, body.clone());
            }
        }
    }

    fn on_places(&self, body: &Value) {
        let (Some(places), Some(rev), Some(by)) =
            (valid_places(&body["places"]), body["rev"].as_i64(), body["by"].as_str())
        else {
            return;
        };
        let mut state = lock(&self.state);
        let config = &mut state.config;
        // The bound keeps one mad number from ending every later change.
        if (rev, by) <= (config.revision, config.revised_by.as_str()) || rev > i64::MAX / 2 {
            return;
        }
        (config.places, config.revision, config.revised_by) = (places, rev, by.to_owned());
        self.place_new(&mut state);
        self.save(&state.config);
        self.rebuild(&state);
    }

    fn save(&self, config: &Config) {
        if let Err(error) = config.save(&self.root.join("config.json")) {
            log::warn!("settings were not saved: {error}");
        }
    }

    // -- for the settings page ----------------------------------------------

    pub fn new_code(&self) -> Result<String, String> {
        let code = self.node.create_link_code()?;
        let mut state = lock(&self.state);
        state.link_result = None;
        state.code = Some((code.clone(), SystemTime::now() + CODE_LIFE));
        Ok(code)
    }

    /// Links this device with the maker of a code. One that is linked already
    /// has to `leave` the others for it.
    pub fn use_code(&self, code: &str, leave: bool) -> Result<(), String> {
        lock(&self.state).link_result = None;
        self.node.link_with_code(code, leave).map(|_| ())
    }

    pub fn unlink(&self, address: &str) -> Result<(), String> {
        self.node.unlink(address)?;
        let mut state = lock(&self.state);
        state.config.places.remove(address);
        state.config.screens.remove(address);
        self.save(&state.config);
        drop(state);
        self.follow_devices();
        Ok(())
    }

    pub fn set_places(&self, places: &Value) -> Result<(), String> {
        let places = valid_places(places).ok_or("that is not an arrangement")?;
        self.arrange(&mut lock(&self.state), places);
        Ok(())
    }

    pub fn change_settings(&self, values: &Value) {
        let mut state = lock(&self.state);
        let config = &mut state.config;
        for (name, setting) in [
            ("clipboard", &mut config.clipboard),
            ("drag", &mut config.drag),
            ("shortcuts", &mut config.shortcuts),
            ("locked", &mut config.locked),
            ("requests", &mut config.requests),
        ] {
            if let Some(on) = values[name].as_bool() {
                *setting = on;
            }
        }
        if let Some(list) = values["terminals"].as_array().filter(|list| list.len() <= 100) {
            let names = list.iter().filter_map(Value::as_str).map(|t| t.trim().to_lowercase());
            config.terminals = names.filter(|t| !t.is_empty()).map(|t| cut(&t, 200)).collect();
        }
        let _ = self.clips.send(Job::Enable(config.clipboard));
        self.input.ask(Do::Keys(keys(config)));
        self.save(config);
        state.meet.requests = state.config.requests;
    }

    /// Takes control of a device, as a phone does: it has no edge to cross.
    pub fn control(&self, address: &str) {
        self.input.ask(Do::Control(address.to_owned()));
    }

    pub fn ask_permission(&self) {
        self.platform.ask_permission();
    }

    pub fn ask_files_permission(&self) {
        self.platform.ask_files_permission();
    }

    /// What the user must allow before copied files can go, when that stopped
    /// the last ones.
    fn files_barred(&self) -> Option<String> {
        let Some(Moving::Barred(folder)) = *lock(&self.moving) else { return None };
        let place = folder.map_or("those files".into(), |name| format!("your {name} folder"));
        Some(match self.platform.files_app().filter(|_| folder.is_some()) {
            Some(app) => format!(
                "macOS does not let {app} read {place}, so the files stayed here. Allow it under \
                 System Settings > Privacy & Security > Files & Folders > {app}, then copy or \
                 drag them again."
            ),
            None => {
                format!("The system does not let hopdesk read {place}, so the files stayed here.")
            }
        })
    }

    /// Takes as long as the test does.
    pub fn speedtest(&self, address: &str, seconds: f64) -> Result<Value, String> {
        let length = Duration::from_secs_f64(seconds.clamp(1.0, 60.0));
        let (done, answer) = mpsc::sync_channel(1);
        self.input.ask(Do::Speed(address.to_owned(), length, done));
        answer.recv().unwrap_or_else(|_| Err("hopdesk stopped".into()))
    }

    fn device_name(&self, state: &State, address: &str) -> String {
        if let Some(hello) = state.hellos.get(address) {
            return hello.name.clone();
        }
        let device = self.node.devices().into_iter().find(|d| d.address == address);
        device.map_or_else(|| short(address).to_owned(), |d| d.name)
    }

    pub fn state(&self) -> Value {
        let (me, live, status) = (self.node.address(), self.input.live(), self.status_line());
        let barred = self.files_barred();
        let found = self.node.found().into_iter().map(
            |d| json!({ "address": d.address, "name": d.name, "os": d.os.map(|os| os.name()) }),
        );
        let found: Value = found.collect();
        let mut state = lock(&self.state);
        state.code.take_if(|(_, until)| *until < SystemTime::now());
        let state = &*state;
        let mut devices = self.node.devices();
        if devices.is_empty() {
            let name = self.name.clone();
            devices.push(Device { address: me.to_owned(), name, this_device: true });
        }
        let devices = devices.iter().map(|d| {
            let (name, how) = if d.this_device {
                (self.name.clone(), "connected")
            } else if live.up.contains(&d.address) {
                (self.device_name(state, &d.address), "connected")
            } else if live.near.contains(&d.address) {
                (self.device_name(state, &d.address), "connecting")
            } else {
                (self.device_name(state, &d.address), "offline")
            };
            let os = state.hellos.get(&d.address).map(|hello| hello.os.name());
            json!({
                "address": d.address,
                "name": name,
                "this": d.this_device,
                "state": how,
                "os": os,
            })
        });
        let desk = self.full_desk(state);
        let screens: BTreeMap<&str, Value> = desk
            .names()
            .map(|d| (d, json!({ "place": desk.place(d), "monitors": desk.outline(d) })))
            .collect();
        let role = match live.role {
            Role::Idle => "idle",
            Role::Controlling => "controlling",
            Role::Controlled => "controlled",
        };
        let result = state.link_result.as_ref().map(|result| match result {
            Ok(()) => json!({ "ok": "yes", "reason": "" }),
            Err(why) => json!({ "ok": "", "reason": why }),
        });
        let code = state.code.as_ref().map(|(text, until)| {
            let until = until.duration_since(UNIX_EPOCH).unwrap_or_default();
            json!({ "text": text, "expires": until.as_secs_f64(), "squares": squares(text) })
        });
        json!({
            "me": me,
            "os": self.platform.os().name(),
            "version": env!("CARGO_PKG_VERSION"),
            "hotkey": HOTKEY,
            "role": role,
            "peer": live.peer,
            "notice": live.notice,
            "status": status,
            "permission": state.permission,
            "files_barred": barred,
            "nearby": live.near.len(),
            "found": found,
            "meet": state.meet.view(),
            "code": code,
            "link_result": result,
            "devices": devices.collect::<Value>(),
            "desk": screens,
            "settings": {
                "clipboard": state.config.clipboard,
                "drag": state.config.drag,
                "shortcuts": state.config.shortcuts,
                "locked": state.config.locked,
                "requests": state.config.requests,
                "terminals": state.config.terminals,
            },
            "autostart": os::autostart::enabled(),
            "admin": self.may_elevate.then(os::admin::on),
            "virtual": self.pretend(),
        })
    }

    fn pretend(&self) -> Option<Value> {
        let fake = self.platform.fake()?;
        let (seen, screen) = (fake.seen(), *fake.monitors().first()?);
        let clip = match fake.board.read() {
            Some(Clip::Text(text)) => text,
            Some(Clip::Png(png)) => format!("a picture of {} bytes", png.len()),
            Some(Clip::Files(files)) => format!("{} files", files.len()),
            None => String::new(),
        };
        Some(json!({
            "w": screen.w,
            "h": screen.h,
            "x": seen.pointer.0,
            "y": seen.pointer.1,
            "buttons": seen.buttons,
            "keys": seen.keys.len(),
            "scrolled": seen.scrolled,
            "text": seen.screen,
            "clipboard": clip,
        }))
    }
}

/// What the pointer can reach: devices that are connected and placed. With
/// `away`, also what it could if the others came back.
fn placed_desk(me: &str, state: &State, linked: &[Device], away: bool) -> Desk {
    let mut places = state.config.places.clone();
    places.entry(me.to_owned()).or_insert((0.0, 0.0));
    let mut screens = screens(me, state, linked);
    screens.retain(|(d, _)| {
        // A computer places the others beside itself; a phone may be there first.
        let placed = places.contains_key(d) || state.phone;
        d == me || ((away || state.hellos.contains_key(d)) && placed)
    });
    Desk::new(&screens, &places)
}

fn keys(config: &Config) -> Keys {
    Keys {
        shortcuts: config.shortcuts,
        terminals: config.terminals.clone(),
        locked: config.locked,
        files: config.clipboard && config.drag,
    }
}

fn places_body(config: &Config) -> Option<Value> {
    let Config { places, revision, revised_by, .. } = config;
    (*revision > 0)
        .then(|| json!({ "t": "desk", "rev": revision, "by": revised_by, "places": places }))
}

fn cut(text: &str, most: usize) -> String {
    text.chars().take(most).collect()
}

/// Which addresses this computer has, unless the system does not say.
fn local_addresses() -> Option<BTreeSet<IpAddr>> {
    let all = if_addrs::get_if_addrs().ok()?;
    Some(all.iter().map(if_addrs::Interface::ip).collect())
}

/// Tells a change of network from an address that only comes and goes.
struct Network {
    /// As last read.
    held: BTreeSet<IpAddr>,
    /// Since when it is like that, by its IPv4 addresses. The newer kind comes
    /// and goes by itself, so it says nothing about a change of network.
    since: Instant,
    /// What the rest of the app knows of.
    settled: BTreeSet<IpAddr>,
}

impl Network {
    fn new(held: BTreeSet<IpAddr>, now: Instant) -> Network {
        let settled = v4(&held);
        Network { held, since: now, settled }
    }

    /// Whether it has an address that the rest of the app does not know of.
    fn is_new(&self) -> bool {
        !v4(&self.held).is_subset(&self.settled)
    }

    /// Takes a reading, and says whether to act on a change now.
    fn changed(&mut self, held: BTreeSet<IpAddr>, now: Instant) -> bool {
        if v4(&held) != v4(&self.held) {
            self.since = now;
        }
        self.held = held;
        let wait = if self.is_new() { SETTLE } else { ROAM };
        let seen = v4(&self.held);
        let act = seen != self.settled && now.duration_since(self.since) >= wait;
        if act {
            self.settled = seen;
        }
        act
    }
}

fn v4(all: &BTreeSet<IpAddr>) -> BTreeSet<IpAddr> {
    all.iter().filter(|ip| ip.is_ipv4()).copied().collect()
}

/// A QR code for a phone's camera: its rows, with a 1 for each dark square.
fn squares(text: &str) -> Vec<String> {
    let Ok(code) = QrCode::with_error_correction_level(text, EcLevel::L) else { return vec![] };
    let dots = code.to_colors();
    let row = |row: &[Color]| row.iter().map(|c| c.select('1', '0')).collect();
    dots.chunks(code.width()).map(row).collect()
}

fn refused(reason: &str) -> String {
    match reason {
        "refused_by_device" => {
            "The other device refused that code. Make a new one there and try again."
        }
        "expired" => "That code has expired. Make a new one.",
        "already_used" => "That code was already used. Make a new one.",
        "wrong_secret" => "A device tried a code this one did not make.",
        "already_linked" => {
            "That device is already linked to other devices. Unlink it there first."
        }
        "space_full" => "Sixteen devices are linked, which is the most there can be.",
        other => other,
    }
    .to_owned()
}

impl App {
    /// How copied files are getting on, when there are any.
    fn moving_line(&self) -> Option<String> {
        let moving = lock(&self.moving).clone()?;
        let state = lock(&self.state);
        let files = |n| if n == 1 { "1 file".to_owned() } else { format!("{n} files") };
        Some(match moving {
            Moving::To(peer, n, done) => {
                format!("Copying {} to {}: {done}%", files(n), self.device_name(&state, &peer))
            }
            Moving::From(peer, n, done) => {
                format!("Copying {} from {}: {done}%", files(n), self.device_name(&state, &peer))
            }
            Moving::TooMuch => "The files are more than 1 GB and stay here".into(),
            Moving::Failed => "The files did not get across".into(),
            Moving::Barred(folder) => {
                let place = folder.map_or("those files".into(), |f| format!("your {f} folder"));
                format!("hopdesk may not read {place}: open Settings")
            }
            Moving::Kept => "The files were not dropped. Paste them where you want them".into(),
        })
    }

    fn input_line(&self) -> String {
        let live = self.input.live();
        let state = lock(&self.state);
        if state.permission.is_some() {
            return "Needs permission: open Settings".into();
        }
        let controlling = live.peer.as_deref().filter(|_| live.role == Role::Controlling);
        if let Some(peer) = controlling {
            let name = self.device_name(&state, peer);
            return match state.blocked_there.get(peer) {
                Some(why) => cut(&format!("{name}: {why}"), 240),
                None => format!("Controlling {name}"),
            };
        }
        if let Some(why) = &state.blocked {
            return why.clone();
        }
        if let Some(name) = state.meet.waiting() {
            return format!("{} wants to link: open Settings", quoted(name));
        }
        if let Some(peer) = &live.peer {
            return format!("Controlled by {}", self.device_name(&state, peer));
        }
        if state.config.locked {
            return format!("Here: {LOCKED}");
        }
        if let Some(notice) = live.notice.filter(|notice| notice != LOCKED) {
            return cut(&format!("Here: {notice}"), 120);
        }
        match live.up.len() {
            0 => "No device connected".into(),
            1 => "1 device connected".into(),
            n => format!("{n} devices connected"),
        }
    }
}

impl Shell for App {
    fn status_line(&self) -> String {
        let line = self.input_line();
        match self.moving_line() {
            Some(moving) => format!("{line}. {moving}"),
            None => line,
        }
    }

    fn bring_back(&self) {
        self.input.ask(Do::Release);
    }

    fn open_settings(&self) {
        if let Some(url) = self.url.get().cloned() {
            std::thread::spawn(move || os::open_url(&url));
        }
    }

    fn quit(&self) {
        self.platform.quit();
    }

    /// Returns once everything is let go of, for the computer may stop next.
    fn on_sleep(&self) {
        self.input.end();
    }

    fn on_wake(&self) {
        let _ = self.todo.send(Msg::Wake);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_address_counts_soon_and_a_lost_one_may_come_back() {
        let held = |all: &[&str]| -> BTreeSet<IpAddr> {
            all.iter().map(|ip| ip.parse().unwrap()).collect()
        };
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let (home, away) = (held(&["127.0.0.1", "192.168.1.5"]), held(&["127.0.0.1"]));
        let mut network = Network::new(home.clone(), start);

        // Gone for a moment, and back: nothing happened.
        assert!(!network.changed(away.clone(), at(500)));
        assert!(!network.changed(away.clone(), at(2000)));
        assert!(!network.changed(home.clone(), at(2400)));
        assert!(!network.changed(home.clone(), at(9000)));

        // Gone for longer, and told once.
        assert!(!network.changed(away.clone(), at(10_000)));
        assert!(network.changed(away.clone(), at(12_000)));
        assert!(!network.changed(away.clone(), at(20_000)));

        // Back: soon, but not from one reading.
        assert!(!network.changed(home.clone(), at(21_000)));
        assert!(network.is_new());
        assert!(network.changed(home.clone(), at(21_100)));
        assert!(!network.is_new());

        // The newer kind says nothing, but is known.
        let more = held(&["127.0.0.1", "192.168.1.5", "2001:db8::1"]);
        assert!(!network.changed(more.clone(), at(30_000)));
        assert!(!network.changed(more.clone(), at(40_000)));
        assert_eq!(network.held, more);
    }
}
