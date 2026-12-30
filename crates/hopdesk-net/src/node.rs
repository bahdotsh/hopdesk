//! The engine: identity, linked devices, and ordinary messages.
//!
//! The engine is one lock. The threads that take it are the worker here, one
//! per LAN stream, and whoever calls a method of [`Node`]. The input thread
//! never does.

use std::collections::BTreeSet;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use hopdesk_core::wire::Os;
use offline_protocol::realtime::{RealtimeBody, RealtimeInbox, RealtimeSignal};
use offline_protocol::{
    account_storage_namespace, Event as CoreEvent, FileStorePair, OfflineProtocol, OverflowPolicy,
    ProtocolConfig, SendMessageOptions, StaticStoreKey, MAX_DEVICE_NAME_BYTES,
};
use offline_protocol_core::MessagePriority;
use offline_protocol_transport::{Transport, TransportStatus, TransportType, WifiDirectTransport};
use serde_json::{json, Value};

use crate::discovery::sign;
use crate::lan::{Card, Found, Lan, Near, PeerEntry};
use crate::{lock, short};

const APP_LABEL: &str = "hopdesk";
const LINK_CODE_SECONDS: u32 = 600;
const PROCESS_EVERY: Duration = Duration::from_millis(100);
/// Why a code was not used, when leaving the others would let it be.
pub const LINKED_ALREADY: &str = "This device is already linked. To add another, make a code \
    on a computer that is linked and use it on the new device. Or let this one leave the others.";
/// What one message may carry, wrapping included.
pub const MAX_MESSAGE: usize = 256 * 1024;

/// The kind of message that a device may send before it is linked.
pub const MEET: &str = "meet";
const MAX_MEET: usize = 4 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub address: String,
    pub name: String,
    pub this_device: bool,
}

pub struct Settings {
    pub profile: String,
    pub root: PathBuf,
    /// Seals everything stored under `root`.
    pub key: [u8; 32],
    /// What the other devices call this one.
    pub name: String,
    pub os: Os,
    pub listen: SocketAddr,
    /// Devices to reach without discovery.
    pub peers: Vec<PeerEntry>,
    /// Whether to look for devices on the network, and be found.
    pub discovery: bool,
}

/// What the node tells its owner. Called on the node's own threads.
#[derive(Debug)]
pub enum Event {
    /// The set of linked devices, or one of their names, changed.
    Devices,
    Linked(String),
    Refused {
        peer: String,
        reason: String,
    },
    /// From a linked device, always.
    Message {
        peer: String,
        body: Value,
    },
    /// About linking with a device that was found, from any device nearby
    /// that is not linked yet.
    Meet {
        peer: String,
        body: Value,
    },
    /// The devices a stream reaches now, linked or not.
    Nearby(Vec<Near>),
    Signal(RealtimeSignal),
    /// The signal for this link could not be sent.
    SignalFailed(String),
}

pub type Sink = Arc<dyn Fn(Event) + Send + Sync>;

enum Todo {
    Wake,
    Core(Box<CoreEvent>),
    Signal(String, String, RealtimeBody),
    Silent(String, Instant),
    Stop,
}

/// The engine, as its LAN streams use it.
pub(crate) struct Core {
    protocol: Mutex<OfflineProtocol>,
    todo: Sender<Todo>,
}

impl Core {
    fn wake(&self) {
        let _ = self.todo.send(Todo::Wake);
    }

    fn with_transport<T>(
        protocol: &OfflineProtocol,
        act: impl FnOnce(&WifiDirectTransport) -> T,
    ) -> Option<T> {
        let transport = protocol.transport_manager().get_transport(TransportType::WiFiDirect)?;
        transport.as_any().downcast_ref().map(act)
    }

    /// Proof of this device's address, the first thing on every stream. It
    /// proves `said` to be this device's words too.
    pub(crate) fn proof(&self, said: &[u8]) -> Option<Vec<u8>> {
        let mls = lock(&self.protocol).mls_manager()?.clone();
        let assertion = mls.read().unwrap_or_else(PoisonError::into_inner).identity_assertion(said);
        assertion.ok()
    }

    pub(crate) fn stream_up(&self, peer: &str) {
        let mut protocol = lock(&self.protocol);
        Self::with_transport(&protocol, |t| t.on_peer_connected(peer));
        protocol.fast_link_stream_proved(peer);
        protocol.on_neighbor_discovered(peer);
        drop(protocol);
        self.wake();
    }

    pub(crate) fn stream_down(&self, peer: &str) {
        let mut protocol = lock(&self.protocol);
        let held = Self::with_transport(&protocol, |t| t.on_peer_disconnected(peer));
        if held == Some(true) {
            protocol.fast_link_stream_lost(peer);
            protocol.on_neighbor_lost(peer);
        }
    }

    pub(crate) fn received(&self, peer: &str, body: Vec<u8>) {
        let mut protocol = lock(&self.protocol);
        protocol.fast_link_activity(peer, body.len());
        let taken =
            Self::with_transport(&protocol, |t| t.on_data_received_from(body, peer.to_owned()));
        if let Some(Err(error)) = taken {
            log::debug!("a body from {} was refused: {error}", short(peer));
            return;
        }
        while protocol.receive_message().is_some() {}
        protocol.on_neighbor_discovered(peer);
        drop(protocol);
        self.wake();
    }

    fn outgoing(&self) -> Vec<(String, Vec<u8>)> {
        let protocol = lock(&self.protocol);
        Self::with_transport(&protocol, |transport| {
            std::iter::from_fn(|| transport.get_next_message().ok().flatten()).collect()
        })
        .unwrap_or_default()
    }

    fn set_status(&self, status: TransportStatus) {
        let protocol = lock(&self.protocol);
        Self::with_transport(&protocol, |t| t.on_status_changed(status));
    }
}

struct Shared {
    core: Arc<Core>,
    address: String,
    /// The linked devices as the engine last said. Read by the check on every
    /// message and every offer, so it must not need the engine's lock.
    devices: RwLock<Vec<Device>>,
    lan: Mutex<Option<Lan>>,
    /// Those a stream reaches now.
    near: Arc<Mutex<BTreeSet<String>>>,
    sink: Sink,
}

impl Shared {
    fn refresh_devices(&self) {
        let devices = match lock(&self.core.protocol).linked_devices() {
            Ok(devices) => devices,
            Err(error) => {
                log::warn!("the linked devices could not be read: {error}");
                return;
            }
        };
        let devices = devices
            .into_iter()
            .map(|d| Device {
                name: d.name.unwrap_or_else(|| short(&d.address).to_owned()),
                address: d.address,
                this_device: d.this_device,
            })
            .collect();
        *self.devices.write().unwrap_or_else(PoisonError::into_inner) = devices;
    }

    fn devices(&self) -> Vec<Device> {
        self.devices.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn is_linked(&self, address: &str) -> bool {
        address != self.address
            && self
                .devices
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .any(|d| d.address == address)
    }

    fn on_core_event(&self, event: CoreEvent) {
        match event {
            CoreEvent::DeviceLinked { device_address, .. } => {
                self.refresh_devices();
                (self.sink)(Event::Linked(device_address));
                (self.sink)(Event::Devices);
            }
            CoreEvent::DeviceUnlinked { .. } | CoreEvent::LinkedDevicesChanged { .. } => {
                self.refresh_devices();
                (self.sink)(Event::Devices);
            }
            CoreEvent::DeviceLinkRefused { peer_id, reason } => {
                (self.sink)(Event::Refused { peer: peer_id, reason });
            }
            CoreEvent::MessageReceived { sender, content, .. } => {
                let linked = self.is_linked(&sender);
                // From a stranger, only the one short kind there is.
                if !linked && content.len() > MAX_MEET {
                    return;
                }
                let Ok(body) = serde_json::from_str::<Value>(&content) else { return };
                if body.get("hop") != Some(&json!(1)) {
                    return;
                }
                match (body["t"] == MEET, linked) {
                    (true, false) => (self.sink)(Event::Meet { peer: sender, body }),
                    (false, true) => (self.sink)(Event::Message { peer: sender, body }),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn work(&self, todo: &Receiver<Todo>, inbox: &RealtimeInbox) {
        let mut due = Instant::now();
        loop {
            let mut next = match todo.recv_timeout(due.saturating_duration_since(Instant::now())) {
                Ok(next) => Some(next),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            // Everything waiting first, so many wakes cost one round.
            while let Some(item) = next {
                match item {
                    Todo::Wake => {}
                    Todo::Core(event) => self.on_core_event(*event),
                    Todo::Signal(peer, link, body) => {
                        let sent =
                            lock(&self.core.protocol).send_realtime_signal(&peer, &link, body);
                        if let Err(error) = sent {
                            log::debug!("no signal to {}: {error}", short(&peer));
                            (self.sink)(Event::SignalFailed(link));
                        }
                    }
                    Todo::Silent(peer, heard) => {
                        if let Some(lan) = &*lock(&self.lan) {
                            lan.silent(&peer, heard);
                        }
                    }
                    Todo::Stop => return,
                }
                next = todo.try_recv().ok();
            }
            if Instant::now() >= due {
                due = Instant::now() + PROCESS_EVERY;
                if let Err(error) = lock(&self.core.protocol).process() {
                    log::debug!("the engine's tick failed: {error}");
                }
            }
            while let Some(signal) = inbox.take() {
                (self.sink)(Event::Signal(signal));
            }
            let outgoing = self.core.outgoing();
            if !outgoing.is_empty() {
                if let Some(lan) = &*lock(&self.lan) {
                    for (peer, body) in outgoing {
                        lan.send(&peer, &body);
                    }
                }
            }
        }
    }
}

pub struct Node {
    shared: Arc<Shared>,
    stores: FileStorePair,
    worker: Option<JoinHandle<()>>,
    network: (SocketAddr, Vec<PeerEntry>, Option<Card>),
}

/// Tells the engine's thread what the real-time links have to say, to each
/// other and to the streams. Never waits.
#[derive(Clone)]
pub struct Signaller(Sender<Todo>);

impl Signaller {
    pub fn send(&self, peer: &str, link: &str, body: RealtimeBody) {
        let _ = self.0.send(Todo::Signal(peer.to_owned(), link.to_owned(), body));
    }

    /// A link ended because nothing came from `peer` after `heard`.
    pub fn silent(&self, peer: &str, heard: Instant) {
        let _ = self.0.send(Todo::Silent(peer.to_owned(), heard));
    }
}

/// The address of the device that made `code`.
pub fn maker_of(code: &str) -> &str {
    code.split('.').nth(1).unwrap_or_default()
}

fn failed(what: &str, error: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("{what}: {error}"))
}

fn private_dir(path: &Path) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

fn config(profile: &str) -> ProtocolConfig {
    let mut config = ProtocolConfig::new(APP_LABEL, profile);
    config.transport.ble_enabled = false;
    config.transport.wifi_direct_enabled = true; // the engine's name for LAN streams
    config.transport.internet_enabled = false;
    config.transport.reticulum_enabled = false;
    config.transport.nostr_enabled = false;
    config.dors.prefer_online = false;
    config.initial_ttl = 2;
    config.encryption.enabled = true;
    config.encryption.auto_key_exchange = true;
    config.encryption.store_pending = true;
    config.encryption.require_encryption = true;
    config.encryption.pending_queue.max_pending_per_peer = 100;
    config.encryption.pending_queue.max_pending_global = 1000;
    config.encryption.pending_queue.pending_ttl_ms = 60_000;
    config.encryption.pending_queue.overflow_policy = OverflowPolicy::DropOldest;
    config
}

impl Node {
    pub fn start(settings: Settings, sink: Sink) -> io::Result<Node> {
        let (mls_root, state_root) = (settings.root.join("mls"), settings.root.join("state"));
        private_dir(&mls_root)?;
        private_dir(&state_root)?;
        let namespace = account_storage_namespace(APP_LABEL, &settings.profile);
        let key = StaticStoreKey::from_slice(&settings.key).map_err(|e| failed("the key", e))?;
        let stores = FileStorePair::open(&mls_root, &state_root, &namespace, &key)
            .map_err(|e| failed("this device's identity could not be opened", e))?;

        let mut protocol = OfflineProtocol::new(config(&settings.profile))
            .map_err(|e| failed("the engine could not be made", e))?;
        let (todo, waiting) = mpsc::channel();
        let events = todo.clone();
        protocol.on_event(move |event| {
            let _ = events.send(Todo::Core(Box::new(event)));
        });
        let inbox = protocol.enable_realtime();
        let started = protocol
            .initialize_mls(stores.secure_storage(), stores.state_storage())
            .and_then(|()| {
                let address = protocol.local_address().unwrap_or_default().to_owned();
                let transport = WifiDirectTransport::new(address.clone());
                let wake = todo.clone();
                transport.set_on_messages_available(Arc::new(move || {
                    let _ = wake.send(Todo::Wake);
                }));
                protocol
                    .transport_manager_mut()
                    .add_transport(TransportType::WiFiDirect, Box::new(transport));
                protocol.start()?;
                Ok(address)
            });
        let address = started.map_err(|e| {
            stores.close();
            failed("the engine did not start", e)
        })?;
        let mut name = settings.name;
        while name.len() > MAX_DEVICE_NAME_BYTES.min(64) {
            name.pop();
        }
        if let Err(error) = protocol.set_device_name(Some(name.clone())) {
            log::warn!("this device could not be named: {error}");
        }
        let core = Arc::new(Core { protocol: Mutex::new(protocol), todo });
        let card = settings.discovery.then(|| {
            let proof = sign(&name, settings.os, |words| core.proof(words));
            if proof.is_none() {
                log::warn!("other devices will not list this one: its name could not be signed");
            }
            Card { name, os: settings.os, proof: proof.unwrap_or_default() }
        });

        let shared = Arc::new(Shared {
            core,
            address,
            devices: RwLock::default(),
            lan: Mutex::default(),
            near: Arc::default(),
            sink,
        });
        shared.refresh_devices();
        let working = shared.clone();
        let worker = std::thread::Builder::new()
            .name("engine".into())
            .spawn(move || working.work(&waiting, &inbox))?;
        let node = Node {
            shared,
            stores,
            worker: Some(worker),
            network: (settings.listen, settings.peers, card),
        };
        node.start_network()?;
        Ok(node)
    }

    fn start_network(&self) -> io::Result<()> {
        let (listen, peers, card) = &self.network;
        self.shared.core.set_status(TransportStatus::Available);
        let (sink, known) = (self.shared.sink.clone(), self.shared.near.clone());
        let lan = Lan::start(
            self.shared.core.clone(),
            self.shared.address.clone(),
            *listen,
            peers,
            card.clone(),
            Box::new(move |near| {
                *lock(&known) = near.iter().map(|n| n.peer.clone()).collect();
                sink(Event::Nearby(near));
            }),
        )?;
        *lock(&self.shared.lan) = Some(lan);
        Ok(())
    }

    fn stop_network(&self) {
        let lan = lock(&self.shared.lan).take();
        if let Some(lan) = lan {
            lan.stop();
        }
        self.shared.core.set_status(TransportStatus::Disconnected);
    }

    /// After sleep: open streams may be dead without knowing it.
    pub fn restart_network(&self) -> io::Result<()> {
        self.stop_network();
        self.start_network()
    }

    /// After a change of network, which left this computer the addresses
    /// `held`. What goes on from one of those is kept.
    pub fn follow_network(&self, held: &BTreeSet<IpAddr>) -> io::Result<()> {
        // The engine sends through this lock, so it is not held for long.
        let parts = lock(&self.shared.lan).as_mut().map(Lan::parts);
        let Some((streams, discovery)) = parts else {
            return self.restart_network();
        };
        streams.moved(held);
        if let Some(discovery) = discovery {
            discovery.stop();
        }
        if let Some(lan) = lock(&self.shared.lan).as_mut() {
            lan.discover();
        }
        Ok(())
    }

    pub fn address(&self) -> &str {
        &self.shared.address
    }

    /// Where the LAN listener is.
    pub fn listen_port(&self) -> Option<u16> {
        lock(&self.shared.lan).as_ref().map(Lan::port)
    }

    pub fn signaller(&self) -> Signaller {
        Signaller(self.shared.core.todo.clone())
    }

    pub fn devices(&self) -> Vec<Device> {
        self.shared.devices()
    }

    /// Devices nearby that run hopdesk and are not linked with this one.
    pub fn found(&self) -> Vec<Found> {
        let mut found = lock(&self.shared.lan).as_ref().map(Lan::found).unwrap_or_default();
        found.retain(|device| !self.shared.is_linked(&device.address));
        found
    }

    /// Whether `address` is another device of this user's. The one permission
    /// check for input, the clipboard and the arrangement.
    pub fn is_linked(&self, address: &str) -> bool {
        self.shared.is_linked(address)
    }

    pub fn create_link_code(&self) -> Result<String, String> {
        lock(&self.shared.core.protocol)
            .create_device_link_code(Some(LINK_CODE_SECONDS))
            .map_err(|e| e.to_string())
    }

    /// A code for a device that the user just agreed to link with. It gives up
    /// an earlier try to join another, which could still be waiting. The code is
    /// used at once, but lives as long as any: the other device goes by its own
    /// clock, and would take a short one for expired if the two differ.
    pub fn create_agreed_code(&self) -> Result<String, String> {
        lock(&self.shared.core.protocol).create_personal_space().map_err(|e| e.to_string())?;
        self.create_link_code()
    }

    /// Asks the device that made `code` to let this one in. The answer is an
    /// [`Event::Linked`] or an [`Event::Refused`]. A device that is linked
    /// already gets [`LINKED_ALREADY`], unless it may `leave` the others.
    pub fn link_with_code(&self, code: &str, leave: bool) -> Result<String, String> {
        let code = code.trim();
        let mut protocol = lock(&self.shared.core.protocol);
        // Making a code, or unlinking the last other device, leaves this one
        // in a group of its own, and the engine joins no second one.
        let devices = protocol.linked_devices().map_err(|e| e.to_string())?;
        if let [only] = devices.as_slice() {
            protocol.unlink_device(&only.address).map_err(|e| e.to_string())?;
        } else if !devices.is_empty() {
            // The engine looks at the code first and at the group last, so
            // this says whether the code is any good.
            let why = match protocol.link_device_with_code(code) {
                Ok(maker) => return Ok(maker),
                Err(error) => error.to_string(),
            };
            if !why.contains("already has a personal space") {
                return Err(why);
            }
            let maker = maker_of(code);
            if devices.iter().any(|d| d.address == maker) {
                return Err("These devices are linked with each other already.".into());
            }
            if !leave {
                return Err(LINKED_ALREADY.into());
            }
            // Nothing is given up for a device that cannot answer.
            if !lock(&self.shared.near).contains(maker) {
                return Err("The device that made this code was not found on the network.".into());
            }
            protocol.unlink_device(&self.shared.address).map_err(|e| e.to_string())?;
        }
        let asked = protocol.link_device_with_code(code).map_err(|e| e.to_string());
        drop(protocol);
        self.shared.refresh_devices();
        (self.shared.sink)(Event::Devices);
        asked
    }

    pub fn unlink(&self, address: &str) -> Result<(), String> {
        let done =
            lock(&self.shared.core.protocol).unlink_device(address).map_err(|e| e.to_string());
        self.shared.refresh_devices();
        (self.shared.sink)(Event::Devices);
        done
    }

    /// Sends over the live stream, once. `ephemeral` keeps the clipboard out
    /// of the engine's stored outbox.
    pub fn send(&self, address: &str, mut body: Value) -> Result<(), String> {
        body["hop"] = json!(1);
        let options = SendMessageOptions {
            priority: Some(MessagePriority::High),
            ephemeral: true,
            ..Default::default()
        };
        lock(&self.shared.core.protocol)
            .send_message_with(address, body.to_string(), options)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        self.stop_network();
        let _ = self.shared.core.todo.send(Todo::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        let mut protocol = lock(&self.shared.core.protocol);
        protocol.flush_persistent_state();
        if let Err(error) = protocol.stop() {
            log::debug!("the engine did not stop cleanly: {error}");
        }
        drop(protocol);
        self.stores.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::{is_signed, read_back};

    #[test]
    fn only_a_device_itself_can_say_what_it_is_called() {
        let dir = tempfile::tempdir().unwrap();
        let start = |key: u8| {
            let settings = Settings {
                root: dir.path().join(key.to_string()),
                profile: key.to_string(),
                key: [key; 32],
                name: "Mac".into(),
                os: Os::Macos,
                listen: ([127, 0, 0, 1], 0).into(),
                peers: vec![],
                discovery: false,
            };
            Node::start(settings, Arc::new(|_| {})).unwrap()
        };
        let (mac, other) = (start(1), start(2));
        let by = |node: &Node, name| {
            sign(name, Os::Macos, |words| node.shared.core.proof(words)).unwrap()
        };
        let proof = by(&mac, "Mac");
        assert!(is_signed(mac.address(), "Mac", "macos", &proof));
        assert!(!is_signed(mac.address(), "PC", "macos", &proof));
        assert!(!is_signed(mac.address(), "Mac", "windows", &proof));
        assert!(!is_signed(mac.address(), "PC", "macos", &by(&other, "PC")));
        assert!(!is_signed(mac.address(), "Mac", "macos", ""));
        // Nor can one name be cut into another name and system.
        let proof = by(&mac, "my\nMac");
        assert!(is_signed(mac.address(), "my\nMac", "macos", &proof));
        assert!(!is_signed(mac.address(), "Mac", "macos\nmy", &proof));
        // The longest name there is gets through a record whole, and a name that
        // another device signed does not.
        let name = "é".repeat(32);
        let card = |by: &Node| {
            let proof = sign(&name, Os::Macos, |words| by.shared.core.proof(words)).unwrap();
            Card { name: name.clone(), os: Os::Macos, proof }
        };
        let read = read_back(mac.address(), &card(&mac));
        assert_eq!(read, Some((name.clone(), Some(Os::Macos))));
        assert_eq!(read_back(mac.address(), &card(&other)), None);
        // The proof that every stream starts with is not one of a name.
        assert_eq!(mac.shared.core.proof(&[]).unwrap().len(), 96);
    }
}
