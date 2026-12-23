//! The icon near the clock, on the main thread. Its window also hears about
//! sleep and the end of the Windows session.

use std::cell::RefCell;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Arc;

use windows_sys::core::w;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::front::Front;
use crate::Shell;

const WM_TRAY: u32 = WM_APP + 3;
const TICK_MS: u32 = 1000;

struct Tray {
    app: Arc<dyn Shell>,
    front: Arc<Front>,
    icon: NOTIFYICONDATAW,
    /// Sent to every window when the taskbar starts again.
    taskbar: u32,
}

thread_local! {
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Runs the main thread's messages until [`close`].
pub fn run(app: Arc<dyn Shell>, front: Arc<Front>, window_id: &AtomicIsize) {
    // SAFETY: everything here is made and used on this thread, and each
    // struct outlives the calls that read it.
    unsafe {
        let module = GetModuleHandleW(std::ptr::null());
        let class = WNDCLASSW {
            lpfnWndProc: Some(on_message),
            hInstance: module,
            lpszClassName: w!("hopdeskTray"),
            ..std::mem::zeroed()
        };
        RegisterClassW(&class);
        let window = CreateWindowExW(
            0,
            w!("hopdeskTray"),
            w!("hopdesk"),
            0,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            module,
            std::ptr::null(),
        );
        let mut icon: NOTIFYICONDATAW = std::mem::zeroed();
        icon.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        icon.hWnd = window;
        icon.uID = 1;
        icon.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        icon.uCallbackMessage = WM_TRAY;
        icon.hIcon = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);
        set_tip(&mut icon, "hopdesk");
        // The taskbar does not run as administrator, and this may.
        let taskbar = RegisterWindowMessageW(w!("TaskbarCreated"));
        for message in [WM_TRAY, taskbar] {
            ChangeWindowMessageFilterEx(window, message, MSGFLT_ALLOW, std::ptr::null_mut());
        }
        Shell_NotifyIconW(NIM_ADD, &icon);
        front.refresh();
        TRAY.set(Some(Tray { app, front, icon, taskbar }));
        SetTimer(window, 1, TICK_MS, None);
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            std::ptr::null_mut(),
            Some(on_front),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
        window_id.store(window as isize, Ordering::SeqCst);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    TRAY.set(None);
}

pub fn close(window: isize) {
    if window != 0 {
        // SAFETY: a plain call; the window may be gone already.
        unsafe { PostMessageW(window as HWND, WM_CLOSE, 0, 0) };
    }
}

/// Whether the text changed.
fn set_tip(icon: &mut NOTIFYICONDATAW, text: &str) -> bool {
    let mut tip = [0u16; 128];
    for (to, from) in tip[..127].iter_mut().zip(text.encode_utf16()) {
        *to = from;
    }
    std::mem::replace(&mut icon.szTip, tip) != tip
}

/// The app and the front app, without holding the state while they are used:
/// a menu runs a message loop of its own.
fn parts() -> Option<(Arc<dyn Shell>, Arc<Front>)> {
    TRAY.with_borrow(|t| t.as_ref().map(|t| (t.app.clone(), t.front.clone())))
}

unsafe extern "system" fn on_front(
    _: HWINEVENTHOOK,
    _: u32,
    _: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    if let Some((_, front)) = parts() {
        front.refresh();
    }
}

unsafe extern "system" fn on_message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let notify = |what| {
        TRAY.with_borrow(|tray| {
            if let Some(tray) = tray {
                // SAFETY: the struct says its own size.
                unsafe { Shell_NotifyIconW(what, &tray.icon) };
            }
        });
    };
    if let Some((app, front)) = parts() {
        match message {
            WM_TRAY => {
                if matches!(lparam as u32 & 0xFFFF, WM_LBUTTONUP | WM_RBUTTONUP) {
                    show_menu(window, &*app);
                }
                return 0;
            }
            WM_TIMER => {
                front.refresh();
                let line = app.status_line();
                let changed = TRAY.with_borrow_mut(|tray| {
                    tray.as_mut().is_some_and(|t| set_tip(&mut t.icon, &line))
                });
                if changed {
                    notify(NIM_MODIFY);
                }
                return 0;
            }
            WM_POWERBROADCAST => {
                match wparam as u32 {
                    PBT_APMSUSPEND => app.on_sleep(),
                    PBT_APMRESUMESUSPEND | PBT_APMRESUMEAUTOMATIC => app.on_wake(),
                    _ => {}
                }
                return 1;
            }
            WM_ENDSESSION if wparam != 0 => app.on_sleep(),
            WM_DESTROY => {
                notify(NIM_DELETE);
                // SAFETY: a plain call.
                unsafe { PostQuitMessage(0) };
                return 0;
            }
            _ if TRAY.with_borrow(|t| t.as_ref().is_some_and(|t| t.taskbar == message)) => {
                notify(NIM_ADD);
            }
            _ => {}
        }
    }
    // SAFETY: the arguments are the ones Windows gave.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

fn show_menu(window: HWND, app: &dyn Shell) {
    // SAFETY: the menu is made and ended here, and its strings outlive it.
    let chosen = unsafe {
        let menu = CreatePopupMenu();
        AppendMenuW(menu, MF_GRAYED, 0, wide(&app.status_line()).as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(menu, MF_STRING, 1, w!("Bring the pointer back"));
        AppendMenuW(menu, MF_STRING, 2, w!("Settings…"));
        AppendMenuW(menu, MF_STRING, 3, w!("Quit hopdesk"));
        let mut at = POINT { x: 0, y: 0 };
        GetCursorPos(&mut at);
        SetForegroundWindow(window); // or the menu would not close
        let how = TPM_RETURNCMD | TPM_NONOTIFY;
        let chosen = TrackPopupMenu(menu, how, at.x, at.y, 0, window, std::ptr::null());
        DestroyMenu(menu);
        chosen
    };
    match chosen {
        1 => app.bring_back(),
        2 => app.open_settings(),
        3 => app.quit(),
        _ => {}
    }
}
