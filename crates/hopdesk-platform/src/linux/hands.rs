//! Acts as this computer's keyboard and mouse through the desktop's EI socket.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use hopdesk_core::keymap::LINUX_CODES;
use hopdesk_core::layout::{Monitor, Side};
use reis::ei;
use reis::event::{Connection, Device, DeviceCapability, EiEvent};

use super::keys::Keys;
use crate::{lock, Inject};

/// Further than any desk is wide.
const FAR: f32 = 100_000.0;

#[derive(Default)]
struct State {
    connection: Option<Connection>,
    /// The devices that may be used now, by what they can do.
    ready: HashMap<DeviceCapability, Device>,
    sequence: u32,
    /// Where the pointer is, once we have put it somewhere.
    at: Option<(i32, i32)>,
    monitors: Vec<Monitor>,
    sides: Vec<(Monitor, Side)>,
    held: BTreeSet<u16>,
}

pub struct Hands {
    keys: Arc<Keys>,
    state: Mutex<State>,
}

const USED: [DeviceCapability; 6] = [
    DeviceCapability::Pointer,
    DeviceCapability::PointerAbsolute,
    DeviceCapability::Button,
    DeviceCapability::Scroll,
    DeviceCapability::Keyboard,
    DeviceCapability::Text,
];

/// The far corner to push the pointer into, to know where it is: which way,
/// and the pixel. Desktops do things in the top left corner, and a side that
/// leads to another device is not a wall, so those come last.
fn corner(monitors: &[Monitor], sides: &[(Monitor, Side)]) -> Option<((f32, f32), (i32, i32))> {
    let open = |side| sides.iter().any(|(_, s)| *s == side);
    let right = !open(Side::Right) || open(Side::Left);
    let down = !open(Side::Bottom) || open(Side::Top);
    // Pushed across first and then along, it ends on the outermost monitor.
    let across = |m: &&Monitor| if right { m.x + m.w } else { -m.x };
    let along = |m: &&Monitor| if down { m.y + m.h } else { -m.y };
    let m = monitors.iter().max_by_key(|m| (across(m), along(m)))?;
    let x = if right { m.x + m.w - 1 } else { m.x };
    let y = if down { m.y + m.h - 1 } else { m.y };
    let way = |forward| if forward { FAR } else { -FAR };
    Some(((way(right), way(down)), (x, y)))
}

/// Microseconds on the clock that input events go by.
fn now() -> u64 {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: the struct is the one the call fills.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) };
    time.tv_sec as u64 * 1_000_000 + time.tv_nsec as u64 / 1000
}

impl State {
    fn using<T: ei::Interface>(&self, can: DeviceCapability, act: impl FnOnce(&T)) -> bool {
        let (Some(connection), Some(device)) = (&self.connection, self.ready.get(&can)) else {
            return false;
        };
        let Some(interface) = device.interface::<T>() else { return false };
        act(&interface);
        device.device().frame(connection.serial(), now());
        if let Err(error) = connection.flush() {
            log::debug!("the desktop took no input: {error}");
        }
        true
    }

    fn move_to(&mut self, x: i32, y: i32) {
        let can = DeviceCapability::PointerAbsolute;
        let covers = |d: &Device| {
            d.regions().iter().any(|r| {
                let (left, top) = (i64::from(r.x), i64::from(r.y));
                (left..left + i64::from(r.width)).contains(&x.into())
                    && (top..top + i64::from(r.height)).contains(&y.into())
            })
        };
        if self.ready.get(&can).is_some_and(covers)
            && self.using(can, |p: &ei::PointerAbsolute| p.motion_absolute(x as f32, y as f32))
        {
            self.at = Some((x, y));
            return;
        }
        // Without that it can only be pushed, so it must first be somewhere
        // known.
        let push = |state: &State, dx, dy| {
            state.using(DeviceCapability::Pointer, |p: &ei::Pointer| p.motion_relative(dx, dy))
        };
        let from = match self.at {
            Some(at) => at,
            None => {
                let Some(((dx, dy), at)) = corner(&self.monitors, &self.sides) else { return };
                push(self, dx, 0.0);
                push(self, 0.0, dy);
                at
            }
        };
        if push(self, (x - from.0) as f32, (y - from.1) as f32) {
            self.at = Some((x, y));
        }
    }

    fn key(&self, code: u16, down: bool) {
        let state = match down {
            true => ei::keyboard::KeyState::Press,
            false => ei::keyboard::KeyState::Released,
        };
        self.using(DeviceCapability::Keyboard, |k: &ei::Keyboard| k.key(code.into(), state));
    }
}

impl Hands {
    pub fn new(keys: Arc<Keys>) -> Hands {
        Hands { keys, state: Mutex::default() }
    }

    pub fn set_desk(&self, monitors: &[Monitor], sides: &[(Monitor, Side)]) {
        let mut state = lock(&self.state);
        state.monitors = monitors.to_vec();
        state.sides = sides.to_vec();
        state.at = None;
    }

    pub fn gain(&self, connection: Connection) {
        lock(&self.state).connection = Some(connection);
    }

    pub fn lose(&self) {
        let mut state = lock(&self.state);
        state.connection = None;
        state.ready.clear();
        state.at = None;
        state.held.clear();
    }

    pub fn on_event(&self, event: &EiEvent) {
        let mut state = lock(&self.state);
        match event {
            EiEvent::SeatAdded(added) => {
                added.seat.bind_capabilities(USED.into_iter().collect());
            }
            EiEvent::DeviceResumed(resumed) => {
                let device = &resumed.device;
                state.sequence = state.sequence.wrapping_add(1);
                device.device().start_emulating(resumed.serial, state.sequence);
                for can in USED.into_iter().filter(|can| device.has_capability(*can)) {
                    state.ready.insert(can, device.clone());
                }
            }
            EiEvent::DevicePaused(paused) => state.ready.retain(|_, d| *d != paused.device),
            EiEvent::DeviceRemoved(removed) => state.ready.retain(|_, d| *d != removed.device),
            _ => {}
        }
        if let Some(Err(error)) = state.connection.as_ref().map(Connection::flush) {
            log::debug!("the desktop took no input: {error}");
        }
    }
}

/// The thread that moves input holds one of these.
pub struct EiInject {
    pub hands: Arc<Hands>,
    pub shared: Arc<super::wayland::Shared>,
    pub asker: super::wayland::Asker,
}

impl Inject for EiInject {
    fn watched(&mut self, watched: bool) {
        // The user may have moved the pointer since we last knew.
        lock(&self.hands.state).at = None;
        self.shared.front.watched(watched);
        self.asker.ask(super::wayland::Do::Watched(watched));
    }

    fn move_to(&mut self, x: i32, y: i32) {
        lock(&self.hands.state).move_to(x, y);
    }

    fn button(&mut self, button: u8, down: bool) {
        let Some(code) = super::code_of(button) else { return };
        let to = match down {
            true => ei::button::ButtonState::Press,
            false => ei::button::ButtonState::Released,
        };
        let can = DeviceCapability::Button;
        lock(&self.hands.state).using(can, |b: &ei::Button| b.button(code, to));
    }

    fn scroll(&mut self, dx: i32, dy: i32) {
        // Down is positive here, and right.
        let can = DeviceCapability::Scroll;
        lock(&self.hands.state).using(can, |s: &ei::Scroll| s.scroll_discrete(-dx, -dy));
    }

    fn key(&mut self, usage: u16, down: bool, repeat: bool) {
        // A held key repeats by itself here.
        if let Some(code) = LINUX_CODES.code(usage).filter(|_| !repeat) {
            let mut state = lock(&self.hands.state);
            if down {
                state.held.insert(code);
            } else {
                state.held.remove(&code);
            }
            state.key(code, down);
        }
    }

    fn text(&mut self, text: &str) {
        let state = lock(&self.hands.state);
        if state.using(DeviceCapability::Text, |t: &ei::Text| t.utf8(text)) {
            return;
        }
        let mut lost = 0;
        for c in text.chars() {
            let strokes = self.hands.keys.strokes(c);
            lost += usize::from(strokes.is_empty());
            for (code, down) in strokes.into_iter().flat_map(|s| s.events(&state.held)) {
                state.key(code, down);
            }
        }
        if lost > 0 {
            // Never which: they were typed.
            log::info!("{lost} characters are not on this desktop's keyboard layout");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_finds_its_place_in_a_corner_with_nothing_past_it() {
        let one = Monitor::new(0, 0, 1920, 1080, 1.0);
        let two = Monitor::new(1920, 200, 1280, 720, 1.0);
        let at = |sides: &[(Monitor, Side)]| corner(&[one, two], sides);
        assert_eq!(at(&[]), Some(((FAR, FAR), (3199, 919))));
        assert_eq!(at(&[(two, Side::Right)]), Some(((-FAR, FAR), (0, 1079))));
        assert_eq!(at(&[(one, Side::Bottom)]), Some(((FAR, -FAR), (3199, 200))));
        assert_eq!(corner(&[], &[]), None);
    }
}
