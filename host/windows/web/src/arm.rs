//! WebView2 behind the C ABI `lib.rs` describes. Every call and every
//! WebView2 event runs on the host window's thread; no borrow of a frame is
//! held across a WebView2 call, which may answer before it returns.
use crate::document::{self, Channel, Source, Told};
use crate::{
    BLURRED, CLOSE, ENGINE_FAILED, ENGINE_READY, ERROR, FOCUSED, GIVE_FOCUS, LOAD, LOG, MESSAGE,
};
use std::cell::RefCell;
use std::ffi::c_void;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    ExecuteScriptCompletedHandler, FocusChangedEventHandler, FrameCreatedEventHandler,
    FrameNavigationStartingEventHandler, MoveFocusRequestedEventHandler,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler,
    PermissionRequestedEventHandler, ProcessFailedEventHandler, WebMessageReceivedEventHandler,
    WebResourceRequestedEventHandler,
};
use windows::core::{w, Interface, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, SetWindowPos, ShowWindow,
    SWP_NOACTIVATE, SWP_NOCOPYBITS, SWP_NOZORDER, SW_HIDE, SW_SHOWNA, WINDOW_EX_STYLE, WNDCLASSW,
    WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS,
};

type EventFn = unsafe extern "C" fn(*mut c_void, u32, u32, u32, *const u8, u32);

/// The one WebView2 environment the frames share, and where frames tell.
struct Engine {
    context: *mut c_void,
    event: EventFn,
    flags: u32,
    assets: PathBuf,
    environment: Option<ICoreWebView2Environment>,
    failed: bool,
    /// Frames made before the environment started.
    waiting: Vec<Weak<RefCell<Frame>>>,
}

thread_local! {
    static ENGINE: RefCell<Option<Engine>> = const { RefCell::new(None) };
}

/// Tells the host `kind` of frame `id`; `document` is the host's number for
/// the document it came from, or 0 (`lib.rs`).
fn emit(id: u32, document: u32, kind: u32, text: &str) {
    let to = ENGINE.with(|e| e.borrow().as_ref().map(|e| (e.context, e.event)));
    if let Some((context, event)) = to {
        // SAFETY: the host's callback, given with its context at open.
        unsafe {
            event(
                context,
                id,
                document,
                kind,
                text.as_ptr(),
                text.len() as u32,
            )
        }
    }
}

fn engine<T>(read: impl FnOnce(&Engine) -> T) -> Option<T> {
    ENGINE.with(|e| e.borrow().as_ref().map(read))
}

/// What a frame shows and where.
struct Frame {
    id: u32,
    /// The child window that clips the web view to the visible part.
    container: HWND,
    controller: Option<ICoreWebView2Controller>,
    webview: Option<ICoreWebView2>,
    src: Option<String>,
    sandbox: Option<String>,
    /// The host's number for what it last asked the frame to show.
    document: u32,
    /// What the current document was served for, and its number.
    served: Option<(Option<String>, Option<String>)>,
    served_document: u32,
    source: Source,
    /// The current document's message channel, by its generation.
    channel: Channel,
    wrapper_url: String,
    /// The arm's own navigation to `wrapper_url` has yet to start.
    navigating: bool,
    /// The wrapper was served to that navigation: no other request gets it.
    wrapper_served: bool,
    /// A missing page file was said once for this document.
    missing_said: bool,
    place: Place,
}

#[derive(Clone, Copy, Default)]
struct Place {
    content: [i32; 4],
    visible: [i32; 4],
    shown: bool,
}

type Shared = Rc<RefCell<Frame>>;

/// # Safety
/// `bytes` is null or points at `length` readable bytes.
unsafe fn text(bytes: *const u8, length: u32) -> String {
    if bytes.is_null() {
        return String::new();
    }
    // SAFETY: the caller's.
    let bytes = unsafe { std::slice::from_raw_parts(bytes, length as usize) };
    String::from_utf8_lossy(bytes).into_owned()
}

/// # Safety
/// `units` is null or points at `length` readable UTF-16 code units.
unsafe fn wide(units: *const u16, length: u32) -> Vec<u16> {
    if units.is_null() {
        return Vec::new();
    }
    // SAFETY: the caller's.
    unsafe { std::slice::from_raw_parts(units, length as usize) }.to_vec()
}

fn take(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: WebView2 returns a NUL-terminated string the caller frees.
    let s = unsafe { p.to_string().unwrap_or_default() };
    unsafe { CoTaskMemFree(Some(p.0 as *const c_void)) };
    s
}

fn runtime() -> Result<String, String> {
    let mut version = PWSTR::null();
    // SAFETY: an out pointer WebView2's loader fills.
    match unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version) } {
        Ok(()) if !version.is_null() => Ok(take(version)),
        Ok(()) => Err("the WebView2 Runtime is not installed".into()),
        Err(e) => Err(format!("the WebView2 Runtime could not be found ({e})")),
    }
}

/// Starts the shared environment; see `lib.rs`.
///
/// # Safety
/// Each pointer and length pair is readable (`folder` and `assets` in UTF-16
/// code units), and `event` stays callable with `context` while the DLL is
/// loaded.
#[no_mangle]
pub unsafe extern "C" fn exact_web_open(
    folder: *const u16,
    folder_len: u32,
    assets: *const u16,
    assets_len: u32,
    flags: u32,
    context: *mut c_void,
    event: EventFn,
) -> u32 {
    // SAFETY: the caller's.
    let (folder, assets) = unsafe { (wide(folder, folder_len), wide(assets, assets_len)) };
    let assets = std::path::PathBuf::from(std::ffi::OsString::from_wide(&assets));
    ENGINE.with(|e| {
        *e.borrow_mut() = Some(Engine {
            context,
            event,
            flags,
            assets,
            environment: None,
            failed: false,
            waiting: Vec::new(),
        })
    });
    let failed = |why: String| {
        ENGINE.with(|e| e.borrow_mut().as_mut().map(|e| e.failed = true));
        emit(0, 0, ENGINE_FAILED, &why);
        1
    };
    if let Err(why) = runtime() {
        return failed(why);
    }
    let handler =
        CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(|error, environment| {
            started(error, environment);
            Ok(())
        }));
    // SAFETY: the handler outlives the call; WebView2 answers on this thread.
    let made = unsafe {
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            &HSTRING::from_wide(&folder),
            None,
            &handler,
        )
    };
    match made {
        Ok(()) => 0,
        Err(e) => failed(format!("WebView2 did not start ({e})")),
    }
}

fn started(error: windows::core::Result<()>, environment: Option<ICoreWebView2Environment>) {
    let waiting = ENGINE.with(|e| {
        let mut e = e.borrow_mut();
        let e = e.as_mut()?;
        match (&error, environment) {
            (Ok(()), Some(environment)) => {
                e.environment = Some(environment);
                Some(std::mem::take(&mut e.waiting))
            }
            _ => {
                e.failed = true;
                None
            }
        }
    });
    let Some(waiting) = waiting else {
        let why = error
            .err()
            .map_or("no environment".into(), |e| e.to_string());
        return emit(
            0,
            0,
            ENGINE_FAILED,
            &format!("WebView2 did not start ({why})"),
        );
    };
    emit(0, 0, ENGINE_READY, "");
    for frame in waiting.iter().filter_map(Weak::upgrade) {
        make_controller(&frame);
    }
}

unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: the system's arguments, passed on.
    unsafe { DefWindowProcW(window, message, w, l) }
}

/// A hidden child of `parent` that clips its web view to its own bounds.
fn container(parent: HWND) -> windows::core::Result<HWND> {
    // SAFETY: the process's own module, and a class whose procedure is the default.
    unsafe {
        let instance = GetModuleHandleW(None)?.into();
        thread_local!(static REGISTERED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
        if !REGISTERED.get() {
            let class = WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: instance,
                lpszClassName: w!("ExactWebFrame"),
                ..Default::default()
            };
            RegisterClassW(&class);
            REGISTERED.set(true);
        }
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("ExactWebFrame"),
            PCWSTR::null(),
            WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
            0,
            0,
            0,
            0,
            Some(parent),
            None,
            Some(instance),
            None,
        )
    }
}

/// Makes frame `id` under window `parent`, hidden until placed.
#[no_mangle]
pub extern "C" fn exact_web_create(id: u32, parent: isize) -> *mut c_void {
    let container = container(HWND(parent as *mut c_void)).unwrap_or_else(|e| {
        emit(
            id,
            0,
            LOG,
            &format!("iframe: no window for a web view ({e})"),
        );
        HWND::default()
    });
    let frame = Rc::new(RefCell::new(Frame {
        id,
        container,
        controller: None,
        webview: None,
        src: None,
        sandbox: None,
        document: 0,
        served: None,
        served_document: 0,
        source: Source::Url("about:blank".into()),
        channel: Channel::new(0, false),
        wrapper_url: String::new(),
        navigating: false,
        wrapper_served: false,
        missing_said: false,
        place: Place::default(),
    }));
    let ready = ENGINE.with(|e| {
        let mut e = e.borrow_mut();
        let Some(e) = e.as_mut() else { return false };
        if e.environment.is_none() && !e.failed {
            e.waiting.push(Rc::downgrade(&frame));
        }
        e.environment.is_some()
    });
    if ready {
        make_controller(&frame);
    }
    Box::into_raw(Box::new(frame)).cast()
}

fn make_controller(frame: &Shared) {
    let (id, container) = (frame.borrow().id, frame.borrow().container);
    let Some((Some(environment), flags)) = engine(|e| (e.environment.clone(), e.flags)) else {
        return;
    };
    if container.is_invalid() {
        return;
    }
    let weak = Rc::downgrade(frame);
    let handler =
        CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |error, controller| {
            let (Some(frame), Ok(()), Some(controller)) = (weak.upgrade(), &error, &controller)
            else {
                // A frame closed while its web view was being made closes that view.
                if let Some(controller) = controller {
                    let _ = unsafe { controller.Close() };
                }
                if let Err(e) = error {
                    emit(
                        id,
                        0,
                        LOG,
                        &format!("iframe: WebView2 made no web view ({e})"),
                    );
                }
                return Ok(());
            };
            if let Err(e) = attach(&frame, controller.clone()) {
                emit(
                    id,
                    0,
                    LOG,
                    &format!("iframe: the web view did not start ({e})"),
                );
            }
            Ok(())
        }));
    // SAFETY: a live child window and a handler that outlives the call.
    let made = unsafe {
        if flags & crate::PRIVATE != 0 {
            environment
                .cast::<ICoreWebView2Environment10>()
                .and_then(|environment| {
                    let options = environment.CreateCoreWebView2ControllerOptions()?;
                    options.SetIsInPrivateModeEnabled(true)?;
                    environment
                        .CreateCoreWebView2ControllerWithOptions(container, &options, &handler)
                })
        } else {
            environment.CreateCoreWebView2Controller(container, &handler)
        }
    };
    if let Err(e) = made {
        emit(
            id,
            0,
            LOG,
            &format!("iframe: WebView2 made no web view ({e})"),
        );
    }
}

fn attach(frame: &Shared, controller: ICoreWebView2Controller) -> windows::core::Result<()> {
    let development = engine(|e| e.flags & crate::DEVELOPMENT != 0).unwrap_or(false);
    // SAFETY: WebView2 calls on its own thread, with handlers that hold the
    // frame weakly, so a closed frame's late event finds nothing.
    unsafe {
        let webview = controller.CoreWebView2()?;
        let settings = webview.Settings()?;
        settings.SetIsStatusBarEnabled(false)?;
        settings.SetAreHostObjectsAllowed(false)?;
        settings.SetIsZoomControlEnabled(false)?;
        // A development build's frame may be inspected, as Apple's is.
        settings.SetAreDevToolsEnabled(development)?;
        // Reload, print, find and the inspector's keys are a browser's, not
        // a frame's; editing keys stay.
        if let Ok(settings) = settings.cast::<ICoreWebView2Settings3>() {
            settings.SetAreBrowserAcceleratorKeysEnabled(development)?;
        }
        let mut token = 0i64;
        let weak = Rc::downgrade(frame);
        webview.add_WebMessageReceived(
            &WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
                if let (Some(frame), Some(args)) = (weak.upgrade(), args) {
                    heard(&frame, &args)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        // The older filter is raised only for the main frame and its
        // same-origin iframes, and a page under `app.exact.invalid` is
        // cross-origin to its wrapper; every source kind asks the arm for
        // that page's own requests too (ICoreWebView2_22,
        // https://learn.microsoft.com/microsoft-edge/webview2/reference/win32/icorewebview2_22).
        let every_frame = webview.cast::<ICoreWebView2_22>().ok();
        for filter in [
            w!("https://exact.invalid/*"),
            w!("http://exact.invalid/*"),
            w!("https://app.exact.invalid/*"),
        ] {
            let all = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL;
            match &every_frame {
                Some(webview) => webview.AddWebResourceRequestedFilterWithRequestSourceKinds(
                    filter,
                    all,
                    COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
                )?,
                None => webview.AddWebResourceRequestedFilter(filter, all)?,
            }
        }
        let weak = Rc::downgrade(frame);
        webview.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                if let (Some(frame), Some(args)) = (weak.upgrade(), args) {
                    respond(&frame, &args)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        // Only the arm's own navigation reaches the wrapper's place: a guest's
        // `allow-top-navigation`, a reload or history leaves it as it is.
        let weak = Rc::downgrade(frame);
        webview.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                let (Some(frame), Some(args)) = (weak.upgrade(), args) else {
                    return Ok(());
                };
                let mut uri = PWSTR::null();
                args.Uri(&mut uri)?;
                let uri = take(uri);
                let mut f = frame.borrow_mut();
                if f.navigating && uri == f.wrapper_url {
                    f.navigating = false;
                } else {
                    drop(f);
                    args.SetCancel(true)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        // The guest's replacement starting closes its channel before the new
        // document can run (the wrapper closes it at its `load` otherwise).
        if let Ok(webview) = webview.cast::<ICoreWebView2_4>() {
            let weak = Rc::downgrade(frame);
            webview.add_FrameCreated(
                &FrameCreatedEventHandler::create(Box::new(move |_, args| {
                    if let (Some(frame), Some(args)) = (weak.upgrade(), args) {
                        watch_guest(&frame, &args.Frame()?)?;
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }
        let id = frame.borrow().id;
        webview.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let mut uri = PWSTR::null();
                    args.Uri(&mut uri)?;
                    args.SetHandled(true)?;
                    let uri = take(uri);
                    emit(id, 0, LOG, &format!("iframe: a new window for {uri} was not opened: Windows frames open none"));
                }
                Ok(())
            })),
            &mut token,
        )?;
        webview.add_PermissionRequested(
            &PermissionRequestedEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        let weak = Rc::downgrade(frame);
        webview.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                let (Some(frame), Some(args)) = (weak.upgrade(), args) else {
                    return Ok(());
                };
                let mut kind = Default::default();
                args.ProcessFailedKind(&mut kind)?;
                renderer_ended(&frame, kind);
                Ok(())
            })),
            &mut token,
        )?;
        for (focused, kind) in [(true, FOCUSED), (false, BLURRED)] {
            let handler = FocusChangedEventHandler::create(Box::new(move |_, _| {
                emit(id, 0, kind, "");
                Ok(())
            }));
            if focused {
                controller.add_GotFocus(&handler, &mut token)?;
            } else {
                controller.add_LostFocus(&handler, &mut token)?;
            }
        }
        controller.add_MoveFocusRequested(
            &MoveFocusRequestedEventHandler::create(Box::new(move |_, args| {
                let mut reason = COREWEBVIEW2_MOVE_FOCUS_REASON_NEXT;
                if let Some(args) = args {
                    args.Reason(&mut reason)?;
                    args.SetHandled(true)?;
                }
                let previous = reason == COREWEBVIEW2_MOVE_FOCUS_REASON_PREVIOUS;
                emit(
                    id,
                    0,
                    GIVE_FOCUS,
                    if previous { "previous" } else { "next" },
                );
                Ok(())
            })),
            &mut token,
        )?;
        {
            let mut f = frame.borrow_mut();
            f.controller = Some(controller);
            f.webview = Some(webview);
        }
    }
    place(frame);
    serve(frame, false);
    Ok(())
}

/// What the wrapper said, if it is the current document's.
fn heard(
    frame: &Shared,
    args: &ICoreWebView2WebMessageReceivedEventArgs,
) -> windows::core::Result<()> {
    let (mut source, mut text) = (PWSTR::null(), PWSTR::null());
    // SAFETY: out pointers WebView2 fills.
    unsafe { args.Source(&mut source)? };
    let source = take(source);
    if unsafe { args.TryGetWebMessageAsString(&mut text) }.is_err() {
        return Ok(());
    }
    let text = take(text);
    let mut f = frame.borrow_mut();
    // A guest that reached `chrome.webview` posts from its own document.
    if source != f.wrapper_url {
        return Ok(());
    }
    let (id, document, told) = (f.id, f.served_document, f.channel.told(&text));
    drop(f);
    match told {
        Some(Told::Load) => emit(id, document, LOAD, ""),
        Some(Told::Message(payload)) => emit(id, document, MESSAGE, &payload),
        Some(Told::Close) => emit(id, document, CLOSE, ""),
        None => {}
    }
    Ok(())
}

/// The wrapper's inner frame, the guest's: a navigation that replaces its
/// document closes the channel as it starts ([`Channel::navigation_started`]),
/// here and in the wrapper.
fn watch_guest(frame: &Shared, child: &ICoreWebView2Frame) -> windows::core::Result<()> {
    let generation = frame.borrow().channel.generation();
    let Ok(child) = child.cast::<ICoreWebView2Frame2>() else {
        return Ok(());
    };
    let weak = Rc::downgrade(frame);
    let mut token = 0i64;
    // SAFETY: a live frame object and a handler holding the frame weakly.
    unsafe {
        child.add_NavigationStarting(
            &FrameNavigationStartingEventHandler::create(Box::new(move |_, args| {
                let (Some(frame), Some(args)) = (weak.upgrade(), args) else {
                    return Ok(());
                };
                let mut navigation = 0u64;
                args.NavigationId(&mut navigation)?;
                let (id, document, webview) = {
                    let mut f = frame.borrow_mut();
                    let closed = f.channel.generation() == generation
                        && f.channel.navigation_started(navigation);
                    (f.id, f.served_document, closed.then(|| f.webview.clone()))
                };
                if webview.is_some() {
                    emit(id, document, CLOSE, "");
                }
                if let Some(Some(webview)) = webview {
                    let done = ExecuteScriptCompletedHandler::create(Box::new(|_, _| Ok(())));
                    webview.ExecuteScript(w!("window.__exactRevokeGuest?.()"), &done)?;
                }
                Ok(())
            })),
            &mut token,
        )
    }
}

/// Answers a request to the wrapper's origin or the app's pages.
fn respond(
    frame: &Shared,
    args: &ICoreWebView2WebResourceRequestedEventArgs,
) -> windows::core::Result<()> {
    let Some((Some(environment), assets)) = engine(|e| (e.environment.clone(), e.assets.clone()))
    else {
        return Ok(());
    };
    let mut uri = PWSTR::null();
    // SAFETY: an out pointer WebView2 fills.
    unsafe { args.Request()?.Uri(&mut uri)? };
    let uri = take(uri);
    let (body, status, headers) = {
        let mut f = frame.borrow_mut();
        // Only the arm's own navigation gets the wrapper: a guest that
        // redirects or navigates to its URL would put a document of the
        // wrapper's origin inside the wrapper.
        if uri == f.wrapper_url && !std::mem::replace(&mut f.wrapper_served, true) {
            let wrapper =
                document::wrapper(&f.source, f.sandbox.as_deref(), f.channel.generation());
            (
                wrapper.into_bytes(),
                200,
                "Content-Type: text/html; charset=utf-8".to_owned(),
            )
        } else if !matches!(f.source, Source::Page(_)) || !uri.starts_with(document::PAGES) {
            // The app's pages are served only while one is shown: a remote
            // guest cannot read them through this origin.
            (Vec::new(), 404, String::new())
        } else {
            let file = document::page_file(&assets, &uri);
            let file = file.and_then(|file| document::contained(&assets, &file));
            match file.as_deref().map(std::fs::read) {
                Some(Ok(bytes)) => {
                    let kind = document::content_type(file.as_deref().unwrap_or(&assets));
                    (bytes, 200, format!("Content-Type: {kind}"))
                }
                _ => {
                    if !std::mem::replace(&mut f.missing_said, true) {
                        let at = assets.display();
                        let line = format!("iframe: {uri} is not a file under {at}");
                        emit(f.id, 0, LOG, &line);
                    }
                    (Vec::new(), 404, String::new())
                }
            }
        }
    };
    let reason = if status == 200 {
        w!("OK")
    } else {
        w!("Not Found")
    };
    // SAFETY: a stream over the body's bytes, which WebView2 reads from.
    unsafe {
        let stream = SHCreateMemStream(Some(&body));
        let response = environment.CreateWebResourceResponse(
            stream.as_ref(),
            status,
            reason,
            &HSTRING::from(headers),
        )?;
        args.SetResponse(&response)
    }
}

/// A renderer that ended takes the guest's document with it: the frame is
/// served again, quietly, as Apple's is.
fn renderer_ended(frame: &Shared, kind: COREWEBVIEW2_PROCESS_FAILED_KIND) {
    let renderer = kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
        || kind == COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED;
    let id = frame.borrow().id;
    if !renderer {
        return emit(
            id,
            0,
            LOG,
            &format!("iframe: WebView2's process failed (kind {})", kind.0),
        );
    }
    serve(frame, true);
}

/// Serves a new document when what the frame shows changed, or `again`
/// after its renderer ended.
fn serve(frame: &Shared, again: bool) {
    let (webview, url) = {
        let mut f = frame.borrow_mut();
        let wanted = (f.src.clone(), f.sandbox.clone());
        let Some(webview) = f.webview.clone() else {
            return;
        };
        if f.served.as_ref() == Some(&wanted) && !again {
            // Asked again for what it shows: the same document, by the host's new number.
            f.served_document = f.document;
            return;
        }
        if f.served.is_none() && wanted.0.is_none() {
            return;
        }
        f.served = Some(wanted);
        // The host's number, which a guest served again after its renderer ended keeps.
        f.served_document = f.document;
        f.source = document::source(f.src.as_deref().unwrap_or_default());
        // A refused `src` is the frame's `error`; the page that says why
        // loads, but not as the guest's `load`. Nor is the `load` of a guest
        // served again after its renderer ended, whose first was heard.
        let refused = matches!(f.source, Source::Refused(_));
        if let Source::Refused(why) = &f.source {
            emit(f.id, f.served_document, LOG, &format!("iframe: {why}"));
            emit(f.id, f.served_document, ERROR, why);
        }
        let suppress = refused || again && f.channel.loaded();
        f.channel = Channel::new(f.channel.generation() + 1, suppress);
        let generation = f.channel.generation();
        f.wrapper_url = document::wrapper_url(f.id, generation, &f.source);
        f.missing_said = false;
        f.navigating = true;
        f.wrapper_served = false;
        (webview, f.wrapper_url.clone())
    };
    // SAFETY: a live web view; WebView2 starts the navigation and answers later.
    if let Err(e) = unsafe { webview.Navigate(&HSTRING::from(url)) } {
        emit(
            frame.borrow().id,
            0,
            LOG,
            &format!("iframe: the frame did not load ({e})"),
        );
    }
}

fn place(frame: &Shared) {
    let (container, controller, place) = {
        let f = frame.borrow();
        (f.container, f.controller.clone(), f.place)
    };
    if container.is_invalid() {
        return;
    }
    let [x, y, width, height] = place.visible;
    let [cx, cy, cw, ch] = place.content;
    // Until its web view is made the window shows nothing of its own, and
    // the app's drawing below it stays seen.
    let shown = place.shown && controller.is_some();
    // SAFETY: the arm's own child window and web view.
    unsafe {
        if shown {
            // The host presents its frame after this: no stale bits are copied.
            let flags = SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOCOPYBITS;
            let _ = SetWindowPos(container, None, x, y, width, height, flags);
            let _ = ShowWindow(container, SW_SHOWNA);
        } else {
            let _ = ShowWindow(container, SW_HIDE);
        }
        if let Some(controller) = controller {
            let bounds = RECT {
                left: cx - x,
                top: cy - y,
                right: cx - x + cw,
                bottom: cy - y + ch,
            };
            let _ = controller.SetBounds(bounds);
            let _ = controller.SetIsVisible(shown);
        }
    }
}

/// # Safety
/// `handle` is one `exact_web_create` returned and not yet destroyed.
unsafe fn shared(handle: *mut c_void) -> Shared {
    // SAFETY: the caller's.
    unsafe { (*(handle as *const Shared)).clone() }
}

/// `sandbox`, before [`exact_web_set_src`]; `present` 0 for no attribute.
///
/// # Safety
/// A live handle, and `length` readable bytes at `bytes`.
#[no_mangle]
pub unsafe extern "C" fn exact_web_set_sandbox(
    handle: *mut c_void,
    bytes: *const u8,
    length: u32,
    present: u32,
) {
    // SAFETY: the caller's.
    let (frame, sandbox) = unsafe { (shared(handle), text(bytes, length)) };
    frame.borrow_mut().sandbox = (present != 0).then_some(sandbox);
}

/// `src`; serves a new document when it or the sandbox changed, whose events
/// carry `document`.
///
/// # Safety
/// A live handle, and `length` readable bytes at `bytes`.
#[no_mangle]
pub unsafe extern "C" fn exact_web_set_src(
    handle: *mut c_void,
    bytes: *const u8,
    length: u32,
    present: u32,
    document: u32,
) {
    // SAFETY: the caller's.
    let (frame, src) = unsafe { (shared(handle), text(bytes, length)) };
    {
        let mut f = frame.borrow_mut();
        f.src = Some(if present != 0 { src } else { String::new() });
        f.document = document;
    }
    serve(&frame, false);
}

/// Where the frame is; see `lib.rs`.
///
/// # Safety
/// A live handle.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn exact_web_place(
    handle: *mut c_void,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    visible_x: i32,
    visible_y: i32,
    visible_width: i32,
    visible_height: i32,
    shown: u32,
) {
    // SAFETY: the caller's.
    let frame = unsafe { shared(handle) };
    frame.borrow_mut().place = Place {
        content: [x, y, width, height],
        visible: [visible_x, visible_y, visible_width, visible_height],
        shown: shown != 0,
    };
    place(&frame);
}

/// The parent window moved on screen: WebView2 places its popups (a
/// `<select>`'s list, the IME's window) from it.
///
/// # Safety
/// A live handle.
#[no_mangle]
pub unsafe extern "C" fn exact_web_parent_moved(handle: *mut c_void) {
    // SAFETY: the caller's.
    let controller = unsafe { shared(handle) }.borrow().controller.clone();
    if let Some(controller) = controller {
        let _ = unsafe { controller.NotifyParentWindowPositionChanged() };
    }
}

/// The app's post, which the wrapper gives the guest while its channel is open.
///
/// # Safety
/// A live handle, and `length` readable bytes at `bytes`.
#[no_mangle]
pub unsafe extern "C" fn exact_web_post_message(
    handle: *mut c_void,
    bytes: *const u8,
    length: u32,
) {
    // SAFETY: the caller's.
    let (frame, message) = unsafe { (shared(handle), text(bytes, length)) };
    let webview = {
        let f = frame.borrow();
        f.channel.takes_posts().then(|| f.webview.clone()).flatten()
    };
    if let Some(webview) = webview {
        let json = HSTRING::from(document::host_post(&message));
        let _ = unsafe { webview.PostWebMessageAsJson(&json) };
    }
}

/// Closes the frame's web view and its window.
///
/// # Safety
/// A live handle, not used after.
#[no_mangle]
pub unsafe extern "C" fn exact_web_destroy(handle: *mut c_void) {
    if handle.is_null() {
        return;
    }
    // SAFETY: the caller's; the box `exact_web_create` made.
    let frame = unsafe { *Box::from_raw(handle as *mut Shared) };
    let (controller, container) = {
        let mut f = frame.borrow_mut();
        f.webview = None;
        (f.controller.take(), f.container)
    };
    drop(frame);
    // SAFETY: the arm's own web view and window.
    unsafe {
        if let Some(controller) = controller {
            let _ = controller.Close();
        }
        if !container.is_invalid() {
            let _ = DestroyWindow(container);
        }
    }
}
