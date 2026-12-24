//! Which app macOS asks the user about.
//!
//! A program started from a terminal acts with the terminal's permissions, and
//! macOS names the terminal when it asks. The app is to have its own.

use std::ffi::{c_void, CString};
use std::os::unix::ffi::OsStrExt;

use objc2_app_kit::NSRunningApplication;

const TRIED: &str = "HOPDESK_ON_ITS_OWN";

fn find(name: &std::ffi::CStr) -> Option<*mut c_void> {
    // SAFETY: a lookup by name.
    let found = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
    (!found.is_null()).then_some(found)
}

/// The process whose permissions this one has. The call is not in the headers,
/// but has been in every macOS since 10.14.
fn responsible() -> Option<i32> {
    type Ask = extern "C" fn(i32) -> i32;
    let ask = find(c"responsibility_get_pid_responsible_for_pid")?;
    // SAFETY: the function has this type.
    let ask = unsafe { std::mem::transmute::<*mut c_void, Ask>(ask) };
    Some(ask(std::process::id() as i32)).filter(|pid| *pid > 0)
}

/// What the app that has this process's permissions is called.
pub fn app() -> String {
    let named = responsible()
        .and_then(NSRunningApplication::runningApplicationWithProcessIdentifier)
        .and_then(|app| app.localizedName());
    named.map_or_else(|| "hopdesk".into(), |name| name.to_string())
}

/// Starts this program again, in the same process, with permissions of its own
/// if it has another app's. Only the app: a bare program has no name that
/// macOS could keep a permission under for longer than one build. Returns when
/// there is nothing to do, or, with the error, when it cannot. There is no log
/// yet to write that to.
///
/// Must be called while this process has one thread.
pub fn stand_alone() -> Option<std::io::Error> {
    let me = std::process::id() as i32;
    let program = std::env::current_exe().ok()?;
    let bundled = program.parent().is_some_and(|dir| dir.ends_with("Contents/MacOS"));
    if !bundled || std::env::var_os(TRIED).is_some() || responsible().is_none_or(|pid| pid == me) {
        return None;
    }
    type Disclaim = extern "C" fn(*mut libc::posix_spawnattr_t, i32) -> i32;
    let disclaim = find(c"responsibility_spawnattrs_setdisclaim")?;
    // SAFETY: the function has this type.
    let disclaim = unsafe { std::mem::transmute::<*mut c_void, Disclaim>(disclaim) };

    let text = |s: &std::ffi::OsStr| CString::new(s.as_bytes()).ok();
    let path = text(program.as_os_str())?;
    let args: Vec<CString> = std::env::args_os().filter_map(|arg| text(&arg)).collect();
    let mut env: Vec<CString> = std::env::vars_os()
        .filter_map(|(name, value)| {
            CString::new([name.as_bytes(), b"=", value.as_bytes()].concat()).ok()
        })
        .collect();
    env.extend(CString::new(format!("{TRIED}=1")));
    let list = |all: &[CString]| -> Vec<*mut libc::c_char> {
        all.iter().map(|s| s.as_ptr().cast_mut()).chain([std::ptr::null_mut()]).collect()
    };
    let (args, env) = (list(&args), list(&env));
    // SAFETY: the lists end with a null and their strings outlive the call,
    // which does not return when it works.
    let error = unsafe {
        let mut how: libc::posix_spawnattr_t = std::mem::zeroed();
        libc::posix_spawnattr_init(&mut how);
        libc::posix_spawnattr_setflags(&mut how, libc::POSIX_SPAWN_SETEXEC as libc::c_short);
        disclaim(&mut how, 1);
        let mut pid = 0;
        let none = std::ptr::null();
        let error =
            libc::posix_spawn(&mut pid, path.as_ptr(), none, &how, args.as_ptr(), env.as_ptr());
        libc::posix_spawnattr_destroy(&mut how);
        error
    };
    Some(std::io::Error::from_raw_os_error(error))
}
