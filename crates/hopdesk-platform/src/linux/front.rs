//! Which program is in front under Wayland, which has no question for that.
//! KDE tells a script inside its window manager. Elsewhere it is read from
//! what programs tell screen readers.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::join_all;
use futures_util::StreamExt;
use tokio::sync::watch;
use zbus::{Connection, OwnedObjectPath, OwnedVariant};

use crate::lock;

/// How often to look while another device is typing here.
const LOOK: Duration = Duration::from_millis(250);
/// A program that hangs must not hide which one is in front.
const ANSWER: Duration = Duration::from_millis(300);
const TRY_AGAIN: Duration = Duration::from_secs(5);

const KWIN: &str = "org.kde.KWin";
const SCRIPT: &str = "hopdesk-front";
const HERE: &str = "/app/hopdesk/Front";

/// The id of the program in front, or nothing when that is not known. It is
/// kept ready, because it is asked for between two keys.
pub struct Front {
    app: Arc<Mutex<String>>,
    watched: watch::Sender<bool>,
}

impl Front {
    pub fn start(folder: &Path) -> Result<Front, String> {
        let (watched, watching) = watch::channel(false);
        let app = Arc::<Mutex<String>>::default();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        let (mine, folder) = (app.clone(), folder.to_owned());
        std::thread::Builder::new()
            .name("front".into())
            .spawn(move || runtime.block_on(follow(mine, folder, watching)))
            .map_err(|e| e.to_string())?;
        Ok(Front { app, watched })
    }

    pub fn app(&self) -> String {
        lock(&self.app).clone()
    }

    /// Whether another device controls this one, which is when it matters.
    pub fn watched(&self, watched: bool) {
        self.watched.send_replace(watched);
    }
}

async fn follow(app: Arc<Mutex<String>>, folder: PathBuf, mut watching: watch::Receiver<bool>) {
    loop {
        let ended = match Connection::session().await {
            Ok(bus) if has_owner(&bus, KWIN).await => ask_kwin(&bus, &app, &folder).await,
            Ok(bus) => read_active(&bus, &app, &mut watching).await,
            Err(error) => Err(error),
        };
        lock(&app).clear();
        if watching.has_changed().is_err() {
            return; // the app is gone
        }
        if let Err(error) = ended {
            log::debug!("which program is in front is not known: {error}");
        }
        tokio::time::sleep(TRY_AGAIN).await;
    }
}

async fn has_owner(bus: &Connection, name: &str) -> bool {
    let Ok(dbus) = zbus::fdo::DBusProxy::new(bus).await else { return false };
    let Ok(name) = name.try_into() else { return false };
    dbus.name_has_owner(name).await.unwrap_or(false)
}

// -- KDE --------------------------------------------------------------------

struct Told(Arc<Mutex<String>>);

#[zbus::interface(name = "app.hopdesk.Front")]
impl Told {
    fn front(&self, app: String) {
        *lock(&self.0) = app;
    }
}

fn script(to: &str) -> String {
    format!(
        "function tell(w) {{\n    callDBus(\"{to}\", \"{HERE}\", \"app.hopdesk.Front\", \"Front\", \
         w ? String(w.resourceClass) : \"\");\n}}\nworkspace.windowActivated.connect(tell);\n\
         tell(workspace.activeWindow);\n"
    )
}

/// Runs until the window manager goes away.
async fn ask_kwin(
    bus: &Connection,
    app: &Arc<Mutex<String>>,
    folder: &Path,
) -> Result<(), zbus::Error> {
    bus.object_server().at(HERE, Told(app.clone())).await?;
    let me = bus.unique_name().map(ToString::to_string).unwrap_or_default();
    let file = folder.join("front.js");
    super::write_private(&file, &script(&me)).map_err(|e| zbus::Error::Failure(e.to_string()))?;

    let dbus = zbus::fdo::DBusProxy::new(bus).await?;
    let mut owners = dbus.receive_name_owner_changed_with_args(&[(0, KWIN)]).await?;
    let scripts = zbus::Proxy::new(bus, KWIN, "/Scripting", "org.kde.kwin.Scripting").await?;
    // One from an earlier run speaks to nobody.
    let _: bool = scripts.call("unloadScript", &(SCRIPT,)).await?;
    let file = file.to_string_lossy();
    let id: i32 = scripts.call("loadScript", &(file.as_ref(), SCRIPT)).await?;
    let path = format!("/Scripting/Script{id}");
    let script = zbus::Proxy::new(bus, KWIN, path, "org.kde.kwin.Script").await?;
    let _: () = script.call("run", &()).await?;
    owners.next().await;
    Ok(())
}

// -- everywhere else --------------------------------------------------------

/// A program or a window: who to ask, and about what.
type Node = (String, OwnedObjectPath);

const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const ACTIVE: u32 = 1 << 1;

async fn read_active(
    bus: &Connection,
    app: &Mutex<String>,
    watching: &mut watch::Receiver<bool>,
) -> Result<(), zbus::Error> {
    let gone = |_| zbus::Error::Failure("hopdesk ended".into());
    loop {
        watching.wait_for(|watched| *watched).await.map_err(gone)?;
        let a11y = zbus::Proxy::new(bus, "org.a11y.Bus", "/org/a11y/bus", "org.a11y.Bus").await?;
        let address: String = a11y.call("GetAddress", &()).await?;
        let desk = zbus::connection::Builder::address(address.as_str()).build().await?;
        let mut last = None;
        while *watching.borrow_and_update() {
            // Most often it is the one it was.
            let same = match &last {
                Some((window, _)) => is_active(&desk, window).await,
                None => false,
            };
            if !same {
                last = active(&desk).await?;
                *lock(app) = last.as_ref().map(|(_, name)| name.clone()).unwrap_or_default();
            }
            if let Ok(changed) = tokio::time::timeout(LOOK, watching.changed()).await {
                changed.map_err(gone)?;
            }
        }
        lock(app).clear();
    }
}

async fn ask<T>(desk: &Connection, node: &Node, method: &str) -> Option<T>
where
    T: serde::de::DeserializeOwned + zbus::zvariant::Type,
{
    let call = desk.call_method(Some(node.0.as_str()), &node.1, Some(ACCESSIBLE), method, &());
    tokio::time::timeout(ANSWER, call).await.ok()?.ok()?.body().deserialize().ok()
}

async fn is_active(desk: &Connection, window: &Node) -> bool {
    let state: Option<Vec<u32>> = ask(desk, window, "GetState").await;
    state.and_then(|s| s.first().copied()).is_some_and(|s| s & ACTIVE != 0)
}

/// The window in front, and the id of its program.
async fn active(desk: &Connection) -> Result<Option<(Node, String)>, zbus::Error> {
    let root = "/org/a11y/atspi/accessible/root";
    let registry = zbus::Proxy::new(desk, "org.a11y.atspi.Registry", root, ACCESSIBLE).await?;
    let apps: Vec<Node> = registry.call("GetChildren", &()).await?;
    let found = join_all(apps.iter().map(|app| async move {
        let windows: Vec<Node> = ask(desk, app, "GetChildren").await?;
        let active = join_all(windows.iter().map(|w| is_active(desk, w))).await;
        let at = active.iter().position(|a| *a)?;
        Some((windows[at].clone(), name_of(desk, app).await?))
    }));
    Ok(found.await.into_iter().flatten().next())
}

async fn name_of(desk: &Connection, app: &Node) -> Option<String> {
    let all = desk.call_method(
        Some(app.0.as_str()),
        &app.1,
        Some("org.freedesktop.DBus.Properties"),
        "Get",
        &(ACCESSIBLE, "Name"),
    );
    let reply = tokio::time::timeout(ANSWER, all).await.ok()?.ok()?;
    let value: OwnedVariant = reply.body().deserialize().ok()?;
    String::try_from(value).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_script_speaks_to_this_run_only() {
        let script = script(":1.42");
        assert!(script
            .contains(r#"callDBus(":1.42", "/app/hopdesk/Front", "app.hopdesk.Front", "Front","#));
        assert_eq!(script.matches('{').count(), script.matches('}').count());
    }
}
