//! What must be checked on the main thread, which the test harness does not
//! give. On a Mac: the real keyboard layout, and a real event tap.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    use std::sync::Arc;
    use std::time::Duration;

    use hopdesk_core::gate::{Event, Gate};
    use hopdesk_core::keymap::named;
    use hopdesk_platform::macos::Mac;
    use hopdesk_platform::Platform;

    let gate = Arc::new(Gate::default());
    gate.connect(|| {}, || {});
    let mac = Mac::new(gate.clone());
    mac.look();

    let typed = |name: &str, shift| mac.typed(named(name).unwrap(), shift);
    assert_eq!(typed("Space", false), " ");
    let (lower, upper) = (typed("A", false), typed("A", true));
    assert!(!lower.is_empty() && upper == lower.to_uppercase());
    assert_eq!((typed("Left", false), typed("Enter", false)), Default::default());
    println!("ok: the layout says what keys type");

    if mac.permission().is_some() {
        println!("skipped: the event tap needs the Accessibility permission");
        return;
    }
    gate.set_watching(true); // sees input and keeps none of it
    mac.start_capture().unwrap();
    let wait = || std::thread::sleep(Duration::from_millis(300));
    // F20 does nothing on a Mac, so it is safe to post for real.
    let f20 = named("F20").unwrap();
    wait();
    gate.drain();
    let mut inject = mac.injector();
    inject.key(f20, true, false);
    inject.key(f20, false, false);
    wait();
    // Whoever sits here may be typing, so only a clean run says anything.
    let ours = gate.drain().contains(&Event::Activity);
    post_unmarked(0x5A);
    wait();
    assert!(gate.drain().contains(&Event::Activity), "the tap saw nothing");
    assert!(!ours, "the tap saw our own event, or somebody typed just then");
    mac.stop_capture();
    println!("ok: the tap sees others' events and not our own");
}

#[cfg(target_os = "macos")]
fn post_unmarked(code: u16) {
    type Ref = *const std::ffi::c_void;
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventCreateKeyboardEvent(source: Ref, code: u16, down: bool) -> Ref;
        fn CGEventPost(tap: u32, event: Ref);
    }
    for down in [true, false] {
        // SAFETY: a new event, posted once and left to the end of the process.
        unsafe { CGEventPost(0, CGEventCreateKeyboardEvent(std::ptr::null(), code, down)) }
    }
}
