//! A real drag of a real file, begun and taken by this app. It moves the
//! pointer and presses its button, so it runs only where nobody sits, as on a
//! build machine: set HOPDESK_DRAG_TEST=1.

#[cfg(not(any(windows, target_os = "macos")))]
fn main() {}

#[cfg(any(windows, target_os = "macos"))]
fn main() {
    use std::process::exit;
    use std::sync::Arc;
    use std::time::Duration;

    if std::env::var_os("HOPDESK_DRAG_TEST").is_none() {
        println!("skipped: HOPDESK_DRAG_TEST is not set");
        return;
    }
    let platform = hopdesk_platform::native(Arc::default());
    if let Some(why) = platform.permission() {
        // GitHub shows this on the run, which would else look like a pass.
        println!("::warning::the drag test was skipped: {why}");
        return;
    }
    let work = platform.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check(&*work)));
        exit(i32::from(done.is_err()));
    });
    platform.run(Arc::new(Quiet)); // the main thread's own work
    exit(1);
}

#[cfg(any(windows, target_os = "macos"))]
struct Quiet;

#[cfg(any(windows, target_os = "macos"))]
impl hopdesk_platform::Shell for Quiet {
    fn status_line(&self) -> String {
        "testing".into()
    }
    fn bring_back(&self) {}
    fn open_settings(&self) {}
    fn quit(&self) {}
    fn on_sleep(&self) {}
    fn on_wake(&self) {}
}

#[cfg(any(windows, target_os = "macos"))]
fn check(platform: &dyn hopdesk_platform::Platform) {
    use std::path::PathBuf;
    use std::sync::mpsc::channel;
    use std::sync::Arc;
    use std::time::Duration;

    use hopdesk_platform::Dragging;

    let wait = Duration::from_secs(5);
    let mut hands = platform.injector();
    let take = |may: bool| {
        let (tell, told) = channel::<Option<Vec<PathBuf>>>();
        platform
            .take_drag(Box::new(move |_| may), Box::new(move |files| tell.send(files).unwrap()));
        told.recv_timeout(wait).expect("no answer about a drag")
    };
    let folder = std::env::temp_dir().join(format!("hopdesk drag {}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let files: Vec<PathBuf> = ["ü a.txt", "b.txt"].iter().map(|n| folder.join(n)).collect();
    for file in &files {
        std::fs::write(file, "dragged").unwrap();
    }

    let at = (400, 300);
    hands.move_to(at.0, at.1);
    platform.note_press();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(platform.pointer(), at, "the pointer cannot be moved here");
    assert_eq!(take(true), None, "files were found where none are dragged");
    println!("ok: no drag is seen where there is none");

    for round in 0..2 {
        let (tell, told) = channel();
        platform.start_drag(files.clone(), at, false, Arc::new(move |s| tell.send(s).unwrap()));
        assert_eq!(told.recv_timeout(wait), Ok(Dragging::Press));
        hands.move_to(at.0, at.1);
        platform.note_press();
        hands.button(1, true);
        assert_eq!(told.recv_timeout(wait), Ok(Dragging::Began), "round {round}");
        for step in 1..=20 {
            hands.move_to(at.0 + step * 5, at.1 + step * 3);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(take(false), None, "round {round}: taken against a no");
        let mut names = take(true).expect("the drag was not seen");
        names.sort();
        let mut want = files.clone();
        want.sort();
        let ends = |all: &[PathBuf]| -> Vec<_> {
            all.iter().map(|f| f.file_name().unwrap().to_owned()).collect()
        };
        assert_eq!(ends(&names), ends(&want));
        hands.button(1, false);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(take(true), None, "the drag went on");
        println!("ok: a drag began, was seen with its files, and ended without a drop");
    }

    let (tell, told) = channel();
    platform.start_drag(files.clone(), at, true, Arc::new(move |s| tell.send(s).unwrap()));
    assert_eq!(told.recv_timeout(wait), Ok(Dragging::Press));
    hands.move_to(at.0, at.1);
    platform.note_press();
    hands.button(1, true);
    assert_eq!(told.recv_timeout(wait), Ok(Dragging::Began));
    hands.move_to(at.0 + 100, at.1 + 60);
    let (tell, told) = channel();
    platform.cancel_drag(Box::new(move || tell.send(()).unwrap()));
    told.recv_timeout(wait).expect("the drag was not cancelled");
    hands.button(1, false);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(take(true), None, "the cancelled drag went on");
    println!("ok: a drag was cancelled");
    assert!(files.iter().all(|f| f.exists()), "a file was moved");
    std::fs::remove_dir_all(&folder).unwrap();
}
