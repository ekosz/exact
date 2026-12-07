//! The system's WPE WebKit behind the C ABI, where it is installed: a frame
//! loads, posts to its parent, hears the app's post and is drawn. Where it is
//! not installed, or its sandbox cannot start, the test says so and passes.
use super::*;
use std::sync::Mutex;
use std::time::Duration;

static TOLD: Mutex<Vec<(u32, u32, u32, String)>> = Mutex::new(Vec::new());

unsafe extern "C" fn heard(
    _: *mut c_void,
    id: u32,
    document: u32,
    kind: u32,
    bytes: *const u8,
    len: u32,
) {
    // SAFETY: the module's bytes.
    let text = unsafe { string(bytes, len) };
    TOLD.lock().unwrap().push((id, document, kind, text));
}

/// What was told, once `found` finds it, within ten seconds.
fn wait(found: impl Fn(&(u32, u32, u32, String)) -> bool) -> Option<(u32, u32, u32, String)> {
    let until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < until {
        if let Some(told) = TOLD.lock().unwrap().iter().find(|t| found(t)) {
            return Some(told.clone());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

#[test]
fn the_system_engine_shows_a_frame_and_bridges_its_messages() {
    if let Err(why) = Api::open() {
        return eprintln!("skipped: WPE WebKit is not installed here ({why})");
    }
    let folder = std::env::temp_dir().join(format!("exact-web-test-{}", std::process::id()));
    let folder = folder.to_string_lossy().into_owned();
    // SAFETY: the module's entry points, with bytes they copy.
    unsafe {
        exact_web_open(
            folder.as_ptr(),
            folder.len() as u32,
            std::ptr::null(),
            0,
            PRIVATE,
            std::ptr::null_mut(),
            heard,
        )
    };
    let started = wait(|t| t.0 == 0).expect("the engine said whether it started");
    if started.2 == ENGINE_FAILED {
        return eprintln!("skipped: WPE WebKit did not start here ({})", started.3);
    }
    let page = "data:text/html,<body style='margin:0;background:%23ff0000'><script>parent.postMessage('hello','*');addEventListener('message',e=>parent.postMessage('echo '+e.data,'*'))</script>";
    let sandbox = "allow-scripts";
    exact_web_create(1);
    // SAFETY: as above.
    unsafe {
        exact_web_show(
            1,
            page.as_ptr(),
            page.len() as u32,
            1,
            sandbox.as_ptr(),
            sandbox.len() as u32,
            1,
            7,
        )
    };
    exact_web_place(1, 64, 32, 1., 1);
    assert!(
        wait(|t| t.0 == 1 && t.1 == 7 && t.2 == LOAD).is_some(),
        "{:?}",
        TOLD.lock().unwrap()
    );
    assert!(
        wait(|t| t.2 == MESSAGE && t.3 == "hello").is_some(),
        "{:?}",
        TOLD.lock().unwrap()
    );
    // SAFETY: as above.
    unsafe { exact_web_post_message(1, b"ping".as_ptr(), 4) };
    assert!(
        wait(|t| t.2 == MESSAGE && t.3 == "echo ping").is_some(),
        "{:?}",
        TOLD.lock().unwrap()
    );
    // Pictures come one after another while each is taken, until the page's.
    let (mut pixels, mut rect) = (vec![0u8; 64 * 32 * 4], [0i32; 4]);
    let until = Instant::now() + Duration::from_secs(10);
    let red = loop {
        // SAFETY: 32 rows of 256 bytes, and four i32s.
        unsafe { exact_web_take_frame(1, pixels.as_mut_ptr(), 256, 64, 32, 1, rect.as_mut_ptr()) };
        if pixels[(16 * 64 + 32) * 4..][..4] == [255, 0, 0, 255] || Instant::now() > until {
            break pixels[(16 * 64 + 32) * 4..][..4].to_vec();
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    assert_eq!(red, [255, 0, 0, 255], "the page's background, in RGBA");
    exact_web_destroy(1);
}

/// WebKit's bubblewrap is the one distributions build it to run, else the
/// first on the path (NixOS, Guix, a custom prefix).
#[test]
fn bubblewrap_is_found_where_webkit_runs_it_then_on_the_path() {
    let only = |files: &'static [&'static str]| {
        move |p: &std::path::Path| files.iter().any(|f| p == std::path::Path::new(f))
    };
    let path = std::ffi::OsStr::new("/opt/bin:/run/current-system/sw/bin");
    let usual = only(&["/usr/bin/bwrap", "/opt/bin/bwrap"]);
    assert_eq!(bwrap(Some(path), usual), Some("/usr/bin/bwrap".into()));
    let nix = only(&["/run/current-system/sw/bin/bwrap"]);
    assert_eq!(
        bwrap(Some(path), nix),
        Some("/run/current-system/sw/bin/bwrap".into())
    );
    assert_eq!(bwrap(Some(path), only(&[])), None);
    assert_eq!(bwrap(None, only(&[])), None);
}
