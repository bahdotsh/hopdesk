//! The few things each system does its own way: the key store, starting at
//! login, opening a page, and how much CPU this process has used.

use std::io;
use std::path::PathBuf;
use std::time::Duration;

#[cfg_attr(target_os = "android", allow(dead_code))]
const SERVICE: &str = "hopdesk";

fn from_hex(text: &str) -> Option<[u8; 32]> {
    let digits: Vec<u8> =
        text.trim().chars().map(|c| c.to_digit(16).map(|d| d as u8)).collect::<Option<_>>()?;
    let bytes: Vec<u8> = digits.as_chunks::<2>().0.iter().map(|[a, b]| a << 4 | b).collect();
    (digits.len() == 64).then(|| bytes.try_into().ok()).flatten()
}

/// The key that seals this profile's identity, kept by the system. The Python
/// version keeps it in the same place, so either finds the other's.
pub fn store_key(profile: &str) -> io::Result<[u8; 32]> {
    let account = format!("store-key:{profile}");
    if let Some(text) = keep::get(&account)? {
        return from_hex(&text)
            .ok_or_else(|| io::Error::other("the key in the system's key store is damaged"));
    }
    let mut key = [0; 32];
    getrandom::fill(&mut key).map_err(io::Error::other)?;
    let text: String = key.iter().map(|b| format!("{b:02x}")).collect();
    keep::set(&account, &text)?;
    Ok(key)
}

/// The program that runs with no console.
#[cfg_attr(target_os = "android", allow(dead_code))]
fn program() -> io::Result<PathBuf> {
    let me = std::env::current_exe()?;
    if cfg!(windows) {
        let windowed = me.with_file_name("hopdeskw.exe");
        if windowed.exists() {
            return Ok(windowed);
        }
    }
    Ok(me)
}

#[cfg(target_os = "macos")]
mod keep {
    use std::io;

    use security_framework::passwords::{get_generic_password, set_generic_password};

    use super::SERVICE;

    const NOT_FOUND: i32 = -25300;

    pub fn get(account: &str) -> io::Result<Option<String>> {
        match get_generic_password(SERVICE, account) {
            Ok(value) => String::from_utf8(value).map(Some).map_err(io::Error::other),
            Err(e) if e.code() == NOT_FOUND => Ok(None),
            Err(e) => Err(io::Error::other(format!("the keychain did not give the key: {e}"))),
        }
    }

    pub fn set(account: &str, value: &str) -> io::Result<()> {
        set_generic_password(SERVICE, account, value.as_bytes())
            .map_err(|e| io::Error::other(format!("the keychain did not keep the key: {e}")))
    }
}

#[cfg(windows)]
mod keep {
    use std::io;

    use windows_sys::Win32::Foundation::{GetLastError, ERROR_NOT_FOUND};
    use windows_sys::Win32::Security::Credentials::{
        CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_ENTERPRISE, CRED_TYPE_GENERIC,
    };

    use super::SERVICE;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    /// The user name and the value kept under `target`.
    fn read(target: &str) -> io::Result<Option<(String, String)>> {
        let target = wide(target);
        let mut found: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: Windows gives one struct, whose pointers live until the free.
        unsafe {
            if CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) == 0 {
                return match GetLastError() {
                    ERROR_NOT_FOUND => Ok(None),
                    code => Err(io::Error::from_raw_os_error(code as i32)),
                };
            }
            let it = &*found;
            let mut user = Vec::new();
            let mut at = it.UserName;
            while !at.is_null() && *at != 0 {
                user.push(*at);
                at = at.add(1);
            }
            let size = it.CredentialBlobSize as usize;
            let blob = match size {
                0 => &[][..],
                _ => std::slice::from_raw_parts(it.CredentialBlob, size),
            };
            // The Python version keeps UTF-16.
            let units: Vec<u16> =
                blob.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
            let out = (String::from_utf16_lossy(&user), String::from_utf16_lossy(&units));
            CredFree(found.cast());
            Ok(Some(out))
        }
    }

    pub fn get(account: &str) -> io::Result<Option<String>> {
        // Python's keyring keeps the newest under the bare service name, and
        // the others with their account before it.
        for target in [SERVICE.to_owned(), format!("{account}@{SERVICE}")] {
            if let Some((user, value)) = read(&target)? {
                if user == account {
                    return Ok(Some(value));
                }
            }
        }
        Ok(None)
    }

    pub fn set(account: &str, value: &str) -> io::Result<()> {
        let (mut target, mut user) = (wide(&format!("{account}@{SERVICE}")), wide(account));
        let mut blob: Vec<u8> = value.encode_utf16().flat_map(u16::to_le_bytes).collect();
        // SAFETY: the struct's pointers are to live buffers, which are copied.
        unsafe {
            let mut it: CREDENTIALW = std::mem::zeroed();
            it.Type = CRED_TYPE_GENERIC;
            it.TargetName = target.as_mut_ptr();
            it.UserName = user.as_mut_ptr();
            it.CredentialBlob = blob.as_mut_ptr();
            it.CredentialBlobSize = blob.len() as u32;
            it.Persist = CRED_PERSIST_ENTERPRISE;
            if CredWriteW(&it, 0) == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

/// The desktop's keyring: GNOME Keyring, KWallet or another that speaks the
/// Secret Service protocol.
#[cfg(target_os = "linux")]
mod keep {
    use std::collections::HashMap;
    use std::future::Future;
    use std::io;

    use secret_service::{EncryptionType, Error, SecretService};

    use super::SERVICE;

    fn told(error: Error) -> io::Error {
        io::Error::other(match error {
            Error::Unavailable => "this desktop has no keyring to keep hopdesk's key in. Install \
                                   and unlock one, such as gnome-keyring or KWallet."
                .to_owned(),
            Error::Prompt | Error::Locked => {
                "the keyring stayed locked. Unlock it and start hopdesk again.".into()
            }
            error => format!("the keyring did not answer: {error}"),
        })
    }

    fn ask<T>(what: impl Future<Output = Result<T, Error>>) -> io::Result<T> {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        runtime.block_on(what).map_err(told)
    }

    /// As Python's keyring names them, so either finds the other's.
    fn names(account: &str) -> HashMap<&str, &str> {
        HashMap::from([("service", SERVICE), ("username", account)])
    }

    async fn find(service: &SecretService<'_>, account: &str) -> Result<Option<Vec<u8>>, Error> {
        let found = service.search_items(names(account)).await?;
        let Some(item) = found.unlocked.first().or(found.locked.first()) else {
            return Ok(None);
        };
        if item.is_locked().await? {
            item.unlock().await?;
        }
        item.get_secret().await.map(Some)
    }

    pub fn get(account: &str) -> io::Result<Option<String>> {
        let found = ask(async {
            let service = SecretService::connect(EncryptionType::Dh).await?;
            if let Some(found) = find(&service, account).await? {
                return Ok(Some(found));
            }
            // Some keyrings do not say what they hold while they are locked,
            // and a new key would make this a new device.
            match service.get_default_collection().await {
                Ok(keyring) if keyring.is_locked().await? => keyring.unlock().await?,
                Ok(_) | Err(Error::NoResult) => return Ok(None),
                Err(error) => return Err(error),
            }
            find(&service, account).await
        })?;
        found.map(String::from_utf8).transpose().map_err(io::Error::other)
    }

    pub fn set(account: &str, value: &str) -> io::Result<()> {
        ask(async {
            let service = SecretService::connect(EncryptionType::Dh).await?;
            let keyring = service.get_default_collection().await?;
            if keyring.is_locked().await? {
                keyring.unlock().await?;
            }
            let (label, value) = (format!("hopdesk {account}"), value.as_bytes());
            keyring.create_item(&label, names(account), value, true, "text/plain").await?;
            Ok(())
        })
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod keep {
    use std::io;

    pub fn get(_: &str) -> io::Result<Option<String>> {
        Err(io::Error::other("hopdesk runs on macOS, Windows and Linux"))
    }

    pub fn set(_: &str, _: &str) -> io::Result<()> {
        Err(io::Error::other("hopdesk runs on macOS, Windows and Linux"))
    }
}

#[cfg(unix)]
pub fn cpu_time() -> Duration {
    // SAFETY: the struct is the one the call fills.
    let usage = unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut usage);
        usage
    };
    let time = |t: libc::timeval| {
        Duration::from_secs(t.tv_sec.max(0) as u64) + Duration::from_micros(t.tv_usec.max(0) as u64)
    };
    time(usage.ru_utime) + time(usage.ru_stime)
}

#[cfg(windows)]
pub fn cpu_time() -> Duration {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let mut times = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
    let [made, ended, kernel, user] = &mut times;
    // SAFETY: four structs for the call to fill.
    unsafe { GetProcessTimes(GetCurrentProcess(), made, ended, kernel, user) };
    let time = |t: &FILETIME| {
        let ticks = u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
        Duration::from_nanos(ticks * 100)
    };
    time(kernel) + time(user)
}

#[cfg(not(windows))]
pub fn open_url(url: &str) {
    let command = if cfg!(target_os = "macos") { "/usr/bin/open" } else { "xdg-open" };
    if let Err(error) = std::process::Command::new(command).arg(url).status() {
        log::warn!("the settings page did not open: {error}");
    }
}

#[cfg(windows)]
pub fn open_url(url: &str) {
    use windows_sys::core::w;
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
    let url: Vec<u16> = url.encode_utf16().chain([0]).collect();
    let none = std::ptr::null();
    // SAFETY: the strings end with a zero and outlive the call.
    let done = unsafe {
        ShellExecuteW(std::ptr::null_mut(), w!("open"), url.as_ptr(), none, none, SW_SHOWNORMAL)
    };
    if done as usize <= 32 {
        log::warn!("the settings page did not open");
    }
}

/// Start at login: a LaunchAgent on macOS, the Run key on Windows, an autostart
/// entry on Linux. Each belongs to this user and needs no administrator.
#[cfg(target_os = "macos")]
pub mod autostart {
    use std::io;
    use std::path::PathBuf;

    const LABEL: &str = "org.hopdesk.agent";

    fn agent() -> Option<PathBuf> {
        let home = std::env::var_os("HOME").map(PathBuf::from)?;
        Some(home.join("Library/LaunchAgents").join(format!("{LABEL}.plist")))
    }

    pub fn enabled() -> bool {
        agent().is_some_and(|path| path.exists())
    }

    pub(super) fn plist(program: &str) -> String {
        let program = program.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        // Started again if it crashes, but not after Quit.
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key><string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array><string>{program}</string><string>run</string><string>--background</string></array>
    <key>RunAtLoad</key><true/>
    <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
    <key>ProcessType</key><string>Interactive</string>
    <key>LimitLoadToSessionType</key><string>Aqua</string>
</dict>
</plist>
"#
        )
    }

    /// From the next login. The running app is left as it is.
    pub fn set_enabled(on: bool) -> io::Result<()> {
        let path = agent().ok_or_else(|| io::Error::other("this user has no home folder"))?;
        if !on {
            return match std::fs::remove_file(path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, plist(&super::program()?.to_string_lossy()))
    }
}

#[cfg(windows)]
pub mod autostart {
    use std::io;

    use windows_sys::core::{w, PCWSTR};
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ,
    };

    const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    const NAME: PCWSTR = w!("hopdesk");

    pub fn enabled() -> bool {
        let (kind, data, size) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        // SAFETY: asks only whether the value is there.
        let found =
            unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, NAME, RRF_RT_REG_SZ, kind, data, size) };
        found == ERROR_SUCCESS
    }

    /// From the next login. The running app is left as it is.
    pub fn set_enabled(on: bool) -> io::Result<()> {
        // SAFETY: the value has the size it is said to have, in bytes.
        let done = unsafe {
            if on {
                let program = super::program()?;
                let line = format!("\"{}\" run --background", program.display());
                let line: Vec<u16> = line.encode_utf16().chain([0]).collect();
                let size = line.len() as u32 * 2;
                RegSetKeyValueW(HKEY_CURRENT_USER, RUN, NAME, REG_SZ, line.as_ptr().cast(), size)
            } else {
                match RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME) {
                    ERROR_FILE_NOT_FOUND => ERROR_SUCCESS,
                    done => done,
                }
            }
        };
        match done {
            ERROR_SUCCESS => Ok(()),
            code => Err(io::Error::from_raw_os_error(code as i32)),
        }
    }
}

#[cfg(target_os = "linux")]
pub mod autostart {
    use std::io;
    use std::path::PathBuf;

    fn entry() -> Option<PathBuf> {
        let var = |name| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        let config = var("XDG_CONFIG_HOME").or_else(|| Some(var("HOME")?.join(".config")))?;
        Some(config.join("autostart/hopdesk.desktop"))
    }

    pub fn enabled() -> bool {
        entry().is_some_and(|path| path.exists())
    }

    /// The program as the Exec line wants it: quoted, with what is special
    /// between quotes marked, and then the marks once more, for the file.
    pub(super) fn desktop(program: &str) -> String {
        let mut quoted = String::new();
        for c in program.chars() {
            match c {
                '"' | '`' | '$' => quoted.extend(["\\\\", c.encode_utf8(&mut [0; 4])]),
                '\\' => quoted.push_str("\\\\\\\\"),
                '%' => quoted.push_str("%%"),
                c => quoted.push(c),
            }
        }
        format!(
            "[Desktop Entry]\nType=Application\nName=hopdesk\n\
             Comment=One keyboard and mouse for all your devices\n\
             Exec=\"{quoted}\" run --background\nIcon=input-mouse\nTerminal=false\n"
        )
    }

    /// From the next login. The running app is left as it is.
    pub fn set_enabled(on: bool) -> io::Result<()> {
        let path = entry().ok_or_else(|| io::Error::other("this user has no home folder"))?;
        if !on {
            return match std::fs::remove_file(path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, desktop(&super::program()?.to_string_lossy()))
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub mod autostart {
    use std::io;

    pub fn enabled() -> bool {
        false
    }

    pub fn set_enabled(_: bool) -> io::Result<()> {
        Err(io::Error::other("start at login works on macOS, Windows and Linux"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_whole_key_is_taken() {
        assert_eq!(from_hex(&"0f".repeat(32)), Some([15; 32]));
        for bad in ["", "0f", &"0g".repeat(32), &"0f".repeat(33)] {
            assert_eq!(from_hex(bad), None);
        }
    }

    #[test]
    fn cpu_time_grows() {
        let before = cpu_time();
        let end = std::time::Instant::now() + Duration::from_millis(60);
        while std::time::Instant::now() < end {}
        assert!(cpu_time() > before);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_login_item_names_the_program_whatever_its_path() {
        let entry = autostart::desktop("/opt/a b/100%/$x/hopdesk");
        assert!(entry.contains("\nExec=\"/opt/a b/100%%/\\\\$x/hopdesk\" run --background\n"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_login_item_is_a_property_list_macos_reads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.plist");
        std::fs::write(&path, autostart::plist("/Apps/A & <B>/hopdesk")).unwrap();
        let get = std::process::Command::new("/usr/bin/plutil")
            .args(["-extract", "ProgramArguments.0", "raw"])
            .arg(&path)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&get.stdout).trim(), "/Apps/A & <B>/hopdesk");
    }
}
