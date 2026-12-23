"""Links between two whole engines, over this computer's real address."""

from __future__ import annotations

import asyncio

import pytest
from conftest import Store, link, start_engine, until
from offline_protocol_sdk import RealtimeChannel
from offline_protocol_sdk.transport_manager import TransportError

from hopdesk import wire
from hopdesk.link import Links
from hopdesk.speedtest import SpeedTest


@pytest.fixture
async def links(pair, host):
    made = [Links(e) for e in pair]
    for engine, side in zip(pair, made):
        engine.on_devices = side.refresh
    yield made
    for side in made:
        await side.close()


async def test_linking_brings_a_link_up_and_frames_cross(pair, links) -> None:
    a, b = pair
    la, lb = links
    got: list = []
    lb.on_frame = lambda peer, frame: got.append((peer, frame))
    await link(a, b)
    await until(lambda: la.up() and lb.up())
    assert la.state(b.address) == "connected"
    la.reliable(b.address, wire.Leave(4))
    await until(lambda: got == [(a.address, wire.Leave(4))])


async def test_a_dropped_link_reports_down_once_and_comes_back(pair, links) -> None:
    a, b = pair
    la, lb = links
    down: list = []
    lb.on_down = lambda peer, reason: down.append(peer)
    await link(a, b)
    await until(lambda: la.up() and lb.up())
    la.end_all()
    await until(lambda: down == [a.address])
    await until(lambda: la.up() and lb.up())
    assert down == [a.address]


async def test_unlinking_ends_the_link(pair, links) -> None:
    a, b = pair
    la, lb = links
    await link(a, b)
    await until(lambda: la.up() and lb.up())
    a.unlink(b.address)
    await until(lambda: not la.up() and not lb.up())


async def test_an_offer_from_a_device_that_is_not_linked_is_declined(pair, links, host) -> None:
    a, b = pair
    await until(lambda: b.address in a.nearby())
    for _ in range(100):
        try:
            channel = await RealtimeChannel.open(a.manager, b.address, host)
            break
        except Exception:
            await asyncio.sleep(0.1)
    with pytest.raises(TransportError, match="declined"):
        await asyncio.wait_for(channel.wait_open(), 10)
    assert not links[1].up()


async def test_two_restarted_devices_reconnect_with_no_input(tmp_path, host) -> None:
    stores = Store(tmp_path / "a"), Store(tmp_path / "b")
    for run in range(2):
        a = await start_engine(stores[0], "a")
        b = await start_engine(stores[1], "b", [a])
        la, lb = Links(a), Links(b)
        a.on_devices, b.on_devices = la.refresh, lb.refresh
        if run == 0:
            await link(a, b)
        la.refresh(), lb.refresh()
        await until(lambda: la.up() and lb.up())
        for closing in (la, lb):
            await closing.close()
        await b.stop()
        await a.stop()


async def test_the_speed_test_counts_echoes(pair, links) -> None:
    a, b = pair
    la, lb = links
    tests = [SpeedTest(side) for side in links]
    la.on_frame, lb.on_frame = tests[0].on_ping, tests[1].on_ping
    await link(a, b)
    await until(lambda: la.up() and lb.up())
    report = await tests[0].run(b.address, 2)
    assert report.keys.echoed == report.keys.sent >= 18
    assert report.pointer.echoed > 200
    print(report)
