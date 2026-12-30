//! What is kept between runs. Never a keystroke and never the clipboard.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use hopdesk_core::layout::{Monitor, Places};
use serde_json::{json, Value};

const MAX_DEVICES: usize = 16;

pub fn data_dir(profile: &str) -> io::Result<PathBuf> {
    let var = |name| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = match var("HOPDESK_HOME") {
        Some(base) => Some(base),
        None if cfg!(windows) => var("LOCALAPPDATA").map(|d| d.join("hopdesk")),
        None if cfg!(target_os = "macos") => {
            var("HOME").map(|d| d.join("Library/Application Support/hopdesk"))
        }
        None => var("HOME").map(|d| d.join(".local/share/hopdesk")),
    };
    base.map(|base| base.join(profile))
        .ok_or_else(|| io::Error::other("this user has no home folder"))
}

pub fn make_private_dir(path: &Path) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

/// Replaces `path` in one step, readable by this user only.
pub fn write_private(path: &Path, value: &Value) -> io::Result<()> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    make_private_dir(dir)?;
    let n = COUNT.fetch_add(1, Ordering::Relaxed);
    let temp = dir.join(format!(".new-{}-{n}", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let done = options.open(&temp).and_then(|mut file| {
        file.write_all(&serde_json::to_vec_pretty(value)?)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)
    });
    if done.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    done
}

/// An arrangement from the settings page or another device.
pub fn valid_places(value: &Value) -> Option<Places> {
    let map = value.as_object().filter(|map| map.len() <= MAX_DEVICES)?;
    let mut out = Places::new();
    for (device, place) in map {
        let [x, y] = place.as_array()?.as_slice() else {
            return None;
        };
        let (x, y) = (x.as_f64()?, y.as_f64()?);
        if x.abs().max(y.abs()) >= 1e6 {
            return None;
        }
        out.insert(device.clone(), (x, y));
    }
    Some(out)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// Where each device stands, shared by all of them. The greater revision
    /// wins, then the greater address.
    pub places: Places,
    pub revision: i64,
    pub revised_by: String,
    /// The last known screens of each device, to draw it while it is away.
    pub screens: BTreeMap<String, Vec<Monitor>>,
    pub clipboard: bool,
    /// Files can be dragged across, if copied ones may go too.
    pub drag: bool,
    pub shortcuts: bool,
    /// The pointer stays on this device, as for a game.
    pub locked: bool,
    /// Devices nearby may ask to be linked with this one.
    pub requests: bool,
    /// More apps to treat as terminals: bundle ids or program names.
    pub terminals: Vec<String>,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            places: Places::new(),
            revision: 0,
            revised_by: String::new(),
            screens: BTreeMap::new(),
            clipboard: true,
            drag: false,
            shortcuts: true,
            locked: false,
            requests: true,
            terminals: Vec::new(),
        }
    }
}

fn monitor(value: &Value) -> Option<Monitor> {
    let [x, y, w, h, scale] = value.as_array()?.as_slice() else {
        return None;
    };
    let int = |v: &Value| i32::try_from(v.as_i64()?).ok();
    let scale = scale.as_f64().filter(|s| *s > 0.0)?;
    Some(Monitor::new(int(x)?, int(y)?, int(w)?, int(h)?, scale))
}

impl Config {
    /// What can be read of the file. One bad value costs only itself.
    pub fn load(path: &Path) -> Config {
        let raw = std::fs::read(path).unwrap_or_default();
        let raw: Value = serde_json::from_slice(&raw).unwrap_or_default();
        let new = Config::default();
        let screens = raw["screens"].as_object().into_iter().flatten();
        let terminals = raw["terminals"].as_array().into_iter().flatten();
        Config {
            places: valid_places(&raw["places"]).unwrap_or_default(),
            revision: raw["revision"].as_i64().unwrap_or(0),
            revised_by: raw["revised_by"].as_str().unwrap_or_default().to_owned(),
            screens: screens
                .filter_map(|(device, list)| {
                    let list: Option<Vec<_>> = list.as_array()?.iter().map(monitor).collect();
                    Some((device.clone(), list.filter(|l| !l.is_empty())?))
                })
                .collect(),
            clipboard: raw["clipboard"].as_bool().unwrap_or(new.clipboard),
            drag: raw["drag"].as_bool().unwrap_or(new.drag),
            shortcuts: raw["shortcuts"].as_bool().unwrap_or(new.shortcuts),
            locked: raw["locked"].as_bool().unwrap_or(new.locked),
            requests: raw["requests"].as_bool().unwrap_or(new.requests),
            terminals: terminals.filter_map(Value::as_str).map(str::to_owned).collect(),
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let screens = self.screens.iter().map(|(device, list)| {
            let list = list.iter().map(|m| json!([m.x, m.y, m.w, m.h, m.scale]));
            (device.clone(), list.collect::<Value>())
        });
        write_private(
            path,
            &json!({
                "places": self.places,
                "revision": self.revision,
                "revised_by": self.revised_by,
                "screens": screens.collect::<serde_json::Map<_, _>>(),
                "clipboard": self.clipboard,
                "drag": self.drag,
                "shortcuts": self.shortcuts,
                "locked": self.locked,
                "requests": self.requests,
                "terminals": self.terminals,
            }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_restart_and_only_this_user_reads_them() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p/config.json");
        let mut config = Config {
            revision: 7,
            revised_by: "off1".into(),
            shortcuts: false,
            requests: false,
            terminals: vec!["a.b".into()],
            ..Config::default()
        };
        config.places.insert("off1".into(), (-3.5, 2.0));
        let screens = vec![Monitor::new(-5, 0, 100, 90, 1.25)];
        config.screens.insert("off1".into(), screens);
        config.save(&path).unwrap();
        assert_eq!(Config::load(&path), config);
        assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| p.metadata().unwrap().permissions().mode() & 0o777;
            assert_eq!((mode(&path), mode(path.parent().unwrap())), (0o600, 0o700));
        }
    }

    #[test]
    fn the_python_version_s_file_is_read_and_bad_values_cost_only_themselves() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let text = r#"{"places": {"a": [0.0, 1]}, "revision": 3, "revised_by": "a",
            "screens": {"a": [[0, 0, 1512, 982, 1.0]], "b": "?", "c": []},
            "clipboard": "maybe", "shortcuts": false, "terminals": ["x", 4]}"#;
        std::fs::write(&path, text).unwrap();
        let config = Config::load(&path);
        assert_eq!((config.revision, config.shortcuts, config.clipboard), (3, false, true));
        assert_eq!(config.places["a"], (0.0, 1.0));
        assert_eq!(config.screens.keys().collect::<Vec<_>>(), ["a"]);
        assert_eq!(config.terminals, ["x"]);
        std::fs::write(&path, "[1").unwrap();
        assert_eq!(Config::load(&path), Config::default());
    }

    #[test]
    fn a_broken_arrangement_is_refused() {
        for bad in [
            json!([]),
            json!({"a": [1]}),
            json!({"a": ["nan", 1]}),
            json!({"a": [1e6, 0]}),
            (0..17).map(|n| (n.to_string(), json!([0, 0]))).collect(),
        ] {
            assert!(valid_places(&bad).is_none(), "{bad}");
        }
    }
}
