//! Copied files as one stream of bytes, and back. They are read from the disk
//! as they leave and written to it as they come, so their size is not held in
//! memory.
//!
//! The stream is, for each file and folder, the length of a header, the header
//! and the contents. A header has one name and the number of the folder that
//! it goes in, so nothing that comes can point to a place outside.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

/// How much is copied to another device, which happens each time the pointer
/// goes there with new files on the clipboard. The phone app has it too, as
/// `Files.MOST`.
pub const MOST: u64 = 1024 * 1024 * 1024;
const MOST_ENTRIES: usize = 10_000;
const MOST_HEADER: usize = 4096;
/// The longest stream: what is in the files, and what is said about them.
pub const LONGEST: u64 = MOST + 16 * 1024 * 1024;

struct Entry {
    path: PathBuf,
    header: Vec<u8>,
    size: u64,
}

/// Files on their way out.
pub struct Packer {
    entries: std::vec::IntoIter<Entry>,
    header: io::Cursor<Vec<u8>>,
    body: Option<(File, u64)>,
    pub length: u64,
    pub count: usize,
}

fn too_much() -> io::Error {
    io::Error::new(io::ErrorKind::FileTooLarge, "more than hopdesk copies at once")
}

impl Packer {
    /// Looks at what there is, folders with everything in them. Links inside
    /// a folder are left out: they may lead anywhere, also back.
    pub fn new(paths: &[PathBuf]) -> io::Result<Packer> {
        let mut entries = Vec::new();
        let (mut files, mut total) = (0, 0);
        let mut waiting: Vec<(PathBuf, Option<usize>)> =
            paths.iter().rev().map(|path| (path.clone(), None)).collect();
        while let Some((path, inside)) = waiting.pop() {
            let about = match inside {
                None => std::fs::metadata(&path)?,
                Some(_) => std::fs::symlink_metadata(&path)?,
            };
            if !about.is_dir() && !about.is_file() {
                continue;
            }
            let Some(name) = path.file_name() else { continue };
            let mut header = json!({ "name": name.to_string_lossy(), "in": inside });
            let size = if about.is_dir() {
                0
            } else {
                files += 1;
                header["size"] = about.len().into();
                header["run"] = can_run(&about).into();
                about.len()
            };
            total += size;
            if total > MOST || entries.len() >= MOST_ENTRIES {
                return Err(too_much());
            }
            if about.is_dir() {
                let mut within = std::fs::read_dir(&path)?
                    .map(|e| e.map(|e| (e.path(), Some(entries.len()))))
                    .collect::<Result<Vec<_>, _>>()?;
                within.sort();
                waiting.extend(within.into_iter().rev());
            }
            entries.push(Entry { path, header: header.to_string().into_bytes(), size });
        }
        let length = entries.iter().map(|e| 4 + e.header.len() as u64 + e.size).sum();
        Ok(Packer {
            entries: entries.into_iter(),
            header: io::Cursor::default(),
            body: None,
            length,
            count: files,
        })
    }

    /// The next bytes, `most` unless it is the end. Fails when a file is not
    /// what it was when the copy began.
    pub fn next(&mut self, most: usize) -> io::Result<Vec<u8>> {
        let mut out = Vec::with_capacity(most);
        while out.len() < most {
            let room = (most - out.len()) as u64;
            if (&mut self.header).take(room).read_to_end(&mut out)? > 0 {
                continue;
            }
            if let Some((file, left)) = &mut self.body {
                if *left > 0 {
                    let read = file.take(room.min(*left)).read_to_end(&mut out)? as u64;
                    if read == 0 {
                        return Err(io::Error::other("a file changed while it was copied"));
                    }
                    *left -= read;
                    continue;
                }
                self.body = None;
            }
            let Some(Entry { path, header, size }) = self.entries.next() else { break };
            let mut said = (header.len() as u32).to_be_bytes().to_vec();
            said.extend(header);
            self.header = io::Cursor::new(said);
            if size > 0 {
                self.body = Some((File::open(path)?, size));
            }
        }
        Ok(out)
    }
}

/// Whether files can go, as far as that shows before they do. Seeing a file
/// does not mean that it may be read, on a Mac above all.
pub fn check(paths: &[PathBuf]) -> io::Result<()> {
    for path in paths {
        if std::fs::metadata(path)?.is_file() {
            File::open(path)?;
        }
    }
    match Packer::new(paths)?.length {
        0 => Err(io::Error::other("nothing that can be sent")),
        _ => Ok(()),
    }
}

#[cfg(unix)]
fn can_run(about: &std::fs::Metadata) -> bool {
    std::os::unix::fs::PermissionsExt::mode(&about.permissions()) & 0o100 != 0
}

#[cfg(not(unix))]
fn can_run(_: &std::fs::Metadata) -> bool {
    false
}

/// A name another system gave, made into one that is only a name here.
fn safe(name: &str, windows: bool) -> String {
    let bad =
        |c: char| c == '/' || c == '\0' || windows && (c.is_control() || "\\:*?\"<>|".contains(c));
    let mut name = name.replace(bad, "_");
    if windows {
        name.truncate(name.trim_end_matches(['.', ' ']).len());
        let stem = name.split('.').next().unwrap_or_default().trim_end().to_uppercase();
        let port = |kind| {
            stem.strip_prefix(kind).is_some_and(|n: &str| {
                n.chars().count() == 1 && n.chars().all(|c| "0123456789¹²³".contains(c))
            })
        };
        let device = matches!(&*stem, "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$");
        if device || port("COM") || port("LPT") {
            name.insert(0, '_');
        }
    }
    if matches!(&*name, "" | "." | "..") {
        return "_".into();
    }
    name
}

/// `a.txt`, `a 2.txt` and so on: two names may be one on this system.
fn numbered(name: &str, n: usize) -> String {
    match (n, name.rsplit_once('.')) {
        (1, _) => name.to_owned(),
        (_, Some((stem, end))) if !stem.is_empty() => format!("{stem} {n}.{end}"),
        _ => format!("{name} {n}"),
    }
}

/// Files on their way in, into a folder of their own.
pub struct Unpacker {
    folder: PathBuf,
    header: Vec<u8>,
    body: Option<(File, u64)>,
    /// Where each folder went, by its number, and `None` for a file.
    made: Vec<Option<PathBuf>>,
    top: Vec<PathBuf>,
    kept: bool,
}

impl Unpacker {
    /// `folder` must not exist.
    pub fn new(folder: PathBuf) -> io::Result<Unpacker> {
        // Private, as the folder it goes in is.
        std::fs::create_dir(&folder)?;
        let (header, made, top) = Default::default();
        Ok(Unpacker { folder, header, body: None, made, top, kept: false })
    }

    pub fn take(&mut self, mut data: &[u8]) -> io::Result<()> {
        while !data.is_empty() {
            if let Some((file, left)) = &mut self.body {
                let now = usize::try_from(*left).unwrap_or(usize::MAX).min(data.len());
                file.write_all(&data[..now])?;
                *left -= now as u64;
                data = &data[now..];
                if *left == 0 {
                    self.body = None;
                }
                continue;
            }
            let whole = match self.header.first_chunk::<4>() {
                Some(length) => 4 + u32::from_be_bytes(*length) as usize,
                None => 4,
            };
            if whole > 4 + MOST_HEADER {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let now = (whole - self.header.len()).min(data.len());
            self.header.extend(&data[..now]);
            data = &data[now..];
            if self.header.len() == whole && whole > 4 {
                let said = serde_json::from_slice(&self.header[4..])?;
                self.header.clear();
                self.begin(&said)?;
            } else if self.header.starts_with(&[0; 4]) {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        Ok(())
    }

    fn begin(&mut self, said: &Value) -> io::Result<()> {
        let wrong = || io::Error::from(io::ErrorKind::InvalidData);
        if self.made.len() >= MOST_ENTRIES {
            return Err(too_much());
        }
        let inside = match &said["in"] {
            Value::Null => None,
            number => {
                let at = number.as_u64().and_then(|n| usize::try_from(n).ok());
                Some(at.and_then(|n| self.made.get(n)?.clone()).ok_or_else(wrong)?)
            }
        };
        let name = safe(said["name"].as_str().ok_or_else(wrong)?, cfg!(windows));
        let folder = inside.as_deref().unwrap_or(&self.folder);
        let size = said["size"].as_u64();
        let run = said["run"] == true;
        let (path, file) = create(folder, &name, size.is_none(), run)?;
        if inside.is_none() {
            self.top.push(path.clone());
        }
        self.made.push(file.is_none().then_some(path));
        self.body = file.zip(size).filter(|(_, size)| *size > 0);
        Ok(())
    }

    /// What was copied, when all of it is here.
    pub fn finish(mut self) -> io::Result<Vec<PathBuf>> {
        if self.body.is_some() || !self.header.is_empty() || self.top.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.kept = true;
        Ok(std::mem::take(&mut self.top))
    }
}

impl Drop for Unpacker {
    fn drop(&mut self) {
        if !self.kept {
            self.body = None;
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }
}

/// Makes a file or a folder that was not there. It never opens one that is.
fn create(
    folder: &Path,
    name: &str,
    is_folder: bool,
    run: bool,
) -> io::Result<(PathBuf, Option<File>)> {
    for n in 1..1000 {
        let path = folder.join(numbered(name, n));
        let made = if is_folder {
            std::fs::create_dir(&path).map(|()| None)
        } else {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, if run { 0o755 } else { 0o644 });
            options.open(&path).map(Some)
        };
        match made {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
            Ok(file) => return Ok((path, file)),
        }
    }
    let _ = run;
    Err(io::ErrorKind::AlreadyExists.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(entries: &[(Value, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        for (header, body) in entries {
            let header = header.to_string();
            out.extend((header.len() as u32).to_be_bytes());
            out.extend(header.as_bytes());
            out.extend(*body);
        }
        out
    }

    #[test]
    fn files_and_folders_arrive_as_they_were() {
        let from = tempfile::tempdir().unwrap();
        let to = tempfile::tempdir().unwrap();
        let photos = from.path().join("photos");
        std::fs::create_dir_all(photos.join("deep/empty")).unwrap();
        let big: Vec<u8> = (0..300_000u32).map(|n| (n % 251) as u8).collect();
        std::fs::write(photos.join("deep/big.bin"), &big).unwrap();
        std::fs::write(photos.join("nothing"), b"").unwrap();
        std::fs::write(from.path().join("héllo.txt"), b"hello").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc", photos.join("away")).unwrap();

        let copied = [photos, from.path().join("héllo.txt")];
        // Every way the stream can be cut up, more or less.
        for part in [7, 1000, 120 * 1024, 1 << 20] {
            let mut packer = Packer::new(&copied).unwrap();
            assert_eq!(packer.count, 3);
            let folder = to.path().join(part.to_string());
            let mut unpacker = Unpacker::new(folder.clone()).unwrap();
            let mut length = 0;
            loop {
                let data = packer.next(part).unwrap();
                length += data.len() as u64;
                unpacker.take(&data).unwrap();
                if data.len() < part {
                    break;
                }
            }
            assert_eq!(length, packer.length);
            let top = unpacker.finish().unwrap();
            assert_eq!(top, [folder.join("photos"), folder.join("héllo.txt")]);
            assert_eq!(std::fs::read(folder.join("photos/deep/big.bin")).unwrap(), big);
            assert_eq!(std::fs::read(folder.join("photos/nothing")).unwrap(), b"");
            assert!(folder.join("photos/deep/empty").is_dir());
            assert!(!folder.join("photos/away").exists(), "a link was followed");
            assert_eq!(std::fs::read(&top[1]).unwrap(), b"hello");
        }
    }

    #[test]
    fn nothing_that_comes_is_written_outside_or_over_something() {
        let to = tempfile::tempdir().unwrap();
        let folder = to.path().join("in");
        let mut unpacker = Unpacker::new(folder.clone()).unwrap();
        let sent = stream(&[
            (json!({ "name": "../../evil", "size": 1 }), b"1"),
            (json!({ "name": "..", "size": 1 }), b"2"),
            (json!({ "name": "/etc/evil", "size": 1 }), b"3"),
            (json!({ "name": "a.txt", "size": 1 }), b"4"),
            (json!({ "name": "a.txt", "size": 1 }), b"5"),
        ]);
        unpacker.take(&sent).unwrap();
        let top = unpacker.finish().unwrap();
        assert!(top.iter().all(|path| path.parent() == Some(&*folder) && path.is_file()));
        assert_eq!(std::fs::read(folder.join("a.txt")).unwrap(), b"4");
        assert_eq!(std::fs::read(folder.join("a 2.txt")).unwrap(), b"5");
        assert_eq!(std::fs::read_dir(to.path()).unwrap().count(), 1);

        for bad in [
            stream(&[(json!({ "name": "x", "in": 0 }), b"")]),
            stream(&[
                (json!({ "name": "f", "size": 1 }), b"1"),
                (json!({ "name": "x", "in": 0 }), b""),
            ]),
            stream(&[(json!({ "in": null }), b"")]),
            vec![0, 0, 0, 0],
            vec![255; 8],
            b"\0\0\0\x02no".to_vec(),
        ] {
            let folder = to.path().join("bad");
            assert!(Unpacker::new(folder.clone()).unwrap().take(&bad).is_err());
            assert!(!folder.exists(), "what was half made stayed");
        }
        let mut cut_off = Unpacker::new(to.path().join("cut")).unwrap();
        cut_off.take(&sent[..sent.len() - 1]).unwrap();
        assert!(cut_off.finish().is_err());
    }

    #[test]
    fn a_name_is_only_a_name_on_every_system() {
        assert_eq!(safe("what: a/b?.txt", false), "what: a_b?.txt");
        assert_eq!(safe("what: a\\b?.txt", true), "what_ a_b_.txt");
        for (name, there) in [
            ("..", "_"),
            ("", "_"),
            ("...", "_"),
            ("end. ", "end"),
            ("nul", "_nul"),
            ("Com1.txt", "_Com1.txt"),
            ("LPT².txt", "_LPT².txt"),
            ("CONIN$", "_CONIN$"),
            ("console", "console"),
            ("com10", "com10"),
        ] {
            assert_eq!(safe(name, true), there);
        }
        assert_eq!(numbered("a.tar.gz", 2), "a.tar 2.gz");
        assert_eq!(numbered(".profile", 2), ".profile 2");
    }

    #[test]
    fn too_much_and_a_file_that_shrinks_are_noticed() {
        let from = tempfile::tempdir().unwrap();
        let path = from.path().join("large");
        // Takes no room on the disk.
        File::create(&path).unwrap().set_len(MOST + 1).unwrap();
        let error = Packer::new(std::slice::from_ref(&path)).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
        File::create(&path).unwrap().set_len(1000).unwrap();
        let mut packer = Packer::new(std::slice::from_ref(&path)).unwrap();
        File::create(&path).unwrap().set_len(10).unwrap();
        assert!(packer.next(4096).is_err());
        assert!(Packer::new(&[from.path().join("gone")]).is_err());
    }
}
