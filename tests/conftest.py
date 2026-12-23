from __future__ import annotations

import asyncio
import ipaddress
import os
import socket
from collections.abc import Callable
from pathlib import Path
from typing import Any

import pytest

from hopdesk.engine import Engine


async def until(check: Callable[[], Any], timeout: float = 30) -> Any:
    end = asyncio.get_running_loop().time() + timeout
    while True:
        value = check()
        if value:
            return value
        if asyncio.get_running_loop().time() > end:
            raise AssertionError(f"not true after {timeout} s")
        await asyncio.sleep(0.05)


@pytest.fixture
def host() -> str:
    """This computer's address on its network; real-time links refuse
    loopback."""
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        try:
            probe.connect(("192.0.2.1", 9))
        except OSError:
            pytest.skip("this computer has no network")
        address = str(probe.getsockname()[0])
    if not ipaddress.ip_address(address).is_private:
        pytest.skip(f"{address} is not a private address")
    return address


class Store:
    """An identity that survives a restart of its engine."""

    def __init__(self, root: Path) -> None:
        self.root = root
        self.key = os.urandom(32)


async def start_engine(store: Store, name: str, peers: list[Engine] = ()) -> Engine:
    engine = Engine(
        name,
        store.root,
        store.key,
        listen_host="127.0.0.1",
        peers=[f"127.0.0.1:{p.manager.peer_stream.listen_port}" for p in peers],
        lan=False,
    )
    await engine.start(name)
    return engine


async def link(a: Engine, b: Engine) -> None:
    await until(lambda: b.address in a.nearby() and a.address in b.nearby())
    b.link_with_code(a.create_link_code())
    await until(lambda: a.is_linked(b.address) and b.is_linked(a.address))


@pytest.fixture
async def pair(tmp_path: Path):
    a = await start_engine(Store(tmp_path / "a"), "a")
    b = await start_engine(Store(tmp_path / "b"), "b", [a])
    yield a, b
    await b.stop()
    await a.stop()
