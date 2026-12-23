"""Where the screens stand, and what the pointer runs into. Pure.

Each device reports its monitors in its own pixels. A device is placed as one
piece, at an offset in shared units: a device pixel divided by the scale of
its main monitor, so a 4K screen at 200% is as wide here as it looks.
"""

from __future__ import annotations

from collections.abc import Iterable, Mapping
from dataclasses import dataclass

#: How far apart, in shared units, two devices may stand and still touch.
GAP = 4.0


@dataclass(frozen=True)
class Monitor:
    x: int
    y: int
    w: int
    h: int
    scale: float = 1.0

    def clamp(self, x: float, y: float, inset: int = 0) -> tuple[int, int]:
        return (
            round(min(max(x, self.x + inset), self.x + self.w - 1 - inset)),
            round(min(max(y, self.y + inset), self.y + self.h - 1 - inset)),
        )

    def distance(self, x: float, y: float) -> float:
        dx = max(self.x - x, 0, x - (self.x + self.w - 1))
        dy = max(self.y - y, 0, y - (self.y + self.h - 1))
        return dx * dx + dy * dy


def nearest(monitors: Iterable[Monitor], x: float, y: float) -> Monitor:
    return min(monitors, key=lambda m: m.distance(x, y))


@dataclass(frozen=True)
class _Rect:
    device: str
    left: float
    top: float
    right: float
    bottom: float

    def holds(self, x: float, y: float, slack: float = 0) -> bool:
        return (
            self.left - slack <= x < self.right + slack
            and self.top - slack <= y < self.bottom + slack
        )


@dataclass(frozen=True)
class Spot:
    """A point on a device, in that device's own pixels."""

    device: str
    x: float
    y: float


class Desk:
    def __init__(
        self,
        screens: Mapping[str, tuple[Monitor, ...]],
        places: Mapping[str, tuple[float, float]],
    ) -> None:
        self.screens = {d: tuple(m) for d, m in screens.items() if m}
        self.places = {d: tuple(p) for d, p in places.items()}
        for device in self.screens:
            if device not in self.places:
                self.places[device] = self._free_place()
        self._rects = [r for d in self.screens for r in self._rects_of(d)]

    def scale(self, device: str) -> float:
        """Device pixels to a shared unit: its main monitor's scale. The main
        monitor is the one that holds the origin."""
        return nearest(self.screens[device], 0, 0).scale

    def size(self, device: str) -> tuple[float, float]:
        rects = self._rects_of(device)
        return (
            max(r.right for r in rects) - min(r.left for r in rects),
            max(r.bottom for r in rects) - min(r.top for r in rects),
        )

    def _free_place(self) -> tuple[float, float]:
        """Right of everything placed so far, tops level."""
        placed = [d for d in self.screens if d in self.places]
        if not placed:
            return (0.0, 0.0)
        last = max(placed, key=lambda d: self.places[d][0] + self.size(d)[0])
        return (self.places[last][0] + self.size(last)[0], self.places[last][1])

    def _corner(self, device: str) -> tuple[int, int]:
        monitors = self.screens[device]
        return min(m.x for m in monitors), min(m.y for m in monitors)

    def _to_shared(self, spot: Spot) -> tuple[float, float]:
        s, (cx, cy) = self.scale(spot.device), self._corner(spot.device)
        ox, oy = self.places[spot.device]
        return ox + (spot.x - cx) / s, oy + (spot.y - cy) / s

    def _to_device(self, device: str, x: float, y: float) -> Spot:
        s, (cx, cy) = self.scale(device), self._corner(device)
        ox, oy = self.places[device]
        return Spot(device, (x - ox) * s + cx, (y - oy) * s + cy)

    def _rects_of(self, device: str) -> list[_Rect]:
        out = []
        for m in self.screens[device]:
            left, top = self._to_shared(Spot(device, m.x, m.y))
            right, bottom = self._to_shared(Spot(device, m.x + m.w, m.y + m.h))
            out.append(_Rect(device, left, top, right, bottom))
        return out

    def outline(self, device: str) -> list[tuple[float, float, float, float]]:
        """Its monitors as x, y, width, height in shared units, measured from
        where the device is placed."""
        ox, oy = self.places[device]
        return [
            (r.left - ox, r.top - oy, r.right - r.left, r.bottom - r.top)
            for r in self._rects_of(device)
        ]

    def step(self, spot: Spot, dx: float, dy: float, *, stay: bool = False) -> Spot:
        """Move by ``dx, dy`` shared units and return where that ends. The
        pointer goes to another monitor or device only through an edge they
        share, and slides along an edge with nothing past it. ``stay`` keeps
        it on this device, as during a drag."""
        x, y = self._to_shared(spot)
        own = [r for r in self._rects if r.device == spot.device]
        here = min(
            own,
            key=lambda r: max(r.left - x, 0, x - r.right) + max(r.top - y, 0, y - r.bottom),
        )
        edge = 1 / self.scale(spot.device)
        x = min(max(x, here.left), here.right - edge)
        y = min(max(y, here.top), here.bottom - edge)

        for _ in range(16):
            if here.holds(x + dx, y + dy):
                x, y = x + dx, y + dy
                break
            # The first edge the path meets, and how far along the path it is.
            tx = (here.right - x) / dx if dx > 0 else (here.left - x) / dx if dx < 0 else 2
            ty = (here.bottom - y) / dy if dy > 0 else (here.top - y) / dy if dy < 0 else 2
            t = min(max(min(tx, ty), 0), 1)
            across = tx <= ty
            edge = 1 / self.scale(here.device)
            hx = min(max(x + dx * t, here.left), here.right - edge)
            hy = min(max(y + dy * t, here.top), here.bottom - edge)
            px, py = hx, hy
            if across:
                px = here.right + 0.01 if dx > 0 else here.left - 0.01
            else:
                py = here.bottom + 0.01 if dy > 0 else here.top - 0.01
            dx, dy = dx * (1 - t), dy * (1 - t)
            past = self._at(here, px, py, stay)
            if past is None:
                x, y = hx, hy
                if across:
                    dx = 0
                else:
                    dy = 0
                continue
            here, edge = past, 1 / self.scale(past.device)
            x = min(max(px, here.left), here.right - edge)
            y = min(max(py, here.top), here.bottom - edge)
        return self._to_device(here.device, x, y)

    def _at(self, here: _Rect, x: float, y: float, stay: bool) -> _Rect | None:
        for r in self._rects:
            if r.device == here.device and r != here and r.holds(x, y):
                return r
        if stay:
            return None
        for r in self._rects:
            if r.device != here.device and r.holds(x, y):
                return r
        for r in self._rects:
            if r.device != here.device and r.holds(x, y, GAP):
                return r
        return None
