//! An `iframe` in WebView2. The web view lives in `exact_web.dll`
//! (`host/windows/web`), which this host opens beside its executable the
//! first time the tree has a frame (@ref LLP 1020 D3), as it opens the GPU
//! module: an app without an `iframe` never loads it, and nothing here links
//! WebView2.
//!
//! At the end of every turn the web views follow the tree: which frames
//! exist, what each shows, whether the window can be seen; then what they
//! told (queued by the DLL's callback) is applied and the app's posts are
//! delivered ([`Frames::reconcile`], `App::reconcile_web` says when it
//! runs). Only placement waits for a paint ([`Frames::sync`]).
//!
//! Each document a web view is asked to show has a number, which every
//! event from that document carries. An event is applied only while its
//! frame still shows that document, judged as it is applied, so what a
//! replaced document told is dropped wherever it waited: in WebView2, in
//! the DLL, in the inbox, or behind an event whose handler replaced it.
#![allow(unsafe_code)]

use exact_kernel::{NodeKey, NodeType, ViewId};
use exact_painted::presenter::{WebFrame, WebFrameHeard, WebFramePlace};
use exact_painted::Presenter;
use exact_runner::DataSource;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;

#[cfg(test)]
#[path = "web_fake.rs"]
pub(crate) mod fake;

/// The DLL's ABI version and its event kinds, as `host/windows/web/src/lib.rs` defines them.
const ABI: u32 = 2;
const PRIVATE: u32 = 1;
const DEVELOPMENT: u32 = 2;
const LOAD: u32 = 0;
pub(crate) const MESSAGE: u32 = 1;
const CLOSE: u32 = 8;
pub(crate) const FOCUSED: u32 = 9;
pub(crate) const BLURRED: u32 = 10;
pub(crate) const GIVE_FOCUS: u32 = 11;
pub(crate) const ERROR: u32 = 12;
const ENGINE_READY: u32 = 20;
const ENGINE_FAILED: u32 = 21;
pub(crate) const LOG: u32 = 22;

type EventFn = unsafe extern "C" fn(*mut c_void, u32, u32, u32, *const u8, u32);
type Text = unsafe extern "C" fn(*mut c_void, *const u8, u32, u32);
type SetSrc = unsafe extern "C" fn(*mut c_void, *const u8, u32, u32, u32);

/// The DLL's entry points.
#[derive(Clone, Copy)]
struct Arm {
    open: unsafe extern "C" fn(*const u16, u32, *const u16, u32, u32, *mut c_void, EventFn) -> u32,
    create: unsafe extern "C" fn(u32, isize) -> *mut c_void,
    set_sandbox: Text,
    set_src: SetSrc,
    #[allow(clippy::type_complexity)]
    place: unsafe extern "C" fn(*mut c_void, i32, i32, i32, i32, i32, i32, i32, i32, u32),
    parent_moved: unsafe extern "C" fn(*mut c_void),
    post: unsafe extern "C" fn(*mut c_void, *const u8, u32),
    destroy: unsafe extern "C" fn(*mut c_void),
}

impl Arm {
    /// Opens the DLL beside the executable and checks its ABI.
    fn load() -> Result<Self, String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let path = exe.with_file_name("exact_web.dll");
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // Its own dependencies come from its folder and the system's, never
        // the working directory (https://learn.microsoft.com/windows/win32/api/libloaderapi/nf-libloaderapi-loadlibraryexw).
        let search = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS;
        // SAFETY: a NUL-terminated absolute path; the module stays loaded for the process.
        let module = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), search) };
        if module.is_null() {
            let error = std::io::Error::last_os_error();
            return Err(format!("{} did not load ({error})", path.display()));
        }
        let symbol = |name: &str| {
            let name = format!("{name}\0");
            // SAFETY: a loaded module and a NUL-terminated name.
            unsafe { GetProcAddress(module, name.as_ptr()) }
                .map(|f| f as *const c_void)
                .ok_or_else(|| format!("{} has no {name}", path.display()))
        };
        // SAFETY: each symbol has the signature `host/windows/web` gives it,
        // checked by its ABI version first.
        unsafe {
            let abi: extern "C" fn() -> u32 = entry(symbol("exact_web_abi")?);
            if abi() != ABI {
                return Err(format!("{} has ABI {}, not {ABI}", path.display(), abi()));
            }
            Ok(Self {
                open: entry(symbol("exact_web_open")?),
                create: entry(symbol("exact_web_create")?),
                set_sandbox: entry(symbol("exact_web_set_sandbox")?),
                set_src: entry(symbol("exact_web_set_src")?),
                place: entry(symbol("exact_web_place")?),
                parent_moved: entry(symbol("exact_web_parent_moved")?),
                post: entry(symbol("exact_web_post_message")?),
                destroy: entry(symbol("exact_web_destroy")?),
            })
        }
    }
}

/// A DLL symbol's address as the function pointer `F`.
///
/// # Safety
/// `F` is the symbol's own signature.
unsafe fn entry<F: Copy>(symbol: *const c_void) -> F {
    assert_eq!(size_of::<F>(), size_of::<*const c_void>());
    // SAFETY: the caller's; a function pointer is one address wide.
    unsafe { std::mem::transmute_copy(&symbol) }
}

/// Web view `id` told `kind` with `text`, from its document numbered
/// `document` (0: of the web view, not a document).
struct Told {
    id: u32,
    document: u32,
    kind: u32,
    text: String,
}

/// What the DLL told, waiting for the loop's next turn.
struct Inbox {
    heard: RefCell<VecDeque<Told>>,
    wake: Box<dyn Fn()>,
}

unsafe extern "C" fn told(
    context: *mut c_void,
    id: u32,
    document: u32,
    kind: u32,
    bytes: *const u8,
    length: u32,
) {
    // SAFETY: the inbox `Frames::open` leaked for the DLL, and the DLL's text.
    let (inbox, text) = unsafe {
        let text = if bytes.is_null() {
            &[][..]
        } else {
            std::slice::from_raw_parts(bytes, length as usize)
        };
        (
            &*(context as *const Inbox),
            String::from_utf8_lossy(text).into_owned(),
        )
    };
    if let Ok(mut heard) = inbox.heard.try_borrow_mut() {
        heard.push_back(Told {
            id,
            document,
            kind,
            text,
        });
    }
    (inbox.wake)();
}

/// A frame's web view.
struct Shown {
    id: u32,
    view: ViewId,
    key: NodeKey,
    session: u64,
    handle: *mut c_void,
    /// The number of the document it was last asked to show.
    document: u32,
    src: String,
    sandbox: Option<String>,
    place: Option<WebFramePlace>,
}

/// The frames this window shows in web views.
#[derive(Default)]
pub(crate) struct Frames {
    window: Option<(isize, u32)>,
    wake: Option<Box<dyn Fn()>>,
    /// The DLL, once the tree had a frame; `None` inside when it did not load.
    arm: Option<Option<Arm>>,
    inbox: Option<&'static Inbox>,
    shown: Vec<Shown>,
    next: u32,
    /// The last document number given.
    documents: u32,
    /// The tree's stamp when the web views last followed it.
    followed: Option<(u64, u64)>,
    /// The web view that holds the keyboard: one frame's focus can arrive
    /// before another's blur.
    focused: Option<u32>,
    /// Nothing of the window can be seen, as the carrier's `unseen` says
    /// (minimised or hidden; winit reports no occlusion on Windows): every
    /// web view is hidden, as WebView2 in a child window is not told.
    unseen: bool,
}

impl Frames {
    /// The window `hwnd` shows frames; `wake` wakes its loop for what a web
    /// view tells. A run under the agent keeps no web data across launches.
    pub(crate) fn start<D: DataSource>(
        &mut self,
        p: &mut Presenter<D>,
        hwnd: isize,
        wake: impl Fn() + 'static,
        development: bool,
        agent: bool,
    ) {
        let flags = (u32::from(agent) * PRIVATE) | (u32::from(development) * DEVELOPMENT);
        self.window = Some((hwnd, flags));
        self.wake = Some(Box::new(wake));
        p.serve_web_frames();
    }

    /// The DLL, opened at the first call.
    fn arm<D: DataSource>(&mut self, p: &mut Presenter<D>) -> Option<Arm> {
        if let Some(arm) = self.arm {
            return arm;
        }
        let (_, flags) = self.window?;
        let arm = match Arm::load() {
            Ok(arm) => arm,
            Err(why) => {
                self.arm = Some(None);
                unavailable(p, format!("WebView2 is unavailable: {why}"));
                return None;
            }
        };
        let inbox: &'static Inbox = Box::leak(Box::new(Inbox {
            heard: RefCell::default(),
            wake: self.wake.take().unwrap_or_else(|| Box::new(|| ())),
        }));
        self.inbox = Some(inbox);
        // Paths as Windows spells them, which need not be valid Unicode.
        let folder: Vec<u16> = p.web_engine_data().as_os_str().encode_wide().collect();
        let assets: Vec<u16> = (std::env::var_os("EXACT_ASSETS").unwrap_or_default())
            .encode_wide()
            .collect();
        // SAFETY: the DLL's entry point, with strings it copies and an inbox
        // that lives as long as the process.
        unsafe {
            (arm.open)(
                folder.as_ptr(),
                folder.len() as u32,
                assets.as_ptr(),
                assets.len() as u32,
                flags,
                inbox as *const Inbox as *mut c_void,
                told,
            );
        }
        self.arm = Some(Some(arm));
        Some(arm)
    }

    /// After a paint: follows the tree ([`Self::follow_tree`]), then places
    /// each web view where the paint put its frame. Placement is the only
    /// thing that waits for a paint.
    pub(crate) fn sync<D: DataSource>(&mut self, p: &mut Presenter<D>, scale: f64) {
        let frames = self.follow_tree(p, scale);
        let Some(Some(arm)) = self.arm else { return };
        for frame in frames {
            let id = (frame.view, frame.key, frame.session);
            if let Some(shown) = self
                .shown
                .iter_mut()
                .find(|s| (s.view, s.key, s.session) == id)
            {
                if shown.place != frame.place {
                    place(&arm, shown, frame.place, !self.unseen);
                }
            }
        }
    }

    /// Makes the web views match the tree: one per live frame, each showing
    /// its frame's `src` and `sandbox`, the rest closed. A changed source
    /// serves a new document under a new number, which closes the old one's
    /// channel. A new web view is hidden until a paint places it, and its
    /// guest loads meanwhile. Refusing a partition can commit; the stamp is
    /// the tree's before that, so [`Self::reconcile`] follows such a commit.
    fn follow_tree<D: DataSource>(&mut self, p: &mut Presenter<D>, scale: f64) -> Vec<WebFrame> {
        let before = stamp(p);
        let frames = self.match_tree(p, scale);
        self.followed = Some(before);
        frames
    }

    fn match_tree<D: DataSource>(&mut self, p: &mut Presenter<D>, scale: f64) -> Vec<WebFrame> {
        let Some((hwnd, _)) = self.window else {
            return Vec::new();
        };
        if self.shown.is_empty() && !p.host().kernel().has_type(NodeType::WebView) {
            return Vec::new();
        }
        let frames = p.web_frames(scale as f32);
        if frames.is_empty() && self.shown.is_empty() {
            return frames;
        }
        let Some(arm) = self.arm(p) else {
            return frames;
        };
        self.shown.retain(|s| {
            let live =
                (frames.iter()).any(|f| (f.view, f.key, f.session) == (s.view, s.key, s.session));
            if !live {
                // SAFETY: a handle this host made and closes once.
                unsafe { (arm.destroy)(s.handle) };
            }
            live
        });
        for frame in &frames {
            let id = (frame.view, frame.key, frame.session);
            match self
                .shown
                .iter_mut()
                .find(|s| (s.view, s.key, s.session) == id)
            {
                Some(shown) => {
                    if shown.src != frame.src || shown.sandbox != frame.sandbox {
                        self.documents += 1;
                        let (src, sandbox) = (frame.src.clone(), frame.sandbox.clone());
                        set_source(&arm, shown, src, sandbox, self.documents);
                    }
                }
                None => {
                    self.next += 1;
                    // SAFETY: the DLL's entry point under the app's window.
                    let handle = unsafe { (arm.create)(self.next, hwnd) };
                    self.shown.push(Shown {
                        id: self.next,
                        view: frame.view,
                        key: frame.key,
                        session: frame.session,
                        handle,
                        document: 0,
                        src: String::new(),
                        sandbox: None,
                        place: None,
                    });
                    let shown = self.shown.last_mut().expect("just pushed");
                    self.documents += 1;
                    let (src, sandbox) = (frame.src.clone(), frame.sandbox.clone());
                    set_source(&arm, shown, src, sandbox, self.documents);
                    place(&arm, shown, None, !self.unseen);
                }
            }
        }
        frames
    }

    fn posts<D: DataSource>(&mut self, p: &mut Presenter<D>) {
        let posts = p.take_web_posts();
        let Some(Some(arm)) = self.arm else { return };
        for (view, key, text) in posts {
            if let Some(shown) = self.shown.iter().find(|s| (s.view, s.key) == (view, key)) {
                // SAFETY: a live handle and the text's bytes.
                unsafe { (arm.post)(shown.handle, text.as_ptr(), text.len() as u32) };
            }
        }
    }

    /// The web views after everything a turn did, before the loop sleeps:
    /// they match the tree (which frames exist and what each shows), they
    /// are hidden while the window cannot be `seen`, what they told is
    /// applied one event at a time, and only then are the app's posts
    /// delivered, so a post goes to the document its frame now shows.
    ///
    /// Each event is applied with the web views following the tree as it is
    /// then: an event's handler, or refusing a partition, can commit, and
    /// the web views follow that commit before the next event is judged by
    /// its document. When the tree is still moving after a few follows, the
    /// events left wait for another turn. True when the web views told
    /// something or the tree moved, so the caller paints and runs another
    /// turn (whose work may follow from it). An `ended` app's web views
    /// close.
    pub(crate) fn reconcile<D: DataSource>(
        &mut self,
        p: &mut Presenter<D>,
        seen: bool,
        scale: f64,
        ended: bool,
    ) -> bool {
        if ended {
            self.close_all();
            return false;
        }
        let (start, mut told, mut follows) = (stamp(p), false, 0);
        loop {
            if self.followed != Some(stamp(p)) {
                if follows == 4 {
                    return true;
                }
                follows += 1;
                self.follow_tree(p, scale);
                continue;
            }
            self.set_seen(seen);
            let next = self
                .inbox
                .and_then(|inbox| inbox.heard.borrow_mut().pop_front());
            let Some(heard) = next else {
                self.posts(p);
                return told || stamp(p) != start;
            };
            told = true;
            self.apply_told(p, heard);
        }
    }

    /// WebView2 in a child window hears nothing of its window being
    /// minimised or hidden: each web view is shown only while the window can
    /// be seen and its frame has a place, and is shown again at that place
    /// when the window is seen again ([`ICoreWebView2Controller::IsVisible`](https://learn.microsoft.com/microsoft-edge/webview2/reference/win32/icorewebview2controller#get_isvisible)).
    fn set_seen(&mut self, seen: bool) {
        if self.unseen != seen {
            return;
        }
        self.unseen = !seen;
        let Some(Some(arm)) = self.arm else { return };
        for shown in &mut self.shown {
            let at = shown.place;
            place(&arm, shown, at, seen);
        }
    }

    fn apply_told<D: DataSource>(&mut self, p: &mut Presenter<D>, told: Told) {
        match told.kind {
            ENGINE_READY => p.web_engine(Ok(())),
            ENGINE_FAILED => {
                self.close_all();
                self.arm = Some(None);
                unavailable(p, told.text);
            }
            // As the Apple arm says its frames' lines: on stderr too.
            LOG => {
                eprintln!("exact: {}", told.text);
                p.host_mut().log(told.text);
            }
            _ => self.frame_heard(p, told),
        }
    }

    /// What frame `told.id` told, if it still shows the document that told
    /// it; the focus is its web view's, whatever it shows.
    fn frame_heard<D: DataSource>(&mut self, p: &mut Presenter<D>, told: Told) {
        let Some(shown) = self.shown.iter().find(|s| s.id == told.id) else {
            return;
        };
        let current = told.document == shown.document;
        let (view, key, session) = (shown.view, shown.key, shown.session);
        let (kind, text) = (told.kind, told.text);
        let heard = match kind {
            LOAD if current => WebFrameHeard::Load,
            MESSAGE if current => WebFrameHeard::Message(text),
            CLOSE if current => WebFrameHeard::Close,
            ERROR if current => WebFrameHeard::Error(text),
            FOCUSED => {
                self.focused = Some(told.id);
                WebFrameHeard::Focused(true)
            }
            BLURRED => {
                if self.focused == Some(told.id) {
                    self.focused = None;
                }
                WebFrameHeard::Focused(false)
            }
            GIVE_FOCUS => {
                self.focus_window();
                WebFrameHeard::FocusLeft {
                    backward: text == "previous",
                }
            }
            _ => return,
        };
        p.web_frame_heard(view, key, session, heard);
    }

    /// The window takes the keyboard back from a web view that holds it, at
    /// a press on the window's own drawing.
    pub(crate) fn take_keyboard(&mut self) {
        if self.focused.is_some() {
            self.focus_window();
        }
    }

    fn focus_window(&self) {
        if let Some((hwnd, _)) = self.window {
            // SAFETY: the app's window, on its thread.
            unsafe { SetFocus(hwnd as _) };
        }
    }

    /// The window moved on screen.
    pub(crate) fn moved(&self) {
        let Some(Some(arm)) = self.arm else { return };
        for shown in &self.shown {
            // SAFETY: a live handle.
            unsafe { (arm.parent_moved)(shown.handle) };
        }
    }
}

impl Frames {
    fn close_all(&mut self) {
        let Some(Some(arm)) = self.arm else { return };
        for shown in self.shown.drain(..) {
            // SAFETY: a handle this host made and closes once.
            unsafe { (arm.destroy)(shown.handle) };
        }
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        self.close_all();
    }
}

/// The tree's stamp: a commit of any change, props included, moves it.
fn stamp<D: DataSource>(p: &Presenter<D>) -> (u64, u64) {
    let (incarnation, epoch, _) = p.host().kernel().layout_stamp();
    (incarnation, epoch)
}

/// No frame shows: the journal says why once, and stderr says it now.
fn unavailable<D: DataSource>(p: &mut Presenter<D>, why: String) {
    eprintln!("exact: iframe: {why}");
    p.web_engine(Err(why));
}

/// Asks `shown`'s web view to show `src` in `sandbox` as document number
/// `document`. What the DLL tells at once (a refused `src`'s `error`) carries it.
fn set_source(arm: &Arm, shown: &mut Shown, src: String, sandbox: Option<String>, document: u32) {
    let bytes = sandbox.as_deref().unwrap_or_default();
    // SAFETY: a live handle and the strings' bytes, which the DLL copies.
    unsafe {
        (arm.set_sandbox)(
            shown.handle,
            bytes.as_ptr(),
            bytes.len() as u32,
            u32::from(sandbox.is_some()),
        );
        (arm.set_src)(shown.handle, src.as_ptr(), src.len() as u32, 1, document);
    }
    (shown.src, shown.sandbox, shown.document) = (src, sandbox, document);
}

/// `shown`'s web view at `place`, hidden when the frame has no place or the
/// window cannot be `seen`.
fn place(arm: &Arm, shown: &mut Shown, place: Option<WebFramePlace>, seen: bool) {
    let ([x, y, w, h], [vx, vy, vw, vh]) =
        place.map_or(([0; 4], [0; 4]), |p| (p.content, p.visible));
    // SAFETY: a live handle.
    unsafe {
        (arm.place)(
            shown.handle,
            x,
            y,
            w,
            h,
            vx,
            vy,
            vw,
            vh,
            u32::from(place.is_some() && seen),
        )
    };
    shown.place = place;
}
