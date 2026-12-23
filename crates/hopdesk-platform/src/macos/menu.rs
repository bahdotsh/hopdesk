//! The menu bar item, and what has to happen on the main thread.

use std::sync::Arc;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
    NSWorkspace, NSWorkspaceDidActivateApplicationNotification, NSWorkspaceDidWakeNotification,
    NSWorkspaceWillSleepNotification,
};
use objc2_foundation::{NSObject, NSString, NSTimer};

use super::front::Front;
use super::layout::KeyboardLayout;
use crate::Shell;

const TICK_SECONDS: f64 = 0.5;

pub struct Parts {
    app: Arc<dyn Shell>,
    layout: Arc<KeyboardLayout>,
    front: Arc<Front>,
    /// Kept, or the icon goes away.
    _item: Retained<NSStatusItem>,
    status: Retained<NSMenuItem>,
}

define_class!(
    // SAFETY: NSObject has no rules for its subclasses, and this has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "HopdeskMenu"]
    #[ivars = Parts]
    pub struct Menu;

    impl Menu {
        #[unsafe(method(tick:))]
        fn tick(&self, _timer: &AnyObject) {
            let parts = self.ivars();
            parts.layout.refresh();
            parts.front.refresh();
            let line = NSString::from_str(&parts.app.status_line());
            if parts.status.title() != line {
                parts.status.setTitle(&line);
            }
        }

        #[unsafe(method(activated:))]
        fn activated(&self, _note: &AnyObject) {
            self.ivars().front.refresh();
        }

        #[unsafe(method(back:))]
        fn back(&self, _sender: &AnyObject) {
            self.ivars().app.bring_back();
        }

        #[unsafe(method(settings:))]
        fn settings(&self, _sender: &AnyObject) {
            self.ivars().app.open_settings();
        }

        #[unsafe(method(quit:))]
        fn quit(&self, _sender: &AnyObject) {
            self.ivars().app.quit();
        }

        #[unsafe(method(sleep:))]
        fn sleep(&self, _note: &AnyObject) {
            self.ivars().app.on_sleep();
        }

        #[unsafe(method(wake:))]
        fn wake(&self, _note: &AnyObject) {
            self.ivars().app.on_wake();
        }
    }
);

impl Menu {
    pub fn show(
        app: Arc<dyn Shell>,
        layout: Arc<KeyboardLayout>,
        front: Arc<Front>,
        main: MainThreadMarker,
    ) -> Retained<Menu> {
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        if let Some(button) = item.button(main) {
            let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str("rectangle.on.rectangle"),
                Some(&NSString::from_str("hopdesk")),
            );
            match image {
                Some(image) => button.setImage(Some(&image)),
                None => button.setTitle(&NSString::from_str("hop")),
            }
        }
        let menu = NSMenu::new(main);
        let none = NSString::new();
        // SAFETY: the actions are methods of the class above, which take the
        // sender, and the target outlives the menu.
        let add = |title: &str, action| unsafe {
            menu.addItemWithTitle_action_keyEquivalent(&NSString::from_str(title), action, &none)
        };
        let status = add("Starting", None);
        menu.addItem(&NSMenuItem::separatorItem(main));
        let actions = [
            add("Bring the pointer back", Some(sel!(back:))),
            add("Settings…", Some(sel!(settings:))),
            add("Quit hopdesk", Some(sel!(quit:))),
        ];
        item.setMenu(Some(&menu));

        let this =
            main.alloc::<Menu>().set_ivars(Parts { app, layout, front, _item: item, status });
        // SAFETY: NSObject's init takes nothing.
        let this: Retained<Menu> = unsafe { msg_send![super(this), init] };
        let target: &AnyObject = &this;
        for action in &actions {
            // SAFETY: as above.
            unsafe { action.setTarget(Some(target)) }
        }
        // SAFETY: the selectors are methods of the class above.
        unsafe {
            let timer = NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                TICK_SECONDS,
                target,
                sel!(tick:),
                None,
                true,
            );
            timer.setTolerance(TICK_SECONDS / 5.0);
            let center = NSWorkspace::sharedWorkspace().notificationCenter();
            for (name, action) in [
                (NSWorkspaceWillSleepNotification, sel!(sleep:)),
                (NSWorkspaceDidWakeNotification, sel!(wake:)),
                (NSWorkspaceDidActivateApplicationNotification, sel!(activated:)),
            ] {
                center.addObserver_selector_name_object(target, action, Some(name), None);
            }
        }
        this
    }
}
