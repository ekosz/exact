//! A stand-in for `exact_web.dll` in the carrier's tests: it makes no web
//! view, records what the host asks of each, and tells what a test has it
//! tell, through the host's own callback.
use super::{told, Arm, EventFn, Frames, Inbox, Shown};
use exact_painted::presenter::{WebFrame, WebFramePlace};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;

/// Each `src` with the events (kind and text) told as the host sets it.
type OnSrc = Vec<(String, Vec<(u32, String)>)>;

thread_local! {
    static CALLS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static INBOX: Cell<*const Inbox> = const { Cell::new(std::ptr::null()) };
    /// Each web view's document, by the number the host gave it.
    static DOCUMENTS: RefCell<HashMap<usize, u32>> = RefCell::default();
    static ON_SRC: RefCell<OnSrc> = const { RefCell::new(Vec::new()) };
}

/// What the host asked since the last call: `src <id> <src>`, `place <id>
/// <shown>`, `post <id> <text>` and `destroy <id>`.
pub(crate) fn take() -> Vec<String> {
    CALLS.with(|calls| std::mem::take(&mut *calls.borrow_mut()))
}

fn record(call: String) {
    CALLS.with(|calls| calls.borrow_mut().push(call));
}

/// When the host sets `src`, the web view tells `events` (kind and text)
/// before the call returns, from the new document, as the DLL tells a
/// refused `src`'s `error`.
pub(crate) fn on_src(src: &str, events: &[(u32, &str)]) {
    let events = events.iter().map(|(k, t)| (*k, (*t).to_owned())).collect();
    ON_SRC.with(|on| on.borrow_mut().push((src.to_owned(), events)));
}

/// Web view `view` tells `kind` with `text` from the document it shows.
fn tell(view: usize, kind: u32, text: &str) {
    let document = DOCUMENTS.with(|d| d.borrow().get(&view).copied().unwrap_or(0));
    let inbox = INBOX.get();
    assert!(!inbox.is_null(), "a fake frame");
    // SAFETY: the host's callback with the inbox it leaked, and the text's bytes.
    unsafe {
        told(
            inbox as *mut c_void,
            view as u32,
            document,
            kind,
            text.as_ptr(),
            text.len() as u32,
        )
    };
}

extern "C" fn open(
    _: *const u16,
    _: u32,
    _: *const u16,
    _: u32,
    _: u32,
    _: *mut c_void,
    _: EventFn,
) -> u32 {
    0
}
extern "C" fn create(id: u32, _: isize) -> *mut c_void {
    id as usize as *mut c_void
}
extern "C" fn sandbox(_: *mut c_void, _: *const u8, _: u32, _: u32) {}
extern "C" fn src(view: *mut c_void, bytes: *const u8, length: u32, _: u32, document: u32) {
    // SAFETY: the host's string.
    let text = unsafe { std::slice::from_raw_parts(bytes, length as usize) };
    let text = String::from_utf8_lossy(text);
    let view = view as usize;
    record(format!("src {view} {text}"));
    DOCUMENTS.with(|d| d.borrow_mut().insert(view, document));
    let events = ON_SRC.with(|on| {
        let on = on.borrow();
        let found = on.iter().find(|(src, _)| *src == text);
        found.map(|(_, events)| events.clone()).unwrap_or_default()
    });
    for (kind, text) in events {
        tell(view, kind, &text);
    }
}
#[allow(clippy::too_many_arguments)]
extern "C" fn place(
    view: *mut c_void,
    _: i32,
    _: i32,
    _: i32,
    _: i32,
    _: i32,
    _: i32,
    _: i32,
    _: i32,
    shown: u32,
) {
    record(format!("place {} {shown}", view as usize));
}
extern "C" fn moved(_: *mut c_void) {}
extern "C" fn post(view: *mut c_void, bytes: *const u8, length: u32) {
    // SAFETY: the host's string.
    let text = unsafe { std::slice::from_raw_parts(bytes, length as usize) };
    record(format!(
        "post {} {}",
        view as usize,
        String::from_utf8_lossy(text)
    ));
}
extern "C" fn destroy(view: *mut c_void) {
    record(format!("destroy {}", view as usize));
}

impl Frames {
    /// Shows live `frame` at `at` through the stand-in, as `sync` would after
    /// a paint, under a window that exists only by name.
    pub(crate) fn fake_frame(&mut self, frame: &WebFrame, at: WebFramePlace) {
        self.window = Some((0, 0));
        self.arm = Some(Some(Arm {
            open,
            create,
            set_sandbox: sandbox,
            set_src: src,
            place,
            parent_moved: moved,
            post,
            destroy,
        }));
        let inbox = self.inbox.get_or_insert_with(|| {
            Box::leak(Box::new(Inbox {
                heard: Default::default(),
                wake: Box::new(|| ()),
            }))
        });
        INBOX.set(*inbox);
        ON_SRC.with(|on| on.borrow_mut().clear());
        self.next += 1;
        self.documents += 1;
        DOCUMENTS.with(|d| d.borrow_mut().insert(self.next as usize, self.documents));
        self.shown.push(Shown {
            id: self.next,
            view: frame.view,
            key: frame.key,
            session: frame.session,
            handle: create(self.next, 0),
            document: self.documents,
            src: frame.src.clone(),
            sandbox: frame.sandbox.clone(),
            place: Some(at),
        });
    }

    /// The web view that holds the keyboard, as the host keeps it.
    pub(crate) fn fake_focused(&self) -> Option<u32> {
        self.focused
    }

    /// Web view `id` tells `kind` with `text` from the document it shows,
    /// queued for the loop's next turn.
    pub(crate) fn fake_told(&self, id: u32, kind: u32, text: &str) {
        tell(id as usize, kind, text);
    }
}
