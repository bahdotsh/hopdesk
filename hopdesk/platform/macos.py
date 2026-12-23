"""macOS: a Quartz event tap to capture, posted Quartz events to inject.

Threads: the tap runs on its own, with its own run loop. The main thread runs
AppKit, which is where the keyboard layout must be read (Text Input Sources
aborts the process anywhere else) and what keeps "the app in front" current.
"""

from __future__ import annotations

import ctypes
import logging
import threading
import time
from ctypes import byref, c_bool, c_int32, c_long, c_uint8, c_uint16, c_uint32, c_void_p
from typing import Any

import AppKit
import objc
import Quartz as Q
from PyObjCTools import AppHelper

from ..keymap import MAC, NAMES, TO_MAC, is_modifier
from ..layout import Monitor
from ..wire import ALT, ALTGR, CTRL, GUI, SHIFT
from .base import Gate, KeyPress

logger = logging.getLogger(__name__)

#: Marks the events this app posts, so its own tap lets them by.
MARK = 0x486F7064

_carbon = ctypes.CDLL("/System/Library/Frameworks/Carbon.framework/Carbon")
_carbon.TISCopyCurrentKeyboardLayoutInputSource.restype = c_void_p
_carbon.TISGetInputSourceProperty.restype = c_void_p
_carbon.TISGetInputSourceProperty.argtypes = [c_void_p, c_void_p]
_carbon.LMGetKbdType.restype = c_uint8
_carbon.KBGetLayoutType.restype = c_uint32
_carbon.KBGetLayoutType.argtypes = [ctypes.c_int16]
_carbon.IsSecureEventInputEnabled.restype = c_bool
_carbon.UCKeyTranslate.restype = c_int32
_carbon.UCKeyTranslate.argtypes = [
    c_void_p, c_uint16, c_uint16, c_uint32, c_uint32, c_uint32, c_void_p,
    ctypes.c_ulong, c_void_p, c_void_p,
]  # fmt: skip
_cf = ctypes.CDLL("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation")
_cf.CFDataGetLength.restype = c_long
_cf.CFDataGetLength.argtypes = [c_void_p]
_cf.CFDataGetBytePtr.restype = c_void_p
_cf.CFDataGetBytePtr.argtypes = [c_void_p]
_cf.CFRelease.argtypes = [c_void_p]
_ax = ctypes.CDLL(
    "/System/Library/Frameworks/ApplicationServices.framework/ApplicationServices"
)
_ax.AXIsProcessTrusted.restype = c_bool

#: The device bit of each modifier key in an event's flags, and the general one.
_MOD_FLAGS = {
    NAMES["LCtrl"]: (0x0001, Q.kCGEventFlagMaskControl),
    NAMES["LShift"]: (0x0002, Q.kCGEventFlagMaskShift),
    NAMES["RShift"]: (0x0004, Q.kCGEventFlagMaskShift),
    NAMES["LGui"]: (0x0008, Q.kCGEventFlagMaskCommand),
    NAMES["RGui"]: (0x0010, Q.kCGEventFlagMaskCommand),
    NAMES["LAlt"]: (0x0020, Q.kCGEventFlagMaskAlternate),
    NAMES["RAlt"]: (0x0040, Q.kCGEventFlagMaskAlternate),
    NAMES["RCtrl"]: (0x2000, Q.kCGEventFlagMaskControl),
}
_KEEP_FLAGS = Q.kCGEventFlagMaskNumericPad | Q.kCGEventFlagMaskSecondaryFn
_ISO = 0x49534F20  # 'ISO ', a keyboard with a key left of Z

_MOVES = (
    Q.kCGEventMouseMoved, Q.kCGEventLeftMouseDragged,
    Q.kCGEventRightMouseDragged, Q.kCGEventOtherMouseDragged,
)  # fmt: skip
_DOWNS = (Q.kCGEventLeftMouseDown, Q.kCGEventRightMouseDown, Q.kCGEventOtherMouseDown)
_UPS = (Q.kCGEventLeftMouseUp, Q.kCGEventRightMouseUp, Q.kCGEventOtherMouseUp)
_KEYS = (Q.kCGEventKeyDown, Q.kCGEventKeyUp, Q.kCGEventFlagsChanged)

#: Points to a wheel notch, for devices that scroll by the point.
_POINTS_PER_NOTCH = 40


def _mod_bits(flags: int) -> int:
    return (
        (SHIFT if flags & Q.kCGEventFlagMaskShift else 0)
        | (CTRL if flags & Q.kCGEventFlagMaskControl else 0)
        | (ALT if flags & Q.kCGEventFlagMaskAlternate else 0)
        | (GUI if flags & Q.kCGEventFlagMaskCommand else 0)
    )


class KeyboardLayout:
    """What each key types. :meth:`refresh` on the main thread; the rest from
    any thread, on a copy of the layout."""

    def __init__(self) -> None:
        self._data = b""
        self._buffer: Any = None
        self._kbd = 0
        self.iso = False
        self._cache: dict[tuple[int, bool], str] = {}

    def refresh(self) -> None:
        source = _carbon.TISCopyCurrentKeyboardLayoutInputSource()
        if not source:
            return
        try:
            key = c_void_p.in_dll(_carbon, "kTISPropertyUnicodeKeyLayoutData")
            data = _carbon.TISGetInputSourceProperty(source, key)
            if not data:
                return
            raw = ctypes.string_at(_cf.CFDataGetBytePtr(data), _cf.CFDataGetLength(data))
        finally:
            _cf.CFRelease(source)
        kbd = _carbon.LMGetKbdType()
        if raw != self._data or kbd != self._kbd:
            self._data, self._kbd = raw, kbd
            self.iso = _carbon.KBGetLayoutType(kbd) == _ISO
            self._cache = {}
            self._buffer = ctypes.create_string_buffer(raw, len(raw))

    def translate(self, code: int, mods: int, dead: c_uint32, repeat: bool = False) -> str:
        """The text a key types. ``dead`` carries an unfinished accent from
        one call to the next. ``mods`` is Carbon's, shifted right by 8."""
        buffer = self._buffer
        if buffer is None:
            return ""
        out, length = (c_uint16 * 8)(), ctypes.c_ulong()
        error = _carbon.UCKeyTranslate(
            buffer, code, 2 if repeat else 0, mods, self._kbd, 0, byref(dead), 8,
            byref(length), out,
        )  # fmt: skip
        if error:
            return ""
        text = bytes(out)[: length.value * 2].decode("utf-16-le", "ignore")
        return text if text.isprintable() else ""

    def typed(self, usage: int, shift: bool) -> str:
        found = self._cache.get((usage, shift))
        if found is None:
            code, dead = self.code(usage), c_uint32()
            text = "" if code is None else self.translate(code, 2 if shift else 0, dead)
            found = self._cache[usage, shift] = "" if dead.value else text
        return found

    # On a European Mac keyboard the key left of 1 and the key left of Z have
    # each other's codes.

    def code(self, usage: int) -> int | None:
        code = TO_MAC.get(usage)
        return {0x32: 0x0A, 0x0A: 0x32}.get(code, code) if self.iso else code

    def usage(self, code: int) -> int | None:
        if self.iso:
            code = {0x32: 0x0A, 0x0A: 0x32}.get(code, code)
        return MAC.get(code)


class MacCapture:
    def __init__(self, gate: Gate, layout: KeyboardLayout) -> None:
        self._gate = gate
        self._layout = layout
        self._thread: threading.Thread | None = None
        self._run_loop: Any = None
        self._tap: Any = None
        self._mods: set[int] = set()
        self._dead = c_uint32()
        self._lock = threading.Lock()
        self._grabbed = False
        _let_background_hide_cursor()

    def start(self) -> None:
        if self._thread is not None and self._thread.is_alive():
            return
        ready = threading.Event()
        self._thread = threading.Thread(target=self._run, args=(ready,), daemon=True, name="tap")
        self._thread.start()
        ready.wait(5)
        if self._tap is None:
            raise PermissionError("macOS refused the event tap")

    def stop(self) -> None:
        if self._run_loop is not None:
            Q.CFRunLoopStop(self._run_loop)
        if self._thread is not None:
            self._thread.join(2)
        self._thread = None

    def _run(self, ready: threading.Event) -> None:
        mask = 0
        for kind in (*_MOVES, *_DOWNS, *_UPS, *_KEYS, Q.kCGEventScrollWheel):
            mask |= Q.CGEventMaskBit(kind)
        self._tap = Q.CGEventTapCreate(
            Q.kCGSessionEventTap, Q.kCGHeadInsertEventTap, Q.kCGEventTapOptionDefault,
            mask, self._on_event, None,
        )  # fmt: skip
        if self._tap is None:
            ready.set()
            return
        source = Q.CFMachPortCreateRunLoopSource(None, self._tap, 0)
        self._run_loop = Q.CFRunLoopGetCurrent()
        Q.CFRunLoopAddSource(self._run_loop, source, Q.kCFRunLoopCommonModes)
        Q.CGEventTapEnable(self._tap, True)
        ready.set()
        Q.CFRunLoopRun()
        Q.CGEventTapEnable(self._tap, False)
        Q.CFMachPortInvalidate(self._tap)
        self._tap = None

    def grab(self) -> None:
        with self._lock:
            if self._grabbed:
                return
            self._grabbed = True
            self._dead.value = 0
            Q.CGAssociateMouseAndMouseCursorPosition(False)
            Q.CGDisplayHideCursor(Q.CGMainDisplayID())

    def ungrab(self, x: int, y: int) -> None:
        with self._lock:
            if not self._grabbed:
                return
            self._grabbed = False
            Q.CGWarpMouseCursorPosition((x, y))
            # After the warp: this also ends the pause macOS puts on the mouse
            # when a program moves the pointer.
            Q.CGAssociateMouseAndMouseCursorPosition(True)
            Q.CGDisplayShowCursor(Q.CGMainDisplayID())

    # -- the tap's thread -----------------------------------------------------

    def _on_event(self, proxy: Any, kind: int, event: Any, info: Any) -> Any:
        try:
            if kind in (Q.kCGEventTapDisabledByTimeout, Q.kCGEventTapDisabledByUserInput):
                Q.CGEventTapEnable(self._tap, True)
                self._catch_up()
                return event
            if Q.CGEventGetIntegerValueField(event, Q.kCGEventSourceUserData) == MARK:
                return event
            return None if self._handle(kind, event) else event
        except Exception as exc:
            # Never the event itself: it may be a keystroke.
            logger.error("the event tap failed: %s", type(exc).__name__)
            return event

    def _catch_up(self) -> None:
        """While the tap was off, releases may have gone by unseen."""
        for held in self._gate.held_away():
            if held < 0:
                state = Q.CGEventSourceButtonState(
                    Q.kCGEventSourceStateHIDSystemState, ~held - 1
                )
                if not state:
                    self._gate.button(~held, False, 0)
                continue
            code = self._layout.code(held)
            if code is None or not Q.CGEventSourceKeyState(
                Q.kCGEventSourceStateHIDSystemState, code
            ):
                self._mods.discard(held)
                self._gate.key(KeyPress(held, False, False, False, self._bits(), ""))

    def _handle(self, kind: int, event: Any) -> bool:
        gate = self._gate
        if kind in _MOVES:
            at = Q.CGEventGetLocation(event)
            dx = Q.CGEventGetIntegerValueField(event, Q.kCGMouseEventDeltaX)
            dy = Q.CGEventGetIntegerValueField(event, Q.kCGMouseEventDeltaY)
            return gate.move(at.x, at.y, dx, dy)
        if kind in _DOWNS or kind in _UPS:
            number = Q.CGEventGetIntegerValueField(event, Q.kCGMouseEventButtonNumber) + 1
            if number > 5:
                return gate.remote
            return gate.button(number, kind in _DOWNS, self._bits())
        if kind == Q.kCGEventScrollWheel:
            return gate.wheel(*self._wheel(event))
        return self._key(kind, event)

    def _wheel(self, event: Any) -> tuple[float, float]:
        if Q.CGEventGetIntegerValueField(event, Q.kCGScrollWheelEventIsContinuous):
            y = Q.CGEventGetIntegerValueField(event, Q.kCGScrollWheelEventPointDeltaAxis1)
            x = Q.CGEventGetIntegerValueField(event, Q.kCGScrollWheelEventPointDeltaAxis2)
            return x * 120 / _POINTS_PER_NOTCH, y * 120 / _POINTS_PER_NOTCH
        y = Q.CGEventGetIntegerValueField(event, Q.kCGScrollWheelEventDeltaAxis1)
        x = Q.CGEventGetIntegerValueField(event, Q.kCGScrollWheelEventDeltaAxis2)
        return x * 120, y * 120

    def _bits(self) -> int:
        bits = 0
        for usage in self._mods:
            bits |= _mod_bits(_MOD_FLAGS[usage][1])
        return bits

    def _key(self, kind: int, event: Any) -> bool:
        gate = self._gate
        flags = Q.CGEventGetFlags(event)
        code = Q.CGEventGetIntegerValueField(event, Q.kCGKeyboardEventKeycode)
        if kind == Q.kCGEventFlagsChanged:
            # Every one says which keys are down, so a missed one mends here.
            self._mods = {u for u, (bit, _) in _MOD_FLAGS.items() if flags & bit}
        usage = self._layout.usage(code)
        if usage is None:
            return gate.remote  # fn, and keys with no name on other systems
        if kind == Q.kCGEventFlagsChanged:
            if not is_modifier(usage):
                return False  # Caps Lock
            down = usage in self._mods
            return gate.key(KeyPress(usage, down, False, False, self._bits(), ""))
        down = kind == Q.kCGEventKeyDown
        repeat = bool(Q.CGEventGetIntegerValueField(event, Q.kCGKeyboardEventAutorepeat))
        mods, char, dead = self._bits(), "", False
        if down and gate.remote and not mods & (CTRL | GUI):
            state = (
                (2 if mods & SHIFT else 0)
                | (4 if flags & Q.kCGEventFlagMaskAlphaShift else 0)
                | (8 if mods & ALT else 0)
            )
            char = self._layout.translate(code, state, self._dead, repeat)
            dead = not char and self._dead.value != 0
            if mods & ALT and (char or dead):  # Option here is what AltGr is there
                mods = mods & ~ALT | ALTGR
        return gate.key(KeyPress(usage, down, repeat, dead, mods, char))


class MacInject:
    def __init__(self, layout: KeyboardLayout) -> None:
        self._layout = layout
        self._source = Q.CGEventSourceCreate(Q.kCGEventSourceStateHIDSystemState)
        Q.CGEventSourceSetUserData(self._source, MARK)
        # Without this, each posted event freezes this Mac's own mouse and
        # keyboard for a quarter of a second.
        Q.CGEventSourceSetLocalEventsSuppressionInterval(self._source, 0)
        self._at = (0, 0)
        self._mods: set[int] = set()
        self._buttons: list[int] = []
        self._clicks = 0
        self._last_click = (0, 0.0, (0, 0))
        self._left_over = [0.0, 0.0]

    def _post(self, event: Any, flags: int | None = None) -> None:
        Q.CGEventSetFlags(event, self._flags() if flags is None else flags)
        Q.CGEventPost(Q.kCGHIDEventTap, event)

    def _flags(self) -> int:
        flags = 0
        for usage in self._mods:
            device, general = _MOD_FLAGS[usage]
            flags |= device | general
        return flags

    def move(self, x: int, y: int) -> None:
        held = self._buttons[-1] if self._buttons else 0
        kind = _MOVES[min(held, 3)]
        event = Q.CGEventCreateMouseEvent(self._source, kind, (x, y), max(held - 1, 0))
        Q.CGEventSetIntegerValueField(event, Q.kCGMouseEventDeltaX, x - self._at[0])
        Q.CGEventSetIntegerValueField(event, Q.kCGMouseEventDeltaY, y - self._at[1])
        self._at = (x, y)
        self._post(event)

    def button(self, button: int, down: bool) -> None:
        if down:
            last, when, at = self._last_click
            now = time.monotonic()
            again = (
                last == button
                and now - when <= AppKit.NSEvent.doubleClickInterval()
                and abs(at[0] - self._at[0]) + abs(at[1] - self._at[1]) <= 6
            )
            self._clicks = self._clicks + 1 if again else 1
            self._last_click = (button, now, self._at)
            self._buttons.append(button)
        elif button in self._buttons:
            self._buttons.remove(button)
        kind = (_DOWNS if down else _UPS)[min(button, 3) - 1]
        event = Q.CGEventCreateMouseEvent(self._source, kind, self._at, button - 1)
        Q.CGEventSetIntegerValueField(event, Q.kCGMouseEventClickState, self._clicks)
        self._post(event)

    def scroll(self, dx: int, dy: int) -> None:
        points = []
        for axis, value in enumerate((dx, dy)):
            exact = value * _POINTS_PER_NOTCH / 120 + self._left_over[axis]
            points.append(int(exact))
            self._left_over[axis] = exact - int(exact)
        if any(points):
            self._post(
                Q.CGEventCreateScrollWheelEvent(
                    self._source, Q.kCGScrollEventUnitPixel, 2, points[1], points[0]
                )
            )

    def key(self, usage: int, down: bool, repeat: bool) -> None:
        code = self._layout.code(usage)
        if code is None:
            return
        if is_modifier(usage):
            (self._mods.add if down else self._mods.discard)(usage)
        event = Q.CGEventCreateKeyboardEvent(self._source, code, down)
        if repeat:
            Q.CGEventSetIntegerValueField(event, Q.kCGKeyboardEventAutorepeat, 1)
        # The arrow and function keys come with flags of their own.
        self._post(event, Q.CGEventGetFlags(event) & _KEEP_FLAGS | self._flags())

    def text(self, text: str) -> None:
        for down in (True, False):
            event = Q.CGEventCreateKeyboardEvent(self._source, 0, down)
            units = len(text.encode("utf-16-le")) // 2
            Q.CGEventKeyboardSetUnicodeString(event, units, text)
            self._post(event, 0)

    def typed(self, usage: int, shift: bool) -> str:
        return self._layout.typed(usage, shift)

    def front_app(self) -> str:
        app = AppKit.NSWorkspace.sharedWorkspace().frontmostApplication()
        return str(app.bundleIdentifier() or "").lower() if app is not None else ""


class MacClipboard:
    #: What password managers put on the clipboard next to a secret.
    SECRET = (
        "org.nspasteboard.ConcealedType",
        "org.nspasteboard.TransientType",
        "com.agilebits.onepassword",
    )

    def __init__(self, board: Any = None) -> None:
        self._board = board or AppKit.NSPasteboard.generalPasteboard()

    def change(self) -> int:
        return int(self._board.changeCount())

    def read(self) -> str | None:
        with objc.autorelease_pool():
            types = self._board.types() or ()
            if any(t in types for t in self.SECRET):
                return None
            text = self._board.stringForType_(AppKit.NSPasteboardTypeString)
            return None if text is None else str(text)

    def write(self, text: str) -> None:
        with objc.autorelease_pool():
            self._board.clearContents()
            self._board.setString_forType_(text, AppKit.NSPasteboardTypeString)


def _let_background_hide_cursor() -> None:
    """macOS lets only the app in front hide the pointer. This private call,
    which other screen-sharing tools use too, lifts that. Without it the
    pointer stays visible at the edge, and nothing else changes."""
    try:
        cg = ctypes.CDLL("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics")
        cg._CGSDefaultConnection.restype = c_int32
        cg.CGSSetConnectionProperty.argtypes = [c_int32, c_int32, c_void_p, c_void_p]
        me = cg._CGSDefaultConnection()
        _cf.CFStringCreateWithCString.restype = c_void_p
        _cf.CFStringCreateWithCString.argtypes = [c_void_p, ctypes.c_char_p, c_uint32]
        name = _cf.CFStringCreateWithCString(None, b"SetsCursorInBackground", 0x08000100)
        yes = c_void_p.in_dll(_cf, "kCFBooleanTrue")
        cg.CGSSetConnectionProperty(me, me, name, yes)
        _cf.CFRelease(name)
    except (AttributeError, ValueError, OSError):
        logger.info("the pointer will stay visible while it is on another device")


class MacPlatform:
    os = "macos"

    def __init__(self, gate: Gate) -> None:
        self.layout = KeyboardLayout()
        self.capture = MacCapture(gate, self.layout)
        self.inject = MacInject(self.layout)
        self.clipboard = MacClipboard()
        self._menu: Any = None

    def monitors(self) -> tuple[Monitor, ...]:
        error, ids, count = Q.CGGetActiveDisplayList(16, None, None)
        out = []
        for display in ids[:count] if not error else ():
            b = Q.CGDisplayBounds(display)
            # Quartz counts in points already, so the scale is always 1.
            out.append(
                Monitor(int(b.origin.x), int(b.origin.y), int(b.size.width), int(b.size.height))
            )
        return tuple(out)

    def permission(self) -> str | None:
        if _ax.AXIsProcessTrusted():
            return None
        return (
            "Allow this app under System Settings > Privacy & Security > "
            "Accessibility, so it can share this Mac's keyboard and mouse."
        )

    def ask_permission(self) -> None:
        Q.CGRequestPostEventAccess()  # puts the app in the list
        url = "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
        AppKit.NSWorkspace.sharedWorkspace().openURL_(AppKit.NSURL.URLWithString_(url))

    def blocked(self) -> str | None:
        if not _carbon.IsSecureEventInputEnabled():
            return None
        session = Q.CGSessionCopyCurrentDictionary() or {}
        pid = session.get("kCGSSessionSecureInputPID")
        app = pid and AppKit.NSRunningApplication.runningApplicationWithProcessIdentifier_(pid)
        who = app.localizedName() if app else "An app"
        return (
            f"{who} has secure input on, as for a password, so the keyboard "
            "and mouse stay on this Mac until it is off."
        )

    def run(self, app: Any) -> None:
        ns = AppKit.NSApplication.sharedApplication()
        ns.setActivationPolicy_(AppKit.NSApplicationActivationPolicyAccessory)
        self.layout.refresh()
        self._menu = _Menu.alloc().initWithApp_layout_(app, self.layout)
        AppHelper.runEventLoop(installInterrupt=False)

    def quit(self) -> None:
        AppHelper.callAfter(AppHelper.stopEventLoop)


class _Menu(AppKit.NSObject):
    """The menu bar item, and what has to happen on the main thread."""

    def initWithApp_layout_(self, app: Any, layout: KeyboardLayout) -> Any:
        self = objc.super(_Menu, self).init()
        if self is None:
            return None
        self.app, self.layout = app, layout
        bar = AppKit.NSStatusBar.systemStatusBar()
        self.item = bar.statusItemWithLength_(AppKit.NSVariableStatusItemLength)
        image = AppKit.NSImage.imageWithSystemSymbolName_accessibilityDescription_(
            "rectangle.on.rectangle", "hopdesk"
        )
        if image is not None:
            self.item.button().setImage_(image)
        else:
            self.item.button().setTitle_("hop")
        menu = AppKit.NSMenu.alloc().init()
        self.status = menu.addItemWithTitle_action_keyEquivalent_("Starting", None, "")
        menu.addItem_(AppKit.NSMenuItem.separatorItem())
        for title, action in (
            ("Bring the pointer back", "back:"),
            ("Settings…", "settings:"),
            ("Quit hopdesk", "quit:"),
        ):
            menu.addItemWithTitle_action_keyEquivalent_(title, action, "").setTarget_(self)
        self.item.setMenu_(menu)
        AppKit.NSTimer.scheduledTimerWithTimeInterval_target_selector_userInfo_repeats_(
            0.5, self, "tick:", None, True
        )
        center = AppKit.NSWorkspace.sharedWorkspace().notificationCenter()
        for name, action in (
            (AppKit.NSWorkspaceWillSleepNotification, "sleep:"),
            (AppKit.NSWorkspaceDidWakeNotification, "wake:"),
        ):
            center.addObserver_selector_name_object_(self, action, name, None)
        return self

    def tick_(self, timer: Any) -> None:
        self.layout.refresh()
        self.status.setTitle_(self.app.status_line())

    def back_(self, sender: Any) -> None:
        self.app.bring_back()

    def settings_(self, sender: Any) -> None:
        self.app.open_settings()

    def quit_(self, sender: Any) -> None:
        self.app.quit()

    def sleep_(self, note: Any) -> None:
        self.app.on_sleep()

    def wake_(self, note: Any) -> None:
        self.app.on_wake()
