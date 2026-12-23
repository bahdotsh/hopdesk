//! Where the screens stand, and what the pointer runs into.
//!
//! Each device reports its monitors in its own pixels. A device is placed as
//! one piece, at an offset in shared units: a device pixel divided by the
//! scale of its main monitor, so a 4K screen at 200% is as wide here as it
//! looks.

use std::collections::BTreeMap;

pub use crate::wire::Screen as Monitor;

/// How far apart, in shared units, two devices may stand and still touch.
pub const GAP: f64 = 4.0;

impl Monitor {
    pub fn new(x: i32, y: i32, w: i32, h: i32, scale: f64) -> Self {
        Monitor { x, y, w, h, scale }
    }

    /// The nearest pixel at least `inset` from this monitor's edges.
    pub fn clamp(&self, x: f64, y: f64, inset: i32) -> (i32, i32) {
        let within = |v: f64, start: i32, len: i32| {
            let (low, high) = (start + inset, start + len - 1 - inset);
            v.max(low as f64).min(high as f64).round_ties_even() as i32
        };
        (within(x, self.x, self.w), within(y, self.y, self.h))
    }

    /// Squared, and zero inside.
    pub fn distance(&self, x: f64, y: f64) -> f64 {
        let past = |v: f64, start: i32, len: i32| {
            (start as f64 - v).max(0.0).max(v - (start + len - 1) as f64)
        };
        let (dx, dy) = (past(x, self.x, self.w), past(y, self.y, self.h));
        dx * dx + dy * dy
    }
}

pub fn nearest(monitors: &[Monitor], x: f64, y: f64) -> Option<&Monitor> {
    monitors.iter().min_by(|a, b| a.distance(x, y).total_cmp(&b.distance(x, y)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

/// A point on a device, in that device's own pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Spot {
    pub device: String,
    pub x: f64,
    pub y: f64,
}

impl Spot {
    pub fn new(device: impl Into<String>, x: f64, y: f64) -> Self {
        Spot { device: device.into(), x, y }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    device: usize,
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl Rect {
    fn holds(&self, x: f64, y: f64, slack: f64) -> bool {
        self.left - slack <= x
            && x < self.right + slack
            && self.top - slack <= y
            && y < self.bottom + slack
    }

    /// The nearest point inside, `edge` short of the far sides.
    fn inside(&self, x: f64, y: f64, edge: f64) -> (f64, f64) {
        (x.max(self.left).min(self.right - edge), y.max(self.top).min(self.bottom - edge))
    }
}

#[derive(Clone, Debug)]
struct Device {
    name: String,
    monitors: Vec<Monitor>,
    /// Device pixels to a shared unit: its main monitor's scale. The main
    /// monitor is the one that holds the origin.
    scale: f64,
    /// The top left of its monitors, in its pixels.
    corner: (f64, f64),
    place: (f64, f64),
}

impl Device {
    fn to_shared(&self, x: f64, y: f64) -> (f64, f64) {
        (
            self.place.0 + (x - self.corner.0) / self.scale,
            self.place.1 + (y - self.corner.1) / self.scale,
        )
    }

    fn to_pixels(&self, x: f64, y: f64) -> (f64, f64) {
        (
            (x - self.place.0) * self.scale + self.corner.0,
            (y - self.place.1) * self.scale + self.corner.1,
        )
    }

    fn rects(&self, device: usize) -> impl Iterator<Item = Rect> + '_ {
        self.monitors.iter().map(move |m| {
            let (left, top) = self.to_shared(m.x as f64, m.y as f64);
            let (right, bottom) = self.to_shared((m.x + m.w) as f64, (m.y + m.h) as f64);
            Rect { device, left, top, right, bottom }
        })
    }

    fn size(&self) -> (f64, f64) {
        let right = self.monitors.iter().map(|m| m.x + m.w).max().unwrap_or(0) as f64;
        let bottom = self.monitors.iter().map(|m| m.y + m.h).max().unwrap_or(0) as f64;
        ((right - self.corner.0) / self.scale, (bottom - self.corner.1) / self.scale)
    }
}

pub type Places = BTreeMap<String, (f64, f64)>;

#[derive(Clone, Debug, Default)]
pub struct Desk {
    devices: Vec<Device>,
    rects: Vec<Rect>,
}

impl Desk {
    /// `screens` in the order devices without a place are to be placed. Each
    /// of those goes right of everything placed so far, tops level.
    pub fn new(screens: &[(String, Vec<Monitor>)], places: &Places) -> Desk {
        let mut devices: Vec<Device> = Vec::new();
        for (name, monitors) in screens {
            let Some(main) = nearest(monitors, 0.0, 0.0) else { continue };
            let left = monitors.iter().map(|m| m.x).min().unwrap_or(0);
            let top = monitors.iter().map(|m| m.y).min().unwrap_or(0);
            devices.push(Device {
                name: name.clone(),
                scale: main.scale,
                corner: (left as f64, top as f64),
                place: places.get(name).copied().unwrap_or((0.0, 0.0)),
                monitors: monitors.clone(),
            });
        }
        let mut placed: Vec<bool> = devices.iter().map(|d| places.contains_key(&d.name)).collect();
        for i in 0..devices.len() {
            if placed[i] {
                continue;
            }
            let last = devices
                .iter()
                .zip(&placed)
                .filter(|(_, placed)| **placed)
                .map(|(d, _)| (d.place.0 + d.size().0, d.place.1))
                .reduce(|a, b| if b.0 > a.0 { b } else { a });
            devices[i].place = last.unwrap_or((0.0, 0.0));
            placed[i] = true;
        }
        let rects = devices.iter().enumerate().flat_map(|(i, d)| d.rects(i)).collect();
        Desk { devices, rects }
    }

    fn device(&self, name: &str) -> Option<&Device> {
        self.devices.iter().find(|d| d.name == name)
    }

    pub fn has(&self, device: &str) -> bool {
        self.device(device).is_some()
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.devices.iter().map(|d| d.name.as_str())
    }

    pub fn monitors(&self, device: &str) -> &[Monitor] {
        self.device(device).map_or(&[], |d| &d.monitors)
    }

    pub fn place(&self, device: &str) -> Option<(f64, f64)> {
        self.device(device).map(|d| d.place)
    }

    pub fn scale(&self, device: &str) -> f64 {
        self.device(device).map_or(1.0, |d| d.scale)
    }

    pub fn size(&self, device: &str) -> (f64, f64) {
        self.device(device).map_or((0.0, 0.0), Device::size)
    }

    /// A device's monitors as x, y, width, height in shared units, measured
    /// from where the device is placed.
    pub fn outline(&self, device: &str) -> Vec<(f64, f64, f64, f64)> {
        let Some(i) = self.devices.iter().position(|d| d.name == device) else { return vec![] };
        let (ox, oy) = self.devices[i].place;
        self.devices[i]
            .rects(i)
            .map(|r| (r.left - ox, r.top - oy, r.right - r.left, r.bottom - r.top))
            .collect()
    }

    /// The sides of this device's monitors that have another device past some
    /// part of them, for systems that must know before the pointer gets there.
    pub fn open_sides(&self, device: &str) -> Vec<(Monitor, Side)> {
        let Some(me) = self.devices.iter().position(|d| d.name == device) else { return vec![] };
        let others = || self.rects.iter().filter(|r| r.device != me);
        let mut found = Vec::new();
        for (monitor, here) in self.devices[me].monitors.iter().zip(self.devices[me].rects(me)) {
            for side in [Side::Left, Side::Right, Side::Top, Side::Bottom] {
                let touches = |r: &Rect| {
                    let apart = match side {
                        Side::Left => here.left - r.right,
                        Side::Right => r.left - here.right,
                        Side::Top => here.top - r.bottom,
                        Side::Bottom => r.top - here.bottom,
                    };
                    let level = match side {
                        Side::Left | Side::Right => r.top < here.bottom && here.top < r.bottom,
                        Side::Top | Side::Bottom => r.left < here.right && here.left < r.right,
                    };
                    apart.abs() <= GAP && level
                };
                if others().any(touches) {
                    found.push((*monitor, side));
                }
            }
        }
        found
    }

    /// Moves by `dx, dy` shared units and returns where that ends. The pointer
    /// goes to another monitor or device only through an edge they share, and
    /// slides along an edge with nothing past it. `stay` keeps it on this
    /// device, as during a drag.
    pub fn step(&self, spot: &Spot, mut dx: f64, mut dy: f64, stay: bool) -> Spot {
        let Some(start) = self.devices.iter().position(|d| d.name == spot.device) else {
            return spot.clone();
        };
        let (mut x, mut y) = self.devices[start].to_shared(spot.x, spot.y);
        let away = |r: &Rect| {
            (r.left - x).max(0.0).max(x - r.right) + (r.top - y).max(0.0).max(y - r.bottom)
        };
        let own = self.rects.iter().filter(|r| r.device == start);
        let Some(mut here) = own.min_by(|a, b| away(a).total_cmp(&away(b))).copied() else {
            return spot.clone();
        };
        let edge = |r: &Rect| 1.0 / self.devices[r.device].scale;
        (x, y) = here.inside(x, y, edge(&here));

        for _ in 0..16 {
            if here.holds(x + dx, y + dy, 0.0) {
                (x, y) = (x + dx, y + dy);
                break;
            }
            // The first edge the path meets, and how far along the path it is.
            let along = |v: f64, d: f64, low: f64, high: f64| match d {
                d if d > 0.0 => (high - v) / d,
                d if d < 0.0 => (low - v) / d,
                _ => 2.0,
            };
            let tx = along(x, dx, here.left, here.right);
            let ty = along(y, dy, here.top, here.bottom);
            let t = tx.min(ty).clamp(0.0, 1.0);
            let across = tx <= ty;
            let (hx, hy) = here.inside(x + dx * t, y + dy * t, edge(&here));
            let (mut px, mut py) = (hx, hy);
            if across {
                px = if dx > 0.0 { here.right + 0.01 } else { here.left - 0.01 };
            } else {
                py = if dy > 0.0 { here.bottom + 0.01 } else { here.top - 0.01 };
            }
            (dx, dy) = (dx * (1.0 - t), dy * (1.0 - t));
            match self.at(&here, px, py, stay) {
                Some(past) => {
                    here = past;
                    (x, y) = here.inside(px, py, edge(&here));
                }
                None => {
                    (x, y) = (hx, hy);
                    if across {
                        dx = 0.0;
                    } else {
                        dy = 0.0;
                    }
                }
            }
        }
        let device = &self.devices[here.device];
        let (x, y) = device.to_pixels(x, y);
        Spot { device: device.name.clone(), x, y }
    }

    /// What is just past an edge: this device's own monitors first, then
    /// another device there, then one within [`GAP`].
    fn at(&self, here: &Rect, x: f64, y: f64, stay: bool) -> Option<Rect> {
        let own = |r: &&Rect| r.device == here.device && *r != here && r.holds(x, y, 0.0);
        let other = |slack| move |r: &&Rect| r.device != here.device && r.holds(x, y, slack);
        let found = self.rects.iter().find(own);
        if found.is_some() || stay {
            return found.copied();
        }
        self.rects.iter().find(other(0.0)).or_else(|| self.rects.iter().find(other(GAP))).copied()
    }
}
