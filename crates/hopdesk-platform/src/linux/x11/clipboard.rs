//! The X11 clipboard. The program that copied keeps the data and hands it over
//! when asked, so a thread here answers for what we put there.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::xfixes::{ConnectionExt as _, SelectionEventMask};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConnectionExt as _,
    CreateWindowAux, EventMask, PropMode, Property, SelectionNotifyEvent, SelectionRequestEvent,
    Window, WindowClass, SELECTION_NOTIFY_EVENT,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::CURRENT_TIME;

use super::super::board::{bytes_of, choose, clip_of, MOST, PATIENCE, PNG, TEXT};
use super::Failed;
use crate::{lock, Clip, Clipboard};

/// More than this goes in parts.
const PART: usize = 200 * 1024;

x11rb::atom_manager! {
    pub Atoms: AtomsCookie {
        CLIPBOARD,
        TARGETS,
        INCR,
        HOPDESK_CLIP,
        HOPDESK_STOP,
    }
}

#[derive(Default)]
struct State {
    change: i64,
    ours: Option<Clip>,
}

struct Desk {
    conn: RustConnection,
    window: Window,
    atoms: Atoms,
}

pub struct XClipboard {
    /// The thread answers on this one.
    owner: Arc<Desk>,
    state: Arc<Mutex<State>>,
    /// Whoever reads asks on this one, so that an answer cannot be missed.
    reader: Mutex<Desk>,
}

/// Data on its way to a program, by its window and property.
type Leaving = HashMap<(Window, Atom), (Atom, Vec<u8>, usize)>;

impl Desk {
    fn new() -> Result<Desk, Failed> {
        let (conn, screen) = RustConnection::connect(None)
            .map_err(|_| x11rb::errors::ConnectionError::UnknownError)?;
        let root = conn.setup().roots[screen].root;
        let atoms = Atoms::new(&conn)?.reply()?;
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
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?;
        conn.xfixes_query_version(5, 0)?.reply()?;
        conn.flush()?;
        Ok(Desk { conn, window, atoms })
    }

    fn atom(&self, name: &str) -> Result<Atom, Failed> {
        Ok(self.conn.intern_atom(false, name.as_bytes())?.reply()?.atom)
    }

    // -- reading ------------------------------------------------------------

    fn wait<T>(
        &self,
        until: Instant,
        want: impl Fn(&Event) -> Option<T>,
    ) -> Result<Option<T>, Failed> {
        loop {
            while let Some(event) = self.conn.poll_for_event()? {
                if let Some(found) = want(&event) {
                    return Ok(Some(found));
                }
            }
            if Instant::now() >= until {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn take(&self) -> Result<(Atom, Vec<u8>), Failed> {
        let property = self.atoms.HOPDESK_CLIP;
        let most = (MOST / 4) as u32 + 1;
        let got = self.conn.get_property(true, self.window, property, AtomEnum::ANY, 0, most)?;
        let got = got.reply()?;
        Ok((got.type_, got.value))
    }

    /// Asks whoever has the clipboard for it as `target`.
    fn convert(&self, target: Atom) -> Result<Option<Vec<u8>>, Failed> {
        let until = Instant::now() + PATIENCE;
        let property = self.atoms.HOPDESK_CLIP;
        self.conn.delete_property(self.window, property)?;
        self.conn.convert_selection(
            self.window,
            self.atoms.CLIPBOARD,
            target,
            property,
            CURRENT_TIME,
        )?;
        self.conn.flush()?;
        let answered = self.wait(until, |event| match event {
            Event::SelectionNotify(e) if e.target == target => Some(e.property != x11rb::NONE),
            _ => None,
        })?;
        if answered != Some(true) {
            return Ok(None);
        }
        let (kind, data) = self.take()?;
        if kind != self.atoms.INCR {
            return Ok(Some(data));
        }
        // It comes in parts: each time we take one, the next is put there.
        let mut all = Vec::new();
        loop {
            self.conn.flush()?;
            let next = self.wait(until, |event| match event {
                Event::PropertyNotify(e)
                    if e.atom == property && e.state == Property::NEW_VALUE =>
                {
                    Some(())
                }
                _ => None,
            })?;
            if next.is_none() || all.len() as u64 > MOST {
                return Ok(None);
            }
            let (_, part) = self.take()?;
            if part.is_empty() {
                return Ok(Some(all));
            }
            all.extend(part);
        }
    }

    fn read(&self) -> Result<Option<Clip>, Failed> {
        let Some(raw) = self.convert(self.atoms.TARGETS)? else { return Ok(None) };
        let atoms = raw.as_chunks::<4>().0.iter().map(|b| u32::from_ne_bytes(*b)).take(256);
        let asked: Vec<_> = atoms.map(|a| self.conn.get_atom_name(a)).collect::<Result<_, _>>()?;
        let names = asked.into_iter().filter_map(|cookie| cookie.reply().ok());
        let offered: Vec<String> =
            names.map(|r| String::from_utf8_lossy(&r.name).into_owned()).collect();
        let Some(kind) = choose(&offered) else { return Ok(None) };
        let data = self.convert(self.atom(kind)?)?;
        Ok(data.and_then(|data| clip_of(kind, data)))
    }

    // -- answering ----------------------------------------------------------

    fn answer(
        &self,
        ask: &SelectionRequestEvent,
        ours: Option<&Clip>,
        leaving: &mut Leaving,
    ) -> Result<(), Failed> {
        // Old programs leave the property out and mean the target.
        let property = if ask.property == x11rb::NONE { ask.target } else { ask.property };
        let kinds: &[&str] = match ours {
            Some(Clip::Text(_)) => &TEXT,
            Some(Clip::Png(_)) => &[PNG],
            None => &[],
        };
        let mut given = false;
        if ask.target == self.atoms.TARGETS {
            let mut all = vec![self.atoms.TARGETS];
            for kind in kinds {
                all.push(self.atom(kind)?);
            }
            let (mode, kind) = (PropMode::REPLACE, AtomEnum::ATOM);
            self.conn.change_property32(mode, ask.requestor, property, kind, &all)?;
            given = !kinds.is_empty();
        } else {
            for kind in kinds {
                if self.atom(kind)? != ask.target {
                    continue;
                }
                let Some(data) = ours.and_then(|clip| bytes_of(clip, kind)) else { break };
                let mode = PropMode::REPLACE;
                if data.len() <= PART.min(self.conn.maximum_request_bytes() / 2) {
                    self.conn.change_property8(mode, ask.requestor, property, ask.target, &data)?;
                } else {
                    let watch =
                        ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
                    self.conn.change_window_attributes(ask.requestor, &watch)?;
                    let size = [data.len() as u32];
                    let incr = self.atoms.INCR;
                    self.conn.change_property32(mode, ask.requestor, property, incr, &size)?;
                    leaving.insert((ask.requestor, property), (ask.target, data, 0));
                }
                given = true;
                break;
            }
        }
        let note = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: ask.time,
            requestor: ask.requestor,
            selection: ask.selection,
            target: ask.target,
            property: if given { property } else { x11rb::NONE },
        };
        self.conn.send_event(false, ask.requestor, EventMask::NO_EVENT, note)?;
        self.conn.flush()?;
        Ok(())
    }

    /// The other program took a part: give it the next, and an empty one last.
    fn next_part(&self, to: (Window, Atom), leaving: &mut Leaving) -> Result<(), Failed> {
        let Some((kind, data, at)) = leaving.get_mut(&to) else { return Ok(()) };
        let end = (*at + PART).min(data.len());
        let part = &data[*at..end];
        self.conn.change_property8(PropMode::REPLACE, to.0, to.1, *kind, part)?;
        self.conn.flush()?;
        if part.is_empty() {
            leaving.remove(&to);
        } else {
            *at = end;
        }
        Ok(())
    }

    fn serve(&self, state: &Mutex<State>) -> Result<(), Failed> {
        let mut leaving = Leaving::new();
        loop {
            match self.conn.wait_for_event()? {
                Event::ClientMessage(e) if e.type_ == self.atoms.HOPDESK_STOP => return Ok(()),
                Event::XfixesSelectionNotify(e) => {
                    if e.owner != self.window {
                        let mut state = lock(state);
                        state.change += 1;
                        state.ours = None;
                    }
                }
                Event::SelectionRequest(ask) => {
                    let ours = lock(state).ours.clone();
                    self.answer(&ask, ours.as_ref(), &mut leaving)?;
                }
                Event::PropertyNotify(e) if e.state == Property::DELETE => {
                    self.next_part((e.window, e.atom), &mut leaving)?;
                }
                Event::DestroyNotify(e) => leaving.retain(|(window, _), _| *window != e.window),
                _ => {}
            }
        }
    }
}

impl XClipboard {
    pub fn new() -> Result<XClipboard, Failed> {
        let owner = Arc::new(Desk::new()?);
        let state = Arc::<Mutex<State>>::default();
        let mask = SelectionEventMask::SET_SELECTION_OWNER
            | SelectionEventMask::SELECTION_WINDOW_DESTROY
            | SelectionEventMask::SELECTION_CLIENT_CLOSE;
        owner.conn.xfixes_select_selection_input(owner.window, owner.atoms.CLIPBOARD, mask)?;
        owner.conn.flush()?;
        let (desk, shared) = (owner.clone(), state.clone());
        std::thread::Builder::new()
            .name("x11 clipboard".into())
            .spawn(move || {
                if let Err(error) = desk.serve(&shared) {
                    log::info!("the clipboard is not shared any more: {error}");
                }
            })
            .map_err(x11rb::errors::ConnectionError::from)?;
        Ok(XClipboard { owner, state, reader: Mutex::new(Desk::new()?) })
    }
}

impl Drop for XClipboard {
    fn drop(&mut self) {
        let Desk { conn, window, atoms } = &*self.owner;
        let stop = ClientMessageEvent::new(32, *window, atoms.HOPDESK_STOP, [0; 5]);
        let _ = conn.send_event(false, *window, EventMask::NO_EVENT, stop);
        let _ = conn.flush();
    }
}

impl Clipboard for XClipboard {
    fn change(&self) -> i64 {
        lock(&self.state).change
    }

    fn read(&self) -> Option<Clip> {
        if let Some(ours) = &lock(&self.state).ours {
            return Some(ours.clone());
        }
        lock(&self.reader).read().unwrap_or_else(|error| {
            log::info!("the clipboard was not read: {error}");
            None
        })
    }

    fn write(&self, clip: &Clip) {
        let Desk { conn, window, atoms } = &*self.owner;
        {
            // Counted before this returns: the app takes the number after it
            // for this change, and a later one for the user's.
            let mut state = lock(&self.state);
            state.ours = Some(clip.clone());
            state.change += 1;
        }
        let set = conn.set_selection_owner(*window, atoms.CLIPBOARD, CURRENT_TIME);
        let done = set.and_then(|_| conn.flush());
        if let Err(error) = done {
            log::info!("the clipboard was not written: {error}");
        }
    }
}
