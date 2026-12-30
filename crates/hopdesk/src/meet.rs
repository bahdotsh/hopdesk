//! Linking with a device that was found on the network, with no code to type.
//!
//! Its address is proven, but its name is only what it says, and anyone on
//! the network can say "MacBook". So both devices work out the same number. The
//! one that asked shows it, and the user types it on the other: a request that
//! came by itself cannot be let in with one press by someone who never looked.
//! Once both said yes, one of them makes an ordinary link code and sends it,
//! sealed, to the other.
//!
//! Each side adds something random to the number. The one that asks promises
//! its part (as a hash) before it sees the other's, so that a device between
//! the two cannot search for a part that makes both numbers the same. Each
//! question is one guess in a million. The one that asks knows the number
//! first and could drop it to ask again, so every question that comes to
//! nothing counts, whoever ended it, and soon the next has to wait.
//!
//! What they say, in this order. `t` is [`MEET`] and `do` is one of these:
//!
//! | `do`    | From          | With                              |
//! | ------- | ------------- | --------------------------------- |
//! | `ask`   | the asker     | `v`, `name`, `grouped`, `promise` |
//! | `reply` | the asked     | `name`, `grouped`, `part`         |
//! | `open`  | the asker     | `part`, as promised               |
//! | `yes`   | both          |                                   |
//! | `code`  | the one that the other joins | `code`             |
//! | `busy`  | the asked, in place of a `reply` |                |
//! | `no`    | either, to end it |                               |
//!
//! All but `ask` also say which question they are `about`, by its promise. One
//! that comes late, when the user has asked again, is not taken for an answer
//! to the new question.
//!
//! Nothing here touches the network or the clock. What to do comes back as
//! [`Act`]s.

use std::time::{Duration, Instant};

use base64::prelude::{Engine, BASE64_URL_SAFE_NO_PAD};
use hopdesk_net::{maker_of, plain_name, MEET};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// How the two talk. A question in another way is not answered, and the one that
/// asked then tells its user to check that both are up to date.
const VERSION: u32 = 1;
/// For the other device, which answers by itself.
const ANSWER: Duration = Duration::from_secs(30);
/// What the other device may not have heard is said again this often. Two that
/// have only just met may not have the keys yet to read each other, and what is
/// on its way when a stream ends is lost.
const AGAIN: Duration = Duration::from_secs(1);
/// For the user, on both devices.
const LIFE: Duration = Duration::from_secs(120);
/// For the code to be made, sent and used.
const LINK: Duration = Duration::from_secs(60);
/// A device that was refused is not heard for this long.
const REFUSED: Duration = Duration::from_secs(60);
/// This many questions from others may come to nothing for free. After one more,
/// the next has to wait, and the wait doubles each time. It is for all devices
/// together, as anyone can have as many addresses as they like.
const FREE: u32 = 2;
const WAIT: Duration = Duration::from_secs(10);
const WAIT_LONGEST: Duration = Duration::from_secs(600);
/// So long after the last one, they are forgotten. It is much longer than any
/// wait, so that to keep still for it gains hardly any guesses.
const FORGET: Duration = Duration::from_secs(3600);

type Part = [u8; 32];

#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Send(String, Value),
    /// Make a code for this device, and hand it to [`Meet::made`].
    MakeCode(String),
    UseCode {
        peer: String,
        code: String,
        leave: bool,
    },
    /// It ended without a link, and the user should know why.
    Failed(String),
}

/// A name in a sentence. The device chose it, and it can be a sentence itself.
pub fn quoted(name: &str) -> String {
    format!("“{name}”")
}

/// A message about the question that came with this promise.
fn about(question: &Part, what: &str) -> Value {
    json!({ "t": MEET, "do": what, "about": text(question) })
}

/// The number that both devices work out. The one that asked shows it.
enum Number {
    Unknown,
    /// Nor will it be known soon: the other device takes no question now. This
    /// one goes on asking.
    Busy,
    Known(String),
}

/// The code that links the two, once both users have said yes.
enum Code {
    Awaited,
    /// By this device, for the other.
    Made(String),
    /// It came from the other device, and is good for one use.
    Used,
}

struct Talk {
    peer: String,
    name: String,
    /// This device asked the other.
    asked: bool,
    /// The user of this device pressed Link, even if it is the other's question
    /// that counts. So they are told how it goes from the start.
    wanted: bool,
    /// When to say again what was not answered.
    again: Instant,
    part: Part,
    /// What the one that asked promised. It also tells this question from others.
    question: Part,
    number: Number,
    /// Which of the two is linked with others already.
    grouped: bool,
    they_grouped: bool,
    yes: bool,
    they_yes: bool,
    code: Code,
    until: Instant,
}

impl Talk {
    /// Whether this device joins the other's group. One that is alone joins
    /// one that is not. Else the one that asked joins.
    fn joins(&self) -> bool {
        match self.asked {
            true => !self.grouped || self.they_grouped,
            false => self.they_grouped && !self.grouped,
        }
    }

    fn number(&self) -> Option<&str> {
        match &self.number {
            Number::Known(number) => Some(number),
            Number::Unknown | Number::Busy => None,
        }
    }

    fn is_busy(&self) -> bool {
        matches!(self.number, Number::Busy)
    }

    fn both(&self) -> bool {
        self.yes && self.they_yes
    }

    /// How it goes, for the user.
    fn what(&self) -> String {
        let name = quoted(&self.name);
        if self.is_busy() {
            format!("{name} takes no request now. Press Link on {name} too.")
        } else if self.number().is_none() {
            format!("Asking {name}…")
        } else if self.both() {
            format!("Linking with {name}…")
        } else if self.yes && self.asked {
            format!("Now type this number on {name}.")
        } else if self.yes {
            format!("Now say yes on {name} too.")
        } else if self.asked {
            format!("Open hopdesk’s settings on {name} and type this number there.")
        } else if self.wanted {
            format!("Type the number that {name} shows.")
        } else {
            format!("{name} wants to link with this device. To link, type the number it shows.")
        }
    }

    /// What the user has to know to say yes or no.
    fn hint(&self) -> String {
        if self.number().is_none() || self.yes {
            return String::new();
        }
        let leaves = match self.joins() && self.grouped {
            true => "This device then leaves the others it is linked with. ",
            false => "",
        };
        let name = quoted(&self.name);
        let no = match (self.asked, self.wanted) {
            (true, _) => format!(
                "Say yes here once {name} has taken the number. If it does not take it, cancel: \
                 it is some other device."
            ),
            (false, true) => "If the number is not taken, it is some other device.".into(),
            (false, false) => "Say no if you are not linking them now.".into(),
        };
        format!("{leaves}Linked devices can control each other. {no}")
    }

    fn say(&self, what: &str) -> Act {
        Act::Send(self.peer.clone(), about(&self.question, what))
    }

    fn say_with(&self, what: &str, key: &str, value: &str) -> Act {
        let mut body = about(&self.question, what);
        body[key] = json!(value);
        Act::Send(self.peer.clone(), body)
    }

    /// This device's part, which it promised with its question.
    fn open(&self) -> Act {
        self.say_with("open", "part", &text(&self.part))
    }
}

/// This device's side of it. There is one other device at a time.
pub struct Meet {
    me: String,
    name: String,
    /// Whether any device may ask. Else only the one that this user wants to
    /// link with is heard, and the others are told to have Link pressed here.
    pub requests: bool,
    talk: Option<Talk>,
    refused: Option<(String, Instant)>,
    /// Questions from others that came to nothing since this user last asked or
    /// linked, and when the last of them did.
    guesses: u32,
    last: Option<Instant>,
    /// Nobody else's question is heard until then.
    shut: Option<Instant>,
}

fn hash(parts: &[&[u8]]) -> Part {
    let mut all = Sha256::new();
    for part in parts {
        all.update((part.len() as u64).to_be_bytes());
        all.update(part);
    }
    all.finalize().into()
}

fn promise(part: &Part) -> Part {
    hash(&[b"hopdesk meet promise 1", part])
}

fn number(asker: (&str, &Part), other: (&str, &Part)) -> String {
    let all =
        hash(&[b"hopdesk meet number 1", asker.0.as_bytes(), other.0.as_bytes(), asker.1, other.1]);
    let n = all[..8].iter().fold(0u64, |n, byte| n << 8 | u64::from(*byte)) % 1_000_000;
    format!("{:03} {:03}", n / 1000, n % 1000)
}

/// A number as people type it, with a space in it or not.
fn digits(number: &str) -> String {
    number.chars().filter(char::is_ascii_digit).collect()
}

fn text(part: &Part) -> String {
    BASE64_URL_SAFE_NO_PAD.encode(part)
}

fn part(value: &Value) -> Option<Part> {
    BASE64_URL_SAFE_NO_PAD.decode(value.as_str()?).ok()?.try_into().ok()
}

fn random() -> Result<Part, String> {
    let mut part = [0; 32];
    getrandom::fill(&mut part).map_err(|e| e.to_string())?;
    Ok(part)
}

impl Meet {
    pub fn new(me: &str, name: &str, requests: bool) -> Meet {
        Meet {
            me: me.to_owned(),
            name: name.to_owned(),
            requests,
            talk: None,
            refused: None,
            guesses: 0,
            last: None,
            shut: None,
        }
    }

    /// Ends it without a link. If the other device asked, that was a guess.
    fn end(&mut self, now: Instant) -> Option<Talk> {
        let talk = self.talk.take()?;
        if !talk.asked {
            if self.last.replace(now).is_some_and(|last| now >= last + FORGET) {
                self.guesses = 0;
            }
            self.guesses = self.guesses.saturating_add(1);
            if let Some(over) = self.guesses.checked_sub(FREE + 1) {
                self.shut = Some(now + (WAIT * 2u32.pow(over.min(10))).min(WAIT_LONGEST));
            }
        }
        Some(talk)
    }

    fn question(&self, talk: &Talk) -> Act {
        let body = json!({
            "t": MEET, "do": "ask", "v": VERSION, "name": self.name,
            "grouped": talk.grouped, "promise": text(&talk.question),
        });
        Act::Send(talk.peer.clone(), body)
    }

    /// What the other device has not shown that it heard. To hear any of it
    /// twice changes nothing there.
    fn unheard(&self, talk: &Talk) -> Vec<Act> {
        let mut acts = Vec::new();
        if talk.asked && talk.number().is_none() {
            acts.push(self.question(talk));
        } else if talk.asked && !talk.they_yes {
            acts.push(talk.open());
        }
        // The one that makes the code has heard enough once both said yes. The
        // one that joins hears nothing until the code comes.
        if talk.yes && !matches!(talk.code, Code::Used) && (talk.joins() || !talk.they_yes) {
            acts.push(talk.say("yes"));
        }
        acts
    }

    /// The user wants to link with `peer`. `grouped` says whether this device
    /// is linked with others.
    pub fn ask(
        &mut self,
        peer: &str,
        name: &str,
        grouped: bool,
        now: Instant,
    ) -> Result<Vec<Act>, String> {
        let mut acts = Vec::new();
        if let Some(talk) = &mut self.talk {
            if talk.peer == peer {
                talk.wanted = true;
                return Ok(acts);
            }
            if talk.both() {
                return Err(format!("Wait until {} is linked.", quoted(&talk.name)));
            }
            acts.push(talk.say("no"));
        }
        let part = random()?;
        let talk = Talk {
            peer: peer.to_owned(),
            name: name.to_owned(),
            asked: true,
            wanted: true,
            again: now + AGAIN,
            part,
            question: promise(&part),
            number: Number::Unknown,
            grouped,
            they_grouped: false,
            yes: false,
            they_yes: false,
            code: Code::Awaited,
            until: now + ANSWER,
        };
        acts.push(self.question(&talk));
        self.talk = Some(talk);
        // The user is here and wants to link, so others may ask again too.
        (self.refused, self.guesses, self.shut) = (None, 0, None);
        Ok(acts)
    }

    /// The user's answer. With a yes, `shown` is the number of the device that
    /// asked: there, what they saw, for it may have changed as they pressed, and
    /// here, what they typed. A wrong one may be typed again. That gives nobody
    /// another guess, as the number of this request stays what it is.
    pub fn answer(&mut self, yes: bool, shown: &str, now: Instant) -> Result<Vec<Act>, String> {
        let gone = || "That request is over. Start again.".to_owned();
        let talk = self.talk.as_mut().ok_or_else(gone)?;
        if !yes {
            let talk = self.end(now).ok_or_else(gone)?;
            // Who wanted it too only cancels, and may be asked again at once.
            if !talk.asked && !talk.wanted {
                self.refused = Some((talk.peer.clone(), now + REFUSED));
            }
            return Ok(vec![talk.say("no")]);
        }
        let number = talk.number().ok_or_else(gone)?;
        if digits(number) != digits(shown) {
            if talk.asked || talk.yes {
                return Err(gone());
            }
            return Err(format!(
                "That is not the number. Type it again. If {} does show it, say no: some other \
                 device is asking.",
                quoted(&talk.name)
            ));
        }
        if talk.yes {
            return Ok(vec![]);
        }
        (talk.yes, talk.again) = (true, now + AGAIN);
        let said = talk.say("yes");
        Ok([said].into_iter().chain(self.agreed(now)).collect())
    }

    /// Goes on once both users have said yes.
    fn agreed(&mut self, now: Instant) -> Option<Act> {
        let talk = self.talk.as_mut().filter(|t| t.both())?;
        talk.until = now + LINK;
        (!talk.joins()).then(|| Act::MakeCode(talk.peer.clone()))
    }

    /// The code that [`Act::MakeCode`] asked for. It goes to nobody if the
    /// request ended meanwhile.
    pub fn made(&mut self, peer: &str, made: String) -> Option<Act> {
        let talk = self.talk.as_mut().filter(|t| t.peer == peer && t.both() && !t.joins())?;
        let act = talk.say_with("code", "code", &made);
        talk.code = Code::Made(made);
        Some(act)
    }

    /// A message of this kind from `peer`, which may be anyone nearby.
    pub fn hear(&mut self, peer: &str, body: &Value, grouped: bool, now: Instant) -> Vec<Act> {
        if body["do"] == "ask" {
            return self.hear_ask(peer, body, grouped, now);
        }
        let question = part(&body["about"]);
        let ours = |t: &&mut Talk| t.peer == peer && question == Some(t.question);
        let Some(talk) = self.talk.as_mut().filter(ours) else { return vec![] };
        match body["do"].as_str() {
            Some("reply") if talk.asked && talk.number().is_none() => {
                let Some(theirs) = part(&body["part"]) else { return vec![] };
                talk.name = plain_name(body["name"].as_str().unwrap_or(&talk.name), peer);
                talk.they_grouped = body["grouped"] == true;
                talk.number = Number::Known(number((&self.me, &talk.part), (peer, &theirs)));
                (talk.until, talk.again) = (now + LIFE, now + AGAIN);
                vec![talk.open()]
            }
            Some("open") if !talk.asked && talk.number().is_none() => {
                let theirs = part(&body["part"]).filter(|p| promise(p) == talk.question);
                let Some(theirs) = theirs else {
                    log::warn!("a device that asked to link did not keep its promise");
                    return self.end(now).map(|talk| talk.say("no")).into_iter().collect();
                };
                talk.number = Number::Known(number((peer, &theirs), (&self.me, &talk.part)));
                talk.until = now + LIFE;
                vec![]
            }
            Some("yes") if talk.number().is_some() && !talk.they_yes => {
                talk.they_yes = true;
                self.agreed(now).into_iter().collect()
            }
            // The one that joins says yes until it has the code.
            Some("yes") => match &talk.code {
                Code::Made(made) => vec![talk.say_with("code", "code", made)],
                Code::Awaited | Code::Used => vec![],
            },
            // The other one sends it once its user said yes, which this may
            // hear of later.
            Some("code") if talk.yes && talk.joins() && !matches!(talk.code, Code::Used) => {
                let code = body["code"].as_str().unwrap_or_default();
                if maker_of(code) != peer {
                    return self.end(now).map(|talk| talk.say("no")).into_iter().collect();
                }
                (talk.they_yes, talk.code, talk.until) = (true, Code::Used, now + LINK);
                let (code, leave) = (code.to_owned(), talk.grouped);
                vec![Act::UseCode { peer: peer.to_owned(), code, leave }]
            }
            Some("no") => {
                let (name, told) = (quoted(&talk.name), talk.wanted || talk.yes);
                self.end(now);
                told.then(|| Act::Failed(format!("{name} did not go on with it.")))
                    .into_iter()
                    .collect()
            }
            // To press Link on the other device too ends its wait. This one goes
            // on asking until then, so that the two questions meet.
            Some("busy") if talk.asked && matches!(talk.number, Number::Unknown) => {
                (talk.number, talk.until) = (Number::Busy, now + LIFE);
                vec![]
            }
            _ => vec![],
        }
    }

    fn hear_ask(&mut self, peer: &str, body: &Value, grouped: bool, now: Instant) -> Vec<Act> {
        let Some(question) = part(&body["promise"]).filter(|_| body["v"] == VERSION) else {
            return vec![];
        };
        let send = |body| vec![Act::Send(peer.to_owned(), body)];
        if self.refused.as_ref().is_some_and(|(who, until)| who == peer && now < *until) {
            return send(about(&question, "no"));
        }
        let busy = about(&question, "busy");
        match &self.talk {
            Some(talk) if talk.peer != peer => return send(busy),
            // Both asked at once: the question of the lower address counts,
            // unless the other was answered already.
            Some(talk) if talk.asked && (self.me.as_str() < peer || talk.number().is_some()) => {
                return vec![];
            }
            _ => {}
        }
        let me = self.name.clone();
        let reply = |part: &Part, grouped: bool| {
            let mut body = about(&question, "reply");
            (body["name"], body["grouped"]) = (json!(me), json!(grouped));
            body["part"] = json!(text(part));
            body
        };
        // The same question again gets the same answer, and changes nothing. But
        // this device's own, sent back to it, does not get its part.
        if let Some(talk) = self.talk.as_ref().filter(|t| !t.asked && t.question == question) {
            return send(reply(&talk.part, talk.grouped));
        }
        // Another question ends the one before it, which was a guess too.
        // From the same device, so this user still waits for it.
        let waits = self.end(now).filter(|talk| talk.wanted);
        if !self.requests && waits.is_none() {
            return send(busy);
        }
        if self.shut.is_some_and(|until| now < until) {
            let why = |talk: Talk| {
                let name = quoted(&talk.name);
                Act::Failed(format!("{name} asked again too many times. Try again."))
            };
            return send(busy).into_iter().chain(waits.map(why)).collect();
        }
        let Ok(part) = random() else { return vec![] };
        let reply = reply(&part, grouped);
        self.talk = Some(Talk {
            peer: peer.to_owned(),
            name: plain_name(body["name"].as_str().unwrap_or_default(), peer),
            asked: false,
            wanted: waits.is_some(),
            again: now,
            part,
            question,
            number: Number::Unknown,
            grouped,
            they_grouped: body["grouped"] == true,
            yes: false,
            they_yes: false,
            code: Code::Awaited,
            until: now + ANSWER,
        });
        send(reply)
    }

    /// Says again what was not answered, and ends what took too long.
    pub fn tick(&mut self, now: Instant) -> Vec<Act> {
        let Some(talk) = &mut self.talk else { return vec![] };
        if now < talk.until {
            if now < talk.again {
                return vec![];
            }
            talk.again = now + AGAIN;
            return self.talk.as_ref().map(|talk| self.unheard(talk)).unwrap_or_default();
        }
        let name = quoted(&talk.name);
        let why = if talk.both() {
            Some(format!("{name} was not linked. Try again, or use a code."))
        } else if talk.is_busy() {
            Some(format!("{name} took no request. Try again later, or use a code."))
        } else if talk.wanted && talk.number().is_none() {
            Some(format!(
                "{name} did not answer. Check that hopdesk is running there and up to date, or \
                 use a code."
            ))
        } else if talk.wanted && talk.they_yes {
            Some("Nobody said yes on this device in time. Try again.".to_owned())
        } else if talk.wanted || talk.yes {
            Some(format!("Nobody said yes on {name} in time. Try again."))
        } else {
            None // nobody here had a part in it
        };
        self.end(now);
        why.map(Act::Failed).into_iter().collect()
    }

    /// Ends it with `peer`, which will not be linked. Anyone can bring that about
    /// for what they asked, with a wrong code, so it counts like any other end.
    pub fn done(&mut self, peer: &str, now: Instant) {
        if self.peer() == Some(peer) {
            self.end(now);
        }
    }

    /// This device cannot go on with `peer`, and says so there and here.
    pub fn fail(&mut self, peer: &str, why: String, now: Instant) -> Vec<Act> {
        if self.peer() != Some(peer) {
            return vec![];
        }
        let no = self.end(now).map(|talk| talk.say("no"));
        no.into_iter().chain([Act::Failed(why)]).collect()
    }

    /// Ends it with `peer`, which is linked now. This user said yes to that, so
    /// what came to nothing before it counts no more.
    pub fn linked(&mut self, peer: &str) {
        if self.talk.take_if(|talk| talk.peer == peer).is_some() {
            (self.guesses, self.shut) = (0, None);
        }
    }

    pub fn peer(&self) -> Option<&str> {
        self.talk.as_ref().map(|talk| talk.peer.as_str())
    }

    /// Who waits for the user of this device to say yes or no.
    pub fn waiting(&self) -> Option<&str> {
        let talk = self.talk.as_ref()?;
        (!talk.wanted && !talk.yes && talk.number().is_some()).then_some(&talk.name)
    }

    /// What to show, once there is something to say.
    pub fn view(&self) -> Option<Value> {
        let talk = self.talk.as_ref().filter(|t| t.wanted || t.number().is_some())?;
        let to_type = !talk.asked && !talk.yes && talk.number().is_some();
        Some(json!({
            "address": talk.peer,
            "name": talk.name,
            "what": talk.what(),
            "hint": talk.hint(),
            "wanted": talk.wanted,
            "busy": talk.is_busy(),
            // Not while it is to be typed, or it could be copied from here.
            "number": talk.number().filter(|_| !to_type),
            "type": to_type,
            "question": text(&talk.question),
            "yes": talk.yes,
            "linking": talk.both(),
            "leaves": talk.joins() && talk.grouped,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "off1a";
    const B: &str = "off1b";

    struct Two {
        a: Meet,
        b: Meet,
        grouped: (bool, bool),
        now: Instant,
        /// What is left once the messages have gone back and forth.
        did: Vec<(&'static str, Act)>,
    }

    impl Two {
        fn new(grouped: (bool, bool)) -> Two {
            let (a, b) = (Meet::new(A, "Mac", true), Meet::new(B, "PC", true));
            Two { a, b, grouped, now: Instant::now(), did: vec![] }
        }

        fn pass(&mut self, from: &'static str, acts: Vec<Act>) {
            for act in acts {
                match act {
                    Act::Send(to, body) => {
                        let (now, (a, b)) = (self.now, self.grouped);
                        let (to, acts) = match to.as_str() {
                            A => (A, self.a.hear(from, &body, a, now)),
                            _ => (B, self.b.hear(from, &body, b, now)),
                        };
                        self.pass(to, acts);
                    }
                    act => self.did.push((from, act)),
                }
            }
        }

        fn ask(&mut self) -> String {
            let acts = self.a.ask(B, "PC", self.grouped.0, self.now).unwrap();
            self.pass(A, acts);
            self.same_number()
        }

        /// Both know it. One shows it, and it is to be typed on the other.
        fn same_number(&self) -> String {
            let known = [&self.a, &self.b].map(|m| m.talk.as_ref().unwrap().number().unwrap());
            assert_eq!(known[0], known[1]);
            for meet in [&self.a, &self.b] {
                let (talk, view) = (meet.talk.as_ref().unwrap(), meet.view().unwrap());
                let to_type = !talk.asked && !talk.yes;
                assert_eq!((&view["type"], view["number"].is_null()), (&json!(to_type), to_type));
            }
            known[0].to_owned()
        }

        fn yes(&mut self, who: &'static str, shown: &str) {
            let now = self.now;
            let meet = if who == A { &mut self.a } else { &mut self.b };
            let acts = meet.answer(true, shown, now).unwrap();
            self.pass(who, acts);
        }
    }

    #[test]
    fn a_code_is_made_only_after_both_said_yes() {
        for first in [A, B] {
            let mut two = Two::new((false, false));
            let shown = two.ask();
            assert_eq!(shown.len(), 7);
            assert_eq!((two.a.waiting(), two.b.waiting()), (None, Some("Mac")));
            two.yes(first, &shown);
            assert_eq!(two.did, []);
            two.yes(if first == A { B } else { A }, &shown);
            assert_eq!(two.did, [(B, Act::MakeCode(A.into()))]);
            two.did.clear();
            let made = format!("oplink1.{B}.9.x");
            let sent = code(&two.a, &made);
            two.pass(B, vec![Act::Send(A.into(), sent)]);
            let used = Act::UseCode { peer: B.into(), code: made, leave: false };
            assert_eq!(two.did, [(A, used)]);
            // Once. To use it again could undo what the first use did.
            let sent = code(&two.a, &format!("oplink1.{B}.9.y"));
            two.pass(B, vec![Act::Send(A.into(), sent)]);
            assert_eq!(two.did.len(), 1);
            assert_eq!(two.a.tick(two.now + AGAIN), []);
            two.a.linked(B);
            assert!(two.a.view().is_none());
        }
    }

    #[test]
    fn the_one_that_is_alone_joins_the_others() {
        // Who is linked with others, who makes the code, whether a leaves.
        for (grouped, maker, leaves) in [
            ((false, false), B, false),
            ((false, true), B, false),
            ((true, false), A, false),
            ((true, true), B, true),
        ] {
            let mut two = Two::new(grouped);
            let shown = two.ask();
            assert_eq!(two.a.view().unwrap()["leaves"], leaves);
            assert_eq!(two.b.view().unwrap()["leaves"], false);
            two.yes(A, &shown);
            two.yes(B, &shown);
            let to = if maker == A { B } else { A };
            assert_eq!(two.did, [(maker, Act::MakeCode(to.into()))], "{grouped:?}");
        }
    }

    #[test]
    fn a_device_in_the_middle_cannot_choose_the_number() {
        let now = Instant::now();
        let mut b = Meet::new(B, "PC", true);
        assert_eq!(b.hear(A, &ask_with(&[1; 32]), false, now).len(), 1);
        assert!(b.view().is_none(), "nothing shows before there is a number");
        // Another part than the promised one, as if searched for.
        let (mut open, no) = (say(&b, "open"), say(&b, "no"));
        open["part"] = json!(text(&[2; 32]));
        assert_eq!(b.hear(A, &open, false, now), [Act::Send(A.into(), no)]);
        assert!(b.view().is_none());

        // Other devices, or other parts, give another number.
        let of = |x: &str, y: &str, p: u8, q: u8| number((x, &[p; 32]), (y, &[q; 32]));
        let one = of(A, B, 1, 2);
        for other in [of(B, A, 1, 2), of(A, "off1c", 1, 2), of(A, B, 3, 2), of(A, B, 1, 3)] {
            assert_ne!(one, other);
        }
    }

    /// A question from someone whose part is `part`.
    fn ask_with(part: &Part) -> Value {
        json!({ "do": "ask", "v": VERSION, "name": "Mac", "promise": text(&promise(part)) })
    }

    /// What someone says about that question, with that part.
    fn say_with(part: &Part, what: &str) -> Value {
        let mut body = about(&promise(part), what);
        body["part"] = json!(text(part));
        body
    }

    /// What the other device says about what `meet` is at.
    fn say(meet: &Meet, what: &str) -> Value {
        about(&meet.talk.as_ref().unwrap().question, what)
    }

    /// The same, with a code.
    fn code(meet: &Meet, code: &str) -> Value {
        let mut body = say(meet, "code");
        body["code"] = json!(code);
        body
    }

    /// How many parts `b` gives away in `time` to one that asks all the time and
    /// has no use for the number.
    fn guesses(b: &mut Meet, start: Instant, time: Duration, then: &[&str], alone: bool) -> usize {
        let mut got = 0;
        for n in 0..time.as_secs() * 5 {
            let now = start + Duration::from_millis(n * 200);
            b.tick(now);
            let mut p = [0; 32];
            p[..8].copy_from_slice(&n.to_be_bytes());
            let from = if alone { A.to_owned() } else { format!("{A}{n}") };
            let ask = ask_with(&p);
            let answered = |act: &Act| matches!(act, Act::Send(_, body) if body["do"] == "reply");
            got += b.hear(&from, &ask, false, now).iter().filter(|act| answered(act)).count();
            for what in then {
                match *what {
                    "refused" => b.done(&from, now),
                    what => drop(b.hear(&from, &say_with(&p, what), false, now)),
                }
            }
        }
        got
    }

    #[test]
    fn a_device_that_asks_again_and_again_gets_few_guesses() {
        let start = Instant::now();
        // It asks something else, or gives up before or after its number shows.
        // Or it has its request refused, with a code that nobody made.
        for then in [&[][..], &["no"], &["open", "no"], &["refused"], &["open", "refused"]] {
            for alone in [true, false] {
                let mut b = Meet::new(B, "PC", true);
                let hour = guesses(&mut b, start, Duration::from_secs(3600), then, alone);
                assert!((3..=16).contains(&hour), "{then:?}: {hour} in an hour");
            }
        }
        // While the user waits for another device, with the lower address and
        // so with the question that counts.
        let mut b = Meet::new(B, "PC", true);
        b.ask(A, "Mac", false, start).unwrap();
        let few = guesses(&mut b, start, LIFE, &[], true);
        assert!(few <= 7, "{few} while the user looks");
    }

    /// One request that nobody answers. Whether it was heard at all.
    fn ignored(b: &mut Meet, now: Instant) -> bool {
        let acts = b.hear(A, &ask_with(&[1; 32]), false, now);
        b.hear(A, &say_with(&[1; 32], "no"), false, now);
        matches!(&acts[..], [Act::Send(_, body)] if body["do"] == "reply")
    }

    #[test]
    fn requests_that_came_to_nothing_are_forgotten_in_time() {
        let mut b = Meet::new(B, "PC", true);
        let mut now = Instant::now();
        for _ in 0..20 {
            assert!(ignored(&mut b, now));
            now += WAIT_LONGEST;
        }
        assert!(ignored(&mut b, now));
        assert!(!ignored(&mut b, now + WAIT_LONGEST / 2), "it has to wait");
        now += FORGET;
        for _ in 0..=FREE {
            assert!(ignored(&mut b, now));
        }
        assert!(!ignored(&mut b, now));
        assert!(ignored(&mut b, now + WAIT), "the waits start short again");
    }

    #[test]
    fn to_keep_still_until_all_is_forgotten_gains_few_guesses() {
        let start = Instant::now();
        let day = Duration::from_secs(24 * 3600);
        for burst in 1..30 {
            let (mut b, mut now, mut got) = (Meet::new(B, "PC", true), start, 0);
            while now < start + day {
                for _ in 0..burst {
                    while !ignored(&mut b, now) {
                        now += WAIT;
                    }
                    got += 1;
                }
                now += FORGET;
            }
            assert!(got <= 9 * 24, "{got} in a day, {burst} at a time");
        }
    }

    #[test]
    fn a_link_makes_up_for_what_came_to_nothing() {
        let mut two = Two::new((false, false));
        for _ in 0..FREE {
            assert!(ignored(&mut two.b, two.now));
        }
        let shown = two.ask();
        two.yes(A, &shown);
        two.yes(B, &shown);
        two.b.linked(A);
        for _ in 0..=FREE {
            assert!(ignored(&mut two.b, two.now));
        }
    }

    #[test]
    fn after_too_many_requests_the_user_can_still_ask() {
        let mut two = Two::new((false, false));
        for _ in 0..=FREE {
            two.ask();
            let acts = two.a.answer(false, "", two.now).unwrap();
            two.pass(A, acts);
        }
        let acts = two.a.ask(B, "PC", false, two.now).unwrap();
        two.pass(A, acts);
        let view = two.a.view().unwrap();
        assert!(view["busy"] == true && view["number"].is_null(), "{view}");
        assert!(two.b.view().is_none() && two.did.is_empty());
        // On the device that was asked too often, or anywhere a little later.
        let acts = two.b.ask(A, "Mac", false, two.now).unwrap();
        two.pass(B, acts);
        two.now += AGAIN;
        let acts = two.a.tick(two.now);
        two.pass(A, acts);
        two.same_number();
        let acts = two.b.answer(false, "", two.now).unwrap();
        two.pass(B, acts);
        two.now += REFUSED;
        two.ask();
    }

    #[test]
    fn two_that_were_both_asked_too_often_still_link() {
        for (first, second) in [(A, B), (B, A)] {
            let mut two = Two::new((false, false));
            for meet in [&mut two.a, &mut two.b] {
                for _ in 0..=FREE {
                    meet.hear("off1c", &ask_with(&[1; 32]), false, two.now);
                    meet.hear("off1c", &say_with(&[1; 32], "no"), false, two.now);
                }
                assert!(meet.shut.is_some());
            }
            for who in [first, second] {
                let (meet, other) = if who == A { (&mut two.a, B) } else { (&mut two.b, A) };
                let acts = meet.ask(other, "x", false, two.now).unwrap();
                two.pass(who, acts);
                two.now += AGAIN;
            }
            for who in [A, B] {
                let meet = if who == A { &mut two.a } else { &mut two.b };
                let acts = meet.tick(two.now);
                two.pass(who, acts);
            }
            two.same_number();
            assert_eq!(two.did, []);
        }
    }

    #[test]
    fn one_that_takes_no_question_is_asked_until_it_does_or_time_is_up() {
        let start = Instant::now();
        let mut a = Meet::new(A, "Mac", true);
        a.ask(B, "PC", false, start).unwrap();
        let busy = say(&a, "busy");
        assert_eq!(a.hear(B, &busy, false, start), []);
        // To hear it again does not make the time longer.
        assert_eq!(a.hear(B, &busy, false, start + ANSWER), []);
        assert!(matches!(a.tick(start + ANSWER)[..], [Act::Send(..)]));
        assert!(matches!(a.tick(start + LIFE)[..], [Act::Failed(_)]));
        assert!(a.view().is_none());
    }

    #[test]
    fn a_code_that_was_lost_is_sent_again() {
        let mut two = Two::new((false, false));
        let shown = two.ask();
        // Not for one that did not agree yet.
        assert_eq!(two.b.made(A, format!("oplink1.{B}.9.x")), None);
        two.yes(A, &shown);
        two.yes(B, &shown);
        two.did.clear();
        let made = format!("oplink1.{B}.9.x");
        assert!(two.b.made(A, made.clone()).is_some(), "and it is lost");
        two.now += AGAIN;
        let again = two.a.tick(two.now);
        two.pass(A, again);
        let used = Act::UseCode { peer: B.into(), code: made.clone(), leave: false };
        assert_eq!(two.did, [(A, used)]);
        assert_eq!(two.a.tick(two.now + AGAIN), [], "it has what it needs");
        // Nor for one that gave up.
        two.b.done(A, two.now);
        assert_eq!(two.b.made(A, made), None);
    }

    #[test]
    fn a_question_that_was_answered_is_not_taken_over() {
        let mut two = Two::new((false, false));
        let acts = two.b.ask(A, "Mac", false, two.now).unwrap();
        two.pass(B, acts);
        let shown = two.b.view().unwrap();
        assert_eq!(two.b.hear(A, &ask_with(&[1; 32]), false, two.now), []);
        assert_eq!(two.b.view().unwrap(), shown);
    }

    #[test]
    fn nothing_happens_without_this_users_yes() {
        let mut two = Two::new((false, false));
        let shown = two.ask();
        let now = two.now;
        let (yes, made) = (say(&two.a, "yes"), code(&two.a, &format!("oplink1.{B}.9.x")));
        assert_eq!(two.a.hear(B, &yes, false, now), []);
        assert_eq!(two.a.hear(B, &made, false, now), []);
        assert!(two.a.answer(true, "000 00x", now).is_err());
        // Nor with a code of some other device.
        two.yes(A, &shown);
        let (other, no) = (code(&two.a, "oplink1.off1c.9.x"), say(&two.a, "no"));
        assert_eq!(two.a.hear(B, &other, false, now), [Act::Send(B.into(), no)]);
        // Or from one that was never asked.
        assert_eq!(two.b.hear("off1c", &yes, false, now), []);
    }

    #[test]
    fn a_link_that_never_comes_about_is_told_on_both() {
        let mut two = Two::new((false, false));
        let shown = two.ask();
        two.yes(A, &shown);
        two.yes(B, &shown);
        for meet in [&mut two.a, &mut two.b] {
            assert!(!matches!(meet.tick(two.now + LINK / 2)[..], [Act::Failed(_)]));
            assert!(matches!(meet.tick(two.now + LINK)[..], [Act::Failed(_)]));
            assert!(meet.view().is_none());
        }
    }

    #[test]
    fn a_refusal_is_told_and_holds_for_a_while() {
        let mut two = Two::new((false, false));
        two.ask();
        let acts = two.b.answer(false, "", two.now).unwrap();
        two.pass(B, acts);
        assert!(matches!(two.did[..], [(A, Act::Failed(_))]));
        assert!(two.a.view().is_none() && two.b.view().is_none());
        let acts = two.a.ask(B, "PC", false, two.now).unwrap();
        two.pass(A, acts);
        assert!(two.a.view().is_none() && two.b.view().is_none());
        two.now += REFUSED;
        two.ask();
    }

    #[test]
    fn to_cancel_what_both_wanted_is_no_refusal() {
        let mut two = Two::new((false, false));
        two.ask();
        assert_eq!(two.b.ask(A, "Mac", false, two.now), Ok(vec![]));
        let acts = two.b.answer(false, "", two.now).unwrap();
        two.pass(B, acts);
        two.ask();
    }

    #[test]
    fn one_that_waits_is_told_when_the_other_asks_too_often() {
        let (mut b, now) = (Meet::new(B, "PC", true), Instant::now());
        b.hear(A, &ask_with(&[0; 32]), false, now);
        b.ask(A, "Mac", false, now).unwrap();
        for n in 1..=FREE as u8 {
            assert_eq!(b.hear(A, &ask_with(&[n; 32]), false, now).len(), 1);
            assert!(b.view().is_some());
        }
        let acts = b.hear(A, &ask_with(&[9; 32]), false, now);
        assert!(matches!(&acts[..], [Act::Send(_, body), Act::Failed(_)] if body["do"] == "busy"));
        assert!(b.view().is_none());
        // To press Link again, as it says, goes on.
        assert_eq!(b.ask(A, "Mac", false, now).unwrap().len(), 1);
    }

    #[test]
    fn who_did_not_say_yes_in_time_is_told_right() {
        for (says, a_told, b_told) in
            [(A, Some("yes on “PC”"), None), (B, Some("yes on this device"), Some("yes on “Mac”"))]
        {
            let mut two = Two::new((false, false));
            let shown = two.ask();
            two.yes(says, &shown);
            for (meet, told) in [(&mut two.a, a_told), (&mut two.b, b_told)] {
                let acts = meet.tick(two.now + LIFE);
                let why = acts.iter().find_map(|act| match act {
                    Act::Failed(why) => Some(why.as_str()),
                    _ => None,
                });
                assert_eq!(why.is_some(), told.is_some(), "{says}: {why:?}");
                assert!(why.unwrap_or_default().contains(told.unwrap_or_default()), "{why:?}");
            }
        }
    }

    #[test]
    fn two_that_ask_at_once_see_one_number() {
        let mut two = Two::new((false, false));
        let from_a = two.a.ask(B, "PC", false, two.now).unwrap();
        let from_b = two.b.ask(A, "Mac", false, two.now).unwrap();
        two.pass(B, from_b);
        two.pass(A, from_a);
        two.same_number();
    }

    #[test]
    fn the_number_is_typed_on_the_one_that_was_asked() {
        // Also when its user pressed Link there too.
        for wanted in [false, true] {
            let mut two = Two::new((false, false));
            let shown = two.ask();
            if wanted {
                assert_eq!(two.b.ask(A, "Mac", false, two.now), Ok(vec![]));
            }
            let before = two.b.view().unwrap();
            assert!(!before.to_string().contains(&shown), "{before}");
            // A yes without the number is none, and neither is a wrong one. Both
            // leave the request as it was.
            let other = if shown.starts_with('1') { "200 000" } else { "100 000" };
            for wrong in ["", other, &shown[..6]] {
                let why = two.b.answer(true, wrong, two.now).unwrap_err();
                assert!(why.contains("not the number") && !why.contains(&shown), "{why}");
            }
            assert_eq!((two.b.view().unwrap(), two.b.guesses), (before, 0));
            // The space does not matter. Then it shows here as well.
            two.yes(B, &format!(" {}", shown.replace(' ', "")));
            assert_eq!(two.b.view().unwrap()["number"], shown);
            assert_eq!(two.did, []);
            two.yes(A, &shown);
            assert_eq!(two.did, [(B, Act::MakeCode(A.into()))]);
        }
    }

    #[test]
    fn one_that_pressed_link_is_told_from_the_start() {
        let ask = ask_with(&[1; 32]);
        // Before the other's question came, and after it.
        for first in [true, false] {
            let (mut b, now) = (Meet::new(B, "PC", true), Instant::now());
            if first {
                b.ask(A, "Mac", false, now).unwrap();
            }
            assert_eq!(b.hear(A, &ask, false, now).len(), 1);
            if !first {
                assert!(b.view().is_none());
                assert_eq!(b.ask(A, "Mac", false, now), Ok(vec![]));
            }
            let view = b.view().unwrap();
            assert!(view["wanted"] == true && view["number"].is_null(), "{view}");
            // The other goes away, and the user hears of it.
            assert!(matches!(b.tick(now + ANSWER)[..], [Act::Failed(_)]));
        }
    }

    #[test]
    fn what_is_about_an_earlier_question_is_not_taken_for_the_new_one() {
        let mut two = Two::new((false, false));
        let ask = two.a.ask(B, "PC", false, two.now).unwrap();
        let [Act::Send(_, ask)] = &ask[..] else { panic!("{ask:?}") };
        let late = two.b.hear(A, ask, false, two.now);
        let old = say(&two.a, "yes");
        // The user cancels and asks again before the answer is here.
        let mut acts = two.a.answer(false, "", two.now).unwrap();
        acts.extend(two.a.ask(B, "PC", false, two.now).unwrap());
        two.pass(B, late);
        assert!(two.a.view().unwrap()["number"].is_null(), "that is no answer to this one");
        two.pass(A, acts);
        let shown = two.same_number();
        // A yes to a number that is gone is none to this one, and an old no
        // ends nothing.
        for what in ["yes", "no", "busy"] {
            let mut late = old.clone();
            late["do"] = json!(what);
            assert_eq!(two.a.hear(B, &late, false, two.now), []);
            assert_eq!(two.b.hear(A, &late, false, two.now), []);
        }
        two.yes(A, &shown);
        assert_eq!(two.did, []);
        two.yes(B, &shown);
        assert_eq!(two.did, [(B, Act::MakeCode(A.into()))]);
    }

    #[test]
    fn a_question_that_is_sent_back_does_not_tell_this_devices_part() {
        // The higher address, whose question gives way to another.
        let (mut b, now) = (Meet::new(B, "PC", true), Instant::now());
        let acts = b.ask(A, "Mac", false, now).unwrap();
        let [Act::Send(_, ask)] = &acts[..] else { panic!("{acts:?}") };
        let mine = text(&b.talk.as_ref().unwrap().part);
        let acts = b.hear(A, ask, false, now);
        assert!(!format!("{acts:?}").contains(&mine), "{acts:?}");
    }

    #[test]
    fn a_question_from_another_version_is_not_answered() {
        let (mut b, now) = (Meet::new(B, "PC", true), Instant::now());
        for version in [json!(VERSION + 1), Value::Null] {
            let mut ask = ask_with(&[1; 32]);
            ask["v"] = version;
            assert_eq!(b.hear(A, &ask, false, now), []);
        }
        assert!(b.talk.is_none() && b.guesses == 0);
    }

    #[test]
    fn a_request_that_came_by_itself_says_when_to_say_no() {
        let mut two = Two::new((true, true));
        let shown = two.ask();
        let of = |meet: &Meet, key: &str| meet.view().unwrap()[key].as_str().unwrap().to_owned();
        assert!(of(&two.a, "what").contains("settings on “PC”"));
        assert!(of(&two.a, "hint").starts_with("This device then leaves the others"));
        assert!(of(&two.a, "hint").contains("once “PC” has taken the number"));
        assert!(of(&two.b, "what").starts_with("“Mac” wants to link"));
        assert!(of(&two.b, "hint").contains("Say no if you are not linking them now"));
        two.yes(B, &shown);
        assert_eq!((&*of(&two.b, "what"), &*of(&two.b, "hint")), ("Now say yes on “Mac” too.", ""));

        // The other way round, the number is still to be typed.
        let mut two = Two::new((false, false));
        let shown = two.ask();
        two.yes(A, &shown);
        assert_eq!(of(&two.a, "what"), "Now type this number on “PC”.");
    }

    #[test]
    fn with_requests_off_only_the_one_that_this_user_picked_is_heard() {
        // Whoever has the lower address, whose question counts.
        for (off, on) in [(A, B), (B, A)] {
            let mut two = Two::new((false, false));
            let quiet = if off == A { &mut two.a } else { &mut two.b };
            quiet.requests = false;
            let acts = quiet.hear("off1c", &ask_with(&[1; 32]), false, two.now);
            assert_eq!(acts, [Act::Send("off1c".into(), about(&promise(&[1; 32]), "busy"))]);
            for (who, other) in [(on, off), (off, on)] {
                let meet = if who == A { &mut two.a } else { &mut two.b };
                let acts = meet.ask(other, "x", false, two.now).unwrap();
                two.pass(who, acts);
                let quiet = if off == A { &two.a } else { &two.b };
                assert_eq!(
                    quiet.view().is_some(),
                    who == off,
                    "it shows once Link is pressed there"
                );
            }
            two.now += AGAIN;
            for who in [A, B] {
                let meet = if who == A { &mut two.a } else { &mut two.b };
                let acts = meet.tick(two.now);
                two.pass(who, acts);
            }
            two.same_number();
            assert_eq!(two.did, []);
        }
    }

    #[test]
    fn a_third_device_has_to_wait() {
        let mut two = Two::new((false, false));
        let shown = two.ask();
        let (ask, busy) = (ask_with(&[1; 32]), about(&promise(&[1; 32]), "busy"));
        assert_eq!(two.b.hear("off1c", &ask, false, two.now), [Act::Send("off1c".into(), busy)]);
        assert_eq!(two.same_number(), shown);
    }

    #[test]
    fn a_question_is_repeated_without_harm_and_what_takes_long_ends() {
        let start = Instant::now();
        let mut a = Meet::new(A, "Mac", true);
        let first = a.ask(B, "PC", false, start).unwrap();
        assert_eq!(a.tick(start), []);
        assert_eq!(a.tick(start + AGAIN), first);
        assert_eq!(a.tick(start + AGAIN), []);
        assert!(matches!(a.tick(start + ANSWER)[..], [Act::Failed(_)]));
        assert!(a.view().is_none());

        // One that nobody here looked at goes without a word.
        let mut two = Two::new((false, false));
        let again = two.a.ask(B, "PC", false, two.now).unwrap();
        two.pass(A, again.clone());
        let shown = two.b.view().unwrap();
        two.pass(A, again);
        assert_eq!(two.b.view().unwrap(), shown);
        two.same_number();
        assert_eq!(two.b.tick(two.now + AGAIN), [], "it waits for its user");
        assert_eq!(two.b.tick(two.now + LIFE), []);
        assert!(two.b.view().is_none());
    }

    #[test]
    fn what_was_lost_on_the_way_is_said_again() {
        let mut two = Two::new((false, false));
        let ask = two.a.ask(B, "PC", false, two.now).unwrap();
        let [Act::Send(_, ask)] = &ask[..] else { panic!("{ask:?}") };
        let reply = two.b.hear(A, ask, false, two.now);
        let [Act::Send(_, reply)] = &reply[..] else { panic!("{reply:?}") };
        // The part that was promised is lost, so only one shows a number.
        assert_eq!(two.a.hear(B, reply, false, two.now).len(), 1);
        assert!(two.b.view().is_none());
        assert_eq!(two.a.tick(two.now), []);
        two.now += AGAIN;
        let again = two.a.tick(two.now);
        two.pass(A, again);
        let shown = two.same_number();

        // Then the yes of the one that joins, which hears the other's.
        two.a.answer(true, &shown, two.now).unwrap();
        two.yes(B, &shown);
        assert_eq!(two.did, []);
        two.now += AGAIN;
        let again = two.a.tick(two.now);
        two.pass(A, again);
        assert_eq!(two.did, [(B, Act::MakeCode(A.into()))]);
        // The other has nothing left to say, and hears no yes twice.
        assert_eq!(two.b.tick(two.now + AGAIN), []);
        let again = two.a.tick(two.now + AGAIN);
        two.pass(A, again);
        assert_eq!(two.did.len(), 1);
    }
}
