//! A computer made of variables, for tests and for `hopdesk run --virtual`.
//!
//! It captures nothing. What other devices do to it is kept in memory and
//! shown on the settings page as a pretend screen.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};

use hopdesk_core::keymap::{is_modifier, name_of, named};
use hopdesk_core::layout::Monitor;
use hopdesk_core::wire::Os;

use crate::{lock, Clip, Clipboard, Dragging, Inject, May, Platform, Shell, Step, Taken};

const KEEP: usize = 400;

/// Something another device did here.
#[derive(Clone, Debug, PartialEq)]
pub enum Did {
    Move(i32, i32),
    Button(u8, bool),
    Scroll(i32, i32),
    Key(u16, bool),
    Text(String),
}

#[derive(Clone, Default)]
pub struct Seen {
    pub log: Vec<Did>,
    pub pointer: (i32, i32),
    pub keys: BTreeSet<u16>,
    pub buttons: BTreeSet<u8>,
    pub scrolled: (i32, i32),
    /// What was typed.
    pub screen: String,
    /// The files that hang on the pointer, and those that were dropped.
    pub dragged: Vec<PathBuf>,
    pub dropped: Vec<PathBuf>,
}

#[derive(Default)]
struct State {
    seen: Seen,
    monitors: Vec<Monitor>,
    grabbed: bool,
    put_back_at: Option<(i32, i32)>,
    layout: Option<HashMap<(u16, bool), String>>,
    app: String,
    secure: Option<String>,
    stopped: bool,
    broken: bool,
    /// No drag begins; whether the answer is kept.
    no_drags: Option<bool>,
}

pub struct Fake {
    os: Os,
    state: Arc<(Mutex<State>, Condvar)>,
    pub board: Arc<FakeClipboard>,
}

impl Fake {
    pub fn new(os: Os, monitors: Vec<Monitor>) -> Fake {
        let state = State { monitors, ..State::default() };
        Fake { os, state: Arc::new((Mutex::new(state), Condvar::new())), board: Arc::default() }
    }

    pub fn seen(&self) -> Seen {
        lock(&self.state.0).seen.clone()
    }

    pub fn grabbed(&self) -> bool {
        lock(&self.state.0).grabbed
    }

    /// Where the pointer was last given back.
    pub fn put_back_at(&self) -> Option<(i32, i32)> {
        lock(&self.state.0).put_back_at
    }

    pub fn set_monitors(&self, monitors: Vec<Monitor>) {
        lock(&self.state.0).monitors = monitors;
    }

    pub fn set_layout(&self, layout: HashMap<(u16, bool), String>) {
        lock(&self.state.0).layout = Some(layout);
    }

    pub fn set_app(&self, app: &str) {
        lock(&self.state.0).app = app.to_owned();
    }

    /// What a person who drags files here has on the pointer.
    pub fn drag(&self, files: Vec<PathBuf>) {
        lock(&self.state.0).seen.dragged = files;
    }

    /// From now on no drag begins here, and nobody is told: the answer is
    /// dropped or, when `silent`, kept for ever.
    pub fn break_drags(&self, silent: bool) {
        lock(&self.state.0).no_drags = Some(silent);
    }

    /// Makes the next typed text panic, to see what the app does then.
    pub fn set_broken(&self) {
        lock(&self.state.0).broken = true;
    }

    pub fn set_secure(&self, why: Option<&str>) {
        lock(&self.state.0).secure = why.map(str::to_owned);
    }
}

fn typed(state: &State, usage: u16, shift: bool) -> String {
    if let Some(layout) = &state.layout {
        return layout.get(&(usage, shift)).cloned().unwrap_or_default();
    }
    let plain = match name_of(usage) {
        _ if Some(usage) == named("Space") => return " ".into(),
        Some(name) if name.len() == 1 => name.to_lowercase(),
        _ => return String::new(),
    };
    if !shift {
        return plain;
    }
    let (from, to) = ("1234567890-=[]\\;'`,./", "!@#$%^&*()_+{}|:\"~<>?");
    match from.find(&plain) {
        Some(at) => to[at..=at].to_owned(),
        None => plain.to_uppercase(),
    }
}

struct FakeInject(Arc<(Mutex<State>, Condvar)>);

impl State {
    fn note(&mut self, did: Did) {
        self.seen.log.push(did);
        let extra = self.seen.log.len().saturating_sub(KEEP);
        self.seen.log.drain(..extra);
    }

    fn show(&mut self, text: &str) {
        self.seen.screen.push_str(text);
        while self.seen.screen.chars().count() > KEEP {
            self.seen.screen.remove(0);
        }
    }
}

impl Inject for FakeInject {
    fn move_to(&mut self, x: i32, y: i32) {
        let mut state = lock(&self.0 .0);
        state.seen.pointer = (x, y);
        state.note(Did::Move(x, y));
    }

    fn button(&mut self, button: u8, down: bool) {
        let mut state = lock(&self.0 .0);
        if down {
            state.seen.buttons.insert(button);
        } else {
            state.seen.buttons.remove(&button);
            if button == 1 && !state.seen.dragged.is_empty() {
                state.seen.dropped = std::mem::take(&mut state.seen.dragged);
            }
        }
        state.note(Did::Button(button, down));
    }

    fn scroll(&mut self, dx: i32, dy: i32) {
        let mut state = lock(&self.0 .0);
        state.seen.scrolled.0 += dx;
        state.seen.scrolled.1 += dy;
        state.note(Did::Scroll(dx, dy));
    }

    fn key(&mut self, usage: u16, down: bool, _repeat: bool) {
        let mut state = lock(&self.0 .0);
        if down {
            state.seen.keys.insert(usage);
        } else {
            state.seen.keys.remove(&usage);
        }
        state.note(Did::Key(usage, down));
        if !down {
            return;
        }
        let mods = state.seen.keys.iter().filter(|u| is_modifier(**u));
        let kinds: BTreeSet<u16> = mods.map(|u| u & 3).collect();
        if Some(usage) == named("Backspace") {
            state.seen.screen.pop();
        } else if Some(usage) == named("Enter") {
            state.show("\n");
        } else if kinds.iter().all(|kind| *kind == 1) {
            let text = typed(&state, usage, !kinds.is_empty());
            state.show(&text);
        }
    }

    fn text(&mut self, text: &str) {
        let mut state = lock(&self.0 .0);
        assert!(!state.broken, "broken for a test");
        state.note(Did::Text(text.to_owned()));
        state.show(text);
    }
}

#[derive(Default)]
pub struct FakeClipboard(Mutex<(i64, Option<Clip>, bool)>);

impl FakeClipboard {
    /// What a person at this computer does with Ctrl+C.
    pub fn copy(&self, clip: Clip, secret: bool) {
        let mut state = lock(&self.0);
        *state = (state.0 + 1, Some(clip), secret);
    }
}

impl Clipboard for FakeClipboard {
    fn change(&self) -> i64 {
        lock(&self.0).0
    }

    fn read(&self) -> Option<Clip> {
        let state = lock(&self.0);
        state.1.clone().filter(|_| !state.2)
    }

    fn write(&self, clip: &Clip) {
        self.copy(clip.clone(), false);
    }
}

impl Platform for Fake {
    fn os(&self) -> Os {
        self.os
    }

    fn monitors(&self) -> Vec<Monitor> {
        lock(&self.state.0).monitors.clone()
    }

    fn permission(&self) -> Option<String> {
        None
    }

    fn ask_permission(&self) {}

    fn blocked(&self) -> Option<String> {
        lock(&self.state.0).secure.clone()
    }

    fn start_capture(&self) -> Result<(), String> {
        Ok(())
    }

    fn stop_capture(&self) {}

    fn grab(&self) {
        lock(&self.state.0).grabbed = true;
    }

    fn ungrab(&self, x: i32, y: i32) {
        let mut state = lock(&self.state.0);
        state.grabbed = false;
        state.put_back_at = Some((x, y));
    }

    fn injector(&self) -> Box<dyn Inject> {
        Box::new(FakeInject(self.state.clone()))
    }

    fn typed(&self, usage: u16, shift: bool) -> String {
        typed(&lock(&self.state.0), usage, shift)
    }

    fn front_app(&self) -> String {
        lock(&self.state.0).app.clone()
    }

    fn clipboard(&self) -> Arc<dyn Clipboard> {
        self.board.clone()
    }

    fn can_drag(&self) -> bool {
        true
    }

    fn take_drag(&self, may: May, done: Taken) {
        let files = lock(&self.state.0).seen.dragged.clone();
        if files.is_empty() || !may(&files) {
            return done(None);
        }
        lock(&self.state.0).seen.dragged.clear();
        done(Some(files));
    }

    fn cancel_drag(&self, done: Box<dyn FnOnce() + Send>) {
        lock(&self.state.0).seen.dragged.clear();
        done();
    }

    fn start_drag(&self, files: Vec<PathBuf>, _at: (i32, i32), _own: bool, step: Step) {
        match lock(&self.state.0).no_drags {
            Some(true) => return std::mem::forget(step),
            Some(false) => return,
            None => {}
        }
        step(Dragging::Press);
        lock(&self.state.0).seen.dragged = files;
        step(Dragging::Began);
    }

    fn pointer(&self) -> (i32, i32) {
        lock(&self.state.0).seen.pointer
    }

    fn hurry(&self) {}

    fn run(&self, _app: Arc<dyn Shell>) {
        let mut state = lock(&self.state.0);
        while !state.stopped {
            state = self.state.1.wait(state).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    fn quit(&self) {
        lock(&self.state.0).stopped = true;
        self.state.1.notify_all();
    }

    fn fake(&self) -> Option<&Fake> {
        Some(self)
    }
}
