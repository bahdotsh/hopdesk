"""Who has control. A state machine with no I/O of its own.

One device has control at a time. A claim is a number and an address, and the
greater pair wins, so two devices that take over at the same moment agree on
which of them did. Every input frame carries the number of the claim it
belongs to, and one from any other claim is ignored.

This device is ``idle`` (its input is its own), ``controlling`` another, or
``controlled`` by another.
"""

from __future__ import annotations

import logging
import time
from collections.abc import Callable
from typing import Protocol

from . import wire
from .keymap import Press, Translator
from .layout import Desk, Spot, nearest
from .platform.base import (
    Activity, Capture, Click, Event, Gate, Hotkey, Inject, KeyPress, Move, Wheel,
)  # fmt: skip

logger = logging.getLogger(__name__)

IDLE, CONTROLLING, CONTROLLED = "idle", "controlling", "controlled"

#: A bumped desk must not take control away: this many pixels, without a pause.
NUDGE = 12
NUDGE_PAUSE = 0.5


class Sender(Protocol):
    def up(self) -> list[str]: ...
    def reliable(self, peer: str, frame: wire.Frame) -> None: ...
    def latest(self, peer: str, key: int, frame: wire.Frame) -> None: ...


class Session:
    def __init__(
        self,
        me: str,
        desk: Desk,
        links: Sender,
        gate: Gate,
        capture: Capture,
        inject: Inject,
        translator: Callable[[str], Translator],
        *,
        blocked: Callable[[], str | None] = lambda: None,
        clock: Callable[[], float] = time.monotonic,
    ) -> None:
        self.me = me
        self.desk = desk
        self._links = links
        self._gate = gate
        self._capture = capture
        self._inject = inject
        self._translator = translator
        self._blocked = blocked
        self._clock = clock

        self.role = IDLE
        #: The device this one controls, or that controls it.
        self.peer: str | None = None
        #: The greatest claim seen: (number, owner).
        self.claim: tuple[int, str] = (0, "")
        #: Why control last ended or was refused, for the user.
        self.notice: str | None = None
        #: ``(from, to)`` when the pointer moves between devices.
        self.on_cross: Callable[[str, str], None] = lambda a, b: None
        self.on_change: Callable[[], None] = lambda: None

        # Controlling: where the pointer is there, where it started, and
        # where to put ours back.
        self._spot = Spot(me, 0, 0)
        self._origin = (0, 0)
        self._home = (0, 0)
        self._wheel = [0.0, 0.0]
        self._buttons: set[int] = set()
        # Controlled.
        self._keys: Translator | None = None
        self._pressed: set[int] = set()
        self._scrolled = (0, 0)
        self._early: dict[int, tuple[str, wire.Pointer]] = {}
        self._nudge = (0.0, 0.0)  # distance, when

        gate.on_hotkey = lambda: self._capture.ungrab(*self._home)

    # -- this device's own input ----------------------------------------------

    def on_local(self, event: Event) -> None:
        if isinstance(event, Hotkey):
            self.release("hotkey")
        elif self.role == CONTROLLING:
            self._forward(event)
        elif self.role == CONTROLLED:
            self._maybe_take_back(event)
        elif isinstance(event, Move):
            self._maybe_cross(event)

    def _maybe_cross(self, move: Move) -> None:
        unit = self.desk.scale(self.me)
        to = self.desk.step(
            Spot(self.me, move.x, move.y), move.dx / unit, move.dy / unit
        )
        if to.device == self.me or to.device not in self._links.up():
            return
        why = self._blocked()
        if why is not None:
            self._say(why)
            return
        here = nearest(self.desk.screens[self.me], move.x, move.y)
        self._home = here.clamp(move.x, move.y, inset=3)
        self._take(to)

    def _take(self, to: Spot) -> None:
        """Claim control and put the pointer on another device."""
        came_from = self._spot.device if self.role == CONTROLLING else self.me
        self.claim = (self.claim[0] + 1, self.me)
        self.role, self.peer = CONTROLLING, to.device
        self._spot = to
        self._origin = (round(to.x), round(to.y))
        self._wheel = [0.0, 0.0]
        self._buttons.clear()
        self._gate.watching = False
        self._capture.grab()
        self._gate.remote = True
        self._tell_all()
        self._links.reliable(to.device, wire.Enter(self.claim[0], *self._origin))
        self._say(None)
        self.on_cross(came_from, to.device)

    def _tell_all(self) -> None:
        for peer in self._links.up():
            self._links.reliable(peer, wire.Claim(*self.claim))

    def _totals(self) -> tuple[int, int, int]:
        return (
            self.claim[0],
            round((self._spot.x - self._origin[0]) * wire.SCALE),
            round((self._spot.y - self._origin[1]) * wire.SCALE),
        )

    def _forward(self, event: Event) -> None:
        peer = self.peer
        assert peer is not None
        if isinstance(event, Move):
            unit = self.desk.scale(self.me)
            to = self.desk.step(
                self._spot, event.dx / unit, event.dy / unit, stay=bool(self._buttons)
            )
            if to.device == peer:
                self._spot = to
                self._links.latest(peer, wire.LATEST_POINTER, wire.Pointer(*self._totals()))
            elif to.device == self.me:
                here = nearest(self.desk.screens[self.me], to.x, to.y)
                self._home = here.clamp(to.x, to.y)
                self.release(None)
            elif to.device in self._links.up():
                self._links.reliable(peer, wire.Leave(self.claim[0]))
                self._take(to)
        elif isinstance(event, Wheel):
            self._wheel[0] += event.dx
            self._wheel[1] += event.dy
            totals = wire.Scroll(self.claim[0], *(round(v) for v in self._wheel))
            self._links.latest(peer, wire.LATEST_SCROLL, totals)
        elif isinstance(event, Click):
            (self._buttons.add if event.down else self._buttons.discard)(event.button)
            self._links.reliable(
                peer, wire.Button(*self._totals(), event.button, event.down, event.mods)
            )
        elif isinstance(event, KeyPress):
            self._links.reliable(
                peer,
                wire.Key(
                    *self._totals(), event.usage, event.down, event.repeat, event.dead,
                    event.mods, event.char,
                ),
            )

    def release(self, reason: str | None) -> None:
        """Stop controlling another device: input is this device's again."""
        if self.role != CONTROLLING:
            return
        peer = self.peer
        assert peer is not None
        self._go_home(reason)
        self._links.reliable(peer, wire.Leave(self.claim[0]))
        self.on_cross(peer, self.me)

    def _go_home(self, reason: str | None) -> None:
        self._gate.remote = False
        self._capture.ungrab(*self._home)
        self.role, self.peer = IDLE, None
        self._buttons.clear()
        self._say(reason)

    def _maybe_take_back(self, event: Event) -> None:
        if isinstance(event, Move):
            far, when = self._nudge
            now = self._clock()
            far = (0 if now - when > NUDGE_PAUSE else far) + abs(event.dx) + abs(event.dy)
            self._nudge = (far, now)
            if far < NUDGE:
                return
        elif not isinstance(event, Activity):
            return
        self._let_go()
        self.claim = (self.claim[0] + 1, self.me)
        self._tell_all()

    # -- the other devices ----------------------------------------------------

    def on_up(self, peer: str) -> None:
        """A link opened. Its device learns the current claim from Hello."""

    def on_down(self, peer: str) -> None:
        if peer != self.peer:
            return
        if self.role == CONTROLLING:
            self._go_home("the connection was lost")
        elif self.role == CONTROLLED:
            self._let_go()

    def on_frame(self, peer: str, frame: wire.Frame) -> None:
        if isinstance(frame, wire.Hello):
            # A restarted device counts from zero; catch up with it, and it
            # with us, or its first claims would lose.
            if frame.session > self.claim[0]:
                self.claim = (frame.session, "")
        elif isinstance(frame, wire.Enter):
            self._on_enter(peer, frame)
        elif isinstance(frame, wire.Claim):
            self._on_claim((frame.session, frame.owner))
        elif isinstance(frame, wire.Pointer) and (
            self.role != CONTROLLED or frame.session > self.claim[0]
        ):
            self._early = {frame.session: (peer, frame)}  # it overtook Enter
        elif (
            self.role == CONTROLLED
            and peer == self.peer
            and getattr(frame, "session", None) == self.claim[0]
        ):
            self._apply(frame)

    def _on_enter(self, peer: str, enter: wire.Enter) -> None:
        claim = (enter.session, peer)
        if claim < self.claim:
            self._links.reliable(peer, wire.Claim(*self.claim))
            return
        self._on_claim(claim)
        self.role, self.peer = CONTROLLED, peer
        self._origin = (enter.x, enter.y)
        self._scrolled = (0, 0)
        self._nudge = (0.0, 0.0)
        self._keys = self._translator(peer)
        self._gate.watching = True
        self._point(0, 0)
        early = self._early.pop(enter.session, None)
        self._early.clear()
        if early is not None and early[0] == peer:
            self._point(early[1].x, early[1].y)
        self._say(None)

    def _on_claim(self, claim: tuple[int, str]) -> None:
        if claim <= self.claim:
            return
        self.claim = claim
        if self.role == CONTROLLING:
            peer = self.peer
            assert peer is not None
            self._go_home("another device took control")
            # Its session is over whichever claim it has heard of so far.
            self._links.reliable(peer, wire.Claim(*claim))
        elif self.role == CONTROLLED:
            old = self.peer
            self._let_go()
            if old is not None and old != claim[1]:
                self._links.reliable(old, wire.Claim(*claim))

    def _point(self, x: int, y: int) -> None:
        px = self._origin[0] + x / wire.SCALE
        py = self._origin[1] + y / wire.SCALE
        self._inject.move(*nearest(self.desk.screens[self.me], px, py).clamp(px, py))

    def _apply(self, frame: wire.Frame) -> None:
        assert self._keys is not None
        if isinstance(frame, wire.Pointer):
            self._point(frame.x, frame.y)
        elif isinstance(frame, wire.Scroll):
            dx, dy = frame.x - self._scrolled[0], frame.y - self._scrolled[1]
            self._scrolled = (frame.x, frame.y)
            if dx or dy:
                self._inject.scroll(dx, dy)
        elif isinstance(frame, wire.Button):
            self._point(frame.x, frame.y)
            if frame.down == (frame.button in self._pressed):
                return
            self._do(self._keys.pointer_mods(frame.mods))
            (self._pressed.add if frame.down else self._pressed.discard)(frame.button)
            self._inject.button(frame.button, frame.down)
        elif isinstance(frame, wire.Key):
            self._do(self._keys.key(frame))
        elif isinstance(frame, wire.Leave):
            peer = self.peer
            self._let_go()
            assert peer is not None
            self.on_cross(self.me, peer)

    def _do(self, outs: list) -> None:
        for out in outs:
            if isinstance(out, Press):
                self._inject.key(out.usage, out.down, out.repeat)
            else:
                self._inject.text(out.text)

    def _let_go(self) -> None:
        """Release every key and button another device holds here."""
        if self._keys is not None:
            self._do(self._keys.release_all())
        for button in sorted(self._pressed):
            self._inject.button(button, False)
        self._pressed.clear()
        self._keys = None
        self._gate.watching = False
        if self.role == CONTROLLED:
            self.role, self.peer = IDLE, None
        self.on_change()

    # -- the rest of the app --------------------------------------------------

    def set_desk(self, desk: Desk) -> None:
        """The screens or their places changed."""
        gone = self.role == CONTROLLING and self.peer not in desk.screens
        self.desk = desk
        if gone:
            self.release("that screen is gone")

    def check_blocked(self) -> None:
        why = self._blocked()
        if why is not None and self.role == CONTROLLING:
            self.release(why)

    def end(self) -> None:
        """Quit or sleep: nothing stays held, here or there."""
        if self.role == CONTROLLING:
            self.release(None)
        elif self.role == CONTROLLED:
            self._let_go()

    def _say(self, notice: str | None) -> None:
        self.notice = notice
        self.on_change()
