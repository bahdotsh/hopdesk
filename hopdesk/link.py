"""One real-time channel to each linked device, kept up.

A channel that ends does not come back, so this opens a new one, waiting
longer after each failure. The device with the lower address opens and the
other accepts, so the two never open toward each other.
"""

from __future__ import annotations

import asyncio
import ipaddress
import logging
import socket
from collections.abc import Callable
from typing import Any

from offline_protocol_sdk import RealtimeChannel

from . import wire
from .engine import Engine

logger = logging.getLogger(__name__)

OPEN_TIMEOUT = 40.0  # an unanswered offer ends after 30 s
RETRY = (0.5, 1, 2, 4, 8)
#: How long a gap with nothing to try is. Linking and arrivals wake it sooner.
IDLE = 1.0


def local_address(toward: str | None = None) -> str | None:
    """This device's private address on the network it shares with ``toward``.
    Connecting a UDP socket sends nothing; it only asks the routing table."""
    for target in (toward, "192.0.2.1"):
        if target is None:
            continue
        try:
            ip = ipaddress.ip_address(target.partition("%")[0])
            family = socket.AF_INET6 if ip.version == 6 else socket.AF_INET
            with socket.socket(family, socket.SOCK_DGRAM) as probe:
                probe.connect((target, 9))
                name = probe.getsockname()
        except (OSError, ValueError):
            continue
        found = ipaddress.ip_address(str(name[0]).partition("%")[0])
        if found.is_loopback or found.is_unspecified:
            continue
        if found.is_link_local and found.version == 6:
            return f"{found}%{name[3]}"
        if found.is_private:
            return str(found)
    return None


class Links:
    """Use it from the event loop. Callbacks are called on it."""

    def __init__(self, engine: Engine) -> None:
        self._engine = engine
        self._channels: dict[str, RealtimeChannel] = {}
        self._tasks: dict[str, asyncio.Task[None]] = {}
        self._accepting: set[asyncio.Task[None]] = set()
        self._wake = asyncio.Event()
        self._closed = False
        self.on_up: Callable[[str], None] = lambda peer: None
        self.on_down: Callable[[str, str], None] = lambda peer, reason: None
        self.on_frame: Callable[[str, wire.Frame], None] = lambda peer, frame: None
        engine.on_offer = self._on_offer

    # -- sending --------------------------------------------------------------

    def up(self) -> list[str]:
        return list(self._channels)

    def reliable(self, peer: str, frame: wire.Frame) -> None:
        self._send(peer, lambda ch, data: ch.send_reliable(data), frame)

    def latest(self, peer: str, key: int, frame: wire.Frame) -> None:
        self._send(peer, lambda ch, data: ch.send_latest(key, data), frame)

    def _send(self, peer: str, send: Callable[[Any, bytes], None], frame: wire.Frame) -> None:
        channel = self._channels.get(peer)
        if channel is None:
            return
        try:
            send(channel, wire.encode(frame))
        except Exception as exc:
            # Refused means a full queue or a dead link. Either way keys may be
            # missing, and only an ended channel makes the peer let go of them.
            logger.warning("the link to %s refused a frame: %s", peer[:12], type(exc).__name__)
            channel.close()

    # -- keeping up -----------------------------------------------------------

    def state(self, peer: str) -> str:
        if peer in self._channels:
            return "connected"
        return "connecting" if peer in self._engine.nearby() else "offline"

    def refresh(self) -> None:
        """Follow the list of linked devices: end the channel of one that was
        unlinked, start on one that was linked."""
        if self._closed:
            return
        linked = {d.address for d in self._engine.devices() if not d.this_device}
        for peer in set(self._tasks) - linked:
            self._tasks.pop(peer).cancel()
        for peer in set(self._channels) - linked:
            self._channels[peer].close()
        for peer in linked - set(self._tasks):
            if self._engine.address < peer:
                self._tasks[peer] = asyncio.create_task(self._keep(peer))
        self._wake.set()

    def end_all(self) -> None:
        """End every channel now, as after sleep or a change of network."""
        for channel in list(self._channels.values()):
            channel.close()
        self._wake.set()

    async def close(self) -> None:
        self._closed = True
        tasks = [*self._tasks.values(), *self._accepting]
        for task in tasks:
            task.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)
        self.end_all()

    async def _keep(self, peer: str) -> None:
        failures = 0
        while True:
            if peer in self._channels or peer not in self._engine.nearby():
                failures = 0
                await self._sleep(IDLE)
                continue
            host = local_address(self._engine.peer_host(peer))
            if host is None:
                await self._sleep(IDLE)
                continue
            channel = None
            try:
                channel = await RealtimeChannel.open(self._engine.manager, peer, host)
                await self._run(peer, channel)
                failures = 0
            except asyncio.CancelledError:
                if channel is not None:
                    channel.close()
                raise
            except Exception as exc:
                if channel is not None:
                    channel.close()
                logger.debug("no link to %s yet: %s", peer[:12], exc)
                await self._sleep(RETRY[min(failures, len(RETRY) - 1)])
                failures += 1

    async def _sleep(self, seconds: float) -> None:
        self._wake.clear()
        try:
            await asyncio.wait_for(self._wake.wait(), seconds)
        except asyncio.TimeoutError:
            pass

    def _on_offer(self, peer: str, link_id: str) -> None:
        # Being nearby, or having a session, is not permission.
        if self._closed or not self._engine.is_linked(peer):
            logger.info("declined a link from %s, which is not linked", peer[:12])
            self._engine.core.realtime_close(link_id)
            return
        task = asyncio.create_task(self._accept(peer, link_id))
        self._accepting.add(task)
        task.add_done_callback(self._accepting.discard)

    async def _accept(self, peer: str, link_id: str) -> None:
        host = local_address(self._engine.peer_host(peer))
        if host is None:
            self._engine.core.realtime_close(link_id)
            return
        channel = None
        try:
            channel = await RealtimeChannel.accept(self._engine.manager, link_id, host)
            await self._run(peer, channel)
        except asyncio.CancelledError:
            if channel is not None:
                channel.close()
            raise
        except Exception as exc:
            if channel is not None:
                channel.close()
            logger.debug("a link from %s did not open: %s", peer[:12], exc)

    async def _run(self, peer: str, channel: RealtimeChannel) -> None:
        """Wait for the channel to open and hand it over. Handlers go on
        first, because frames can arrive with the opening."""
        early: list[bytes] = []

        def deliver(data: bytes) -> None:
            if self._channels.get(peer) is not channel:
                early.append(data)
                return
            frame = wire.decode(data)
            if frame is not None:
                self.on_frame(peer, frame)

        def ended(reason: str) -> None:
            if self._channels.get(peer) is channel:
                del self._channels[peer]
                self._wake.set()
                self.on_down(peer, reason)

        channel.on_reliable = deliver
        channel.on_latest = lambda key, data: deliver(data)
        channel.on_ended = ended
        await asyncio.wait_for(channel.wait_open(), OPEN_TIMEOUT)
        if not self._engine.is_linked(peer):  # unlinked while it opened
            channel.close()
            return
        old = self._channels.get(peer)
        if old is not None:
            old.close()
        if channel.ended is not None:
            return
        self._channels[peer] = channel
        self.on_up(peer)
        for data in early:
            deliver(data)
