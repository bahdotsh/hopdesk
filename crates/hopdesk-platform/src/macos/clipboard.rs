//! The general pasteboard.

use std::path::PathBuf;

use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardTypeFileURL,
    NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF, NSPasteboardWriting,
};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSString, NSURL};

use crate::{Clip, Clipboard};

/// What password managers put on the clipboard next to a secret.
const SECRET: [&str; 3] = [
    "org.nspasteboard.ConcealedType",
    "org.nspasteboard.TransientType",
    "com.agilebits.onepassword",
];

pub struct MacClipboard(Option<String>);

impl MacClipboard {
    pub fn general() -> MacClipboard {
        MacClipboard(None)
    }

    /// Another pasteboard, so that a test leaves the user's alone.
    #[cfg(test)]
    pub fn named(name: &str) -> MacClipboard {
        MacClipboard(Some(name.to_owned()))
    }

    pub(super) fn board(&self) -> Retained<NSPasteboard> {
        match &self.0 {
            None => NSPasteboard::generalPasteboard(),
            Some(name) => NSPasteboard::pasteboardWithName(&NSString::from_str(name)),
        }
    }
}

fn png_of(tiff: &NSData) -> Option<Retained<NSData>> {
    let image = NSBitmapImageRep::imageRepWithData(tiff)?;
    // SAFETY: an empty dictionary holds no value of a wrong type.
    unsafe {
        image.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }
}

/// The files on it. Finder names them by number, which `path` looks up. It
/// writes an accent as a letter of its own, which other systems do not.
pub(super) fn files_on(board: &NSPasteboard) -> Vec<PathBuf> {
    // SAFETY: a constant of the framework.
    let kind = unsafe { NSPasteboardTypeFileURL };
    let Some(items) = board.pasteboardItems() else { return vec![] };
    let path = |url: Retained<NSString>| {
        Some(NSURL::URLWithString(&url)?.path()?.precomposedStringWithCanonicalMapping())
    };
    let paths = items.iter().filter_map(|item| path(item.stringForType(kind)?));
    paths.map(|path| PathBuf::from(path.to_string())).collect()
}

impl Clipboard for MacClipboard {
    fn change(&self) -> i64 {
        autoreleasepool(|_| self.board().changeCount() as i64)
    }

    fn read(&self) -> Option<Clip> {
        autoreleasepool(|_| {
            let board = self.board();
            let types = board.types()?;
            if SECRET.iter().any(|secret| types.containsObject(&NSString::from_str(secret))) {
                return None;
            }
            // The names of the files are there too, as text.
            let files = files_on(&board);
            if !files.is_empty() {
                return Some(Clip::Files(files));
            }
            // SAFETY: constants of the framework.
            let (string, png, tiff) =
                unsafe { (NSPasteboardTypeString, NSPasteboardTypePNG, NSPasteboardTypeTIFF) };
            if let Some(text) = board.stringForType(string) {
                let text = text.to_string();
                if !text.is_empty() {
                    return Some(Clip::Text(text));
                }
            }
            let data = match board.dataForType(png) {
                Some(data) => data,
                None => png_of(&*board.dataForType(tiff)?)?,
            };
            Some(Clip::Png(data.to_vec()))
        })
    }

    fn write(&self, clip: &Clip) {
        autoreleasepool(|_| {
            let board = self.board();
            board.clearContents();
            // SAFETY: constants of the framework.
            let done = unsafe {
                match clip {
                    Clip::Text(text) => {
                        board.setString_forType(&NSString::from_str(text), NSPasteboardTypeString)
                    }
                    Clip::Png(png) => {
                        board.setData_forType(Some(&NSData::with_bytes(png)), NSPasteboardTypePNG)
                    }
                    Clip::Files(files) => {
                        let urls: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = files
                            .iter()
                            .filter_map(|file| file.to_str())
                            .map(|file| NSURL::fileURLWithPath(&NSString::from_str(file)))
                            .map(ProtocolObject::from_retained)
                            .collect();
                        board.writeObjects(&NSArray::from_retained_slice(&urls))
                    }
                }
            };
            if !done {
                log::info!("the clipboard was not set");
            }
        });
    }
}
