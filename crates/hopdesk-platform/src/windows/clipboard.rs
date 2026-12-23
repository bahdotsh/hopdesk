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

use crate::{drop_list, image, Clip, Clipboard};

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;

pub struct WindowsClipboard {
    /// What password managers put on the clipboard next to a secret.
    secret: [u32; 2],
    /// The same, when it holds a zero.
    history: u32,
    png: u32,
    /// Whether files on the clipboard are to be copied or moved.
    effect: u32,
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
                effect: RegisterClipboardFormatW(w!("Preferred DropEffect")),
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
        let files = open.get(CF_HDROP).map(|raw| drop_list::read(&raw)).unwrap_or_default();
        if !files.is_empty() {
            return Some(Clip::Files(files.into_iter().map(Into::into).collect()));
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
            Clip::Files(files) => {
                let names = files.iter().filter_map(|file| file.to_str());
                // 1 is a copy.
                vec![
                    (CF_HDROP, drop_list::write(names)),
                    (self.effect, 1u32.to_le_bytes().to_vec()),
                ]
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

#[cfg(test)]
mod tests {
    use windows_sys::Win32::UI::Shell::DragQueryFileW;

    use super::*;

    /// On the clipboard of whoever runs it, so only where that is nobody.
    #[test]
    fn what_is_written_is_read_and_windows_finds_the_files() {
        if std::env::var_os("CI").is_none() {
            return;
        }
        let board = WindowsClipboard::new();
        let picture = Clip::Png(image::png(1, 1, &[1, 2, 3, 255]).unwrap());
        let names = [r"C:\Windows\win.ini", r"C:\a b\ü.txt"];
        let files = Clip::Files(names.iter().map(Into::into).collect());
        for clip in [Clip::Text("grüße\n字".into()), picture, files] {
            let before = board.change();
            board.write(&clip);
            assert_ne!(board.change(), before);
            assert!(board.read() == Some(clip), "it came out different");
        }
        let _open = Open::new().unwrap();
        // SAFETY: the clipboard is open, and the buffer as long as it is said
        // to be.
        unsafe {
            let list = GetClipboardData(CF_HDROP);
            assert_eq!(DragQueryFileW(list, u32::MAX, std::ptr::null_mut(), 0), 2);
            let mut name = [0; 260];
            let length = DragQueryFileW(list, 1, name.as_mut_ptr(), 260) as usize;
            assert_eq!(String::from_utf16_lossy(&name[..length]), names[1]);
        }
    }
}
