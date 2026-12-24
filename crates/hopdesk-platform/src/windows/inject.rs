//! Acts as this PC's keyboard and mouse with SendInput.

use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use crate::scan::{absolute, send_of};
use crate::{Inject, MARK};

pub struct WindowsInject;

fn send(inputs: &[INPUT]) {
    // SAFETY: the array has the length and the size of element it is said to.
    let sent =
        unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        // As when a program run as administrator, or a lock screen, is there.
        log::debug!("Windows refused some input");
    }
}

pub(super) fn mouse(flags: MOUSE_EVENT_FLAGS, data: i32, dx: i32, dy: i32) {
    send(&[INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data as u32,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: MARK as usize,
            },
        },
    }]);
}

fn key(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: MARK as usize,
            },
        },
    }
}

pub(super) fn press_and_release(vk: u16) {
    send(&[key(vk, 0, 0), key(vk, 0, KEYEVENTF_KEYUP)]);
}

impl Inject for WindowsInject {
    fn move_to(&mut self, x: i32, y: i32) {
        // SAFETY: plain calls.
        let metric = |which| unsafe { GetSystemMetrics(which) };
        mouse(
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            0,
            absolute(x, metric(SM_XVIRTUALSCREEN), metric(SM_CXVIRTUALSCREEN)),
            absolute(y, metric(SM_YVIRTUALSCREEN), metric(SM_CYVIRTUALSCREEN)),
        );
    }

    fn button(&mut self, button: u8, down: bool) {
        let (press, release, which) = match button {
            1 => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, 0),
            2 => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, 0),
            3 => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 0),
            4 | 5 => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, i32::from(button) - 3),
            _ => return,
        };
        mouse(if down { press } else { release }, which, 0, 0);
    }

    fn scroll(&mut self, dx: i32, dy: i32) {
        if dy != 0 {
            mouse(MOUSEEVENTF_WHEEL, dy, 0, 0);
        }
        if dx != 0 {
            mouse(MOUSEEVENTF_HWHEEL, -dx, 0, 0);
        }
    }

    fn key(&mut self, usage: u16, down: bool, _repeat: bool) {
        let Some(how) = send_of(usage) else {
            return;
        };
        let mut flags = if down { 0 } else { KEYEVENTF_KEYUP };
        if how.vk == 0 {
            flags |= KEYEVENTF_SCANCODE;
        }
        if how.extended {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        send(&[key(how.vk, how.scan, flags)]);
    }

    fn text(&mut self, text: &str) {
        let units = text.encode_utf16();
        let events = units.flat_map(|unit| {
            [key(0, unit, KEYEVENTF_UNICODE), key(0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP)]
        });
        send(&events.collect::<Vec<_>>());
    }
}
