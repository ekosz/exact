//! WPE WebKit behind the C ABI `lib.rs` describes. WebKit's objects live on
//! the engine thread, in its GLib main context; the entry points queue their
//! work there ([`later`]). No borrow of the engine and no lock is held
//! across a call into WebKit, which may answer before it returns.
use crate::api::{self, c, gboolean, Api, Ptr, WPERectangle, WebKitColor};
use crate::document::{self, Channel, Source, Told};
use crate::pixels;
use crate::{
    CLOSE, CURSOR, DEVELOPMENT, ENGINE_FAILED, ENGINE_READY, ERROR, FRAME, GIVE_FOCUS, LOAD, LOG,
    MESSAGE, POINTER_DOWN, POINTER_UP, PRIVATE,
};
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::ffi::{c_char, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

type EventFn = unsafe extern "C" fn(*mut c_void, u32, u32, u32, *const u8, u32);
type Work = Box<dyn FnOnce() + Send>;

/// What the host's thread and the engine's share.
struct Link {
    context: usize,
    event: EventFn,
    queue: Mutex<Queue>,
    pictures: Mutex<BTreeMap<u32, Picture>>,
}

#[derive(Default)]
struct Queue {
    /// The engine's `GMainContext`, once it runs.
    context: usize,
    /// The engine did not start: work is dropped.
    failed: bool,
    work: VecDeque<Work>,
}

/// A frame's newest picture, held until the host takes it.
struct Picture {
    /// A reference to its `WPEBuffer`, and its pixels while that is held.
    buffer: usize,
    data: usize,
    len: usize,
    stride: usize,
    width: i32,
    height: i32,
    /// What changed since the picture the host took last.
    damage: pixels::Rect,
}

static LINK: OnceLock<Link> = OnceLock::new();
static API: OnceLock<&'static Api> = OnceLock::new();

/// The opened library; only the engine thread's code, after it opened it.
pub(crate) fn api() -> &'static Api {
    API.get().expect("the engine opened WPE WebKit")
}

/// Tells the host `kind` of frame `id`; `document` is the host's number for
/// the document it came from, or 0 (`lib.rs`).
fn emit(id: u32, document: u32, kind: u32, text: &str) {
    if let Some(link) = LINK.get() {
        // SAFETY: the host's callback, given with its context at open, which
        // it made callable from any thread.
        unsafe {
            (link.event)(
                link.context as *mut c_void,
                id,
                document,
                kind,
                text.as_ptr(),
                text.len() as u32,
            )
        }
    }
}

/// Runs `work` on the engine thread, after the work queued before it.
fn later(work: impl FnOnce() + Send + 'static) {
    let Some(link) = LINK.get() else { return };
    let context = {
        let mut queue = link.queue.lock().unwrap_or_else(|e| e.into_inner());
        if queue.failed {
            return;
        }
        queue.work.push_back(Box::new(work));
        queue.context
    };
    if context != 0 {
        // SAFETY: the engine's context, which lives as long as the process;
        // GLib makes the call safe from any thread.
        unsafe {
            (api().g_main_context_invoke_full)(
                context as Ptr,
                api::G_PRIORITY_DEFAULT,
                drain,
                std::ptr::null_mut(),
                None,
            )
        };
    }
}

unsafe extern "C" fn drain(_: Ptr) -> gboolean {
    let Some(link) = LINK.get() else { return 0 };
    loop {
        let work = link
            .queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .work
            .pop_front();
        match work {
            Some(work) => work(),
            None => return 0,
        }
    }
}

/// The engine, on its thread.
struct Engine {
    display: Ptr,
    context: Ptr,
    session: Ptr,
    settings: Ptr,
    assets: PathBuf,
    frames: BTreeMap<u32, Frame>,
    seen: bool,
    started: Instant,
    /// Whether any wrapper committed: until one has, a web process that ends
    /// is WebKit failing to start one.
    committed: bool,
}

thread_local! {
    static ENGINE: RefCell<Option<Engine>> = const { RefCell::new(None) };
}

fn engine<T>(read: impl FnOnce(&mut Engine) -> T) -> Option<T> {
    ENGINE.with(|e| e.borrow_mut().as_mut().map(read))
}

fn frame<T>(id: u32, read: impl FnOnce(&mut Frame) -> T) -> Option<T> {
    engine(|e| e.frames.get_mut(&id).map(read)).flatten()
}

/// What a frame shows and how.
struct Frame {
    web: Ptr,
    view: Ptr,
    toplevel: Ptr,
    src: Option<String>,
    sandbox: Option<String>,
    /// The host's number for what it last asked the frame to show.
    document: u32,
    /// What the current document was served for, and its number.
    served: Option<(Option<String>, Option<String>)>,
    served_document: u32,
    source: Source,
    channel: Channel,
    /// The module's own load of the wrapper has yet to start, and then to
    /// commit; only after it commits do the guest's documents count.
    serving: bool,
    committing: bool,
    committed: bool,
    missing_said: bool,
    /// The guest's current document is one of the app's pages, which alone
    /// may read the app's pages; a replacement elsewhere may not.
    bundled: bool,
    /// The host's number for the document the frame's pictures now show:
    /// the one whose wrapper last committed.
    pictured: u32,
    /// The content box in CSS pixels, its scale, and whether it is shown.
    size: (i32, i32),
    scale: f64,
    shown: bool,
}

/// Starts the engine; see `lib.rs`.
///
/// # Safety
/// Each pointer and length pair is readable, and `event` stays callable
/// with `context`, from any thread, while the module is loaded.
#[no_mangle]
pub unsafe extern "C" fn exact_web_open(
    folder: *const u8,
    folder_len: u32,
    assets: *const u8,
    assets_len: u32,
    flags: u32,
    context: *mut c_void,
    event: EventFn,
) -> u32 {
    // SAFETY: the caller's.
    let (folder, assets) = unsafe { (bytes(folder, folder_len), bytes(assets, assets_len)) };
    let path = |b: Vec<u8>| PathBuf::from(std::ffi::OsStr::from_bytes(&b));
    let (folder, assets) = (path(folder), path(assets));
    let link = Link {
        context: context as usize,
        event,
        queue: Mutex::default(),
        pictures: Mutex::default(),
    };
    if LINK.set(link).is_err() {
        return 1;
    }
    let spawned = std::thread::Builder::new()
        .name("exact-web".into())
        .spawn(move || run(folder, assets, flags));
    match spawned {
        Ok(_) => 0,
        Err(e) => {
            failed(format!("its thread did not start ({e})"));
            1
        }
    }
}

/// The engine did not start, or cannot go on: nothing queued runs.
fn failed(why: String) {
    if let Some(link) = LINK.get() {
        let mut queue = link.queue.lock().unwrap_or_else(|e| e.into_inner());
        queue.failed = true;
        queue.work.clear();
    }
    emit(0, 0, ENGINE_FAILED, &why);
}

fn run(folder: PathBuf, assets: PathBuf, flags: u32) {
    let context = match start(folder, assets, flags) {
        Ok(context) => context,
        Err(why) => return failed(why),
    };
    let api = api();
    emit(0, 0, ENGINE_READY, "");
    // SAFETY: the context this thread owns.
    unsafe {
        drain(std::ptr::null_mut());
        let main = (api.g_main_loop_new)(context, 0);
        (api.g_main_loop_run)(main);
    }
}

/// Opens WPE WebKit and makes what every frame shares; the engine's
/// context, pushed as this thread's, which the queue is told of.
fn start(folder: PathBuf, assets: PathBuf, flags: u32) -> Result<Ptr, String> {
    let opened =
        Api::open().map_err(|e| format!("WPE WebKit 2.54 or later is not installed ({e})"))?;
    sandbox()?;
    let api: &'static Api = API.get_or_init(|| Box::leak(Box::new(opened)));
    // SAFETY: the library's own functions, called on the thread that will
    // own every object they make.
    unsafe {
        let version = (
            (api.webkit_get_major_version)(),
            (api.webkit_get_minor_version)(),
            (api.webkit_get_micro_version)(),
        );
        let named = format!("{}.{}.{}", version.0, version.1, version.2);
        if (version.0, version.1) < api::OLDEST {
            return Err(format!("WPE WebKit {named} is older than 2.54"));
        }
        let sink = crate::platform::Sink { rendered, cursor };
        let types = crate::platform::register(api, sink)
            .map_err(|e| format!("WPE WebKit {named} is not the one this module knows: {e}"))?;
        let context = (api.g_main_context_new)();
        (api.g_main_context_push_thread_default)(context);
        let display = (api.g_object_new)(types.display, std::ptr::null::<c_char>());
        let mut error: *mut api::GError = std::ptr::null_mut();
        if display.is_null() || (api.wpe_display_connect)(display, &mut error) == 0 {
            let why = if error.is_null() {
                String::new()
            } else {
                api::text((*error).message)
            };
            return Err(format!("its display did not connect ({why})"));
        }
        let web_context = (api.webkit_web_context_new)();
        let scheme = c(document::PAGES_SCHEME);
        (api.webkit_web_context_register_uri_scheme)(
            web_context,
            scheme.as_ptr(),
            page_request,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        let security = (api.webkit_web_context_get_security_manager)(web_context);
        (api.webkit_security_manager_register_uri_scheme_as_secure)(security, scheme.as_ptr());
        (api.webkit_security_manager_register_uri_scheme_as_cors_enabled)(
            security,
            scheme.as_ptr(),
        );
        let session = if flags & PRIVATE != 0 {
            (api.webkit_network_session_new_ephemeral)()
        } else {
            let data = c(&folder.join("data").to_string_lossy());
            let cache = c(&folder.join("cache").to_string_lossy());
            (api.webkit_network_session_new)(data.as_ptr(), cache.as_ptr())
        };
        let settings = (api.webkit_settings_new)();
        // A page a guest leaves is not kept: a wrapper never comes back.
        (api.webkit_settings_set_enable_page_cache)(settings, 0);
        // A development build's frame may be inspected, as Apple's is.
        (api.webkit_settings_set_enable_developer_extras)(
            settings,
            i32::from(flags & DEVELOPMENT != 0),
        );
        ENGINE.with(|e| {
            *e.borrow_mut() = Some(Engine {
                display,
                context: web_context,
                session,
                settings,
                assets,
                frames: BTreeMap::new(),
                seen: true,
                started: Instant::now(),
                committed: false,
            })
        });
        if let Some(link) = LINK.get() {
            link.queue.lock().unwrap_or_else(|e| e.into_inner()).context = context as usize;
        }
        Ok(context)
    }
}

/// Whether WebKit's sandbox can start its processes here, asked of
/// bubblewrap as WebKit runs it: WebKit aborts the process when a child it
/// launches cannot connect back, so a sandbox that cannot start is found
/// before WebKit tries. A person who turned WebKit's sandbox off for
/// themselves (`WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS`) is not asked.
fn sandbox() -> Result<(), String> {
    // Inside Flatpak or Snap WebKit starts its processes through the
    // sandbox it is in, not bubblewrap.
    let contained =
        std::path::Path::new("/.flatpak-info").exists() || std::env::var_os("SNAP").is_some();
    if contained || std::env::var_os("WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS").is_some() {
        return Ok(());
    }
    let path = std::env::var_os("PATH");
    let Some(bwrap) = bwrap(path.as_deref(), |p| p.is_file()) else {
        return Err("WebKit's sandbox, bubblewrap (bwrap), is not installed".into());
    };
    let probe = std::process::Command::new(&bwrap)
        .args([
            "--unshare-all",
            "--die-with-parent",
            "--ro-bind",
            "/",
            "/",
            "true",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .output();
    match probe {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => {
            let said = String::from_utf8_lossy(&out.stderr);
            let said = said.lines().next().unwrap_or_default().trim();
            Err(format!(
                "WebKit's sandbox cannot start its processes here ({said})"
            ))
        }
        Err(e) => Err(format!(
            "WebKit's sandbox, {}, did not run ({e})",
            bwrap.display()
        )),
    }
}

/// The bubblewrap WebKit runs: `/usr/bin/bwrap`, where distributions build
/// WebKit to find it, else the first on `path`.
fn bwrap(
    path: Option<&std::ffi::OsStr>,
    exists: impl Fn(&std::path::Path) -> bool,
) -> Option<PathBuf> {
    let usual = PathBuf::from("/usr/bin/bwrap");
    if exists(&usual) {
        return Some(usual);
    }
    std::env::split_paths(path?)
        .map(|dir| dir.join("bwrap"))
        .find(|candidate| exists(candidate))
}

/// # Safety
/// `bytes` is null or points at `length` readable bytes.
unsafe fn bytes(bytes: *const u8, length: u32) -> Vec<u8> {
    if bytes.is_null() {
        return Vec::new();
    }
    // SAFETY: the caller's.
    unsafe { std::slice::from_raw_parts(bytes, length as usize) }.to_vec()
}

/// # Safety
/// As [`bytes`].
unsafe fn string(bytes: *const u8, length: u32) -> String {
    // SAFETY: the caller's.
    String::from_utf8_lossy(&unsafe { self::bytes(bytes, length) }).into_owned()
}

/// A pointer as data a closure may carry to the engine thread.
fn address(p: Ptr) -> usize {
    p as usize
}

fn data(id: u32) -> Ptr {
    id as usize as Ptr
}

/// Connects `handler` to `signal` of `instance`, with frame `id` as its data.
///
/// # Safety
/// `handler` has the signal's signature.
unsafe fn connect(instance: Ptr, signal: &std::ffi::CStr, handler: *const c_void, id: u32) {
    // SAFETY: the caller's.
    unsafe {
        (api().g_signal_connect_data)(
            instance,
            signal.as_ptr(),
            handler,
            data(id),
            std::ptr::null_mut(),
            0,
        )
    };
}

#[no_mangle]
pub extern "C" fn exact_web_create(id: u32) {
    later(move || create(id));
}

fn create(id: u32) {
    let Some((display, context, session, settings)) =
        engine(|e| (e.display, e.context, e.session, e.settings))
    else {
        return;
    };
    let api = api();
    let world = c(document::GUEST_WORLD);
    let started = c(document::GUEST_STARTED);
    // SAFETY: the engine's objects, on its thread; each handler has its
    // signal's signature and takes the frame's id as data.
    let (web, view, toplevel) = unsafe {
        let content = (api.webkit_user_content_manager_new)();
        connect(
            content,
            c"script-message-received::exact",
            bridge as *const c_void,
            id,
        );
        connect(
            content,
            c"script-message-received::exactGuest",
            guest as *const c_void,
            id,
        );
        (api.webkit_user_content_manager_register_script_message_handler)(
            content,
            c"exact".as_ptr(),
            std::ptr::null(),
        );
        (api.webkit_user_content_manager_register_script_message_handler)(
            content,
            c"exactGuest".as_ptr(),
            world.as_ptr(),
        );
        let script = (api.webkit_user_script_new_for_world)(
            started.as_ptr(),
            api::WEBKIT_USER_CONTENT_INJECT_ALL_FRAMES,
            api::WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_START,
            world.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
        );
        (api.webkit_user_content_manager_add_script)(content, script);
        (api.webkit_user_script_unref)(script);
        let web = (api.g_object_new)(
            (api.webkit_web_view_get_type)(),
            c"display".as_ptr(),
            display,
            c"web-context".as_ptr(),
            context,
            c"network-session".as_ptr(),
            session,
            c"settings".as_ptr(),
            settings,
            c"user-content-manager".as_ptr(),
            content,
            std::ptr::null::<c_char>(),
        );
        (api.g_object_unref)(content);
        if web.is_null() {
            emit(id, 0, LOG, "iframe: WPE WebKit made no web view");
            return;
        }
        // A page that draws no background shows the node under it, as an
        // iframe's does on the web (@ref LLP 1020 D1).
        let clear = WebKitColor {
            red: 0.,
            green: 0.,
            blue: 0.,
            alpha: 0.,
        };
        (api.webkit_web_view_set_background_color)(web, &clear);
        connect(web, c"load-changed", load_changed as *const c_void, id);
        connect(web, c"decide-policy", decide_policy as *const c_void, id);
        connect(web, c"create", new_window as *const c_void, id);
        connect(
            web,
            c"permission-request",
            permission_request as *const c_void,
            id,
        );
        connect(
            web,
            c"web-process-terminated",
            terminated as *const c_void,
            id,
        );
        let view = (api.webkit_web_view_get_wpe_view)(web);
        (api.g_object_set_data)(view, c"exact-id".as_ptr(), data(id));
        let toplevel = (api.wpe_view_get_toplevel)(view);
        if !toplevel.is_null() {
            (api.wpe_toplevel_state_changed)(toplevel, api::WPE_TOPLEVEL_STATE_ACTIVE);
            // An iframe's default size, until the host places it.
            (api.wpe_toplevel_resize)(toplevel, 300, 150);
        }
        (api.wpe_view_map)(view);
        (api.wpe_view_set_visible)(view, 0);
        (web, view, toplevel)
    };
    engine(|e| {
        e.frames.insert(
            id,
            Frame {
                web,
                view,
                toplevel,
                src: None,
                sandbox: None,
                document: 0,
                served: None,
                served_document: 0,
                source: Source::Url("about:blank".into()),
                channel: Channel::new(0, String::new(), false),
                serving: false,
                committing: false,
                committed: false,
                missing_said: false,
                bundled: false,
                pictured: 0,
                size: (300, 150),
                scale: 1.,
                shown: false,
            },
        )
    });
}

/// What the frame shows; see `lib.rs`.
///
/// # Safety
/// Each pointer and length pair is readable.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn exact_web_show(
    id: u32,
    src: *const u8,
    src_len: u32,
    src_present: u32,
    sandbox: *const u8,
    sandbox_len: u32,
    sandbox_present: u32,
    document: u32,
) {
    // SAFETY: the caller's.
    let (src, sandbox) = unsafe { (string(src, src_len), string(sandbox, sandbox_len)) };
    let src = if src_present != 0 { src } else { String::new() };
    let sandbox = (sandbox_present != 0).then_some(sandbox);
    later(move || {
        frame(id, |f| {
            f.src = Some(src);
            f.sandbox = sandbox;
            f.document = document;
        });
        serve(id, false);
    });
}

/// A token no guest can guess, which the wrapper holds, from the system's
/// random source (`getrandom(2)`); `None` when it has none to give.
fn token() -> Option<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).ok()?;
    Some(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Serves a new document when what the frame shows changed, or `again`
/// after its web process ended or its place was navigated.
fn serve(id: u32, again: bool) {
    let load = frame(id, |f| {
        let wanted = (f.src.clone(), f.sandbox.clone());
        if f.served.as_ref() == Some(&wanted) && !again {
            // Asked again for what it shows: the same document, by the host's new number.
            f.served_document = f.document;
            if f.committed {
                f.pictured = f.document;
            }
            return None;
        }
        if f.served.is_none() && wanted.0.is_none() {
            return None;
        }
        f.served = Some(wanted);
        // The host's number, which a guest served again keeps.
        f.served_document = f.document;
        f.source = document::source(f.src.as_deref().unwrap_or_default());
        // A refused `src` is the frame's `error`; the page that says why
        // loads, but not as the guest's `load`. Nor is the `load` of a guest
        // served again, whose first was heard.
        let refused = match &f.source {
            Source::Refused(why) => Some(why.clone()),
            _ => None,
        };
        let suppress = refused.is_some() || again && f.channel.loaded();
        // No wrapper is served whose bridge a guest could guess: the frame
        // stays empty and says why.
        let Some(token) = token() else {
            return Some(Err(()));
        };
        f.channel = Channel::new(f.channel.generation() + 1, token, suppress);
        f.bundled = matches!(f.source, Source::Page(_));
        let generation = f.channel.generation();
        let url = document::wrapper_url(id, generation, &f.source);
        let html = document::wrapper(
            &f.source,
            f.sandbox.as_deref(),
            generation,
            f.channel.token(),
        );
        (f.serving, f.committing, f.committed, f.missing_said) = (true, false, false, false);
        Some(Ok((f.web, html, url, refused, f.served_document)))
    });
    let (web, html, url, refused, served) = match load {
        Some(Some(Ok(load))) => load,
        Some(Some(Err(()))) => {
            let line = "iframe: the system gave no random number for the frame's bridge, so it shows nothing";
            return emit(id, 0, LOG, line);
        }
        _ => return,
    };
    // A refusal is said once for its document, not again when it is served
    // again.
    if let Some(why) = refused.filter(|_| !again) {
        emit(id, served, LOG, &format!("iframe: {why}"));
        emit(id, served, ERROR, &why);
    }
    let (html, url) = (c(&html), c(&url));
    // SAFETY: a live web view, and strings WebKit copies.
    unsafe { (api().webkit_web_view_load_html)(web, html.as_ptr(), url.as_ptr()) };
}

/// The wrapper's place in the web view: only the module's own load may
/// start there and commit. Another, a guest's `allow-top-navigation` or its
/// history going back, is stopped as it starts, and served over should it
/// commit anyway.
unsafe extern "C" fn load_changed(web: Ptr, event: u32, data: Ptr) {
    let id = data as usize as u32;
    let outcome = frame(id, |f| match event {
        api::WEBKIT_LOAD_STARTED if f.serving => {
            (f.serving, f.committing) = (false, true);
            None
        }
        api::WEBKIT_LOAD_STARTED => Some(false),
        api::WEBKIT_LOAD_COMMITTED if f.committing => {
            (f.committing, f.committed, f.pictured) = (false, true, f.served_document);
            None
        }
        api::WEBKIT_LOAD_COMMITTED if !f.serving => Some(true),
        _ => None,
    });
    if event == api::WEBKIT_LOAD_COMMITTED {
        engine(|e| e.committed = true);
    }
    match outcome.flatten() {
        // SAFETY: the web view whose signal this is.
        Some(false) => unsafe { (api().webkit_web_view_stop_loading)(web) },
        Some(true) => serve(id, true),
        None => {}
    }
}

/// What the wrapper said, if it is the current document's.
unsafe extern "C" fn bridge(_: Ptr, value: Ptr, data: Ptr) {
    let id = data as usize as u32;
    let api = api();
    // SAFETY: the message's value; its string is GLib's to free.
    let text = unsafe {
        let raw = (api.jsc_value_to_string)(value);
        let text = api::text(raw);
        (api.g_free)(raw.cast());
        text
    };
    let Some((told, document)) = frame(id, |f| (f.channel.told(&text), f.served_document)) else {
        return;
    };
    match told {
        Some(Told::Load) => emit(id, document, LOAD, ""),
        Some(Told::Message(payload)) => emit(id, document, MESSAGE, &payload),
        Some(Told::Close) => emit(id, document, CLOSE, ""),
        Some(Told::FocusLeft { backward }) => emit(
            id,
            0,
            GIVE_FOCUS,
            if backward { "previous" } else { "next" },
        ),
        None => {}
    }
}

/// A guest document started in the wrapper's inner frame: after the first,
/// the guest replaced its document, and its channel closes before the
/// replacement can post (the wrapper closes it at its `load` otherwise).
unsafe extern "C" fn guest(_: Ptr, value: Ptr, data: Ptr) {
    let id = data as usize as u32;
    let api = api();
    // SAFETY: the message's value; its string is GLib's to free.
    let scheme = unsafe {
        let raw = (api.jsc_value_to_string)(value);
        let text = api::text(raw);
        (api.g_free)(raw.cast());
        text
    };
    let closed = frame(id, |f| {
        if !f.committed {
            return None;
        }
        f.bundled = f.bundled && scheme == format!("{}:", document::PAGES_SCHEME);
        f.channel
            .navigation_started()
            .then_some((f.web, f.served_document))
    });
    if let Some(Some((web, document))) = closed {
        emit(id, document, CLOSE, "");
        evaluate(web, "window.__exactRevokeGuest?.()");
    }
}

fn evaluate(web: Ptr, script: &str) {
    let script = c(script);
    // SAFETY: a live web view; WebKit copies the script and answers no one.
    unsafe {
        (api().webkit_web_view_evaluate_javascript)(
            web,
            script.as_ptr(),
            -1,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
}

/// A new window opens nowhere: WebKit asks here for `window.open` and in
/// [`decide_policy`] for a link to a frame that does not exist.
unsafe extern "C" fn new_window(_: Ptr, action: Ptr, data: Ptr) -> Ptr {
    // SAFETY: the navigation action of the signal.
    unsafe { refuse_window(data as usize as u32, action) };
    std::ptr::null_mut()
}

/// # Safety
/// `action` is a live `WebKitNavigationAction`.
unsafe fn refuse_window(id: u32, action: Ptr) {
    let api = api();
    // SAFETY: the caller's.
    let uri = unsafe {
        let request = (api.webkit_navigation_action_get_request)(action);
        api::text((api.webkit_uri_request_get_uri)(request))
    };
    let line = format!("iframe: a new window for {uri} was not opened: Linux frames open none");
    emit(id, 0, LOG, &line);
}

/// A new window opens nowhere, and a response WebKit cannot show is not
/// downloaded.
unsafe extern "C" fn decide_policy(_: Ptr, decision: Ptr, kind: u32, data: Ptr) -> gboolean {
    let id = data as usize as u32;
    let api = api();
    // SAFETY: the decision of the signal, of the kind it names.
    unsafe {
        match kind {
            api::WEBKIT_POLICY_DECISION_TYPE_NEW_WINDOW_ACTION => {
                let action =
                    (api.webkit_navigation_policy_decision_get_navigation_action)(decision);
                refuse_window(id, action);
                (api.webkit_policy_decision_ignore)(decision);
                1
            }
            api::WEBKIT_POLICY_DECISION_TYPE_RESPONSE
                if (api.webkit_response_policy_decision_is_mime_type_supported)(decision) == 0 =>
            {
                (api.webkit_policy_decision_ignore)(decision);
                emit(id, 0, LOG, "iframe: a response the frame cannot show was not downloaded: Linux frames download nothing");
                1
            }
            _ => 0,
        }
    }
}

/// Every permission a guest asks for is denied.
unsafe extern "C" fn permission_request(_: Ptr, request: Ptr, _: Ptr) -> gboolean {
    // SAFETY: the request of the signal.
    unsafe { (api().webkit_permission_request_deny)(request) };
    1
}

/// A web process that ended takes the guest's document with it: the frame is
/// served again, quietly, as Apple's is. One that ends before any wrapper
/// committed is WebKit failing to start it, which no frame survives.
unsafe extern "C" fn terminated(_: Ptr, reason: u32, data: Ptr) {
    let id = data as usize as u32;
    if engine(|e| e.committed) == Some(false) {
        let why = format!("its web process did not start (reason {reason}); is bubblewrap allowed to make namespaces here?");
        return emit(0, 0, ENGINE_FAILED, &why);
    }
    serve(id, true);
}

/// Answers a request for one of the app's pages, from the files under the
/// assets folder, while its frame's guest shows such a page: a remote guest,
/// or a page's replacement elsewhere, cannot read them through this scheme.
/// A worker's request names no web view and is refused.
unsafe extern "C" fn page_request(request: Ptr, _: Ptr) {
    let api = api();
    // SAFETY: the request of the handler.
    let (uri, web) = unsafe {
        (
            api::text((api.webkit_uri_scheme_request_get_uri)(request)),
            (api.webkit_uri_scheme_request_get_web_view)(request),
        )
    };
    let found = engine(|e| {
        let (id, f) = e.frames.iter().find(|(_, f)| f.web == web)?;
        let page = matches!(f.source, Source::Page(_)) && f.bundled;
        Some((*id, page, e.assets.clone()))
    })
    .flatten();
    let read = found.as_ref().and_then(|(_, page, assets)| {
        let file = page.then(|| document::page_file(assets, &uri))??;
        let file = document::contained(assets, &file)?;
        let bytes = std::fs::read(&file).ok()?;
        Some((bytes, document::content_type(&file)))
    });
    // SAFETY: GLib's and WebKit's own, finishing the request once.
    unsafe {
        let Some((bytes, kind)) = read else {
            if let Some((id, true, assets)) = &found {
                let first = frame(*id, |f| !std::mem::replace(&mut f.missing_said, true));
                if first == Some(true) {
                    let line = format!("iframe: {uri} is not a file under {}", assets.display());
                    emit(*id, 0, LOG, &line);
                }
            }
            let quark = (api.g_quark_from_static_string)(c"exact-web".as_ptr());
            let message = c(&format!("{uri} is not served"));
            let error = (api.g_error_new_literal)(quark, 404, message.as_ptr());
            (api.webkit_uri_scheme_request_finish_error)(request, error);
            (api.g_error_free)(error);
            return;
        };
        let held = (api.g_bytes_new)(bytes.as_ptr().cast(), bytes.len());
        let stream = (api.g_memory_input_stream_new_from_bytes)(held);
        let kind = c(kind);
        (api.webkit_uri_scheme_request_finish)(request, stream, bytes.len() as i64, kind.as_ptr());
        (api.g_object_unref)(stream);
        (api.g_bytes_unref)(held);
    }
}

/// Where the frame is; see `lib.rs`.
#[no_mangle]
pub extern "C" fn exact_web_place(id: u32, width: i32, height: i32, scale: f64, shown: u32) {
    later(move || {
        let scale = if scale.is_finite() && scale > 0. {
            scale
        } else {
            1.
        };
        let shown = shown != 0 && width > 0 && height > 0;
        let size = (
            ((f64::from(width) / scale).round() as i32).max(1),
            ((f64::from(height) / scale).round() as i32).max(1),
        );
        let seen = engine(|e| e.seen).unwrap_or(true);
        let Some((toplevel, view, rescale, resize)) = frame(id, |f| {
            let rescale = shown && f.scale != scale;
            let resize = shown && f.size != size;
            if shown {
                (f.scale, f.size) = (scale, size);
            }
            f.shown = shown;
            (f.toplevel, f.view, rescale, resize)
        }) else {
            return;
        };
        let api = api();
        // SAFETY: the frame's own toplevel and view.
        unsafe {
            if rescale && !toplevel.is_null() {
                (api.wpe_toplevel_scale_changed)(toplevel, scale);
            }
            if resize && !toplevel.is_null() {
                (api.wpe_toplevel_resize)(toplevel, size.0, size.1);
            }
            (api.wpe_view_set_visible)(view, i32::from(shown && seen));
        }
    });
}

/// Whether the window can be seen: a page that cannot be is told so, and
/// WebKit throttles it.
#[no_mangle]
pub extern "C" fn exact_web_seen(seen: u32) {
    later(move || {
        let views = engine(|e| {
            e.seen = seen != 0;
            (e.frames.values())
                .map(|f| (f.view, f.shown && seen != 0))
                .collect::<Vec<_>>()
        });
        for (view, visible) in views.into_iter().flatten() {
            // SAFETY: a frame's own view.
            unsafe { (api().wpe_view_set_visible)(view, i32::from(visible)) };
        }
    });
}

/// The app's post, which the wrapper gives the guest while its channel is open.
///
/// # Safety
/// `length` readable bytes at `bytes`.
#[no_mangle]
pub unsafe extern "C" fn exact_web_post_message(id: u32, bytes: *const u8, length: u32) {
    // SAFETY: the caller's.
    let text = unsafe { string(bytes, length) };
    later(move || {
        let web = frame(id, |f| f.channel.takes_posts().then_some(f.web)).flatten();
        if let Some(web) = web {
            evaluate(web, &document::host_post(&text));
        }
    });
}

/// The milliseconds since the engine started, an event's time.
fn now() -> u32 {
    engine(|e| e.started.elapsed().as_millis() as u32).unwrap_or(0)
}

/// Hands `event`, made for the frame's view, to WebKit.
fn deliver(id: u32, event: impl FnOnce(&Api, Ptr, u32) -> Ptr) {
    let Some(view) = frame(id, |f| f.view) else {
        return;
    };
    let api = api();
    let made = event(api, view, now());
    if !made.is_null() {
        // SAFETY: an event WPE made for this view, given and released once.
        unsafe {
            (api.wpe_view_event)(view, made);
            (api.wpe_event_unref)(made);
        }
    }
}

/// The person's pointer; see `lib.rs`.
#[no_mangle]
pub extern "C" fn exact_web_pointer(
    id: u32,
    kind: u32,
    x: f64,
    y: f64,
    button: u32,
    clicks: u32,
    modifiers: u32,
) {
    later(move || {
        deliver(id, |api, view, time| {
            let source = api::WPE_INPUT_SOURCE_MOUSE;
            // SAFETY: WPE's constructors, for a live view.
            unsafe {
                match kind {
                    // A release counts no presses.
                    POINTER_DOWN | POINTER_UP => (api.wpe_event_pointer_button_new)(
                        kind,
                        view,
                        source,
                        time,
                        modifiers,
                        button,
                        x,
                        y,
                        if kind == POINTER_UP { 0 } else { clicks },
                    ),
                    _ => (api.wpe_event_pointer_move_new)(
                        kind, view, source, time, modifiers, x, y, 0., 0.,
                    ),
                }
            }
        })
    });
}

/// The person's wheel; see `lib.rs`. WPE's deltas scroll down when negative.
#[no_mangle]
pub extern "C" fn exact_web_scroll(id: u32, x: f64, y: f64, dx: f64, dy: f64, modifiers: u32) {
    later(move || {
        deliver(id, |api, view, time| {
            let source = api::WPE_INPUT_SOURCE_MOUSE;
            // SAFETY: as above.
            unsafe {
                (api.wpe_event_scroll_new)(view, source, time, modifiers, -dx, -dy, 1, 0, x, y)
            }
        })
    });
}

/// The person's key; see `lib.rs`.
///
/// # Safety
/// Each pointer and length pair is readable.
#[no_mangle]
pub unsafe extern "C" fn exact_web_key(
    id: u32,
    down: u32,
    code: *const u8,
    code_len: u32,
    key: *const u8,
    key_len: u32,
    modifiers: u32,
) {
    // SAFETY: the caller's.
    let (code, key) = unsafe { (string(code, code_len), string(key, key_len)) };
    let (keycode, keysym) = (
        crate::keys::keycode(&code),
        crate::keys::keysym_at(&code, &key),
    );
    later(move || {
        deliver(id, |api, view, time| {
            let kind = if down != 0 {
                api::WPE_EVENT_KEYBOARD_KEY_DOWN
            } else {
                api::WPE_EVENT_KEYBOARD_KEY_UP
            };
            let source = api::WPE_INPUT_SOURCE_KEYBOARD;
            // SAFETY: as above.
            unsafe {
                (api.wpe_event_keyboard_new)(kind, view, source, time, modifiers, keycode, keysym)
            }
        })
    });
}

/// The frame takes the keyboard (`focused`) or gives it back.
#[no_mangle]
pub extern "C" fn exact_web_focus(id: u32, focused: u32) {
    later(move || {
        let Some(view) = frame(id, |f| f.view) else {
            return;
        };
        let api = api();
        // SAFETY: a frame's own view.
        unsafe {
            if focused != 0 {
                (api.wpe_view_focus_in)(view)
            } else {
                (api.wpe_view_focus_out)(view)
            }
        }
    });
}

/// Closes frame `id`.
#[no_mangle]
pub extern "C" fn exact_web_destroy(id: u32) {
    later(move || {
        let Some(web) = engine(|e| e.frames.remove(&id).map(|f| f.web)).flatten() else {
            return;
        };
        let held = LINK.get().and_then(|link| {
            (link.pictures.lock().unwrap_or_else(|e| e.into_inner()))
                .remove(&id)
                .map(|p| p.buffer)
        });
        let api = api();
        // SAFETY: the buffer reference and the web view this module holds, let go once.
        unsafe {
            if let Some(buffer) = held {
                (api.g_object_unref)(buffer as Ptr);
            }
            (api.g_object_unref)(web);
        }
    });
}

fn id_of(view: Ptr) -> u32 {
    // SAFETY: a view of this module's type, whose data it set.
    unsafe { (api().g_object_get_data)(view, c"exact-id".as_ptr()) as usize as u32 }
}

/// WebKit drew a picture of the frame: it waits for the host, which takes
/// it at its next turn. WebKit draws the next after the host takes this one.
fn rendered(view: Ptr, buffer: Ptr, damage: &[WPERectangle]) {
    let api = api();
    let id = id_of(view);
    let mut error: *mut api::GError = std::ptr::null_mut();
    // SAFETY: the buffer WebKit hands over; its pixels stay while it is held.
    let picture = unsafe {
        let pixels = (api.wpe_buffer_import_to_pixels)(buffer, &mut error);
        let (width, height) = (
            (api.wpe_buffer_get_width)(buffer),
            (api.wpe_buffer_get_height)(buffer),
        );
        if pixels.is_null() || id == 0 || width <= 0 || height <= 0 {
            if !error.is_null() {
                let line = format!(
                    "iframe: a picture was not read ({})",
                    api::text((*error).message)
                );
                (api.g_error_free)(error);
                emit(id, 0, LOG, &line);
            }
            shown(view, buffer);
            return;
        }
        let mut len = 0;
        let data = (api.g_bytes_get_data)(pixels, &mut len);
        // `wpe_buffer_import_to_pixels` gives the rows packed, four bytes a
        // pixel, whatever the buffer's own stride (WPEBufferSHM.cpp, 2.54).
        let stride = width as usize * 4;
        if len < stride * height as usize {
            let line = format!("iframe: a {width}x{height} picture came with {len} bytes");
            emit(id, 0, LOG, &line);
            shown(view, buffer);
            return;
        }
        // No rectangle: all of it changed.
        let mut area = None;
        for r in damage {
            area = Some(pixels::union(area, [r.x, r.y, r.width, r.height]));
        }
        (api.g_object_ref)(buffer);
        Picture {
            buffer: address(buffer),
            data: data as usize,
            len,
            stride,
            width,
            height,
            damage: area.unwrap_or([0, 0, width, height]),
        }
    };
    let Some(link) = LINK.get() else { return };
    let replaced = {
        let mut pictures = link.pictures.lock().unwrap_or_else(|e| e.into_inner());
        let damage = picture.damage;
        let replaced = pictures.insert(id, picture);
        // A picture the host has not taken is replaced: what it changed is
        // still to be copied.
        if let (Some(old), Some(new)) = (&replaced, pictures.get_mut(&id)) {
            new.damage = pixels::union(Some(old.damage), damage);
        }
        replaced.map(|old| old.buffer)
    };
    if let Some(buffer) = replaced {
        acknowledge(id, buffer);
    }
    // The document the picture is of: the host keeps none of an older one.
    let pictured = frame(id, |f| f.pictured).unwrap_or(0);
    emit(id, pictured, FRAME, "");
}

/// Tells WebKit the buffer was shown and is free, without a picture taken.
fn shown(view: Ptr, buffer: Ptr) {
    let api = api();
    // SAFETY: the view's own buffer.
    unsafe {
        (api.wpe_view_buffer_rendered)(view, buffer);
        (api.wpe_view_buffer_released)(view, buffer);
    }
}

/// The host took the picture in `buffer` (or it was replaced): WebKit hears
/// it was shown and may reuse it, if its frame is still open.
fn acknowledge(id: u32, buffer: usize) {
    let view = frame(id, |f| f.view);
    if let Some(view) = view {
        shown(view, buffer as Ptr);
    }
    // SAFETY: the reference `rendered` took.
    unsafe { (api().g_object_unref)(buffer as Ptr) };
}

fn cursor(view: Ptr, name: String) {
    emit(id_of(view), 0, CURSOR, &name);
}

/// The frame's newest picture into the host's pixels; see `lib.rs`.
///
/// # Safety
/// `pixels` holds `height` rows of `stride` bytes, and `rect` four `i32`s.
#[no_mangle]
pub unsafe extern "C" fn exact_web_take_frame(
    id: u32,
    pixels: *mut u8,
    stride: u32,
    width: u32,
    height: u32,
    whole: u32,
    rect: *mut i32,
) -> u32 {
    let Some(link) = LINK.get() else { return 0 };
    let (taken, area) = {
        let mut pictures = link.pictures.lock().unwrap_or_else(|e| e.into_inner());
        let Some(picture) = pictures.get(&id) else {
            return 0;
        };
        let size = [0, 0, picture.width, picture.height];
        if (picture.width, picture.height) != (width as i32, height as i32)
            || (stride as usize) < width as usize * 4
        {
            // SAFETY: the caller's four.
            unsafe { std::ptr::copy_nonoverlapping(size.as_ptr(), rect, 4) };
            return 2;
        }
        let wanted = if whole != 0 { size } else { picture.damage };
        let area = pixels::clamp(wanted, picture.width, picture.height);
        let rows = picture.stride * (picture.height as usize - 1) + picture.width as usize * 4;
        if let Some(area) = area.filter(|_| rows <= picture.len) {
            // SAFETY: the held buffer's bytes, and the caller's rows.
            let (source, target) = unsafe {
                (
                    std::slice::from_raw_parts(picture.data as *const u8, picture.len),
                    std::slice::from_raw_parts_mut(pixels, stride as usize * height as usize),
                )
            };
            pixels::copy(source, picture.stride, target, stride as usize, area);
        }
        let buffer = pictures.remove(&id).map_or(0, |p| p.buffer);
        (buffer, area.unwrap_or_default())
    };
    // SAFETY: the caller's four.
    unsafe { std::ptr::copy_nonoverlapping(area.as_ptr(), rect, 4) };
    later(move || acknowledge(id, taken));
    1
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
