"""A computer made of variables, for tests and for `hopdesk run --virtual`.

It captures nothing. What other devices do to it is kept in memory and shown
on the settings page as a pretend screen.
"""

from __future__ import annotations

import threading
from typing import Any

from ..keymap import NAMES, is_modifier
from ..layout import Monitor

_PLAIN = {v: k.lower() for k, v in NAMES.items() if len(k) == 1} | {NAMES["Space"]: " "}
_SHIFTED = dict(zip("1234567890-=[]\\;'`,./", '!@#$%^&*()_+{}|:"~<>?'))
KEEP = 400


class FakeCapture:
    def __init__(self) -> None:
        self.grabbed = False
        self.at: tuple[int, int] | None = None

    def start(self) -> None: ...
    def stop(self) -> None: ...

    def grab(self) -> None:
        self.grabbed = True

    def ungrab(self, x: int, y: int) -> None:
        self.grabbed, self.at = False, (x, y)


class FakeInject:
    def __init__(self, layout: dict[tuple[int, bool], str] | None = None) -> None:
        self.layout = layout
        self.log: list[tuple] = []
        self.pointer = (0, 0)
        self.keys: set[int] = set()
        self.buttons: set[int] = set()
        self.scrolled = [0, 0]
        self.screen = ""
        self.app = ""

    def move(self, x: int, y: int) -> None:
        self.pointer = (x, y)
        self._note("move", x, y)

    def button(self, button: int, down: bool) -> None:
        (self.buttons.add if down else self.buttons.discard)(button)
        self._note("button", button, down)

    def scroll(self, dx: int, dy: int) -> None:
        self.scrolled[0] += dx
        self.scrolled[1] += dy
        self._note("scroll", dx, dy)

    def key(self, usage: int, down: bool, repeat: bool) -> None:
        (self.keys.add if down else self.keys.discard)(usage)
        self._note("key", usage, down)
        if not down:
            return
        held = {u & 3 for u in self.keys if is_modifier(u)}
        if usage == NAMES["Backspace"]:
            self.screen = self.screen[:-1]
        elif usage == NAMES["Enter"]:
            self._type("\n")
        elif not held - {1}:
            self._type(self.typed(usage, 1 in held))

    def text(self, text: str) -> None:
        self._note("text", text)
        self._type(text)

    def typed(self, usage: int, shift: bool) -> str:
        if self.layout is not None:
            return self.layout.get((usage, shift), "")
        char = _PLAIN.get(usage, "")
        return _SHIFTED.get(char, char.upper()) if shift else char

    def front_app(self) -> str:
        return self.app

    def _type(self, text: str) -> None:
        self.screen = (self.screen + text)[-KEEP:]

    def _note(self, *what: Any) -> None:
        self.log.append(what)
        del self.log[:-KEEP]


class FakeClipboard:
    def __init__(self) -> None:
        self.text: str | None = None
        self.secret = False
        self.count = 0

    def change(self) -> int:
        return self.count

    def read(self) -> str | None:
        return None if self.secret else self.text

    def write(self, text: str) -> None:
        self.copy(text)

    def copy(self, text: str, secret: bool = False) -> None:
        self.text, self.secret = text, secret
        self.count += 1


class FakePlatform:
    def __init__(self, os: str = "windows", monitors: tuple[Monitor, ...] | None = None) -> None:
        self.os = os
        self.capture = FakeCapture()
        self.inject = FakeInject()
        self.clipboard = FakeClipboard()
        self.screens = monitors or (Monitor(0, 0, 1920, 1080),)
        self.secure: str | None = None
        self._stop = threading.Event()

    def monitors(self) -> tuple[Monitor, ...]:
        return self.screens

    def permission(self) -> str | None:
        return None

    def ask_permission(self) -> None: ...

    def blocked(self) -> str | None:
        return self.secure

    def run(self, app: object) -> None:
        # In slices, so that Ctrl+C is seen on Windows too.
        while not self._stop.wait(0.5):
            pass

    def quit(self) -> None:
        self._stop.set()
