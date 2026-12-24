//! Dragged files: takes them from a drag that is under way, and begins one.
//!
//! macOS has no call for either. Both use a panel that nobody sees, under the
//! pointer. Released over it, a drag drops nothing, for the panel asks for
//! drags and refuses each. One that did not ask would be passed over, and the
//! drop go to what is below it. Pressed on it, the button begins a drag of this
//! app's own.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::ProtocolObject;
use objc2::{define_class, msg_send, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSDragOperation, NSDraggingContext, NSDraggingDestination,
    NSDraggingInfo, NSDraggingItem, NSDraggingSession, NSDraggingSource, NSEvent, NSPanel,
    NSPasteboard, NSPasteboardNameDrag, NSPasteboardTypeFileURL, NSView,
    NSWindowCollectionBehavior, NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{NSArray, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSURL};

use super::clipboard::files_on;
use super::ffi::*;
use crate::{Dragging, May, Step, Taken, MARK};

/// Wide enough that a hand does not leave it before macOS notices it.
const SIZE: f64 = 160.0;
/// Above the menus and the Dock, but just below what is dragged, which macOS
/// draws at 500: a drag passes over every window that is higher than itself.
const LEVEL: isize = 499;
const ICON: f64 = 48.0;
/// How long the panel may take to be there. A drag of the user's that waits
/// longer is left alone.
const SOON: Duration = Duration::from_millis(200);
/// How long a drag may take to enter the panel.
const ENTER: Duration = Duration::from_millis(400);
/// How often the pointer is moved a little until it does.
const NUDGE: Duration = Duration::from_millis(30);
/// How long the window server and the app that drags need to follow.
const NOTICE: Duration = Duration::from_millis(50);
/// How long what is under the pointer needs to learn of a new drag.
const SETTLE: Duration = Duration::from_millis(120);
const GIVE_UP: Duration = Duration::from_millis(1500);

/// The drags begun here are counted. Those up to `CANCELLED` drop nothing.
static BEGUN: AtomicU64 = AtomicU64::new(0);
static CANCELLED: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
pub struct Drags {
    /// What the drag pasteboard was when the button last went down.
    before: Arc<AtomicI64>,
}

fn board() -> Retained<NSPasteboard> {
    // SAFETY: a constant of the framework.
    NSPasteboard::pasteboardWithName(unsafe { NSPasteboardNameDrag })
}

fn on_main(work: impl FnOnce(MainThreadMarker) + Send + 'static) {
    type Work = Box<dyn FnOnce(MainThreadMarker) + Send>;
    extern "C-unwind" fn call(work: *mut c_void) {
        // SAFETY: the box made below, given back once.
        let work = unsafe { Box::from_raw(work.cast::<Work>()) };
        if let Some(main) = MainThreadMarker::new() {
            work(main);
        }
    }
    let work: Box<Work> = Box::new(Box::new(work));
    // SAFETY: the main queue is always there, and `call` frees the box.
    unsafe { dispatch_async_f(&raw const _dispatch_main_q, Box::into_raw(work).cast(), call) }
}

pub fn pointer() -> Point {
    // SAFETY: an event made for this, which says where the pointer is.
    unsafe {
        let event = Owned(CGEventCreate(std::ptr::null()));
        if event.0.is_null() {
            Point::default()
        } else {
            CGEventGetLocation(event.0)
        }
    }
}

fn post(kind: u32, at: Point) {
    // SAFETY: a source and an event of this function's own, posted once.
    unsafe {
        let source = Owned(CGEventSourceCreate(HID_STATE));
        CGEventSourceSetUserData(source.0, MARK);
        // Or macOS ignores the user's own mouse for a while after.
        CGEventSourceSetLocalEventsSuppressionInterval(source.0, 0.0);
        let event = Owned(CGEventCreateMouseEvent(source.0, kind, at, 0));
        if !event.0.is_null() {
            CGEventPost(HID_TAP, event.0);
        }
    }
}

pub struct Parts {
    files: Vec<PathBuf>,
    own: bool,
    number: u64,
    /// Told once, when the drag has begun.
    began: SyncSender<()>,
}

define_class!(
    // SAFETY: NSView's rules for subclasses are kept, and this has no Drop.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "HopdeskHandle"]
    #[ivars = Parts]
    struct Handle;

    impl Handle {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.begin(event);
        }
    }

    unsafe impl NSObjectProtocol for Handle {}

    unsafe impl NSDraggingSource for Handle {
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn operations(&self, _: &NSDraggingSession, _: NSDraggingContext) -> NSDragOperation {
            if self.ivars().number <= CANCELLED.load(Ordering::SeqCst) {
                return NSDragOperation::None;
            }
            if self.ivars().own { NSDragOperation::Every } else { NSDragOperation::Copy }
        }
    }
);

define_class!(
    // SAFETY: NSView's rules for subclasses are kept, and this has no Drop.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "HopdeskRefusal"]
    #[ivars = SyncSender<()>]
    struct Refusal;

    unsafe impl NSObjectProtocol for Refusal {}

    unsafe impl NSDraggingDestination for Refusal {
        #[unsafe(method(draggingEntered:))]
        fn entered(&self, _: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            let _ = self.ivars().try_send(());
            NSDragOperation::None
        }

        #[unsafe(method(draggingUpdated:))]
        fn updated(&self, _: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            NSDragOperation::None
        }

        #[unsafe(method(prepareForDragOperation:))]
        fn prepare(&self, _: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            false
        }
    }
);

/// Shows a panel around a point that refuses the drag there, and says whether
/// that drag is over it now. Only then does it drop nothing when let go.
fn refused(at: Point, most: Duration) -> bool {
    let (entered, told) = mpsc::sync_channel(1);
    let there = shown(most, move |main| {
        let panel = panel(at, main);
        let refusal = Refusal::alloc(main).set_ivars(entered);
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(SIZE, SIZE));
        // SAFETY: NSView's own way to be made.
        let refusal: Retained<Refusal> = unsafe { msg_send![super(refusal), initWithFrame: frame] };
        // SAFETY: a constant of the framework.
        let kinds = NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]);
        refusal.registerForDraggedTypes(&kinds);
        panel.setContentView(Some(&refusal));
        show(panel);
    });
    // A drag looks at what is below it only when it moves.
    let aside = Point { x: at.x + if at.x < 2.0 { 2.0 } else { -2.0 }, y: at.y };
    let end = Instant::now() + ENTER;
    let mut over = false;
    while there && !over && Instant::now() < end {
        post(LEFT_DRAGGED, aside);
        post(LEFT_DRAGGED, at);
        over = told.recv_timeout(NUDGE).is_ok();
    }
    over
}

impl Handle {
    fn begin(&self, event: &NSEvent) {
        let at = event.locationInWindow();
        let corner = NSPoint::new(at.x - ICON / 2.0, at.y - ICON / 2.0);
        let frame = NSRect::new(corner, NSSize::new(ICON, ICON));
        let names = self.ivars().files.iter().filter_map(|file| file.to_str());
        let items: Vec<Retained<NSDraggingItem>> = names
            .map(|name| {
                let name = NSString::from_str(name);
                let url = NSURL::fileURLWithPath(&name);
                let item = NSDraggingItem::initWithPasteboardWriter(
                    NSDraggingItem::alloc(),
                    ProtocolObject::from_ref(&*url),
                );
                let icon = NSWorkspace::sharedWorkspace().iconForFile(&name);
                // SAFETY: an image is one of the things it may show.
                unsafe { item.setDraggingFrame_contents(frame, Some(&icon)) };
                item
            })
            .collect();
        if items.is_empty() {
            return;
        }
        self.beginDraggingSessionWithItems_event_source(
            &NSArray::from_retained_slice(&items),
            event,
            ProtocolObject::from_ref(self),
        );
        // Out of the way of what is to take the drop.
        if let Some(window) = self.window() {
            window.setIgnoresMouseEvents(true);
            window.orderOut(None);
        }
        let _ = self.ivars().began.try_send(());
    }
}

/// A panel around a point, which Quartz counts from the top and AppKit from
/// the bottom of the main screen.
fn panel(at: Point, main: MainThreadMarker) -> Retained<NSPanel> {
    // SAFETY: plain calls.
    let height = unsafe { CGDisplayBounds(CGMainDisplayID()) }.size.y;
    let corner = NSPoint::new(at.x - SIZE / 2.0, height - at.y - SIZE / 2.0);
    let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(main),
        NSRect::new(corner, NSSize::new(SIZE, SIZE)),
        style,
        NSBackingStoreType::Buffered,
        false,
    );
    // SAFETY: the panel is counted here, so closing must not release it too.
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setLevel(LEVEL);
    panel.setOpaque(false);
    panel.setHasShadow(false);
    // Not quite clear: macOS lets the mouse through where a window is.
    panel.setBackgroundColor(Some(&NSColor::colorWithWhite_alpha(0.5, 0.01)));
    panel.setIgnoresMouseEvents(false);
    panel.setHidesOnDeactivate(false);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::Stationary,
    );
    panel
}

thread_local! {
    /// The panel in use, on the main thread. One that began a drag stays, for
    /// macOS asks its view about the drag until the drop.
    static SHOWN: std::cell::RefCell<Option<Retained<NSPanel>>> =
        const { std::cell::RefCell::new(None) };
}

fn show(panel: Retained<NSPanel>) {
    panel.orderFrontRegardless();
    if let Some(old) = SHOWN.replace(Some(panel)) {
        old.orderOut(None);
    }
}

fn hide() {
    on_main(|_| {
        SHOWN.with_borrow(|shown| {
            if let Some(panel) = shown {
                panel.orderOut(None);
            }
        });
    });
}

/// Shows a panel, and says whether it is there. Without it a button that is
/// pressed or let go would do so on whatever else is under the pointer.
fn shown(most: Duration, make: impl FnOnce(MainThreadMarker) + Send + 'static) -> bool {
    let (tell, told) = mpsc::sync_channel(1);
    on_main(move |main| {
        make(main);
        let _ = tell.try_send(());
    });
    let there = told.recv_timeout(most).is_ok();
    if there {
        std::thread::sleep(NOTICE);
    }
    there
}

fn changes() -> i64 {
    autoreleasepool(|_| board().changeCount()) as i64
}

/// Lets go of the button over the panel around a point.
fn let_go(at: Point) {
    post(LEFT_DRAGGED, at);
    std::thread::sleep(NOTICE);
    post(LEFT_UP, at);
    std::thread::sleep(NOTICE);
}

impl Drags {
    pub fn note_press(&self) {
        self.before.store(changes(), Ordering::SeqCst);
    }

    pub fn take(&self, may: May, done: Taken) {
        let count = changes();
        // Only a drag that began after the button went down changes it.
        if count == self.before.load(Ordering::SeqCst) {
            return done(None);
        }
        let before = self.before.clone();
        spawn(move || {
            // Here, for the app that drags may take its time to say them.
            let files = autoreleasepool(|_| files_on(&board()));
            if files.is_empty() {
                return done(None);
            }
            let yes = may(&files);
            // It may have taken a while, as when macOS asked the user first.
            // SAFETY: a plain call.
            let held = unsafe { CGEventSourceButtonState(SESSION_STATE, 0) };
            if !yes || !held || changes() != count {
                return done(None);
            }
            // Whatever comes of it, this drag is not looked at again: one that
            // is over is not found twice, and one that does not come over the
            // panel would hold the pointer at the edge again and again.
            before.store(count, Ordering::SeqCst);
            let at = pointer();
            if !refused(at, SOON) {
                hide();
                log::info!("a drag was left alone: it did not come over the panel");
                return done(None);
            }
            let_go(at);
            hide();
            done(Some(files));
        });
    }

    pub fn cancel(&self, done: Box<dyn FnOnce() + Send>) {
        // Its own view refuses the drop from now on, also without the panel.
        CANCELLED.store(BEGUN.load(Ordering::SeqCst), Ordering::SeqCst);
        self.note_press();
        spawn(move || {
            let at = pointer();
            refused(at, GIVE_UP);
            let_go(at);
            hide();
            done();
        });
    }
}

pub fn start(files: Vec<PathBuf>, at: (i32, i32), own: bool, step: Step) {
    let number = BEGUN.fetch_add(1, Ordering::SeqCst) + 1;
    spawn(move || {
        let (began, told) = mpsc::sync_channel(1);
        let there = shown(GIVE_UP, move |main| {
            let panel = panel(Point { x: at.0.into(), y: at.1.into() }, main);
            let handle = Handle::alloc(main).set_ivars(Parts { files, own, number, began });
            let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(SIZE, SIZE));
            // SAFETY: NSView's own way to be made.
            let handle: Retained<Handle> =
                unsafe { msg_send![super(handle), initWithFrame: frame] };
            panel.setContentView(Some(&handle));
            show(panel);
        });
        if there {
            step(Dragging::Press);
        }
        if !there || told.recv_timeout(GIVE_UP).is_err() {
            hide();
            log::info!("macOS did not begin a drag");
            return step(Dragging::Failed);
        }
        std::thread::sleep(SETTLE);
        step(Dragging::Began);
    });
}

fn spawn(work: impl FnOnce() + Send + 'static) {
    if let Err(error) = std::thread::Builder::new().name("drag".into()).spawn(work) {
        log::error!("a drag had no thread: {error}");
    }
}
