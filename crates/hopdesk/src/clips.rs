//! Copied text, pictures and files follow the pointer.
//!
//! On a thread of its own: macOS may ask the user before an app reads the
//! clipboard, and waits for them, and a large picture takes a while to seal.
//! It travels as ordinary sealed messages, apart from input.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::prelude::{Engine, BASE64_STANDARD};
use hopdesk_platform::{Clip, Clipboard};
use serde_json::{json, Value};

use crate::files::{self, Packer, Unpacker};
use crate::lock;

/// The engine takes 256 KiB in a message, and this leaves room for the
/// wrapping.
const ONE_MESSAGE: usize = 250 * 1024;
/// More goes in parts, to devices that know them.
const PART: usize = 120 * 1024;
/// Parts on their way at once. Few, so that the pointer, which shares the
/// Wi-Fi, does not wait behind them.
const WINDOW: usize = 2;
/// Files are larger. The engine saves its keys for each message, which takes
/// longer than sending it, so there are fewer: larger parts, and an answer to
/// a few of them at once.
const FILE_PART: usize = 180 * 1024;
const FILE_WINDOW: usize = 4;
const FILE_ANSWER: usize = 2;
/// Dragged files that the other device has said nothing of for this long do not
/// hold up what is copied. An older one where sharing is off never answers.
const SILENT: Duration = Duration::from_secs(10);
pub const MOST: usize = 24 * 1024 * 1024;
/// How many copies of files from other devices stay on the disk.
pub const KEPT: usize = 2;

pub enum Job {
    /// The pointer went to this device: send it what it has not had.
    Offer(String),
    /// Files that were dragged here go to this device, for a session.
    Haul(String, u32, Vec<PathBuf>),
    /// Files dragged from another device that found no place to drop.
    Keep(Vec<PathBuf>),
    /// Nobody here waits any more for the files that this device sends for a
    /// session.
    Unwanted(String, u32),
    /// A whole text.
    Text(String, String),
    Part(String, Value),
    /// This device took a part of ours.
    Got(String, Value),
    /// This device takes parts, and maybe files.
    Able(String, bool),
    /// This device gave up a copy: its own, or one of ours.
    GaveUp(String, Value),
    Forget(String),
    Enable(bool),
    Stop,
}

/// How a copy of files goes, for the user to see.
#[derive(Clone, Debug, PartialEq)]
pub enum Moving {
    To(String, usize, u64),
    From(String, usize, u64),
    TooMuch,
    Failed,
    /// The system does not let this app read them, in this folder of the
    /// user's if it is one that the system guards.
    Barred(Option<&'static str>),
    /// They were dragged here, and are on the clipboard instead.
    Kept,
}

/// Which of the folders that macOS guards by themselves a file is in.
fn guarded(path: &Path) -> Option<&'static str> {
    let home = std::env::home_dir()?;
    ["Desktop", "Documents", "Downloads"].into_iter().find(|name| path.starts_with(home.join(name)))
}

pub fn trouble(error: &io::Error, paths: &[PathBuf]) -> Moving {
    trouble_in(error, paths.first().and_then(|path| guarded(path)))
}

fn trouble_in(error: &io::Error, folder: Option<&'static str>) -> Moving {
    // Never which file: a name says a lot.
    log::info!("the files were not sent: {}", error.kind());
    match error.kind() {
        io::ErrorKind::FileTooLarge => Moving::TooMuch,
        io::ErrorKind::PermissionDenied => Moving::Barred(folder),
        _ => Moving::Failed,
    }
}

/// Who takes parts, and whether files too.
pub type Able = Arc<Mutex<HashMap<String, bool>>>;

type Dropped = Box<dyn Fn(&str, u32, Vec<PathBuf>) + std::marker::Send>;
type Lost = Box<dyn Fn(&str, u32) + std::marker::Send>;
type Send = Box<dyn Fn(&str, Value) -> Result<(), String> + std::marker::Send>;

pub struct Clips {
    board: Arc<dyn Clipboard>,
    send: Send,
    /// The device whose screen the pointer is on.
    controlling: Box<dyn Fn() -> Option<String> + std::marker::Send>,
    enabled: bool,
    seen: Option<i64>,
    version: u64,
    sent: HashMap<String, u64>,
    pub able: Able,
    leaving: Option<Leaving>,
    coming: HashMap<String, Coming>,
    /// The last session whose files are not wanted from each device, for when
    /// that is known before the first of them comes.
    unwanted: HashMap<String, u32>,
    next_id: u32,
    /// Where files from other devices are kept, for a paste to find them.
    folder: PathBuf,
    /// The folders in there that a paste may still need.
    kept: Vec<PathBuf>,
    pub moving: Arc<Mutex<Option<Moving>>>,
    /// Told of files that were dragged to this device: from which, and in which
    /// session.
    pub dropped: Dropped,
    /// Told when files that a session dragged here from a device will not come.
    pub lost: Lost,
}

enum Out {
    Bytes(&'static str, Vec<u8>),
    Files(Packer),
}

struct Leaving {
    peer: String,
    id: u32,
    out: Out,
    of: usize,
    next: usize,
    taken: usize,
    /// When the other device last answered, or this began.
    heard: Instant,
    /// The session that dragged these, if nobody copied them.
    drag: Option<u32>,
    folder: Option<&'static str>,
}

enum In {
    Bytes(Vec<u8>),
    Files(Unpacker, PathBuf, usize),
}

struct Coming {
    id: u64,
    of: usize,
    parts: usize,
    into: In,
    /// What the clipboard was when it began. When the user copies something
    /// here meanwhile, that is what they want.
    change: i64,
    drag: Option<u32>,
}

impl Leaving {
    fn new(peer: &str, id: u32, out: Out) -> Leaving {
        let of = match &out {
            Out::Bytes(_, data) => data.len().div_ceil(PART),
            Out::Files(packer) => packer.length.div_ceil(FILE_PART as u64) as usize,
        };
        let (peer, heard) = (peer.to_owned(), Instant::now());
        Leaving { peer, id, out, of, next: 0, taken: 0, heard, drag: None, folder: None }
    }

    /// The next part, as the message it goes in.
    fn part(&mut self) -> io::Result<Value> {
        let mut body = json!({ "t": "part", "id": self.id, "n": self.next, "of": self.of });
        let data = match &mut self.out {
            Out::Bytes(kind, data) => {
                body["kind"] = (*kind).into();
                let start = self.next * PART;
                BASE64_STANDARD.encode(&data[start..(start + PART).min(data.len())])
            }
            Out::Files(packer) => {
                body["kind"] = "files".into();
                body["count"] = packer.count.into();
                if let Some(session) = self.drag {
                    body["drag"] = session.into();
                }
                BASE64_STANDARD.encode(packer.next(FILE_PART)?)
            }
        };
        body["data"] = data.into();
        self.next += 1;
        Ok(body)
    }
}

fn percent(done: usize, of: usize) -> u64 {
    (done * 100 / of.max(1)) as u64
}

impl Clips {
    pub fn new(
        board: Arc<dyn Clipboard>,
        enabled: bool,
        send: Send,
        controlling: Box<dyn Fn() -> Option<String> + std::marker::Send>,
        folder: PathBuf,
    ) -> Clips {
        // From an earlier run.
        let _ = std::fs::remove_dir_all(&folder);
        Clips {
            board,
            send,
            controlling,
            enabled,
            seen: None,
            version: 0,
            sent: HashMap::new(),
            able: Able::default(),
            leaving: None,
            coming: HashMap::new(),
            unwanted: HashMap::new(),
            next_id: 0,
            folder,
            kept: Vec::new(),
            moving: Arc::default(),
            dropped: Box::new(|_, _, _| ()),
            lost: Box::new(|_, _| ()),
        }
    }

    pub fn run(mut self, jobs: &Receiver<Job>) {
        while let Ok(job) = jobs.recv() {
            if matches!(job, Job::Stop) {
                self.coming.clear();
                let _ = std::fs::remove_dir_all(&self.folder);
                return;
            }
            self.act(job);
        }
    }

    fn act(&mut self, job: Job) {
        match job {
            Job::Offer(peer) => self.offer(&peer),
            Job::Haul(peer, session, files) => self.haul(&peer, session, &files),
            Job::Keep(files) => {
                self.board.write(&Clip::Files(files));
                // For a paste here. The others have them, or did not ask.
                self.seen = Some(self.board.change());
                self.version += 1;
                self.sent = lock(&self.able).keys().map(|p| (p.clone(), self.version)).collect();
                self.show(Some(Moving::Kept));
            }
            Job::Unwanted(peer, session) => {
                if let Some(coming) = self.coming.remove(&peer) {
                    if coming.drag == Some(session) {
                        self.not_wanted(&peer, coming.id);
                        self.show(None);
                    } else {
                        self.coming.insert(peer.clone(), coming);
                    }
                }
                self.unwanted.insert(peer, session);
            }
            Job::Text(peer, text) => {
                if !text.is_empty() && text.len() <= MOST {
                    self.receive(&peer, &Clip::Text(text));
                }
            }
            Job::Part(peer, body) => self.on_part(peer, &body),
            Job::Got(peer, body) => self.on_got(&peer, &body),
            Job::Able(peer, files) => {
                lock(&self.able).insert(peer, files);
            }
            Job::GaveUp(peer, body) => self.on_gave_up(&peer, &body),
            Job::Forget(peer) => {
                self.sent.remove(&peer);
                self.unwanted.remove(&peer);
                lock(&self.able).remove(&peer);
                let came = self.coming.remove(&peer);
                let left = self.leaving.take_if(|l| l.peer == peer).is_some();
                if came.is_some() || left {
                    self.show(None);
                }
                self.lose(&peer, came.and_then(|c| c.drag));
            }
            Job::Enable(on) => {
                self.enabled = on;
                if !on {
                    self.give_up();
                    self.show(None);
                    for (peer, coming) in std::mem::take(&mut self.coming) {
                        if coming.drag.is_some() {
                            self.turn_away(&peer, coming.id);
                        }
                        self.lose(&peer, coming.drag);
                    }
                }
            }
            Job::Stop => {}
        }
    }

    fn show(&self, moving: Option<Moving>) {
        *lock(&self.moving) = moving;
    }

    /// Tells a device to stop what it sends.
    fn turn_away(&self, peer: &str, id: u64) {
        let _ = (self.send)(peer, json!({ "t": "stop", "id": id, "mine": false }));
    }

    /// The same, when that is no failure: the user has let go of these files.
    fn not_wanted(&self, peer: &str, id: u64) {
        let body = json!({ "t": "stop", "id": id, "mine": false, "unwanted": true });
        let _ = (self.send)(peer, body);
    }

    fn lose(&self, peer: &str, drag: Option<u32>) {
        if let Some(session) = drag {
            (self.lost)(peer, session);
        }
    }

    /// Ends a copy that is on its way out, and lets the other device know. It
    /// has not had it, so it may be offered again.
    fn give_up(&mut self) {
        if let Some(Leaving { peer, id, .. }) = self.leaving.take() {
            self.sent.remove(&peer);
            let _ = (self.send)(&peer, json!({ "t": "stop", "id": id, "mine": true }));
            self.show(None);
        }
    }

    fn on_gave_up(&mut self, peer: &str, body: &Value) {
        if body["mine"] == true {
            // One that could not even begin only says which drag it was for.
            let mut drag = body["drag"].as_u64().and_then(|n| u32::try_from(n).ok());
            let same = self.coming.get(peer).is_some_and(|c| body["id"] == c.id);
            if same {
                drag = self.coming.remove(peer).and_then(|c| c.drag);
                self.show(None);
            }
            self.lose(peer, drag);
        } else if self.leaving.take_if(|l| l.peer == peer && body["id"] == l.id).is_some() {
            let failed = body["unwanted"] != true;
            self.show(failed.then_some(Moving::Failed));
        }
    }

    fn offer(&mut self, peer: &str) {
        if !self.enabled {
            return;
        }
        let change = self.board.change();
        if self.seen != Some(change) {
            self.seen = Some(change);
            self.version += 1;
        }
        // What was dragged is on its way, and somebody waits to drop it.
        let hauls = |l: &Leaving| l.drag.is_some() && l.heard.elapsed() < SILENT;
        let hauling = self.leaving.as_ref().is_some_and(hauls);
        if hauling || self.sent.get(peer) == Some(&self.version) {
            return;
        }
        // It is about to be replaced, wherever it goes.
        self.give_up();
        self.show(None);
        self.sent.insert(peer.to_owned(), self.version);
        let Some(clip) = self.board.read() else {
            return;
        };
        let able = lock(&self.able).get(peer).copied();
        let (kind, data) = match clip {
            Clip::Files(paths) if able == Some(true) => return self.offer_files(peer, &paths),
            Clip::Files(_) => return,
            Clip::Text(text) if text.is_empty() => return,
            Clip::Text(text) => {
                let body = json!({ "t": "clip", "text": text });
                if body.to_string().len() <= ONE_MESSAGE {
                    return self.post(peer, body);
                }
                ("text", text.into_bytes())
            }
            Clip::Png(png) => ("png", png),
        };
        if data.len() > MOST || able.is_none() {
            log::info!("the clipboard is too much to send: {} bytes", data.len());
            return;
        }
        self.begin(peer, Out::Bytes(kind, data), None, None);
    }

    fn offer_files(&mut self, peer: &str, paths: &[PathBuf]) {
        let folder = paths.first().and_then(|path| guarded(path));
        match Packer::new(paths) {
            Ok(packer) if packer.length == 0 => {}
            Ok(packer) => {
                self.begin(peer, Out::Files(packer), None, folder);
            }
            Err(error) => {
                let trouble = trouble_in(&error, folder);
                if matches!(trouble, Moving::Barred(_)) {
                    self.sent.remove(peer); // the user may allow it meanwhile
                }
                self.show(Some(trouble));
            }
        }
    }

    fn haul(&mut self, peer: &str, session: u32, paths: &[PathBuf]) {
        // Somebody waits there to drop them.
        let not_coming = json!({ "t": "stop", "mine": true, "drag": session });
        if !self.enabled {
            let _ = (self.send)(peer, not_coming);
            return;
        }
        self.give_up();
        self.show(None);
        let folder = paths.first().and_then(|path| guarded(path));
        let trouble = if lock(&self.able).get(peer) != Some(&true) {
            Moving::Failed
        } else {
            match Packer::new(paths) {
                Ok(packer) if packer.length == 0 => Moving::Failed,
                Ok(packer) => {
                    return self.begin(peer, Out::Files(packer), Some(session), folder);
                }
                Err(error) => trouble_in(&error, folder),
            }
        };
        self.show(Some(trouble));
        let _ = (self.send)(peer, not_coming);
    }

    fn begin(&mut self, peer: &str, out: Out, drag: Option<u32>, folder: Option<&'static str>) {
        self.next_id = self.next_id.wrapping_add(1);
        let leaving = Leaving::new(peer, self.next_id, out);
        self.leaving = Some(Leaving { drag, folder, ..leaving });
        self.send_parts();
    }

    fn post(&mut self, peer: &str, body: Value) {
        if let Err(error) = (self.send)(peer, body) {
            self.sent.remove(peer);
            if self.leaving.take().is_some_and(|l| l.drag.is_some()) {
                self.show(Some(Moving::Failed));
            }
            log::info!("the clipboard was not sent: {error}");
        }
    }

    fn send_parts(&mut self) {
        while let Some(leaving) = &mut self.leaving {
            let Leaving { of, taken, next, .. } = *leaving;
            let mut window = WINDOW;
            if let Out::Files(packer) = &leaving.out {
                window = FILE_WINDOW;
                let moving = Moving::To(leaving.peer.clone(), packer.count, percent(taken, of));
                *lock(&self.moving) = (taken < of).then_some(moving);
            }
            if taken >= of {
                self.leaving = None;
                return;
            }
            if next >= of || next - taken >= window {
                return;
            }
            let peer = leaving.peer.clone();
            match leaving.part() {
                Ok(body) => self.post(&peer, body),
                Err(error) => {
                    let trouble = trouble_in(&error, leaving.folder);
                    self.give_up();
                    self.show(Some(trouble));
                }
            }
        }
    }

    fn on_got(&mut self, peer: &str, body: &Value) {
        if let Some(leaving) = self.leaving.as_mut().filter(|l| l.peer == peer) {
            let next = body["n"].as_u64().map(|n| n as usize + 1);
            if body["id"] == leaving.id && next.is_some_and(|n| n <= leaving.next) {
                leaving.taken = leaving.taken.max(next.unwrap_or(0));
                leaving.heard = Instant::now();
                self.send_parts();
            }
        }
    }

    fn on_part(&mut self, peer: String, body: &Value) {
        let number = |name: &str| body[name].as_u64();
        let (Some(id), Some(n), Some(of), Some(data)) =
            (number("id"), number("n"), number("of"), body["data"].as_str())
        else {
            return;
        };
        let is_files = body["kind"] == "files";
        let (most, part, answer) = match is_files {
            true => (files::LONGEST, FILE_PART, FILE_ANSWER),
            false => (MOST as u64, PART, 1),
        };
        let drag = number("drag").and_then(|n| u32::try_from(n).ok());
        if !self.enabled && drag.is_some() && n == 0 {
            // Somebody waits here to drop them, and there for an answer.
            self.turn_away(&peer, id);
            return self.lose(&peer, drag);
        }
        if !self.enabled || of > most / part as u64 + 1 {
            return;
        }
        let Ok(data) = BASE64_STANDARD.decode(data) else {
            return;
        };
        if n == 0 && drag.is_some() && self.unwanted.get(&peer).copied() == drag {
            return self.not_wanted(&peer, id);
        }
        if n == 0 {
            // One that was on its way is replaced, with what came of it.
            self.coming.remove(&peer);
            let into = if is_files {
                match self.unpacker() {
                    Ok((unpacker, folder)) => {
                        let count = number("count").unwrap_or(0) as usize;
                        In::Files(unpacker, folder, count)
                    }
                    Err(error) => return self.refuse(&peer, id, drag, &error),
                }
            } else {
                In::Bytes(Vec::new())
            };
            let (of, change) = (of as usize, self.board.change());
            self.coming.insert(peer.clone(), Coming { id, of, parts: 0, into, change, drag });
        }
        let Some(coming) = self.coming.get_mut(&peer).filter(|c| c.id == id) else {
            return;
        };
        let taken = match &mut coming.into {
            _ if n != coming.parts as u64 || data.len() > part => {
                Err(io::ErrorKind::InvalidData.into())
            }
            In::Bytes(all) if all.len() + data.len() > MOST => {
                Err(io::ErrorKind::FileTooLarge.into())
            }
            In::Bytes(all) => {
                all.extend(data);
                Ok(())
            }
            In::Files(unpacker, _, count) => {
                let done = percent(coming.parts + 1, coming.of);
                *lock(&self.moving) = Some(Moving::From(peer.clone(), *count, done));
                unpacker.take(&data)
            }
        };
        if let Err(error) = taken {
            return self.refuse(&peer, id, drag, &error);
        }
        coming.parts += 1;
        let whole = coming.parts >= coming.of;
        if whole || coming.parts.is_multiple_of(answer) {
            let _ = (self.send)(&peer, json!({ "t": "got", "id": id, "n": n }));
        }
        if whole {
            self.on_whole(&peer, body["kind"].as_str());
        }
    }

    /// A folder of its own for each copy, so that names cannot meet.
    fn unpacker(&mut self) -> io::Result<(Unpacker, PathBuf)> {
        crate::config::make_private_dir(&self.folder)?;
        self.next_id = self.next_id.wrapping_add(1);
        let folder = self.folder.join(self.next_id.to_string());
        Ok((Unpacker::new(folder.clone())?, folder))
    }

    /// Drops what came of a copy, and tells the other device to stop.
    fn refuse(&mut self, peer: &str, id: u64, drag: Option<u32>, error: &io::Error) {
        log::info!("what another device copied was not taken: {}", error.kind());
        if self.coming.remove(peer).is_some_and(|c| matches!(c.into, In::Files(..))) {
            self.show(Some(Moving::Failed));
        }
        self.turn_away(peer, id);
        self.lose(peer, drag);
    }

    fn on_whole(&mut self, peer: &str, kind: Option<&str>) {
        let Some(Coming { into, change, drag, .. }) = self.coming.remove(peer) else {
            return;
        };
        let newer = change != self.board.change();
        let clip = match (into, kind) {
            (In::Files(unpacker, folder, _), _) => {
                self.show(None);
                if newer && drag.is_none() {
                    return;
                }
                match unpacker.finish() {
                    Ok(paths) => {
                        self.kept.push(folder);
                        if let Some(session) = drag {
                            (self.dropped)(peer, session, paths);
                            return self.tidy();
                        }
                        Clip::Files(paths)
                    }
                    Err(_) => {
                        self.show(Some(Moving::Failed));
                        return self.lose(peer, drag);
                    }
                }
            }
            _ if newer => return,
            (In::Bytes(data), Some("png")) if data.starts_with(b"\x89PNG\r\n\x1a\n") => {
                Clip::Png(data)
            }
            (In::Bytes(data), Some("text")) => match String::from_utf8(data) {
                Ok(text) => Clip::Text(text),
                Err(_) => return,
            },
            _ => return,
        };
        self.receive(peer, &clip);
        self.tidy();
    }

    fn tidy(&mut self) {
        // The one before may still be being pasted.
        while self.kept.len() > KEPT {
            let _ = std::fs::remove_dir_all(self.kept.remove(0));
        }
    }

    fn receive(&mut self, peer: &str, clip: &Clip) {
        if !self.enabled {
            return;
        }
        self.board.write(clip);
        self.seen = Some(self.board.change());
        self.version += 1;
        self.sent.insert(peer.to_owned(), self.version);
        // It came after the pointer had gone on to a third device.
        if let Some(on) = (self.controlling)().filter(|on| on != peer) {
            self.offer(&on);
        }
    }
}

/// Routes a message about the clipboard. Whether it was one.
pub fn route(jobs: &Sender<Job>, peer: &str, body: &Value) -> bool {
    let peer = peer.to_owned();
    let job = match body["t"].as_str() {
        Some("clip") => match body["text"].as_str() {
            Some(text) => Job::Text(peer, text.to_owned()),
            None => return true,
        },
        Some("able") => Job::Able(peer, body["files"] == true),
        Some("stop") => Job::GaveUp(peer, body.clone()),
        Some("part") => Job::Part(peer, body.clone()),
        Some("got") => Job::Got(peer, body.clone()),
        _ => return false,
    };
    let _ = jobs.send(job);
    true
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use hopdesk_platform::fake::FakeClipboard;

    use super::*;

    type Wire = Arc<Mutex<Vec<(String, Value)>>>;

    fn side(controlling: Option<&'static str>) -> (Clips, Arc<FakeClipboard>, Wire) {
        let (board, wire) = (Arc::<FakeClipboard>::default(), Wire::default());
        let out = wire.clone();
        let send = move |peer: &str, body: Value| {
            assert!(body.to_string().len() < 256 * 1024 - 100, "too long for one message");
            out.lock().unwrap().push((peer.to_owned(), body));
            Ok(())
        };
        let on = move || controlling.map(str::to_owned);
        let folder = PathBuf::from("/nowhere");
        let clips = Clips::new(board.clone(), true, Box::new(send), Box::new(on), folder);
        (clips, board, wire)
    }

    fn deliver(wire: &Wire, from: &str, to: &mut Clips) -> usize {
        let (jobs, waiting) = std::sync::mpsc::channel();
        let sent = std::mem::take(&mut *wire.lock().unwrap());
        for (_, body) in &sent {
            assert!(route(&jobs, from, body));
        }
        waiting.try_iter().for_each(|job| to.act(job));
        sent.len()
    }

    fn png(size: usize) -> Clip {
        let mut data = b"\x89PNG\r\n\x1a\n".to_vec();
        data.extend((0..size).map(|n| (n % 251) as u8));
        Clip::Png(data)
    }

    /// Everything a and b say to each other, until they are quiet.
    fn talk(a: (&mut Clips, &Wire), b: (&mut Clips, &Wire)) {
        while deliver(a.1, "a", b.0) + deliver(b.1, "b", a.0) > 0 {}
    }

    #[test]
    fn text_goes_once_and_is_not_sent_back() {
        let (mut a, copied, to_b) = side(None);
        let (mut b, pasted, to_a) = side(None);
        copied.copy(Clip::Text("héllo".into()), false);
        a.offer("b");
        a.offer("b");
        assert_eq!(to_b.lock().unwrap().len(), 1);
        talk((&mut a, &to_b), (&mut b, &to_a));
        assert!(pasted.read() == Some(Clip::Text("héllo".into())));
        b.offer("a");
        assert!(to_a.lock().unwrap().is_empty());
        a.act(Job::Forget("b".into())); // it restarted, and may have forgotten
        a.offer("b");
        assert_eq!(to_b.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_picture_and_a_long_text_go_in_parts_few_at_a_time() {
        for clip in [png(PART * 7 + 5), Clip::Text("é\n".repeat(200_000))] {
            let (mut a, copied, to_b) = side(None);
            let (mut b, pasted, to_a) = side(None);
            a.act(Job::Able("b".into(), true));
            copied.copy(clip.clone(), false);
            a.offer("b");
            assert_eq!(to_b.lock().unwrap().len(), WINDOW);
            talk((&mut a, &to_b), (&mut b, &to_a));
            assert!(pasted.read() == Some(clip));
            assert!(a.leaving.is_none() && b.coming.is_empty());
        }
    }

    #[test]
    fn an_old_version_is_sent_only_what_it_knows_and_a_secret_goes_nowhere() {
        let (mut a, copied, wire) = side(None);
        for (clip, secret) in [
            (png(10), false),
            (Clip::Text("x".repeat(300_000)), false),
            (Clip::Text("hunter2".into()), true),
        ] {
            copied.copy(clip, secret);
            a.offer("b");
        }
        assert!(wire.lock().unwrap().is_empty());
        copied.copy(Clip::Text("é".repeat(100_000)), false);
        a.offer("b");
        assert_eq!(wire.lock().unwrap().len(), 1);
    }

    #[test]
    fn it_follows_a_pointer_that_has_gone_on() {
        let (mut b, _, wire) = side(Some("c"));
        b.act(Job::Text("a".into(), "text".into()));
        assert_eq!(wire.lock().unwrap()[0].0, "c");
    }

    #[test]
    fn a_new_copy_replaces_one_under_way_and_broken_parts_change_nothing() {
        let (mut a, copied, to_b) = side(None);
        let (mut b, pasted, to_a) = side(None);
        a.act(Job::Able("b".into(), true));
        copied.copy(png(PART * 5), false);
        a.offer("b");
        copied.copy(png(PART * 3), false);
        a.offer("b");
        talk((&mut a, &to_b), (&mut b, &to_a));
        assert!(pasted.read() == Some(png(PART * 3)));

        let before = pasted.change();
        for body in [
            json!({"t": "part"}),
            json!({"t": "part", "id": 1, "n": 0, "of": 1, "kind": "png", "data": "!"}),
            json!({"t": "part", "id": 1, "n": 0, "of": 1, "kind": "png", "data": "aGk="}),
            json!({"t": "part", "id": 1, "n": 0, "of": 1u64 << 40, "kind": "text", "data": "aGk="}),
            json!({"t": "part", "id": 1, "n": 4, "of": 5, "kind": "text", "data": "aGk="}),
        ] {
            b.on_part("a".into(), &body);
        }
        assert_eq!(pasted.change(), before);
    }

    type Side = (Clips, Arc<FakeClipboard>, Wire);

    /// Two sides that share files, what is copied on the first, and the place.
    fn with_files() -> (tempfile::TempDir, Clip, [Side; 2]) {
        let place = tempfile::tempdir().unwrap();
        let file = place.path().join("a.bin");
        let data: Vec<u8> = (0..FILE_PART * 11 + 9).map(|n| (n % 251) as u8).collect();
        std::fs::write(&file, data).unwrap();
        let mut sides = [side(None), side(None)];
        sides[0].0.act(Job::Able("b".into(), true));
        sides[1].0.folder = place.path().join("received");
        let clip = Clip::Files(vec![file]);
        sides[0].1.copy(clip.clone(), false);
        (place, clip, sides)
    }

    fn moving(clips: &Clips) -> Option<Moving> {
        lock(&clips.moving).clone()
    }

    #[test]
    fn files_arrive_as_files_and_two_copies_are_kept() {
        let (place, clip, [(mut a, copied, to_b), (mut b, pasted, to_a)]) = with_files();
        let received = || std::fs::read_dir(place.path().join("received")).unwrap().count();
        for round in 1..5 {
            a.offer("b");
            assert_eq!(moving(&a), Some(Moving::To("b".into(), 1, 0)));
            deliver(&to_b, "a", &mut b);
            assert_eq!(moving(&b), Some(Moving::From("a".into(), 1, 33)));
            talk((&mut a, &to_b), (&mut b, &to_a));
            assert_eq!((moving(&a), moving(&b)), (None, None));
            let Some(Clip::Files(files)) = pasted.read() else { panic!() };
            assert!(
                files[0].ends_with("a.bin") && files[0].starts_with(place.path().join("received"))
            );
            let Clip::Files(from) = &clip else { panic!() };
            assert!(std::fs::read(&files[0]).unwrap() == std::fs::read(&from[0]).unwrap());
            assert_eq!(received(), round.min(2));
            copied.copy(clip.clone(), false);
        }
        b.offer("a");
        assert!(to_a.lock().unwrap().is_empty(), "they were sent back");
    }

    #[test]
    fn a_copy_of_files_that_ends_early_leaves_nothing_behind() {
        let (place, _, [(mut a, copied, to_b), (mut b, pasted, to_a)]) = with_files();
        let left = || std::fs::read_dir(place.path().join("received")).unwrap().count();
        // Something newer is copied there.
        a.offer("b");
        deliver(&to_b, "a", &mut b);
        copied.copy(Clip::Text("newer".into()), false);
        a.offer("b");
        talk((&mut a, &to_b), (&mut b, &to_a));
        assert!(pasted.read() == Some(Clip::Text("newer".into())) && left() == 0);
        assert_eq!((moving(&a), moving(&b)), (None, None));

        // Something is copied here.
        let file = place.path().join("a.bin");
        copied.copy(Clip::Files(vec![file.clone()]), false);
        a.offer("b");
        deliver(&to_b, "a", &mut b);
        pasted.copy(Clip::Text("mine".into()), false);
        talk((&mut a, &to_b), (&mut b, &to_a));
        assert!(pasted.read() == Some(Clip::Text("mine".into())) && left() == 0);

        // The file changes, or is gone.
        copied.copy(Clip::Files(vec![file.clone()]), false);
        a.offer("b");
        std::fs::write(&file, b"short").unwrap();
        talk((&mut a, &to_b), (&mut b, &to_a));
        assert_eq!((moving(&a), moving(&b)), (Some(Moving::Failed), None));
        assert_eq!(left(), 0);
        std::fs::remove_file(&file).unwrap();
        copied.copy(Clip::Files(vec![file]), false);
        a.offer("b");
        assert_eq!(moving(&a), Some(Moving::Failed));

        // The other cannot write them.
        let (place, _, [(mut a, _, to_b), (mut b, pasted, to_a)]) = with_files();
        b.folder = place.path().join("a.bin").join("inside a file");
        a.offer("b");
        talk((&mut a, &to_b), (&mut b, &to_a));
        assert_eq!(moving(&a), Some(Moving::Failed));
        assert!(a.leaving.is_none() && b.coming.is_empty() && pasted.read().is_none());
    }

    #[test]
    fn dragged_files_go_past_the_clipboard_and_a_copy_does_not_stop_them() {
        let (place, clip, [(mut a, copied, to_b), (mut b, pasted, to_a)]) = with_files();
        let Clip::Files(files) = clip else { panic!() };
        let got = Arc::new(Mutex::new(Vec::new()));
        let all = got.clone();
        b.dropped = Box::new(move |from, session, files| {
            assert_eq!(from, "a");
            lock(&all).push((session, files));
        });
        a.act(Job::Haul("b".into(), 7, files));
        copied.copy(Clip::Text("copied meanwhile".into()), false);
        a.offer("b");
        pasted.copy(Clip::Text("mine".into()), false);
        talk((&mut a, &to_b), (&mut b, &to_a));
        assert!(pasted.read() == Some(Clip::Text("mine".into())));
        let (session, files) = lock(&got).pop().unwrap();
        assert!(session == 7 && files[0].ends_with("a.bin") && files[0].exists());
        a.offer("b");
        assert_eq!(to_b.lock().unwrap().len(), 1, "the copy goes the next time");
        b.act(Job::Keep(files.clone()));
        assert!(pasted.read() == Some(Clip::Files(files)));
        assert_eq!(moving(&b), Some(Moving::Kept));
        b.act(Job::Able("a".into(), true));
        b.act(Job::Keep(vec![place.path().join("a.bin")]));
        to_a.lock().unwrap().clear();
        b.offer("a");
        assert!(to_a.lock().unwrap().is_empty(), "they were sent back");
    }

    #[test]
    fn whoever_waits_for_dragged_files_hears_that_they_will_not_come() {
        // Not there any more, stopped half way, the sender started again,
        // refused here, and switched off here.
        for how in 0..5 {
            let (place, clip, [(mut a, _, to_b), (mut b, _, to_a)]) = with_files();
            let Clip::Files(mut files) = clip else { panic!() };
            let lost = Arc::new(Mutex::new(Vec::new()));
            let all = lost.clone();
            b.lost = Box::new(move |from, session| lock(&all).push((from.to_owned(), session)));
            if how == 0 {
                files = vec![place.path().join("gone")];
            }
            a.act(Job::Haul("b".into(), 7, files));
            if how == 3 {
                lock(&to_b)[0].1["data"] = "AAAA".into();
                lock(&to_b)[0].1["n"] = 0.into();
                lock(&to_b)[1].1["n"] = 9.into();
            }
            deliver(&to_b, "a", &mut b);
            match how {
                1 => a.give_up(),
                2 => b.act(Job::Forget("a".into())),
                4 => b.act(Job::Enable(false)),
                _ => {}
            }
            deliver(&to_b, "a", &mut b);
            assert_eq!(*lock(&lost), [("a".to_owned(), 7)], "case {how}");
            assert!(b.coming.is_empty());
            deliver(&to_a, "b", &mut a);
            if how == 0 || how == 3 {
                assert_eq!(moving(&a), Some(Moving::Failed));
            }
        }
    }

    #[test]
    fn dragged_files_that_are_not_wanted_any_more_are_stopped() {
        // Known before the first part comes, and after.
        for early in [true, false] {
            let (place, clip, [(mut a, copied, to_b), (mut b, _, to_a)]) = with_files();
            let Clip::Files(files) = clip else { panic!() };
            b.dropped = Box::new(|_, _, _| panic!("they came all the same"));
            b.act(Job::Unwanted("a".into(), 6)); // of another drag
            a.act(Job::Haul("b".into(), 7, files.clone()));
            if early {
                b.act(Job::Unwanted("a".into(), 7));
            }
            deliver(&to_b, "a", &mut b);
            if !early {
                assert!(moving(&b).is_some());
                b.act(Job::Unwanted("a".into(), 7));
            }
            talk((&mut a, &to_b), (&mut b, &to_a));
            assert!(a.leaving.is_none() && b.coming.is_empty(), "early: {early}");
            assert_eq!((moving(&a), moving(&b)), (None, None), "early: {early}");
            let received = std::fs::read_dir(place.path().join("received"));
            assert_eq!(received.map_or(0, Iterator::count), 0);
            // What is copied goes at once, and so do the files of a next drag.
            copied.copy(Clip::Text("copied".into()), false);
            a.offer("b");
            assert_eq!(lock(&to_b).pop().unwrap().1["text"], "copied");
            let got = Arc::new(Mutex::new(0));
            let session = got.clone();
            b.dropped = Box::new(move |_, of, _| *lock(&session) = of);
            a.act(Job::Haul("b".into(), 8, files));
            talk((&mut a, &to_b), (&mut b, &to_a));
            assert_eq!(*lock(&got), 8);
        }
    }

    #[test]
    fn dragged_files_that_nobody_takes_do_not_hold_up_what_is_copied() {
        // Sharing is off there, is switched off half way, or an older version
        // there says nothing.
        for how in 0..3 {
            let (_place, clip, [(mut a, copied, to_b), (mut b, _, to_a)]) = with_files();
            let Clip::Files(files) = clip else { panic!() };
            let lost = Arc::new(Mutex::new(0));
            let count = lost.clone();
            b.lost = Box::new(move |_, session| *lock(&count) += session);
            if how == 0 {
                b.act(Job::Enable(false));
            }
            a.act(Job::Haul("b".into(), 7, files));
            copied.copy(Clip::Text("copied".into()), false);
            if how < 2 {
                deliver(&to_b, "a", &mut b);
                b.act(Job::Enable(false));
                deliver(&to_a, "b", &mut a);
                assert_eq!((moving(&a), *lock(&lost)), (Some(Moving::Failed), 7), "case {how}");
            } else {
                a.offer("c");
                assert!(lock(&to_b).iter().all(|(to, _)| to == "b"), "it may still answer");
                a.leaving.as_mut().unwrap().heard -= SILENT;
            }
            lock(&to_b).clear();
            a.offer("c");
            let last = lock(&to_b).pop().unwrap();
            assert_eq!((&*last.0, &last.1["text"]), ("c", &"copied".into()), "case {how}");
        }
    }

    #[test]
    fn a_drag_of_nothing_that_can_be_sent_is_called_off() {
        let (_place, _, [(mut a, _, to_b), _]) = with_files();
        a.act(Job::Haul("b".into(), 7, vec![]));
        assert_eq!(moving(&a), Some(Moving::Failed));
        let said = lock(&to_b).pop().unwrap().1;
        assert_eq!((&said["t"], &said["drag"]), (&"stop".into(), &7.into()));
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_may_not_be_read_is_named_and_tried_again() {
        use std::os::unix::fs::PermissionsExt;
        let may = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let (place, _, [(mut a, copied, to_b), _]) = with_files();
        let shut = place.path().join("shut");
        std::fs::create_dir(&shut).unwrap();
        std::fs::write(shut.join("a.txt"), b"a").unwrap();
        copied.copy(Clip::Files(vec![shut.join("a.txt")]), false);
        may(&shut, 0o000);
        if std::fs::metadata(shut.join("a.txt")).is_ok() {
            return may(&shut, 0o700); // root may read everything
        }
        a.offer("b");
        assert_eq!(moving(&a), Some(Moving::Barred(None)));
        may(&shut, 0o700);
        // Nor is a file dragged that can be seen but not read.
        may(&shut.join("a.txt"), 0o000);
        let error = files::check(&[shut.join("a.txt")]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        may(&shut.join("a.txt"), 0o600);
        assert!(files::check(&[shut.join("a.txt")]).is_ok() && files::check(&[]).is_err());
        a.offer("b");
        assert!(!to_b.lock().unwrap().is_empty(), "the user allowed it since");

        let home = std::env::home_dir().unwrap();
        assert_eq!(guarded(&home.join("Desktop/a b/c.png")), Some("Desktop"));
        assert_eq!(guarded(&home.join("Desktops/c.png")), None);
    }

    #[test]
    fn files_go_only_to_a_device_that_takes_them_and_are_offered_again_after_another() {
        let (_place, _, [(mut a, _, wire), _]) = with_files();
        a.act(Job::Able("phone".into(), false));
        a.offer("phone");
        a.offer("old");
        assert!(wire.lock().unwrap().is_empty());
        a.act(Job::Able("c".into(), true));
        a.offer("b");
        a.offer("c");
        wire.lock().unwrap().clear();
        a.offer("b");
        let sent = std::mem::take(&mut *wire.lock().unwrap());
        assert!(sent.iter().any(|(to, body)| to == "b" && body["t"] == "part" && body["n"] == 0));
    }

    #[test]
    fn switched_off_it_neither_sends_nor_takes() {
        let (mut a, copied, wire) = side(None);
        a.act(Job::Enable(false));
        copied.copy(Clip::Text("text".into()), false);
        a.offer("b");
        a.act(Job::Text("b".into(), "other".into()));
        assert!(wire.lock().unwrap().is_empty());
        assert!(copied.read() == Some(Clip::Text("text".into())));
    }
}
