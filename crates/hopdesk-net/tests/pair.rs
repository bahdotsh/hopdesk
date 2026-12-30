//! Two whole devices on this computer: real sessions, sockets and links.

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::{IpAddr, Shutdown, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use hopdesk_core::wire::{Frame, Os, LATEST_PING};
use hopdesk_net::lan::PeerEntry;
use hopdesk_net::{Event, LinkEvent, Links, Node, Settings};
use mio::{Events, Poll, Token, Waker};
use serde_json::{json, Value};

/// Seconds to link and connect. It takes about 2 alone, but the engines of all
/// the tests save to one disk, and wait for each other there.
const SETUP: u64 = 60;

type Job = Box<dyn FnOnce(&mut Links) + Send>;

enum Do {
    Net(Event),
    Job(Job),
    Stop,
}

#[derive(Default)]
struct Seen {
    links: Vec<String>,
    frames: Vec<Frame>,
    trips: Vec<Duration>,
    messages: Vec<(String, Value)>,
    refused: Vec<String>,
    met: Vec<Value>,
}

/// One device: a node, and the thread that owns its links.
struct Side {
    node: Arc<Node>,
    todo: Sender<Do>,
    waker: Arc<Waker>,
    seen: Arc<Mutex<Seen>>,
    thread: Option<JoinHandle<()>>,
}

struct Store {
    root: PathBuf,
    key: [u8; 32],
}

impl Store {
    fn new(root: &Path, name: &str) -> Store {
        Store { root: root.join(name), key: [name.as_bytes()[0]; 32] }
    }
}

fn start(store: &Store, name: &str, peers: &[&Side]) -> Side {
    let ports: Vec<u16> = peers.iter().map(|side| side.node.listen_port().unwrap()).collect();
    start_toward(store, name, &ports)
}

fn start_toward(store: &Store, name: &str, ports: &[u16]) -> Side {
    let mut poll = Poll::new().unwrap();
    let waker = Arc::new(Waker::new(poll.registry(), Token(0)).unwrap());
    let (todo, waiting) = mpsc::channel();
    let (send, wake) = (todo.clone(), waker.clone());
    let at = |port: &u16| PeerEntry::parse(&format!("127.0.0.1:{port}")).unwrap();
    let node = Node::start(
        Settings {
            profile: name.into(),
            root: store.root.clone(),
            key: store.key,
            name: name.into(),
            os: Os::Linux,
            listen: ([127, 0, 0, 1], 0).into(),
            peers: ports.iter().map(at).collect(),
            discovery: false,
        },
        Arc::new(move |event| {
            let _ = send.send(Do::Net(event));
            let _ = wake.wake();
        }),
    )
    .unwrap();
    let node = Arc::new(node);
    let seen = Arc::new(Mutex::new(Seen::default()));
    let mut links =
        Links::new(node.address(), poll.registry().try_clone().unwrap(), 1, node.signaller());
    let (owner, sees) = (node.clone(), seen.clone());
    let thread = std::thread::spawn(move || {
        let mut events = Events::with_capacity(64);
        let linked = || -> BTreeSet<String> {
            let others = owner.devices().into_iter().filter(|d| !d.this_device);
            others.map(|d| d.address).collect()
        };
        links.set_linked(linked());
        loop {
            let now = Instant::now();
            let wait = links.next_timeout().map(|at| at.saturating_duration_since(now));
            poll.poll(&mut events, wait).unwrap();
            for event in &events {
                if event.token() != Token(0) {
                    links.on_readable(event.token());
                }
            }
            while let Ok(next) = waiting.try_recv() {
                let mut seen = sees.lock().unwrap();
                match next {
                    Do::Stop => {
                        links.end_all();
                        return;
                    }
                    Do::Job(job) => job(&mut links),
                    Do::Net(Event::Devices) => links.set_linked(linked()),
                    Do::Net(Event::Nearby(near)) => links.set_nearby(near),
                    Do::Net(Event::Signal(signal)) => links.on_signal(signal),
                    Do::Net(Event::SignalFailed(id)) => links.on_signal_failed(&id),
                    Do::Net(Event::Message { peer, body }) => seen.messages.push((peer, body)),
                    Do::Net(Event::Refused { reason, .. }) => seen.refused.push(reason),
                    Do::Net(Event::Meet { body, .. }) => seen.met.push(body),
                    Do::Net(Event::Linked(_)) => {}
                }
            }
            links.tick(Instant::now());
            while let Some(event) = links.poll_event() {
                let mut seen = sees.lock().unwrap();
                match event {
                    LinkEvent::Up(_) => seen.links.push("up".into()),
                    LinkEvent::Quiet(_) => seen.links.push("quiet".into()),
                    LinkEvent::Down(_, why) => seen.links.push(format!("down: {why}")),
                    LinkEvent::Frame(peer, Frame::Ping { echo: false, reliable, n, stamp }) => {
                        let echo = Frame::Ping { echo: true, reliable, n, stamp };
                        if reliable {
                            links.reliable(&peer, &echo);
                        } else {
                            links.latest(&peer, LATEST_PING, &echo);
                        }
                    }
                    LinkEvent::Frame(_, Frame::Ping { stamp, .. }) => {
                        seen.trips.push(Duration::from_nanos(nanos() - stamp));
                    }
                    LinkEvent::Frame(_, frame) => seen.frames.push(frame),
                }
            }
        }
    });
    Side { node, todo, waker, seen, thread: Some(thread) }
}

fn nanos() -> u64 {
    use std::sync::OnceLock;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

impl Side {
    fn job(&self, job: impl FnOnce(&mut Links) + Send + 'static) {
        self.todo.send(Do::Job(Box::new(job))).unwrap();
        self.waker.wake().unwrap();
    }

    fn address(&self) -> String {
        self.node.address().to_owned()
    }

    fn link_log(&self) -> Vec<String> {
        self.seen.lock().unwrap().links.clone()
    }

    fn is_up(&self) -> bool {
        self.link_log().last().is_some_and(|l| l == "up")
    }
}

impl Drop for Side {
    fn drop(&mut self) {
        let _ = self.todo.send(Do::Stop);
        let _ = self.waker.wake();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[track_caller]
fn until(what: &str, check: impl FnMut() -> bool) {
    within(20, what, check);
}

#[track_caller]
fn within(seconds: u64, what: &str, mut check: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(seconds);
    while !check() {
        assert!(Instant::now() < end, "never happened: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn pair(root: &Path) -> (Side, Side) {
    let a = start(&Store::new(root, "a"), "a", &[]);
    let b = start(&Store::new(root, "b"), "b", &[&a]);
    (a, b)
}

#[track_caller]
fn link(a: &Side, b: &Side) {
    let code = a.node.create_link_code().unwrap();
    let end = Instant::now() + Duration::from_secs(SETUP);
    let mut last = String::from("never tried");
    loop {
        let sides = (a.node.is_linked(b.node.address()), b.node.is_linked(a.node.address()));
        if sides == (true, true) {
            return;
        }
        assert!(Instant::now() < end, "never linked: {last}; linked on a, on b: {sides:?}");
        if !sides.1 {
            if let Err(error) = b.node.link_with_code(&code, false) {
                last = error.to_string();
            }
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

#[track_caller]
fn both_up(a: &Side, b: &Side) {
    within(SETUP, "both links up", || a.is_up() && b.is_up());
}

#[test]
fn linking_brings_a_link_up_and_frames_cross() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = pair(dir.path());
    link(&a, &b);
    both_up(&a, &b);
    let to = b.address();
    a.job(move |links| links.reliable(&to, &Frame::Leave { session: 4 }));
    until("the frame", || b.seen.lock().unwrap().frames == [Frame::Leave { session: 4 }]);
}

#[test]
fn a_dropped_link_reports_down_once_and_comes_back() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = pair(dir.path());
    link(&a, &b);
    both_up(&a, &b);
    a.job(Links::end_all);
    until("up, down, up", || a.link_log().len() == 3 && b.link_log().len() == 3);
    both_up(&a, &b);
    assert_eq!(b.link_log().iter().filter(|l| l.starts_with("down")).count(), 1);
}

#[test]
fn silence_is_noticed_before_the_link_ends() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = pair(dir.path());
    link(&a, &b);
    both_up(&a, &b);
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!((a.link_log(), b.link_log()), (vec!["up".into()], vec!["up".into()]), "idle");
    let since = Instant::now();
    b.job(Links::mute);
    until("quiet", || a.link_log().len() == 2);
    assert!(since.elapsed() < Duration::from_secs(2), "{:?}", since.elapsed());
    until("lost", || a.link_log().len() >= 3);
    assert_eq!(a.link_log()[1..3], ["quiet", "down: lost"]);
}

/// Passes connections on to `to`. Those there when the count goes up carry
/// nothing more, and do not close: as when the network was away and TCP waits
/// long before it tries again.
fn relay(to: u16) -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let stuck = Arc::new(AtomicUsize::new(0));
    let count = stuck.clone();
    std::thread::spawn(move || {
        for near in listener.incoming() {
            let near = near.unwrap();
            let far = TcpStream::connect(("127.0.0.1", to)).unwrap();
            let born = count.load(Ordering::SeqCst);
            for (from, to) in [(&near, &far), (&far, &near)] {
                let (mut from, mut to) = (from.try_clone().unwrap(), to.try_clone().unwrap());
                let count = count.clone();
                std::thread::spawn(move || {
                    let mut buffer = [0; 4096];
                    while let Ok(read) = from.read(&mut buffer) {
                        if count.load(Ordering::SeqCst) != born {
                            // Closing is not passed on either.
                            std::thread::park();
                        }
                        if read == 0 || to.write_all(&buffer[..read]).is_err() {
                            break;
                        }
                    }
                    let _ = to.shutdown(Shutdown::Both);
                });
            }
        }
    });
    (port, stuck)
}

#[test]
fn a_stream_that_is_stuck_does_not_keep_the_link_away() {
    let dir = tempfile::tempdir().unwrap();
    let a = start(&Store::new(dir.path(), "a"), "a", &[]);
    let (port, stuck) = relay(a.node.listen_port().unwrap());
    let b = start_toward(&Store::new(dir.path(), "b"), "b", &[port]);
    link(&a, &b);
    both_up(&a, &b);
    std::thread::sleep(Duration::from_millis(500)); // each has heard the other
    stuck.fetch_add(1, Ordering::SeqCst);
    a.job(Links::mute);
    b.job(Links::mute);
    until("lost", || !a.is_up() && !b.is_up() && a.link_log().len() >= 3);
    until("up again", || a.is_up() && b.is_up());
}

#[test]
fn a_linked_device_can_leave_for_another() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = pair(dir.path());
    link(&a, &b);
    both_up(&a, &b);
    let c = start(&Store::new(dir.path(), "c"), "c", &[&a, &b]);
    let code = c.node.create_link_code().unwrap();
    assert!(b.node.link_with_code(&code, false).unwrap_err().contains("already linked"));
    // A code that cannot work costs nothing.
    let gone = format!("{}x", &code[..code.len() - 5]);
    assert!(b.node.link_with_code(&gone, true).is_err());
    let own = a.node.create_link_code().unwrap();
    assert!(b.node.link_with_code(&own, true).unwrap_err().contains("each other"));
    assert!(b.node.is_linked(a.node.address()) && a.node.is_linked(b.node.address()));

    within(SETUP, "it left", || b.node.link_with_code(&code, true).is_ok());
    within(SETUP, "linked with the other", || {
        b.node.is_linked(c.node.address()) && c.node.is_linked(b.node.address())
    });
    within(SETUP, "the first one knows", || !a.node.is_linked(b.node.address()));
    assert!(!b.node.is_linked(a.node.address()) && !c.node.is_linked(a.node.address()));
}

#[test]
fn unlinking_ends_the_link_and_forgets_the_device_on_both_sides() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = pair(dir.path());
    link(&a, &b);
    both_up(&a, &b);
    a.node.unlink(b.node.address()).unwrap();
    until("both links down", || !a.is_up() && !b.is_up());
    until("both forgotten", || {
        !a.node.is_linked(b.node.address()) && !b.node.is_linked(a.node.address())
    });
}

#[test]
fn a_device_that_was_unlinked_while_it_was_off_hears_of_it_later() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = pair(dir.path());
    link(&a, &b);
    both_up(&a, &b);
    let gone = b.address();
    drop(b);
    until("it is gone", || !a.is_up());
    a.node.unlink(&gone).unwrap();
    assert!(!a.node.is_linked(&gone));
    // Until it knows, it takes no question about linking from the other.
    let b = start(&Store::new(dir.path(), "b"), "b", &[&a]);
    assert!(b.node.is_linked(a.node.address()));
    within(SETUP, "it knows", || !b.node.is_linked(a.node.address()));
}

#[test]
fn messages_come_only_from_linked_devices_and_no_link_opens_without_linking() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = pair(dir.path());
    let to = b.address();
    until("a session", || a.node.send(&to, json!({"n": 1})).is_ok());
    // Pretend one side thinks they are linked: its offer must be declined.
    for (side, other) in [(&a, &b), (&b, &a)] {
        let other = other.address();
        side.job(move |links| links.set_linked([other].into()));
        std::thread::sleep(Duration::from_millis(1500));
        assert!(side.link_log().is_empty());
        side.job(|links| links.set_linked(BTreeSet::new()));
    }
    // The one kind that comes through is short.
    a.node.send(&to, json!({"t": "meet", "long": "x".repeat(5000)})).unwrap();
    a.node.send(&to, json!({"t": "meet", "n": 1})).unwrap();
    until("what a stranger may say", || !b.seen.lock().unwrap().met.is_empty());
    assert_eq!(b.seen.lock().unwrap().met, [json!({"t": "meet", "n": 1, "hop": 1})]);
    assert!(b.seen.lock().unwrap().messages.is_empty());
    // b was told where a is. To a, b could be any app on the SDK.
    let found = b.node.found();
    assert_eq!((found.len(), found[0].address.as_str()), (1, a.node.address()));
    assert!(a.node.found().is_empty());
    link(&a, &b);
    assert!(b.node.found().is_empty());
    until("a message", || {
        let _ = a.node.send(&to, json!({"n": 2}));
        !b.seen.lock().unwrap().messages.is_empty()
    });
    let seen = b.seen.lock().unwrap();
    assert_eq!(seen.messages[0], (a.address(), json!({"n": 2, "hop": 1})));
}

#[test]
fn a_wrong_code_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = pair(dir.path());
    assert!(b.node.link_with_code("not a code", false).is_err());
    assert!(a.node.link_with_code(&a.node.create_link_code().unwrap(), false).is_err());
}

#[test]
fn restarted_devices_reconnect_by_themselves() {
    let dir = tempfile::tempdir().unwrap();
    let stores = (Store::new(dir.path(), "a"), Store::new(dir.path(), "b"));
    let mut addresses = Vec::new();
    for run in 0..2 {
        let a = start(&stores.0, "a", &[]);
        let b = start(&stores.1, "b", &[&a]);
        if run == 0 {
            link(&a, &b);
        }
        both_up(&a, &b);
        addresses.push((a.address(), b.address()));
    }
    assert_eq!(addresses[0], addresses[1]);
}

#[test]
fn a_restarted_network_reconnects() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = pair(dir.path());
    link(&a, &b);
    both_up(&a, &b);
    // Only b knows where the other is, so it is the one to restart.
    b.node.restart_network().unwrap();
    let to = a.address();
    until("a message after the restart", || {
        let _ = b.node.send(&to, json!({"n": 3}));
        !a.seen.lock().unwrap().messages.is_empty()
    });
}

#[test]
fn a_change_of_network_ends_only_what_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = pair(dir.path());
    link(&a, &b);
    both_up(&a, &b);
    let before = b.link_log();
    let moved = |held: BTreeSet<IpAddr>| {
        let links = held.clone();
        b.job(move |all| all.end_gone(&links));
        b.node.follow_network(&held).unwrap();
    };

    // The address of the link is still there: it goes on, and so does the stream.
    // Connecting sends nothing; links ask for their address the same way.
    let probe = UdpSocket::bind("0.0.0.0:0").unwrap();
    probe.connect("192.0.2.1:9").unwrap();
    moved([probe.local_addr().unwrap().ip(), [127, 0, 0, 1].into()].into());
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(b.link_log(), before);
    let to = a.address();
    b.node.send(&to, json!({"n": 1})).unwrap();
    until("a message over what was kept", || !a.seen.lock().unwrap().messages.is_empty());
    assert_eq!(b.link_log(), before);

    // It is gone: both end at once, and come back by themselves.
    moved(BTreeSet::new());
    until("the end", || b.link_log().contains(&"down: its address is gone".to_owned()));
    both_up(&a, &b);
}

#[test]
fn every_key_arrives_and_the_pointer_is_quick() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = pair(dir.path());
    link(&a, &b);
    both_up(&a, &b);
    let to = b.address();
    for n in 0..500u32 {
        let to = to.clone();
        a.job(move |links| {
            let reliable = n % 5 == 0;
            let ping = Frame::Ping { echo: false, reliable, n, stamp: nanos() };
            if reliable {
                links.reliable(&to, &ping);
            } else {
                links.latest(&to, LATEST_PING, &ping);
            }
        });
        std::thread::sleep(Duration::from_millis(4));
    }
    until("the echoes", || a.seen.lock().unwrap().trips.len() >= 480);
    let mut trips = a.seen.lock().unwrap().trips.clone();
    trips.sort();
    let at = |q: usize| trips[(trips.len() - 1) * q / 100];
    println!("{} echoes: p50 {:?} p95 {:?} p99 {:?}", trips.len(), at(50), at(95), at(99));
    assert!(at(50) < Duration::from_millis(20));
}
