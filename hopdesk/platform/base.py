"""What a computer has to provide, and the gate its input goes through."""

from __future__ import annotations

import threading
from collections import deque
from collections.abc import Callable
from dataclasses import dataclass
from typing import Protocol

from ..keymap import CAPS_LOCK, ESCAPE
from ..layout import Monitor, nearest
from ..wire import ALT, ALTGR, CTRL, SHIFT

HOTKEY = "Ctrl+Alt+Shift+Esc"
_HOTKEY_MODS = CTRL | SHIFT


@dataclass(frozen=True)
class Move:
    x: float  # where the pointer is, in this device's pixels
    y: float
    dx: float  # how far it was pushed, which an edge does not stop
    dy: float


@dataclass(frozen=True)
class Click:
    button: int
    down: bool
    mods: int


@dataclass(frozen=True)
class Wheel:
    dx: float  # 120 to a notch
    dy: float


@dataclass(frozen=True)
class KeyPress:
    usage: int
    down: bool
    repeat: bool
    dead: bool
    mods: int
    char: str

    def __repr__(self) -> str:  # never let a keystroke reach a log
        return "KeyPress(...)"


@dataclass(frozen=True)
class Activity:
    """Someone used this device's own keyboard or mouse button. Says nothing
    about which key."""


@dataclass(frozen=True)
class Hotkey:
    """The return hotkey. Input is already local again."""


Event = Move | Click | Wheel | KeyPress | Activity | Hotkey


class Capture(Protocol):
    """Hooks this device's keyboard and mouse. It runs on its own thread and
    asks the gate about each event."""

    def start(self) -> None: ...
    def stop(self) -> None: ...

    def grab(self) -> None:
        """Hold the pointer still and hide it. Safe to call from any thread."""

    def ungrab(self, x: int, y: int) -> None:
        """Show the pointer again, here. Safe to call from any thread."""


class Inject(Protocol):
    """Acts as this device's keyboard and mouse. Everything it sends is marked
    so that Capture ignores it."""

    def move(self, x: int, y: int) -> None: ...
    def button(self, button: int, down: bool) -> None: ...
    def scroll(self, dx: int, dy: int) -> None: ...
    def key(self, usage: int, down: bool, repeat: bool) -> None: ...
    def text(self, text: str) -> None: ...

    def typed(self, usage: int, shift: bool) -> str:
        """What this key types on the layout in use, or an empty string."""

    def front_app(self) -> str: ...


class Clipboard(Protocol):
    def change(self) -> int:
        """A number that changes whenever the clipboard does."""

    def read(self) -> str | None:
        """Its text, or None when it holds none or it is marked secret."""

    def write(self, text: str) -> None: ...


class Platform(Protocol):
    os: str
    capture: Capture
    inject: Inject
    clipboard: Clipboard

    def monitors(self) -> tuple[Monitor, ...]: ...

    def permission(self) -> str | None:
        """What the user must allow first, or None."""

    def ask_permission(self) -> None: ...

    def blocked(self) -> str | None:
        """Why input must not leave this device right now, or None."""

    def run(self, app: object) -> None:
        """Run the main thread until :meth:`quit`."""

    def quit(self) -> None: ...


class Gate:
    """Decides, inside the hook, whether an event stays on this device.

    A hook that answers slowly is disabled by the system, so this only looks
    at its own state, queues and returns. The return hotkey is handled here,
    so it works however stuck the rest of the app is.

    A release goes where its press went: a key pressed here and let go while
    the pointer is away is released here too, and one pressed away never
    reaches this device.
    """

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._queue: deque[Event] = deque()
        self._scheduled = False
        self._away: set[int] = set()  # keys and ~buttons pressed while remote
        self._here: set[int] = set()  # buttons held on this device
        #: Input is going to another device.
        self.remote = False
        #: Another device controls this one, so any local use matters.
        self.watching = False
        self.monitors: tuple[Monitor, ...] = ()
        #: Schedule a call of :meth:`drain` on the app's loop.
        self.wake: Callable[[], None] = lambda: None
        #: Give the pointer back at once. Called on the hook's thread.
        self.on_hotkey: Callable[[], None] = lambda: None

    def drain(self) -> list[Event]:
        with self._lock:
            out = list(self._queue)
            self._queue.clear()
            self._scheduled = False
        return out

    def held_away(self) -> list[int]:
        """Keys, and buttons as ``~button``, pressed while remote and not yet
        released."""
        return list(self._away)

    def _put(self, event: Event) -> None:
        with self._lock:
            last = self._queue[-1] if self._queue else None
            if isinstance(event, Move) and isinstance(last, Move):
                event = Move(event.x, event.y, last.dx + event.dx, last.dy + event.dy)
                self._queue[-1] = event
            elif isinstance(event, Wheel) and isinstance(last, Wheel):
                self._queue[-1] = Wheel(last.dx + event.dx, last.dy + event.dy)
            elif not (isinstance(event, Activity) and isinstance(last, Activity)):
                self._queue.append(event)
            if self._scheduled:
                return
            self._scheduled = True
        self.wake()

    # Each returns whether to keep the event from this device.

    def move(self, x: float, y: float, dx: float, dy: float) -> bool:
        if self.remote or self.watching or (not self._here and self._at_edge(x, y, dx, dy)):
            self._put(Move(x, y, dx, dy))
        return self.remote

    def _at_edge(self, x: float, y: float, dx: float, dy: float) -> bool:
        if not self.monitors:
            return False
        m = nearest(self.monitors, x, y)
        return (
            (dx < 0 and x < m.x + 1.5)
            or (dx > 0 and x >= m.x + m.w - 1.5)
            or (dy < 0 and y < m.y + 1.5)
            or (dy > 0 and y >= m.y + m.h - 1.5)
        )

    def button(self, button: int, down: bool, mods: int) -> bool:
        if down:
            if self.remote:
                self._away.add(~button)
                self._put(Click(button, True, mods))
                return True
            self._here.add(button)
            if self.watching:
                self._put(Activity())
            return False
        away = ~button in self._away
        self._away.discard(~button)
        self._here.discard(button)
        if self.remote:
            self._put(Click(button, False, mods))
        return away

    def wheel(self, dx: float, dy: float) -> bool:
        if self.remote:
            self._put(Wheel(dx, dy))
        elif self.watching:
            self._put(Activity())
        return self.remote

    def key(self, key: KeyPress) -> bool:
        usage = key.usage
        if usage == CAPS_LOCK:  # each keyboard keeps its own
            return False
        if not key.down:
            away = usage in self._away
            self._away.discard(usage)
            if self.remote:
                self._put(key)
            return away
        if (
            self.remote
            and usage == ESCAPE
            and key.mods & _HOTKEY_MODS == _HOTKEY_MODS
            and key.mods & (ALT | ALTGR)
        ):
            self._away.add(usage)
            self.remote = False
            self.on_hotkey()
            self._put(Hotkey())
            return True
        if key.repeat:
            if usage in self._away:
                if self.remote:
                    self._put(key)
                return True
            return self.remote  # held since before the pointer left
        if self.remote:
            self._away.add(usage)
            self._put(key)
            return True
        self._away.discard(usage)
        if self.watching:
            self._put(Activity())
        return False
