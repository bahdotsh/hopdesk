//! The general pasteboard.

use objc2::rc::{autoreleasepool, Retained};
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardTypePNG,
    NSPasteboardTypeString, NSPasteboardTypeTIFF,
};
use objc2_foundation::{NSData, NSDictionary, NSString};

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
            let done =
                unsafe {
                    match clip {
                        Clip::Text(text) => board
                            .setString_forType(&NSString::from_str(text), NSPasteboardTypeString),
                        Clip::Png(png) => board
                            .setData_forType(Some(&NSData::with_bytes(png)), NSPasteboardTypePNG),
                    }
                };
            if !done {
                log::info!("the clipboard was not set");
            }
        });
    }
}
