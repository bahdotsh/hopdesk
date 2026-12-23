"""Two whole engines on this computer: real sessions, sockets and links."""

from __future__ import annotations

import asyncio

from conftest import link, until
from offline_protocol_sdk import RealtimeChannel
from offline_protocol_sdk.offline_protocol import ProtocolError


async def test_two_engines_link_and_open_a_channel(pair, host) -> None:
    a, b = pair
    offers: asyncio.Queue = asyncio.Queue()
    b.on_offer = lambda peer, link_id: offers.put_nowait((peer, link_id))
    assert not b.is_linked(a.address)
    await link(a, b)

    for _ in range(100):  # linked can come before the session is confirmed
        try:
            here = await RealtimeChannel.open(a.manager, b.address, host)
            break
        except ProtocolError:
            await asyncio.sleep(0.1)
    peer, link_id = await asyncio.wait_for(offers.get(), 10)
    assert peer == a.address
    there = await RealtimeChannel.accept(b.manager, link_id, host)
    got: list[bytes] = []
    there.on_reliable = got.append
    await asyncio.wait_for(asyncio.gather(here.wait_open(), there.wait_open()), 10)
    here.send_reliable(b"key")
    await until(lambda: got == [b"key"])
    here.close()


async def test_messages_come_only_from_linked_devices(pair) -> None:
    a, b = pair
    got: list = []
    b.on_message = lambda sender, body: got.append((sender, body["n"]))
    await until(lambda: b.address in a.nearby())

    async def send(n: int) -> None:
        for _ in range(100):
            try:
                return a.send(b.address, {"n": n})
            except Exception:
                await asyncio.sleep(0.1)
        raise AssertionError("never sent")

    await send(1)
    await asyncio.sleep(0.5)
    assert got == []
    await link(a, b)
    await send(2)
    await until(lambda: got == [(a.address, 2)])


async def test_unlinking_removes_the_device_on_both_sides(pair) -> None:
    a, b = pair
    await link(a, b)
    a.unlink(b.address)
    await until(lambda: not a.is_linked(b.address) and not b.is_linked(a.address))
