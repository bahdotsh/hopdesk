//! How long input takes, measured as round trips over the real link.
//!
//! Two clocks do not agree, so nothing here is a one-way delay. The other
//! device's app echoes each frame as soon as it hears it.

use std::sync::mpsc::SyncSender;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use hopdesk_core::wire::{Frame, LATEST_PING};
use hopdesk_net::Links;
use serde_json::{json, Value};

use crate::os::cpu_time;

const POINTER_HZ: f64 = 125.0;
const KEY_HZ: f64 = 10.0;
const TARGET_MS: f64 = 20.0;

pub type Answer = Result<Value, String>;

/// A clock for stamps, which only this process reads back.
fn nanos() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

fn send(links: &mut Links, peer: &str, frame: &Frame, reliable: bool) {
    if reliable {
        links.reliable(peer, frame);
    } else {
        links.latest(peer, LATEST_PING, frame);
    }
}

#[derive(Default)]
struct Series {
    /// Seconds, by number. An echo that came twice counts once.
    trips: Vec<Option<f64>>,
}

impl Series {
    fn report(&self) -> (Value, Option<f64>) {
        let mut ms: Vec<f64> = self.trips.iter().flatten().map(|s| s * 1000.0).collect();
        ms.sort_by(f64::total_cmp);
        let at = |q: f64| {
            let i = ((q * ms.len() as f64) as usize).min(ms.len().saturating_sub(1));
            (ms.get(i).copied().unwrap_or(0.0) * 100.0).round() / 100.0
        };
        let value = json!({
            "sent": self.trips.len(), "echoed": ms.len(), "p50_ms": at(0.50),
            "p95_ms": at(0.95), "p99_ms": at(0.99), "max_ms": at(1.0),
        });
        (value, (!ms.is_empty()).then(|| at(0.95)))
    }
}

/// One test under way.
pub struct SpeedTest {
    peer: String,
    length: Duration,
    start: Instant,
    cpu: Duration,
    /// How long it took and the CPU time used, once all is sent.
    sent: Option<(Duration, Duration)>,
    pointer: Series,
    keys: Series,
    done: SyncSender<Answer>,
}

impl SpeedTest {
    pub fn new(peer: String, length: Duration, done: SyncSender<Answer>) -> SpeedTest {
        SpeedTest {
            peer,
            length,
            start: Instant::now(),
            cpu: cpu_time(),
            sent: None,
            pointer: Series::default(),
            keys: Series::default(),
            done,
        }
    }

    pub fn next(&self) -> Instant {
        match self.sent {
            Some((took, _)) => self.start + took + Duration::from_secs(1), // the last echoes
            None => {
                self.start + Duration::from_secs_f64(self.pointer.trips.len() as f64 / POINTER_HZ)
            }
        }
    }

    /// Sends what is due. Whether the test is over.
    pub fn tick(&mut self, now: Instant, links: &mut Links) -> bool {
        if now < self.next() {
            return false;
        }
        if !links.is_up(&self.peer) {
            let _ = self.done.send(Err("the connection was lost".into()));
            return true;
        }
        if self.sent.is_some() {
            let _ = self.done.send(Ok(self.report()));
            return true;
        }
        let elapsed = now - self.start;
        if elapsed >= self.length {
            self.sent = Some((elapsed, cpu_time().saturating_sub(self.cpu)));
            return false;
        }
        for (series, hz, reliable) in
            [(&mut self.pointer, POINTER_HZ, false), (&mut self.keys, KEY_HZ, true)]
        {
            if series.trips.len() as f64 <= elapsed.as_secs_f64() * hz {
                let n = series.trips.len() as u32;
                series.trips.push(None);
                let ping = Frame::Ping { echo: false, reliable, n, stamp: nanos() };
                send(links, &self.peer, &ping, reliable);
            }
        }
        false
    }

    fn report(&self) -> Value {
        let (took, cpu) = self.sent.unwrap_or_default();
        let ((pointer, p95), (keys, _)) = (self.pointer.report(), self.keys.report());
        let percent = 100.0 * cpu.as_secs_f64() / took.as_secs_f64().max(0.001);
        json!({
            "seconds": (took.as_secs_f64() * 10.0).round() / 10.0,
            "pointer": pointer,
            "keys": keys,
            "cpu_percent": (percent * 10.0).round() / 10.0,
            "met": p95.is_some_and(|ms| ms < TARGET_MS),
            "target_ms": TARGET_MS,
        })
    }
}

/// Answers another device's ping, or notes the echo of one of ours.
pub fn on_ping(
    test: Option<&mut SpeedTest>,
    links: &mut Links,
    peer: &str,
    (echo, reliable, n, stamp): (bool, bool, u32, u64),
) {
    if !echo {
        return send(links, peer, &Frame::Ping { echo: true, reliable, n, stamp }, reliable);
    }
    let Some(test) = test.filter(|test| test.peer == peer) else {
        return;
    };
    let series = if reliable { &mut test.keys } else { &mut test.pointer };
    if let Some(trip @ None) = series.trips.get_mut(n as usize) {
        *trip = Some(nanos().saturating_sub(stamp) as f64 / 1e9);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_counts_what_was_lost() {
        let trips = (1..=100).map(|n| Some(f64::from(n) / 1000.0));
        let mut series = Series { trips: trips.collect() };
        series.trips.push(None);
        let (value, p95) = series.report();
        assert_eq!((&value["sent"], &value["echoed"]), (&json!(101), &json!(100)));
        assert_eq!((&value["p50_ms"], p95), (&json!(51.0), Some(96.0)));
        assert_eq!(value["max_ms"], json!(100.0));
        assert_eq!(Series::default().report().1, None);
    }
}
