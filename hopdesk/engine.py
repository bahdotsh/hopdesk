"""The SDK side: identity, finding devices, linking them, ordinary messages.

The SDK's local API refuses real-time links, so this process holds the
``ProtocolManager`` itself.
"""

from __future__ import annotations

import asyncio
import json
import logging
import secrets
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from offline_protocol_sdk import ProtocolManager
from offline_protocol_sdk.offline_protocol import (
    MessagePriority,
    OverflowPolicy,
    ProtocolConfig,
    SendMessageOptions,
)

logger = logging.getLogger(__name__)

APP_LABEL = "hopdesk"


@dataclass(frozen=True)
class Device:
    address: str
    name: str
    this_device: bool


def store_key(profile: str) -> bytes:
    """The key that seals this profile's identity, kept in the system keyring.

    One entry, rather than one per SDK record, so macOS asks about it at most
    once.
    """
    import keyring

    text = keyring.get_password(APP_LABEL, f"store-key:{profile}")
    if text is None:
        text = secrets.token_hex(32)
        keyring.set_password(APP_LABEL, f"store-key:{profile}", text)
    return bytes.fromhex(text)


def _config(profile: str) -> ProtocolConfig:
    return ProtocolConfig(
        app_label=APP_LABEL,
        profile=profile,
        ble_enabled=False,
        wifi_direct_enabled=True,  # the SDK's name for LAN streams
        internet_enabled=False,
        reticulum_enabled=False,
        nostr_enabled=False,
        prefer_online=False,
        initial_ttl=2,
        encryption_enabled=True,
        auto_key_exchange=True,
        store_pending=True,
        require_encryption=True,
        max_pending_per_peer=100,
        max_pending_global=1000,
        pending_ttl_ms=60_000,
        overflow_policy=OverflowPolicy.DROP_OLDEST,
    )


class Engine:
    """Use it from the event loop :meth:`start` ran on. Every callback is
    called on that loop, never on the engine's thread."""

    def __init__(
        self,
        profile: str,
        root: Path,
        key: bytes,
        *,
        listen_host: str = "0.0.0.0",
        peers: list[str] | None = None,
        lan: bool = True,
    ) -> None:
        for sub in ("mls", "state"):
            (root / sub).mkdir(parents=True, exist_ok=True, mode=0o700)
        self.manager = ProtocolManager(
            _config(profile),
            store_key=key,
            mls_root=root / "mls",
            state_root=root / "state",
        )
        self._listen_host = listen_host
        self._peers = peers or []
        self._lan = lan
        self._loop: asyncio.AbstractEventLoop | None = None
        #: ``(sender, body)`` for each message from a linked device.
        self.on_message: Callable[[str, dict[str, Any]], None] | None = None
        #: ``(sender, link_id)`` for each real-time offer, linked or not.
        self.on_offer: Callable[[str, str], None] | None = None
        #: The set of linked devices, or one of their names, changed.
        self.on_devices: Callable[[], None] | None = None
        #: ``(event_type, peer, reason)`` for the outcome of linking.
        self.on_link_result: Callable[[str, str, str], None] | None = None

    @property
    def address(self) -> str:
        address = self.manager.local_address
        if address is None:
            raise RuntimeError("the engine has not started")
        return address

    @property
    def core(self) -> Any:
        return self.manager.protocol

    async def start(self, name: str) -> None:
        self._loop = asyncio.get_running_loop()
        self.manager.on_event(self._on_event)
        await self.manager.start()
        self.core.set_device_name(name.encode()[:64].decode(errors="ignore"))
        await self.start_network()

    async def start_network(self) -> None:
        stream = self.manager.peer_stream
        assert stream is not None
        stream.configure(
            listen_host=self._listen_host,
            listen_port=0,
            peers=self._peers,
            advertise=self._lan,
            discover=self._lan,
        )
        await stream.start()

    async def restart_network(self) -> None:
        """After sleep or a change of network: the published record names the
        old addresses, and open streams may be dead without knowing it."""
        assert self.manager.peer_stream is not None
        await self.manager.peer_stream.stop()
        await self.start_network()

    async def stop(self) -> None:
        await self.manager.close()

    # -- devices --------------------------------------------------------------

    def devices(self) -> list[Device]:
        return [
            Device(d.address, d.name or d.address[:12], d.this_device)
            for d in self.core.linked_devices()
        ]

    def is_linked(self, address: str) -> bool:
        """Whether ``address`` is another device of this user's. The one
        permission check for input, the clipboard and the arrangement."""
        return address != self.manager.local_address and any(
            d.address == address for d in self.core.linked_devices()
        )

    def nearby(self) -> list[str]:
        assert self.manager.peer_stream is not None
        return self.manager.peer_stream.connected_peers()

    def peer_host(self, address: str) -> str | None:
        """The network address a nearby device's stream comes from."""
        # The SDK does not publish this; without it the caller falls back to
        # the default route, which a VPN may own.
        streams = getattr(self.manager.peer_stream, "_by_peer", {})
        return getattr(streams.get(address), "remote_host", None)

    def create_link_code(self) -> str:
        return self.core.create_device_link_code(600)

    def link_with_code(self, code: str) -> str:
        return self.core.link_device_with_code(code.strip())

    def unlink(self, address: str) -> None:
        self.core.unlink_device(address)

    # -- messages -------------------------------------------------------------

    def send(self, address: str, body: dict[str, Any]) -> None:
        """Send over the live link, once. ``ephemeral`` keeps the clipboard
        out of the SDK's stored outbox. Raises when there is no link, and for
        more than 256 KiB."""
        self.core.send_message_rich(
            address,
            json.dumps({"hop": 1, **body}, ensure_ascii=False),
            SendMessageOptions(priority=MessagePriority.HIGH, ephemeral=True),
        )

    # -- events, on the engine's thread ---------------------------------------

    def _on_event(self, event: Any) -> None:
        if isinstance(event, str):
            event = json.loads(event)
        loop = self._loop
        if loop is None or loop.is_closed():
            return
        try:
            loop.call_soon_threadsafe(self._dispatch, event)
        except RuntimeError:  # the loop closed under us
            pass

    def _dispatch(self, event: dict[str, Any]) -> None:
        kind = event.get("type")
        if kind == "realtime_link_offered":
            if self.on_offer:
                self.on_offer(event["peer_id"], event["link_id"])
        elif kind == "message_received":
            self._on_message(event)
        elif kind in ("device_linked", "device_unlinked", "linked_devices_changed"):
            if kind == "device_linked" and self.on_link_result:
                self.on_link_result(kind, event["device_address"], "")
            if self.on_devices:
                self.on_devices()
        elif kind == "device_link_refused":
            if self.on_link_result:
                self.on_link_result(kind, event["peer_id"], event["reason"])

    def _on_message(self, event: dict[str, Any]) -> None:
        sender = event.get("sender", "")
        if self.on_message is None or not self.is_linked(sender):
            return
        try:
            body = json.loads(event["content"])
        except (KeyError, TypeError, ValueError):
            return
        if isinstance(body, dict) and body.get("hop") == 1:
            self.on_message(sender, body)
