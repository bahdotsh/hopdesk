//! TCP streams to nearby devices, under the SDK's stream framing chapter
//! (`docs/spec/stream-framing.md`): each side first proves its address, then
//! sends length-prefixed bodies the engine sealed.
//!
//! One announced stream per address. When both ends open at once, both keep
//! the one the lower address opened, and among two of that kind the newer.
//!
//! Lock order: the table here, then the engine. Holding the table while the
//! engine hears of a stream keeps "up" and "down" in the order they happened.

use std::collections::{BTreeSet, HashMap};
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use hopdesk_core::wire::Os;
use offline_protocol_mls::verify_identity_assertion;
use offline_protocol_transport::{frame, PeerStreamReader, StreamEvent};
use socket2::{Domain, Protocol, SockRef, Socket, TcpKeepalive, Type};

use crate::discovery::Discovery;
use crate::node::Core;
use crate::{lock, plain_name, short};

const PREAMBLE_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// For each address, when a device published several.
const CONNECT_TIMEOUT_EACH: Duration = Duration::from_secs(3);
const MAX_STREAMS: usize = 64;
const MAX_STREAMS_PER_HOST: usize = 8;
const RETRY_FIRST: Duration = Duration::from_secs(1);
const RETRY_LONGEST: Duration = Duration::from_secs(30);
/// For this long after a stream that worked, its device is probably coming
/// back. A connection that waits long is one that the system asks for again
/// ever more seldom, so short ones find it sooner.
const EAGER: Duration = Duration::from_secs(60);
const EAGER_TIMEOUT: Duration = Duration::from_secs(1);
const EAGER_WAIT: Duration = Duration::from_millis(500);
/// For this long after a change of network, a device found before it is still
/// looked for where it was. By then it is found again, or it is not here.
const FOUND_BEFORE: Duration = Duration::from_secs(60);
/// How often a stream that waits looks whether it was ended.
#[cfg(windows)]
const LOOK_EVERY: Duration = Duration::from_millis(250);
const REFUSED_LONGEST: Duration = Duration::from_secs(600);
/// A peer that takes no byte for this long is gone.
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_QUEUED: usize = 4 * 1024 * 1024;
/// Anyone on the network may publish as many names as they like.
const MAX_NAMED: usize = 256;
/// And as many devices to connect to. No more threads than this connect to them.
const MAX_FOUND: usize = 256;

/// What the keys of devices that discovery found start with.
pub(crate) const FOUND: &str = "dns-sd:";

/// Somewhere to connect, and who should be there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerEntry {
    pub at: SocketAddr,
    pub expected: Option<String>,
}

impl PeerEntry {
    /// `host:port`, or `off1…@host:port` when the address is known.
    pub fn parse(text: &str) -> io::Result<PeerEntry> {
        let text = text.trim();
        let (expected, at) = match text.rsplit_once('@') {
            Some((address, at)) if address.starts_with("off1") => (Some(address.to_owned()), at),
            Some(_) => return Err(io::Error::other("the address before @ is not a device's")),
            None => (None, text),
        };
        let at = std::net::ToSocketAddrs::to_socket_addrs(at)?
            .next()
            .ok_or_else(|| io::Error::other("no such host"))?;
        Ok(PeerEntry { at, expected })
    }
}

/// A device a stream reaches now, and both ends of that stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Near {
    pub peer: String,
    pub local: SocketAddr,
    pub remote: SocketAddr,
}

/// What this device tells the network about itself.
#[derive(Clone)]
pub(crate) struct Card {
    pub(crate) name: String,
    pub(crate) os: Os,
    /// That this device says so, from [`crate::discovery::sign`].
    pub(crate) proof: String,
}

/// A device nearby that runs hopdesk. The address is proven, and so is that the
/// name comes from it. But a device can call itself anything.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub address: String,
    pub name: String,
    pub os: Option<Os>,
}

/// `::ffff:192.168.1.2` is 192.168.1.2 reached through an IPv6 socket.
fn canonical(at: SocketAddr) -> SocketAddr {
    match at.ip().to_canonical() {
        IpAddr::V4(ip) => SocketAddr::new(ip.into(), at.port()),
        IpAddr::V6(_) => at,
    }
}

struct Row {
    socket: TcpStream,
    local: SocketAddr,
    remote: SocketAddr,
    outbound: bool,
    peer: Option<String>,
    since: Instant,
    queue: Sender<Vec<u8>>,
    flow: Arc<Flow>,
}

#[derive(Default)]
struct Flow {
    queued: AtomicUsize,
    /// The writer is waiting for the peer to take what it already has.
    writing: AtomicBool,
}

struct Connector {
    entries: Vec<PeerEntry>,
    /// Its record is gone: keep the stream, but do not open another.
    retired: bool,
    /// It retires by itself then, unless it is found again.
    until: Option<Instant>,
    /// The thread it belongs to. One with another number ends.
    run: u64,
    /// No thread was free for it. The next that ends takes it up, and hurries if
    /// this says so.
    waits: Option<bool>,
}

#[derive(Default)]
struct Table {
    stopped: bool,
    next: u64,
    rows: HashMap<u64, Row>,
    by_peer: HashMap<String, u64>,
    connectors: HashMap<String, Connector>,
    /// How many threads connect to devices that discovery found. One goes on
    /// for a while after its connector is gone, until the address it tries
    /// answers or does not.
    threads: usize,
    /// What devices call themselves, by address. Kept when a record goes: a
    /// stream says better whether the device is still there.
    names: HashMap<String, Named>,
}

struct Named {
    name: String,
    os: Option<Os>,
    /// The higher, the later.
    turn: u64,
}

impl Table {
    fn number(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// Notes what a device calls itself. Without room, the oldest name of one
    /// that no stream reaches goes, for a stream comes soon after the name.
    fn named(&mut self, address: &str, name: &str, os: Option<Os>) {
        if self.names.len() >= MAX_NAMED && !self.names.contains_key(address) {
            let far = self.names.iter().filter(|(peer, _)| !self.by_peer.contains_key(*peer));
            let oldest = far.min_by_key(|(_, named)| named.turn).map(|(peer, _)| peer.clone());
            let Some(oldest) = oldest else { return };
            self.names.remove(&oldest);
        }
        let named = Named { name: plain_name(name, address), os, turn: self.number() };
        self.names.insert(address.to_owned(), named);
    }

    /// Makes room for one more device that discovery found. Without any, the
    /// oldest that no stream reaches goes, as with the names. `false` if all are
    /// reached.
    fn make_room(&mut self) -> bool {
        let found = || self.connectors.iter().filter(|(key, _)| key.starts_with(FOUND));
        if found().count() < MAX_FOUND {
            return true;
        }
        let far = found().filter(|(_, connector)| !self.reaches(&connector.entries));
        let oldest = far.min_by_key(|(_, connector)| connector.run).map(|(key, _)| key.clone());
        oldest.is_some_and(|key| self.connectors.remove(&key).is_some())
    }

    /// Whether a thread may start for the connector at `key`. If not, that one
    /// waits. What the user named never does.
    fn may_start(&mut self, key: &str, hurry: bool) -> bool {
        if !key.starts_with(FOUND) {
            return true;
        }
        if self.threads < MAX_FOUND {
            self.threads += 1;
            return true;
        }
        if let Some(connector) = self.connectors.get_mut(key) {
            connector.waits = Some(hurry);
        }
        false
    }

    /// What a thread that is done with a found device goes on with: the newest
    /// that waits, for the user may be looking for one that just came. With
    /// none, the thread has to end.
    fn take_up(&mut self) -> Option<(String, u64, bool)> {
        let waiting = self.connectors.iter_mut().filter(|(_, c)| c.waits.is_some());
        let Some((key, connector)) = waiting.max_by_key(|(_, c)| c.run) else {
            self.threads -= 1;
            return None;
        };
        let hurry = connector.waits.take().unwrap_or_default();
        Some((key.clone(), connector.run, hurry))
    }

    /// Whether a stream reaches one of `entries` now.
    fn reaches(&self, entries: &[PeerEntry]) -> bool {
        entries.iter().any(|entry| {
            entry.expected.as_ref().is_some_and(|peer| self.by_peer.contains_key(peer))
                || self.rows.values().any(|row| {
                    row.outbound && row.peer.is_some() && row.remote == canonical(entry.at)
                })
        })
    }

    /// Whether the user named the device at `remote` by its address.
    fn is_configured(&self, remote: SocketAddr) -> bool {
        self.connectors.iter().any(|(key, connector)| {
            !key.starts_with(FOUND)
                && connector.entries.iter().any(|e| canonical(e.at).ip() == remote.ip())
        })
    }

    /// Other apps on the SDK are nearby too. One of hopdesk's has a name, or
    /// the user said where it is.
    fn found(&self) -> Vec<Found> {
        let mut found: Vec<Found> = self
            .near()
            .into_iter()
            .filter_map(|near| {
                let (name, os) = match self.names.get(&near.peer) {
                    Some(named) => (named.name.clone(), named.os),
                    None if self.is_configured(near.remote) => (near.remote.ip().to_string(), None),
                    None => return None,
                };
                Some(Found { address: near.peer, name, os })
            })
            .collect();
        found.sort_by(|a, b| (&a.name, &a.address).cmp(&(&b.name, &b.address)));
        found
    }

    fn near(&self) -> Vec<Near> {
        self.by_peer
            .iter()
            .filter_map(|(peer, id)| {
                let row = self.rows.get(id)?;
                Some(Near { peer: peer.clone(), local: row.local, remote: row.remote })
            })
            .collect()
    }
}

type OnNear = Box<dyn Fn(Vec<Near>) + Send + Sync>;

pub(crate) struct Inner {
    core: Arc<Core>,
    me: String,
    table: Mutex<Table>,
    changed: Condvar,
    on_near: OnNear,
}

pub(crate) struct Lan {
    inner: Arc<Inner>,
    port: u16,
    /// What to publish, unless this device is not to be found.
    card: Option<Card>,
    discovery: Option<Discovery>,
}

fn listen(at: SocketAddr) -> io::Result<TcpListener> {
    // Both families on one socket where the system has both.
    if at.ip() == IpAddr::V4(Ipv4Addr::UNSPECIFIED) {
        let both = || -> io::Result<TcpListener> {
            let socket = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
            socket.set_only_v6(false)?;
            // Else a port the user chose is taken for a minute after hopdesk
            // ends. On Windows it is not, and there this would let another
            // program have the port as well.
            #[cfg(unix)]
            socket.set_reuse_address(true)?;
            socket.bind(&SocketAddr::from((Ipv6Addr::UNSPECIFIED, at.port())).into())?;
            socket.listen(16)?;
            Ok(socket.into())
        };
        if let Ok(listener) = both() {
            return Ok(listener);
        }
    }
    TcpListener::bind(at)
}

/// Best effort: a socket that refuses an option keeps the rest.
fn tune(socket: &TcpStream) {
    let keepalive = TcpKeepalive::new()
        .with_time(Duration::from_secs(15))
        .with_interval(Duration::from_secs(5))
        .with_retries(3);
    let _ = SockRef::from(socket).set_tcp_keepalive(&keepalive);
    let _ = socket.set_nodelay(true);
}

/// Whether a read would return now, waiting up to `wait` for that.
///
/// Ending a stream shuts its socket down. Elsewhere that wakes a thread that
/// is reading it. Windows leaves the thread there until the peer answers,
/// which one that is gone never does. A read with a time limit would be
/// simpler, but on Windows it can lose what arrives as it runs out.
#[cfg(windows)]
fn readable(socket: &TcpStream, wait: Duration) -> bool {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{WSAPoll, POLLRDNORM, WSAPOLLFD};
    let mut asked =
        WSAPOLLFD { fd: socket.as_raw_socket() as usize, events: POLLRDNORM, revents: 0 };
    // SAFETY: one live entry, and the socket outlives the call. An error
    // counts as readable, and the read then says what it is.
    unsafe { WSAPoll(&mut asked, 1, wait.as_millis() as i32) != 0 }
}

fn spawn(name: &str, run: impl FnOnce() + Send + 'static) -> bool {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(run)
        .inspect_err(|error| log::error!("no thread for {name}: {error}"))
        .is_ok()
}

impl Lan {
    pub(crate) fn start(
        core: Arc<Core>,
        me: String,
        at: SocketAddr,
        peers: &[PeerEntry],
        card: Option<Card>,
        on_near: OnNear,
    ) -> io::Result<Lan> {
        let listener = listen(at)?;
        let port = listener.local_addr()?.port();
        let inner =
            Arc::new(Inner { core, me, table: Mutex::default(), changed: Condvar::new(), on_near });
        let accepting = inner.clone();
        spawn("lan-listen", move || accepting.accept(&listener));
        for peer in peers {
            inner.connect_to(format!("peer:{}", peer.at), vec![peer.clone()]);
        }
        let mut lan = Lan { inner, port, card, discovery: None };
        lan.discover();
        Ok(lan)
    }

    /// Looks for devices, and lets them find this one.
    pub(crate) fn discover(&mut self) {
        let Some(card) = self.card.as_ref().filter(|_| self.discovery.is_none()) else { return };
        // Without it, configured devices still work.
        self.discovery = Discovery::start(&self.inner.me, card, self.port, self.inner.clone())
            .inspect_err(|e| log::warn!("devices on this network cannot be found: {e}"))
            .ok();
    }

    /// The devices nearby that run hopdesk, linked or not.
    pub(crate) fn found(&self) -> Vec<Found> {
        lock(&self.inner.table).found()
    }

    /// What a change of network is about, to be used without holding this.
    pub(crate) fn parts(&mut self) -> (Arc<Inner>, Option<Discovery>) {
        (self.inner.clone(), self.discovery.take())
    }

    pub(crate) fn port(&self) -> u16 {
        self.port
    }

    /// Queues one body for the stream `peer` proved. Never waits; a body with
    /// nowhere to go is offered again by the engine.
    pub(crate) fn send(&self, peer: &str, body: &[u8]) {
        let table = lock(&self.inner.table);
        let Some(row) = table.by_peer.get(peer).and_then(|id| table.rows.get(id)) else {
            return;
        };
        let Ok(framed) = frame(body) else {
            log::error!("a body of {} bytes cannot be framed", body.len());
            return;
        };
        let queued = row.flow.queued.load(Ordering::Relaxed);
        if row.flow.writing.load(Ordering::Relaxed)
            && queued > 0
            && queued + framed.len() > MAX_QUEUED
        {
            log::warn!("{} is not taking what it has; a body waits", short(peer));
            return;
        }
        row.flow.queued.fetch_add(framed.len(), Ordering::Relaxed);
        let _ = row.queue.send(framed);
    }

    /// `peer` was last heard at `heard`, and nothing got through since. A
    /// stream from before that is dead too, or takes many seconds to notice
    /// that the network is back. One opened since then works.
    pub(crate) fn silent(&self, peer: &str, heard: Instant) {
        let table = lock(&self.inner.table);
        let id = table.by_peer.get(peer).copied();
        let id = id.filter(|id| table.rows.get(id).is_some_and(|row| row.since <= heard));
        drop(table);
        if let Some(id) = id {
            self.inner.end(id, "nothing came from it");
        }
    }

    pub(crate) fn stop(self) {
        if let Some(discovery) = self.discovery {
            discovery.stop();
        }
        let ids: Vec<u64> = {
            let mut table = lock(&self.inner.table);
            table.stopped = true;
            table.connectors.clear();
            table.rows.keys().copied().collect()
        };
        self.inner.changed.notify_all();
        for id in ids {
            self.inner.end(id, "stopping");
        }
        // The listener wakes only for a connection.
        for ip in [IpAddr::V4(Ipv4Addr::LOCALHOST), Ipv6Addr::LOCALHOST.into()] {
            let _ = TcpStream::connect_timeout(
                &SocketAddr::new(ip, self.port),
                Duration::from_millis(200),
            );
        }
    }
}

impl Inner {
    /// This computer now has the addresses `held`. Streams from another one
    /// are dead, and the rest go on. Devices that no stream reaches are tried
    /// at once, by new threads: the old ones may be waiting for an answer to
    /// an address that is gone.
    pub(crate) fn moved(self: &Arc<Self>, held: &BTreeSet<IpAddr>) {
        let gone: Vec<u64> = {
            let table = lock(&self.table);
            let gone = table.rows.iter().filter(|(_, row)| !held.contains(&row.local.ip()));
            gone.map(|(id, _)| *id).collect()
        };
        for id in gone {
            self.end(id, "its address is gone");
        }
        let mut table = lock(&self.table);
        if table.stopped {
            return;
        }
        let until = Instant::now() + FOUND_BEFORE;
        for key in table.connectors.keys().cloned().collect::<Vec<_>>() {
            let reached = table.reaches(&table.connectors[&key].entries);
            let run = table.number();
            let Some(connector) = table.connectors.get_mut(&key) else { continue };
            if key.starts_with(FOUND) {
                // Discovery takes a lost address of this computer for the end
                // of every device. One that ended would have closed its stream.
                connector.retired = false;
                connector.until.get_or_insert(until);
            }
            if !reached {
                connector.run = run;
                self.start(&mut table, key, run, true);
            }
        }
        self.changed.notify_all();
    }

    /// Notes what a device calls itself, by a record that proves it.
    pub(crate) fn named(&self, address: &str, name: &str, os: Option<Os>) {
        lock(&self.table).named(address, name, os);
    }

    fn stopped(&self) -> bool {
        lock(&self.table).stopped
    }

    fn accept(self: &Arc<Self>, listener: &TcpListener) {
        loop {
            let accepted = listener.accept();
            if self.stopped() {
                return;
            }
            match accepted {
                Ok((socket, remote)) => {
                    let inner = self.clone();
                    spawn("lan-in", move || {
                        inner.run(socket, canonical(remote), None, false);
                    });
                }
                Err(error) => {
                    log::debug!("a connection was not accepted: {error}");
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
    }

    /// Keeps a connector running toward `key`. A running one uses the new
    /// entries on its next attempt.
    pub(crate) fn connect_to(self: &Arc<Self>, key: String, entries: Vec<PeerEntry>) {
        if entries.first().is_none_or(|e| e.expected.as_ref() == Some(&self.me)) {
            return;
        }
        let mut table = lock(&self.table);
        if table.stopped {
            return;
        }
        if let Some(connector) = table.connectors.get_mut(&key) {
            (connector.entries, connector.retired, connector.until) = (entries, false, None);
            return;
        }
        if key.starts_with(FOUND) && !table.make_room() {
            return;
        }
        let run = table.number();
        let connector = Connector { entries, retired: false, until: None, run, waits: None };
        table.connectors.insert(key.clone(), connector);
        self.start(&mut table, key, run, false);
        drop(table);
        // The thread of one that made room ends now, not after its pause.
        self.changed.notify_all();
    }

    /// Starts a thread for the connector at `key`, or lets it wait for one.
    fn start(self: &Arc<Self>, table: &mut Table, key: String, run: u64, hurry: bool) {
        if !table.may_start(&key, hurry) {
            return;
        }
        let found = key.starts_with(FOUND);
        let inner = self.clone();
        let started = spawn("lan-out", move || {
            let mut next = Some((key, run, hurry));
            while let Some((key, run, hurry)) = next {
                inner.keep_connected(&key, run, hurry);
                next = if found { lock(&inner.table).take_up() } else { None };
            }
        });
        if found && !started {
            table.threads -= 1;
        }
    }

    pub(crate) fn retire(&self, key: &str) {
        if let Some(connector) = lock(&self.table).connectors.get_mut(key) {
            connector.retired = true;
        }
        self.changed.notify_all();
    }

    fn keep_connected(self: &Arc<Self>, key: &str, run: u64, hurry: bool) {
        let mut delay = RETRY_FIRST;
        let mut refusals = 0u32;
        let mut reached: Option<String> = None;
        let mut eager = hurry.then(|| Instant::now() + EAGER);
        loop {
            // Wait while the device is reached another way.
            let entries = {
                let mut table = lock(&self.table);
                loop {
                    let Some(connector) = table.connectors.get(key).filter(|c| c.run == run) else {
                        return;
                    };
                    if connector.retired || connector.until.is_some_and(|at| at <= Instant::now()) {
                        table.connectors.remove(key);
                        return;
                    }
                    let entries = connector.entries.clone();
                    let who = reached
                        .as_ref()
                        .or_else(|| entries.first().and_then(|e| e.expected.as_ref()));
                    if !who.is_some_and(|peer| table.by_peer.contains_key(peer)) {
                        break entries;
                    }
                    table = self.changed.wait(table).unwrap_or_else(PoisonError::into_inner);
                }
            };
            let is_eager = eager.is_some_and(|until| Instant::now() < until);
            let timeout = match entries.len() {
                _ if is_eager => EAGER_TIMEOUT,
                0 | 1 => CONNECT_TIMEOUT,
                _ => CONNECT_TIMEOUT_EACH,
            };
            let opened = entries.iter().find_map(|entry| {
                TcpStream::connect_timeout(&entry.at, timeout).ok().map(|socket| (socket, entry))
            });
            let mut wait = delay;
            let mut worked = false;
            if let Some((socket, entry)) = opened {
                let done = self.run(socket, entry.at, entry.expected.clone(), true);
                reached = done.learned.or(reached);
                refusals = if done.refused { refusals + 1 } else { 0 };
                worked = done.announced;
                if refusals > 0 {
                    wait = wait.max(RETRY_FIRST * 2u32.pow(refusals.min(10)));
                }
            }
            if worked {
                (wait, delay) = (EAGER_WAIT, RETRY_FIRST);
                eager = Some(Instant::now() + EAGER);
            } else if is_eager && refusals == 0 {
                wait = EAGER_WAIT;
            } else {
                delay = (delay * 2).min(RETRY_LONGEST);
            }
            self.pause(key, run, wait.min(REFUSED_LONGEST));
        }
    }

    /// Sleeps, unless this connector is dropped meanwhile.
    fn pause(&self, key: &str, run: u64, wait: Duration) {
        let until = Instant::now() + wait;
        let mut table = lock(&self.table);
        while table.connectors.get(key).is_some_and(|c| c.run == run) {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            table =
                self.changed.wait_timeout(table, left).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// Owns one stream from open to close.
    fn run(
        self: &Arc<Self>,
        socket: TcpStream,
        remote: SocketAddr,
        expected: Option<String>,
        outbound: bool,
    ) -> Done {
        let mut done = Done::default();
        tune(&socket);
        let (queue, waiting) = mpsc::channel();
        let flow = Arc::new(Flow::default());
        let id = {
            let (Ok(clone), Ok(local)) = (socket.try_clone(), socket.local_addr()) else {
                return done;
            };
            let mut table = lock(&self.table);
            let from_host = |row: &&Row| !row.outbound && row.remote.ip() == remote.ip();
            if table.stopped
                || table.rows.len() >= MAX_STREAMS
                || (!outbound
                    && table.rows.values().filter(from_host).count() >= MAX_STREAMS_PER_HOST)
            {
                return done;
            }
            let id = table.number();
            table.rows.insert(
                id,
                Row {
                    socket: clone,
                    local: canonical(local),
                    remote,
                    outbound,
                    peer: None,
                    since: Instant::now(),
                    queue,
                    flow: flow.clone(),
                },
            );
            id
        };
        let reason = self.talk(id, &socket, expected, waiting, flow, &mut done);
        self.end(id, &reason);
        done
    }

    fn talk(
        self: &Arc<Self>,
        id: u64,
        socket: &TcpStream,
        expected: Option<String>,
        waiting: Receiver<Vec<u8>>,
        flow: Arc<Flow>,
        done: &mut Done,
    ) -> String {
        // Ours first, without waiting for theirs, and one deadline for both.
        let deadline = Instant::now() + PREAMBLE_TIMEOUT;
        let Some(preamble) = self.core.proof(&[]).and_then(|p| frame(&p).ok()) else {
            return "no proof of this device's address".into();
        };
        let _ = socket.set_write_timeout(Some(PREAMBLE_TIMEOUT));
        let (mut reader, writer) = match (socket.try_clone(), socket.try_clone()) {
            (Ok(r), Ok(w)) => (r, w),
            _ => return "no more sockets".into(),
        };
        if let Err(error) = (&*socket).write_all(&preamble) {
            return format!("the preamble was not sent: {error}");
        }
        let _ = socket.set_write_timeout(Some(WRITE_TIMEOUT));
        let inner = self.clone();
        spawn("lan-write", move || {
            if let Err(error) = write(writer, &waiting, &flow) {
                inner.end(id, &format!("write failed: {error}"));
            }
        });

        let mut frames = PeerStreamReader::new(Box::new(|bytes| {
            verify_identity_assertion(bytes).ok().map(|a| a.to_string())
        }));
        if let Some(address) = expected {
            frames = frames.expecting(address);
        }
        let mut buffer = vec![0; 64 * 1024];
        loop {
            if !done.announced {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() || socket.set_read_timeout(Some(left)).is_err() {
                    return "no preamble in time".into();
                }
            }
            #[cfg(windows)]
            while done.announced && !readable(socket, LOOK_EVERY) {
                if !lock(&self.table).rows.contains_key(&id) {
                    return "it was ended".into();
                }
            }
            let read = match reader.read(&mut buffer) {
                Ok(0) => return "the peer closed it".into(),
                Ok(read) => read,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(error) => return format!("read failed: {error}"),
            };
            for event in frames.feed(&buffer[..read]) {
                match event {
                    StreamEvent::Announced(peer) => {
                        done.learned = Some(peer.clone());
                        done.refused = peer == self.me;
                        if done.refused || !self.announce(id, &peer) {
                            return "not the stream to keep".into();
                        }
                        done.announced = true;
                        let _ = socket.set_read_timeout(None);
                    }
                    StreamEvent::Message { from, body } => {
                        // A newer stream may have taken over while this waited.
                        if lock(&self.table).by_peer.get(&from) != Some(&id) {
                            return "superseded".into();
                        }
                        self.core.received(&from, body);
                    }
                    StreamEvent::Closed(reason) => {
                        done.refused = !done.announced;
                        return reason.to_string();
                    }
                }
            }
        }
    }

    /// Makes stream `id` the one for `peer`, unless another is to be kept.
    fn announce(&self, id: u64, peer: &str) -> bool {
        let mut table = lock(&self.table);
        let Some(outbound) = table.rows.get(&id).map(|row| row.outbound) else {
            return false;
        };
        let older = table.by_peer.get(peer).copied();
        if older.is_some() && outbound != (self.me.as_str() < peer) {
            return false;
        }
        if let Some(row) = older.and_then(|older| table.rows.remove(&older)) {
            let _ = row.socket.shutdown(Shutdown::Both);
        }
        if let Some(row) = table.rows.get_mut(&id) {
            row.peer = Some(peer.to_owned());
            row.since = Instant::now();
        }
        table.by_peer.insert(peer.to_owned(), id);
        if older.is_none() {
            log::info!("{} is nearby", short(peer));
            self.core.stream_up(peer);
        }
        (self.on_near)(table.near());
        self.changed.notify_all();
        true
    }

    /// Closes a stream and reports its peer lost if it was the announced one.
    fn end(&self, id: u64, reason: &str) {
        let mut table = lock(&self.table);
        let Some(row) = table.rows.remove(&id) else {
            return;
        };
        let _ = row.socket.shutdown(Shutdown::Both);
        match row.peer {
            Some(peer) if table.by_peer.get(&peer) == Some(&id) => {
                log::info!("{} is no longer nearby: {reason}", short(&peer));
                table.by_peer.remove(&peer);
                self.core.stream_down(&peer);
                (self.on_near)(table.near());
                self.changed.notify_all();
            }
            _ => log::debug!("a stream with {} ended: {reason}", row.remote),
        }
    }
}

/// How one stream went, for whoever opened it.
#[derive(Default)]
struct Done {
    learned: Option<String>,
    announced: bool,
    /// It could not prove the address, which will not change by asking again.
    refused: bool,
}

/// The deadline is on each partial write, so a slow peer that keeps taking
/// bytes is never cut off.
fn write(mut socket: TcpStream, waiting: &Receiver<Vec<u8>>, flow: &Flow) -> io::Result<()> {
    while let Ok(framed) = waiting.recv() {
        flow.writing.store(true, Ordering::Relaxed);
        let sent = socket.write_all(&framed);
        flow.writing.store(false, Ordering::Relaxed);
        flow.queued.fetch_sub(framed.len(), Ordering::Relaxed);
        sent?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_names_do_not_push_out_a_device_that_is_here_or_just_came() {
        let mut table = Table::default();
        table.named("off1here", "Mac", None);
        table.by_peer.insert("off1here".into(), 1);
        for n in 0..1000 {
            table.named(&format!("off1x{n}"), "Mac", None);
        }
        table.named("off1new", "PC", Some(Os::Windows));
        for n in 1000..1100 {
            table.named(&format!("off1x{n}"), "Mac", None);
        }
        assert_eq!(table.names.len(), MAX_NAMED);
        assert!(table.names.contains_key("off1here") && table.names.contains_key("off1new"));
    }

    #[test]
    fn many_records_do_not_push_out_a_device_that_is_here_or_named_by_the_user() {
        let mut table = Table::default();
        table.by_peer.insert("off1here".into(), 1);
        let mut add = |key: String, peer: &str| {
            let at = SocketAddr::from((Ipv4Addr::LOCALHOST, 9));
            let entries = vec![PeerEntry { at, expected: Some(peer.to_owned()) }];
            let room = !key.starts_with(FOUND) || table.make_room();
            let run = table.number();
            if room {
                let connector =
                    Connector { entries, retired: false, until: None, run, waits: None };
                table.connectors.insert(key, connector);
            }
        };
        add("peer:127.0.0.1:9".into(), "off1user");
        add(format!("{FOUND}here"), "off1here");
        for n in 0..1000 {
            add(format!("{FOUND}{n}"), &format!("off1x{n}"));
        }
        assert_eq!(table.connectors.len(), MAX_FOUND + 1);
        for kept in ["peer:127.0.0.1:9", "dns-sd:here", "dns-sd:999"] {
            assert!(table.connectors.contains_key(kept), "{kept}");
        }
        assert!(!table.connectors.contains_key("dns-sd:0"));
    }

    #[test]
    fn many_records_start_only_so_many_threads() {
        let mut table = Table::default();
        let mut started = 0;
        let mut add = |table: &mut Table, key: String| {
            assert!(!key.starts_with(FOUND) || table.make_room());
            let run = table.number();
            let connector =
                Connector { entries: vec![], retired: false, until: None, run, waits: None };
            table.connectors.insert(key.clone(), connector);
            started += usize::from(table.may_start(&key, false));
        };
        // None of these threads ends: each still tries an address.
        for n in 0..1000 {
            add(&mut table, format!("{FOUND}{n}"));
        }
        add(&mut table, "peer:127.0.0.1:9".into());
        assert_eq!((started, table.threads), (MAX_FOUND + 1, MAX_FOUND));

        // Those that end take up what waits, each once and the newest first.
        let mut taken = Vec::new();
        while let Some((key, run, hurry)) = table.take_up() {
            assert_eq!((table.connectors[&key].run, hurry), (run, false));
            taken.push(key);
        }
        assert_eq!((taken.len(), table.threads), (MAX_FOUND, MAX_FOUND - 1));
        assert_eq!((&*taken[0], &*taken[MAX_FOUND - 1]), ("dns-sd:999", "dns-sd:744"));
        for _ in 1..MAX_FOUND {
            assert_eq!(table.take_up(), None);
        }
        assert_eq!(table.threads, 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_chosen_port_can_be_used_again_at_once() {
        let any = SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0));
        let first = listen(any).unwrap();
        let port = first.local_addr().unwrap().port();
        let mut there = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        let (here, _) = first.accept().unwrap();
        // The side that closes first is the one that keeps the port a while.
        drop(here);
        assert_eq!(there.read(&mut [0]).unwrap(), 0);
        drop((there, first));
        listen(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port))).unwrap();
    }
}
