"""The parts of the Windows code that need no Windows: struct layouts, which a
wrong size would break without an error, and the pure functions."""

from __future__ import annotations

import sys
from ctypes import sizeof

import pytest

from hopdesk.keymap import NAMES, TO_WINDOWS
from hopdesk.platform import windows as w


@pytest.mark.parametrize(
    "struct, size",
    [
        (w.INPUT, 40), (w.KBDLLHOOKSTRUCT, 24), (w.MSLLHOOKSTRUCT, 32), (w.MSG, 48),
        (w.MONITORINFO, 40), (w.WNDCLASSW, 72), (w.NOTIFYICONDATAW, 976),
    ],
)  # fmt: skip
def test_structs_have_the_size_64_bit_windows_expects(struct, size) -> None:
    assert sizeof(struct) == size
    assert w.INPUT.u.offset == 8


def test_scan_codes_become_keys() -> None:
    assert w.usage_of(0x1E, False) == NAMES["A"]
    assert w.usage_of(0x4B, True) == NAMES["Left"]
    assert w.usage_of(0x4B, False) == NAMES["KP4"]
    assert w.usage_of(0x36, True) == NAMES["RShift"]
    assert w.usage_of(0x54, False) == NAMES["PrintScreen"]
    assert w.usage_of(0x30, True) is None  # volume up


def test_every_key_can_be_sent_and_is_marked() -> None:
    for usage, scan in TO_WINDOWS.items():
        for down in (True, False):
            ki = w.key_input(usage, down).ki
            assert ki.dwExtraInfo == w.MARK and ki.wScan == scan & 0xFF
            assert bool(ki.dwFlags & 1) == (scan >= 0xE000)
            assert bool(ki.dwFlags & 2) == (not down)
    assert w.key_input(NAMES["Pause"], True).ki.wVk == 0x13
    assert w.key_input(0xFFF, True) is None


def test_text_goes_as_utf16_units() -> None:
    sent = w.text_inputs("é😀")
    assert [i.ki.wScan for i in sent[::2]] == [0xE9, 0xD83D, 0xDE00]
    assert [i.ki.dwFlags for i in sent[:2]] == [4, 6]


def test_wheel_turns_have_a_sign() -> None:
    assert w.signed_high_word(120 << 16) == 120
    assert w.signed_high_word((-120 & 0xFFFF) << 16) == -120


@pytest.mark.parametrize("left, width", [(0, 1920), (-1920, 5760), (0, 7680), (-3, 1367)])
def test_every_pixel_survives_the_trip_through_absolute(left, width) -> None:
    for x in range(left, left + width):
        got, _ = w.absolute(x, 0, left, 0, width, 10)
        assert 0 <= got <= 65535
        assert left + got * width // 65536 == x


@pytest.mark.skipif(sys.platform != "win32", reason="needs Windows")
def test_the_real_system_answers() -> None:
    from hopdesk.platform.base import Gate

    platform = w.WindowsPlatform(Gate())
    assert platform.monitors()
    assert platform.inject.typed(NAMES["Space"], False) == " "
    assert isinstance(platform.clipboard.change(), int)
    platform.capture.start()
    platform.capture.stop()
