//! The gate this device's own input goes through.

use std::collections::{BTreeSet, VecDeque};
use std::sync::{Mutex, MutexGuard, OnceLock};

use crate::keymap::{CAPS_LOCK, ESCAPE};
use crate::layout::{nearest, Monitor};
use crate::wire::{Key, Way, ALT, ALTGR, CTRL, SHIFT};

pub const HOTKEY: &str = "Ctrl+Alt+Shift+Esc";

/// What somebody did at this device.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Move {
        /// Where the pointer is, in this device's pixels.
        x: f64,
        y: f64,
        /// How far it was pushed, which an edge does not stop.
        dx: f64,
        dy: f64,
    },
    /// The same, with this device's main button held down here. Only at an edge
    /// and on a system whose drags can be taken.
    Drag {
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
    },
    /// The main button went down or up here, on such a system.
    Held(bool),
    Click {
        button: u8,
        down: bool,
        mods: u8,
    },
    /// 120 to a notch.
    Wheel {
        dx: f64,
        dy: f64,
    },
    /// Three fingers swiped on a trackpad.
    Swipe(Way),
    Key(Key),
    /// Someone used this device's own keyboard or mouse button. Says nothing
    /// about which key.
    Activity,
    /// The return hotkey. Input is already local again.
    Hotkey,
}

#[derive(Default)]
struct State {
    queue: VecDeque<Event>,
    scheduled: bool,
    remote: bool,
    watching: bool,
    drags: bool,
    monitors: Vec<Monitor>,
    keys_away: BTreeSet<u16>,
    buttons_away: BTreeSet<u8>,
    buttons_here: BTreeSet<u8>,
}

type Call = Box<dyn Fn() + Send + Sync>;

/// Decides, inside the hook, whether an event stays on this device.
///
/// A hook that answers slowly is disabled by the system, so this only looks at
/// its own state, queues and returns. The return hotkey is handled here, so it
/// works however stuck the rest of the app is.
///
/// A release goes where its press went: a key pressed here and let go while
/// the pointer is away is released here too, and one pressed away never
/// reaches this device.
#[derive(Default)]
pub struct Gate {
    state: Mutex<State>,
    wake: OnceLock<Call>,
    on_hotkey: OnceLock<Call>,
}

impl State {
    fn put(&mut self, event: Event) -> bool {
        match (self.queue.back_mut(), event) {
            (Some(Event::Move { x, y, dx, dy }), Event::Move { x: nx, y: ny, dx: mx, dy: my })
            | (Some(Event::Drag { x, y, dx, dy }), Event::Drag { x: nx, y: ny, dx: mx, dy: my }) => {
                (*x, *y) = (nx, ny);
                *dx += mx;
                *dy += my;
            }
            (Some(Event::Wheel { dx, dy }), Event::Wheel { dx: mx, dy: my }) => {
                *dx += mx;
                *dy += my;
            }
            (Some(Event::Activity), Event::Activity) => {}
            (_, event) => self.queue.push_back(event),
        }
        !std::mem::replace(&mut self.scheduled, true)
    }

    fn at_edge(&self, x: f64, y: f64, dx: f64, dy: f64) -> bool {
        let Some(m) = nearest(&self.monitors, x, y) else { return false };
        (dx < 0.0 && x < m.x as f64 + 1.5)
            || (dx > 0.0 && x >= (m.x + m.w) as f64 - 1.5)
            || (dy < 0.0 && y < m.y as f64 + 1.5)
            || (dy > 0.0 && y >= (m.y + m.h) as f64 - 1.5)
    }
}

impl Gate {
    /// `wake` schedules a call of [`Gate::drain`]. `on_hotkey` gives the
    /// pointer back at once, on the hook's thread. Both are set once, before
    /// the hook starts.
    pub fn connect(
        &self,
        wake: impl Fn() + Send + Sync + 'static,
        on_hotkey: impl Fn() + Send + Sync + 'static,
    ) {
        let _ = self.wake.set(Box::new(wake));
        let _ = self.on_hotkey.set(Box::new(on_hotkey));
    }

    /// A panic elsewhere must not leave the keyboard dead, so a poisoned lock
    /// is used as it is.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn put(&self, mut state: MutexGuard<'_, State>, event: Event) {
        let wake = state.put(event);
        drop(state);
        if let (true, Some(call)) = (wake, self.wake.get()) {
            call();
        }
    }

    pub fn drain(&self) -> VecDeque<Event> {
        let mut state = self.state();
        state.scheduled = false;
        std::mem::take(&mut state.queue)
    }

    /// Whether input is going to another device.
    pub fn remote(&self) -> bool {
        self.state().remote
    }

    pub fn set_remote(&self, remote: bool) {
        self.state().remote = remote;
    }

    /// The system gave the keyboard and mouse back by itself, as if the return
    /// hotkey had been pressed.
    pub fn taken_back(&self) {
        let mut state = self.state();
        if !std::mem::replace(&mut state.remote, false) {
            return;
        }
        drop(state);
        if let Some(call) = self.on_hotkey.get() {
            call();
        }
        self.put(self.state(), Event::Hotkey);
    }

    /// Whether another device controls this one, so any local use matters.
    pub fn watching(&self) -> bool {
        self.state().watching
    }

    pub fn set_watching(&self, watching: bool) {
        self.state().watching = watching;
    }

    /// Whether this system can say what is dragged, so that a push against an
    /// edge matters with the button held too.
    pub fn set_drags(&self, drags: bool) {
        self.state().drags = drags;
    }

    /// The main button, pressed here, now counts as pressed on another device:
    /// its release stays from this one. Not if it was let go meanwhile, which
    /// the queue may not have told yet: says whether it was still held.
    pub fn send_button_away(&self) -> bool {
        let mut state = self.state();
        let held = state.buttons_here.remove(&1);
        if held {
            state.buttons_away.insert(1);
        }
        held
    }

    pub fn set_monitors(&self, monitors: Vec<Monitor>) {
        self.state().monitors = monitors;
    }

    /// Keys and buttons pressed while remote and not yet released.
    pub fn held_away(&self) -> (Vec<u16>, Vec<u8>) {
        let state = self.state();
        let keys = state.keys_away.iter().copied().collect();
        (keys, state.buttons_away.iter().copied().collect())
    }

    // Each returns whether to keep the event from this device.

    pub fn moved(&self, x: f64, y: f64, dx: f64, dy: f64) -> bool {
        let state = self.state();
        let remote = state.remote;
        let at_edge = state.at_edge(x, y, dx, dy);
        if remote || state.watching || (state.buttons_here.is_empty() && at_edge) {
            self.put(state, Event::Move { x, y, dx, dy });
        } else if state.drags && at_edge && state.buttons_here.iter().eq(&[1]) {
            self.put(state, Event::Drag { x, y, dx, dy });
        }
        remote
    }

    pub fn button(&self, button: u8, down: bool, mods: u8) -> bool {
        let mut state = self.state();
        if down {
            if state.remote {
                state.buttons_away.insert(button);
                self.put(state, Event::Click { button, down, mods });
                return true;
            }
            state.buttons_here.insert(button);
            if state.watching {
                self.put(state, Event::Activity);
            } else if state.drags && button == 1 {
                self.put(state, Event::Held(true));
            }
            return false;
        }
        let away = state.buttons_away.remove(&button);
        let here = state.buttons_here.remove(&button);
        // One pressed away may hold files that were carried back here.
        if state.remote || (away && button == 1) {
            self.put(state, Event::Click { button, down, mods });
        } else if here && state.drags && button == 1 {
            self.put(state, Event::Held(false));
        }
        away
    }

    pub fn wheel(&self, dx: f64, dy: f64) -> bool {
        let state = self.state();
        let remote = state.remote;
        if remote {
            self.put(state, Event::Wheel { dx, dy });
        } else if state.watching {
            self.put(state, Event::Activity);
        }
        remote
    }

    pub fn swipe(&self, way: Way) -> bool {
        let state = self.state();
        let remote = state.remote;
        if remote {
            self.put(state, Event::Swipe(way));
        } else if state.watching {
            self.put(state, Event::Activity);
        }
        remote
    }

    pub fn key(&self, key: Key) -> bool {
        let usage = key.usage;
        if usage == CAPS_LOCK {
            return false; // each keyboard keeps its own
        }
        let mut state = self.state();
        if !key.down {
            let away = state.keys_away.remove(&usage);
            if state.remote {
                self.put(state, Event::Key(key));
            }
            return away;
        }
        let held = CTRL | SHIFT;
        if state.remote
            && usage == ESCAPE
            && key.mods & held == held
            && key.mods & (ALT | ALTGR) != 0
        {
            state.keys_away.insert(usage);
            state.remote = false;
            drop(state);
            if let Some(call) = self.on_hotkey.get() {
                call();
            }
            self.put(self.state(), Event::Hotkey);
            return true;
        }
        if key.repeat {
            let remote = state.remote;
            let away = state.keys_away.contains(&usage);
            if away && remote {
                self.put(state, Event::Key(key));
            }
            return away || remote; // or held since before the pointer left
        }
        if state.remote {
            state.keys_away.insert(usage);
            self.put(state, Event::Key(key));
            return true;
        }
        state.keys_away.remove(&usage);
        if state.watching {
            self.put(state, Event::Activity);
        }
        false
    }
}
