//! The icon by the clock, where the desktop has a place for one, and word of
//! the computer going to sleep.

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use ksni::blocking::TrayMethods;
use ksni::menu::StandardItem;
use ksni::MenuItem;

use crate::{lock, Shell};

const TICK: Duration = Duration::from_secs(1);

/// Set when the app is to end.
#[derive(Default)]
pub struct Quit(Mutex<bool>, Condvar);

impl Quit {
    pub fn set(&self) {
        *lock(&self.0) = true;
        self.1.notify_all();
    }

    /// Whether it was set within `time`.
    fn wait(&self, time: Duration) -> bool {
        let done = self.1.wait_timeout_while(lock(&self.0), time, |quit| !*quit);
        *done.unwrap_or_else(std::sync::PoisonError::into_inner).0
    }
}

struct Icon {
    app: Arc<dyn Shell>,
    status: String,
}

fn item(label: &str, act: fn(&dyn Shell)) -> MenuItem<Icon> {
    StandardItem {
        label: label.into(),
        activate: Box::new(move |icon: &mut Icon| act(&*icon.app)),
        ..Default::default()
    }
    .into()
}

impl ksni::Tray for Icon {
    fn id(&self) -> String {
        "hopdesk".into()
    }

    fn title(&self) -> String {
        "hopdesk".into()
    }

    fn icon_name(&self) -> String {
        "input-mouse".into()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "hopdesk".into(),
            description: self.status.clone(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.app.open_settings();
    }

    fn menu(&self) -> Vec<MenuItem<Icon>> {
        let status =
            StandardItem { label: self.status.clone(), enabled: false, ..Default::default() };
        vec![
            status.into(),
            MenuItem::Separator,
            item("Bring the pointer back", |app| app.bring_back()),
            item("Settings…", |app| app.open_settings()),
            item("Quit hopdesk", |app| app.quit()),
        ]
    }
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait Manager {
    /// Holds sleep back while the answer is open.
    fn inhibit(
        &self,
        what: &str,
        who: &str,
        why: &str,
        mode: &str,
    ) -> zbus::Result<zbus::wire::OwnedFd>;

    #[zbus(signal)]
    fn prepare_for_sleep(&self, start: bool) -> zbus::Result<()>;
}

/// Lets go of everything before sleep, which waits for that a moment.
async fn follow_sleep(app: Arc<dyn Shell>) -> zbus::Result<()> {
    let bus = zbus::Connection::system().await?;
    let manager = ManagerProxy::new(&bus).await?;
    let mut sleeps = manager.receive_prepare_for_sleep().await?;
    let hold = || manager.inhibit("sleep", "hopdesk", "letting go of held keys", "delay");
    let mut held = hold().await.ok();
    while let Some(sleep) = sleeps.next().await {
        if sleep.args()?.start {
            let app = app.clone();
            let _ = tokio::task::spawn_blocking(move || app.on_sleep()).await;
            held = None;
        } else {
            app.on_wake();
            held = hold().await.ok();
        }
    }
    drop(held);
    Ok(())
}

pub fn run(app: Arc<dyn Shell>, quit: &Quit) {
    let watching = app.clone();
    let runtime =
        tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build();
    if let Ok(runtime) = &runtime {
        runtime.spawn(async move {
            if let Err(error) = follow_sleep(watching).await {
                log::info!("nobody here says when the computer sleeps: {error}");
            }
        });
    }
    let icon = Icon { app: app.clone(), status: app.status_line() };
    // GNOME has no place for it without an extension, and may get one later.
    let icon = icon.assume_sni_available(true).spawn();
    if let Err(error) = &icon {
        log::info!("no icon by the clock ({error}); `hopdesk settings` opens the settings");
    }
    let mut shown = String::new();
    while !quit.wait(TICK) {
        let Ok(icon) = &icon else { continue };
        let status = app.status_line();
        if status != shown {
            shown.clone_from(&status);
            icon.update(move |icon| icon.status = status);
        }
    }
    if let Ok(icon) = &icon {
        icon.shutdown().wait();
    }
    if let Ok(runtime) = runtime {
        runtime.shutdown_background();
    }
}
