"""Start at login: a LaunchAgent on macOS, the Run key on Windows. Both belong
to this user and need no administrator."""

from __future__ import annotations

import plistlib
import sys
from pathlib import Path

LABEL = "org.hopdesk.agent"


def _agent() -> Path:
    return Path.home() / "Library" / "LaunchAgents" / f"{LABEL}.plist"


_RUN = r"Software\Microsoft\Windows\CurrentVersion\Run"


def enabled() -> bool:
    if sys.platform == "darwin":
        return _agent().exists()
    if sys.platform == "win32":
        import winreg

        try:
            with winreg.OpenKey(winreg.HKEY_CURRENT_USER, _RUN) as key:
                winreg.QueryValueEx(key, "hopdesk")
            return True
        except OSError:
            return False
    return False


def set_enabled(on: bool) -> None:
    """From the next login. The running app is left as it is."""
    if sys.platform == "darwin":
        path = _agent()
        if not on:
            path.unlink(missing_ok=True)
            return
        command = [sys.executable, "run"]
        if not getattr(sys, "frozen", False):
            command = [sys.executable, "-m", "hopdesk", "run"]
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(
            plistlib.dumps(
                {
                    "Label": LABEL,
                    "ProgramArguments": command,
                    "RunAtLoad": True,
                    "ProcessType": "Interactive",
                    "LimitLoadToSessionType": "Aqua",
                }
            )
        )
    elif sys.platform == "win32":
        import winreg

        from .platform.windows import program

        with winreg.CreateKey(winreg.HKEY_CURRENT_USER, _RUN) as key:
            if on:
                winreg.SetValueEx(key, "hopdesk", 0, winreg.REG_SZ, program())
            else:
                try:
                    winreg.DeleteValue(key, "hopdesk")
                except FileNotFoundError:
                    pass
    else:
        raise RuntimeError("start at login works on macOS and Windows")
