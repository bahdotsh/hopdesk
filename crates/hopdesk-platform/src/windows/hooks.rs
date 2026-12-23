//! Captures input with low-level hooks, on a thread with a message loop. The
//! small window that hides the pointer lives there too. Other threads ask that
//! thread to act by posting to it.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;

use hopdesk_core::gate::Gate;
use hopdesk_core::keymap::{is_modifier, kind, named, CAPS_LOCK};
use hopdesk_core::wire::{Key, ALT, ALTGR, CTRL, GUI};
use windows_sys::core::w;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, GetLastInputInfo, LASTINPUTINFO,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::keys;
use crate::scan::{high_word, usage_of, FAKE_CTRL};
use crate::{lock, MARK};

const WM_GRAB: u32 = WM_APP + 1;
const WM_UNGRAB: u32 = WM_APP + 2;
const COVER: i32 = 64;
const WATCH_MS: u32 = 2000;

struct Reader {
    gate: Arc<Gate>,
    down: BTreeSet<u16>,
    altgr: bool,
    caps: bool,
}

thread_local! {
    static READER: RefCell<Option<Reader>> = const { RefCell::new(None) };
    /// When a hook last ran, by GetTickCount.
    static LAST: Cell<u32> = const { Cell::new(0) };
}

pub struct Hooks {
    gate: Arc<Gate>,
    thread: Mutex<Option<JoinHandle<()>>>,
    id: AtomicU32,
    /// The return hotkey and the session both give the pointer back, and the
    /// second must not move it again.
    grabbed: AtomicBool,
}

impl Hooks {
    pub fn new(gate: Arc<Gate>) -> Hooks {
        Hooks {
            gate,
            thread: Mutex::new(None),
            id: AtomicU32::new(0),
            grabbed: AtomicBool::new(false),
        }
    }

    pub fn start(&self) -> Result<(), String> {
        let mut thread = lock(&self.thread);
        if thread.as_ref().is_some_and(|t| !t.is_finished()) {
            return Ok(());
        }
        let gate = self.gate.clone();
        let (ready, started) = mpsc::channel();
        let made = std::thread::Builder::new()
            .name("hooks".into())
            .spawn(move || run(gate, &ready))
            .map_err(|e| e.to_string())?;
        match started.recv() {
            Ok(id) if id != 0 => {
                self.id.store(id, Ordering::SeqCst);
                *thread = Some(made);
                Ok(())
            }
            _ => Err("Windows refused the keyboard and mouse hooks".into()),
        }
    }

    pub fn stop(&self) {
        self.post(WM_QUIT, 0, 0);
        self.id.store(0, Ordering::SeqCst);
        if let Some(thread) = lock(&self.thread).take() {
            let _ = thread.join();
        }
    }

    pub fn grab(&self) {
        if !self.grabbed.swap(true, Ordering::SeqCst) {
            self.post(WM_GRAB, 0, 0);
        }
    }

    pub fn ungrab(&self, x: i32, y: i32) {
        if self.grabbed.swap(false, Ordering::SeqCst) {
            self.post(WM_UNGRAB, x as u32 as WPARAM, y as LPARAM);
        }
    }

    fn post(&self, message: u32, wparam: WPARAM, lparam: LPARAM) {
        let id = self.id.load(Ordering::SeqCst);
        if id != 0 {
            // SAFETY: a plain call.
            unsafe { PostThreadMessageW(id, message, wparam, lparam) };
        }
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run(gate: Arc<Gate>, ready: &mpsc::Sender<u32>) {
    super::hurry();
    READER.set(Some(Reader {
        gate: gate.clone(),
        down: BTreeSet::new(),
        altgr: false,
        caps: false,
    }));
    // SAFETY: the hooks and the window are made, used and ended on this
    // thread, and the message outlives each call.
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE); // makes the queue
        let cover = make_cover();
        let mut hooks = hook();
        if hooks.iter().any(|h| h.is_null()) {
            unhook(&hooks);
            DestroyWindow(cover);
            let _ = ready.send(0);
            return;
        }
        let _ = ready.send(GetCurrentThreadId());
        SetTimer(std::ptr::null_mut(), 0, WATCH_MS, None);
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            match msg.message {
                WM_GRAB => hide(cover),
                WM_UNGRAB => {
                    ShowWindow(cover, SW_HIDE);
                    SetCursorPos(msg.wParam as u32 as i32, msg.lParam as i32);
                }
                WM_TIMER if msg.hwnd.is_null() => {
                    if missed_input() {
                        unhook(&hooks);
                        hooks = hook();
                        catch_up(&gate);
                    }
                }
                _ => {
                    DispatchMessageW(&msg);
                }
            }
        }
        unhook(&hooks);
        DestroyWindow(cover);
    }
    READER.set(None);
}

fn hook() -> [HHOOK; 2] {
    // SAFETY: both procedures have the type a hook of their kind needs.
    unsafe {
        LAST.set(GetTickCount());
        let module = GetModuleHandleW(std::ptr::null());
        [
            SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), module, 0),
            SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), module, 0),
        ]
    }
}

fn unhook(hooks: &[HHOOK]) {
    for hook in hooks.iter().filter(|h| !h.is_null()) {
        // SAFETY: a hook of this thread's, ended once.
        unsafe { UnhookWindowsHookEx(*hook) };
    }
}

/// Windows drops a hook that was once slow, and tells nobody. Input it has
/// seen and we have not says that happened.
fn missed_input() -> bool {
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: the struct says its own size.
    let known = unsafe { GetLastInputInfo(&mut info) } != 0;
    known && info.dwTime.wrapping_sub(LAST.get()) as i32 > 1000
}

fn catch_up(gate: &Gate) {
    // A key kept from Windows never counts as down there, so this lets go of
    // it even if it is held. Better that than one held for good.
    // SAFETY: a plain call.
    let is_down = |vk: u32| unsafe { GetAsyncKeyState(vk as i32) } < 0;
    let (held, buttons) = gate.held_away();
    for button in buttons {
        let vk = [0x01, 0x02, 0x04, 0x05, 0x06][usize::from(button.clamp(1, 5)) - 1];
        if !is_down(vk) {
            gate.button(button, false, 0);
        }
    }
    for usage in held {
        if !keys::vk_of(usage).is_some_and(is_down) {
            gate.key(Key {
                usage,
                down: false,
                repeat: false,
                dead: false,
                mods: 0,
                char: String::new(),
            });
        }
    }
    READER.with_borrow_mut(|reader| {
        if let Some(reader) = reader {
            reader.down.clear();
        }
    });
}

/// A window with no pointer of its own, almost invisible, shown under the held
/// pointer. If this process dies the window goes with it, so the pointer can
/// never stay hidden.
fn make_cover() -> HWND {
    // SAFETY: the class and its strings live for the calls that read them.
    unsafe {
        let module = GetModuleHandleW(std::ptr::null());
        let class = WNDCLASSW {
            lpfnWndProc: Some(on_cover),
            hInstance: module,
            lpszClassName: w!("hopdeskCover"),
            ..std::mem::zeroed()
        };
        RegisterClassW(&class);
        let cover = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("hopdeskCover"),
            std::ptr::null(),
            WS_POPUP,
            0,
            0,
            COVER,
            COVER,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            module,
            std::ptr::null(),
        );
        SetLayeredWindowAttributes(cover, 0, 1, LWA_ALPHA);
        cover
    }
}

unsafe extern "system" fn on_cover(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: the arguments are the ones Windows gave.
    unsafe {
        if message == WM_SETCURSOR {
            SetCursor(std::ptr::null_mut());
            return 1;
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}

fn hide(cover: HWND) {
    // SAFETY: plain calls about this thread's window.
    unsafe {
        let caps = GetKeyState(0x14) & 1 != 0;
        READER.with_borrow_mut(|reader| {
            if let Some(reader) = reader {
                reader.caps = caps;
            }
        });
        // The middle of the main screen, so a push in any direction has room.
        let x = GetSystemMetrics(SM_CXSCREEN) / 2;
        let y = GetSystemMetrics(SM_CYSCREEN) / 2;
        SetWindowPos(
            cover,
            HWND_TOPMOST,
            x - COVER / 2,
            y - COVER / 2,
            COVER,
            COVER,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        SetCursorPos(x, y);
    }
}

/// Asks the reader whether to keep an event. A panic, or a hook called from
/// inside another, must not take the user's input with it.
fn ask(act: impl FnOnce(&mut Reader) -> bool) -> bool {
    let keep = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        READER.with(|reader| match reader.try_borrow_mut() {
            Ok(mut reader) => reader.as_mut().is_some_and(act),
            Err(_) => false,
        })
    }));
    keep.unwrap_or_else(|_| {
        // Never the event itself: it may be a keystroke.
        log::error!("an input hook failed");
        false
    })
}

unsafe extern "system" fn on_mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: for this code Windows passes a pointer to this struct.
    unsafe {
        if code == HC_ACTION as i32 {
            let info = &*(lparam as *const MSLLHOOKSTRUCT);
            LAST.set(info.time);
            if info.dwExtraInfo != MARK as usize && ask(|r| r.mouse(wparam as u32, info)) {
                return 1;
            }
        }
        CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
    }
}

unsafe extern "system" fn on_key(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: for this code Windows passes a pointer to this struct.
    unsafe {
        if code == HC_ACTION as i32 {
            let info = &*(lparam as *const KBDLLHOOKSTRUCT);
            LAST.set(info.time);
            if info.dwExtraInfo != MARK as usize && ask(|r| r.key(wparam as u32, info)) {
                return 1;
            }
        }
        CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
    }
}

impl Reader {
    fn mouse(&mut self, message: u32, info: &MSLLHOOKSTRUCT) -> bool {
        let turned = f64::from(high_word(info.mouseData));
        let x_button = 3 + (high_word(info.mouseData) as u8 & 3);
        let (button, down) = match message {
            WM_MOUSEMOVE => {
                if info.flags & LLMHF_INJECTED != 0 {
                    return false; // SetCursorPos, ours or another program's
                }
                let mut was = POINT { x: 0, y: 0 };
                // SAFETY: the point outlives the call.
                unsafe { GetCursorPos(&mut was) };
                let (dx, dy) = (info.pt.x - was.x, info.pt.y - was.y);
                // The gate finds the nearest edge of a position past it.
                return self.gate.moved(info.pt.x.into(), info.pt.y.into(), dx.into(), dy.into());
            }
            WM_MOUSEWHEEL => return self.gate.wheel(0.0, turned),
            WM_MOUSEHWHEEL => return self.gate.wheel(-turned, 0.0),
            WM_LBUTTONDOWN => (1, true),
            WM_LBUTTONUP => (1, false),
            WM_RBUTTONDOWN => (2, true),
            WM_RBUTTONUP => (2, false),
            WM_MBUTTONDOWN => (3, true),
            WM_MBUTTONUP => (3, false),
            WM_XBUTTONDOWN => (x_button, true),
            WM_XBUTTONUP => (x_button, false),
            _ => return false,
        };
        self.gate.button(button, down, self.mods())
    }

    fn mods(&self) -> u8 {
        let held = self.down.iter().filter(|u| is_modifier(**u));
        let mut mods = held.fold(0, |mods, usage| mods | kind(*usage));
        let is_down = |name| named(name).is_some_and(|u| self.down.contains(&u));
        if self.altgr && is_down("RAlt") {
            mods |= ALTGR;
            if !is_down("LAlt") {
                mods &= !ALT;
            }
        }
        mods
    }

    fn key(&mut self, message: u32, info: &KBDLLHOOKSTRUCT) -> bool {
        if info.scanCode == FAKE_CTRL {
            self.altgr = true;
            return self.gate.remote();
        }
        let extended = info.flags & LLKHF_EXTENDED != 0;
        let Some(usage) = usage_of(info.scanCode, extended) else {
            return false; // a key with no name on other systems stays here
        };
        let down = matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN);
        let repeat = if down {
            !self.down.insert(usage)
        } else {
            self.down.remove(&usage);
            false
        };
        if usage == CAPS_LOCK && down && !repeat {
            self.caps = !self.caps;
        }
        let mods = self.mods();
        let mut key = Key { usage, down, repeat, dead: false, mods, char: String::new() };
        let typing = !is_modifier(usage) && mods & (CTRL | ALT | GUI) == 0;
        if down && typing && self.gate.remote() {
            (key.char, key.dead) =
                keys::translate(info.vkCode, info.scanCode, mods, self.caps, false);
        }
        self.gate.key(key)
    }
}
