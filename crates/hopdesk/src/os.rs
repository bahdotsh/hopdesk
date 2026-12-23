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
    if admin::elevated() {
        // Else the browser would run as administrator too.
        return admin::open_as_user(std::path::Path::new(url));
    }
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

/// Running as administrator, which is the only way to control programs that do.
///
/// A task that Windows starts with the user's full rights needs no question
/// each time. What it starts is a copy under Program Files: a file that any
/// program can replace would give all of them those rights.
#[cfg(windows)]
pub mod admin {
    use std::io;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    pub use hopdesk_platform::windows::{may_elevate, this_is_elevated as elevated};
    use windows_sys::core::w;
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::System::SystemInformation::{
        GetSystemDirectoryW, GetSystemWindowsDirectoryW,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, WaitForSingleObject, INFINITE,
    };
    use windows_sys::Win32::UI::Shell::{
        FOLDERID_ProgramFiles, SHGetKnownFolderPath, ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS,
        SHELLEXECUTEINFOW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    const NO_WINDOW: u32 = 0x0800_0000;
    const PROGRAMS: [&str; 2] = ["hopdesk.exe", "hopdeskw.exe"];

    /// `DOMAIN\name`.
    fn user() -> io::Result<String> {
        let var = |name| std::env::var(name).map_err(io::Error::other);
        Ok(format!("{}\\{}", var("USERDOMAIN")?, var("USERNAME")?))
    }

    /// What a user's task and its file are called.
    fn name(user: &str) -> String {
        let short = user.rsplit('\\').next().unwrap_or(user);
        format!("hopdesk administrator {short}")
    }

    /// The folder of the copy. Asked of Windows, for any program of the user's
    /// can change what the environment says.
    fn folder() -> io::Result<PathBuf> {
        let mut path = std::ptr::null_mut();
        // SAFETY: Windows gives a string that ends with a zero, freed once.
        let text = unsafe {
            let none = std::ptr::null_mut();
            if SHGetKnownFolderPath(&FOLDERID_ProgramFiles, 0, none, &mut path) != 0 {
                return Err(io::Error::other("Windows did not say where Program Files is"));
            }
            let length = (0..).take_while(|i| *path.add(*i) != 0).count();
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(path, length));
            CoTaskMemFree(path.cast());
            text
        };
        Ok(Path::new(&text).join("hopdesk"))
    }

    /// A program of Windows' own, by its whole path.
    fn system(ask: unsafe extern "system" fn(*mut u16, u32) -> u32, name: &str) -> Command {
        let mut path = [0u16; 260];
        // SAFETY: the buffer has the size given.
        let length = unsafe { ask(path.as_mut_ptr(), path.len() as u32) } as usize;
        let folder = String::from_utf16_lossy(&path[..length.min(path.len())]);
        let mut command = Command::new(Path::new(&folder).join(name));
        command.creation_flags(NO_WINDOW);
        command
    }

    fn tasks(args: &[&str]) -> io::Result<()> {
        let out = system(GetSystemDirectoryW, "schtasks.exe").args(args).output()?;
        match out.status.success() {
            true => Ok(()),
            false => Err(io::Error::other(String::from_utf8_lossy(&out.stderr).trim().to_owned())),
        }
    }

    pub(super) fn task(user: &str, program: &str) -> String {
        let safe =
            |text: &str| text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        let (user, program) = (safe(user), safe(program));
        // A task has a low priority unless it says otherwise, and stops after
        // three days or on battery.
        format!(
            r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Principals><Principal id="user">
    <UserId>{user}</UserId>
    <LogonType>InteractiveToken</LogonType>
    <RunLevel>HighestAvailable</RunLevel>
  </Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>4</Priority>
  </Settings>
  <Actions Context="user"><Exec>
    <Command>"{program}"</Command>
    <Arguments>run --background --by-task</Arguments>
  </Exec></Actions>
</Task>
"#
        )
    }

    pub(super) fn install(from: &Path, to: &Path, user: &str) -> io::Result<()> {
        std::fs::create_dir_all(to)?;
        if from != to {
            for program in PROGRAMS.iter().filter(|p| from.join(p).exists()) {
                std::fs::copy(from.join(program), to.join(program))?;
            }
        }
        let program = PROGRAMS.iter().rev().map(|p| to.join(p)).find(|p| p.exists());
        let program = program.ok_or_else(|| io::Error::other("hopdesk.exe was not found"))?;
        let text = task(user, &program.to_string_lossy());
        let text = "\u{feff}".encode_utf16().chain(text.encode_utf16());
        let file = to.join(name(user)).with_extension("xml");
        std::fs::write(&file, text.flat_map(u16::to_le_bytes).collect::<Vec<_>>())?;
        let made = tasks(&["/Create", "/F", "/TN", &name(user), "/XML", &file.to_string_lossy()]);
        if made.is_err() {
            let _ = std::fs::remove_file(&file); // it stands for the task
        }
        made
    }

    pub(super) fn remove(to: &Path, user: &str) -> io::Result<()> {
        tasks(&["/Delete", "/F", "/TN", &name(user)])?;
        std::fs::remove_file(to.join(name(user)).with_extension("xml"))
    }

    fn here() -> io::Result<PathBuf> {
        let me = std::env::current_exe()?;
        me.parent()
            .map(Path::to_owned)
            .ok_or_else(|| io::Error::other("this program has no folder"))
    }

    /// The half that Windows asks the user about, in a process of its own.
    pub fn install_for(user: &str) -> io::Result<()> {
        install(&here()?, &folder()?, user)
    }

    fn installed() -> bool {
        let file = || Ok::<_, io::Error>(folder()?.join(name(&user()?)).with_extension("xml"));
        file().is_ok_and(|file| file.exists())
    }

    /// Whether the task is there and this is what it started.
    pub fn on() -> bool {
        elevated() && installed()
    }

    /// Waits for the user, whom Windows asks.
    pub fn turn_on() -> io::Result<()> {
        let user = user()?;
        if elevated() {
            return install_for(&user);
        }
        let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let file = wide(&super::program()?.to_string_lossy());
        let args = wide(&format!("as-admin \"{user}\""));
        // SAFETY: the struct's strings outlive the call, and the process
        // handle it gives is closed once.
        let code = unsafe {
            let mut ask: SHELLEXECUTEINFOW = std::mem::zeroed();
            ask.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
            ask.fMask = SEE_MASK_NOCLOSEPROCESS;
            ask.lpVerb = w!("runas");
            ask.lpFile = file.as_ptr();
            ask.lpParameters = args.as_ptr();
            ask.nShow = SW_HIDE;
            if ShellExecuteExW(&mut ask) == 0 {
                let error = io::Error::last_os_error();
                return Err(match error.raw_os_error() {
                    Some(code) if code as u32 == ERROR_CANCELLED => {
                        io::Error::other("Windows was told not to allow it.")
                    }
                    _ => error,
                });
            }
            let mut code = 1;
            if WaitForSingleObject(ask.hProcess, INFINITE) == WAIT_OBJECT_0 {
                GetExitCodeProcess(ask.hProcess, &mut code);
            }
            CloseHandle(ask.hProcess);
            code
        };
        match code {
            0 => Ok(()),
            _ => Err(io::Error::other("Windows did not make the task that starts hopdesk.")),
        }
    }

    pub fn turn_off() -> io::Result<()> {
        remove(&folder()?, &user()?)
    }

    /// Starts the app again after this one has ended, with the rights now
    /// chosen.
    pub fn start_again() -> io::Result<()> {
        if installed() {
            return tasks(&["/Run", "/TN", &name(&user()?)]);
        }
        open_as_user(&super::program()?);
        Ok(())
    }

    /// Whether the task took over from this process, which then has to end. A
    /// copy older than this program does not: the user would run the old one
    /// without knowing.
    pub fn hand_over() -> bool {
        if elevated() || !installed() {
            return false;
        }
        let same = || {
            let me = super::program()?;
            let copy = folder()?.join(me.file_name().unwrap_or_default());
            Ok::<_, io::Error>(me == copy || std::fs::read(&me)? == std::fs::read(copy)?)
        };
        if !same().unwrap_or(false) {
            log::warn!(
                "this version may not control programs run as administrator until that is \
                 switched on again in the settings"
            );
            return false;
        }
        match start_again() {
            Ok(()) => true,
            Err(error) => {
                log::warn!("hopdesk could not start as administrator: {error}");
                false
            }
        }
    }

    /// Opens a page or a program as the desktop would, without this process's
    /// rights.
    pub fn open_as_user(what: &Path) {
        if let Err(error) = system(GetSystemWindowsDirectoryW, "explorer.exe").arg(what).spawn() {
            log::warn!("Windows did not open what hopdesk asked for: {error}");
        }
    }
}

#[cfg(not(windows))]
pub mod admin {
    use std::io;

    fn no<T>() -> io::Result<T> {
        Err(io::Error::other("this is for Windows"))
    }

    pub fn may_elevate() -> bool {
        false
    }

    pub fn on() -> bool {
        false
    }

    pub fn install_for(_: &str) -> io::Result<()> {
        no()
    }

    pub fn turn_on() -> io::Result<()> {
        no()
    }

    pub fn turn_off() -> io::Result<()> {
        no()
    }

    pub fn start_again() -> io::Result<()> {
        no()
    }

    pub fn hand_over() -> bool {
        false
    }
}

#[cfg(target_os = "linux")]
pub mod autostart {
    use std::io;
    use std::path::PathBuf;

    /// A folder of the user's, by its variable or else under the home folder.
    fn folder(name: &str, usual: &str) -> Option<PathBuf> {
        let var = |name| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        var(name).or_else(|| Some(var("HOME")?.join(usual)))
    }

    fn entry() -> Option<PathBuf> {
        Some(folder("XDG_CONFIG_HOME", ".config")?.join("autostart/hopdesk.desktop"))
    }

    /// Puts hopdesk among the desktop's apps, where a click opens its settings:
    /// GNOME has no place for a tray icon.
    pub fn add_to_apps() -> io::Result<()> {
        let Some(data) = folder("XDG_DATA_HOME", ".local/share") else { return Ok(()) };
        let path = data.join("applications/hopdesk.desktop");
        let text = desktop(&super::program()?.to_string_lossy(), "open");
        if std::fs::read_to_string(&path).is_ok_and(|old| old == text) {
            return Ok(());
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, text)
    }

    pub fn enabled() -> bool {
        entry().is_some_and(|path| path.exists())
    }

    /// The program as the Exec line wants it: quoted, with what is special
    /// between quotes marked, and then the marks once more, for the file.
    pub(super) fn desktop(program: &str, command: &str) -> String {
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
             Exec=\"{quoted}\" {command}\nIcon=input-mouse\nTerminal=false\n"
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
        std::fs::write(path, desktop(&super::program()?.to_string_lossy(), "run --background"))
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

    /// On a real Task Scheduler, which only the machines that test this let it
    /// change.
    #[cfg(windows)]
    #[test]
    fn windows_takes_the_task_and_lets_go_of_it() {
        assert!(admin::task("PC\\A & B", "C:\\x.exe").contains("<UserId>PC\\A &amp; B</UserId>"));
        if std::env::var_os("GITHUB_ACTIONS").is_none() {
            return;
        }
        let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let user = format!(
            "{}\\{}",
            std::env::var("USERDOMAIN").unwrap(),
            std::env::var("USERNAME").unwrap()
        );
        assert!(admin::install(from.path(), to.path(), &user).is_err(), "nothing to copy");
        std::fs::write(from.path().join("hopdeskw.exe"), "not a program").unwrap();
        admin::install(from.path(), to.path(), &user).unwrap();
        assert!(to.path().join("hopdeskw.exe").exists());
        admin::install(from.path(), to.path(), &user).unwrap(); // a newer version
        admin::remove(to.path(), &user).unwrap();
        assert!(admin::remove(to.path(), &user).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_login_item_names_the_program_whatever_its_path() {
        let entry = autostart::desktop("/opt/a b/100%/$x/hopdesk", "run --background");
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
