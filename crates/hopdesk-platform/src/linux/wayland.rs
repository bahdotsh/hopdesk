//! Wayland: no program may watch or make input by itself, so the desktop does
//! both for us, through its portals, once the user has said yes.
//!
//! * InputCapture: we name the sides of the screen that lead to another
//!   device. When the pointer runs into one, the desktop gives us the keyboard
//!   and mouse until we give them back.
//! * RemoteDesktop: lets us act as a keyboard and mouse, and carries the
//!   clipboard.
//!
//! Both hand over a socket that speaks the EI protocol, on which input itself
//! travels. Everything here runs on one thread, apart from [`Hands`], which
//! writes to its socket from whichever thread moves input.

use std::collections::HashMap;
use std::future::pending;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ashpd::desktop::input_capture::{
    self, Barrier, BarrierID, BarrierPosition, Capabilities, InputCapture, ReleaseOptions,
};
use ashpd::desktop::remote_desktop::{DeviceType, RemoteDesktop, SelectDevicesOptions};
use ashpd::desktop::{PersistMode, ResponseError, Session};
use futures_util::StreamExt;
use hopdesk_core::gate::Gate;
use hopdesk_core::layout::{Monitor, Side};
use reis::ei;
use reis::event::{Connection, Device, DeviceCapability, EiEvent};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::time::{sleep_until, Instant};

use super::board::{self, Board};
use super::front::Front;
use super::hands::Hands;
use super::keys::{Keys, Reader};
use crate::lock;

/// How long the desktop may hold the input while we decide whether the pointer
/// crosses. The answer normally takes well under a millisecond.
const DECIDE: Duration = Duration::from_millis(100);
/// The desktop sends a held key once; these are most desktops' defaults.
const REPEAT_AFTER: Duration = Duration::from_millis(500);
const REPEAT_EVERY: Duration = Duration::from_millis(33);
/// Points to a wheel notch, for devices that scroll by the point.
const POINTS_PER_NOTCH: f64 = 40.0;
const TRY_AGAIN: Duration = Duration::from_secs(3);

const CAPTURE_TOKEN: &str = "input-capture-token";
const CONTROL_TOKEN: &str = "remote-desktop-token";

/// The sides of the screens that lead to another device.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sides {
    pub open: Vec<(Monitor, Side)>,
    /// Those too that would if every linked device were connected.
    pub maybe: Vec<(Monitor, Side)>,
}

/// What the rest of the app asks of the capture.
#[derive(Debug)]
pub enum Do {
    Ask,
    Sides(Sides),
    Grab,
    Ungrab(i32, i32),
    Watched(bool),
}

#[derive(Clone, Default, PartialEq)]
pub enum Stage {
    /// The desktop is asking the user.
    #[default]
    Asking,
    Ready,
    Failed(String),
}

#[derive(Default)]
pub struct State {
    pub monitors: Vec<Monitor>,
    pub capture: Stage,
    pub control: Stage,
}

pub struct Shared {
    pub gate: Arc<Gate>,
    pub keys: Arc<Keys>,
    pub hands: Arc<Hands>,
    pub board: Arc<Board>,
    pub front: Front,
    pub state: Mutex<State>,
    folder: PathBuf,
}

/// Asks the thread. There is one queue for each portal.
#[derive(Clone)]
pub struct Asker {
    capture: UnboundedSender<Do>,
    control: UnboundedSender<board::Do>,
}

impl Asker {
    pub fn ask(&self, what: Do) {
        if matches!(what, Do::Ask) {
            let _ = self.control.send(board::Do::Ask);
        }
        let _ = self.capture.send(what);
    }
}

pub fn start(gate: Arc<Gate>, folder: &Path) -> Result<(Arc<Shared>, Asker), String> {
    let (capture, mut captures) = unbounded_channel();
    let (control, mut controls) = unbounded_channel();
    let asker = Asker { capture, control: control.clone() };
    let keys = Arc::<Keys>::default();
    let shared = Arc::new(Shared {
        gate,
        hands: Arc::new(Hands::new(keys.clone())),
        keys,
        board: Arc::new(Board::new(control)),
        front: Front::start(folder)?,
        state: Mutex::default(),
        folder: folder.to_owned(),
    });
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let mine = shared.clone();
    std::thread::Builder::new()
        .name("portals".into())
        .spawn(move || {
            super::hurry();
            runtime.block_on(async {
                tokio::join!(
                    keep_capturing(&mine, &mut captures),
                    keep_controlling(&mine, &mut controls)
                )
            });
        })
        .map_err(|e| e.to_string())?;
    Ok((shared, asker))
}

/// Why a portal did not open, and whether the user said no.
pub struct Trouble {
    why: String,
    refused: bool,
}

impl From<ashpd::Error> for Trouble {
    fn from(error: ashpd::Error) -> Trouble {
        let refused = matches!(error, ashpd::Error::Response(ResponseError::Cancelled));
        Trouble { why: error.to_string(), refused }
    }
}

impl From<String> for Trouble {
    fn from(why: String) -> Trouble {
        Trouble { why, refused: false }
    }
}

impl Shared {
    fn token(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.folder.join(name)).ok().filter(|t| !t.is_empty())
    }

    /// Each token is good once, and comes with the next.
    fn keep_token(&self, name: &str, token: Option<&str>) {
        let path = self.folder.join(name);
        let done = match token {
            Some(token) => super::write_private(&path, token),
            None => match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            },
        };
        if let Err(error) = done {
            log::warn!("the desktop will ask again next time: {error}");
        }
    }
}

// -- capture ----------------------------------------------------------------

async fn keep_capturing(shared: &Shared, asks: &mut UnboundedReceiver<Do>) {
    let mut sides = Sides::default();
    loop {
        lock(&shared.state).capture = Stage::Asking;
        let trouble = match capture(shared, asks, &mut sides).await {
            Ok(()) => return, // the app is gone
            Err(trouble) => trouble,
        };
        shared.gate.taken_back();
        let ready = lock(&shared.state).capture == Stage::Ready;
        log::info!("the desktop's input capture ended: {}", trouble.why);
        if ready && !trouble.refused {
            // It worked until now, as when the desktop restarts it.
            tokio::time::sleep(TRY_AGAIN).await;
            continue;
        }
        lock(&shared.state).capture = Stage::Failed(match trouble.refused {
            true => "This device's keyboard and mouse stay here until you allow input capture. \
                     Press Allow to be asked again."
                .into(),
            false => format!(
                "This desktop does not let its keyboard and mouse be shared ({}). GNOME 45 and \
                 KDE Plasma 6.1 or later do.",
                trouble.why
            ),
        });
        loop {
            match asks.recv().await {
                None => return,
                Some(Do::Ask) => break,
                Some(Do::Sides(new)) => sides = new,
                Some(_) => {}
            }
        }
    }
}

/// The input while the desktop gives it to us.
struct Hold {
    id: Option<u32>,
    grabbed: bool,
    until: Instant,
    /// Where it was taken, to give it back when nothing came of it.
    at: (f64, f64),
}

struct Capture<'a> {
    shared: &'a Shared,
    portal: &'a InputCapture,
    session: &'a Session<InputCapture>,
    barriers: HashMap<BarrierID, (Monitor, Side)>,
    reader: Reader,
    hold: Option<Hold>,
    repeat: Option<(u16, Instant)>,
    watched: bool,
    /// Whether this desktop can do it only once: see [`only_once`].
    once: bool,
    /// The sides it watches, from when it first does.
    armed: Option<Vec<(Monitor, Side)>>,
}

/// GNOME 45 to 48 lose the devices that input comes from when a capture is
/// disabled, and nothing brings them back but a new session, for which they
/// ask the user again. A capture there watches every side it may ever need,
/// also for devices that are put elsewhere later, and gives back at once what
/// it need not have taken.
async fn only_once() -> bool {
    let version = async {
        let bus = zbus::Connection::session().await?;
        let shell =
            zbus::Proxy::new(&bus, "org.gnome.Shell", "/org/gnome/Shell", "org.gnome.Shell");
        shell.await?.get_property::<String>("ShellVersion").await
    };
    version.await.is_ok_and(|version| is_old_gnome(&version))
}

fn is_old_gnome(version: &str) -> bool {
    version.split('.').next().and_then(|v| v.parse().ok()).is_some_and(|v: u32| v < 49)
}

async fn open_capture(
    shared: &Shared,
    portal: &InputCapture,
) -> Result<Session<InputCapture>, Trouble> {
    let wanted = Capabilities::KEYBOARD | Capabilities::POINTER;
    let (session, allowed) = if portal.version() >= 2 {
        let session = portal.create_session2(Default::default()).await?;
        let options = input_capture::StartOptions::default()
            .set_capabilities(wanted)
            .set_persist_mode(PersistMode::ExplicitlyRevoked)
            .set_restore_token(shared.token(CAPTURE_TOKEN));
        let started = portal.start(&session, None, options).await?.response()?;
        shared.keep_token(CAPTURE_TOKEN, started.restore_token());
        (session, started.capabilities())
    } else {
        let options = input_capture::CreateSessionOptions::default().set_capabilities(wanted);
        portal.create_session(None, options).await?
    };
    if !allowed.contains(wanted) {
        return Err(Trouble {
            why: "the keyboard and the mouse are both needed".into(),
            refused: true,
        });
    }
    Ok(session)
}

async fn capture(
    shared: &Shared,
    asks: &mut UnboundedReceiver<Do>,
    sides: &mut Sides,
) -> Result<(), Trouble> {
    let portal = InputCapture::new().await?;
    let session = open_capture(shared, &portal).await?;
    let ended = hold_input(shared, &portal, &session, asks, sides).await;
    // Left open it would go on taking the input, with nobody to give it back.
    let _ = session.close().await;
    ended
}

async fn hold_input(
    shared: &Shared,
    portal: &InputCapture,
    session: &Session<InputCapture>,
    asks: &mut UnboundedReceiver<Do>,
    sides: &mut Sides,
) -> Result<(), Trouble> {
    let fd = portal.connect_to_eis(session, Default::default()).await?;
    let (connection, mut events) = connect(fd, ei::handshake::ContextType::Receiver).await?;
    let mut activated = Box::pin(portal.receive_activated().await?);
    let mut deactivated = Box::pin(portal.receive_deactivated().await?);
    let mut disabled = Box::pin(portal.receive_disabled().await?);
    let mut zones = Box::pin(portal.receive_zones_changed().await?);
    let mut closed = Box::pin(session.receive_closed().await?);
    let mut it = Capture {
        shared,
        portal,
        session,
        barriers: HashMap::new(),
        reader: Reader::new(shared.gate.clone(), shared.keys.clone()),
        hold: None,
        repeat: None,
        watched: false,
        once: only_once().await,
        armed: None,
    };
    // What came while the user was being asked.
    while let Ok(ask) = asks.try_recv() {
        match ask {
            Do::Sides(new) => *sides = new,
            Do::Watched(watched) => it.watched = watched,
            Do::Ask | Do::Grab | Do::Ungrab(..) => {}
        }
    }
    it.arm(sides).await?;
    lock(&shared.state).capture = Stage::Ready;
    log::info!("the desktop shares its keyboard and mouse");
    loop {
        let decide = it.hold.as_ref().filter(|h| !h.grabbed).map(|h| h.until);
        let repeat = it.repeat.map(|(_, at)| at);
        tokio::select! {
            // Input first, in the order it was made.
            biased;
            event = events.next() => {
                let event = event.ok_or_else(|| "it closed the connection".to_owned())?;
                let event = event.map_err(|e| e.to_string())?;
                it.on_event(event, &connection)?;
            }
            ask = asks.recv() => match ask {
                None => return Ok(()),
                Some(Do::Sides(new)) => {
                    if *sides != new {
                        *sides = new;
                        it.arm(sides).await?;
                    }
                }
                Some(Do::Grab) => {
                    if let Some(hold) = &mut it.hold {
                        hold.grabbed = true;
                    }
                }
                Some(Do::Ungrab(x, y)) => it.give_back((x.into(), y.into())).await?,
                Some(Do::Watched(watched)) => {
                    // Else what another device does here could run into a
                    // barrier and be captured in turn.
                    if std::mem::replace(&mut it.watched, watched) != watched {
                        it.arm(sides).await?;
                    }
                }
                Some(Do::Ask) => {}
            },
            Some(event) = activated.next() => it.on_activated(&event, sides).await?,
            Some(_) = deactivated.next() => it.on_lost(),
            Some(_) = disabled.next() => {
                it.on_lost();
                if it.once {
                    return Err("it stopped the capture".to_owned().into());
                }
                it.arm(sides).await?;
            }
            Some(_) = zones.next() => it.arm(sides).await?,
            _ = closed.next() => return Err("it closed the session".to_owned().into()),
            () = at(decide) => {
                let back = it.hold.as_ref().map_or((0.0, 0.0), |h| h.at);
                it.give_back(back).await?;
            }
            () = at(repeat) => {
                if let Some((code, at)) = &mut it.repeat {
                    *at = Instant::now() + REPEAT_EVERY;
                    it.reader.key(*code, true, true);
                }
            }
        }
    }
}

async fn at(when: Option<Instant>) {
    match when {
        Some(when) => sleep_until(when).await,
        None => pending().await,
    }
}

pub async fn connect(
    fd: std::os::fd::OwnedFd,
    kind: ei::handshake::ContextType,
) -> Result<(Connection, reis::tokio::EiConvertEventStream), String> {
    let stream = UnixStream::from(fd);
    stream.set_nonblocking(true).map_err(|e| e.to_string())?;
    let context = ei::Context::new(stream).map_err(|e| e.to_string())?;
    context.handshake_tokio("hopdesk", kind).await.map_err(|e| e.to_string())
}

/// How much of a side that leads nowhere is left alone at each end, for what
/// GNOME does when the pointer is pushed into a corner.
const CORNER: i32 = 100;

/// The sides of the screens with no other screen of this computer past them.
fn outer(monitors: &[Monitor]) -> Vec<(Monitor, Side)> {
    let sides = [Side::Left, Side::Right, Side::Top, Side::Bottom];
    let all = monitors.iter().flat_map(|m| sides.map(|side| (*m, side)));
    let alone = |(m, side): &(Monitor, Side)| {
        let (x1, y1, x2, y2) = barrier(m, *side);
        let meets = |o: &Monitor| {
            let (across, along) = match side {
                Side::Left | Side::Right => {
                    (x1 == o.x || x1 == o.x + o.w, y1 < o.y + o.h && o.y <= y2)
                }
                Side::Top | Side::Bottom => {
                    (y1 == o.y || y1 == o.y + o.h, x1 < o.x + o.w && o.x <= x2)
                }
            };
            across && along
        };
        !monitors.iter().any(|o| o != m && meets(o))
    };
    all.filter(alone).collect()
}

/// A side's line without its ends.
fn middle((x1, y1, x2, y2): (i32, i32, i32, i32)) -> (i32, i32, i32, i32) {
    let cut = |from: i32, to: i32| CORNER.min((to - from) / 3);
    let (x, y) = (cut(x1, x2), cut(y1, y2));
    (x1 + x, y1 + y, x2 - x, y2 - y)
}

/// The line the portal wants for a side: along the outside of the monitor.
pub fn barrier(monitor: &Monitor, side: Side) -> (i32, i32, i32, i32) {
    let Monitor { x, y, w, h, .. } = *monitor;
    match side {
        Side::Left => (x, y, x, y + h - 1),
        Side::Right => (x + w, y, x + w, y + h - 1),
        Side::Top => (x, y, x + w - 1, y),
        Side::Bottom => (x, y + h, x + w - 1, y + h),
    }
}

/// The last pixel before a side, level with `at`, and a push past it.
pub fn push(monitor: &Monitor, side: Side, at: (f64, f64)) -> ((f64, f64), (f64, f64)) {
    let (x, y) = monitor.clamp(at.0, at.1, 0);
    let (right, bottom) = (monitor.x + monitor.w - 1, monitor.y + monitor.h - 1);
    let (at, by) = match side {
        Side::Left => ((monitor.x, y), (-2.0, 0.0)),
        Side::Right => ((right, y), (2.0, 0.0)),
        Side::Top => ((x, monitor.y), (0.0, -2.0)),
        Side::Bottom => ((x, bottom), (0.0, 2.0)),
    };
    ((at.0.into(), at.1.into()), by)
}

impl Capture<'_> {
    /// Learns the monitors and puts barriers on the sides that lead somewhere.
    async fn arm(&mut self, sides: &Sides) -> Result<(), Trouble> {
        self.on_lost();
        let stuck = self.once && self.armed.is_some();
        if !stuck {
            self.portal.disable(self.session, Default::default()).await?;
        }
        let zones = self.portal.zones(self.session, Default::default()).await?.response()?;
        // The desktop counts in points already, so the scale is always 1.
        let monitors: Vec<Monitor> = zones
            .regions()
            .iter()
            .map(|r| {
                let (w, h) = (r.width() as i32, r.height() as i32);
                Monitor::new(r.x_offset(), r.y_offset(), w, h, 1.0)
            })
            .collect();
        let wanted = if self.once { &sides.maybe } else { &sides.open };
        let mut wanted: Vec<_> =
            wanted.iter().copied().filter(|(m, _)| monitors.contains(m)).collect();
        let used = wanted.len();
        if self.once && used > 0 {
            let more: Vec<_> =
                outer(&monitors).into_iter().filter(|s| !wanted.contains(s)).collect();
            wanted.extend(more);
        }
        self.shared.hands.set_desk(&monitors, &sides.open);
        let known = std::mem::replace(&mut lock(&self.shared.state).monitors, monitors.clone());
        if let Some(armed) = self.armed.as_ref().filter(|_| stuck) {
            return match known == monitors && wanted.iter().all(|side| armed.contains(side)) {
                true => Ok(()),
                false => Err("the screens were rearranged".to_owned().into()),
            };
        }
        self.barriers = (1..).filter_map(BarrierID::new).zip(wanted.iter().copied()).collect();
        let lines: Vec<Barrier> = self
            .barriers
            .iter()
            .map(|(id, (m, side))| {
                let line = barrier(m, *side);
                let known = wanted[..used].contains(&(*m, *side));
                let line = if known { line } else { middle(line) };
                Barrier::new(*id, BarrierPosition::from(line))
            })
            .collect();
        let set = self
            .portal
            .set_pointer_barriers(self.session, &lines, zones.zone_set(), Default::default())
            .await?
            .response()?;
        for id in set.failed_barriers() {
            let side = self.barriers.remove(id).map(|(_, side)| side);
            log::warn!("the desktop refused to watch the {side:?} side of a screen");
        }
        if !self.barriers.is_empty() && (self.once || !self.watched) {
            self.portal.enable(self.session, Default::default()).await?;
            self.armed = Some(wanted);
        }
        Ok(())
    }

    async fn on_activated(
        &mut self,
        event: &input_capture::Activated,
        sides: &Sides,
    ) -> Result<(), Trouble> {
        let id = match event.barrier_id() {
            Some(input_capture::ActivatedBarrier::Barrier(id)) => Some(id),
            _ => None,
        };
        let at: (f64, f64) =
            event.cursor_position().map_or((0.0, 0.0), |(x, y)| (x.into(), y.into()));
        // Some desktops do not say which barrier it was: then the nearest.
        let hit = id.and_then(|id| self.barriers.get(&id)).copied().or_else(|| {
            self.barriers.values().copied().min_by(|a, b| {
                let far = |(m, side): &(Monitor, Side)| {
                    let (x1, y1, x2, y2) = barrier(m, *side);
                    let x = at.0.clamp(x1.into(), x2.into()) - at.0;
                    let y = at.1.clamp(y1.into(), y2.into()) - at.1;
                    x * x + y * y
                };
                far(a).total_cmp(&far(b))
            })
        });
        let (at, by) = match hit {
            Some((monitor, side)) => push(&monitor, side, at),
            None => (at, (0.0, 0.0)),
        };
        let until = Instant::now() + DECIDE;
        self.hold = Some(Hold { id: event.activation_id(), grabbed: false, until, at });
        if self.watched || hit.is_some_and(|side| !sides.open.contains(&side)) {
            return self.give_back(at).await;
        }
        self.shared.gate.moved(at.0, at.1, by.0, by.1);
        Ok(())
    }

    /// The desktop has the input again, whether or not we were done.
    fn on_lost(&mut self) {
        self.repeat = None;
        if self.hold.take().is_some() {
            self.reader.forget();
            self.shared.gate.taken_back();
        }
    }

    async fn give_back(&mut self, at: (f64, f64)) -> Result<(), Trouble> {
        self.repeat = None;
        let Some(hold) = self.hold.take() else { return Ok(()) };
        self.reader.forget();
        let options = ReleaseOptions::default().set_activation_id(hold.id).set_cursor_position(at);
        self.portal.release(self.session, options).await?;
        Ok(())
    }

    fn on_event(&mut self, event: EiEvent, connection: &Connection) -> Result<(), Trouble> {
        let gate = &self.shared.gate;
        match event {
            EiEvent::Disconnected(_) => return Err("it ended the connection".to_owned().into()),
            EiEvent::SeatAdded(added) => {
                added.seat.bind_capabilities(
                    DeviceCapability::Pointer
                        | DeviceCapability::Keyboard
                        | DeviceCapability::Scroll
                        | DeviceCapability::Button,
                );
                connection.flush().map_err(|e| e.to_string())?;
            }
            EiEvent::DeviceAdded(added) => learn_layout(&added.device, &self.shared.keys),
            EiEvent::KeyboardModifiers(m) => {
                self.shared.keys.set_state(m.depressed, m.latched, m.locked, m.group);
            }
            EiEvent::PointerMotion(m) => {
                if gate.remote() {
                    let at = self.hold.as_ref().map_or((0.0, 0.0), |h| h.at);
                    gate.moved(at.0, at.1, m.dx.into(), m.dy.into());
                }
            }
            EiEvent::Button(b) => {
                if let Some(button) = super::button_of(b.button) {
                    let down = b.state == ei::button::ButtonState::Press;
                    gate.button(button, down, self.reader.mods());
                }
            }
            // Down is positive here, and right.
            EiEvent::ScrollDelta(s) => {
                let notch = 120.0 / POINTS_PER_NOTCH;
                gate.wheel(-f64::from(s.dx) * notch, -f64::from(s.dy) * notch);
            }
            EiEvent::ScrollDiscrete(s) => {
                gate.wheel(-f64::from(s.discrete_dx), -f64::from(s.discrete_dy));
            }
            EiEvent::KeyboardKey(k) => {
                let Ok(code) = u16::try_from(k.key) else { return Ok(()) };
                let down = k.state == ei::keyboard::KeyState::Press;
                self.reader.key(code, down, false);
                if down && super::repeats(code) {
                    self.repeat = Some((code, Instant::now() + REPEAT_AFTER));
                } else if self.repeat.is_some_and(|(held, _)| held == code) {
                    self.repeat = None;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn learn_layout(device: &Device, keys: &Keys) {
    use std::os::unix::fs::FileExt;
    let Some(map) = device.keymap() else { return };
    let Ok(file) = map.fd.try_clone().map(std::fs::File::from) else { return };
    let mut text = vec![0; map.size as usize];
    // From the start, wherever another reader of the same file left off.
    if let Err(error) = file.read_exact_at(&mut text, 0) {
        return log::warn!("the desktop's keyboard layout was not readable: {error}");
    }
    let text = String::from_utf8_lossy(&text);
    keys.set_keymap(text.trim_end_matches('\0').to_owned());
}

// -- control ----------------------------------------------------------------

async fn keep_controlling(shared: &Shared, asks: &mut UnboundedReceiver<board::Do>) {
    loop {
        lock(&shared.state).control = Stage::Asking;
        let trouble = match control(shared, asks).await {
            Ok(()) => return,
            Err(trouble) => trouble,
        };
        shared.hands.lose();
        shared.board.lose();
        let ready = lock(&shared.state).control == Stage::Ready;
        log::info!("the desktop's remote control ended: {}", trouble.why);
        if ready && !trouble.refused {
            tokio::time::sleep(TRY_AGAIN).await;
            continue;
        }
        lock(&shared.state).control = Stage::Failed(match trouble.refused {
            true => "Other devices cannot control this one until you allow remote interaction. \
                     Press Allow to be asked again."
                .into(),
            false => format!(
                "This desktop does not let other devices control it ({}). GNOME 45 and KDE \
                 Plasma 6.1 or later do.",
                trouble.why
            ),
        });
        loop {
            match asks.recv().await {
                None => return,
                Some(board::Do::Ask) => break,
                Some(_) => {} // dropping a question answers it
            }
        }
    }
}

async fn control(shared: &Shared, asks: &mut UnboundedReceiver<board::Do>) -> Result<(), Trouble> {
    let portal = RemoteDesktop::new().await?;
    let session = portal.create_session(Default::default()).await?;
    let ended = act(shared, &portal, &session, asks).await;
    let _ = session.close().await;
    ended
}

async fn act(
    shared: &Shared,
    portal: &RemoteDesktop,
    session: &Session<RemoteDesktop>,
    asks: &mut UnboundedReceiver<board::Do>,
) -> Result<(), Trouble> {
    let token = shared.token(CONTROL_TOKEN);
    let options = SelectDevicesOptions::default()
        .set_devices(DeviceType::KEYBOARD | DeviceType::POINTER)
        .set_persist_mode(PersistMode::ExplicitlyRevoked)
        .set_restore_token(token.as_deref());
    portal.select_devices(session, options).await?.response()?;
    let clipboard = board::request(session).await;
    let started = portal.start(session, None, Default::default()).await?.response()?;
    shared.keep_token(CONTROL_TOKEN, started.restore_token());
    if !started.devices().contains(DeviceType::KEYBOARD | DeviceType::POINTER) {
        return Err(Trouble {
            why: "the keyboard and the mouse are both needed".into(),
            refused: true,
        });
    }
    let clipboard = clipboard.filter(|_| started.is_clipboard_enabled());
    if clipboard.is_none() {
        log::info!("this desktop does not share its clipboard");
    }
    let fd = portal.connect_to_eis(session, Default::default()).await?;
    let (connection, mut events) = connect(fd, ei::handshake::ContextType::Sender).await?;
    shared.hands.gain(connection.clone());
    let mut closed = Box::pin(session.receive_closed().await?);
    lock(&shared.state).control = Stage::Ready;
    log::info!("the desktop lets other devices control it");
    let serve = board::serve(&shared.board, clipboard.as_ref(), session, asks);
    let follow = async {
        loop {
            tokio::select! {
                event = events.next() => {
                    let event = event.ok_or_else(|| "it closed the connection".to_owned())?;
                    match event.map_err(|e| e.to_string())? {
                        EiEvent::Disconnected(_) => {
                            return Err(Trouble::from("it ended the connection".to_owned()));
                        }
                        EiEvent::DeviceAdded(added) => {
                            learn_layout(&added.device, &shared.keys);
                        }
                        EiEvent::KeyboardModifiers(m) => {
                            shared.keys.set_state(m.depressed, m.latched, m.locked, m.group);
                        }
                        event => shared.hands.on_event(&event),
                    }
                }
                _ = closed.next() => return Err("it closed the session".to_owned().into()),
            }
        }
    };
    tokio::select! {
        done = serve => { done?; Ok(()) }
        ended = follow => ended,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Monitor = Monitor { x: 1920, y: 0, w: 1920, h: 1080, scale: 1.0 };

    /// The examples in the portal's documentation.
    #[test]
    fn barriers_are_where_the_portal_wants_them() {
        assert_eq!(barrier(&SCREEN, Side::Top), (1920, 0, 3839, 0));
        assert_eq!(barrier(&SCREEN, Side::Bottom), (1920, 1080, 3839, 1080));
        assert_eq!(barrier(&SCREEN, Side::Right), (3840, 0, 3840, 1079));
        assert_eq!(barrier(&SCREEN, Side::Left), (1920, 0, 1920, 1079));
    }

    #[test]
    fn every_side_with_nothing_past_it_is_an_outer_one() {
        use Side::{Bottom, Left, Right, Top};
        assert_eq!(outer(&[SCREEN]).len(), 4);
        let left = Monitor::new(0, 200, 1920, 1080, 1.0);
        let sides = [(SCREEN, Right), (SCREEN, Top), (SCREEN, Bottom)];
        let sides = sides.into_iter().chain([(left, Left), (left, Top), (left, Bottom)]);
        assert_eq!(outer(&[SCREEN, left]), sides.collect::<Vec<_>>());
        assert!(outer(&[]).is_empty());
        assert_eq!(middle(barrier(&SCREEN, Left)), (1920, 100, 1920, 979));
        assert_eq!(middle((0, 0, 29, 0)), (9, 0, 20, 0));
    }

    #[test]
    fn a_gnome_that_can_capture_only_once_is_known_by_its_version() {
        assert!(is_old_gnome("48.7") && is_old_gnome("46"));
        assert!(!is_old_gnome("49.0") && !is_old_gnome("50.alpha") && !is_old_gnome(""));
    }

    #[test]
    fn a_hit_barrier_is_a_push_past_the_last_pixel() {
        let push = |side, at| push(&SCREEN, side, at);
        assert_eq!(push(Side::Right, (3840.0, 500.0)), ((3839.0, 500.0), (2.0, 0.0)));
        assert_eq!(push(Side::Left, (1919.0, 2000.0)), ((1920.0, 1079.0), (-2.0, 0.0)));
        assert_eq!(push(Side::Bottom, (2000.0, 1080.0)), ((2000.0, 1079.0), (0.0, 2.0)));
        assert_eq!(push(Side::Top, (2000.0, -1.0)), ((2000.0, 0.0), (0.0, -2.0)));
    }
}
