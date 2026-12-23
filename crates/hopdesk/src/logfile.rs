//! The log: standard error, and a file for when nobody sees that. Never a
//! keystroke and never the clipboard.

use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use log::{Level, LevelFilter, Log, Metadata, Record};

use crate::lock;

const KEEP: u64 = 1024 * 1024;

struct Logger {
    file: Mutex<Option<(File, u64)>>,
    level: LevelFilter,
}

impl Log for Logger {
    fn enabled(&self, about: &Metadata) -> bool {
        // Other crates may put more in their finer messages than belongs here.
        let ours = about.target().starts_with("hopdesk");
        about.level() <= if ours { self.level } else { LevelFilter::Warn }
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        let level = match record.level() {
            Level::Error => "error",
            Level::Warn => "warning",
            Level::Info => "info",
            Level::Debug | Level::Trace => "debug",
        };
        let line = format!("{} {level} {}\n", stamp(now), record.args());
        let _ = std::io::stderr().write_all(line.as_bytes());
        if let Some((file, size)) = &mut *lock(&self.file) {
            if *size < KEEP && file.write_all(line.as_bytes()).is_ok() {
                *size += line.len() as u64;
            }
        }
    }

    fn flush(&self) {}
}

/// Time since 1970 as a date and a time in UTC.
fn stamp(since: Duration) -> String {
    let (seconds, ms) = (since.as_secs(), since.subsec_millis());
    let (days, rest) = (seconds / 86400, seconds % 86400);
    // Howard Hinnant's civil_from_days, for years after 1970.
    let z = days + 719_468;
    let (era, day) = (z / 146_097, z % 146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let shifted = (5 * day + 2) / 153;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    let year = year + era * 400 + u64::from(month <= 2);
    let day = day - (153 * shifted + 2) / 5 + 1;
    let (hour, minute, second) = (rest / 3600, rest / 60 % 60, rest % 60);
    format!("{year}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{ms:03}Z")
}

/// Starts logging to `root/hopdesk.log`; the last run's is kept beside it.
pub fn start(root: &Path, verbose: bool) {
    let path = root.join("hopdesk.log");
    let _ = std::fs::rename(&path, root.join("hopdesk.old.log"));
    let file = File::create(&path).ok().map(|file| (file, 0));
    let level = if verbose { LevelFilter::Debug } else { LevelFilter::Info };
    let logger = Logger { file: Mutex::new(file), level };
    if log::set_boxed_logger(Box::new(logger)).is_ok() {
        log::set_max_level(level);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn dates_are_right() {
        let stamp = |ms| super::stamp(std::time::Duration::from_millis(ms));
        assert_eq!(stamp(7), "1970-01-01T00:00:00.007Z");
        assert_eq!(stamp(951_782_399_000), "2000-02-28T23:59:59.000Z");
        assert_eq!(stamp(951_782_400_000), "2000-02-29T00:00:00.000Z");
        assert_eq!(stamp(1_798_761_599_999), "2026-12-31T23:59:59.999Z");
    }
}
