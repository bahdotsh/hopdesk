"""What is kept between runs. Never a keystroke and never the clipboard."""

from __future__ import annotations

import json
import math
import os
import sys
import tempfile
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any


def data_dir(profile: str) -> Path:
    override = os.environ.get("HOPDESK_HOME")
    if override:
        base = Path(override)
    elif sys.platform == "win32":
        base = Path(os.environ["LOCALAPPDATA"]) / "hopdesk"
    elif sys.platform == "darwin":
        base = Path.home() / "Library" / "Application Support" / "hopdesk"
    else:
        base = Path.home() / ".local" / "share" / "hopdesk"
    return base / profile


def write_private(path: Path, value: Any) -> None:
    """Replace ``path`` in one step, readable by this user only."""
    path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    fd, temp = tempfile.mkstemp(dir=path.parent)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            json.dump(value, f, indent=1)
        os.replace(temp, path)
    except BaseException:
        os.unlink(temp)
        raise


def valid_places(value: Any) -> dict[str, tuple[float, float]] | None:
    if not isinstance(value, dict) or len(value) > 16:
        return None
    out = {}
    for device, place in value.items():
        try:
            x, y = (float(v) for v in place)
        except (TypeError, ValueError):
            return None
        if not (math.isfinite(x) and math.isfinite(y) and max(abs(x), abs(y)) < 1e6):
            return None
        out[str(device)] = (x, y)
    return out


@dataclass
class Config:
    #: Where each device stands, shared by all of them. The greater revision
    #: wins, then the greater address.
    places: dict[str, tuple[float, float]] = field(default_factory=dict)
    revision: int = 0
    revised_by: str = ""
    #: The last known screens of each device, to draw it while it is away.
    screens: dict[str, list] = field(default_factory=dict)
    clipboard: bool = True
    shortcuts: bool = True
    #: More apps to treat as terminals: bundle ids or program names.
    terminals: list[str] = field(default_factory=list)

    @classmethod
    def load(cls, path: Path) -> Config:
        try:
            raw = json.loads(path.read_text("utf-8"))
        except (OSError, ValueError):
            return cls()
        if not isinstance(raw, dict):
            return cls()
        out = cls()
        for name, default in asdict(out).items():
            if isinstance(raw.get(name), type(default)):
                setattr(out, name, raw[name])
        out.places = valid_places(out.places) or {}
        return out

    def save(self, path: Path) -> None:
        write_private(path, asdict(self))
