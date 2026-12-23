//! The program in front, noted as it changes so that a key never waits for it.

use std::sync::Mutex;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenElevation, TokenElevationType, TokenElevationTypeDefault,
    TOKEN_INFORMATION_CLASS, TOKEN_QUERY,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use crate::lock;

#[derive(Default)]
pub struct Front(Mutex<State>);

#[derive(Clone, Default)]
struct State {
    pid: u32,
    program: String,
    elevated: bool,
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: this value's own handle.
        unsafe { CloseHandle(self.0) };
    }
}

/// One number about the user a program runs as.
fn about(process: HANDLE, what: TOKEN_INFORMATION_CLASS) -> Option<i32> {
    // SAFETY: the token is closed once, and both things asked for here are one
    // 32-bit number.
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let token = Handle(token);
        let (mut value, mut got) = (0i32, 0);
        let to = (&raw mut value).cast();
        let done = GetTokenInformation(token.0, what, to, size_of::<i32>() as u32, &mut got);
        (done != 0).then_some(value)
    }
}

/// Whether a program runs as administrator. False if it cannot be told.
fn elevated(process: HANDLE) -> bool {
    about(process, TokenElevation).is_some_and(|value| value != 0)
}

/// Whether this user is an administrator whose programs do not all run as one.
pub fn may_elevate() -> bool {
    // SAFETY: a handle that needs no closing.
    let kind = about(unsafe { GetCurrentProcess() }, TokenElevationType);
    kind.is_some_and(|kind| kind != TokenElevationTypeDefault)
}

pub fn this_is_elevated() -> bool {
    // SAFETY: a handle that needs no closing.
    elevated(unsafe { GetCurrentProcess() })
}

fn program(process: HANDLE) -> String {
    let mut path = [0u16; 1024];
    let mut size = path.len() as u32;
    // SAFETY: the buffer has the size given.
    if unsafe { QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut size) } == 0 {
        return String::new();
    }
    let path = String::from_utf16_lossy(&path[..size as usize]);
    path.rsplit('\\').next().unwrap_or_default().to_lowercase()
}

impl Front {
    pub fn refresh(&self) {
        let mut pid = 0;
        // SAFETY: plain calls; the number outlives them.
        unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut pid) };
        if lock(&self.0).pid == pid {
            return;
        }
        // SAFETY: the handle is closed when it goes.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        let mut state = State { pid, ..State::default() };
        if !process.is_null() {
            let process = Handle(process);
            state.program = program(process.0);
            state.elevated = elevated(process.0);
        }
        *lock(&self.0) = state;
    }

    pub fn program(&self) -> String {
        lock(&self.0).program.clone()
    }

    /// The program in front, if it runs as administrator.
    pub fn elevated(&self) -> Option<String> {
        self.refresh(); // it may have changed since the last tick
        let state = lock(&self.0).clone();
        state.elevated.then_some(state.program)
    }
}
