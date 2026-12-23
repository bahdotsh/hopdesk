"""Text follows the pointer.

A device's clipboard is read only when the pointer crosses, and only if it
changed, then sent once over the live link. Nothing is kept: the text is in the
system's clipboard and in the message, never in a file or a log.
"""

from __future__ import annotations

import asyncio
import json
import logging
from collections.abc import Callable
from typing import Any

from .platform.base import Clipboard

logger = logging.getLogger(__name__)

#: The SDK takes 256 KiB in a message, and this leaves room for the wrapping.
LIMIT = 250 * 1024


class ClipboardSync:
    def __init__(self, clipboard: Clipboard, send: Callable[[str, dict[str, Any]], None]) -> None:
        self._clipboard = clipboard
        self._send = send
        self._seen: int | None = None
        self._version = 0
        self._sent: dict[str, int] = {}
        self._lock = asyncio.Lock()
        self.enabled = True

    async def offer(self, peer: str) -> None:
        """The pointer went to ``peer``: send it what it has not had."""
        async with self._lock:
            if not self.enabled:
                return
            change = self._clipboard.change()
            if change != self._seen:
                self._seen = change
                self._version += 1
            if self._sent.get(peer) == self._version:
                return
            self._sent[peer] = self._version
            # Off the loop: macOS may ask the user first, and waits for them.
            text = await asyncio.get_running_loop().run_in_executor(None, self._clipboard.read)
            if not text:
                return
            size = len(json.dumps(text, ensure_ascii=False).encode("utf-8", "replace"))
            if size > LIMIT:
                logger.info("the clipboard is too long to send: %d bytes", size)
                return
            try:
                self._send(peer, {"t": "clip", "text": text})
            except Exception as exc:
                self._sent.pop(peer, None)
                logger.info("the clipboard was not sent: %s", type(exc).__name__)

    async def receive(self, peer: str, text: Any) -> None:
        async with self._lock:
            if not self.enabled or not isinstance(text, str) or not text:
                return
            if len(text) > LIMIT:
                return
            self._clipboard.write(text)
            self._seen = self._clipboard.change()
            self._version += 1
            self._sent[peer] = self._version

    def forget(self, peer: str) -> None:
        self._sent.pop(peer, None)
