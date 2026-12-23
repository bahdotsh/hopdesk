"""The settings page, on 127.0.0.1 only.

Any website can make a browser send requests to this computer, so each one
must name this server as its host, must not come from another site, and must
carry a token that only this user's files and the page's own address hold.
"""

from __future__ import annotations

import hmac
import os
from importlib import resources
from typing import TYPE_CHECKING, Any

from aiohttp import web

from . import autostart
from .config import write_private

if TYPE_CHECKING:
    from .app import App

TOKEN_HEADER = "X-Hopdesk-Token"
_FILES = {
    "/": ("index.html", "text/html"),
    "/app.js": ("app.js", "text/javascript"),
    "/style.css": ("style.css", "text/css"),
}
_HEADERS = {
    "Content-Security-Policy": (
        "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; "
        "connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
    ),
    "X-Content-Type-Options": "nosniff",
    "Referrer-Policy": "no-referrer",
    "Cache-Control": "no-store",
}


class Web:
    def __init__(self, app: App) -> None:
        self._app = app
        self._port = 0
        self._runner: web.AppRunner | None = None
        self._runtime = app.root / "runtime.json"

    async def start(self, port: int = 0) -> str:
        server = web.Application(middlewares=[self._guard], client_max_size=64 * 1024)
        for path in _FILES:
            server.router.add_get(path, self._file)
        server.router.add_get("/api/state", self._state)
        server.router.add_post("/api/{action}", self._action)
        self._runner = web.AppRunner(server, access_log=None)
        await self._runner.setup()
        site = web.TCPSite(self._runner, "127.0.0.1", port)
        await site.start()
        self._port = self._runner.addresses[0][1]
        write_private(
            self._runtime, {"port": self._port, "token": self._app.token, "pid": os.getpid()}
        )
        # After the '#', so the browser never sends it anywhere.
        return f"http://127.0.0.1:{self._port}/#{self._app.token}"

    async def stop(self) -> None:
        if self._runner is not None:
            self._runtime.unlink(missing_ok=True)
            await self._runner.cleanup()
            self._runner = None

    @web.middleware
    async def _guard(self, request: web.Request, handler: Any) -> web.StreamResponse:
        hosts = {f"127.0.0.1:{self._port}", f"localhost:{self._port}"}
        origin = request.headers.get("Origin")
        if request.headers.get("Host") not in hosts:  # another name for us: DNS rebinding
            return web.Response(status=403, text="wrong host")
        if origin is not None and origin not in {f"http://{h}" for h in hosts}:
            return web.Response(status=403, text="wrong origin")
        if request.path.startswith("/api/"):
            token = request.headers.get(TOKEN_HEADER, "")
            if not hmac.compare_digest(token.encode(), self._app.token.encode()):
                return web.json_response({"error": "wrong token"}, status=401)
        try:
            response = await handler(request)
        except web.HTTPException as exc:
            response = web.Response(status=exc.status, text=exc.reason)
        response.headers.update(_HEADERS)
        return response

    async def _file(self, request: web.Request) -> web.Response:
        name, kind = _FILES[request.path]
        body = resources.files("hopdesk").joinpath("web", name).read_text("utf-8")
        return web.Response(text=body, content_type=kind)

    def _view(self) -> dict[str, Any]:
        return {**self._app.state(), "autostart": autostart.enabled()}

    async def _state(self, request: web.Request) -> web.Response:
        return web.json_response(self._view())

    async def _action(self, request: web.Request) -> web.Response:
        try:
            body = await request.json()
            if not isinstance(body, dict):
                raise ValueError("not an object")
        except ValueError:
            return web.json_response({"error": "send a JSON object"}, status=400)
        app, extra = self._app, {}
        try:
            match request.match_info["action"]:
                case "code":
                    app.new_code()
                case "link":
                    app.use_code(str(body["code"]))
                case "unlink":
                    app.unlink(str(body["address"]))
                case "places":
                    app.set_places(body["places"])
                case "settings":
                    app.change_settings(body)
                case "autostart":
                    autostart.set_enabled(bool(body["on"]))
                case "back":
                    app.session.release(None)
                case "permission":
                    app.platform.ask_permission()
                case "speedtest":
                    seconds = min(max(float(body.get("seconds", 10)), 1), 60)
                    report = await app.speed.run(str(body["address"]), seconds)
                    extra = {"report": report.as_dict()}
                case "quit":
                    app.quit()
                    return web.json_response({"ok": True})
                case _:
                    return web.json_response({"error": "no such action"}, status=404)
        except KeyError as exc:
            return web.json_response({"error": f"missing {exc}"}, status=400)
        except Exception as exc:
            return web.json_response({"error": str(exc) or type(exc).__name__}, status=400)
        return web.json_response({**self._view(), **extra})
