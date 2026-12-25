//! Input frames: bytes in, values out.
//!
//! Every frame starts `version(1) type(1)`. A frame of another version or
//! type, or of the wrong length, decodes to `None` and is dropped.
//!
//! `session` numbers a stretch of control. The pointer and the keys travel
//! separately, so a button or key frame carries the pointer totals of its
//! moment, and the receiver applies them first.

use std::fmt;

pub const VERSION: u8 = 1;
pub const MAX_FRAME: usize = 1024;

/// Keys for a "latest" send, where a newer value replaces an older one.
pub const LATEST_POINTER: u8 = 0;
pub const LATEST_SCROLL: u8 = 1;
pub const LATEST_PING: u8 = 2;

/// Totals are fixed point, this many steps to a pixel.
pub const SCALE: f64 = 64.0;

pub const SHIFT: u8 = 1;
pub const CTRL: u8 = 2;
pub const ALT: u8 = 4;
pub const GUI: u8 = 8;
pub const ALTGR: u8 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Os {
    Macos,
    Windows,
    Linux,
    /// A phone or tablet. It has no screen to put a pointer on: it only
    /// controls others.
    Android,
}

impl Os {
    pub fn name(self) -> &'static str {
        match self {
            Os::Macos => "macos",
            Os::Windows => "windows",
            Os::Linux => "linux",
            Os::Android => "android",
        }
    }

    /// Whether shortcuts are made with Cmd. The others use Ctrl.
    pub fn uses_cmd(self) -> bool {
        self == Os::Macos
    }

    pub fn is_phone(self) -> bool {
        self == Os::Android
    }

    pub fn from_name(name: &str) -> Option<Os> {
        match name {
            "macos" => Some(Os::Macos),
            "windows" => Some(Os::Windows),
            "linux" => Some(Os::Linux),
            "android" => Some(Os::Android),
            _ => None,
        }
    }
}

/// A keyboard key as it was pressed on the sender.
#[derive(Clone, PartialEq, Eq)]
pub struct Key {
    /// USB HID usage, page 7: which physical key.
    pub usage: u16,
    pub down: bool,
    pub repeat: bool,
    /// A dead key: it typed nothing yet.
    pub dead: bool,
    pub mods: u8,
    /// What it typed on the sender's layout, if anything. In a shortcut, what
    /// the key types by itself, which older versions leave out.
    pub char: String,
}

/// Never lets a keystroke reach a log.
impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(...)")
    }
}

/// One monitor as a device reports it, in its own pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Screen {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub scale: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hello {
    pub os: Os,
    pub name: String,
    pub session: u32,
    pub monitors: Vec<Screen>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Frame {
    /// Running totals since the pointer entered.
    Pointer {
        session: u32,
        x: i32,
        y: i32,
    },
    /// Running totals; 120 is one notch of a wheel.
    Scroll {
        session: u32,
        x: i32,
        y: i32,
    },
    Key {
        session: u32,
        x: i32,
        y: i32,
        key: Key,
    },
    /// 1 left, 2 right, 3 middle, 4 back, 5 forward.
    Button {
        session: u32,
        x: i32,
        y: i32,
        button: u8,
        down: bool,
        mods: u8,
    },
    /// The sender takes control here, with the pointer at this pixel.
    Enter {
        session: u32,
        x: i32,
        y: i32,
    },
    Leave {
        session: u32,
    },
    /// `owner` has control as of `session`. Sent by the owner to everyone, and
    /// by anyone to a device whose own claim lost.
    Claim {
        session: u32,
        owner: String,
    },
    Hello(Hello),
    /// A speed-test frame. The receiver sends it straight back as an echo.
    Ping {
        echo: bool,
        reliable: bool,
        n: u32,
        stamp: u64,
    },
    /// About files dragged from one device to another. Older versions drop it.
    Drag {
        session: u32,
        step: DragStep,
        /// The device the step is about, where it is about one.
        device: String,
    },
    /// Three fingers swiped, and the receiver does what its system does then.
    /// Older versions drop it.
    Swipe {
        session: u32,
        way: Way,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DragStep {
    /// The pointer pushes against the edge to `device` with the button held: is
    /// it dragging files that can go there?
    Ask = 0,
    /// It was, and that drag has ended without a drop.
    Found = 1,
    /// Send what was dragged to `device`.
    Haul = 2,
    /// The pointer that entered carries files, which come from `device`.
    Carry = 3,
    /// The files went on to another device.
    Forget = 4,
}

impl DragStep {
    fn read(byte: u8) -> Option<DragStep> {
        use DragStep::*;
        [Ask, Found, Haul, Carry, Forget].into_iter().find(|step| *step as u8 == byte)
    }
}

/// Which way three fingers went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Way {
    Up = 0,
    Down = 1,
    Left = 2,
    Right = 3,
}

impl Way {
    pub fn read(byte: u8) -> Option<Way> {
        use Way::*;
        [Up, Down, Left, Right].into_iter().find(|way| *way as u8 == byte)
    }
}

const POINTER: u8 = 1;
const SCROLL: u8 = 2;
const KEY: u8 = 3;
const BUTTON: u8 = 4;
const ENTER: u8 = 5;
const LEAVE: u8 = 6;
const CLAIM: u8 = 7;
const HELLO: u8 = 8;
const PING: u8 = 9;
const DRAG: u8 = 10;
const SWIPE: u8 = 11;

impl Frame {
    /// The bytes to send, or `None` for a frame too large to be one.
    pub fn encode(&self) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(32);
        out.push(VERSION);
        let xy = |out: &mut Vec<u8>, kind, s: u32, x: i32, y: i32| {
            out.push(kind);
            out.extend(s.to_be_bytes());
            out.extend(x.to_be_bytes());
            out.extend(y.to_be_bytes());
        };
        match self {
            Frame::Pointer { session, x, y } => xy(&mut out, POINTER, *session, *x, *y),
            Frame::Scroll { session, x, y } => xy(&mut out, SCROLL, *session, *x, *y),
            Frame::Enter { session, x, y } => xy(&mut out, ENTER, *session, *x, *y),
            Frame::Key { session, x, y, key } => {
                xy(&mut out, KEY, *session, *x, *y);
                out.extend(key.usage.to_be_bytes());
                out.push(key.down as u8 | (key.repeat as u8) << 1 | (key.dead as u8) << 2);
                out.push(key.mods);
                out.extend(key.char.as_bytes());
            }
            Frame::Button { session, x, y, button, down, mods } => {
                xy(&mut out, BUTTON, *session, *x, *y);
                out.extend([*button, *down as u8, *mods]);
            }
            Frame::Leave { session } => {
                out.push(LEAVE);
                out.extend(session.to_be_bytes());
            }
            Frame::Claim { session, owner } => {
                out.push(CLAIM);
                out.extend(session.to_be_bytes());
                out.extend(owner.as_bytes());
            }
            Frame::Hello(h) => {
                out.push(HELLO);
                let monitors: Vec<_> =
                    h.monitors.iter().map(|m| (m.x, m.y, m.w, m.h, m.scale)).collect();
                let body = (h.os.name(), &h.name, h.session, monitors);
                out.extend(serde_json::to_vec(&body).ok()?);
            }
            Frame::Ping { echo, reliable, n, stamp } => {
                out.push(PING);
                out.push(*echo as u8 | (*reliable as u8) << 1);
                out.extend(n.to_be_bytes());
                out.extend(stamp.to_be_bytes());
            }
            Frame::Drag { session, step, device } => {
                out.push(DRAG);
                out.extend(session.to_be_bytes());
                out.push(*step as u8);
                out.extend(device.as_bytes());
            }
            Frame::Swipe { session, way } => {
                out.push(SWIPE);
                out.extend(session.to_be_bytes());
                out.push(*way as u8);
            }
        }
        (out.len() <= MAX_FRAME).then_some(out)
    }

    pub fn decode(data: &[u8]) -> Option<Frame> {
        let [VERSION, kind, body @ ..] = data else { return None };
        let mut r = Reader(body);
        let frame = match *kind {
            POINTER => Frame::Pointer { session: r.u32()?, x: r.i32()?, y: r.i32()? },
            SCROLL => Frame::Scroll { session: r.u32()?, x: r.i32()?, y: r.i32()? },
            ENTER => Frame::Enter { session: r.u32()?, x: r.i32()?, y: r.i32()? },
            KEY => {
                let (session, x, y) = (r.u32()?, r.i32()?, r.i32()?);
                let usage = u16::from_be_bytes(r.take()?);
                let [flags, mods] = r.take()?;
                let char = r.text()?;
                if char.chars().count() > 8 {
                    return None;
                }
                let (down, repeat, dead) = (flags & 1 != 0, flags & 2 != 0, flags & 4 != 0);
                Frame::Key { session, x, y, key: Key { usage, down, repeat, dead, mods, char } }
            }
            BUTTON => {
                let (session, x, y) = (r.u32()?, r.i32()?, r.i32()?);
                let [button, down, mods] = r.take()?;
                if !(1..=5).contains(&button) {
                    return None;
                }
                Frame::Button { session, x, y, button, down: down != 0, mods }
            }
            LEAVE => Frame::Leave { session: r.u32()? },
            CLAIM => Frame::Claim { session: r.u32()?, owner: r.text()? },
            HELLO => {
                let hello = hello(r.0)?;
                r.0 = &[];
                Frame::Hello(hello)
            }
            PING => {
                let [flags] = r.take()?;
                Frame::Ping {
                    echo: flags & 1 != 0,
                    reliable: flags & 2 != 0,
                    n: r.u32()?,
                    stamp: u64::from_be_bytes(r.take()?),
                }
            }
            DRAG => {
                let session = r.u32()?;
                let [step] = r.take()?;
                let step = DragStep::read(step)?;
                Frame::Drag { session, step, device: r.text()? }
            }
            SWIPE => {
                let session = r.u32()?;
                let [way] = r.take()?;
                Frame::Swipe { session, way: Way::read(way)? }
            }
            _ => return None,
        };
        r.0.is_empty().then_some(frame)
    }
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }

    fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_be_bytes)
    }

    fn i32(&mut self) -> Option<i32> {
        self.take().map(i32::from_be_bytes)
    }

    fn text(&mut self) -> Option<String> {
        let text = std::str::from_utf8(self.0).ok()?.to_owned();
        self.0 = &[];
        Some(text)
    }
}

/// `[os, name, session, [[x, y, w, h, scale], ...]]`, within limits: a peer
/// chooses these numbers and the layout does arithmetic with them.
fn hello(body: &[u8]) -> Option<Hello> {
    type Row = (f64, f64, f64, f64, f64);
    let (os, name, session, rows): (String, String, u32, Vec<Row>) =
        serde_json::from_slice(body).ok()?;
    let os = Os::from_name(&os)?;
    if rows.len() > 16 || rows.is_empty() != os.is_phone() {
        return None;
    }
    let mut monitors = Vec::with_capacity(rows.len());
    for (x, y, w, h, scale) in rows {
        let (x, y, w, h) = (x.trunc(), y.trunc(), w.trunc(), h.trunc());
        let sizes = 1.0..=100_000.0;
        if !sizes.contains(&w) || !sizes.contains(&h) || !(0.25..=16.0).contains(&scale) {
            return None;
        }
        if x.abs() > 1e6 || y.abs() > 1e6 {
            return None;
        }
        monitors.push(Screen { x: x as i32, y: y as i32, w: w as i32, h: h as i32, scale });
    }
    Some(Hello { os, name: name.chars().take(64).collect(), session, monitors })
}
