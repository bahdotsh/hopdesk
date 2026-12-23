"""Input frames. Pure: bytes in, dataclasses out.

Every frame starts ``version(1) type(1)``. A frame of another version or type,
or of the wrong length, decodes to ``None`` and is dropped.

``session`` numbers a stretch of control. The pointer and the keys travel
separately, so a button or key frame carries the pointer totals of its moment,
and the receiver applies them first.
"""

from __future__ import annotations

import json
import struct
from dataclasses import dataclass
from typing import Any

VERSION = 1
MAX_FRAME = 1024

#: Keys for ``send_latest``.
LATEST_POINTER = 0
LATEST_SCROLL = 1
LATEST_PING = 2

#: Totals are fixed point, this many steps to a pixel.
SCALE = 64

# Modifier bits.
SHIFT, CTRL, ALT, GUI, ALTGR = 1, 2, 4, 8, 16


@dataclass(frozen=True)
class Pointer:
    session: int
    x: int
    y: int


@dataclass(frozen=True)
class Scroll:
    """Running totals; 120 is one notch of a wheel."""

    session: int
    x: int
    y: int


@dataclass(frozen=True)
class Key:
    session: int
    x: int
    y: int
    usage: int  # USB HID usage, page 7: which physical key
    down: bool
    repeat: bool
    dead: bool  # a dead key: it typed nothing yet
    mods: int
    char: str  # what it typed on the sender's layout, if anything

    def __repr__(self) -> str:  # never let a keystroke reach a log
        return "Key(...)"


@dataclass(frozen=True)
class Button:
    session: int
    x: int
    y: int
    button: int  # 1 left, 2 right, 3 middle, 4 back, 5 forward
    down: bool
    mods: int


@dataclass(frozen=True)
class Enter:
    """The sender takes control here, with the pointer at this pixel."""

    session: int
    x: int
    y: int


@dataclass(frozen=True)
class Leave:
    session: int


@dataclass(frozen=True)
class Claim:
    """``owner`` has control as of ``session``. Sent by the owner to everyone,
    and by anyone to a device whose own claim lost."""

    session: int
    owner: str


@dataclass(frozen=True)
class Hello:
    os: str
    name: str
    session: int
    monitors: tuple[tuple[int, int, int, int, float], ...]  # x, y, w, h, scale


@dataclass(frozen=True)
class Ping:
    """A speed-test frame. The receiver sends it straight back as an echo."""

    echo: bool
    reliable: bool
    n: int
    stamp: int


Frame = Pointer | Scroll | Key | Button | Enter | Leave | Claim | Hello | Ping

_POINTER, _SCROLL, _KEY, _BUTTON, _ENTER, _LEAVE, _CLAIM, _HELLO, _PING = range(1, 10)

_XY = struct.Struct(">Iii")
_KEY_HEAD = struct.Struct(">IiiHBB")
_BUTTON_BODY = struct.Struct(">IiiBBB")
_SESSION = struct.Struct(">I")
_PING_BODY = struct.Struct(">BIQ")


def encode(frame: Frame) -> bytes:
    match frame:
        case Pointer(s, x, y):
            kind, body = _POINTER, _XY.pack(s, x, y)
        case Scroll(s, x, y):
            kind, body = _SCROLL, _XY.pack(s, x, y)
        case Enter(s, x, y):
            kind, body = _ENTER, _XY.pack(s, x, y)
        case Key():
            flags = frame.down | frame.repeat << 1 | frame.dead << 2
            kind = _KEY
            body = _KEY_HEAD.pack(
                frame.session, frame.x, frame.y, frame.usage, flags, frame.mods
            ) + frame.char.encode()
        case Button(s, x, y, button, down, mods):
            kind, body = _BUTTON, _BUTTON_BODY.pack(s, x, y, button, down, mods)
        case Leave(s):
            kind, body = _LEAVE, _SESSION.pack(s)
        case Claim(s, owner):
            kind, body = _CLAIM, _SESSION.pack(s) + owner.encode()
        case Hello():
            kind = _HELLO
            body = json.dumps(
                [frame.os, frame.name, frame.session, frame.monitors],
                separators=(",", ":"),
            ).encode()
        case Ping(echo, reliable, n, stamp):
            kind, body = _PING, _PING_BODY.pack(echo | reliable << 1, n, stamp)
        case _:
            raise TypeError(type(frame).__name__)
    out = bytes((VERSION, kind)) + body
    if len(out) > MAX_FRAME:
        raise ValueError(f"a frame of {len(out)} bytes")
    return out


def decode(data: bytes) -> Frame | None:
    if len(data) < 2 or data[0] != VERSION:
        return None
    try:
        return _decode(data[1], data[2:])
    except (struct.error, ValueError, TypeError, OverflowError, RecursionError):
        return None


def _decode(kind: int, body: bytes) -> Frame | None:
    if kind == _POINTER:
        return Pointer(*_XY.unpack(body))
    if kind == _SCROLL:
        return Scroll(*_XY.unpack(body))
    if kind == _ENTER:
        return Enter(*_XY.unpack(body))
    if kind == _KEY:
        head, char = body[: _KEY_HEAD.size], body[_KEY_HEAD.size :].decode()
        session, x, y, usage, flags, mods = _KEY_HEAD.unpack(head)
        if len(char) > 8:
            return None
        return Key(
            session, x, y, usage, bool(flags & 1), bool(flags & 2), bool(flags & 4),
            mods, char,
        )
    if kind == _BUTTON:
        session, x, y, button, down, mods = _BUTTON_BODY.unpack(body)
        if not 1 <= button <= 5:
            return None
        return Button(session, x, y, button, bool(down), mods)
    if kind == _LEAVE:
        return Leave(*_SESSION.unpack(body))
    if kind == _CLAIM:
        return Claim(_SESSION.unpack(body[:4])[0], body[4:].decode())
    if kind == _HELLO:
        return _hello(json.loads(body))
    if kind == _PING:
        flags, n, stamp = _PING_BODY.unpack(body)
        return Ping(bool(flags & 1), bool(flags & 2), n, stamp)
    return None


def _hello(value: Any) -> Hello | None:
    os, name, session, monitors = value
    if os not in ("macos", "windows") or not isinstance(name, str):
        return None
    if not isinstance(session, int) or not 0 <= session < 2**32:
        return None
    out = []
    for x, y, w, h, scale in monitors:
        x, y, w, h, scale = int(x), int(y), int(w), int(h), float(scale)
        if not (0 < w <= 100_000 and 0 < h <= 100_000 and 0.25 <= scale <= 16):
            return None
        if abs(x) > 1_000_000 or abs(y) > 1_000_000:
            return None
        out.append((x, y, w, h, scale))
    if not 1 <= len(out) <= 16:
        return None
    return Hello(os, name[:64], session, tuple(out))
