//! Dragged files: takes them from a drag that is under way, and begins one.
//!
//! Windows tells what is dragged only to a window under the pointer, and lets
//! only a window that was pressed begin a drag. Each time a thread makes such a
//! window, which is almost invisible and gone soon after.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows_sys::core::{w, GUID, HRESULT};
use windows_sys::Win32::Foundation::{E_NOINTERFACE, HWND, LPARAM, LRESULT, POINT, POINTL, WPARAM};
use windows_sys::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, STGMEDIUM, TYMED_HGLOBAL};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows_sys::Win32::System::Ole::{
    OleInitialize, OleUninitialize, RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop,
    DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DROPEFFECT_NONE,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE, VK_ESCAPE,
};
use windows_sys::Win32::UI::Shell::{
    BHID_DataObject, ILCreateFromPathW, ILFree, SHCreateShellItemArrayFromIDLists, SHDoDragDrop,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::inject::{mouse, press_and_release};
use crate::{drop_list, Dragging, Step, Taken};

const SIZE: i32 = 160;
const CF_HDROP: u16 = 15;
/// How long a drag may take to notice the window under it.
const NOTICE: Duration = Duration::from_millis(200);
const END: Duration = Duration::from_millis(60);
/// How long what is under the pointer needs to learn of a new drag.
const SETTLE: Duration = Duration::from_millis(120);
const GIVE_UP: Duration = Duration::from_millis(1500);

const IID_IUNKNOWN: GUID = GUID::from_u128(0x00000000_0000_0000_c000_000000000046);
const IID_IDATAOBJECT: GUID = GUID::from_u128(0x0000010e_0000_0000_c000_000000000046);
const IID_IDROPTARGET: GUID = GUID::from_u128(0x00000122_0000_0000_c000_000000000046);

thread_local! {
    static PRESSED: Cell<bool> = const { Cell::new(false) };
}

type Query = unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT;
type Count = unsafe extern "system" fn(*mut c_void) -> u32;

/// The start of an object's table of functions, as far as it is used here:
/// `IDataObject::GetData` and `IShellItemArray::BindToHandler` are both the
/// first after the three of `IUnknown`.
#[repr(C)]
struct Head<F> {
    query: Query,
    add_ref: Count,
    release: Count,
    first: F,
}

/// The functions of an object that has `F` first.
///
/// # Safety
/// `object` is a live COM object of such a kind.
unsafe fn head<'a, F>(object: *mut c_void) -> &'a Head<F> {
    // SAFETY: an object begins with the place of its table.
    unsafe { &**object.cast::<*const Head<F>>() }
}

type GetData = unsafe extern "system" fn(*mut c_void, *const FORMATETC, *mut STGMEDIUM) -> HRESULT;
type Bind = unsafe extern "system" fn(
    *mut c_void,
    *mut c_void,
    *const GUID,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;

/// The files in what is dragged, or none.
///
/// # Safety
/// `data` is a live `IDataObject`.
unsafe fn files_in(data: *mut c_void) -> Vec<PathBuf> {
    // SAFETY: the medium is read while it is locked, and released once.
    unsafe {
        let want = FORMATETC {
            cfFormat: CF_HDROP,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT,
            lindex: -1,
            tymed: TYMED_HGLOBAL as u32,
        };
        let mut medium: STGMEDIUM = std::mem::zeroed();
        if (head::<GetData>(data).first)(data, &want, &mut medium) < 0 {
            return Vec::new();
        }
        let mut names = Vec::new();
        if medium.tymed == TYMED_HGLOBAL as u32 {
            let block = medium.u.hGlobal;
            let place = GlobalLock(block);
            if !place.is_null() {
                let raw = std::slice::from_raw_parts(place.cast::<u8>(), GlobalSize(block));
                names = drop_list::read(raw);
                GlobalUnlock(block);
            }
        }
        ReleaseStgMedium(&mut medium);
        names.into_iter().map(Into::into).collect()
    }
}

/// An `IDropTarget` that looks at what is dragged and takes no drop. It lives
/// on the stack of the thread that uses it, so it counts nothing.
#[repr(C)]
struct Target {
    table: &'static TargetTable,
    seen: RefCell<Option<Vec<PathBuf>>>,
}

type Over = unsafe extern "system" fn(*mut c_void, u32, POINTL, *mut u32) -> HRESULT;
type Enter = unsafe extern "system" fn(*mut c_void, *mut c_void, u32, POINTL, *mut u32) -> HRESULT;

#[repr(C)]
struct TargetTable {
    query: Query,
    add_ref: Count,
    release: Count,
    enter: Enter,
    over: Over,
    leave: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    drop: Enter,
}

static TARGET: TargetTable =
    TargetTable { query, add_ref, release, enter, over, leave, drop: enter };

unsafe extern "system" fn query(
    this: *mut c_void,
    id: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: the arguments are the ones COM gives.
    unsafe {
        let same = |of: &GUID| {
            let id = &*id;
            (id.data1, id.data2, id.data3, id.data4) == (of.data1, of.data2, of.data3, of.data4)
        };
        let known = same(&IID_IUNKNOWN) || same(&IID_IDROPTARGET);
        *out = if known { this } else { std::ptr::null_mut() };
        if known {
            0
        } else {
            E_NOINTERFACE
        }
    }
}

unsafe extern "system" fn add_ref(_: *mut c_void) -> u32 {
    1
}

unsafe extern "system" fn release(_: *mut c_void) -> u32 {
    1
}

unsafe extern "system" fn enter(
    this: *mut c_void,
    data: *mut c_void,
    _: u32,
    _: POINTL,
    effect: *mut u32,
) -> HRESULT {
    // SAFETY: `this` is a `Target`, and the rest is what COM gives.
    unsafe {
        *effect = DROPEFFECT_NONE;
        let files = files_in(data);
        (*this.cast::<Target>()).seen.replace(Some(files));
    }
    0
}

unsafe extern "system" fn over(_: *mut c_void, _: u32, _: POINTL, effect: *mut u32) -> HRESULT {
    // SAFETY: what COM gives.
    unsafe { *effect = DROPEFFECT_NONE };
    0
}

unsafe extern "system" fn leave(_: *mut c_void) -> HRESULT {
    0
}

unsafe extern "system" fn on_message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_LBUTTONDOWN => {
            PRESSED.set(true);
            0
        }
        // SAFETY: the arguments are the ones Windows gave.
        _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}

/// A window of this thread's, gone when this is.
struct Handle(HWND);

impl Handle {
    fn new() -> Handle {
        PRESSED.set(false);
        // SAFETY: the class and its strings live for the calls that read them.
        unsafe {
            let module = GetModuleHandleW(std::ptr::null());
            let class = WNDCLASSW {
                lpfnWndProc: Some(on_message),
                hInstance: module,
                lpszClassName: w!("hopdeskDrag"),
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                ..std::mem::zeroed()
            };
            RegisterClassW(&class);
            let window = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("hopdeskDrag"),
                std::ptr::null(),
                WS_POPUP,
                0,
                0,
                SIZE,
                SIZE,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                module,
                std::ptr::null(),
            );
            SetLayeredWindowAttributes(window, 0, 1, LWA_ALPHA);
            Handle(window)
        }
    }

    fn show(&self, (x, y): (i32, i32)) {
        let (x, y) = (x - SIZE / 2, y - SIZE / 2);
        let how = SWP_NOACTIVATE | SWP_SHOWWINDOW;
        // SAFETY: a plain call about this thread's window.
        unsafe { SetWindowPos(self.0, HWND_TOPMOST, x, y, SIZE, SIZE, how) };
    }

    fn hide(&self) {
        // SAFETY: as above.
        unsafe { ShowWindow(self.0, SW_HIDE) };
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: this thread's window, ended once.
        unsafe { DestroyWindow(self.0) };
    }
}

/// Handles this thread's messages until `done` says so or the time is up.
fn pump(most: Duration, done: impl Fn() -> bool) -> bool {
    let end = Instant::now() + most;
    while !done() {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        // SAFETY: the message outlives each call.
        unsafe {
            let wait = left.as_millis() as u32 + 1;
            MsgWaitForMultipleObjects(0, std::ptr::null(), 0, wait, QS_ALLINPUT);
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&msg);
            }
        }
    }
    true
}

pub fn pointer() -> (i32, i32) {
    let mut at = POINT { x: 0, y: 0 };
    // SAFETY: the point outlives the call.
    unsafe { GetCursorPos(&mut at) };
    (at.x, at.y)
}

/// A thread of its own, on which OLE works.
fn spawn(work: impl FnOnce() + Send + 'static) {
    let run = move || {
        // SAFETY: ended on the same thread, after everything that uses it.
        let ready = unsafe { OleInitialize(std::ptr::null()) } >= 0;
        work();
        if ready {
            // SAFETY: as above.
            unsafe { OleUninitialize() };
        }
    };
    if let Err(error) = std::thread::Builder::new().name("drag".into()).spawn(run) {
        log::error!("a drag had no thread: {error}");
    }
}

pub fn take(done: Taken) {
    spawn(move || done(taken()));
}

fn taken() -> Option<Vec<PathBuf>> {
    let target = Target { table: &TARGET, seen: RefCell::new(None) };
    let handle = Handle::new();
    // SAFETY: the target outlives its registration, which ends below.
    if unsafe { RegisterDragDrop(handle.0, (&raw const target).cast_mut().cast()) } < 0 {
        return None;
    }
    handle.show(pointer());
    // A drag looks at what is under it only when the pointer moves.
    mouse(MOUSEEVENTF_MOVE, 0, 1, 0);
    mouse(MOUSEEVENTF_MOVE, 0, -1, 0);
    pump(NOTICE, || target.seen.borrow().is_some());
    let files = target.seen.take().filter(|files| !files.is_empty());
    if files.is_some() {
        press_and_release(VK_ESCAPE);
        pump(END, || false);
        // Over this window still, which takes no drop.
        mouse(MOUSEEVENTF_LEFTUP, 0, 0, 0);
        pump(END, || false);
    }
    handle.hide();
    // SAFETY: registered above.
    unsafe { RevokeDragDrop(handle.0) };
    files
}

/// The files as Explorer would drag them, an `IDataObject`.
fn data_of(files: &[PathBuf]) -> Option<*mut c_void> {
    use std::os::windows::ffi::OsStrExt;
    // SAFETY: the names end with a zero, each list is freed once, and the
    // array is released once.
    unsafe {
        let names =
            files.iter().map(|f| f.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>());
        let lists: Vec<_> = names.map(|name| ILCreateFromPathW(name.as_ptr())).collect();
        let found: Vec<_> = lists.iter().filter(|l| !l.is_null()).map(|l| l.cast_const()).collect();
        let (mut array, mut data) = (std::ptr::null_mut(), std::ptr::null_mut());
        if !found.is_empty() {
            SHCreateShellItemArrayFromIDLists(found.len() as u32, found.as_ptr(), &mut array);
        }
        for list in &found {
            ILFree(*list);
        }
        if array.is_null() {
            return None;
        }
        let table = head::<Bind>(array);
        let none = std::ptr::null_mut();
        (table.first)(array, none, &BHID_DataObject, &IID_IDATAOBJECT, &mut data);
        (table.release)(array);
        (!data.is_null()).then_some(data)
    }
}

pub fn start(files: Vec<PathBuf>, at: (i32, i32), own: bool, step: Step) {
    spawn(move || {
        let Some(data) = data_of(&files) else {
            log::info!("Windows does not know the files to drag");
            return step(Dragging::Failed);
        };
        let handle = Handle::new();
        handle.show(at);
        step(Dragging::Press);
        if pump(GIVE_UP, || PRESSED.get()) {
            handle.hide();
            // The drag holds this thread until the drop, so another says when
            // it has begun.
            let (ended, told) = mpsc::channel::<bool>();
            let teller = std::thread::spawn(move || {
                let failed = told.recv_timeout(SETTLE) == Ok(false);
                step(if failed { Dragging::Failed } else { Dragging::Began });
            });
            let effects = match own {
                true => DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK,
                false => DROPEFFECT_COPY,
            };
            let mut effect = 0;
            // SAFETY: the window and the data live until it returns.
            let done =
                unsafe { SHDoDragDrop(handle.0, data, std::ptr::null_mut(), effects, &mut effect) };
            let _ = ended.send(done >= 0);
            let _ = teller.join();
        } else {
            handle.hide();
            log::info!("Windows did not begin a drag");
            step(Dragging::Failed);
        }
        // SAFETY: released once.
        unsafe { (head::<GetData>(data).release)(data) };
    });
}
