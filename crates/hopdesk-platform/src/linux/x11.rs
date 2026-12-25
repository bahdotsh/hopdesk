//! X11: raw input events to capture, the XTEST extension to inject.
//!
//! While the pointer is on another device the keyboard and mouse are grabbed,
//! so no other program gets their events. The raw ones still come.

mod clipboard;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use hopdesk_core::gate::Gate;
use hopdesk_core::keymap::LINUX_CODES;
use hopdesk_core::layout::Monitor;
use hopdesk_core::wire::{Os, Way};
use x11rb::connection::Connection;
use x11rb::errors::ReplyOrIdError;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xfixes::ConnectionExt as _;
use x11rb::protocol::xinput::{
    ConnectionExt as _, Device, DeviceClassData, DeviceType, EventMask, Fp3232, GrabOwner,
    KeyEventFlags, RawButtonPressEvent, ValuatorMode, XIEventMask,
};
use x11rb::protocol::xkb::{ConnectionExt as _, ID};
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConnectionExt as _, CreateWindowAux,
    EventMask as CoreMask, GrabMode, GrabStatus, Window, WindowClass, BUTTON_PRESS_EVENT,
    BUTTON_RELEASE_EVENT, KEY_PRESS_EVENT, KEY_RELEASE_EVENT, MOTION_NOTIFY_EVENT,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::CURRENT_TIME;

use super::keys::{Keys, Reader, XKB_OFFSET};
use super::tray;
use crate::{lock, Clipboard, Inject, Platform, Shell};

const NOTCH: i32 = 120;

/// Raw keys, buttons and motion, pressed and let go.
const RAW: u32 = 0b1_1111 << 13;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _NET_ACTIVE_WINDOW,
        _XKB_RULES_NAMES,
        HOPDESK_STOP,
    }
}

type Failed = ReplyOrIdError;

pub struct X11 {
    gate: Arc<Gate>,
    conn: Arc<RustConnection>,
    root: Window,
    atoms: Atoms,
    keys: Arc<Keys>,
    /// Belongs to the capture, which ends when it is told to there.
    window: Window,
    thread: Mutex<Option<JoinHandle<()>>>,
    grabbed: Arc<AtomicBool>,
    clipboard: Arc<clipboard::XClipboard>,
    /// Whether input made by programs is left alone. Only tests do not.
    skip_made: bool,
    quit: tray::Quit,
}

/// A button by X11's number. 4 to 7 are the wheel.
fn button_of(detail: u32) -> Option<u8> {
    Some(match detail {
        1 => 1,
        2 => 3,
        3 => 2,
        8 => 4,
        9 => 5,
        _ => return None,
    })
}

fn detail_of(button: u8) -> Option<u8> {
    Some(match button {
        1 => 1,
        2 => 3,
        3 => 2,
        4 => 8,
        5 => 9,
        _ => return None,
    })
}

/// How far a notch of the wheel goes, by its button's number.
fn wheel_of(detail: u32) -> Option<(f64, f64)> {
    let notch = f64::from(NOTCH);
    Some(match detail {
        4 => (0.0, notch),
        5 => (0.0, -notch),
        6 => (notch, 0.0),
        7 => (-notch, 0.0),
        _ => return None,
    })
}

fn number(value: Fp3232) -> f64 {
    f64::from(value.integral) + f64::from(value.frac) / 4_294_967_296.0
}

/// How far a raw motion went across and down. Its values are those of the axes
/// in the mask, in order.
fn pushed(mask: &[u32], values: &[Fp3232]) -> (f64, f64) {
    let mut values = values.iter();
    let mut axis = |n: u32| {
        let there = mask.first().is_some_and(|m| m & 1 << n != 0);
        there.then(|| values.next().copied().map(number)).flatten().unwrap_or(0.0)
    };
    (axis(0), axis(1))
}

impl X11 {
    pub fn new(gate: Arc<Gate>) -> Result<X11, String> {
        X11::with(gate, true).map_err(|e| format!("the X server did not answer: {e}"))
    }

    fn with(gate: Arc<Gate>, skip_made: bool) -> Result<X11, Failed> {
        let (conn, screen) = RustConnection::connect(None).map_err(|e| {
            log::info!("no X server: {e}");
            x11rb::errors::ConnectionError::UnknownError
        })?;
        let root = conn.setup().roots[screen].root;
        let atoms = Atoms::new(&conn)?.reply()?;
        conn.xinput_xi_query_version(2, 2)?.reply()?;
        conn.xfixes_query_version(5, 0)?.reply()?;
        conn.xtest_get_version(2, 2)?.reply()?;
        conn.xkb_use_extension(1, 0)?.reply()?;
        conn.randr_query_version(1, 5)?.reply()?;
        let window = conn.generate_id()?;
        conn.create_window(
            0,
            window,
            root,
            -1,
            -1,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new(),
        )?;
        conn.flush()?;
        let x11 = X11 {
            gate,
            conn: Arc::new(conn),
            root,
            atoms,
            keys: Arc::default(),
            window,
            thread: Mutex::default(),
            grabbed: Arc::default(),
            clipboard: Arc::new(clipboard::XClipboard::new()?),
            skip_made,
            quit: tray::Quit::default(),
        };
        learn_layout(&x11.conn, x11.root, &x11.atoms, &x11.keys);
        Ok(x11)
    }

    fn try_monitors(&self) -> Result<Vec<Monitor>, Failed> {
        let scale = self.scale()?;
        let found = self.conn.randr_get_monitors(self.root, true)?.reply()?;
        let one = |m: &x11rb::protocol::randr::MonitorInfo| {
            Monitor::new(m.x.into(), m.y.into(), m.width.into(), m.height.into(), scale)
        };
        Ok(found.monitors.iter().map(one).collect())
    }

    /// Desktops say how large to draw things as dots to an inch.
    fn scale(&self) -> Result<f64, Failed> {
        let property = AtomEnum::RESOURCE_MANAGER;
        let text = property_text(&self.conn, self.root, property.into())?;
        let dpi = text.lines().find_map(|line| line.strip_prefix("Xft.dpi:")?.trim().parse().ok());
        Ok((dpi.unwrap_or(96.0) / 96.0_f64).clamp(0.5, 8.0))
    }

    fn try_front_app(&self) -> Result<String, Failed> {
        let active = self.atoms._NET_ACTIVE_WINDOW;
        let reply =
            self.conn.get_property(false, self.root, active, AtomEnum::WINDOW, 0, 1)?.reply()?;
        let Some(window) = reply.value32().and_then(|mut v| v.next()).filter(|w| *w != 0) else {
            return Ok(String::new());
        };
        // The instance, then the class.
        let class = property_text(&self.conn, window, AtomEnum::WM_CLASS.into())?;
        let mut names = class.split('\0').filter(|n| !n.is_empty());
        let first = names.next().unwrap_or_default().to_owned();
        Ok(names.next().map_or(first, str::to_owned))
    }

    /// The pointer and the keyboard that all the real ones move.
    fn masters(&self) -> Result<(u16, u16), Failed> {
        let masters = self.conn.xinput_xi_query_device(Device::ALL_MASTER)?.reply()?.infos;
        let first = masters.iter().find(|d| d.type_ == DeviceType::MASTER_POINTER);
        // Every X server starts with these two.
        Ok(first.map_or((2, 3), |d| (d.deviceid, d.attachment)))
    }

    /// Whoever has the grab gets raw events only if the grab asks for them.
    fn grab_one(&self, device: u16, mask: u32) -> Result<GrabStatus, Failed> {
        let (mode, owner) = (GrabMode::ASYNC, GrabOwner::NO_OWNER);
        let (root, time, cursor) = (self.root, CURRENT_TIME, x11rb::NONE);
        let grab = self.conn.xinput_xi_grab_device(
            root,
            time,
            cursor,
            device,
            mode,
            mode,
            owner,
            &[mask],
        )?;
        Ok(grab.reply()?.status)
    }

    /// Another program may have them for a moment, as while a menu is open.
    fn try_grab(&self) -> Result<bool, Failed> {
        let root = self.root;
        let (pointer, keys) = self.masters()?;
        let keyed = RAW | u32::from(XIEventMask::KEY_PRESS);
        for _ in 0..10 {
            let (mouse, keyboard) = (self.grab_one(pointer, RAW)?, self.grab_one(keys, keyed)?);
            if (mouse, keyboard) == (GrabStatus::SUCCESS, GrabStatus::SUCCESS) {
                self.conn.xfixes_hide_cursor(root)?;
                self.conn.flush()?;
                return Ok(true);
            }
            self.conn.xinput_xi_ungrab_device(CURRENT_TIME, pointer)?;
            self.conn.xinput_xi_ungrab_device(CURRENT_TIME, keys)?;
            self.conn.flush()?;
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(false)
    }

    fn try_ungrab(&self, x: i32, y: i32) -> Result<(), Failed> {
        self.conn.warp_pointer(x11rb::NONE, self.root, 0, 0, 0, 0, x as i16, y as i16)?;
        self.conn.xfixes_show_cursor(self.root)?;
        let (pointer, keys) = self.masters()?;
        self.conn.xinput_xi_ungrab_device(CURRENT_TIME, keys)?;
        self.conn.xinput_xi_ungrab_device(CURRENT_TIME, pointer)?;
        self.conn.flush()?;
        Ok(())
    }
}

fn property_text(conn: &RustConnection, window: Window, name: u32) -> Result<String, Failed> {
    let reply = conn.get_property(false, window, name, AtomEnum::ANY, 0, 1 << 16)?.reply()?;
    Ok(String::from_utf8_lossy(&reply.value).into_owned())
}

fn learn_layout(conn: &RustConnection, root: Window, atoms: &Atoms, keys: &Keys) {
    let text = property_text(conn, root, atoms._XKB_RULES_NAMES).unwrap_or_default();
    let mut names = text.split('\0').map(str::to_owned);
    let names: [String; 5] = std::array::from_fn(|_| names.next().unwrap_or_default());
    if !keys.set_names(&names) {
        keys.set_names(&Default::default());
    }
}

/// Which modifiers and which of the user's layouts are in use.
fn learn_state(conn: &RustConnection, keys: &Keys) {
    let state = conn.xkb_get_state(ID::USE_CORE_KBD.into());
    if let Some(s) = state.ok().and_then(|cookie| cookie.reply().ok()) {
        let bits = |mods: x11rb::protocol::xproto::ModMask| u32::from(u16::from(mods));
        let group = u32::from(u8::from(s.group));
        keys.set_state(bits(s.base_mods), bits(s.latched_mods), bits(s.locked_mods), group);
    }
}

// -- capture ----------------------------------------------------------------

struct Capture {
    conn: Arc<RustConnection>,
    root: Window,
    window: Window,
    atoms: Atoms,
    gate: Arc<Gate>,
    keys: Arc<Keys>,
    reader: Reader,
    /// Devices that programs make input with, ours among them.
    made: BTreeSet<u16>,
    /// Devices that say where the pointer is, and not how far it went.
    absolute: BTreeMap<u16, (f64, f64)>,
    skip_made: bool,
}

impl Capture {
    fn learn_devices(&mut self) -> Result<(), Failed> {
        let all = self.conn.xinput_xi_query_device(Device::ALL)?.reply()?;
        self.made.clear();
        self.absolute.clear();
        for info in all.infos {
            if String::from_utf8_lossy(&info.name).contains("XTEST") {
                self.made.insert(info.deviceid);
                continue;
            }
            let absolute = info.classes.iter().any(|class| {
                matches!(&class.data, DeviceClassData::Valuator(v)
                    if v.number == 0 && v.mode == ValuatorMode::ABSOLUTE)
            });
            if absolute {
                self.absolute.insert(info.deviceid, (f64::NAN, f64::NAN));
            }
        }
        Ok(())
    }

    fn listen(&mut self) -> Result<(), Failed> {
        let masks = [
            EventMask { deviceid: Device::ALL_MASTER.into(), mask: vec![RAW.into()] },
            EventMask { deviceid: Device::ALL.into(), mask: vec![XIEventMask::HIERARCHY] },
        ];
        self.conn.xinput_xi_select_events(self.root, &masks)?.check()?;
        let watch = ChangeWindowAttributesAux::new().event_mask(CoreMask::PROPERTY_CHANGE);
        self.conn.change_window_attributes(self.root, &watch)?.check()?;
        self.learn_devices()
    }

    fn run(&mut self) -> Result<(), Failed> {
        loop {
            match self.conn.wait_for_event()? {
                Event::ClientMessage(e)
                    if e.window == self.window && e.type_ == self.atoms.HOPDESK_STOP =>
                {
                    return Ok(());
                }
                Event::PropertyNotify(e) if e.atom == self.atoms._XKB_RULES_NAMES => {
                    learn_layout(&self.conn, self.root, &self.atoms, &self.keys);
                }
                Event::XinputHierarchy(_) => self.learn_devices()?,
                Event::XinputRawMotion(e) => self.moved(&e)?,
                Event::XinputRawButtonPress(e) => self.button(&e, true),
                Event::XinputRawButtonRelease(e) => self.button(&e, false),
                Event::XinputRawKeyPress(e) => self.key(e.sourceid, e.detail, true),
                Event::XinputRawKeyRelease(e) => self.key(e.sourceid, e.detail, false),
                Event::XinputKeyPress(e) if e.flags.contains(KeyEventFlags::KEY_REPEAT) => {
                    self.repeat(e.sourceid, e.detail);
                }
                _ => {}
            }
        }
    }

    fn skips(&self, source: u16) -> bool {
        self.skip_made && self.made.contains(&source)
    }

    fn moved(&mut self, e: &RawButtonPressEvent) -> Result<(), Failed> {
        if self.skips(e.sourceid) {
            return Ok(());
        }
        let (mut dx, mut dy) = pushed(&e.valuator_mask, &e.axisvalues);
        if let Some(last) = self.absolute.get_mut(&e.sourceid) {
            let was = std::mem::replace(last, (dx, dy));
            // Its range is not the screen's, so this is a guess at a pixel.
            (dx, dy) = (dx - was.0, dy - was.1);
            if !(dx.is_finite() && dy.is_finite()) {
                return Ok(());
            }
        }
        let at = match self.gate.remote() {
            true => (0.0, 0.0), // nobody looks
            false => {
                let at = self.conn.query_pointer(self.root)?.reply()?;
                (at.root_x.into(), at.root_y.into())
            }
        };
        self.gate.moved(at.0, at.1, dx, dy);
        Ok(())
    }

    fn button(&mut self, e: &RawButtonPressEvent, down: bool) {
        if self.skips(e.sourceid) {
            return;
        }
        if let Some((dx, dy)) = wheel_of(e.detail) {
            if down {
                self.gate.wheel(dx, dy);
            }
        } else if let Some(button) = button_of(e.detail) {
            self.gate.button(button, down, self.reader.mods());
        }
    }

    /// Repeats never come as raw events, but as ordinary ones to the grab.
    fn repeat(&mut self, source: u16, detail: u32) {
        let code = detail.checked_sub(XKB_OFFSET).and_then(|c| u16::try_from(c).ok());
        let Some(code) = code.filter(|_| !self.skips(source)) else { return };
        if self.reader.is_down(code) && super::repeats(code) {
            self.reader.key(code, true, true);
        }
    }

    fn key(&mut self, source: u16, detail: u32, down: bool) {
        let code = detail.checked_sub(XKB_OFFSET).and_then(|c| u16::try_from(c).ok());
        let Some(code) = code.filter(|_| !self.skips(source)) else { return };
        if self.gate.remote() {
            learn_state(&self.conn, &self.keys);
        }
        self.reader.key(code, down, false);
    }
}

// -- injection --------------------------------------------------------------

struct XInject {
    conn: Arc<RustConnection>,
    root: Window,
    keys: Arc<Keys>,
    held: BTreeSet<u16>,
    /// Less than a notch of the wheel, kept for the next.
    wheel: (i32, i32),
    spare: Spare,
}

/// Key codes with nothing on them, lent to characters the layout lacks.
#[derive(Default)]
struct Spare {
    codes: Vec<u8>,
    syms_each: u8,
    next: usize,
    lent: Vec<(char, u8)>,
}

impl XInject {
    fn fake(&self, kind: u8, detail: u8, x: i16, y: i16) {
        let sent = self.conn.xtest_fake_input(kind, detail, CURRENT_TIME, self.root, x, y, 0);
        if sent.is_err() || self.conn.flush().is_err() {
            log::debug!("the X server took no input");
        }
    }

    fn code(&self, code: u16, down: bool) {
        if let Ok(detail) = u8::try_from(u32::from(code) + XKB_OFFSET) {
            self.fake(if down { KEY_PRESS_EVENT } else { KEY_RELEASE_EVENT }, detail, 0, 0);
        }
    }

    fn find_spare(&mut self) -> Result<(), Failed> {
        let setup = self.conn.setup();
        let (first, last) = (setup.min_keycode, setup.max_keycode);
        let map = self.conn.get_keyboard_mapping(first, last - first + 1)?.reply()?;
        let each = map.keysyms_per_keycode;
        let free = map.keysyms.chunks(each.into()).zip(first..=last);
        let free = free.filter(|(syms, _)| syms.iter().all(|s| *s == 0)).map(|(_, code)| code);
        // The last ones are the least likely to be on a real keyboard.
        let codes: Vec<u8> = free.collect::<Vec<_>>().into_iter().rev().take(8).collect();
        self.spare = Spare { codes, syms_each: each, ..Spare::default() };
        Ok(())
    }

    /// Puts `c` on a key of its own and returns that.
    fn lend(&mut self, c: char) -> Result<Option<u8>, Failed> {
        if let Some((_, code)) = self.spare.lent.iter().find(|(has, _)| *has == c) {
            return Ok(Some(*code));
        }
        if self.spare.codes.is_empty() {
            self.find_spare()?;
        }
        let Spare { codes, syms_each, next, lent } = &mut self.spare;
        if codes.is_empty() {
            return Ok(None);
        }
        let code = codes[*next % codes.len()];
        *next += 1;
        lent.retain(|(_, used)| *used != code);
        lent.push((c, code));
        // The same on every level, so that held modifiers do not matter.
        let sym = xkbcommon::xkb::utf32_to_keysym(u32::from(c)).raw();
        let syms = vec![sym; usize::from(*syms_each)];
        self.conn.change_keyboard_mapping(1, code, *syms_each, &syms)?.check()?;
        // Programs read the new key when they get to the news of it.
        std::thread::sleep(Duration::from_millis(5));
        Ok(Some(code))
    }

    fn give_back_keys(&mut self) {
        let empty = vec![0; self.spare.syms_each.into()];
        for (_, code) in self.spare.lent.drain(..) {
            let each = self.spare.syms_each;
            if self.conn.change_keyboard_mapping(1, code, each, &empty).is_err() {
                return;
            }
        }
        let _ = self.conn.flush();
    }
}

impl Drop for XInject {
    fn drop(&mut self) {
        self.give_back_keys();
    }
}

impl Inject for XInject {
    fn watched(&mut self, watched: bool) {
        if !watched {
            self.give_back_keys();
        }
    }

    fn move_to(&mut self, x: i32, y: i32) {
        self.fake(MOTION_NOTIFY_EVENT, 0, x as i16, y as i16);
    }

    fn button(&mut self, button: u8, down: bool) {
        if let Some(detail) = detail_of(button) {
            self.fake(if down { BUTTON_PRESS_EVENT } else { BUTTON_RELEASE_EVENT }, detail, 0, 0);
        }
    }

    fn scroll(&mut self, dx: i32, dy: i32) {
        self.wheel.0 += dx;
        self.wheel.1 += dy;
        let (across, down) = (self.wheel.0 / NOTCH, self.wheel.1 / NOTCH);
        self.wheel.0 %= NOTCH;
        self.wheel.1 %= NOTCH;
        for (notches, forward, back) in [(down, 4, 5), (across, 6, 7)] {
            for _ in 0..notches.unsigned_abs().min(50) {
                let detail = if notches > 0 { forward } else { back };
                self.fake(BUTTON_PRESS_EVENT, detail, 0, 0);
                self.fake(BUTTON_RELEASE_EVENT, detail, 0, 0);
            }
        }
    }

    fn key(&mut self, usage: u16, down: bool, repeat: bool) {
        // A held key repeats by itself here.
        if let Some(code) = LINUX_CODES.code(usage).filter(|_| !repeat) {
            if down {
                self.held.insert(code);
            } else {
                self.held.remove(&code);
            }
            self.code(code, down);
        }
    }

    fn text(&mut self, text: &str) {
        learn_state(&self.conn, &self.keys);
        for c in text.chars() {
            if let Some(stroke) = self.keys.stroke(c) {
                for (code, down) in stroke.events(&self.held) {
                    self.code(code, down);
                }
                continue;
            }
            match self.lend(c) {
                Ok(Some(detail)) => {
                    self.fake(KEY_PRESS_EVENT, detail, 0, 0);
                    self.fake(KEY_RELEASE_EVENT, detail, 0, 0);
                }
                // Never which: it was typed.
                Ok(None) => log::info!("a character has no key here"),
                Err(error) => log::info!("a character was not typed: {error}"),
            }
        }
    }
}

// -- the platform -----------------------------------------------------------

impl Platform for X11 {
    fn os(&self) -> Os {
        Os::Linux
    }

    fn monitors(&self) -> Vec<Monitor> {
        self.try_monitors().unwrap_or_default()
    }

    fn permission(&self) -> Option<String> {
        None
    }

    fn ask_permission(&self) {}

    fn blocked(&self) -> Option<String> {
        None
    }

    fn start_capture(&self) -> Result<(), String> {
        let mut thread = lock(&self.thread);
        if thread.as_ref().is_some_and(|t| !t.is_finished()) {
            return Ok(());
        }
        let mut capture = Capture {
            conn: self.conn.clone(),
            root: self.root,
            window: self.window,
            atoms: self.atoms,
            gate: self.gate.clone(),
            keys: self.keys.clone(),
            reader: Reader::new(self.gate.clone(), self.keys.clone()),
            made: BTreeSet::new(),
            absolute: BTreeMap::new(),
            skip_made: self.skip_made,
        };
        capture.listen().map_err(|e| format!("the X server refused to share input: {e}"))?;
        let made = std::thread::Builder::new().name("x11".into()).spawn(move || {
            super::hurry();
            if let Err(error) = capture.run() {
                log::error!("the X server went away: {error}");
            }
            capture.reader.forget();
            capture.gate.taken_back();
        });
        *thread = Some(made.map_err(|e| e.to_string())?);
        Ok(())
    }

    fn stop_capture(&self) {
        let Some(thread) = lock(&self.thread).take() else { return };
        let message = ClientMessageEvent::new(32, self.window, self.atoms.HOPDESK_STOP, [0; 5]);
        let sent = self.conn.send_event(false, self.window, CoreMask::NO_EVENT, message);
        if sent.is_ok() && self.conn.flush().is_ok() {
            let _ = thread.join();
        }
    }

    fn grab(&self) {
        if self.grabbed.swap(true, Ordering::SeqCst) {
            return;
        }
        if !self.try_grab().unwrap_or(false) {
            self.grabbed.store(false, Ordering::SeqCst);
            log::info!("another program holds the keyboard or the mouse");
            self.gate.taken_back();
        }
    }

    fn ungrab(&self, x: i32, y: i32) {
        if self.grabbed.swap(false, Ordering::SeqCst) {
            if let Err(error) = self.try_ungrab(x, y) {
                log::error!("the pointer was not given back: {error}");
            }
        }
    }

    fn injector(&self) -> Box<dyn Inject> {
        Box::new(XInject {
            conn: self.conn.clone(),
            root: self.root,
            keys: self.keys.clone(),
            held: BTreeSet::new(),
            wheel: (0, 0),
            spare: Spare::default(),
        })
    }

    fn swipe_keys(&self, way: Way) -> &'static [&'static str] {
        super::swipe_keys(way)
    }

    fn swipe_stays(&self, way: Way) -> bool {
        super::swipe_stays(way)
    }

    fn typed(&self, usage: u16, shift: bool) -> String {
        learn_state(&self.conn, &self.keys);
        self.keys.typed(usage, shift)
    }

    fn front_app(&self) -> String {
        self.try_front_app().unwrap_or_default()
    }

    fn clipboard(&self) -> Arc<dyn Clipboard> {
        self.clipboard.clone()
    }

    fn hurry(&self) {
        super::hurry();
    }

    fn run(&self, app: Arc<dyn Shell>) {
        tray::run(app, &self.quit);
    }

    fn quit(&self) {
        self.quit.set();
    }
}

impl Drop for X11 {
    fn drop(&mut self) {
        self.stop_capture();
        self.ungrab(0, 0);
    }
}

#[cfg(test)]
mod tests;
