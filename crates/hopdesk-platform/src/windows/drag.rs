//! Dragged files: takes them from a drag that is under way, and begins one.
//!
//! Windows tells what is dragged only to a window under the pointer, and lets
//! only a window that was pressed begin a drag. Each time a thread makes such a
//! window, which is almost invisible and gone soon after.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows_sys::core::{w, GUID, HRESULT};
use windows_sys::Win32::Foundation::{
    DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, E_NOINTERFACE, HWND, LPARAM,
    LRESULT, POINT, POINTL, WPARAM,
};
use windows_sys::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, STGMEDIUM, TYMED_HGLOBAL};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows_sys::Win32::System::Ole::{
    OleInitialize, OleUninitialize, RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop,
    DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DROPEFFECT_NONE,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTUP, VK_LBUTTON,
    VK_RBUTTON,
};
use windows_sys::Win32::UI::Shell::{
    BHID_DataObject, ILCreateFromPathW, ILFree, SHCreateShellItemArrayFromIDLists, SHDoDragDrop,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::inject::mouse;
use crate::{drop_list, Dragging, May, Step, Taken};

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
const IID_IDROPSOURCE: GUID = GUID::from_u128(0x00000121_0000_0000_c000_000000000046);

/// The bit of the main button in the state that a drag is told.
const MAIN_BUTTON: u32 = 1;

/// The drags begun here are counted. Those up to `CANCELLED` drop nothing.
static BEGUN: AtomicU64 = AtomicU64::new(0);
static CANCELLED: AtomicU64 = AtomicU64::new(0);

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
    /// Whether the drag has told of itself since this was last cleared.
    noticed: Cell<bool>,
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
    unsafe { answer(this, id, out, &IID_IDROPTARGET) }
}

/// Answers `QueryInterface` for an object that is `kind` and nothing else.
///
/// # Safety
/// The arguments are the ones COM gives.
unsafe fn answer(
    this: *mut c_void,
    id: *const GUID,
    out: *mut *mut c_void,
    kind: &GUID,
) -> HRESULT {
    // SAFETY: as above.
    unsafe {
        let same = |of: &GUID| {
            let id = &*id;
            (id.data1, id.data2, id.data3, id.data4) == (of.data1, of.data2, of.data3, of.data4)
        };
        let known = same(&IID_IUNKNOWN) || same(kind);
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
        let target = &*this.cast::<Target>();
        target.seen.replace(Some(files));
        target.noticed.set(true);
    }
    0
}

unsafe extern "system" fn over(this: *mut c_void, _: u32, _: POINTL, effect: *mut u32) -> HRESULT {
    // SAFETY: `this` is a `Target`, and the rest is what COM gives.
    unsafe {
        *effect = DROPEFFECT_NONE;
        (*this.cast::<Target>()).noticed.set(true);
    }
    0
}

unsafe extern "system" fn leave(_: *mut c_void) -> HRESULT {
    0
}

/// An `IDropSource` for a drag begun here, which can end it without a drop. It
/// lives on the stack of the thread that drags, so it counts nothing.
#[repr(C)]
struct Source {
    table: &'static SourceTable,
    number: u64,
}

#[repr(C)]
struct SourceTable {
    query: Query,
    add_ref: Count,
    release: Count,
    go_on: unsafe extern "system" fn(*mut c_void, i32, u32) -> HRESULT,
    feedback: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT,
}

static SOURCE: SourceTable = SourceTable { query: query_source, add_ref, release, go_on, feedback };

unsafe extern "system" fn query_source(
    this: *mut c_void,
    id: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: the arguments are the ones COM gives.
    unsafe { answer(this, id, out, &IID_IDROPSOURCE) }
}

/// Asked whenever a button or a key changes, so also when the button is let go.
unsafe extern "system" fn go_on(this: *mut c_void, escape: i32, held: u32) -> HRESULT {
    // SAFETY: `this` is a `Source`.
    let number = unsafe { (*this.cast::<Source>()).number };
    if escape != 0 || number <= CANCELLED.load(Ordering::SeqCst) {
        DRAGDROP_S_CANCEL
    } else if held & MAIN_BUTTON == 0 {
        DRAGDROP_S_DROP
    } else {
        0
    }
}

unsafe extern "system" fn feedback(_: *mut c_void, _: u32) -> HRESULT {
    DRAGDROP_S_USEDEFAULTCURSORS
}

/// The drags begun here so far drop nothing when the button is let go.
pub fn cancel() {
    CANCELLED.store(BEGUN.load(Ordering::SeqCst), Ordering::SeqCst);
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

/// The thread of the window under the pointer.
pub fn thread_under_pointer() -> u32 {
    let (x, y) = pointer();
    // SAFETY: plain calls. No window has no thread.
    unsafe { GetWindowThreadProcessId(WindowFromPoint(POINT { x, y }), std::ptr::null_mut()) }
}

/// Whether the thread whose window was pressed plainly does something else than
/// drag files: moves a window, shows a menu, selects text or scrolls. A window
/// that can be seen has the mouse then, while a drag gives it to a hidden one.
pub fn busy_otherwise(thread: u32) -> bool {
    if thread == 0 {
        return false;
    }
    // SAFETY: the struct outlives the call, and has its size as it must.
    unsafe {
        let mut about: GUITHREADINFO = std::mem::zeroed();
        about.cbSize = size_of::<GUITHREADINFO>() as u32;
        if GetGUIThreadInfo(thread, &mut about) == 0 {
            return false;
        }
        about.flags & (GUI_INMOVESIZE | GUI_INMENUMODE) != 0
            || (!about.hwndCapture.is_null() && IsWindowVisible(about.hwndCapture) != 0)
    }
}

/// Whether the user has made the right button the main one. What reads or sends
/// input goes by the button itself, not by what it does.
fn swapped() -> bool {
    // SAFETY: a plain call.
    unsafe { GetSystemMetrics(SM_SWAPBUTTON) != 0 }
}

/// Whether the main button is down.
fn held() -> bool {
    let main = if swapped() { VK_RBUTTON } else { VK_LBUTTON };
    // SAFETY: a plain call.
    unsafe { GetAsyncKeyState(i32::from(main)) < 0 }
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

pub fn take(may: May, done: Taken) {
    spawn(move || done(taken(may)));
}

/// Puts the window under the pointer until the drag there has noticed it, and
/// says whether it did. A drag that has not noticed that the window was gone
/// does not enter it again, but only goes on over it.
fn look(handle: &Handle, target: &Target) -> bool {
    target.noticed.set(false);
    handle.show(pointer());
    // A drag looks at what is under it only when the pointer moves.
    mouse(MOUSEEVENTF_MOVE, 0, 1, 0);
    mouse(MOUSEEVENTF_MOVE, 0, -1, 0);
    pump(NOTICE, || target.noticed.get())
}

/// Asks on another thread, for the drag needs this one's answers meanwhile.
fn ask(may: May, files: Vec<PathBuf>) -> bool {
    let (tell, told) = mpsc::channel();
    let asking = std::thread::Builder::new().name("drag files".into()).spawn(move || {
        let _ = tell.send(may(&files));
    });
    if asking.is_err() {
        return false;
    }
    loop {
        match told.try_recv() {
            Ok(yes) => return yes,
            Err(mpsc::TryRecvError::Disconnected) => return false,
            Err(mpsc::TryRecvError::Empty) => {
                pump(Duration::from_millis(5), || false);
            }
        }
    }
}

fn taken(may: May) -> Option<Vec<PathBuf>> {
    let target = Target { table: &TARGET, seen: RefCell::new(None), noticed: Cell::new(false) };
    let handle = Handle::new();
    // SAFETY: the target outlives its registration, which ends below.
    if unsafe { RegisterDragDrop(handle.0, (&raw const target).cast_mut().cast()) } < 0 {
        return None;
    }
    look(&handle, &target);
    let mut files = target.seen.take().filter(|files| !files.is_empty());
    if let Some(found) = &files {
        // Out of the way, for the user may let go before the answer.
        handle.hide();
        if !(ask(may, found.clone()) && held() && look(&handle, &target)) {
            files = None;
        }
    }
    if files.is_some() {
        // At once, while it is over this window, which takes no drop. Escape
        // would end it too, but may reach the app in front.
        mouse(if swapped() { MOUSEEVENTF_RIGHTUP } else { MOUSEEVENTF_LEFTUP }, 0, 0, 0);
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
    let number = BEGUN.fetch_add(1, Ordering::SeqCst) + 1;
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
            let (ended, told) = mpsc::channel::<()>();
            let tell = step.clone();
            let teller = std::thread::Builder::new().name("drag began".into()).spawn(move || {
                // One that is over so soon, however it ended, holds no files.
                let goes_on = told.recv_timeout(SETTLE) == Err(mpsc::RecvTimeoutError::Timeout);
                tell(if goes_on { Dragging::Began } else { Dragging::Failed });
            });
            let effects = match own {
                true => DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK,
                false => DROPEFFECT_COPY,
            };
            let mut effect = 0;
            let source = Source { table: &SOURCE, number };
            let source = (&raw const source).cast_mut().cast();
            match teller {
                Ok(teller) => {
                    // SAFETY: the window, the data and the source live until it
                    // returns, and it keeps none of them.
                    unsafe { SHDoDragDrop(handle.0, data, source, effects, &mut effect) };
                    let _ = ended.send(());
                    let _ = teller.join();
                }
                Err(error) => {
                    log::error!("a drag had no thread: {error}");
                    step(Dragging::Failed);
                }
            }
        } else {
            handle.hide();
            log::info!("Windows did not begin a drag");
            step(Dragging::Failed);
        }
        // SAFETY: released once.
        unsafe { (head::<GetData>(data).release)(data) };
    });
}
