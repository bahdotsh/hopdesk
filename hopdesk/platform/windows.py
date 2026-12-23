"""Windows: low-level hooks to capture, SendInput to inject, through ctypes.

The hooks live on one thread with a message loop, and so does the small window
that hides the pointer. Other threads ask that thread to act by posting to it.

The struct layouts and the pure functions are tested on any system. The rest
needs Windows.
"""

from __future__ import annotations

import ctypes
import logging
import os
import sys
import threading
import time
from collections.abc import Callable
from ctypes import POINTER, Structure, Union, byref, c_int32, c_uint8, c_uint16, c_uint32, c_void_p, c_wchar_p, sizeof  # fmt: skip
from typing import Any

from ..keymap import CAPS_LOCK, NAMES, TO_WINDOWS, WINDOWS, is_modifier, kind
from ..layout import Monitor, nearest
from ..wire import ALT, ALTGR, CTRL, GUI, SHIFT
from .base import Gate, KeyPress

logger = logging.getLogger(__name__)

#: Marks the events this app sends, so its own hooks let them by.
MARK = 0x486F7064

# LONG is 32 bits on Windows and 64 on a Mac, so sizes are spelled out here.
LONG_PTR = ctypes.c_ssize_t
ULONG_PTR = ctypes.c_size_t


class POINT(Structure):
    _fields_ = [("x", c_int32), ("y", c_int32)]


class RECT(Structure):
    _fields_ = [("left", c_int32), ("top", c_int32), ("right", c_int32), ("bottom", c_int32)]


class KBDLLHOOKSTRUCT(Structure):
    _fields_ = [
        ("vkCode", c_uint32), ("scanCode", c_uint32), ("flags", c_uint32),
        ("time", c_uint32), ("dwExtraInfo", ULONG_PTR),
    ]  # fmt: skip


class MSLLHOOKSTRUCT(Structure):
    _fields_ = [
        ("pt", POINT), ("mouseData", c_uint32), ("flags", c_uint32),
        ("time", c_uint32), ("dwExtraInfo", ULONG_PTR),
    ]  # fmt: skip


class MOUSEINPUT(Structure):
    _fields_ = [
        ("dx", c_int32), ("dy", c_int32), ("mouseData", c_uint32),
        ("dwFlags", c_uint32), ("time", c_uint32), ("dwExtraInfo", ULONG_PTR),
    ]  # fmt: skip


class KEYBDINPUT(Structure):
    _fields_ = [
        ("wVk", c_uint16), ("wScan", c_uint16), ("dwFlags", c_uint32),
        ("time", c_uint32), ("dwExtraInfo", ULONG_PTR),
    ]  # fmt: skip


class _INPUTS(Union):
    _fields_ = [("mi", MOUSEINPUT), ("ki", KEYBDINPUT)]


class INPUT(Structure):
    _anonymous_ = ("u",)
    _fields_ = [("type", c_uint32), ("u", _INPUTS)]


class MSG(Structure):
    _fields_ = [
        ("hwnd", c_void_p), ("message", c_uint32), ("wParam", ULONG_PTR),
        ("lParam", LONG_PTR), ("time", c_uint32), ("pt", POINT), ("lPrivate", c_uint32),
    ]  # fmt: skip


class MONITORINFO(Structure):
    _fields_ = [
        ("cbSize", c_uint32), ("rcMonitor", RECT), ("rcWork", RECT), ("dwFlags", c_uint32),
    ]  # fmt: skip


class LASTINPUTINFO(Structure):
    _fields_ = [("cbSize", c_uint32), ("dwTime", c_uint32)]


_WINFUNC = getattr(ctypes, "WINFUNCTYPE", ctypes.CFUNCTYPE)
HOOKPROC = _WINFUNC(LONG_PTR, ctypes.c_int, ULONG_PTR, LONG_PTR)
WNDPROC = _WINFUNC(LONG_PTR, c_void_p, c_uint32, ULONG_PTR, LONG_PTR)
MONITORENUMPROC = _WINFUNC(c_int32, c_void_p, c_void_p, POINTER(RECT), LONG_PTR)


class WNDCLASSW(Structure):
    _fields_ = [
        ("style", c_uint32), ("lpfnWndProc", WNDPROC), ("cbClsExtra", c_int32),
        ("cbWndExtra", c_int32), ("hInstance", c_void_p), ("hIcon", c_void_p),
        ("hCursor", c_void_p), ("hbrBackground", c_void_p),
        ("lpszMenuName", c_wchar_p), ("lpszClassName", c_wchar_p),
    ]  # fmt: skip


class NOTIFYICONDATAW(Structure):
    _fields_ = [
        ("cbSize", c_uint32), ("hWnd", c_void_p), ("uID", c_uint32), ("uFlags", c_uint32),
        ("uCallbackMessage", c_uint32), ("hIcon", c_void_p), ("szTip", c_uint16 * 128),
        ("dwState", c_uint32), ("dwStateMask", c_uint32), ("szInfo", c_uint16 * 256),
        ("uVersion", c_uint32), ("szInfoTitle", c_uint16 * 64), ("dwInfoFlags", c_uint32),
        ("guidItem", c_uint8 * 16), ("hBalloonIcon", c_void_p),
    ]  # fmt: skip


WM_DESTROY, WM_ENDSESSION, WM_SETCURSOR, WM_TIMER = 0x0002, 0x0016, 0x0020, 0x0113
WM_COMMAND, WM_POWERBROADCAST = 0x0111, 0x0218
WM_LBUTTONUP, WM_RBUTTONUP, WM_QUIT = 0x0202, 0x0205, 0x0012
WM_GRAB, WM_UNGRAB, WM_TRAY = 0x8001, 0x8002, 0x8003
_KEY_DOWNS = (0x0100, 0x0104)
_MOVE, _WHEEL, _HWHEEL = 0x0200, 0x020A, 0x020E
#: message: (button, down); the X buttons are told apart by mouseData.
_BUTTONS = {
    0x0201: (1, True), 0x0202: (1, False), 0x0204: (2, True), 0x0205: (2, False),
    0x0207: (3, True), 0x0208: (3, False), 0x020B: (0, True), 0x020C: (0, False),
}  # fmt: skip
_EXTENDED, _INJECTED, _UP = 0x01, 0x10, 0x80
#: AltGr arrives as this made-up left Ctrl, then the right Alt.
FAKE_CTRL = 0x21D


# -- pure ---------------------------------------------------------------------


def usage_of(scan: int, extended: bool) -> int | None:
    """The physical key of a hook event."""
    if scan == 0x36:  # the right Shift is reported as extended, and is not
        extended = False
    if scan == 0x54:  # Print Screen, with Alt
        return NAMES["PrintScreen"]
    return WINDOWS.get(scan | 0xE000 if extended else scan)


def signed_high_word(value: int) -> int:
    high = value >> 16 & 0xFFFF
    return high - 0x10000 if high & 0x8000 else high


def absolute(x: int, y: int, left: int, top: int, width: int, height: int) -> tuple[int, int]:
    """A pixel as SendInput wants it: 0 to 65535 across the whole desktop,
    aimed at the pixel's middle so that rounding cannot miss it."""
    return (
        ((x - left) * 65536 + 32768) // width,
        ((y - top) * 65536 + 32768) // height,
    )


def key_input(usage: int, down: bool) -> INPUT | None:
    scan = TO_WINDOWS.get(usage)
    if scan is None:
        return None
    flags = 0x0008 | (0 if down else 0x0002)  # by scan code; up
    out = INPUT(type=1)
    if usage in (NAMES["Pause"], NAMES["NumLock"]):  # their scan codes are shared
        flags &= ~0x0008
        out.ki.wVk = 0x13 if usage == NAMES["Pause"] else 0x90
    if scan & 0xE000:
        flags |= 0x0001
    out.ki.wScan, out.ki.dwFlags, out.ki.dwExtraInfo = scan & 0xFF, flags, MARK
    return out


def text_inputs(text: str) -> list[INPUT]:
    out = []
    units = text.encode("utf-16-le")
    for i in range(0, len(units), 2):
        for up in (0, 0x0002):
            one = INPUT(type=1)
            one.ki.wScan = int.from_bytes(units[i : i + 2], "little")
            one.ki.dwFlags, one.ki.dwExtraInfo = 0x0004 | up, MARK
            out.append(one)
    return out


# -- the system ---------------------------------------------------------------


class _Api:
    """The DLL calls used here, with their types. Handles are 64 bits wide and
    ctypes would cut them to 32 without these."""

    def __init__(self) -> None:
        load: Any = ctypes.WinDLL  # type: ignore[attr-defined]
        self.user32 = u = load("user32", use_last_error=True)
        self.kernel32 = k = load("kernel32", use_last_error=True)
        self.shell32 = s = load("shell32", use_last_error=True)
        self.shcore = load("shcore")
        self.advapi32 = a = load("advapi32", use_last_error=True)
        p, i, d, w = c_void_p, ctypes.c_int, c_uint32, c_wchar_p
        for dll, name, result, args in (
            (u, "SetWindowsHookExW", p, [i, HOOKPROC, p, d]),
            (u, "UnhookWindowsHookEx", i, [p]),
            (u, "CallNextHookEx", LONG_PTR, [p, i, ULONG_PTR, LONG_PTR]),
            (u, "GetMessageW", i, [POINTER(MSG), p, d, d]),
            (u, "PeekMessageW", i, [POINTER(MSG), p, d, d, d]),
            (u, "TranslateMessage", i, [POINTER(MSG)]),
            (u, "DispatchMessageW", LONG_PTR, [POINTER(MSG)]),
            (u, "PostThreadMessageW", i, [d, d, ULONG_PTR, LONG_PTR]),
            (u, "PostMessageW", i, [p, d, ULONG_PTR, LONG_PTR]),
            (u, "PostQuitMessage", None, [i]),
            (u, "SetTimer", ULONG_PTR, [p, ULONG_PTR, d, p]),
            (u, "GetCursorPos", i, [POINTER(POINT)]),
            (u, "SetCursorPos", i, [i, i]),
            (u, "SetCursor", p, [p]),
            (u, "RegisterClassW", c_uint16, [POINTER(WNDCLASSW)]),
            (u, "CreateWindowExW", p, [d, w, w, d, i, i, i, i, p, p, p, p]),
            (u, "DefWindowProcW", LONG_PTR, [p, d, ULONG_PTR, LONG_PTR]),
            (u, "DestroyWindow", i, [p]),
            (u, "SetLayeredWindowAttributes", i, [p, d, c_uint8, d]),
            (u, "SetWindowPos", i, [p, p, i, i, i, i, d]),
            (u, "ShowWindow", i, [p, i]),
            (u, "SetForegroundWindow", i, [p]),
            (u, "GetForegroundWindow", p, []),
            (u, "GetWindowThreadProcessId", d, [p, POINTER(d)]),
            (u, "GetKeyboardLayout", p, [d]),
            (u, "GetKeyState", ctypes.c_int16, [i]),
            (u, "GetAsyncKeyState", ctypes.c_int16, [i]),
            (u, "MapVirtualKeyExW", d, [d, d, p]),
            (u, "ToUnicodeEx", i, [d, d, p, p, i, d, p]),
            (u, "SendInput", d, [d, POINTER(INPUT), i]),
            (u, "GetSystemMetrics", i, [i]),
            (u, "GetLastInputInfo", i, [POINTER(LASTINPUTINFO)]),
            (u, "EnumDisplayMonitors", i, [p, p, MONITORENUMPROC, LONG_PTR]),
            (u, "GetMonitorInfoW", i, [p, POINTER(MONITORINFO)]),
            (u, "SetProcessDpiAwarenessContext", i, [p]),
            (u, "LoadIconW", p, [p, p]),
            (u, "CreatePopupMenu", p, []),
            (u, "AppendMenuW", i, [p, d, ULONG_PTR, w]),
            (u, "TrackPopupMenu", i, [p, d, i, i, i, p, p]),
            (u, "DestroyMenu", i, [p]),
            (u, "OpenClipboard", i, [p]),
            (u, "CloseClipboard", i, []),
            (u, "EmptyClipboard", i, []),
            (u, "GetClipboardData", p, [d]),
            (u, "SetClipboardData", p, [d, p]),
            (u, "GetClipboardSequenceNumber", d, []),
            (u, "IsClipboardFormatAvailable", i, [d]),
            (u, "RegisterClipboardFormatW", d, [w]),
            (k, "GetModuleHandleW", p, [w]),
            (k, "GetCurrentThreadId", d, []),
            (k, "GetTickCount", d, []),
            (k, "GlobalAlloc", p, [d, ctypes.c_size_t]),
            (k, "GlobalLock", p, [p]),
            (k, "GlobalUnlock", i, [p]),
            (k, "GlobalSize", ctypes.c_size_t, [p]),
            (k, "GlobalFree", p, [p]),
            (k, "OpenProcess", p, [d, i, d]),
            (k, "CloseHandle", i, [p]),
            (k, "QueryFullProcessImageNameW", i, [p, d, p, POINTER(d)]),
            (k, "GetCurrentProcess", p, []),
            (a, "OpenProcessToken", i, [p, d, POINTER(p)]),
            (a, "GetTokenInformation", i, [p, i, p, d, POINTER(d)]),
            (s, "Shell_NotifyIconW", i, [d, POINTER(NOTIFYICONDATAW)]),
        ):
            function = getattr(dll, name)
            function.restype, function.argtypes = result, args
        self.shcore.GetDpiForMonitor.argtypes = [p, i, POINTER(d), POINTER(d)]

    def elevated(self, process: Any) -> bool:
        """Whether a program runs as administrator. False if it cannot be told."""
        token, value, size = c_void_p(), c_uint32(), c_uint32()
        if not self.advapi32.OpenProcessToken(process, 0x0008, byref(token)):
            return False
        try:
            self.advapi32.GetTokenInformation(token, 20, byref(value), 4, byref(size))
            return bool(value.value)
        finally:
            self.kernel32.CloseHandle(token)

    def front_process(self) -> Any:
        """A handle to the program in front, to close, or None."""
        pid = c_uint32()
        self.user32.GetWindowThreadProcessId(self.user32.GetForegroundWindow(), byref(pid))
        return self.kernel32.OpenProcess(0x1000, 0, pid.value)


class Keys:
    """What keys type, on the layout of the window in front."""

    def __init__(self, api: _Api) -> None:
        self._u = api.user32

    def layout(self) -> Any:
        u = self._u
        return u.GetKeyboardLayout(u.GetWindowThreadProcessId(u.GetForegroundWindow(), None))

    def translate(
        self, vk: int, scan: int, mods: int, caps: bool, *, peek: bool
    ) -> tuple[str, bool]:
        """The text, and whether this is a dead key. Windows itself remembers
        an unfinished accent between calls, unless ``peek``."""
        state = (c_uint8 * 256)()
        if mods & SHIFT:
            state[0x10] = 0x80
        if mods & ALTGR:
            state[0x11] = state[0x12] = 0x80
        if caps:
            state[0x14] = 1
        out = (c_uint16 * 8)()
        n = self._u.ToUnicodeEx(vk, scan, state, out, 8, 4 if peek else 0, self.layout())
        if n < 0:
            return "", True
        text = bytes(out)[: n * 2].decode("utf-16-le", "ignore")
        return (text if text.isprintable() else ""), False

    def typed(self, usage: int, shift: bool) -> str:
        scan = TO_WINDOWS.get(usage)
        if scan is None:
            return ""
        vk = self._u.MapVirtualKeyExW(scan, 3, self.layout())
        return self.translate(vk, scan & 0xFF, SHIFT if shift else 0, False, peek=True)[0]


class WindowsCapture:
    def __init__(self, gate: Gate, api: _Api, keys: Keys) -> None:
        self._gate, self._api, self._keys = gate, api, keys
        self._thread: threading.Thread | None = None
        self._thread_id = 0
        self._failed = False
        self._procs = (HOOKPROC(self._on_key), HOOKPROC(self._on_mouse))
        self._hooks: list[Any] = []
        self._cover: Any = None  # the window that hides the pointer
        self._cover_proc = WNDPROC(self._on_cover)
        self._down: set[int] = set()
        self._altgr = False
        self._caps = False
        self._last = 0  # when a hook last ran, by GetTickCount

    def start(self) -> None:
        if self._thread is not None and self._thread.is_alive():
            return
        ready = threading.Event()
        self._thread = threading.Thread(target=self._run, args=(ready,), daemon=True, name="hooks")
        self._thread.start()
        ready.wait(5)
        if self._failed:
            raise PermissionError("Windows refused the keyboard and mouse hooks")

    def stop(self) -> None:
        self._post(WM_QUIT)
        if self._thread is not None:
            self._thread.join(2)
        self._thread = None

    def grab(self) -> None:
        self._post(WM_GRAB)

    def ungrab(self, x: int, y: int) -> None:
        self._post(WM_UNGRAB, x & 0xFFFFFFFF, y)

    def _post(self, message: int, wparam: int = 0, lparam: int = 0) -> None:
        if self._thread_id:
            self._api.user32.PostThreadMessageW(self._thread_id, message, wparam, lparam)

    # -- the hooks' thread ----------------------------------------------------

    def _run(self, ready: threading.Event) -> None:
        u, msg = self._api.user32, MSG()
        u.PeekMessageW(byref(msg), None, 0, 0, 0)  # makes the thread's queue
        self._thread_id = self._api.kernel32.GetCurrentThreadId()
        self._make_cover()
        self._hook()
        self._failed = not all(self._hooks)
        ready.set()
        if self._failed:
            self._unhook()
            return
        u.SetTimer(None, 0, 2000, None)
        while u.GetMessageW(byref(msg), None, 0, 0) > 0:
            if msg.message == WM_GRAB:
                self._hide()
            elif msg.message == WM_UNGRAB:
                u.ShowWindow(self._cover, 0)
                u.SetCursorPos(c_int32(msg.wParam & 0xFFFFFFFF).value, int(msg.lParam))
            elif msg.message == WM_TIMER and msg.hwnd is None:
                self._watch()
            else:
                u.DispatchMessageW(byref(msg))
        self._unhook()
        u.DestroyWindow(self._cover)

    def _hook(self) -> None:
        u, module = self._api.user32, self._api.kernel32.GetModuleHandleW(None)
        self._hooks = [
            u.SetWindowsHookExW(13, self._procs[0], module, 0),
            u.SetWindowsHookExW(14, self._procs[1], module, 0),
        ]
        self._last = self._api.kernel32.GetTickCount()

    def _unhook(self) -> None:
        for hook in self._hooks:
            if hook:
                self._api.user32.UnhookWindowsHookEx(hook)
        self._hooks = []

    def _watch(self) -> None:
        """Windows drops a hook that was once slow, and tells nobody. Input it
        has seen and we have not says that happened."""
        info = LASTINPUTINFO(cbSize=sizeof(LASTINPUTINFO))
        self._api.user32.GetLastInputInfo(byref(info))
        if c_int32(info.dwTime - self._last).value > 1000:
            self._unhook()
            self._hook()
            self._catch_up()

    def _catch_up(self) -> None:
        for held in self._gate.held_away():
            if held < 0:
                vk = (0x01, 0x02, 0x04, 0x05, 0x06)[~held - 1]
            else:
                vk = self._api.user32.MapVirtualKeyExW(TO_WINDOWS[held], 3, self._keys.layout())
            # A key kept from Windows never counts as down there, so this lets
            # go of it even if it is held. Better that than one held for good.
            if self._api.user32.GetAsyncKeyState(vk) & 0x8000:
                continue
            if held < 0:
                self._gate.button(~held, False, 0)
            else:
                self._gate.key(KeyPress(held, False, False, False, 0, ""))
        self._down.clear()

    def _make_cover(self) -> None:
        """A window with no pointer of its own, almost invisible, shown under
        the held pointer. If this process dies the window goes with it, so the
        pointer can never stay hidden."""
        u, module = self._api.user32, self._api.kernel32.GetModuleHandleW(None)
        cls = WNDCLASSW(lpfnWndProc=self._cover_proc, hInstance=module, lpszClassName="hopdeskCover")
        u.RegisterClassW(byref(cls))
        # topmost, layered, not in the taskbar, never active; a bare popup
        style = 0x00000008 | 0x00080000 | 0x00000080 | 0x08000000
        self._cover = u.CreateWindowExW(
            style, "hopdeskCover", None, 0x80000000, 0, 0, 64, 64, None, None, module, None
        )
        u.SetLayeredWindowAttributes(self._cover, 0, 1, 2)

    def _on_cover(self, window: Any, message: int, wparam: int, lparam: int) -> int:
        if message == WM_SETCURSOR:
            self._api.user32.SetCursor(None)
            return 1
        return self._api.user32.DefWindowProcW(window, message, wparam, lparam)

    def _hide(self) -> None:
        u = self._api.user32
        self._caps = bool(u.GetKeyState(0x14) & 1)
        x, y = u.GetSystemMetrics(0) // 2, u.GetSystemMetrics(1) // 2
        # The middle of the main screen, so a push in any direction has room.
        u.SetWindowPos(self._cover, c_void_p(-1), x - 32, y - 32, 64, 64, 0x0010 | 0x0040)
        u.SetCursorPos(x, y)

    def _on_mouse(self, code: int, message: int, data: int) -> int:
        try:
            if code == 0 and self._mouse(message, MSLLHOOKSTRUCT.from_address(data)):
                return 1
        except Exception as exc:
            logger.error("the mouse hook failed: %s", type(exc).__name__)
        return self._api.user32.CallNextHookEx(None, code, message, data)

    def _mouse(self, message: int, info: MSLLHOOKSTRUCT) -> bool:
        self._last = info.time
        gate = self._gate
        if info.dwExtraInfo == MARK:
            return False
        if message == _MOVE:
            if info.flags & 1:  # SetCursorPos, ours or another program's
                return False
            was = POINT()
            self._api.user32.GetCursorPos(byref(was))
            dx, dy = info.pt.x - was.x, info.pt.y - was.y
            x, y = info.pt.x, info.pt.y
            if gate.monitors:
                x, y = nearest(gate.monitors, x, y).clamp(x, y)
            return gate.move(x, y, dx, dy)
        if message == _WHEEL:
            return gate.wheel(0, signed_high_word(info.mouseData))
        if message == _HWHEEL:
            return gate.wheel(-signed_high_word(info.mouseData), 0)
        if message in _BUTTONS:
            button, down = _BUTTONS[message]
            if not button:
                button = 3 + (info.mouseData >> 16 & 3)
            return gate.button(button, down, self._mods())
        return False

    def _on_key(self, code: int, message: int, data: int) -> int:
        try:
            if code == 0 and self._key(message, KBDLLHOOKSTRUCT.from_address(data)):
                return 1
        except Exception as exc:
            # Never the event itself: it may be a keystroke.
            logger.error("the keyboard hook failed: %s", type(exc).__name__)
        return self._api.user32.CallNextHookEx(None, code, message, data)

    def _mods(self) -> int:
        mods = 0
        for usage in self._down:
            if is_modifier(usage):
                mods |= kind(usage)
        if self._altgr and NAMES["RAlt"] in self._down:
            mods |= ALTGR
            if NAMES["LAlt"] not in self._down:
                mods &= ~ALT
        return mods

    def _key(self, message: int, info: KBDLLHOOKSTRUCT) -> bool:
        self._last = info.time
        gate = self._gate
        if info.dwExtraInfo == MARK:
            return False
        if info.scanCode == FAKE_CTRL:
            self._altgr = True
            return gate.remote
        usage = usage_of(info.scanCode, bool(info.flags & _EXTENDED))
        if usage is None:
            return False  # volume and the like stay here
        down = message in _KEY_DOWNS
        repeat = down and usage in self._down
        (self._down.add if down else self._down.discard)(usage)
        if usage == CAPS_LOCK and down and not repeat:
            self._caps = not self._caps
        mods, char, dead = self._mods(), "", False
        if down and gate.remote and not is_modifier(usage) and not mods & (CTRL | ALT | GUI):
            char, dead = self._keys.translate(
                info.vkCode, info.scanCode, mods, self._caps, peek=False
            )
        return gate.key(KeyPress(usage, down, repeat, dead, mods, char))


class WindowsInject:
    def __init__(self, api: _Api, keys: Keys) -> None:
        self._api, self._keys = api, keys

    def _send(self, *inputs: INPUT) -> None:
        array = (INPUT * len(inputs))(*inputs)
        self._api.user32.SendInput(len(inputs), array, sizeof(INPUT))

    def _mouse(self, flags: int, data: int = 0, x: int = 0, y: int = 0) -> None:
        one = INPUT(type=0)
        one.mi.dx, one.mi.dy = x, y
        one.mi.mouseData = data & 0xFFFFFFFF
        one.mi.dwFlags, one.mi.dwExtraInfo = flags, MARK
        self._send(one)

    def move(self, x: int, y: int) -> None:
        metric = self._api.user32.GetSystemMetrics
        ax, ay = absolute(x, y, metric(76), metric(77), metric(78), metric(79))
        self._mouse(0x0001 | 0x8000 | 0x4000, x=ax, y=ay)  # move, absolute, whole desktop

    def button(self, button: int, down: bool) -> None:
        flag = {1: 0x0002, 2: 0x0008, 3: 0x0020}.get(button, 0x0080)
        self._mouse(flag if down else flag << 1, button - 3 if button > 3 else 0)

    def scroll(self, dx: int, dy: int) -> None:
        if dy:
            self._mouse(0x0800, dy)
        if dx:
            self._mouse(0x1000, -dx)

    def key(self, usage: int, down: bool, repeat: bool) -> None:
        one = key_input(usage, down)
        if one is not None:
            self._send(one)

    def text(self, text: str) -> None:
        self._send(*text_inputs(text))

    def typed(self, usage: int, shift: bool) -> str:
        return self._keys.typed(usage, shift)

    def front_app(self) -> str:
        k, process = self._api.kernel32, self._api.front_process()
        if not process:
            return ""
        try:
            size = c_uint32(1024)
            path = ctypes.create_unicode_buffer(size.value)
            if not k.QueryFullProcessImageNameW(process, 0, path, byref(size)):
                return ""
            return path.value.rpartition("\\")[2].lower()
        finally:
            k.CloseHandle(process)


class WindowsClipboard:
    _TEXT = 13

    def __init__(self, api: _Api) -> None:
        self._u, self._k = api.user32, api.kernel32
        name = self._u.RegisterClipboardFormatW
        self._secret = [
            name("ExcludeClipboardContentFromMonitorProcessing"),
            name("Clipboard Viewer Ignore"),
        ]
        self._no_history = name("CanIncludeInClipboardHistory")

    def change(self) -> int:
        return int(self._u.GetClipboardSequenceNumber())

    def _open(self) -> bool:
        for _ in range(5):  # another program may have it open
            if self._u.OpenClipboard(None):
                return True
            time.sleep(0.01)
        return False

    def read(self) -> str | None:
        if any(self._u.IsClipboardFormatAvailable(f) for f in self._secret) or not self._open():
            return None
        try:
            if self._bytes(self._no_history)[:4] == b"\0\0\0\0":
                return None
            raw = self._bytes(self._TEXT)
            if not raw:
                return None
            return raw.decode("utf-16-le", "replace").split("\0", 1)[0].replace("\r\n", "\n")
        finally:
            self._u.CloseClipboard()

    def _bytes(self, format: int) -> bytes:
        handle = self._u.GetClipboardData(format)
        place = handle and self._k.GlobalLock(handle)
        if not place:
            return b""
        try:
            return ctypes.string_at(place, self._k.GlobalSize(handle))
        finally:
            self._k.GlobalUnlock(handle)

    def write(self, text: str) -> None:
        text = text.replace("\r\n", "\n").replace("\n", "\r\n")
        raw = text.encode("utf-16-le", "replace") + b"\0\0"
        handle = self._k.GlobalAlloc(0x0002, len(raw))
        place = handle and self._k.GlobalLock(handle)
        if not place:
            return
        ctypes.memmove(place, raw, len(raw))
        self._k.GlobalUnlock(handle)
        if self._open():
            try:
                self._u.EmptyClipboard()
                if self._u.SetClipboardData(self._TEXT, handle):
                    return  # Windows owns it now
            finally:
                self._u.CloseClipboard()
        self._k.GlobalFree(handle)


class WindowsPlatform:
    os = "windows"

    def __init__(self, gate: Gate) -> None:
        self._api = _Api()
        # Real pixels, on every monitor, whatever its scale.
        self._api.user32.SetProcessDpiAwarenessContext(c_void_p(-4))
        keys = Keys(self._api)
        self.capture = WindowsCapture(gate, self._api, keys)
        self.inject = WindowsInject(self._api, keys)
        self.clipboard = WindowsClipboard(self._api)
        self._tray: _Tray | None = None
        self._quit = False
        self._elevated = self._api.elevated(self._api.kernel32.GetCurrentProcess())

    def monitors(self) -> tuple[Monitor, ...]:
        found: list[Monitor] = []

        def each(handle: Any, dc: Any, rect: Any, data: Any) -> int:
            info = MONITORINFO(cbSize=sizeof(MONITORINFO))
            self._api.user32.GetMonitorInfoW(handle, byref(info))
            dpi = c_uint32(96)
            self._api.shcore.GetDpiForMonitor(handle, 0, byref(dpi), byref(c_uint32()))
            r = info.rcMonitor
            found.append(
                Monitor(r.left, r.top, r.right - r.left, r.bottom - r.top, dpi.value / 96)
            )
            return 1

        self._api.user32.EnumDisplayMonitors(None, None, MONITORENUMPROC(each), 0)
        return tuple(found)

    def permission(self) -> str | None:
        return None

    def ask_permission(self) -> None: ...

    def blocked(self) -> str | None:
        """Windows keeps the input of a program run as administrator from the
        hooks of one that is not, and refuses the input it sends."""
        if self._elevated:
            return None
        process = self._api.front_process()
        if not process:
            return None
        try:
            if not self._api.elevated(process):
                return None
        finally:
            self._api.kernel32.CloseHandle(process)
        app = self.inject.front_app().removesuffix(".exe") or "The program in front"
        return (
            f"{app} runs as administrator on this PC, so Windows keeps other devices "
            "out while it is in front. Click another window there."
        )

    def run(self, app: Any) -> None:
        self._tray = _Tray(self._api, app)
        if not self._quit:
            self._tray.run()

    def quit(self) -> None:
        self._quit = True
        if self._tray is not None:
            self._tray.close()


class _Tray:
    """The icon near the clock, on the main thread. Its window also hears
    about sleep and the end of the Windows session."""

    def __init__(self, api: _Api, app: Any) -> None:
        self._api, self._app = api, app
        self._proc = WNDPROC(self._on_message)
        u, module = api.user32, api.kernel32.GetModuleHandleW(None)
        cls = WNDCLASSW(lpfnWndProc=self._proc, hInstance=module, lpszClassName="hopdeskTray")
        u.RegisterClassW(byref(cls))
        self._window = u.CreateWindowExW(
            0, "hopdeskTray", "hopdesk", 0, 0, 0, 0, 0, None, None, module, None
        )
        icon = u.LoadIconW(None, c_void_p(32512))  # the standard program icon
        self._icon = NOTIFYICONDATAW(
            cbSize=sizeof(NOTIFYICONDATAW), hWnd=self._window, uID=1,
            uFlags=1 | 2 | 4, uCallbackMessage=WM_TRAY, hIcon=icon,
        )  # fmt: skip
        self._tip("hopdesk")
        api.shell32.Shell_NotifyIconW(0, byref(self._icon))
        u.SetTimer(self._window, 1, 1000, None)

    def _tip(self, text: str) -> bool:
        units = text.encode("utf-16-le")[:254]
        new = (c_uint16 * 128).from_buffer_copy(units.ljust(256, b"\0"))
        if bytes(new) == bytes(self._icon.szTip):
            return False
        self._icon.szTip = new
        return True

    def run(self) -> None:
        msg = MSG()
        while self._api.user32.GetMessageW(byref(msg), None, 0, 0) > 0:
            self._api.user32.TranslateMessage(byref(msg))
            self._api.user32.DispatchMessageW(byref(msg))

    def close(self) -> None:
        self._api.user32.PostMessageW(self._window, WM_DESTROY, 0, 0)

    def _on_message(self, window: Any, message: int, wparam: int, lparam: int) -> int:
        try:
            if message == WM_TRAY and lparam & 0xFFFF in (WM_LBUTTONUP, WM_RBUTTONUP):
                self._show_menu(window)
            elif message == WM_TIMER:
                if self._tip(self._app.status_line()):
                    self._api.shell32.Shell_NotifyIconW(1, byref(self._icon))
            elif message == WM_POWERBROADCAST:
                if wparam == 4:
                    self._app.on_sleep()
                elif wparam in (7, 0x12):
                    self._app.on_wake()
                return 1
            elif message == WM_ENDSESSION and wparam:
                self._app.on_sleep()
            elif message == WM_DESTROY:
                self._api.shell32.Shell_NotifyIconW(2, byref(self._icon))
                self._api.user32.PostQuitMessage(0)
                return 0
        except Exception as exc:
            logger.error("the tray icon failed: %s", type(exc).__name__)
        return self._api.user32.DefWindowProcW(window, message, wparam, lparam)

    def _show_menu(self, window: Any) -> None:
        u = self._api.user32
        menu = u.CreatePopupMenu()
        u.AppendMenuW(menu, 0x0001, 0, self._app.status_line())  # greyed
        u.AppendMenuW(menu, 0x0800, 0, None)
        actions: list[Callable[[], None]] = [
            self._app.bring_back, self._app.open_settings, self._app.quit,
        ]  # fmt: skip
        for n, title in enumerate(("Bring the pointer back", "Settings…", "Quit hopdesk"), 1):
            u.AppendMenuW(menu, 0, n, title)
        at = POINT()
        u.GetCursorPos(byref(at))
        u.SetForegroundWindow(window)  # or the menu would not close
        chosen = u.TrackPopupMenu(menu, 0x0100 | 0x0080, at.x, at.y, 0, window, None)
        u.DestroyMenu(menu)
        if chosen:
            actions[chosen - 1]()


def program() -> str:
    """How to start this app again at login."""
    if getattr(sys, "frozen", False):
        return f'"{sys.executable}" run'
    windowed = os.path.join(os.path.dirname(sys.executable), "pythonw.exe")
    return f'"{windowed}" -m hopdesk run'
