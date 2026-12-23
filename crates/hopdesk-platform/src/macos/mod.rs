//! macOS: a Quartz event tap to capture, posted Quartz events to inject.
//!
//! Threads: the tap runs on its own. The main thread runs AppKit, which is
//! where the keyboard layout must be read and what keeps "the app in front"
//! current.

mod alone;
pub use alone::stand_alone;
mod clipboard;
mod drag;
mod ffi;
mod front;
mod inject;
mod layout;
mod media;
mod menu;
mod tap;
#[cfg(test)]
mod tests;

use std::ffi::c_void;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use hopdesk_core::gate::Gate;
use hopdesk_core::layout::Monitor;
use hopdesk_core::wire::Os;
use objc2::rc::autoreleasepool;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSEvent, NSEventModifierFlags, NSEventType,
    NSRunningApplication,
};
use objc2_foundation::{NSActivityOptions, NSPoint, NSProcessInfo, NSString};

use crate::{Clipboard, Inject, May, Platform, Shell, Step, Taken};
use ffi::*;

/// The device bit of each modifier key in an event's flags, and the general
/// one, in the order of the usages from 0xE0.
const DEVICE_BITS: [(u64, u64); 8] = [
    (0x0001, CONTROL_FLAG),
    (0x0002, SHIFT_FLAG),
    (0x0020, OPTION_FLAG),
    (0x0008, COMMAND_FLAG),
    (0x2000, CONTROL_FLAG),
    (0x0004, SHIFT_FLAG),
    (0x0040, OPTION_FLAG),
    (0x0010, COMMAND_FLAG),
];

const ACCESSIBILITY: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";

const FILES: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders";

pub struct Mac {
    layout: Arc<layout::KeyboardLayout>,
    tap: tap::Tap,
    front: Arc<front::Front>,
    clipboard: Arc<clipboard::MacClipboard>,
    drags: drag::Drags,
    quitting: AtomicBool,
}

/// The highest priority an app may ask for without real-time scheduling.
fn hurry() {
    // SAFETY: a plain call about this thread.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0);
    }
}

/// macOS lets only the app in front hide the pointer. This private call, which
/// other screen-sharing tools use too, lifts that. Without it the pointer
/// stays visible at the edge, and nothing else changes.
fn let_background_hide_cursor() {
    type Connection = extern "C-unwind" fn() -> i32;
    type SetProperty = extern "C-unwind" fn(i32, i32, Ref, Ref) -> i32;
    // SAFETY: both functions have had these types in every macOS since 10.5,
    // and are looked up by name, so a macOS without them is no worse.
    unsafe {
        let connection = libc::dlsym(libc::RTLD_DEFAULT, c"_CGSDefaultConnection".as_ptr());
        let set = libc::dlsym(libc::RTLD_DEFAULT, c"CGSSetConnectionProperty".as_ptr());
        if connection.is_null() || set.is_null() {
            log::info!("the pointer will stay visible while it is on another device");
            return;
        }
        let me = std::mem::transmute::<*mut c_void, Connection>(connection)();
        let set = std::mem::transmute::<*mut c_void, SetProperty>(set);
        let name = string(c"SetsCursorInBackground");
        set(me, me, name.0, kCFBooleanTrue);
    }
}

impl Mac {
    pub fn new(gate: Arc<Gate>) -> Mac {
        let_background_hide_cursor();
        let layout = Arc::<layout::KeyboardLayout>::default();
        Mac {
            tap: tap::Tap::new(gate, layout.clone()),
            layout,
            front: Arc::default(),
            clipboard: Arc::new(clipboard::MacClipboard::general()),
            drags: drag::Drags::default(),
            quitting: AtomicBool::new(false),
        }
    }

    /// Reads the keyboard layout and the app in front. Only on the main
    /// thread; the menu does it again as they change.
    pub fn look(&self) {
        self.layout.refresh();
        self.front.refresh();
    }
}

/// The program that has secure input on.
fn secure_input_owner() -> Option<String> {
    let mut pid = 0i32;
    // SAFETY: the dictionary is released once, and the number is only read
    // while it lives. 3 is kCFNumberSInt32Type.
    unsafe {
        let session = Owned(CGSessionCopyCurrentDictionary());
        if session.0.is_null() {
            return None;
        }
        let key = string(c"kCGSSessionSecureInputPID");
        let number = CFDictionaryGetValue(session.0, key.0);
        if number.is_null() || !CFNumberGetValue(number, 3, (&raw mut pid).cast()) {
            return None;
        }
    }
    let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?;
    app.localizedName().map(|name| name.to_string())
}

impl Platform for Mac {
    fn os(&self) -> Os {
        Os::Macos
    }

    fn monitors(&self) -> Vec<Monitor> {
        let mut ids = [0u32; 16];
        let mut count = 0;
        // SAFETY: the list has room for as many as the call is told.
        let error = unsafe { CGGetActiveDisplayList(16, ids.as_mut_ptr(), &mut count) };
        if error != 0 {
            return Vec::new();
        }
        let ids = ids.iter().take(count as usize);
        ids.map(|id| {
            // SAFETY: a plain call.
            let b = unsafe { CGDisplayBounds(*id) };
            // Quartz counts in points already, so the scale is always 1.
            Monitor::new(
                b.origin.x as i32,
                b.origin.y as i32,
                b.size.x as i32,
                b.size.y as i32,
                1.0,
            )
        })
        .collect()
    }

    fn permission(&self) -> Option<String> {
        // SAFETY: a plain call.
        if unsafe { AXIsProcessTrusted() } {
            return None;
        }
        Some(
            "Allow this app under System Settings > Privacy & Security > Accessibility, so it \
             can share this Mac's keyboard and mouse."
                .into(),
        )
    }

    fn ask_permission(&self) {
        // SAFETY: a plain call. It puts the app in the list.
        unsafe { CGRequestPostEventAccess() };
        let _ = Command::new("/usr/bin/open").arg(ACCESSIBILITY).status();
    }

    fn blocked(&self) -> Option<String> {
        // SAFETY: a plain call.
        if !unsafe { IsSecureEventInputEnabled() } {
            return None;
        }
        let who = autoreleasepool(|_| secure_input_owner()).unwrap_or_else(|| "An app".into());
        Some(format!(
            "{who} has secure input on, as for a password, so the keyboard and mouse stay on \
             this Mac until it is off."
        ))
    }

    fn start_capture(&self) -> Result<(), String> {
        self.tap.start()
    }

    fn stop_capture(&self) {
        self.tap.stop();
    }

    fn grab(&self) {
        self.tap.grab();
    }

    fn ungrab(&self, x: i32, y: i32) {
        self.tap.ungrab(x, y);
    }

    fn injector(&self) -> Box<dyn Inject> {
        Box::new(inject::MacInject::new(self.layout.clone()))
    }

    fn typed(&self, usage: u16, shift: bool) -> String {
        self.layout.typed(usage, shift)
    }

    fn front_app(&self) -> String {
        self.front.get()
    }

    fn clipboard(&self) -> Arc<dyn Clipboard> {
        self.clipboard.clone()
    }

    fn can_drag(&self) -> bool {
        true
    }

    fn note_press(&self) {
        self.drags.note_press();
    }

    fn take_drag(&self, may: May, done: Taken) {
        self.drags.take(may, done);
    }

    fn cancel_drag(&self, done: Box<dyn FnOnce() + Send>) {
        self.drags.cancel(done);
    }

    fn start_drag(&self, files: Vec<PathBuf>, at: (i32, i32), own: bool, step: Step) {
        drag::start(files, at, own, step);
    }

    fn pointer(&self) -> (i32, i32) {
        let at = drag::pointer();
        (at.x as i32, at.y as i32)
    }

    fn files_app(&self) -> Option<String> {
        Some(autoreleasepool(|_| alone::app()))
    }

    fn ask_files_permission(&self) {
        let _ = Command::new("/usr/bin/open").arg(FILES).status();
    }

    fn hurry(&self) {
        hurry();
    }

    fn run(&self, app: Arc<dyn Shell>) {
        let main = MainThreadMarker::new().expect("the platform runs on the main thread");
        // Without this macOS slows the timers of an app with no window, and
        // the pointer with them.
        let _activity = NSProcessInfo::processInfo().beginActivityWithOptions_reason(
            NSActivityOptions::UserInitiatedAllowingIdleSystemSleep
                | NSActivityOptions::LatencyCritical,
            &NSString::from_str("sharing the keyboard and mouse"),
        );
        let ns = NSApplication::sharedApplication(main);
        ns.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        self.look();
        let _menu = menu::Menu::show(app, self.layout.clone(), self.front.clone(), main);
        if !self.quitting.load(Ordering::SeqCst) {
            ns.run();
        }
    }

    fn quit(&self) {
        extern "C-unwind" fn stop(_: *mut c_void) {
            let Some(main) = MainThreadMarker::new() else {
                return;
            };
            let ns = NSApplication::sharedApplication(main);
            ns.stop(None);
            // It looks at that only after an event.
            let event = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
                NSEventType::ApplicationDefined,
                NSPoint::new(0.0, 0.0),
                NSEventModifierFlags::empty(),
                0.0,
                0,
                None,
                0,
                0,
                0,
            );
            if let Some(event) = event {
                ns.postEvent_atStart(&event, true);
            }
        }
        self.quitting.store(true, Ordering::SeqCst);
        // SAFETY: the main queue is always there, and `stop` takes nothing.
        unsafe { dispatch_async_f(&raw const _dispatch_main_q, std::ptr::null_mut(), stop) }
    }
}
