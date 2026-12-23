"""The background process: joins the engine, the session and the computer.

The main thread belongs to the platform (AppKit, or a Windows message loop).
Everything here runs on one event loop in a thread of its own, except the few
methods marked as safe from any thread.
"""

from __future__ import annotations

import asyncio
import contextlib
import logging
import platform as host
import secrets
import threading
import time
import webbrowser
from collections.abc import Callable, Coroutine
from pathlib import Path
from typing import Any

from . import wire
from .clipboard import ClipboardSync
from .config import Config, valid_places
from .engine import Device, Engine
from .keymap import TERMINALS, Translator
from .layout import Desk, Monitor
from .link import Links, local_address
from .platform.base import HOTKEY, Gate, Platform
from .platform.fake import FakePlatform
from .session import CONTROLLED, CONTROLLING, Session
from .speedtest import SpeedTest

logger = logging.getLogger(__name__)

POLL = 0.5
#: A wall-clock jump this long between two polls means the computer slept.
SLEPT = 10.0
CODE_LIFE = 600


class App:
    def __init__(
        self,
        make_platform: Callable[[Gate], Platform],
        root: Path,
        key: bytes,
        *,
        profile: str = "default",
        name: str | None = None,
        lan: bool = True,
        listen_host: str = "0.0.0.0",
        peers: list[str] | None = None,
    ) -> None:
        self.gate = Gate()
        self.platform = make_platform(self.gate)
        self.name = name or host.node().removesuffix(".local") or "This computer"
        self.root = root
        self.config = Config.load(root / "config.json")
        self.engine = Engine(profile, root, key, listen_host=listen_host, peers=peers, lan=lan)
        self.token = secrets.token_urlsafe(32)
        self.url = ""
        self.hellos: dict[str, wire.Hello] = {}
        self.permission: str | None = None
        #: Why input cannot come or go right now, here and on other devices.
        self.blocked: str | None = None
        self.blocked_there: dict[str, str] = {}
        self.code: tuple[str, float] | None = None
        self.link_result: dict[str, str] | None = None
        self._loop: asyncio.AbstractEventLoop | None = None
        self._stop: asyncio.Event | None = None
        self._stopping = False
        self._capturing = False
        self._woke = 0.0
        self._front = ("", 0.0)
        self._tasks: set[asyncio.Task[Any]] = set()
        self._failure: BaseException | None = None
        # Set once the engine has an address.
        self.links: Links
        self.session: Session
        self.clipboard: ClipboardSync
        self.speed: SpeedTest
        self._ready = False

    # -- running --------------------------------------------------------------

    def run(self) -> None:
        """Run until quit, from the main thread."""
        thread = threading.Thread(target=self._run_loop, name="app")
        thread.start()
        try:
            self.platform.run(self)
        finally:
            self.quit()
            thread.join(15)
        if self._failure is not None:
            raise self._failure

    def _run_loop(self) -> None:
        try:
            asyncio.run(self.main())
        except BaseException as exc:
            self._failure = exc
        finally:
            self.platform.quit()

    async def main(self) -> None:
        from .web import Web

        self._loop = asyncio.get_running_loop()
        self._stop = asyncio.Event()
        web = Web(self)
        try:
            await self.start()
            self.url = await web.start()
            logger.info("settings page: run `hopdesk settings`")
            if self._stopping:
                return
            poll = asyncio.create_task(self._poll())
            await self._stop.wait()
            poll.cancel()
            await asyncio.gather(poll, return_exceptions=True)
        finally:
            await web.stop()
            await self.shut()

    async def start(self) -> None:
        self._loop = self._loop or asyncio.get_running_loop()
        self.gate.wake = lambda: self._post(self._drain)
        self.gate.monitors = self.platform.monitors()
        await self.engine.start(self.name)
        me = self.engine.address
        self.links = Links(self.engine)
        self.session = Session(
            me, self._live_desk(), self.links, self.gate, self.platform.capture,
            self.platform.inject, self._translator, blocked=self.platform.blocked,
        )  # fmt: skip
        self.session.on_cross = self._on_cross
        self.clipboard = ClipboardSync(self.platform.clipboard, self.engine.send)
        self.clipboard.enabled = self.config.clipboard
        self.speed = SpeedTest(self.links)
        self.links.on_up, self.links.on_down = self._on_up, self._on_down
        self.links.on_frame = self._on_frame
        self.engine.on_message = self._on_message
        self.engine.on_devices = self._on_devices
        self.engine.on_link_result = self._on_link_result
        self._ready = True
        self.links.refresh()
        self._try_capture()

    async def shut(self) -> None:
        """Let go of everything, then of the network, so the releases leave."""
        if self._ready:
            self.session.end()
            await asyncio.sleep(0.05)
            await self.links.close()
        if self._capturing:
            self.platform.capture.stop()
        for task in list(self._tasks):
            task.cancel()
        with contextlib.suppress(Exception):
            await self.engine.stop()

    def _spawn(self, work: Coroutine[Any, Any, Any]) -> None:
        task = asyncio.create_task(work)
        self._tasks.add(task)

        def done(task: asyncio.Task[Any]) -> None:
            self._tasks.discard(task)
            if not task.cancelled() and task.exception() is not None:
                logger.warning("a task failed: %s", type(task.exception()).__name__)

        task.add_done_callback(done)

    # -- safe from any thread -------------------------------------------------

    def _post(self, call: Callable[[], None]) -> None:
        if self._loop is not None:
            with contextlib.suppress(RuntimeError):  # already closed
                self._loop.call_soon_threadsafe(call)

    def quit(self) -> None:
        self._stopping = True

        def stop() -> None:
            if self._stop is not None:
                self._stop.set()

        self._post(stop)

    def bring_back(self) -> None:
        self._post(lambda: self.session.release(None) if self._ready else None)

    def on_sleep(self) -> None:
        self._post(lambda: self.session.end() if self._ready else None)

    def on_wake(self) -> None:
        self._post(self._wake)

    def open_settings(self) -> None:
        if self.url:
            webbrowser.open(self.url)

    def status_line(self) -> str:
        if not self._ready:
            return "Starting"
        if self.permission:
            return "Needs permission: open Settings"
        role, peer = self.session.role, self.session.peer
        if role == CONTROLLING and peer in self.blocked_there:
            return f"{self.device_name(peer)}: {self.blocked_there[peer]}"[:240]
        if self.blocked:
            return self.blocked
        if role == CONTROLLING and peer:
            return f"Controlling {self.device_name(peer)}"
        if role == CONTROLLED and peer:
            return f"Controlled by {self.device_name(peer)}"
        if self.session.notice:
            return f"Here: {self.session.notice}"[:120]
        up = len(self.links.up())
        return f"{up} device{'' if up == 1 else 's'} connected" if up else "No device connected"

    # -- the poll -------------------------------------------------------------

    async def _poll(self) -> None:
        last = time.time()
        network = settled = self._network()
        count = 0
        while True:
            await asyncio.sleep(POLL)
            now = time.time()
            if now - last > SLEPT:
                self._wake()
            last = now
            self.session.check_blocked()
            why = self.platform.blocked()
            if why != self.blocked:
                self.blocked = why
                for peer in self.links.up():
                    self._send_blocked(peer)
            count += 1
            if count % 4:
                continue
            self._try_capture()
            monitors = self.platform.monitors()
            if monitors and monitors != self.gate.monitors:
                self.gate.monitors = monitors
                self._rebuild()
                for peer in self.links.up():
                    self._say_hello(peer)
            # Two readings that agree: an address goes and comes as Wi-Fi roams.
            seen = self._network()
            if seen == network and seen != settled:
                settled = seen
                await self._reconnect("the network changed")
            network = seen

    @staticmethod
    def _network() -> tuple[str, ...]:
        import ifaddr

        found = {
            ip.ip for a in ifaddr.get_adapters() for ip in a.ips if isinstance(ip.ip, str)
        }
        return (local_address() or "", *sorted(found))

    def _wake(self) -> None:
        # The system may say so and the clock may show it: act once.
        if not self._ready or time.monotonic() - self._woke < SLEPT:
            return
        self._woke = time.monotonic()
        self._spawn(self._reconnect("the computer woke"))

    async def _reconnect(self, why: str) -> None:
        logger.info("reconnecting: %s", why)
        self.session.end()
        self.links.end_all()
        for wait in (0, 2, 5, 10, 20):
            await asyncio.sleep(wait)
            try:
                await self.engine.restart_network()
                return
            except Exception as exc:  # no network yet
                logger.info("the network is not ready: %s", type(exc).__name__)

    def _try_capture(self) -> None:
        self.permission = self.platform.permission()
        if self._capturing or self.permission is not None:
            return
        try:
            self.platform.capture.start()
            self._capturing = True
        except PermissionError as exc:
            self.permission = str(exc)

    # -- events ---------------------------------------------------------------

    def _drain(self) -> None:
        events = self.gate.drain()
        if self._ready:
            for event in events:
                self.session.on_local(event)

    def _on_devices(self) -> None:
        self.links.refresh()
        self._rebuild()

    def _on_link_result(self, kind: str, peer: str, reason: str) -> None:
        if kind == "device_linked":
            self.code = None
            self.link_result = {"ok": "yes", "reason": ""}
        else:
            self.link_result = {"ok": "", "reason": _REFUSED.get(reason, reason)}

    def _on_up(self, peer: str) -> None:
        self.clipboard.forget(peer)
        self._say_hello(peer)
        self.session.on_up(peer)
        self._send_places(peer)
        if self.blocked:
            self._send_blocked(peer)

    def _send_blocked(self, peer: str) -> None:
        try:
            self.engine.send(peer, {"t": "blocked", "why": self.blocked or ""})
        except Exception as exc:
            logger.info("the reason was not sent: %s", type(exc).__name__)

    def _say_hello(self, peer: str) -> None:
        monitors = tuple((m.x, m.y, m.w, m.h, m.scale) for m in self.gate.monitors[:16])
        self.links.reliable(
            peer,
            wire.Hello(self.platform.os, self.name[:64], self.session.claim[0], monitors),
        )

    def _on_down(self, peer: str, reason: str) -> None:
        self.session.on_down(peer)
        self.hellos.pop(peer, None)
        self.blocked_there.pop(peer, None)
        self._rebuild()

    def _on_frame(self, peer: str, frame: wire.Frame) -> None:
        if isinstance(frame, wire.Ping):
            self.speed.on_ping(peer, frame)
            return
        if isinstance(frame, wire.Hello):
            self.hellos[peer] = frame
            screens = [list(m) for m in frame.monitors]
            if self.config.screens.get(peer) != screens:
                self.config.screens[peer] = screens
                self._save()
            self._place_new()
            self._rebuild()
        self.session.on_frame(peer, frame)

    def _on_message(self, peer: str, body: dict[str, Any]) -> None:
        if body.get("t") == "clip":
            self._spawn(self._on_clip(peer, body.get("text")))
        elif body.get("t") == "desk":
            self._on_places(body)
        elif body.get("t") == "blocked":
            why = body.get("why")
            if isinstance(why, str) and why:
                self.blocked_there[peer] = why[:240]
            else:
                self.blocked_there.pop(peer, None)

    async def _on_clip(self, peer: str, text: Any) -> None:
        await self.clipboard.receive(peer, text)
        # It arrived after the pointer had gone on to a third device.
        if self.session.role == CONTROLLING and self.session.peer not in (None, peer):
            await self.clipboard.offer(self.session.peer)

    def _on_cross(self, came_from: str, to: str) -> None:
        # Between two others it goes through this device, by _on_clip.
        if to != self.engine.address:
            self._spawn(self.clipboard.offer(to))

    # -- the arrangement ------------------------------------------------------

    def _screens(self) -> dict[str, tuple[Monitor, ...]]:
        """Every linked device whose screens are known, connected or not."""
        linked = {d.address for d in self.engine.devices()}
        out = {
            device: tuple(Monitor(*m) for m in screens)
            for device, screens in self.config.screens.items()
            if device in linked
        }
        out[self.engine.address] = self.gate.monitors or (Monitor(0, 0, 1280, 800),)
        return out

    def full_desk(self) -> Desk:
        return Desk(self._screens(), self.config.places)

    def _live_desk(self) -> Desk:
        """What the pointer can reach: devices that are connected and placed."""
        me = self.engine.address
        places = {me: (0.0, 0.0), **self.config.places}
        screens = {
            d: s for d, s in self._screens().items() if d == me or (d in self.hellos and d in places)
        }
        return Desk(screens, places)

    def _rebuild(self) -> None:
        self.session.set_desk(self._live_desk())

    def _place_new(self) -> None:
        """Place a device nobody has placed. Of two devices, the one with the
        lower address does it, or each would put the other on its right."""
        me, places = self.engine.address, self.config.places
        new = [p for p in self.hellos if (p not in places or me not in places) and me < p]
        if new:
            self.set_places(self.full_desk().places)

    def set_places(self, places: dict[str, Any]) -> None:
        checked = valid_places(places)
        if checked is None:
            raise ValueError("that is not an arrangement")
        self.config.places = {**self.config.places, **checked}
        self.config.revision += 1
        self.config.revised_by = self.engine.address
        self._save()
        self._rebuild()
        for peer in self.links.up():
            self._send_places(peer)

    def _send_places(self, peer: str) -> None:
        c = self.config
        if not c.revision:
            return
        body = {"t": "desk", "rev": c.revision, "by": c.revised_by, "places": c.places}
        try:
            self.engine.send(peer, body)
        except Exception as exc:
            logger.info("the arrangement was not sent: %s", type(exc).__name__)

    def _on_places(self, body: dict[str, Any]) -> None:
        places, rev, by = valid_places(body.get("places")), body.get("rev"), body.get("by")
        if places is None or not isinstance(rev, int) or not isinstance(by, str):
            return
        if (rev, by) <= (self.config.revision, self.config.revised_by):
            return
        self.config.places, self.config.revision, self.config.revised_by = places, rev, by
        self._place_new()
        self._save()
        self._rebuild()

    def _save(self) -> None:
        try:
            self.config.save(self.root / "config.json")
        except OSError as exc:
            logger.warning("settings were not saved: %s", exc)

    # -- keys -----------------------------------------------------------------

    def _translator(self, peer: str) -> Translator:
        hello = self.hellos.get(peer)
        return Translator(
            hello.os if hello else self.platform.os,
            self.platform.os,
            self.platform.inject.typed,
            self._in_terminal,
            self.config.shortcuts,
        )

    def _in_terminal(self) -> bool:
        app, when = self._front
        now = time.monotonic()
        if now - when > 0.2:
            app = self.platform.inject.front_app()
            self._front = (app, now)
        return app in TERMINALS or app in self.config.terminals

    # -- for the settings page ------------------------------------------------

    def device_name(self, address: str) -> str:
        if address in self.hellos:
            return self.hellos[address].name
        return next((d.name for d in self.engine.devices() if d.address == address), address[:12])

    def new_code(self) -> str:
        self.link_result = None
        self.code = (self.engine.create_link_code(), time.time() + CODE_LIFE)
        return self.code[0]

    def use_code(self, code: str) -> None:
        self.link_result = None
        self.engine.link_with_code(code)

    def unlink(self, address: str) -> None:
        self.engine.unlink(address)
        self.links.refresh()
        self.config.places.pop(address, None)
        self.config.screens.pop(address, None)
        self._save()
        self._rebuild()

    def change_settings(self, values: dict[str, Any]) -> None:
        for name in ("clipboard", "shortcuts"):
            if isinstance(values.get(name), bool):
                setattr(self.config, name, values[name])
        terminals = values.get("terminals")
        if isinstance(terminals, list) and len(terminals) <= 100:
            self.config.terminals = [
                t.strip().lower()[:200] for t in terminals if isinstance(t, str) and t.strip()
            ]
        self.clipboard.enabled = self.config.clipboard
        self._save()

    def state(self) -> dict[str, Any]:
        me, desk = self.engine.address, self.full_desk()
        if self.code and self.code[1] < time.time():
            self.code = None
        return {
            "me": me,
            "os": self.platform.os,
            "hotkey": HOTKEY,
            "role": self.session.role,
            "peer": self.session.peer,
            "notice": self.session.notice,
            "status": self.status_line(),
            "permission": self.permission,
            "nearby": len(self.engine.nearby()),
            "code": self.code and {"text": self.code[0], "expires": self.code[1]},
            "link_result": self.link_result,
            "devices": [
                {
                    "address": d.address,
                    "name": self.name if d.this_device else self.device_name(d.address),
                    "this": d.this_device,
                    "state": "connected" if d.this_device else self.links.state(d.address),
                }
                for d in self.engine.devices() or [Device(me, self.name, True)]
            ],
            "desk": {
                device: {"place": desk.places[device], "monitors": desk.outline(device)}
                for device in desk.screens
            },
            "settings": {
                "clipboard": self.config.clipboard,
                "shortcuts": self.config.shortcuts,
                "terminals": self.config.terminals,
            },
            "virtual": self._virtual(),
        }

    def _virtual(self) -> dict[str, Any] | None:
        if not isinstance(self.platform, FakePlatform):
            return None
        inject, screen = self.platform.inject, self.platform.screens[0]
        return {
            "w": screen.w,
            "h": screen.h,
            "x": inject.pointer[0],
            "y": inject.pointer[1],
            "buttons": sorted(inject.buttons),
            "keys": len(inject.keys),
            "scrolled": inject.scrolled,
            "text": inject.screen,
            "clipboard": self.platform.clipboard.read() or "",
        }


_REFUSED = {
    "refused_by_device": "The other device refused that code. Make a new one there and try again.",
    "expired": "That code has expired. Make a new one.",
    "already_used": "That code was already used. Make a new one.",
    "wrong_secret": "A device tried a code this one did not make.",
    "already_linked": "That device is already linked to other devices. Unlink it there first.",
    "space_full": "Sixteen devices are linked, which is the most there can be.",
}
