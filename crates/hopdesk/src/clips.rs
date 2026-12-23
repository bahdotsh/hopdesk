//! Copied text and pictures follow the pointer.
//!
//! On a thread of its own: macOS may ask the user before an app reads the
//! clipboard, and waits for them, and a large picture takes a while to seal.
//! It travels as ordinary sealed messages, apart from input.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;

use base64::prelude::{Engine, BASE64_STANDARD};
use hopdesk_platform::{Clip, Clipboard};
use serde_json::{json, Value};

/// The engine takes 256 KiB in a message, and this leaves room for the
/// wrapping.
const ONE_MESSAGE: usize = 250 * 1024;
/// More goes in parts, to devices that know them.
const PART: usize = 120 * 1024;
/// Parts on their way at once. Few, so that the pointer, which shares the
/// Wi-Fi, does not wait behind them.
const WINDOW: usize = 2;
pub const MOST: usize = 24 * 1024 * 1024;

pub enum Job {
    /// The pointer went to this device: send it what it has not had.
    Offer(String),
    /// A whole text.
    Text(String, String),
    Part(String, Value),
    /// This device took a part of ours.
    Got(String, Value),
    /// This device takes parts.
    Able(String),
    Forget(String),
    Enable(bool),
    Stop,
}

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
    able: HashSet<String>,
    leaving: Option<Leaving>,
    coming: HashMap<String, Coming>,
    next_id: u32,
}

struct Leaving {
    peer: String,
    id: u32,
    kind: &'static str,
    data: Vec<u8>,
    next: usize,
    taken: usize,
}

struct Coming {
    id: u64,
    of: usize,
    parts: usize,
    data: Vec<u8>,
}

impl Clips {
    pub fn new(
        board: Arc<dyn Clipboard>,
        enabled: bool,
        send: Send,
        controlling: Box<dyn Fn() -> Option<String> + std::marker::Send>,
    ) -> Clips {
        Clips {
            board,
            send,
            controlling,
            enabled,
            seen: None,
            version: 0,
            sent: HashMap::new(),
            able: HashSet::new(),
            leaving: None,
            coming: HashMap::new(),
            next_id: 0,
        }
    }

    pub fn run(mut self, jobs: &Receiver<Job>) {
        while let Ok(job) = jobs.recv() {
            if matches!(job, Job::Stop) {
                return;
            }
            self.act(job);
        }
    }

    fn act(&mut self, job: Job) {
        match job {
            Job::Offer(peer) => self.offer(&peer),
            Job::Text(peer, text) => {
                if !text.is_empty() && text.len() <= MOST {
                    self.receive(&peer, &Clip::Text(text));
                }
            }
            Job::Part(peer, body) => self.on_part(peer, &body),
            Job::Got(peer, body) => self.on_got(&peer, &body),
            Job::Able(peer) => {
                self.able.insert(peer);
            }
            Job::Forget(peer) => {
                self.sent.remove(&peer);
                self.able.remove(&peer);
                self.coming.remove(&peer);
                self.leaving.take_if(|l| l.peer == peer);
            }
            Job::Enable(on) => {
                self.enabled = on;
                if !on {
                    self.leaving = None;
                    self.coming.clear();
                }
            }
            Job::Stop => {}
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
        if self.sent.get(peer) == Some(&self.version) {
            return;
        }
        self.sent.insert(peer.to_owned(), self.version);
        let Some(clip) = self.board.read() else {
            return;
        };
        let (kind, data) = match clip {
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
        if data.len() > MOST || !self.able.contains(peer) {
            log::info!("the clipboard is too much to send: {} bytes", data.len());
            return;
        }
        self.next_id = self.next_id.wrapping_add(1);
        self.leaving = Some(Leaving {
            peer: peer.to_owned(),
            id: self.next_id,
            kind,
            data,
            next: 0,
            taken: 0,
        });
        self.send_parts();
    }

    fn post(&mut self, peer: &str, body: Value) {
        if let Err(error) = (self.send)(peer, body) {
            self.sent.remove(peer);
            self.leaving = None;
            log::info!("the clipboard was not sent: {error}");
        }
    }

    fn send_parts(&mut self) {
        while let Some(leaving) = &mut self.leaving {
            let of = leaving.data.len().div_ceil(PART);
            if leaving.taken >= of {
                self.leaving = None;
                return;
            }
            if leaving.next >= of || leaving.next - leaving.taken >= WINDOW {
                return;
            }
            let start = leaving.next * PART;
            let part = &leaving.data[start..(start + PART).min(leaving.data.len())];
            let body = json!({
                "t": "part", "id": leaving.id, "kind": leaving.kind, "n": leaving.next,
                "of": of, "data": BASE64_STANDARD.encode(part),
            });
            leaving.next += 1;
            let peer = leaving.peer.clone();
            self.post(&peer, body);
        }
    }

    fn on_got(&mut self, peer: &str, body: &Value) {
        if let Some(leaving) = self.leaving.as_mut().filter(|l| l.peer == peer) {
            let next = body["n"].as_u64().map(|n| n as usize + 1);
            if body["id"] == leaving.id && next.is_some_and(|n| n <= leaving.next) {
                leaving.taken = leaving.taken.max(next.unwrap_or(0));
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
        if !self.enabled || of > (MOST / PART + 1) as u64 {
            return;
        }
        let Ok(data) = BASE64_STANDARD.decode(data) else {
            return;
        };
        if n == 0 {
            let (of, data) = (of as usize, Vec::new());
            self.coming.insert(peer.clone(), Coming { id, of, parts: 0, data });
        }
        let Some(coming) = self.coming.get_mut(&peer).filter(|c| c.id == id) else {
            return;
        };
        if n != coming.parts as u64 || coming.data.len() + data.len() > MOST {
            self.coming.remove(&peer);
            return;
        }
        coming.parts += 1;
        coming.data.extend(data);
        let whole = coming.parts >= coming.of;
        let _ = (self.send)(&peer, json!({ "t": "got", "id": id, "n": n }));
        if !whole {
            return;
        }
        let Some(Coming { data, .. }) = self.coming.remove(&peer) else {
            return;
        };
        let clip = match body["kind"].as_str() {
            Some("png") if data.starts_with(b"\x89PNG\r\n\x1a\n") => Clip::Png(data),
            Some("text") => match String::from_utf8(data) {
                Ok(text) => Clip::Text(text),
                Err(_) => return,
            },
            _ => return,
        };
        self.receive(&peer, &clip);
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
        Some("able") => Job::Able(peer),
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
        let clips = Clips::new(board.clone(), true, Box::new(send), Box::new(on));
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
            a.act(Job::Able("b".into()));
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
        a.act(Job::Able("b".into()));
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
