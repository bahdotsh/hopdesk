from __future__ import annotations

import os

import pytest

from hopdesk import wire

FRAMES = [
    wire.Pointer(7, -640, 2**31 - 1),
    wire.Scroll(7, 0, -120),
    wire.Key(2**32 - 1, 1, 2, 0x04, True, True, False, wire.SHIFT, "Ä"),
    wire.Key(1, 0, 0, 0xE0, False, False, True, 0, ""),
    wire.Button(1, 5, 6, 3, True, wire.ALT),
    wire.Enter(9, 10, 20),
    wire.Leave(9),
    wire.Claim(9, "off1abc"),
    wire.Hello("macos", "Büro", 3, ((0, 0, 1512, 982, 2.0), (-1920, 0, 1920, 1080, 1.0))),
    wire.Ping(True, False, 5, 2**63),
]


@pytest.mark.parametrize("frame", FRAMES, ids=lambda f: type(f).__name__)
def test_a_frame_survives_the_wire(frame) -> None:
    assert wire.decode(wire.encode(frame)) == frame


@pytest.mark.parametrize("frame", FRAMES, ids=lambda f: type(f).__name__)
def test_a_cut_or_newer_frame_is_dropped_not_guessed(frame) -> None:
    data = wire.encode(frame)
    assert wire.decode(b"\x02" + data[1:]) is None
    for size in range(6 if isinstance(frame, wire.Claim) else 2):
        assert wire.decode(data[:size]) is None


def test_junk_never_raises() -> None:
    for kind in range(12):
        for size in (0, 1, 4, 12, 40, 200):
            wire.decode(bytes((1, kind)) + os.urandom(size))
    for text in (b"[]", b"{}", b"null", b'["macos","x",1,[[0,0,1e999,1,1]]]', b"[" * 900):
        assert wire.decode(bytes((1, 8)) + text) is None


def test_a_key_never_shows_in_a_log() -> None:
    assert "Ä" not in repr(FRAMES[2]) and "4" not in repr(FRAMES[2])
