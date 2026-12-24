//! Windows: low-level hooks to capture, SendInput to inject.

mod clipboard;
mod drag;
mod front;
pub use front::{may_elevate, this_is_elevated};
mod hooks;
mod inject;
mod keys;
mod tray;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::Arc;

use hopdesk_core::gate::Gate;
use hopdesk_core::layout::Monitor;
use hopdesk_core::wire::Os;
use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};
use windows_sys::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
};
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    MDT_EFFECTIVE_DPI,
};

use crate::{Clipboard, Inject, May, Platform, Shell, Step, Taken};

pub struct Windows {
    hooks: hooks::Hooks,
    front: Arc<front::Front>,
    clipboard: Arc<clipboard::WindowsClipboard>,
    /// This process may reach every program.
    elevated: bool,
    tray: AtomicIsize,
    quitting: AtomicBool,
    /// The thread of the window that the main button was last pressed on.
    pressed: AtomicU32,
}

fn hurry() {
    // SAFETY: a plain call about this thread, which does little and waits.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) };
}

impl Windows {
    pub fn new(gate: Arc<Gate>) -> Windows {
        // SAFETY: plain calls. The first gives real pixels on every monitor,
        // whatever its scale; the second lets a wait end within a millisecond
        // rather than sixteen.
        unsafe {
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            timeBeginPeriod(1);
        }
        Windows {
            hooks: hooks::Hooks::new(gate),
            front: Arc::default(),
            clipboard: Arc::new(clipboard::WindowsClipboard::new()),
            elevated: front::this_is_elevated(),
            tray: AtomicIsize::new(0),
            quitting: AtomicBool::new(false),
            pressed: AtomicU32::new(0),
        }
    }
}

impl Drop for Windows {
    fn drop(&mut self) {
        // SAFETY: matches the call in `new`.
        unsafe { timeEndPeriod(1) };
    }
}

unsafe extern "system" fn on_monitor(
    monitor: HMONITOR,
    _: HDC,
    _: *mut RECT,
    found: LPARAM,
) -> BOOL {
    // SAFETY: `found` is the list `monitors` passed, and the structs live here.
    unsafe {
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) != 0 {
            let (mut dpi, mut other) = (96, 96);
            GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut other);
            let r = info.rcMonitor;
            (*(found as *mut Vec<Monitor>)).push(Monitor::new(
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                f64::from(dpi) / 96.0,
            ));
        }
    }
    1
}

impl Platform for Windows {
    fn os(&self) -> Os {
        Os::Windows
    }

    fn monitors(&self) -> Vec<Monitor> {
        let mut found: Vec<Monitor> = Vec::new();
        // SAFETY: the list outlives the call, which ends before it returns.
        unsafe {
            EnumDisplayMonitors(
                std::ptr::null_mut(),
                std::ptr::null(),
                Some(on_monitor),
                &raw mut found as LPARAM,
            );
        }
        found
    }

    fn permission(&self) -> Option<String> {
        None
    }

    fn ask_permission(&self) {}

    /// Windows keeps the input of a program run as administrator from the
    /// hooks of one that is not, and refuses the input it sends.
    fn blocked(&self) -> Option<String> {
        if self.elevated {
            return None;
        }
        let program = self.front.elevated()?;
        let name = match program.trim_end_matches(".exe") {
            "" => "The program in front",
            name => name,
        };
        Some(format!(
            "{name} runs as administrator on this PC, so Windows keeps other devices out while \
             it is in front. Click another window there, or let hopdesk control such programs \
             in its settings on that PC."
        ))
    }

    fn start_capture(&self) -> Result<(), String> {
        self.hooks.start()
    }

    fn stop_capture(&self) {
        self.hooks.stop();
    }

    fn grab(&self) {
        self.hooks.grab();
    }

    fn ungrab(&self, x: i32, y: i32) {
        self.hooks.ungrab(x, y);
    }

    fn injector(&self) -> Box<dyn Inject> {
        Box::new(inject::WindowsInject)
    }

    fn typed(&self, usage: u16, shift: bool) -> String {
        keys::typed(usage, shift)
    }

    fn front_app(&self) -> String {
        self.front.program()
    }

    fn clipboard(&self) -> Arc<dyn Clipboard> {
        self.clipboard.clone()
    }

    fn can_drag(&self) -> bool {
        true
    }

    fn note_press(&self) {
        self.pressed.store(drag::thread_under_pointer(), Ordering::Relaxed);
    }

    fn take_drag(&self, may: May, done: Taken) {
        if drag::busy_otherwise(self.pressed.load(Ordering::Relaxed)) {
            return done(None);
        }
        drag::take(may, done);
    }

    fn cancel_drag(&self, done: Box<dyn FnOnce() + Send>) {
        drag::cancel();
        done();
    }

    fn start_drag(&self, files: Vec<PathBuf>, at: (i32, i32), own: bool, step: Step) {
        drag::start(files, at, own, step);
    }

    fn pointer(&self) -> (i32, i32) {
        drag::pointer()
    }

    fn hurry(&self) {
        hurry();
    }

    fn run(&self, app: Arc<dyn Shell>) {
        if !self.quitting.load(Ordering::SeqCst) {
            tray::run(app, self.front.clone(), &self.tray);
        }
    }

    fn quit(&self) {
        self.quitting.store(true, Ordering::SeqCst);
        tray::close(self.tray.load(Ordering::SeqCst));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hopdesk_core::keymap::named;

    #[test]
    fn the_real_system_answers() {
        let pc = Windows::new(Arc::default());
        assert!(!pc.monitors().is_empty());
        assert_eq!(pc.typed(named("Space").unwrap(), false), " ");
        let _ = pc.clipboard().change();
        // A build machine may have no desktop to hook.
        if pc.start_capture().is_ok() {
            pc.stop_capture();
        }
    }
}
