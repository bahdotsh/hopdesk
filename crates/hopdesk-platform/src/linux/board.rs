//! The Wayland clipboard, through the desktop's portal. It belongs to the
//! session that controls the desktop, so it is there only while that is.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::Mutex;
use std::time::Duration;

use ashpd::desktop::clipboard::{Clipboard as Portal, SetSelectionOptions};
use ashpd::desktop::remote_desktop::RemoteDesktop;
use ashpd::desktop::Session;
use futures_util::future::Either;
use futures_util::{stream, StreamExt};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use zbus::wire::{OwnedObjectPath, OwnedVariant, Variant};

use super::wayland::Trouble;
use crate::{lock, Clip, Clipboard};

pub const TEXT: [&str; 3] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];
pub const PNG: &str = "image/png";
pub const FILES: &str = "text/uri-list";
/// The same, as GNOME's Files wants it, and others that came from it.
pub const GNOME_FILES: &str = "x-special/gnome-copied-files";
/// Password managers offer this next to a secret.
pub const SECRET: &str = "x-kde-passwordManagerHint";
/// What the app carries, and a little more so that it can see there is more.
pub const MOST: u64 = 24 * 1024 * 1024 + 1;
/// The program that owns the clipboard may be slow to hand it over, or stuck.
pub const PATIENCE: Duration = Duration::from_secs(5);

pub enum Do {
    Ask,
    Read(&'static str, SyncSender<Vec<u8>>),
    Write(Clip),
}

#[derive(Default)]
struct State {
    change: i64,
    offered: Vec<String>,
    /// What we put there, for when a program here pastes it.
    ours: Option<Clip>,
}

pub struct Board {
    state: Mutex<State>,
    asks: UnboundedSender<Do>,
}

impl Board {
    pub fn new(asks: UnboundedSender<Do>) -> Board {
        Board { state: Mutex::default(), asks }
    }

    pub fn lose(&self) {
        let mut state = lock(&self.state);
        state.offered.clear();
        state.ours = None;
        state.change += 1;
    }
}

/// The names in a list of them. GNOME puts the list inside a struct, which the
/// portal's description does not mention.
fn names(value: &Variant) -> Vec<String> {
    match value {
        Variant::Str(name) => vec![name.to_string()],
        Variant::Array(list) => list.iter().flat_map(names).collect(),
        Variant::Structure(all) => all.fields().iter().flat_map(names).collect(),
        Variant::Variant(inner) => names(inner),
        _ => Vec::new(),
    }
}

/// Which of the offered kinds to take, the best first, and none for a secret
/// or nothing we carry. A list of addresses may turn out to have no files in
/// it, as when a browser copied a link; then the next one counts.
pub fn choose(offered: &[String]) -> Vec<&'static str> {
    let has = |kind: &str| offered.iter().any(|o| o.eq_ignore_ascii_case(kind));
    if has(SECRET) {
        return vec![];
    }
    let files = Some(FILES).filter(|kind| has(kind));
    files.into_iter().chain(TEXT.into_iter().chain([PNG]).find(|kind| has(kind))).collect()
}

/// What to offer a clip as.
pub fn kinds_of(clip: &Clip) -> &'static [&'static str] {
    match clip {
        Clip::Text(_) => &TEXT,
        Clip::Png(_) => &[PNG],
        Clip::Files(_) => &[FILES, GNOME_FILES],
    }
}

/// The files in a list of addresses, when they are all files of this computer.
fn files_in(list: &[u8]) -> Option<Vec<PathBuf>> {
    let lines = list.split(|b| *b == b'\n').map(<[u8]>::trim_ascii);
    let lines = lines.filter(|line| !line.is_empty() && !line.starts_with(b"#"));
    let file = |line: &[u8]| {
        let path = line.strip_prefix(b"file://")?;
        let path = path.strip_prefix(b"localhost").unwrap_or(path);
        let mut plain = Vec::with_capacity(path.len());
        let mut rest = path;
        while let [first, more @ ..] = rest {
            let code = more.get(..2).filter(|_| *first == b'%');
            let byte = code.and_then(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok());
            plain.push(byte.unwrap_or(*first));
            rest = if byte.is_some() { &more[2..] } else { more };
        }
        (plain.starts_with(b"/")).then(|| PathBuf::from(OsString::from_vec(plain)))
    };
    lines.map(file).collect::<Option<Vec<_>>>().filter(|files| !files.is_empty())
}

fn address_of(file: &Path) -> String {
    let mut address = String::from("file://");
    for byte in file.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(byte) {
            address.push(char::from(*byte));
        } else {
            address.push_str(&format!("%{byte:02X}"));
        }
    }
    address
}

pub fn clip_of(kind: &str, data: Vec<u8>) -> Option<Clip> {
    if data.is_empty() {
        return None;
    }
    if kind == PNG {
        return Some(Clip::Png(data));
    }
    if kind == FILES {
        return files_in(&data).map(Clip::Files);
    }
    let text = String::from_utf8_lossy(&data).replace("\r\n", "\n");
    Some(Clip::Text(text))
}

pub fn bytes_of(clip: &Clip, kind: &str) -> Option<Vec<u8>> {
    match clip {
        Clip::Text(text) if TEXT.contains(&kind) => Some(text.clone().into_bytes()),
        Clip::Png(png) if kind == PNG => Some(png.clone()),
        Clip::Files(files) => {
            let addresses = files.iter().map(|file| address_of(file));
            match kind {
                FILES => Some(addresses.map(|a| a + "\r\n").collect::<String>().into_bytes()),
                GNOME_FILES => {
                    let lines: Vec<String> = ["copy".into()].into_iter().chain(addresses).collect();
                    Some(lines.join("\n").into_bytes())
                }
                _ => None,
            }
        }
        _ => None,
    }
}

impl Clipboard for Board {
    fn change(&self) -> i64 {
        lock(&self.state).change
    }

    fn read(&self) -> Option<Clip> {
        let kinds = {
            let state = lock(&self.state);
            if state.ours.is_some() {
                return state.ours.clone();
            }
            choose(&state.offered)
        };
        kinds.into_iter().find_map(|kind| {
            let (done, wait) = sync_channel(1);
            self.asks.send(Do::Read(kind, done)).ok()?;
            clip_of(kind, wait.recv_timeout(PATIENCE).ok()?)
        })
    }

    fn write(&self, clip: &Clip) {
        {
            // Counted before this returns: the app takes the number after it
            // for this change, and a later one for the user's.
            let mut state = lock(&self.state);
            state.ours = Some(clip.clone());
            state.change += 1;
        }
        let _ = self.asks.send(Do::Write(clip.clone()));
    }
}

/// The end of a pipe, made to wait for the other. GNOME's do not.
fn waiting(fd: OwnedFd) -> std::io::Result<File> {
    // SAFETY: the descriptor is open, and only its flags change.
    let done = unsafe {
        let flags = libc::fcntl(fd.as_raw_fd(), libc::F_GETFL);
        flags != -1 && libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags & !libc::O_NONBLOCK) != -1
    };
    match done {
        true => Ok(File::from(fd)),
        false => Err(std::io::Error::last_os_error()),
    }
}

/// Asks for the clipboard, which must be done before the session starts.
pub async fn request(session: &Session<RemoteDesktop>) -> Option<Portal> {
    let portal = Portal::new().await.ok()?;
    portal.request(session, Default::default()).await.ok()?;
    Some(portal)
}

/// Answers the rest of the app, and programs that paste, until the app goes.
pub async fn serve(
    board: &Board,
    portal: Option<&Portal>,
    session: &Session<RemoteDesktop>,
    asks: &mut UnboundedReceiver<Do>,
) -> Result<(), Trouble> {
    let (mut changes, mut pastes) = match portal {
        Some(portal) => (
            // Not through ashpd, which drops GNOME's: see `names`.
            Either::Left(
                portal
                    .receive_signal("SelectionOwnerChanged")
                    .await
                    .map_err(|e| Trouble::from(e.to_string()))?,
            ),
            Either::Left(Box::pin(portal.receive_selection_transfer::<RemoteDesktop>().await?)),
        ),
        None => (Either::Right(stream::pending()), Either::Right(stream::pending())),
    };
    loop {
        tokio::select! {
            ask = asks.recv() => match (ask, portal) {
                (None, _) => return Ok(()),
                (Some(Do::Read(kind, done)), Some(portal)) => {
                    match portal.selection_read(session, kind).await {
                        Ok(fd) => {
                            // A thread, for the other program may never finish.
                            tokio::task::spawn_blocking(move || {
                                let mut data = Vec::new();
                                let read = waiting(fd.into())
                                    .and_then(|file| file.take(MOST).read_to_end(&mut data));
                                match read {
                                    Ok(_) => drop(done.send(data)),
                                    Err(e) => log::info!("the clipboard was not read: {e}"),
                                }
                            });
                        }
                        Err(error) => log::info!("the clipboard was not read: {error}"),
                    }
                }
                (Some(Do::Write(clip)), Some(portal)) => {
                    let options = SetSelectionOptions::default().set_mime_types(kinds_of(&clip));
                    if let Err(error) = portal.set_selection(session, options).await {
                        log::info!("the clipboard was not written: {error}");
                    }
                }
                _ => {}
            },
            Some(change) = changes.next() => {
                let body = change.body();
                type Said = (OwnedObjectPath, HashMap<String, OwnedVariant>);
                let Ok((_, said)) = body.deserialize::<Said>() else { continue };
                let is = |v: &OwnedVariant| matches!(**v, Variant::Bool(true));
                if said.get("session_is_owner").is_some_and(is) {
                    continue;
                }
                let mut state = lock(&board.state);
                state.ours = None;
                state.offered = said.get("mime_types").map(|v| names(v)).unwrap_or_default();
                state.change += 1;
            }
            Some((_, kind, serial)) = pastes.next() => {
                let Some(portal) = portal else { continue };
                let ours = lock(&board.state).ours.clone();
                let data = ours.and_then(|clip| bytes_of(&clip, &kind));
                let Ok(fd) = portal.selection_write(session, serial).await else { continue };
                let written = tokio::task::spawn_blocking(move || {
                    let Ok(mut file) = waiting(fd.into()) else { return false };
                    data.is_some_and(|data| file.write_all(&data).is_ok())
                });
                let done = tokio::time::timeout(PATIENCE, written).await;
                let done = matches!(done, Ok(Ok(true)));
                portal.selection_write_done(session, serial, done).await?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offered(kinds: &[&str]) -> Vec<String> {
        kinds.iter().map(|k| (*k).to_owned()).collect()
    }

    #[test]
    fn a_secret_is_left_where_it_is() {
        assert!(choose(&offered(&["text/plain", SECRET])).is_empty());
        assert!(choose(&offered(&[FILES, SECRET])).is_empty());
        assert_eq!(choose(&offered(&["text/html", "text/plain"])), ["text/plain"]);
        assert_eq!(choose(&offered(&["TEXT/PLAIN;charset=UTF-8"])), [TEXT[0]]);
        assert_eq!(choose(&offered(&["image/jpeg", "image/png"])), [PNG]);
        assert_eq!(choose(&offered(&["text/plain", FILES])), [FILES, "text/plain"]);
        assert!(choose(&offered(&["application/x-thing"])).is_empty());
    }

    #[test]
    fn files_are_named_by_their_addresses() {
        let files = Clip::Files(vec!["/a b/ü%.txt".into(), "/c".into()]);
        let list = bytes_of(&files, FILES).unwrap();
        assert_eq!(list, b"file:///a%20b/%C3%BC%25.txt\r\nfile:///c\r\n");
        assert_eq!(clip_of(FILES, list), Some(files.clone()));
        assert_eq!(
            bytes_of(&files, GNOME_FILES).unwrap(),
            b"copy\nfile:///a%20b/%C3%BC%25.txt\nfile:///c"
        );
        assert_eq!(bytes_of(&files, TEXT[0]), None);
        let read = |list: &str| clip_of(FILES, list.into());
        assert_eq!(read("# from here\nfile://localhost/c\n"), Some(Clip::Files(vec!["/c".into()])));
        for other in
            ["https://example.org/\n", "file://nas/share\n", "file:///a\nhttp://b/\n", "#\n"]
        {
            assert_eq!(read(other), None, "{other}");
        }
        assert_eq!(
            read("file:///100%\nfile:///%zz"),
            Some(Clip::Files(vec!["/100%".into(), "/%zz".into()]))
        );
    }

    #[test]
    fn a_list_of_kinds_is_read_with_and_without_a_struct_round_it() {
        let list = || vec!["text/plain", "image/png"];
        assert_eq!(names(&Variant::new(list())), list());
        assert_eq!(names(&Variant::new((list(),))), list());
        assert!(names(&Variant::new(3)).is_empty());
    }

    #[test]
    fn a_clip_is_given_only_as_what_it_is() {
        let text = Clip::Text("a\nb".into());
        assert_eq!(bytes_of(&text, TEXT[1]), Some(b"a\nb".to_vec()));
        assert_eq!(bytes_of(&text, PNG), None);
        assert_eq!(clip_of(TEXT[0], b"a\r\nb".to_vec()), Some(text));
        assert_eq!(clip_of(TEXT[0], vec![]), None);
    }
}
