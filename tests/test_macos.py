"""The Mac code against the real system, without touching the user's screen:
nothing here moves the pointer, clicks, types into an app or uses the general
clipboard."""

from __future__ import annotations

import sys
import time

import pytest

if sys.platform != "darwin":
    pytest.skip("macOS only", allow_module_level=True)

import AppKit
import Quartz as Q

from hopdesk.keymap import NAMES
from hopdesk.platform.base import Activity, Gate, KeyPress
from hopdesk.platform.macos import (
    MARK, KeyboardLayout, MacCapture, MacClipboard, MacInject, MacPlatform,
)  # fmt: skip


@pytest.fixture
def layout() -> KeyboardLayout:
    made = KeyboardLayout()
    made.refresh()
    return made


@pytest.fixture
def posted(monkeypatch):
    events = []
    monkeypatch.setattr(Q, "CGEventPost", lambda where, event: events.append(event))
    return events


def test_the_layout_says_what_keys_type(layout) -> None:
    assert layout.typed(NAMES["Space"], False) == " "
    lower, upper = layout.typed(NAMES["A"], False), layout.typed(NAMES["A"], True)
    assert lower and upper == lower.upper()
    assert layout.typed(NAMES["Left"], False) == "" == layout.typed(NAMES["Enter"], False)


def test_there_is_a_monitor() -> None:
    screens = MacPlatform(Gate()).monitors()
    assert screens and all(m.w > 0 and m.h > 0 for m in screens)


def test_injected_keys_are_marked_and_carry_only_our_modifiers(layout, posted) -> None:
    inject = MacInject(layout)
    inject.key(NAMES["LShift"], True, False)
    inject.key(NAMES["Left"], True, True)
    inject.key(NAMES["LShift"], False, False)
    inject.text("é😀")
    for event in posted:
        assert Q.CGEventGetIntegerValueField(event, Q.kCGEventSourceUserData) == MARK
    shift, left, up, text = posted[:4]
    assert Q.CGEventGetType(shift) == Q.kCGEventFlagsChanged
    assert Q.CGEventGetFlags(left) & Q.kCGEventFlagMaskShift
    assert Q.CGEventGetFlags(left) & Q.kCGEventFlagMaskNumericPad
    assert Q.CGEventGetIntegerValueField(left, Q.kCGKeyboardEventAutorepeat) == 1
    assert not Q.CGEventGetFlags(up) & Q.kCGEventFlagMaskShift
    assert Q.CGEventKeyboardGetUnicodeString(text, 8, None, None)[1] == "é😀"


def test_injected_clicks_count_and_drags_are_drags(layout, posted) -> None:
    inject = MacInject(layout)
    inject.move(50, 60)
    for _ in range(2):
        inject.button(1, True)
        inject.button(1, False)
    inject.button(1, True)
    inject.move(70, 60)
    kinds = [Q.CGEventGetType(e) for e in posted]
    assert kinds[0] == Q.kCGEventMouseMoved and kinds[-1] == Q.kCGEventLeftMouseDragged
    counts = [Q.CGEventGetIntegerValueField(e, Q.kCGMouseEventClickState) for e in posted[1:-1]]
    assert counts == [1, 1, 2, 2, 3]


def test_a_secret_on_the_clipboard_is_not_read() -> None:
    board = AppKit.NSPasteboard.pasteboardWithUniqueName()
    clipboard = MacClipboard(board)
    before = clipboard.change()
    clipboard.write("héllo")
    assert clipboard.read() == "héllo" and clipboard.change() != before
    board.clearContents()
    board.setString_forType_("hunter2", AppKit.NSPasteboardTypeString)
    board.setString_forType_("", "org.nspasteboard.ConcealedType")
    assert clipboard.read() is None
    board.releaseGlobally()


def _tap_event(capture, code, down, flags=0):
    event = Q.CGEventCreateKeyboardEvent(None, code, down)
    Q.CGEventSetFlags(event, flags)
    kind = Q.CGEventGetType(event)
    return capture._on_event(None, kind, event, None) is None  # kept from the Mac


def test_the_tap_turns_events_into_keys(layout) -> None:
    gate = Gate()
    gate.remote = True
    capture = MacCapture(gate, layout)
    shift = Q.kCGEventFlagMaskShift | 0x2
    assert _tap_event(capture, 0x38, True, shift)
    assert _tap_event(capture, 0x00, True, shift)
    assert _tap_event(capture, 0x7B, True, Q.kCGEventFlagMaskNumericPad)
    keys = gate.drain()
    assert [k.usage for k in keys] == [NAMES["LShift"], NAMES["A"], NAMES["Left"]]
    assert keys[1] == KeyPress(NAMES["A"], True, False, False, 1, layout.typed(NAMES["A"], True))
    assert keys[2].char == ""


def test_the_real_tap_ignores_our_own_events(layout) -> None:
    """F20 does nothing on a Mac, so it is safe to post for real."""
    if MacPlatform(Gate()).permission() is not None:
        pytest.skip("no Accessibility permission")
    gate = Gate()
    gate.watching = True
    capture = MacCapture(gate, layout)
    seen = []
    handle = capture._handle
    capture._handle = lambda kind, event: (
        kind in (Q.kCGEventKeyDown, Q.kCGEventKeyUp)
        and seen.append(Q.CGEventGetIntegerValueField(event, Q.kCGKeyboardEventKeycode)),
        handle(kind, event),
    )[1]
    capture.start()
    try:
        MacInject(layout).key(NAMES["F20"], True, False)
        MacInject(layout).key(NAMES["F20"], False, False)
        time.sleep(0.3)
        assert 0x5A not in seen
        for down in (True, False):  # the same key from someone else is seen
            Q.CGEventPost(Q.kCGHIDEventTap, Q.CGEventCreateKeyboardEvent(None, 0x5A, down))
        time.sleep(0.3)
        assert seen.count(0x5A) == 2
        assert Activity() in gate.drain()
    finally:
        capture.stop()
