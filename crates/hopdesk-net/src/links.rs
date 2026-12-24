//! One real-time link to each linked device, kept up.
//!
//! A link that ends does not come back, so this opens a new one, waiting
//! longer after each failure. The device with the lower address opens and the
//! other accepts, so the two never open toward each other.
//!
//! Everything here runs on the thread that owns it and nothing waits: the
//! engine is asked through [`Signaller`], and answers arrive as signals.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::io::{self, ErrorKind};
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use hopdesk_core::wire::Frame;
use mio::net::UdpSocket;
use mio::{Interest, Registry, Token};
use offline_protocol::realtime::{
    new_link_id, RealtimeBody, RealtimeDescription as Described, RealtimeSignal,
};
use offline_protocol_webrtc_direct::realtime::{
    RealtimeDescription, RealtimeEnd, RealtimeEvent, RealtimeLink, RealtimeRole,
};
use socket2::SockRef;

use crate::lan::Near;
use crate::node::Signaller;
use crate::short;

/// How long this device waits for an answer to an offer.
const ANSWER_WAIT: Duration = Duration::from_secs(10);
const RETRY: [Duration; 5] = [
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
];
/// When there is no address to open from; a change of network wakes it sooner.
const NO_ADDRESS_WAIT: Duration = Duration::from_secs(1);
/// An open link carries something each quarter of a second, if only a sign of
/// life. The link itself waits three seconds before it gives up.
const QUIET: Duration = Duration::from_secs(1);
const MAX_LINKS: usize = 16;
/// Kept until the answer comes. Anyone on the network may send here.
const MAX_EARLY: usize = 8;
const MAX_EARLY_BYTES: usize = 1500;
const RECEIVE_BUFFER: usize = 256 * 1024;

#[derive(Debug, PartialEq)]
pub enum LinkEvent {
    Up(String),
    Down(String, &'static str),
    /// Nothing came from the peer for a while. The link may yet recover.
    Quiet(String),
    Frame(String, Frame),
}

struct Link {
    peer: String,
    id: String,
    link: RealtimeLink,
    socket: UdpSocket,
    /// This device opened it.
    ours: bool,
    /// Set while the peer has not answered this device's offer.
    offered_at: Option<Instant>,
    /// What came before the answer, for the link to read after it.
    early: Vec<(SocketAddr, Vec<u8>)>,
    /// Why it ended, when this side knows better than the link does.
    reason: Option<&'static str>,
    due: Option<Instant>,
    /// Where the peer is, once it said so, and when it was last heard.
    theirs: Option<SocketAddr>,
    heard: Instant,
    quiet: bool,
    /// For tests: sends nothing more.
    muted: bool,
}

impl Link {
    fn connect(&mut self, description: &Described) -> bool {
        let Some(theirs) = read(description) else {
            return false;
        };
        let at = SocketAddr::new(theirs.host, theirs.port);
        self.theirs = Some(at);
        urgent(&self.socket, at);
        let connected = self.link.connect(&theirs, Instant::now()).is_ok();
        for (source, bytes) in std::mem::take(&mut self.early) {
            // From elsewhere, or not signed with what the offer said, the
            // link ignores it.
            self.link.handle_datagram(Instant::now(), source, &bytes);
        }
        connected
    }
}

#[derive(Default)]
struct Retry {
    failures: usize,
    at: Option<Instant>,
}

pub struct Links {
    me: String,
    registry: Registry,
    signals: Signaller,
    first_token: usize,
    next_token: usize,
    linked: BTreeSet<String>,
    nearby: HashMap<String, Near>,
    links: BTreeMap<Token, Link>,
    up: BTreeMap<String, Token>,
    retry: HashMap<String, Retry>,
    events: VecDeque<LinkEvent>,
    buffer: Box<[u8]>,
}

/// This device's address on the network it shares with the peer.
fn local_ip(near: Option<&Near>) -> Option<SocketAddr> {
    let usable = |at: &SocketAddr| is_local(at.ip());
    if let Some(near) = near {
        if usable(&near.local) {
            return Some(near.local);
        }
    }
    // Connecting a UDP socket sends nothing; it only asks the routing table.
    let toward = near.map(|n| n.remote).into_iter();
    toward
        .chain([SocketAddr::from(([192, 0, 2, 1], 9))])
        .filter_map(|target| {
            let any: IpAddr = if target.is_ipv4() {
                std::net::Ipv4Addr::UNSPECIFIED.into()
            } else {
                std::net::Ipv6Addr::UNSPECIFIED.into()
            };
            let probe = std::net::UdpSocket::bind((any, 0)).ok()?;
            probe.connect(target).ok()?;
            probe.local_addr().ok()
        })
        .find(usable)
}

fn bind(near: Option<&Near>) -> io::Result<(UdpSocket, SocketAddr)> {
    let mut at = local_ip(near)
        .ok_or_else(|| io::Error::new(ErrorKind::AddrNotAvailable, "no private address"))?;
    at.set_port(0);
    let socket = std::net::UdpSocket::bind(at)?;
    socket.set_nonblocking(true)?;
    let _ = SockRef::from(&socket).set_recv_buffer_size(RECEIVE_BUFFER);
    let at = socket.local_addr()?;
    Ok((UdpSocket::from_std(socket), at))
}

/// Asks the network to treat input to `toward` as it treats a voice call. On
/// Wi-Fi that is a shorter wait for the air. Best effort.
#[cfg(target_vendor = "apple")]
fn urgent(socket: &UdpSocket, _toward: SocketAddr) {
    use std::os::fd::AsRawFd;
    // sys/socket.h: SO_NET_SERVICE_TYPE, NET_SERVICE_TYPE_VO
    const SO_NET_SERVICE_TYPE: libc::c_int = 0x1116;
    let voice: libc::c_int = 4;
    // SAFETY: the option takes one int, which outlives the call.
    unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            SO_NET_SERVICE_TYPE,
            (&raw const voice).cast(),
            size_of::<libc::c_int>() as libc::socklen_t,
        );
    }
}

#[cfg(windows)]
fn urgent(socket: &UdpSocket, toward: SocketAddr) {
    use std::os::windows::io::AsRawSocket;
    use std::sync::OnceLock;
    use windows_sys::Win32::NetworkManagement::QoS::{
        QOSAddSocketToFlow, QOSCreateHandle, QOSTrafficTypeVoice, QOS_NON_ADAPTIVE_FLOW,
        QOS_VERSION,
    };
    static HANDLE: OnceLock<usize> = OnceLock::new();
    let handle = *HANDLE.get_or_init(|| {
        let version = QOS_VERSION { MajorVersion: 1, MinorVersion: 0 };
        let mut handle = std::ptr::null_mut();
        // SAFETY: both pointers are to live locals.
        if unsafe { QOSCreateHandle(&version, &mut handle) } == 0 {
            return 0;
        }
        handle as usize
    });
    if handle == 0 {
        return;
    }
    let toward = socket2::SockAddr::from(toward);
    let mut flow = 0;
    // SAFETY: the socket and the address outlive the call. Closing the socket
    // ends the flow.
    unsafe {
        QOSAddSocketToFlow(
            handle as _,
            socket.as_raw_socket() as _,
            toward.as_ptr().cast(),
            QOSTrafficTypeVoice,
            QOS_NON_ADAPTIVE_FLOW,
            &mut flow,
        );
    }
}

#[cfg(not(any(target_vendor = "apple", windows)))]
fn urgent(socket: &UdpSocket, toward: SocketAddr) {
    const EXPEDITED: u32 = 0xb8;
    let socket = SockRef::from(socket);
    let _ = if toward.is_ipv4() {
        socket.set_tos_v4(EXPEDITED)
    } else {
        socket.set_tclass_v6(EXPEDITED)
    };
}

/// Whether the link accepts an address: this network's, and not loopback.
fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_unique_local() || ip.is_unicast_link_local(),
    }
}

/// Whether two addresses are one. A device cannot say which of our interfaces
/// it is on, but what comes from an IPv6 link-local address says so.
fn same_place(a: SocketAddr, b: SocketAddr) -> bool {
    a.ip() == b.ip() && a.port() == b.port()
}

fn describe(description: &RealtimeDescription) -> Described {
    Described {
        host: description.host.to_string(),
        port: description.port,
        certhash: description.certhash.iter().map(|byte| format!("{byte:02x}")).collect(),
        ufrag: description.ufrag.clone(),
        password: description.password.clone(),
    }
}

/// `None` unless the address and the hash parse. The link checks the rest.
fn read(description: &Described) -> Option<RealtimeDescription> {
    let hex = description.certhash.as_bytes();
    if hex.len() != 64 || !hex.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let mut certhash = [0; 32];
    for (byte, pair) in certhash.iter_mut().zip(hex.as_chunks::<2>().0) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(RealtimeDescription {
        host: description.host.parse().ok()?,
        port: description.port,
        certhash,
        ufrag: description.ufrag.clone(),
        password: description.password.clone(),
    })
}

impl Links {
    /// Uses tokens from `first_token` up on `registry`.
    pub fn new(
        me: impl Into<String>,
        registry: Registry,
        first_token: usize,
        signals: Signaller,
    ) -> Links {
        Links {
            me: me.into(),
            registry,
            signals,
            first_token,
            next_token: first_token,
            linked: BTreeSet::new(),
            nearby: HashMap::new(),
            links: BTreeMap::new(),
            up: BTreeMap::new(),
            retry: HashMap::new(),
            events: VecDeque::new(),
            buffer: vec![0; 64 * 1024].into(),
        }
    }

    // -- what the owner asks ---------------------------------------------------

    pub fn up(&self) -> Vec<String> {
        self.up.keys().cloned().collect()
    }

    pub fn is_up(&self, peer: &str) -> bool {
        self.up.contains_key(peer)
    }

    /// Whether it is connected and was heard just now.
    pub fn is_heard(&self, peer: &str) -> bool {
        let link = self.up.get(peer).and_then(|token| self.links.get(token));
        link.is_some_and(|link| !link.quiet)
    }

    pub fn is_nearby(&self, peer: &str) -> bool {
        self.nearby.contains_key(peer)
    }

    pub fn poll_event(&mut self) -> Option<LinkEvent> {
        self.events.pop_front()
    }

    /// When [`tick`](Self::tick) has something to do.
    pub fn next_timeout(&self) -> Option<Instant> {
        let links =
            self.links.values().flat_map(|l| [l.due, l.offered_at.map(|at| at + ANSWER_WAIT)]);
        let quiet = self.up.values().filter_map(|token| self.links.get(token));
        let quiet = quiet.filter(|l| !l.quiet).map(|l| l.heard + QUIET);
        let opens = self.wanted().map(|peer| self.retry.get(peer).and_then(|r| r.at));
        // A peer never tried is due already.
        links.flatten().chain(quiet).chain(opens.map(|at| at.unwrap_or_else(Instant::now))).min()
    }

    // -- sending ---------------------------------------------------------------

    pub fn reliable(&mut self, peer: &str, frame: &Frame) {
        self.send(peer, frame, |link, now, bytes| link.send_reliable(now, bytes));
    }

    pub fn latest(&mut self, peer: &str, key: u8, frame: &Frame) {
        self.send(peer, frame, |link, now, bytes| link.send_latest(now, key, bytes));
    }

    fn send<E: std::fmt::Display>(
        &mut self,
        peer: &str,
        frame: &Frame,
        act: impl FnOnce(&mut RealtimeLink, Instant, &[u8]) -> Result<(), E>,
    ) {
        let Some(&token) = self.up.get(peer) else {
            return;
        };
        let Some(link) = self.links.get_mut(&token) else {
            return;
        };
        let refused = match frame.encode() {
            Some(bytes) => act(&mut link.link, Instant::now(), &bytes).err().map(|e| e.to_string()),
            None => Some("it does not fit".to_owned()),
        };
        if let Some(why) = refused {
            // A full queue or a dead link: either way keys may be missing, and
            // only a link that ends makes the peer let go of them.
            log::warn!("the link to {} refused a frame: {why}", short(peer));
            link.link.close();
        }
        self.pump(token);
    }

    // -- what the owner tells --------------------------------------------------

    /// The other devices linked to this one now.
    pub fn set_linked(&mut self, linked: BTreeSet<String>) {
        self.linked = linked;
        let gone: Vec<Token> = self
            .links
            .iter()
            .filter(|(_, l)| !self.linked.contains(&l.peer))
            .map(|(token, _)| *token)
            .collect();
        for token in gone {
            self.close(token, "unlinked");
        }
        self.retry.retain(|peer, _| self.linked.contains(peer));
    }

    pub fn set_nearby(&mut self, nearby: Vec<Near>) {
        let nearby = nearby.into_iter().map(|n| (n.peer.clone(), n)).collect();
        let before = std::mem::replace(&mut self.nearby, nearby);
        // One that left and came back is tried at once, also when an offer
        // from before it left failed only since.
        self.retry.retain(|peer, _| before.contains_key(peer) && self.nearby.contains_key(peer));
    }

    /// Makes every open link go quiet without a goodbye, as when Wi-Fi drops.
    #[doc(hidden)]
    pub fn mute(&mut self) {
        self.links.values_mut().for_each(|link| link.muted = true);
    }

    /// After a change of network, which left this computer the addresses
    /// `held`: ends the links from another one, and lets the rest go on.
    pub fn end_gone(&mut self, held: &BTreeSet<IpAddr>) {
        let gone = |link: &Link| !held.contains(&link.link.description().host);
        let gone = self.links.iter().filter(|(_, link)| gone(link));
        for token in gone.map(|(token, _)| *token).collect::<Vec<_>>() {
            self.close(token, "its address is gone");
        }
        self.retry.clear();
    }

    /// Ends every link now, as after sleep.
    pub fn end_all(&mut self) {
        for token in self.links.keys().copied().collect::<Vec<_>>() {
            self.close(token, "closed");
        }
        self.retry.clear();
    }

    pub fn on_signal(&mut self, signal: RealtimeSignal) {
        match signal {
            RealtimeSignal::Frame { peer, link, body } => match body {
                RealtimeBody::Offer(description) => self.on_offer(&peer, link, &description),
                RealtimeBody::Answer(description) => self.on_answer(&peer, &link, &description),
                RealtimeBody::Close => {
                    if let Some(token) = self.find(&peer, &link) {
                        self.fail(token, "declined");
                    }
                }
            },
            RealtimeSignal::Blocked { peer } => {
                let theirs = self.links.iter().filter(|(_, l)| l.peer == peer);
                for token in theirs.map(|(t, _)| *t).collect::<Vec<_>>() {
                    self.fail(token, "blocked");
                }
            }
        }
    }

    /// The engine could not carry the signal for this link, so nobody knows
    /// of it.
    pub fn on_signal_failed(&mut self, id: &str) {
        let found = self.links.iter().find(|(_, l)| l.id == id);
        if let Some((token, link)) = found {
            if !link.link.is_open() {
                let token = *token;
                self.fail(token, "unreachable");
            }
        }
    }

    pub fn on_readable(&mut self, token: Token) {
        loop {
            let Some(link) = self.links.get_mut(&token) else {
                return;
            };
            match link.socket.recv_from(&mut self.buffer) {
                Ok((size, source)) => {
                    if link.theirs.is_some_and(|theirs| same_place(theirs, source)) {
                        link.heard = Instant::now();
                        link.quiet = false;
                    }
                    // The peer starts before its answer is here. Dropped, its
                    // first packets are sent again only after a while.
                    if link.offered_at.is_some() {
                        if link.early.len() < MAX_EARLY && size <= MAX_EARLY_BYTES {
                            link.early.push((source, self.buffer[..size].to_vec()));
                        }
                        continue;
                    }
                    link.link.handle_datagram(Instant::now(), source, &self.buffer[..size]);
                    self.pump(token);
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => return,
                // Windows reports a port that closed on the other side here.
                Err(e)
                    if matches!(e.kind(), ErrorKind::ConnectionReset | ErrorKind::Interrupted) => {}
                Err(error) => {
                    log::debug!("a link's socket failed: {error}");
                    return;
                }
            }
        }
    }

    pub fn tick(&mut self, now: Instant) {
        for token in self.links.keys().copied().collect::<Vec<_>>() {
            let Some(link) = self.links.get_mut(&token) else {
                continue;
            };
            if link.offered_at.is_some_and(|at| now >= at + ANSWER_WAIT) {
                self.close(token, "no answer");
            } else if link.due.is_some_and(|due| now >= due) {
                link.link.handle_timeout(now);
                self.pump(token);
            }
        }
        for (peer, token) in &self.up {
            let Some(link) = self.links.get_mut(token) else { continue };
            if !link.quiet && now >= link.heard + QUIET {
                link.quiet = true;
                log::info!("nothing comes from {}", short(peer));
                self.events.push_back(LinkEvent::Quiet(peer.clone()));
            }
        }
        let due: Vec<String> = self
            .wanted()
            .filter(|peer| {
                let at = self.retry.get(*peer).and_then(|r| r.at);
                at.is_none_or(|at| now >= at)
            })
            .cloned()
            .collect();
        for peer in due {
            self.open(&peer, now);
        }
    }

    // -- inside ----------------------------------------------------------------

    /// The devices this one should have a link to and does not.
    fn wanted(&self) -> impl Iterator<Item = &String> {
        self.linked.iter().filter(|peer| {
            self.me < **peer
                && self.nearby.contains_key(*peer)
                && !self.up.contains_key(*peer)
                && !self.links.values().any(|l| l.ours && l.peer == **peer)
        })
    }

    fn find(&self, peer: &str, id: &str) -> Option<Token> {
        let mut links = self.links.iter();
        links.find(|(_, l)| l.id == id && l.peer == peer).map(|(token, _)| *token)
    }

    fn make(&mut self, peer: &str, role: RealtimeRole, id: String) -> io::Result<Token> {
        if self.links.len() >= MAX_LINKS {
            return Err(io::Error::other("too many links"));
        }
        let now = Instant::now();
        let (mut socket, at) = bind(self.nearby.get(peer))?;
        let link = RealtimeLink::new(at, role, now).map_err(io::Error::other)?;
        let token = Token(self.next_token);
        self.next_token = self.next_token.checked_add(1).unwrap_or(self.first_token);
        self.registry.register(&mut socket, token, Interest::READABLE)?;
        let ours = role == RealtimeRole::Offerer;
        self.links.insert(
            token,
            Link {
                peer: peer.to_owned(),
                id,
                link,
                socket,
                ours,
                offered_at: ours.then_some(now),
                early: Vec::new(),
                reason: None,
                due: None,
                theirs: None,
                heard: now,
                quiet: false,
                muted: false,
            },
        );
        Ok(token)
    }

    fn open(&mut self, peer: &str, now: Instant) {
        match self.make(peer, RealtimeRole::Offerer, new_link_id()) {
            Ok(token) => {
                let link = &self.links[&token];
                let offer = RealtimeBody::Offer(describe(link.link.description()));
                self.signals.send(peer, &link.id, offer);
                log::debug!("offered a link to {}", short(peer));
            }
            Err(error) => {
                log::debug!("no link to {} yet: {error}", short(peer));
                self.retry.entry(peer.to_owned()).or_default().at = Some(now + NO_ADDRESS_WAIT);
            }
        }
    }

    fn on_offer(&mut self, peer: &str, id: String, description: &Described) {
        // Being nearby, or having a session, is not permission.
        if !self.linked.contains(peer) {
            log::info!("declined a link from {}, which is not linked", short(peer));
            self.signals.send(peer, &id, RealtimeBody::Close);
            return;
        }
        if self.links.values().any(|l| l.id == id) {
            return;
        }
        // A new offer means the peer gave up on the ones before it.
        let stale: Vec<Token> = self
            .links
            .iter()
            .filter(|(_, l)| l.peer == peer && !l.ours && !l.link.is_open())
            .map(|(token, _)| *token)
            .collect();
        for token in stale {
            self.fail(token, "replaced");
        }
        let made = self.make(peer, RealtimeRole::Answerer, id.clone()).and_then(|token| {
            let link = self.links.get_mut(&token).expect("just made");
            if !link.connect(description) {
                self.fail(token, "failed");
                return Err(io::Error::other("the offer is malformed"));
            }
            Ok(token)
        });
        match made {
            Ok(token) => {
                let answer = RealtimeBody::Answer(describe(self.links[&token].link.description()));
                self.signals.send(peer, &id, answer);
                log::debug!("answered a link from {}", short(peer));
                self.pump(token);
            }
            Err(error) => {
                log::debug!("a link from {} was not taken: {error}", short(peer));
                self.signals.send(peer, &id, RealtimeBody::Close);
            }
        }
    }

    fn on_answer(&mut self, peer: &str, id: &str, description: &Described) {
        let Some(token) = self.find(peer, id) else {
            return;
        };
        let link = self.links.get_mut(&token).expect("just found");
        if link.offered_at.take().is_none() {
            return;
        }
        log::debug!("{} answered", short(peer));
        if link.connect(description) {
            self.pump(token);
        } else {
            self.fail(token, "failed");
        }
    }

    /// Ends a link and tells the peer.
    fn close(&mut self, token: Token, reason: &'static str) {
        if let Some(link) = self.links.get(&token) {
            // An open link tells the peer itself.
            if !link.link.is_open() {
                self.signals.send(&link.peer, &link.id, RealtimeBody::Close);
            }
        }
        self.fail(token, reason);
    }

    /// Ends a link the peer knows nothing of, or already ended.
    fn fail(&mut self, token: Token, reason: &'static str) {
        if let Some(link) = self.links.get_mut(&token) {
            link.reason.get_or_insert(reason);
            link.link.close();
            self.pump(token);
        }
        // A link that never connected may say nothing when it closes.
        self.remove(token, reason);
    }

    /// After anything that touched a link: send what it has to send, hear
    /// what it has to say, and note when it wants to be woken.
    fn pump(&mut self, token: Token) {
        loop {
            let Some(link) = self.links.get_mut(&token) else {
                return;
            };
            while let Some(datagram) = link.link.poll_transmit() {
                // A full socket drops it, as the network may; the link copes.
                if !link.muted {
                    let _ = link.socket.send_to(&datagram.bytes, datagram.destination);
                }
            }
            let Some(event) = link.link.poll_event() else {
                link.due = link.link.next_timeout();
                return;
            };
            match event {
                RealtimeEvent::Open => self.opened(token),
                RealtimeEvent::Latest { bytes, .. } | RealtimeEvent::Reliable { bytes } => {
                    if self.up.get(&link.peer) == Some(&token) {
                        if let Some(frame) = Frame::decode(&bytes) {
                            self.events.push_back(LinkEvent::Frame(link.peer.clone(), frame));
                        }
                    }
                }
                RealtimeEvent::Ended(end) => {
                    if end == RealtimeEnd::Lost && self.up.get(&link.peer) == Some(&token) {
                        // The next offer goes over the stream, so it has to work.
                        self.signals.silent(&link.peer, link.heard);
                    }
                    let reason = link.reason.unwrap_or(match end {
                        RealtimeEnd::Closed => "closed",
                        RealtimeEnd::Lost => "lost",
                        RealtimeEnd::Failed => "failed",
                    });
                    self.remove(token, reason);
                }
            }
        }
    }

    fn opened(&mut self, token: Token) {
        let peer = self.links[&token].peer.clone();
        if !self.linked.contains(&peer) {
            self.close(token, "unlinked");
            return;
        }
        if let Some(&old) = self.up.get(&peer) {
            self.close(old, "replaced");
        }
        log::info!("connected to {}", short(&peer));
        self.retry.remove(&peer);
        if let Some(link) = self.links.get_mut(&token) {
            link.heard = Instant::now();
        }
        self.up.insert(peer.clone(), token);
        self.events.push_back(LinkEvent::Up(peer));
    }

    fn remove(&mut self, token: Token, reason: &'static str) {
        let Some(mut link) = self.links.remove(&token) else {
            return;
        };
        while let Some(datagram) = link.link.poll_transmit() {
            if !link.muted {
                let _ = link.socket.send_to(&datagram.bytes, datagram.destination);
            }
        }
        let _ = self.registry.deregister(&mut link.socket);
        if self.up.get(&link.peer) == Some(&token) {
            self.up.remove(&link.peer);
            log::info!("the link to {} ended: {reason}", short(&link.peer));
            self.events.push_back(LinkEvent::Down(link.peer, reason));
        } else if link.ours && self.linked.contains(&link.peer) {
            log::debug!("no link to {}: {reason}", short(&link.peer));
            let retry = self.retry.entry(link.peer).or_default();
            retry.at = Some(Instant::now() + RETRY[retry.failures.min(RETRY.len() - 1)]);
            retry.failures += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddrV6;

    use super::*;

    #[test]
    fn a_link_local_address_is_the_same_on_whichever_interface_it_came() {
        let ip = "fe80::1".parse().unwrap();
        let said = SocketAddr::new(IpAddr::V6(ip), 5000);
        let came = |port| SocketAddr::V6(SocketAddrV6::new(ip, port, 0, 14));
        assert!(same_place(said, came(5000)));
        assert!(!same_place(said, came(5001)));
        assert!(!same_place(said, "[fe80::2%14]:5000".parse().unwrap()));
    }
}
