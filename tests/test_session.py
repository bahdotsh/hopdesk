"""Several devices in one process, joined by a pretend network."""

from __future__ import annotations

import random

import pytest

from hopdesk import wire
from hopdesk.keymap import NAMES, Translator
from hopdesk.layout import Desk, Monitor
from hopdesk.platform.base import Activity, Gate, KeyPress, Move
from hopdesk.platform.fake import FakeCapture, FakeInject
from hopdesk.session import CONTROLLED, CONTROLLING, IDLE, Session

SIZE = Monitor(0, 0, 1000, 1000)


class Net:
    """Reliable frames keep their order; latest values may be lost."""

    def __init__(self, *names: str) -> None:
        self.wires: dict[tuple[str, str], list[bytes]] = {}
        self.values: dict[tuple[str, str, int], bytes] = {}
        self.cut: set[frozenset] = set()
        self.names = names
        screens = {n: (SIZE,) for n in names}
        places = {n: (i * 1000, 0) for i, n in enumerate(names)}
        self.d = {n: Device(self, n, Desk(screens, places)) for n in names}

    def deliver(self, a: str, b: str) -> None:
        for data in self.wires.pop((a, b), []):
            self.d[b].session.on_frame(a, wire.decode(data))
        for key in [k for k in self.values if k[:2] == (a, b)]:
            self.d[b].session.on_frame(a, wire.decode(self.values.pop(key)))

    def settle(self) -> None:
        while self.wires or self.values:
            for a, b in {k[:2] for k in [*self.wires, *self.values]}:
                self.deliver(a, b)

    def disconnect(self, a: str, b: str) -> None:
        self.cut.add(frozenset((a, b)))
        for key in [k for k in self.wires if set(k) == {a, b}]:
            del self.wires[key]
        for key in [k for k in self.values if set(k[:2]) == {a, b}]:
            del self.values[key]
        self.d[a].session.on_down(b)
        self.d[b].session.on_down(a)


class Device:
    def __init__(self, net: Net, name: str, desk: Desk) -> None:
        self.net, self.name = net, name
        self.gate, self.capture, self.inject = Gate(), FakeCapture(), FakeInject()
        self.gate.monitors = (SIZE,)
        self.now = 0.0
        self.why: str | None = None
        self.crossed: list = []
        self.session = Session(
            name, desk, self, self.gate, self.capture, self.inject,
            lambda peer: Translator("macos", "macos", self.inject.typed),
            blocked=lambda: self.why, clock=lambda: self.now,
        )  # fmt: skip
        self.session.on_cross = lambda a, b: self.crossed.append((a, b))

    def up(self):
        return [n for n in self.net.names if n != self.name and frozenset((n, self.name)) not in self.net.cut]

    def reliable(self, peer, frame):
        if peer in self.up():
            self.net.wires.setdefault((self.name, peer), []).append(wire.encode(frame))

    def latest(self, peer, key, frame):
        if peer in self.up():
            self.net.values[self.name, peer, key] = wire.encode(frame)

    # the person at this device
    def push(self, x, y, dx, dy):
        self.gate.move(x, y, dx, dy)
        self._drain()

    def key(self, name, down=True, mods=0):
        kept = self.gate.key(KeyPress(NAMES[name], down, False, False, mods, ""))
        self._drain()
        return kept

    def button(self, n, down=True, mods=0):
        self.gate.button(n, down, mods)
        self._drain()

    def _drain(self):
        for event in self.gate.drain():
            self.session.on_local(event)

    @property
    def role(self):
        return self.session.role

    @property
    def held(self):
        return self.inject.keys | {~b for b in self.inject.buttons}


@pytest.fixture
def net() -> Net:
    return Net("a", "b", "c")


def cross(net: Net) -> None:
    net.d["a"].push(999, 400, 11, 0)
    net.settle()
    assert (net.d["a"].role, net.d["b"].role) == (CONTROLLING, CONTROLLED)


def test_crossing_an_edge_and_coming_back(net) -> None:
    a, b = net.d["a"], net.d["b"]
    cross(net)
    assert a.capture.grabbed and a.gate.remote
    assert b.inject.pointer == (10, 400)
    a.push(999, 400, 100, 50)
    net.settle()
    assert b.inject.pointer == (110, 450)
    a.push(999, 400, -200, 0)
    net.settle()
    assert a.role == b.role == IDLE
    assert not a.capture.grabbed and a.capture.at == (909, 450)
    assert a.crossed == [("a", "b"), ("b", "a")] and b.crossed == [("b", "a")]


def test_on_to_a_third_device(net) -> None:
    a, b, c = net.d.values()
    cross(net)
    a.key("X")
    a.push(999, 400, 1500, 0)
    net.settle()
    assert (b.role, c.role) == (IDLE, CONTROLLED) and not b.held
    assert a.session.peer == "c"


def test_a_lost_move_is_repaired_and_a_click_lands_in_the_right_place(net) -> None:
    a, b = net.d["a"], net.d["b"]
    cross(net)
    a.push(999, 400, 100, 0)
    net.values.clear()  # lost
    a.push(999, 400, 30, 5)
    net.values.clear()
    a.button(1)
    net.settle()
    assert b.inject.log[-2:] == [("move", 140, 405), ("button", 1, True)]


def test_a_move_that_overtakes_enter_is_kept(net) -> None:
    a, b = net.d["a"], net.d["b"]
    a.push(999, 400, 11, 0)
    a.push(999, 400, 50, 0)
    key = ("a", "b", wire.LATEST_POINTER)
    b.session.on_frame("a", wire.decode(net.values.pop(key)))
    assert b.role == IDLE
    net.settle()
    assert b.inject.pointer == (60, 400)


def test_a_drag_does_not_leave_the_device(net) -> None:
    a, b = net.d["a"], net.d["b"]
    cross(net)
    a.button(1)
    a.push(999, 400, -500, 0)
    net.settle()
    assert b.role == CONTROLLED and b.inject.pointer[0] == 0
    a.button(1, down=False)
    a.push(999, 400, -5, 0)
    net.settle()
    assert b.role == IDLE


@pytest.mark.parametrize("ending", ["cut", "hotkey", "home", "takeover", "end", "third"])
def test_nothing_stays_held_however_it_ends(net, ending) -> None:
    a, b, c = net.d.values()
    cross(net)
    a.key("LShift", mods=wire.SHIFT)
    a.key("W", mods=wire.SHIFT)
    a.button(1, mods=wire.SHIFT)
    net.settle()
    assert len(b.held) == 3
    if ending == "cut":
        net.disconnect("a", "b")
    elif ending == "hotkey":
        a.key("Esc", mods=wire.CTRL | wire.ALT | wire.SHIFT)
    elif ending == "home":
        a.button(1, down=False)
        a.push(999, 400, -500, 0)
    elif ending == "takeover":
        b.key("Q")
    elif ending == "third":
        c.push(0, 400, -20, 0)
    else:
        a.session.end()
    net.settle()
    assert not b.held
    assert not a.capture.grabbed and not a.gate.remote and a.role == IDLE
    assert b.role == (CONTROLLED if ending == "third" else IDLE)


def test_a_nudge_is_not_a_takeover_but_a_real_move_is(net) -> None:
    a, b = net.d["a"], net.d["b"]
    cross(net)
    for _ in range(5):
        b.now += 1
        b.push(10, 400, 5, 0)
    assert b.role == CONTROLLED
    for _ in range(3):
        b.push(10, 400, 5, 0)
    net.settle()
    assert a.role == b.role == IDLE
    a.push(999, 400, 11, 0)  # and control can be taken again
    net.settle()
    assert b.role == CONTROLLED


@pytest.mark.parametrize("seed", range(30))
def test_two_takeovers_at_once_settle_on_one_winner(seed) -> None:
    net = Net("a", "b", "c")
    a, b, c = net.d.values()
    rng = random.Random(seed)
    a.push(999, 400, 11, 0)
    b.push(0, 400, -11, 0)
    if seed % 2:
        c.push(0, 400, -11, 0)
    while net.wires or net.values:  # any order between devices
        net.deliver(*rng.choice(sorted({k[:2] for k in [*net.wires, *net.values]})))
    roles = sorted(d.role for d in net.d.values())
    assert roles.count(CONTROLLING) <= 1 and roles.count(CONTROLLED) <= 1
    winner = [d for d in net.d.values() if d.role == CONTROLLING]
    assert winner == [c if seed % 2 else b]
    assert net.d[winner[0].session.peer].session.peer == winner[0].name
    assert len({d.session.claim for d in net.d.values()}) == 1


def test_input_from_an_old_session_or_a_bystander_is_ignored(net) -> None:
    a, b = net.d["a"], net.d["b"]
    cross(net)
    number = a.session.claim[0]
    before = list(b.inject.log)
    press = wire.Key(number - 1, 0, 0, 4, True, False, False, 0, "a")
    b.session.on_frame("a", press)
    b.session.on_frame("c", wire.Key(number, 0, 0, 4, True, False, False, 0, "a"))
    b.session.on_frame("c", wire.Pointer(number, 5000, 0))
    assert b.inject.log == before
    a.session.on_frame("b", wire.Key(number, 0, 0, 4, True, False, False, 0, "a"))
    assert a.inject.log == []


def test_a_restarted_device_can_take_control_again() -> None:
    net = Net("a", "b")
    a, b = net.d["a"], net.d["b"]
    b.session.claim = (40, "b")
    a.session.on_frame("b", wire.Hello("macos", "b", 40, ((0, 0, 1000, 1000, 1),)))
    cross(net)


def test_no_crossing_to_a_device_that_is_not_connected(net) -> None:
    net.disconnect("a", "b")
    net.d["a"].push(999, 400, 11, 0)
    assert net.d["a"].role == IDLE and not net.d["a"].capture.grabbed


def test_a_password_field_keeps_input_here_and_says_why(net) -> None:
    a, b = net.d["a"], net.d["b"]
    a.why = "secure input is on"
    a.push(999, 400, 11, 0)
    assert a.role == IDLE and a.session.notice == a.why
    a.why = None
    cross(net)
    assert a.session.notice is None
    a.why = "secure input is on"
    a.session.check_blocked()
    net.settle()
    assert a.role == b.role == IDLE and a.session.notice == a.why


def test_random_use_never_leaves_a_key_held_or_two_in_control() -> None:
    for seed in range(60):
        rng = random.Random(seed)
        net = Net("a", "b", "c")
        for _ in range(150):
            d = net.d[rng.choice("abc")]
            act = rng.random()
            if act < 0.5:
                side = rng.choice((0, 999))
                d.push(side, 500, rng.uniform(-400, 400), rng.uniform(-50, 50))
            elif act < 0.7:
                d.key(rng.choice(("A", "LShift", "Left")), down=rng.random() < 0.6)
            elif act < 0.8:
                d.button(1, down=rng.random() < 0.5)
            elif net.wires or net.values:
                net.deliver(*rng.choice(sorted({k[:2] for k in [*net.wires, *net.values]})))
        net.settle()
        roles = [d.role for d in net.d.values()]
        assert roles.count(CONTROLLING) <= 1, seed
        for d in net.d.values():
            assert d.capture.grabbed == d.gate.remote == (d.role == CONTROLLING), seed
            assert d.gate.watching == (d.role == CONTROLLED), seed
            if d.role != CONTROLLED:
                assert not d.held, seed
            else:
                assert net.d[d.session.peer].session.peer == d.name, seed
        for d in net.d.values():
            d.session.end()
        net.settle()
        assert all(not d.held and d.role == IDLE for d in net.d.values()), seed
