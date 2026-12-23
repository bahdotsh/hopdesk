from __future__ import annotations

import pytest

from hopdesk.layout import Desk, Monitor, Spot, nearest

MAC = (Monitor(0, 0, 1500, 1000),)
PC = (Monitor(0, 0, 3840, 2160, 2.0),)  # looks 1920 by 1080


def desk(**places) -> Desk:
    return Desk({"mac": MAC, "pc": PC}, {"mac": (0, 0), **places})


def test_a_new_device_goes_on_the_right() -> None:
    assert desk().places["pc"] == (1500, 0)


@pytest.mark.parametrize(
    "place, start, push, device",
    [
        ((1500, 0), (1499, 500), (5, 0), "pc"),
        ((-1920, 0), (0, 500), (-5, 0), "pc"),
        ((0, -1080), (700, 0), (0, -5), "pc"),
        ((0, 1000), (700, 999), (0, 5), "pc"),
        ((1500, 0), (0, 500), (-5, 0), "mac"),  # nothing on that side
        ((1500, 600), (1499, 500), (5, 0), "mac"),  # it starts lower down
        ((1503, 0), (1499, 500), (5, 0), "pc"),  # dragged not quite against
        ((1600, 0), (1499, 500), (5, 0), "mac"),  # a real gap
    ],
)
def test_it_crosses_only_where_screens_touch(place, start, push, device) -> None:
    assert desk(pc=place).step(Spot("mac", *start), *push).device == device


def test_it_lands_at_the_same_height_and_in_the_other_devices_pixels() -> None:
    spot = desk().step(Spot("mac", 1499, 500), 11, 0)
    assert spot.device == "pc"
    assert spot.x == pytest.approx(20, abs=2.5) and spot.y == pytest.approx(1000)


def test_there_and_back_is_where_it_started() -> None:
    d = desk()
    spot = d.step(d.step(Spot("mac", 1490, 321), 60, 7), -60, -7)
    assert spot.device == "mac"
    assert (spot.x, spot.y) == pytest.approx((1490, 321), abs=1.1)  # an edge costs a pixel


def test_it_slides_along_an_edge() -> None:
    spot = desk().step(Spot("mac", 5, 500), -50, 40)
    assert (spot.device, spot.x, round(spot.y)) == ("mac", 0, 540)


def test_a_drag_stays_on_its_device() -> None:
    spot = desk().step(Spot("mac", 1499, 500), 200, 0, stay=True)
    assert spot.device == "mac" and round(spot.x) == 1499


def test_a_flick_goes_through_a_whole_screen() -> None:
    three = Desk(
        {"a": MAC, "b": (Monitor(0, 0, 100, 1000),), "c": MAC},
        {"a": (0, 0), "b": (1500, 0), "c": (1600, 0)},
    )
    assert three.step(Spot("a", 1490, 10), 300, 0).device == "c"


def test_several_monitors_of_one_device() -> None:
    two = (Monitor(0, 0, 1500, 1000), Monitor(-1000, 200, 1000, 800))
    d = Desk({"mac": two, "pc": PC}, {"mac": (0, 0), "pc": (-1920, 0)})
    inner = d.step(Spot("mac", 2, 500), -10, 0)
    assert inner.device == "mac" and inner.x == pytest.approx(-8, abs=1)
    assert d.step(Spot("mac", -999, 500), -10, 0).device == "pc"
    # Left of the main monitor there is nothing above y=200 on this device.
    top = d.step(Spot("mac", 2, 50), -10, 0)
    assert (top.device, top.x) == ("mac", 0)


def test_nothing_ever_lands_outside_a_monitor() -> None:
    import random

    rng = random.Random(4)
    two = (Monitor(0, 0, 1500, 1000), Monitor(-1000, 200, 1000, 800))
    d = Desk({"mac": two, "pc": PC, "x": MAC}, {"mac": (0, 0), "pc": (2500, 30), "x": (400, -1000)})
    spot = Spot("mac", 10, 10)
    seen = set()
    for _ in range(20_000):
        spot = d.step(spot, rng.uniform(-900, 900), rng.uniform(-900, 900))
        m = nearest(d.screens[spot.device], spot.x, spot.y)
        assert m.distance(spot.x, spot.y) < 1.01
        seen.add(spot.device)
    assert seen == {"mac", "pc", "x"}
