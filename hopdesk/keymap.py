"""Which physical key is which, and what a shortcut becomes. Pure.

Keys travel as USB HID usages (page 7), which name a place on the keyboard,
not what is printed there.

:class:`Translator` runs on the device being controlled, because only it knows
which app is in front. It turns the sender's keys into this device's:

* A key that typed something types the same character here, whatever the two
  layouts are: by pressing the same physical key when that gives the same
  character, otherwise as text.
* A shortcut sends the physical key, with the modifiers this system uses for
  it: Ctrl+C from Windows is Cmd+C on a Mac.
* A release undoes what its press did, whatever has changed since.
"""

from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass

from . import wire
from .wire import ALT, ALTGR, CTRL, GUI, SHIFT

NAMES = {
    **{chr(ord("A") + i): 0x04 + i for i in range(26)},
    **{str((i + 1) % 10): 0x1E + i for i in range(10)},
    **{f"F{i}": 0x39 + i for i in range(1, 13)},
    **{f"F{i}": 0x68 + i - 13 for i in range(13, 25)},
    **{f"KP{i}": 0x58 + i for i in range(1, 10)},
    "Enter": 0x28, "Esc": 0x29, "Backspace": 0x2A, "Tab": 0x2B, "Space": 0x2C,
    "-": 0x2D, "=": 0x2E, "[": 0x2F, "]": 0x30, "\\": 0x31, "NonUS#": 0x32,
    ";": 0x33, "'": 0x34, "`": 0x35, ",": 0x36, ".": 0x37, "/": 0x38,
    "CapsLock": 0x39, "PrintScreen": 0x46, "ScrollLock": 0x47, "Pause": 0x48,
    "Insert": 0x49, "Home": 0x4A, "PageUp": 0x4B, "Delete": 0x4C, "End": 0x4D,
    "PageDown": 0x4E, "Right": 0x4F, "Left": 0x50, "Down": 0x51, "Up": 0x52,
    "NumLock": 0x53, "KP/": 0x54, "KP*": 0x55, "KP-": 0x56, "KP+": 0x57,
    "KPEnter": 0x58, "KP0": 0x62, "KP.": 0x63, "NonUS\\": 0x64, "Menu": 0x65,
    "KP=": 0x67, "Ro": 0x87, "Kana": 0x88, "Yen": 0x89, "Henkan": 0x8A,
    "Muhenkan": 0x8B, "Lang1": 0x90, "Lang2": 0x91,
    "LCtrl": 0xE0, "LShift": 0xE1, "LAlt": 0xE2, "LGui": 0xE3,
    "RCtrl": 0xE4, "RShift": 0xE5, "RAlt": 0xE6, "RGui": 0xE7,
}  # fmt: skip
CAPS_LOCK = NAMES["CapsLock"]
ESCAPE = NAMES["Esc"]

#: macOS virtual key codes.
MAC = {
    code: NAMES[name]
    for code, name in {
        0x00: "A", 0x01: "S", 0x02: "D", 0x03: "F", 0x04: "H", 0x05: "G",
        0x06: "Z", 0x07: "X", 0x08: "C", 0x09: "V", 0x0A: "NonUS\\", 0x0B: "B",
        0x0C: "Q", 0x0D: "W", 0x0E: "E", 0x0F: "R", 0x10: "Y", 0x11: "T",
        0x12: "1", 0x13: "2", 0x14: "3", 0x15: "4", 0x16: "6", 0x17: "5",
        0x18: "=", 0x19: "9", 0x1A: "7", 0x1B: "-", 0x1C: "8", 0x1D: "0",
        0x1E: "]", 0x1F: "O", 0x20: "U", 0x21: "[", 0x22: "I", 0x23: "P",
        0x24: "Enter", 0x25: "L", 0x26: "J", 0x27: "'", 0x28: "K", 0x29: ";",
        0x2A: "\\", 0x2B: ",", 0x2C: "/", 0x2D: "N", 0x2E: "M", 0x2F: ".",
        0x30: "Tab", 0x31: "Space", 0x32: "`", 0x33: "Backspace", 0x35: "Esc",
        0x36: "RGui", 0x37: "LGui", 0x38: "LShift", 0x39: "CapsLock",
        0x3A: "LAlt", 0x3B: "LCtrl", 0x3C: "RShift", 0x3D: "RAlt",
        0x3E: "RCtrl", 0x40: "F17", 0x41: "KP.", 0x43: "KP*", 0x45: "KP+",
        0x47: "NumLock", 0x4B: "KP/", 0x4C: "KPEnter", 0x4E: "KP-",
        0x4F: "F18", 0x50: "F19", 0x51: "KP=", 0x52: "KP0", 0x53: "KP1",
        0x54: "KP2", 0x55: "KP3", 0x56: "KP4", 0x57: "KP5", 0x58: "KP6",
        0x59: "KP7", 0x5A: "F20", 0x5B: "KP8", 0x5C: "KP9", 0x5D: "Yen",
        0x5E: "Ro", 0x60: "F5", 0x61: "F6", 0x62: "F7", 0x63: "F3",
        0x64: "F8", 0x65: "F9", 0x66: "Lang2", 0x67: "F11", 0x68: "Lang1",
        0x69: "F13", 0x6A: "F16", 0x6B: "F14", 0x6D: "F10", 0x6E: "Menu",
        0x6F: "F12", 0x71: "F15", 0x72: "Insert", 0x73: "Home", 0x74: "PageUp",
        0x75: "Delete", 0x76: "F4", 0x77: "End", 0x78: "F2", 0x79: "PageDown",
        0x7A: "F1", 0x7B: "Left", 0x7C: "Right", 0x7D: "Down", 0x7E: "Up",
    }.items()
}  # fmt: skip

#: Windows scan codes, set 1. An extended key has 0xE000 added.
WINDOWS = {
    code: NAMES[name]
    for code, name in {
        0x01: "Esc", **{0x02 + i: str((i + 1) % 10) for i in range(10)},
        0x0C: "-", 0x0D: "=", 0x0E: "Backspace", 0x0F: "Tab",
        **{0x10 + i: c for i, c in enumerate("QWERTYUIOP")},
        0x1A: "[", 0x1B: "]", 0x1C: "Enter", 0x1D: "LCtrl",
        **{0x1E + i: c for i, c in enumerate("ASDFGHJKL")},
        0x27: ";", 0x28: "'", 0x29: "`", 0x2A: "LShift", 0x2B: "\\",
        **{0x2C + i: c for i, c in enumerate("ZXCVBNM")},
        0x33: ",", 0x34: ".", 0x35: "/", 0x36: "RShift", 0x37: "KP*",
        0x38: "LAlt", 0x39: "Space", 0x3A: "CapsLock",
        **{0x3A + i: f"F{i}" for i in range(1, 11)},
        0x45: "Pause", 0x46: "ScrollLock", 0x47: "KP7", 0x48: "KP8",
        0x49: "KP9", 0x4A: "KP-", 0x4B: "KP4", 0x4C: "KP5", 0x4D: "KP6",
        0x4E: "KP+", 0x4F: "KP1", 0x50: "KP2", 0x51: "KP3", 0x52: "KP0",
        0x53: "KP.", 0x56: "NonUS\\", 0x57: "F11", 0x58: "F12",
        **{0x64 + i: f"F{13 + i}" for i in range(11)}, 0x76: "F24",
        0x70: "Kana", 0x73: "Ro", 0x79: "Henkan", 0x7B: "Muhenkan", 0x7D: "Yen",
        0xE01C: "KPEnter", 0xE01D: "RCtrl", 0xE035: "KP/", 0xE037: "PrintScreen",
        0xE038: "RAlt", 0xE045: "NumLock", 0xE047: "Home", 0xE048: "Up",
        0xE049: "PageUp", 0xE04B: "Left", 0xE04D: "Right", 0xE04F: "End",
        0xE050: "Down", 0xE051: "PageDown", 0xE052: "Insert", 0xE053: "Delete",
        0xE05B: "LGui", 0xE05C: "RGui", 0xE05D: "Menu",
    }.items()
}  # fmt: skip

TO_MAC = {usage: code for code, usage in MAC.items()}
TO_WINDOWS = {usage: code for code, usage in WINDOWS.items()}

_KINDS = (CTRL, SHIFT, ALT, GUI)  # in the order of usages 0xE0 to 0xE3


def is_modifier(usage: int) -> bool:
    return 0xE0 <= usage <= 0xE7


def kind(usage: int) -> int:
    """The modifier bit of a modifier key."""
    return _KINDS[usage & 3]


_BITS = {"ctrl": CTRL, "shift": SHIFT, "alt": ALT, "cmd": GUI, "win": GUI}


def _combo(text: str) -> tuple[int, int]:
    *mods, key = text.split("+")
    return sum(_BITS[m] for m in mods), NAMES[key]


def _table(rows: dict[str, str]) -> dict[tuple[int, int], tuple[int, int]]:
    return {_combo(a): _combo(b) for a, b in rows.items()}


# A shortcut not listed only has its modifiers changed. Shift is carried over
# unless the row names it.
_WINDOWS_TO_MAC = _table({
    "alt+Tab": "cmd+Tab", "ctrl+Tab": "ctrl+Tab", "alt+F4": "cmd+Q",
    "ctrl+F4": "cmd+W", "ctrl+Y": "cmd+shift+Z",
})  # fmt: skip
_WINDOWS_TO_MAC_TEXT = _table({
    "ctrl+Left": "alt+Left", "ctrl+Right": "alt+Right",
    "ctrl+Backspace": "alt+Backspace", "ctrl+Delete": "alt+Delete",
    "ctrl+Home": "cmd+Up", "ctrl+End": "cmd+Down",
    "Home": "cmd+Left", "End": "cmd+Right",
    "alt+Left": "cmd+Left", "alt+Right": "cmd+Right",
})  # fmt: skip
_WINDOWS_TO_MAC_TERMINAL = _table({
    "alt+Tab": "cmd+Tab", "alt+F4": "cmd+Q",
    "ctrl+shift+C": "cmd+C", "ctrl+shift+V": "cmd+V",
})  # fmt: skip
_MAC_TO_WINDOWS = _table({
    "cmd+Tab": "alt+Tab", "cmd+Q": "alt+F4", "cmd+Space": "LGui",
    "cmd+shift+Z": "ctrl+Y",
    "cmd+Left": "Home", "cmd+Right": "End",
    "cmd+Up": "ctrl+Home", "cmd+Down": "ctrl+End",
    "alt+Left": "ctrl+Left", "alt+Right": "ctrl+Right",
    "alt+Backspace": "ctrl+Backspace", "alt+Delete": "ctrl+Delete",
})  # fmt: skip
_MAC_TO_WINDOWS_TERMINAL = _MAC_TO_WINDOWS | _table({
    "cmd+C": "ctrl+shift+C", "cmd+V": "ctrl+shift+V",
})  # fmt: skip

#: The number pad with Num Lock off. A Mac's pad has no such state.
_PAD_MOVES = {
    NAMES[a]: NAMES[b]
    for a, b in {
        "KP7": "Home", "KP8": "Up", "KP9": "PageUp", "KP4": "Left",
        "KP6": "Right", "KP1": "End", "KP2": "Down", "KP3": "PageDown",
        "KP0": "Insert", "KP.": "Delete",
    }.items()
}  # fmt: skip

#: Apps where Ctrl+C is not a copy: macOS bundle ids and Windows programs.
TERMINALS = frozenset({
    "com.apple.terminal", "com.googlecode.iterm2", "com.mitchellh.ghostty",
    "net.kovidgoyal.kitty", "org.alacritty", "io.alacritty",
    "com.github.wez.wezterm", "dev.warp.warp-stable", "co.zeit.hyper",
    "windowsterminal.exe", "conhost.exe", "cmd.exe", "powershell.exe",
    "pwsh.exe", "wezterm-gui.exe", "alacritty.exe", "mintty.exe", "putty.exe",
})  # fmt: skip


@dataclass(frozen=True)
class Press:
    usage: int
    down: bool
    repeat: bool = False


@dataclass(frozen=True)
class Text:
    text: str


Out = Press | Text


class Translator:
    """What one sender holds, and what this device holds because of it.

    ``typed(usage, shift)`` says what a physical key types here, or an empty
    string. ``in_terminal()`` says whether the app in front is a terminal.
    """

    def __init__(
        self,
        source: str,
        target: str,
        typed: Callable[[int, bool], str],
        in_terminal: Callable[[], bool] = lambda: False,
        shortcuts: bool = True,
    ) -> None:
        self._pair = (source, target) if shortcuts else None
        self._target = target
        self._typed = typed
        self._in_terminal = in_terminal
        self._source_mods: set[int] = set()
        self._target_mods: set[int] = set()
        #: What each held key of the sender did here; ``None`` for nothing.
        self._held: dict[int, int | str | None] = {}
        #: Alt+Tab holds Cmd until Alt goes, or the app switcher would close.
        self._instead: dict[int, int] = {}

    def key(self, key: wire.Key) -> list[Out]:
        if is_modifier(key.usage):
            return self._modifier(key.usage, key.down)
        if not key.down:
            did = self._held.pop(key.usage, None)
            if not isinstance(did, int):
                return []
            # A shortcut may have borrowed modifiers the sender does not hold
            # (Home is Cmd+Left). Ones it put down are not picked up again:
            # Alt going down and up by itself opens a menu on Windows.
            return [Press(did, False), *self._hold(self._target_mods & self._base())]
        if key.repeat and key.usage in self._held:
            did = self._held[key.usage]
            if isinstance(did, int):
                return [Press(did, True, True)]
            return [Text(did)] if did else []
        out: list[Out] = []
        if key.usage in self._held:  # its release never came
            out += self.key(
                wire.Key(key.session, 0, 0, key.usage, False, False, False, key.mods, "")
            )
        self._reconcile(key.mods)
        return out + self._press(key)

    def pointer_mods(self, mods: int) -> list[Out]:
        """Hold the sender's modifiers for a click: Shift+click, Ctrl+drag."""
        self._reconcile(mods)
        return self._hold(self._base())

    def release_all(self) -> list[Out]:
        out: list[Out] = [Press(u, False) for u in self._held.values() if isinstance(u, int)]
        out += [Press(u, False) for u in sorted(self._target_mods)]
        self._held.clear()
        self._source_mods.clear()
        self._target_mods.clear()
        self._instead.clear()
        return out

    # -- modifiers ------------------------------------------------------------

    def _modifier(self, usage: int, down: bool) -> list[Out]:
        if down:
            self._source_mods.add(usage)
        else:
            self._source_mods.discard(usage)
            if not any(kind(u) == kind(usage) for u in self._source_mods):
                self._instead.pop(kind(usage), None)
        return self._hold(self._base(), asked=True)

    def _reconcile(self, mods: int) -> None:
        """Take the sender's word for what it holds. A modifier pressed before
        the pointer came here was never sent as a key."""
        if mods & ALTGR:
            mods |= ALT
        for usage in range(0xE0, 0xE4):
            bit = kind(usage)
            sides = {u for u in self._source_mods if kind(u) == bit}
            if mods & bit and not sides:
                self._source_mods.add(usage)
            elif not mods & bit:
                self._source_mods -= sides
                self._instead.pop(bit, None)

    def _map(self, bit: int) -> int:
        if bit in self._instead:
            return self._instead[bit]
        if self._pair == ("windows", "macos"):
            if bit == CTRL and not self._in_terminal():
                return GUI
            if bit == GUI:
                return CTRL
        if self._pair == ("macos", "windows") and bit == GUI:
            return CTRL
        return bit

    def _base(self) -> set[int]:
        out = set()
        for usage in self._source_mods:
            side = usage & 4
            if self._target == "windows" and self._pair and kind(usage) == ALT:
                side = 0  # a right Alt can be AltGr there
            out.add(0xE0 + side + _KINDS.index(self._map(kind(usage))))
        return out

    def _hold(self, want: set[int], asked: bool = False) -> list[Out]:
        """Change what is held here into ``want``. Presses go first: Windows
        opens a menu when Alt goes up with nothing pressed since it went
        down. When we let go of Alt or Win and the user did not (``asked``),
        a tap of Ctrl does that job."""
        have = self._target_mods
        down, up = sorted(want - have), sorted(have - want)
        out: list[Out] = [Press(u, True) for u in down]
        if (
            self._target == "windows"
            and not asked
            and not down
            and any(kind(u) in (ALT, GUI) for u in up)
        ):
            out += [Press(0xE0, True), Press(0xE0, False)] if 0xE0 not in have else []
        out += [Press(u, False) for u in up]
        self._target_mods = set(want)
        return out

    def _hold_bits(self, bits: int) -> list[Out]:
        """Hold exactly these modifiers, keeping the side of one already
        held."""
        want = {u for u in self._target_mods if kind(u) & bits}
        for usage in range(0xE0, 0xE4):
            if kind(usage) & bits and not any(kind(u) == kind(usage) for u in want):
                want.add(usage)
        return self._hold(want)

    # -- other keys -----------------------------------------------------------

    def _press(self, key: wire.Key) -> list[Out]:
        usage, mods = key.usage, key.mods
        if key.dead:  # the next key brings the finished character
            self._held[usage] = None
            return []
        if key.char and not mods & (CTRL | ALT | GUI):
            shift = bool(mods & SHIFT)
            if not mods & ALTGR and self._typed(usage, shift) == key.char:
                self._held[usage] = usage
                return [*self._hold_bits(SHIFT if shift else 0), Press(usage, True)]
            self._held[usage] = key.char
            return [*self._hold_bits(SHIFT if shift else 0), Text(key.char)]
        if self._pair == ("windows", "macos") and not key.char:
            usage = _PAD_MOVES.get(usage, usage)
        held = mods & (CTRL | SHIFT | ALT | GUI)
        found = self._shortcut(held, usage)
        if found is None:
            self._held[key.usage] = usage
            return [*self._hold(self._base()), Press(usage, True)]
        bits, usage = found
        if usage == NAMES["Tab"] and not held & CTRL:
            self._instead[held & ~SHIFT] = bits & ~SHIFT
            out = self._hold(self._base())
        else:
            out = self._hold_bits(bits)
        self._held[key.usage] = usage
        return [*out, Press(usage, True)]

    def _shortcut(self, mods: int, usage: int) -> tuple[int, int] | None:
        terminal = self._in_terminal()
        if self._pair == ("windows", "macos"):
            table = (
                _WINDOWS_TO_MAC_TERMINAL
                if terminal
                else _WINDOWS_TO_MAC | _WINDOWS_TO_MAC_TEXT
            )
        elif self._pair == ("macos", "windows"):
            table = _MAC_TO_WINDOWS_TERMINAL if terminal else _MAC_TO_WINDOWS
        else:
            return None
        if (mods, usage) in table:
            return table[mods, usage]
        if mods & SHIFT and (mods & ~SHIFT, usage) in table:
            bits, to = table[mods & ~SHIFT, usage]
            return bits | SHIFT, to
        return None
