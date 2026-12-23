"""Two whole apps on this computer with pretend keyboards and screens: a Mac
and a Windows PC, joined by the real SDK over real sockets."""

from __future__ import annotations

import asyncio
import sys
from pathlib import Path

import aiohttp
import pytest
from conftest import Store, until

from hopdesk import wire
from hopdesk.app import App
from hopdesk.keymap import NAMES
from hopdesk.layout import Monitor
from hopdesk.platform.base import KeyPress
from hopdesk.platform.fake import FakePlatform
from hopdesk.session import CONTROLLED, CONTROLLING, IDLE
from hopdesk.web import Web


def make_app(root: Path, os: str, peers: list[App] = ()) -> App:
    screens = {"macos": (Monitor(0, 0, 1500, 1000),), "windows": (Monitor(0, 0, 3840, 2160, 2.0),)}
    store = Store(root)
    return App(
        lambda gate: FakePlatform(os, screens[os]), root, store.key, profile=os, name=os,
        lan=False, listen_host="127.0.0.1",
        peers=[f"127.0.0.1:{p.engine.manager.peer_stream.listen_port}" for p in peers],
    )  # fmt: skip


@pytest.fixture
async def desk(tmp_path, host):
    mac = make_app(tmp_path / "mac", "macos")
    await mac.start()
    pc = make_app(tmp_path / "pc", "windows", [mac])
    await pc.start()
    await until(lambda: pc.engine.address in mac.engine.nearby())
    pc.use_code(mac.new_code())
    await until(lambda: mac.hellos and pc.hellos)
    await until(lambda: len(mac.session.desk.screens) == len(pc.session.desk.screens) == 2)
    # The Mac on the left, whichever of them did the placing.
    mac.set_places({mac.engine.address: (0, 0), pc.engine.address: (1500, 0)})
    await until(lambda: pc.config.places == mac.config.places)
    yield mac, pc
    await pc.shut()
    await mac.shut()


def key(app: App, name: str, down=True, mods=0, char="") -> None:
    app.gate.key(KeyPress(NAMES[name], down, False, False, mods, char))


async def test_a_mac_works_a_pc_and_the_pc_works_back(desk) -> None:
    mac, pc = desk
    mac.platform.clipboard.copy("from the mac")
    mac.gate.move(1499, 500, 20, 0)
    await until(lambda: pc.session.role == CONTROLLED)
    x, y = pc.platform.inject.pointer
    assert 30 <= x <= 45 and y == 1000  # twenty points on a 200% screen
    await until(lambda: pc.platform.clipboard.read() == "from the mac")

    key(mac, "H", char="h")
    key(mac, "H", down=False)
    key(mac, "E", char="é")
    key(mac, "E", down=False)
    await until(lambda: pc.platform.inject.screen == "hé")
    key(mac, "LGui", mods=wire.GUI)
    key(mac, "C", mods=wire.GUI)
    await until(lambda: pc.platform.inject.keys == {NAMES["LCtrl"], NAMES["C"]})
    key(mac, "C", down=False, mods=wire.GUI)
    key(mac, "LGui", down=False)
    pc.platform.clipboard.copy("from the pc")
    await until(lambda: not pc.platform.inject.keys)

    mac.gate.move(0, 0, -200, 0)
    await until(lambda: mac.session.role == pc.session.role == IDLE)
    await until(lambda: mac.platform.clipboard.read() == "from the pc")

    pc.gate.move(0, 1000, -40, 0)
    await until(lambda: mac.session.role == CONTROLLED)
    key(pc, "LCtrl", mods=wire.CTRL)
    key(pc, "C", mods=wire.CTRL)
    await until(lambda: mac.platform.inject.keys == {NAMES["LGui"], NAMES["C"]})
    pc.session.end()
    await until(lambda: not mac.platform.inject.keys)


async def test_a_dead_link_lets_go_of_everything_on_both_sides(desk) -> None:
    mac, pc = desk
    mac.gate.move(1499, 500, 20, 0)
    await until(lambda: pc.session.role == CONTROLLED)
    key(mac, "LShift", mods=wire.SHIFT)
    mac.gate.button(1, True, wire.SHIFT)
    await until(lambda: pc.platform.inject.keys and pc.platform.inject.buttons)
    # Cut it as Wi-Fi does: both sockets go deaf, and nobody says goodbye.
    for app in desk:
        for channel in app.links._channels.values():
            channel._send = lambda out: None
    await until(lambda: mac.session.role == pc.session.role == IDLE, 10)
    assert not pc.platform.inject.keys and not pc.platform.inject.buttons
    assert not mac.platform.capture.grabbed and not mac.gate.remote
    assert mac.session.notice == "the connection was lost"
    await until(lambda: mac.links.up() and pc.links.up())  # and it comes back


async def test_the_other_device_hears_why_nothing_happens(desk) -> None:
    mac, pc = desk
    why = "terminal runs as administrator"
    pc.platform.blocked = lambda: why
    polls = [asyncio.create_task(app._poll()) for app in desk]
    try:
        mac.gate.move(1499, 500, 20, 0)
        await until(lambda: why in mac.status_line() and mac.status_line().startswith("windows"))
        assert why in pc.status_line()
        pc.platform.blocked = lambda: None
        await until(lambda: mac.status_line() == "Controlling windows")
    finally:
        for poll in polls:
            poll.cancel()


async def test_a_secret_and_a_huge_text_stay_and_a_big_one_goes(desk) -> None:
    mac, pc = desk
    clip = mac.platform.clipboard
    peer = pc.engine.address
    clip.copy("hunter2", secret=True)
    await mac.clipboard.offer(peer)
    clip.copy("x" * 300_000)
    await mac.clipboard.offer(peer)
    clip.copy("é" * 100_000)
    await mac.clipboard.offer(peer)
    await until(lambda: pc.platform.clipboard.count, 5)
    assert pc.platform.clipboard.count == 1 and pc.platform.clipboard.text == "é" * 100_000


async def test_the_settings_page_turns_away_other_sites(tmp_path) -> None:
    app = make_app(tmp_path / "a", "macos")
    await app.start()
    web = Web(app)
    url = await web.start()
    base, token = url.split("/#")
    good = {"X-Hopdesk-Token": token}
    try:
        async with aiohttp.ClientSession() as http:

            async def status(method, path, headers=None, **kw):
                async with http.request(method, base + path, headers=headers, **kw) as answer:
                    return answer.status

            assert await status("GET", "/") == 200
            assert await status("GET", "/api/state", good) == 200
            assert await status("GET", "/api/state") == 401
            assert await status("POST", "/api/code", {"X-Hopdesk-Token": "no"}, json={}) == 401
            evil = {**good, "Origin": "https://evil.example"}
            assert await status("POST", "/api/code", evil, json={}) == 403
            assert await status("GET", "/api/state", {**good, "Host": "evil.example"}) == 403
            assert await status("GET", "/", {"Host": f"evil.example:{base.rpartition(':')[2]}"}) == 403
            assert await status("POST", "/api/places", good, json={"places": {"a": ["nan", 1]}}) == 400
            assert await status("POST", "/api/nothing", good, json={}) == 404
            async with http.post(base + "/api/code", headers=good, json={}) as answer:
                assert (await answer.json())["code"]["text"].startswith("oplink1.")
        if sys.platform != "win32":  # there the folder's access list does this
            assert (tmp_path / "a" / "runtime.json").stat().st_mode & 0o777 == 0o600
    finally:
        await web.stop()
        await app.shut()
