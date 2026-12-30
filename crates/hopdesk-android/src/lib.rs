//! The Android app's way into hopdesk: `app.hopdesk.Native` in Kotlin.
//!
//! Empty on other systems, so that the workspace builds everywhere.
#![cfg(target_os = "android")]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use hopdesk::app::{App, Options, RECEIVED};
use hopdesk::phone::{folder_of, within, Touch};
use hopdesk_core::gate::Gate;
use hopdesk_core::wire::{Os, Way};
use hopdesk_net::lan::PeerEntry;
use hopdesk_net::LINKED_ALREADY;
use hopdesk_platform::phone::Phone;
use hopdesk_platform::{Clip, Clipboard, Shell};
use jni::objects::{GlobalRef, JByteArray, JObject, JString, JValue};
use jni::sys::{jboolean, jbyte, jdouble, jstring};
use jni::{JNIEnv, JavaVM};
use serde_json::{json, Value};

struct Running {
    app: Arc<App>,
    touch: Touch,
}

static RUNNING: Mutex<Option<Arc<Running>>> = Mutex::new(None);

fn running() -> Option<Arc<Running>> {
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// Nothing may unwind into Java.
fn safely<T: Default>(act: impl FnOnce() -> T) -> T {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(act)).unwrap_or_else(|_| {
        log::error!("a call from the app failed");
        T::default()
    })
}

fn string(env: &mut JNIEnv, text: &JString) -> String {
    env.get_string(text).map(Into::into).unwrap_or_default()
}

/// The clipboard, which only the app's own `Board` can reach.
struct Board {
    vm: JavaVM,
    board: GlobalRef,
    /// Where files from other devices come in.
    received: PathBuf,
}

impl Board {
    /// These calls come from threads of ours, which Java does not know yet.
    fn call<T>(
        &self,
        act: impl FnOnce(&mut JNIEnv, &JObject) -> jni::errors::Result<T>,
    ) -> Option<T> {
        let mut env = self.vm.attach_current_thread().ok()?;
        // Every reference made here goes with the frame.
        let done = env.with_local_frame(8, |env| act(env, self.board.as_obj()));
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_describe(); // to the phone's log
            let _ = env.exception_clear();
        }
        done.map_err(|e| log::warn!("the clipboard was not reached: {e}")).ok()
    }
}

impl Clipboard for Board {
    fn change(&self) -> i64 {
        self.call(|env, board| env.call_method(board, "change", "()J", &[])?.j()).unwrap_or(0)
    }

    fn read(&self) -> Option<Clip> {
        self.call(|env, board| {
            let text = env.call_method(board, "read", "()Ljava/lang/String;", &[])?.l()?;
            if !text.is_null() {
                let text = env.get_string(&JString::from(text))?.into();
                return Ok(Some(Clip::Text(text)));
            }
            let png = env.call_method(board, "readPicture", "()[B", &[])?.l()?;
            if !png.is_null() {
                return Ok(Some(Clip::Png(env.convert_byte_array(JByteArray::from(png))?)));
            }
            let folder = env.call_method(board, "readFiles", "()Ljava/lang/String;", &[])?.l()?;
            if folder.is_null() {
                return Ok(None);
            }
            let folder: String = env.get_string(&JString::from(folder))?.into();
            Ok(within(Path::new(&folder)).map(Clip::Files))
        })?
    }

    fn write(&self, clip: &Clip) {
        self.call(|env, board| {
            let (name, kind, what): (_, _, JObject) = match clip {
                Clip::Text(text) => {
                    ("write", "(Ljava/lang/String;)V", env.new_string(text)?.into())
                }
                // What comes has a folder of its own, which the app takes over.
                Clip::Files(files) => {
                    let Some(folder) = folder_of(files, &self.received) else {
                        log::warn!("files that did not come from another device were left alone");
                        return Ok(());
                    };
                    let folder = env.new_string(folder.to_string_lossy())?;
                    ("writeFiles", "(Ljava/lang/String;)V", folder.into())
                }
                Clip::Png(png) => ("writePicture", "([B)V", env.byte_array_from_slice(png)?.into()),
            };
            env.call_method(board, name, kind, &[JValue::Object(&what)])?;
            Ok(())
        });
    }
}

/// Starts the app, or finds it running. Returns what went wrong, or null.
#[no_mangle]
pub extern "system" fn Java_app_hopdesk_Native_start<'a>(
    mut env: JNIEnv<'a>,
    _: JObject<'a>,
    root: JString<'a>,
    key: JByteArray<'a>,
    name: JString<'a>,
    peers: JString<'a>,
    board: JObject<'a>,
) -> jstring {
    let why = safely(|| start(&mut env, &root, &key, &name, &peers, &board).err());
    match why {
        Some(why) => env.new_string(why).map_or(std::ptr::null_mut(), JString::into_raw),
        None => std::ptr::null_mut(),
    }
}

fn start(
    env: &mut JNIEnv,
    root: &JString,
    key: &JByteArray,
    name: &JString,
    peers: &JString,
    board: &JObject,
) -> Result<(), String> {
    let mut slot = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
    if slot.is_some() {
        return Ok(());
    }
    let config = android_logger::Config::default().with_max_level(log::LevelFilter::Info);
    android_logger::init_once(config.with_tag("hopdesk"));
    let key = env.convert_byte_array(key).map_err(|e| e.to_string())?;
    let key = key.try_into().map_err(|_| "the key has the wrong length")?;
    let (peers, name) = (string(env, peers), string(env, name));
    let peers = peers.split_whitespace().map(PeerEntry::parse).collect::<Result<_, _>>();
    let root = PathBuf::from(string(env, root));
    let board = Board {
        vm: env.get_java_vm().map_err(|e| e.to_string())?,
        board: env.new_global_ref(board).map_err(|e| e.to_string())?,
        received: root.join(RECEIVED),
    };
    let gate = Arc::new(Gate::default());
    let app = App::start(Options {
        platform: Arc::new(Phone::new(Os::Android, Arc::new(board))),
        gate: gate.clone(),
        root,
        key,
        profile: "default".into(),
        name,
        listen: ([0, 0, 0, 0], 0).into(),
        peers: peers.map_err(|e| e.to_string())?,
        discovery: true,
    })
    .map_err(|e| e.to_string())?;
    *slot = Some(Arc::new(Running { app, touch: Touch::new(gate) }));
    Ok(())
}

/// What the settings page of a computer shows, as JSON.
#[no_mangle]
pub extern "system" fn Java_app_hopdesk_Native_state<'a>(
    env: JNIEnv<'a>,
    _: JObject<'a>,
) -> jstring {
    let state = safely(|| {
        running().map_or(Value::Null, |r| match r.app.failed() {
            true => json!({ "failed": true }),
            false => r.app.state(),
        })
    });
    env.new_string(state.to_string()).map_or(std::ptr::null_mut(), JString::into_raw)
}

/// Does one thing by name. Returns why it could not, or null.
#[no_mangle]
pub extern "system" fn Java_app_hopdesk_Native_act<'a>(
    mut env: JNIEnv<'a>,
    _: JObject<'a>,
    what: JString<'a>,
    with: JString<'a>,
) -> jstring {
    let (what, with) = (string(&mut env, &what), string(&mut env, &with));
    let done = safely(|| {
        let Some(r) = running() else { return Some("hopdesk is not running".to_owned()) };
        match what.as_str() {
            // The app then asks whether to leave the others.
            "link" => {
                let why = r.app.use_code(&with, false).err()?;
                return Some(if why == LINKED_ALREADY { "leave?".to_owned() } else { why });
            }
            "leave and link" => return r.app.use_code(&with, true).err(),
            "ask" => return r.app.ask_device(&with).err(),
            "yes" => return r.app.answer_device(true, &with).err(),
            "no" => return r.app.answer_device(false, "").err(),
            "unlink" => return r.app.unlink(&with).err(),
            "control" => r.app.control(&with),
            "back" => {
                r.touch.let_go();
                r.app.bring_back();
            }
            "clipboard" | "requests" => {
                r.app.change_settings(&json!({ what.as_str(): with == "on" }));
            }
            "sleep" => {
                r.touch.let_go();
                r.app.on_sleep();
            }
            "wake" => r.app.on_wake(),
            _ => return Some("no such action".to_owned()),
        }
        None
    });
    match done {
        Some(why) => env.new_string(why).map_or(std::ptr::null_mut(), JString::into_raw),
        None => std::ptr::null_mut(),
    }
}

fn touch(act: impl FnOnce(&Touch)) {
    safely(|| {
        if let Some(r) = running() {
            act(&r.touch);
        }
    });
}

#[no_mangle]
pub extern "system" fn Java_app_hopdesk_Native_moved(
    _: JNIEnv,
    _: JObject,
    dx: jdouble,
    dy: jdouble,
) {
    touch(|t| t.moved(dx, dy));
}

#[no_mangle]
pub extern "system" fn Java_app_hopdesk_Native_scrolled(
    _: JNIEnv,
    _: JObject,
    dx: jdouble,
    dy: jdouble,
) {
    touch(|t| t.scrolled(dx, dy));
}

#[no_mangle]
pub extern "system" fn Java_app_hopdesk_Native_swiped(_: JNIEnv, _: JObject, way: jbyte) {
    if let Some(way) = Way::read(way as u8) {
        touch(|t| t.swiped(way));
    }
}

#[no_mangle]
pub extern "system" fn Java_app_hopdesk_Native_button(
    _: JNIEnv,
    _: JObject,
    button: jbyte,
    down: jboolean,
) {
    touch(|t| t.button(button as u8, down != 0));
}

#[no_mangle]
pub extern "system" fn Java_app_hopdesk_Native_key<'a>(
    mut env: JNIEnv<'a>,
    _: JObject<'a>,
    name: JString<'a>,
    down: jboolean,
) {
    let name = string(&mut env, &name);
    touch(|t| t.key(&name, down != 0));
}

#[no_mangle]
pub extern "system" fn Java_app_hopdesk_Native_text<'a>(
    mut env: JNIEnv<'a>,
    _: JObject<'a>,
    text: JString<'a>,
) {
    let text = string(&mut env, &text);
    touch(|t| t.text(&text));
}

#[no_mangle]
pub extern "system" fn Java_app_hopdesk_Native_letGo(_: JNIEnv, _: JObject) {
    touch(Touch::let_go);
}
