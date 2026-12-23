"""How long input takes, measured as round trips over the real channel.

Two clocks do not agree, so nothing here is a one-way delay. The peer's app
echoes each frame as soon as it hears it.
"""

from __future__ import annotations

import asyncio
import time
from dataclasses import asdict, dataclass

from . import wire
from .link import Links

POINTER_HZ = 125
KEY_HZ = 10


@dataclass(frozen=True)
class Series:
    sent: int
    echoed: int
    p50_ms: float
    p95_ms: float
    p99_ms: float
    max_ms: float


@dataclass(frozen=True)
class Report:
    seconds: float
    pointer: Series
    keys: Series
    cpu_percent: float

    @property
    def met(self) -> bool:
        return self.pointer.echoed > 0 and self.pointer.p95_ms < 20

    def as_dict(self) -> dict:
        return {**asdict(self), "met": self.met, "target_ms": 20}


def _series(sent: int, trips: list[float]) -> Series:
    ms = sorted(t * 1000 for t in trips)

    def at(q: float) -> float:
        return round(ms[min(len(ms) - 1, int(q * len(ms)))], 2) if ms else 0.0

    return Series(sent, len(ms), at(0.50), at(0.95), at(0.99), at(1))


class SpeedTest:
    def __init__(self, links: Links) -> None:
        self._links = links
        self._trips: dict[bool, dict[int, float]] = {}
        self._peer: str | None = None

    def on_ping(self, peer: str, ping: wire.Ping) -> None:
        if ping.echo:
            if peer == self._peer:
                trip = (time.perf_counter_ns() - ping.stamp) / 1e9
                self._trips[ping.reliable].setdefault(ping.n, trip)
            return
        self._send(peer, wire.Ping(True, ping.reliable, ping.n, ping.stamp))

    def _send(self, peer: str, ping: wire.Ping) -> None:
        if ping.reliable:
            self._links.reliable(peer, ping)
        else:
            self._links.latest(peer, wire.LATEST_PING, ping)

    async def run(self, peer: str, seconds: float = 10) -> Report:
        if self._peer is not None:
            raise RuntimeError("a speed test is already running")
        if peer not in self._links.up():
            raise RuntimeError("that device is not connected")
        self._peer, self._trips = peer, {False: {}, True: {}}
        loop = asyncio.get_running_loop()
        sent = {False: 0, True: 0}
        start, cpu = loop.time(), time.process_time()
        try:
            while (elapsed := loop.time() - start) < seconds:
                for reliable, hz in ((False, POINTER_HZ), (True, KEY_HZ)):
                    if sent[reliable] <= elapsed * hz:
                        n = sent[reliable]
                        sent[reliable] += 1
                        self._send(peer, wire.Ping(False, reliable, n, time.perf_counter_ns()))
                await asyncio.sleep(max(0, start + sent[False] / POINTER_HZ - loop.time()))
            used, took = time.process_time() - cpu, loop.time() - start
            await asyncio.sleep(1)  # the last echoes
        finally:
            self._peer = None
        return Report(
            round(took, 1),
            _series(sent[False], list(self._trips[False].values())),
            _series(sent[True], list(self._trips[True].values())),
            round(100 * used / took, 1),
        )
