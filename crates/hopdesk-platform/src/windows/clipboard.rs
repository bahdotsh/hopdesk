//! The Windows clipboard.

use std::time::Duration;

use windows_sys::core::w;
use windows_sys::Win32::Foundation::GlobalFree;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};

use crate::{image, Clip, Clipboard};

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;

pub struct WindowsClipboard {
    /// What password managers put on the clipboard next to a secret.
    secret: [u32; 2],
    /// The same, when it holds a zero.
    history: u32,
    png: u32,
}

/// The clipboard, open until this goes.
struct Open;

impl Open {
    fn new() -> Option<Open> {
        for _ in 0..5 {
            // SAFETY: closed when this value goes.
            if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
                return Some(Open);
            }
            std::thread::sleep(Duration::from_millis(10)); // another program has it
        }
        None
    }

    fn get(&self, format: u32) -> Option<Vec<u8>> {
        // SAFETY: the clipboard is open, so its handle is good, and the bytes
        // are copied before the lock ends.
        unsafe {
            let handle = GetClipboardData(format);
            if handle.is_null() {
                return None;
            }
            let place = GlobalLock(handle);
            if place.is_null() {
                return None;
            }
            let data = std::slice::from_raw_parts(place.cast::<u8>(), GlobalSize(handle)).to_vec();
            GlobalUnlock(handle);
            Some(data)
        }
    }

    fn set(&self, format: u32, data: &[u8]) {
        // SAFETY: the block has room for the data, and is freed here unless
        // Windows took it.
        unsafe {
            let handle = GlobalAlloc(GMEM_MOVEABLE, data.len());
            if handle.is_null() {
                return;
            }
            let place = GlobalLock(handle);
            if !place.is_null() {
                std::ptr::copy_nonoverlapping(data.as_ptr(), place.cast(), data.len());
                GlobalUnlock(handle);
                if !SetClipboardData(format, handle).is_null() {
                    return;
                }
            }
            GlobalFree(handle);
        }
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: opened by `new`.
        unsafe { CloseClipboard() };
    }
}

impl WindowsClipboard {
    pub fn new() -> WindowsClipboard {
        // SAFETY: constant strings that end with a zero.
        unsafe {
            WindowsClipboard {
                secret: [
                    RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")),
                    RegisterClipboardFormatW(w!("Clipboard Viewer Ignore")),
                ],
                history: RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory")),
                png: RegisterClipboardFormatW(w!("PNG")),
            }
        }
    }
}

impl Clipboard for WindowsClipboard {
    fn change(&self) -> i64 {
        // SAFETY: a plain call.
        i64::from(unsafe { GetClipboardSequenceNumber() })
    }

    fn read(&self) -> Option<Clip> {
        // SAFETY: a plain call.
        let has = |format: &u32| unsafe { IsClipboardFormatAvailable(*format) } != 0;
        if self.secret.iter().any(has) {
            return None;
        }
        let open = Open::new()?;
        if open.get(self.history).is_some_and(|d| d.starts_with(&[0; 4])) {
            return None;
        }
        if let Some(raw) = open.get(CF_UNICODETEXT) {
            let units = raw.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c));
            let units: Vec<u16> = units.take_while(|unit| *unit != 0).collect();
            let text = String::from_utf16_lossy(&units).replace("\r\n", "\n");
            if !text.is_empty() {
                return Some(Clip::Text(text));
            }
        }
        if let Some(png) = open.get(self.png) {
            return Some(Clip::Png(png));
        }
        let dib = open.get(CF_DIB)?;
        drop(open); // others may use it while the picture is packed
        image::from_dib(&dib).map(Clip::Png)
    }

    fn write(&self, clip: &Clip) {
        let formats = match clip {
            Clip::Text(text) => {
                let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
                let units = text.encode_utf16().chain([0]);
                vec![(CF_UNICODETEXT, units.flat_map(u16::to_le_bytes).collect())]
            }
            Clip::Png(png) => {
                let mut formats = vec![(self.png, png.clone())];
                formats.extend(image::to_dib(png).map(|dib| (CF_DIB, dib)));
                formats
            }
        };
        let Some(open) = Open::new() else {
            log::info!("another program kept the clipboard");
            return;
        };
        // SAFETY: the clipboard is open.
        unsafe { EmptyClipboard() };
        for (format, data) in &formats {
            open.set(*format, data);
        }
    }
}
