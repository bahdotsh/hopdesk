"""The command line. `run` is the app; the rest talk to a running one."""

from __future__ import annotations

import argparse
import json
import logging
import signal
import sys
import urllib.error
import urllib.request
import webbrowser
from typing import Any

from .config import data_dir


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="hopdesk", description="One keyboard and mouse for all your devices."
    )
    parser.add_argument("--profile", default="default", help="a separate identity and settings")
    sub = parser.add_subparsers(dest="command")
    run = sub.add_parser("run", help="run the app (the default)")
    run.add_argument("--name", help="what other devices call this one")
    run.add_argument(
        "--virtual",
        action="store_true",
        help="be a pretend computer, shown on its settings page, to try hopdesk on one machine",
    )
    run.add_argument("--virtual-os", choices=("windows", "macos"), default="windows")
    run.add_argument("--peer", action="append", default=[], metavar="HOST:PORT")
    run.add_argument("--verbose", action="store_true")
    sub.add_parser("settings", help="open the settings page")
    sub.add_parser("status", help="show the devices and who has control")
    sub.add_parser("code", help="make a code that links another device")
    sub.add_parser("link", help="link this device with a code from another").add_argument("code")
    sub.add_parser("unlink", help="unlink a device").add_argument("device")
    sub.add_parser("back", help="bring the pointer back to this device")
    speed = sub.add_parser("speedtest", help="measure round trips to a connected device")
    speed.add_argument("device", nargs="?")
    speed.add_argument("--seconds", type=float, default=10)
    sub.add_parser("quit", help="stop the running app")
    args = parser.parse_args(argv)
    if args.command in (None, "run"):
        if args.command is None:
            args = parser.parse_args([*(argv if argv is not None else sys.argv[1:]), "run"])
        return _run(args)
    try:
        return _ask(args)
    except _Problem as exc:
        print(exc, file=sys.stderr)
        return 1


def _run(args: argparse.Namespace) -> int:
    logging.basicConfig(
        level=logging.DEBUG if args.verbose else logging.INFO,
        format="%(asctime)s %(levelname)s %(name)s: %(message)s",
    )
    if not args.verbose:
        for noisy in ("offline_protocol_sdk", "zeroconf", "aiohttp"):
            logging.getLogger(noisy).setLevel(logging.WARNING)

    from .app import App
    from .engine import store_key
    from .platform.base import Gate, Platform

    profile = "virtual" if args.virtual and args.profile == "default" else args.profile

    def make(gate: Gate) -> Platform:
        if args.virtual:
            from .platform.fake import FakePlatform

            return FakePlatform(args.virtual_os)
        if sys.platform == "darwin":
            from .platform.macos import MacPlatform

            return MacPlatform(gate)
        if sys.platform == "win32":
            from .platform.windows import WindowsPlatform

            return WindowsPlatform(gate)
        raise SystemExit("hopdesk runs on macOS and Windows; try --virtual here")

    name = args.name or ("Pretend computer" if args.virtual else None)
    app = App(
        make, data_dir(profile), store_key(profile), profile=profile, name=name, peers=args.peer
    )
    for sign in (signal.SIGINT, signal.SIGTERM):
        signal.signal(sign, lambda *_: app.quit())
    app.run()
    return 0


class _Problem(Exception):
    pass


class _Client:
    def __init__(self, profile: str) -> None:
        try:
            raw = json.loads((data_dir(profile) / "runtime.json").read_text("utf-8"))
        except (OSError, ValueError):
            raise _Problem("hopdesk is not running. Start it with: hopdesk run") from None
        self._base, self._token = f"http://127.0.0.1:{raw['port']}", raw["token"]

    @property
    def page(self) -> str:
        return f"{self._base}/#{self._token}"

    def __call__(self, action: str | None = None, **body: Any) -> dict[str, Any]:
        request = urllib.request.Request(
            f"{self._base}/api/{action or 'state'}",
            data=None if action is None else json.dumps(body).encode(),
            headers={"X-Hopdesk-Token": self._token, "Content-Type": "application/json"},
        )
        # No proxy: this never leaves the computer.
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        try:
            with opener.open(request, timeout=90) as answer:
                return json.load(answer)
        except urllib.error.HTTPError as exc:
            try:
                raise _Problem(json.load(exc)["error"]) from None
            except (ValueError, KeyError):
                raise _Problem(f"hopdesk answered {exc.code}") from None
        except OSError:
            raise _Problem("hopdesk is not running. Start it with: hopdesk run") from None


def _find(state: dict[str, Any], wanted: str | None) -> str:
    others = [d for d in state["devices"] if not d["this"]]
    if wanted is None:
        others = [d for d in others if d["state"] == "connected"]
    else:
        others = [
            d for d in others if d["address"] == wanted or d["name"].lower() == wanted.lower()
        ]
    if len(others) != 1:
        names = ", ".join(d["name"] for d in state["devices"] if not d["this"]) or "none"
        raise _Problem(f"name one device. Linked: {names}")
    return others[0]["address"]


def _ask(args: argparse.Namespace) -> int:
    call = _Client(args.profile)
    match args.command:
        case "settings":
            webbrowser.open(call.page)
        case "status":
            state = call()
            print(state["status"])
            for d in state["devices"]:
                print(f"  {d['name']}: {'this device' if d['this'] else d['state']}")
            if state["permission"]:
                print(state["permission"])
        case "code":
            print(call("code")["code"]["text"])
            print("On the other device: hopdesk link CODE. It works once, for ten minutes.", file=sys.stderr)
        case "link":
            call("link", code=args.code)
            print("Asked the other device. `hopdesk status` shows it once it is linked.")
        case "unlink":
            call("unlink", address=_find(call(), args.device))
        case "speedtest":
            address = _find(call(), args.device)
            report = call("speedtest", address=address, seconds=args.seconds)["report"]
            for name in ("pointer", "keys"):
                s = report[name]
                print(
                    f"{name:8} sent {s['sent']}, echoed {s['echoed']}, round trip "
                    f"p50 {s['p50_ms']} ms, p95 {s['p95_ms']} ms, p99 {s['p99_ms']} ms, "
                    f"max {s['max_ms']} ms"
                )
            print(f"cpu here {report['cpu_percent']}%")
            print("met" if report["met"] else "MISSED", "the target: pointer p95 under 20 ms")
        case "back" | "quit":
            call(args.command)
    return 0
