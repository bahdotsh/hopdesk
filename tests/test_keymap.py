"""Key cases per pair of systems and layouts."""

from __future__ import annotations

import pytest

from hopdesk.keymap import (
    MAC, NAMES, TO_MAC, TO_WINDOWS, WINDOWS, Press, Text, Translator, is_modifier,
)  # fmt: skip
from hopdesk.platform.fake import FakeInject
from hopdesk.wire import ALT, ALTGR, CTRL, GUI, SHIFT, Key

US = FakeInject().typed
_GERMAN = {"Y": "zZ", "Z": "yY", ";": "öÖ", "'": "äÄ", "[": "üÜ", "2": '2"', "-": "ß?", "7": "7/"}
_FRENCH = {"Q": "aA", "A": "qQ", "W": "zZ", "Z": "wW", "1": "&1", "2": "é2", ";": "mM"}


def layout(changes: dict[str, str]):
    table = {(NAMES[k], s): v[s] for k, v in changes.items() for s in (False, True)}
    return lambda usage, shift: table.get((usage, shift), US(usage, shift))


LAYOUTS = {"us": US, "german": layout(_GERMAN), "french": layout(_FRENCH)}
MODS = {"ctrl": (CTRL, "LCtrl"), "shift": (SHIFT, "LShift"), "alt": (ALT, "LAlt"), "cmd": (GUI, "LGui"), "win": (GUI, "LGui")}  # fmt: skip


class Typist:
    """Types on one layout and keeps what the other device holds."""

    def __init__(self, source, target, source_layout="us", target_layout="us", terminal=False, **kw):
        self.typed = LAYOUTS[source_layout]
        self.t = Translator(source, target, LAYOUTS[target_layout], lambda: terminal, **kw)
        self.mods = 0
        self.down: set[int] = set()
        self.texts = ""
        self.events: list[str] = []
        self.chords: list[str] = []
        self.name = {v: k for k, v in NAMES.items()}

    def _take(self, outs):
        for out in outs:
            if isinstance(out, Text):
                assert not any(is_modifier(u) and u & 3 != 1 for u in self.down)
                self.texts += out.text
                continue
            assert isinstance(out, Press)
            if not out.repeat:
                assert out.down != (out.usage in self.down), "pressed twice or never"
            (self.down.add if out.down else self.down.discard)(out.usage)
            self.events.append(("+" if out.down else "-") + self.name[out.usage])
            if out.down and not is_modifier(out.usage):
                held = sorted(self.name[u][1:].lower() for u in self.down if is_modifier(u))
                self.chords.append("+".join([*held, self.name[out.usage]]))

    def press(self, name, down=True, repeat=False, dead=False, char=None, altgr=False):
        usage = NAMES[name]
        if is_modifier(usage):
            bit = next(b for b, n in MODS.values() if n[1:] == name[1:])
            self.mods = self.mods | bit if down else self.mods & ~bit
        mods = self.mods | (ALTGR if altgr else 0)
        if char is None:
            char = "" if mods & (CTRL | ALT | GUI) else self.typed(usage, bool(mods & SHIFT))
        self._take(self.t.key(Key(1, 0, 0, usage, down, repeat, dead, mods, char if down else "")))

    def chord(self, text):
        """Press a shortcut and let it all go; return what arrived."""
        *mods, key = text.split("+")
        self.chords.clear()
        for m in mods:
            self.press(MODS[m][1])
        self.press(key)
        self.press(key, down=False)
        for m in reversed(mods):
            self.press(MODS[m][1], down=False)
        assert not self.down, f"still held after {text}"
        return self.chords[0] if self.chords else ""


@pytest.mark.parametrize(
    "sent, arrives",
    [
        ("ctrl+C", "gui+C"), ("ctrl+shift+T", "gui+shift+T"), ("ctrl+Y", "gui+shift+Z"),
        ("ctrl+Z", "gui+Z"), ("ctrl+Left", "alt+Left"), ("ctrl+shift+Right", "alt+shift+Right"),
        ("ctrl+Backspace", "alt+Backspace"), ("Home", "gui+Left"), ("shift+End", "gui+shift+Right"),
        ("ctrl+Home", "gui+Up"), ("alt+F4", "gui+Q"), ("ctrl+Tab", "ctrl+Tab"),
        ("ctrl+shift+Tab", "ctrl+shift+Tab"), ("alt+Tab", "gui+Tab"), ("win+C", "ctrl+C"),
        ("F5", "F5"), ("Enter", "Enter"), ("shift+Tab", "shift+Tab"),
    ],
)  # fmt: skip
def test_windows_shortcuts_on_a_mac(sent, arrives) -> None:
    assert Typist("windows", "macos").chord(sent) == arrives


@pytest.mark.parametrize(
    "sent, arrives",
    [
        ("cmd+C", "ctrl+C"), ("cmd+shift+T", "ctrl+shift+T"), ("cmd+shift+Z", "ctrl+Y"),
        ("cmd+Left", "Home"), ("cmd+shift+Left", "shift+Home"), ("cmd+Down", "ctrl+End"),
        ("alt+Left", "ctrl+Left"), ("alt+shift+Right", "ctrl+shift+Right"),
        ("alt+Backspace", "ctrl+Backspace"), ("cmd+Tab", "alt+Tab"), ("cmd+Q", "alt+F4"),
        ("cmd+Space", "LGui"), ("ctrl+C", "ctrl+C"), ("Home", "Home"),
    ],
)  # fmt: skip
def test_mac_shortcuts_on_windows(sent, arrives) -> None:
    typist = Typist("macos", "windows")
    got = typist.chord(sent)
    assert got == arrives or (arrives == "LGui" and "+LGui" in typist.events)


@pytest.mark.parametrize(
    "source, target, sent, arrives",
    [
        ("windows", "macos", "ctrl+C", "ctrl+C"),
        ("windows", "macos", "ctrl+shift+C", "gui+C"),
        ("windows", "macos", "ctrl+shift+V", "gui+V"),
        ("windows", "macos", "alt+Tab", "gui+Tab"),
        ("windows", "macos", "Home", "Home"),
        ("macos", "windows", "ctrl+C", "ctrl+C"),
        ("macos", "windows", "cmd+C", "ctrl+shift+C"),
        ("macos", "windows", "cmd+V", "ctrl+shift+V"),
    ],
)
def test_terminals_are_the_exception(source, target, sent, arrives) -> None:
    assert Typist(source, target, terminal=True).chord(sent) == arrives


@pytest.mark.parametrize("sent", ["ctrl+C", "alt+Tab", "win+Left", "Home"])
def test_nothing_changes_between_two_of_a_kind_or_when_turned_off(sent) -> None:
    same = sent.replace("win", "gui")
    assert Typist("windows", "windows").chord(sent) == same
    assert Typist("macos", "macos").chord(sent) == same
    assert Typist("windows", "macos", shortcuts=False).chord(sent) == same


@pytest.mark.parametrize("target", ["macos", "windows"])
@pytest.mark.parametrize("a", LAYOUTS)
@pytest.mark.parametrize("b", LAYOUTS)
def test_every_layout_pair_types_the_senders_character(a, b, target) -> None:
    source = "windows" if target == "macos" else "macos"
    typist = Typist(source, target, a, b)
    for name in [*"QAZWY12;-", "Space"]:
        for shift in (False, True):
            if shift:
                typist.press("LShift")
            before = len(typist.events), typist.texts
            typist.press(name)
            want = LAYOUTS[a](NAMES[name], shift)
            here = LAYOUTS[b](NAMES[name], shift)
            if here == want:  # the same key: games and held keys work
                assert typist.events[before[0] :] == [f"+{name}"]
            else:
                assert typist.texts == before[1] + want
            typist.press(name, down=False)
            if shift:
                typist.press("LShift", down=False)
    assert not typist.down


def test_a_dead_key_types_nothing_until_it_is_finished() -> None:
    typist = Typist("macos", "windows", "french", "us")
    typist.press("[", dead=True, char="")
    typist.press("[", down=False)
    typist.press("E", char="ê")
    typist.press("E", down=False)
    assert typist.texts == "ê" and typist.events == []


@pytest.mark.parametrize("source, target", [("windows", "macos"), ("macos", "windows")])
def test_altgr_types_its_character_with_no_alt_held(source, target) -> None:
    typist = Typist(source, target, "german", "us")
    typist.press("RAlt")
    typist.mods = 0
    typist.press("Q", char="@", altgr=True)
    assert typist.texts == "@"
    typist.press("Q", down=False)
    typist.press("RAlt", down=False)
    assert not typist.down


def test_letting_go_of_alt_for_text_does_not_open_a_windows_menu() -> None:
    typist = Typist("macos", "windows")
    typist.press("LAlt")
    typist.mods = 0
    typist.press("L", char="@", altgr=True)
    assert typist.events == ["+LAlt", "+LCtrl", "-LCtrl", "-LAlt"]


def test_the_app_switcher_stays_open_while_alt_is_held() -> None:
    typist = Typist("windows", "macos")
    typist.press("LAlt")
    for _ in range(2):
        typist.press("Tab")
        typist.press("Tab", down=False)
    typist.press("LShift")
    typist.press("Tab")
    typist.press("Tab", down=False)
    typist.press("LShift", down=False)
    assert typist.chords == ["gui+Tab", "gui+Tab", "gui+shift+Tab"]
    assert typist.events.count("+LGui") == 1 and "-LGui" not in typist.events
    typist.press("LAlt", down=False)
    assert not typist.down
    assert typist.chord("alt+C") == "alt+C"


def test_a_borrowed_modifier_goes_back_with_its_key() -> None:
    typist = Typist("windows", "macos")
    typist.press("Home")
    assert len(typist.down) == 2
    typist.press("Home", down=False)
    assert not typist.down


def test_word_moves_do_not_leave_a_lone_alt_on_windows() -> None:
    typist = Typist("macos", "windows")
    typist.chord("alt+Left")
    assert typist.events == ["+LAlt", "+LCtrl", "-LAlt", "+Left", "-Left", "-LCtrl"]


def test_caps_lock_on_the_sender_types_capitals() -> None:
    typist = Typist("macos", "windows")
    typist.press("A", char="A")
    assert typist.texts == "A"


def test_a_repeat_repeats_what_the_press_did() -> None:
    typist = Typist("windows", "macos", "german", "us")
    typist.press("Backspace")
    typist.press("Backspace", repeat=True)
    typist.press("Y")
    typist.press("Y", repeat=True)
    assert typist.events == ["+Backspace", "+Backspace"] and typist.texts == "zz"


def test_a_shift_held_since_before_the_pointer_came_counts() -> None:
    typist = Typist("macos", "windows")
    typist.mods = SHIFT
    typist.press("Left")
    assert typist.chords == ["shift+Left"]
    typist.press("Left", down=False)
    typist.mods = 0
    typist.press("Left")
    assert typist.chords[-1] == "Left"


def test_release_all_leaves_nothing_held() -> None:
    typist = Typist("windows", "macos")
    for name in ("LShift", "LCtrl", "X", "Left"):
        typist.press(name)
    assert typist.down
    typist._take(typist.t.release_all())
    assert not typist.down and typist.t.release_all() == []


def test_the_number_pad_without_num_lock_moves_on_a_mac() -> None:
    typist = Typist("windows", "macos")
    typist.press("KP8", char="")
    assert typist.chords == ["Up"]


def test_the_key_tables_agree() -> None:
    assert len(TO_MAC) == len(MAC) and len(TO_WINDOWS) == len(WINDOWS)
    common = {NAMES[n] for n in [*"ABCXYZ0189-=[];',./`\\", "Enter", "Tab", "Left", "F12", "RAlt"]}
    assert common <= TO_MAC.keys() and common <= TO_WINDOWS.keys()
