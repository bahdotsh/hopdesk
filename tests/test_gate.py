from __future__ import annotations

from hopdesk.keymap import NAMES
from hopdesk.layout import Monitor
from hopdesk.platform.base import Activity, Click, Gate, Hotkey, KeyPress, Move
from hopdesk.wire import ALT, CTRL, SHIFT


def key(name, down=True, repeat=False, mods=0):
    return KeyPress(NAMES[name], down, repeat, False, mods, "")


def gate(**state) -> Gate:
    g = Gate()
    g.monitors = (Monitor(0, 0, 100, 100),)
    for name, value in state.items():
        setattr(g, name, value)
    return g


def test_local_typing_is_never_even_queued() -> None:
    g = gate()
    assert not g.key(key("A")) and not g.key(key("A", down=False))
    assert not g.button(1, True, 0) and not g.move(50, 50, 3, 3)
    assert g.drain() == []


def test_a_controlled_device_learns_of_activity_but_not_of_the_key() -> None:
    g = gate(watching=True)
    assert not g.key(key("A"))
    assert g.drain() == [Activity()]


def test_only_a_push_at_an_edge_is_reported() -> None:
    g = gate()
    g.move(99.9, 50, -3, 0)
    assert g.drain() == []
    g.move(99.9, 50, 3, 0)
    assert g.drain() == [Move(99.9, 50, 3, 0)]
    g.button(1, True, 0)  # a drag against the edge stays
    g.move(99.9, 50, 3, 0)
    assert g.drain() == []


def test_a_release_goes_where_its_press_went() -> None:
    g = gate()
    assert not g.key(key("LShift"))  # pressed here
    g.remote = True
    assert g.key(key("LShift", repeat=True))
    assert g.key(key("B"))  # pressed there
    assert not g.key(key("LShift", down=False))  # let go here, and there too
    g.remote = False
    assert g.key(key("B", repeat=True))  # must not start typing here
    assert g.key(key("B", down=False))
    names = [(e.usage, e.down) for e in g.drain()]
    assert names == [(NAMES["B"], True), (NAMES["LShift"], False)]


def test_the_hotkey_gives_input_back_before_anything_else_runs() -> None:
    g = gate(remote=True)
    calls = []
    g.on_hotkey = lambda: calls.append(g.remote)
    assert g.key(key("Esc", mods=CTRL | ALT | SHIFT))
    assert calls == [False] and not g.remote
    assert g.drain() == [Hotkey()]
    assert not g.key(key("A"))
    assert g.key(key("Esc", down=False))


def test_moves_pile_up_into_one_but_never_past_a_click() -> None:
    g = gate(remote=True)
    wakes = []
    g.wake = lambda: wakes.append(1)
    g.move(5, 5, 1, 0), g.move(5, 5, 2, 0)
    g.button(1, True, 0)
    g.move(5, 5, 4, 0)
    assert g.drain() == [Move(5, 5, 3, 0), Click(1, True, 0), Move(5, 5, 4, 0)]
    assert wakes == [1]


def test_caps_lock_stays_with_its_keyboard() -> None:
    g = gate(remote=True)
    assert not g.key(key("CapsLock")) and g.drain() == []
