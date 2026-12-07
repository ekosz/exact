//! A web engine the presenter drives itself, for a host that draws each
//! frame's pixels in its own paint: Linux, whose engine is the system's WPE
//! WebKit in `host/linux/web` (`libexact_web.so`), opened beside the
//! executable the first time the tree has a frame (@ref LLP 1020 D3), as the
//! GPU module is. [`Engine`] is what crosses; [`system`] opens the module
//! behind its C ABI, and a test gives the presenter one of its own.
//!
//! The presenter's side (`presenter/web_host.rs`) follows the tree, places
//! each frame, applies what the engine tells, delivers the app's posts and
//! the person's input, and takes each new picture for the paint.

use std::path::Path;
use std::sync::Arc;
use tiny_skia::Pixmap;

/// What an engine tells, by kind, as `host/linux/web/src/lib.rs` numbers it.
pub mod told {
    /// The guest's document loaded.
    pub const LOAD: u32 = 0;
    /// The guest posted the text.
    pub const MESSAGE: u32 = 1;
    /// The guest replaced its document and its channel closed.
    pub const CLOSE: u32 = 8;
    /// The person moved the focus out of the frame: `next` or `previous`.
    pub const GIVE_FOCUS: u32 = 11;
    /// The frame's `src` was refused, for the text's reason.
    pub const ERROR: u32 = 12;
    /// A new picture of the frame waits for [`super::Engine::take`].
    pub const FRAME: u32 = 13;
    /// The guest asked for the CSS cursor the text names.
    pub const CURSOR: u32 = 14;
    /// The engine started.
    pub const ENGINE_READY: u32 = 20;
    /// The engine did not start, or stopped, for the text's reason.
    pub const ENGINE_FAILED: u32 = 21;
    /// A line for the app's journal.
    pub const LOG: u32 = 22;
}

/// `flags` for [`Engine::open`]: frames keep no data across launches.
pub const PRIVATE: u32 = 1;
/// `flags`: a development build, whose frames may be inspected.
pub const DEVELOPMENT: u32 = 2;

/// Frame `id` (0: the engine itself) told `kind` with `text`, from its
/// document numbered `document` (0: of the frame, not a document).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Told {
    /// The frame.
    pub id: u32,
    /// The document's number, as [`Engine::show`] gave it.
    pub document: u32,
    /// One of [`told`]'s kinds.
    pub kind: u32,
    /// What it said.
    pub text: String,
}

/// Where an engine tells, from any thread.
pub type Tell = Arc<dyn Fn(Told) + Send + Sync>;

/// `Input::Pointer`'s kinds, as WPE numbers them.
pub mod pointer {
    /// A button went down.
    pub const DOWN: u32 = 1;
    /// A button went up.
    pub const UP: u32 = 2;
    /// The pointer moved.
    pub const MOVE: u32 = 3;
    /// The pointer came into the frame.
    pub const ENTER: u32 = 4;
    /// The pointer left the frame.
    pub const LEAVE: u32 = 5;
}

/// `modifiers` bits, as WPE's `WPEModifiers` has them.
pub mod modifiers {
    /// Control.
    pub const CONTROL: u32 = 1;
    /// Shift.
    pub const SHIFT: u32 = 2;
    /// Alt.
    pub const ALT: u32 = 4;
    /// Meta.
    pub const META: u32 = 8;
    /// The primary button is down.
    pub const BUTTON1: u32 = 1 << 8;
}

/// The person's input to a frame, at CSS pixels in its content box.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    /// A pointer event of [`pointer`]'s `kind`; `button` 1 is the primary,
    /// 2 the middle, 3 the secondary.
    Pointer {
        /// What happened.
        kind: u32,
        /// Where.
        x: f64,
        /// Where.
        y: f64,
        /// Which button.
        button: u32,
        /// How many presses in a row, for a press.
        clicks: u32,
        /// [`modifiers`]' bits.
        modifiers: u32,
    },
    /// A wheel, in CSS pixels, a positive `dy` scrolling down.
    Scroll {
        /// Where.
        x: f64,
        /// Where.
        y: f64,
        /// Across.
        dx: f64,
        /// Down.
        dy: f64,
        /// [`modifiers`]' bits.
        modifiers: u32,
    },
    /// A key, by the DOM's `code` and `key`.
    Key {
        /// Pressed (`true`) or released.
        down: bool,
        /// `KeyboardEvent.code`.
        code: String,
        /// `KeyboardEvent.key`.
        key: String,
        /// [`modifiers`]' bits.
        modifiers: u32,
    },
    /// The frame takes the keyboard (`true`) or gives it back.
    Focus(bool),
}

/// What [`Engine::take`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Taken {
    /// No picture came since the last take.
    Nothing,
    /// It copied this part, `[x, y, width, height]`.
    Copied([i32; 4]),
    /// The picture is of this size; nothing was copied.
    Size(u32, u32),
}

/// A web engine, as the presenter drives it. Every call returns at once;
/// what the engine says comes through the [`Tell`] given at open.
pub trait Engine {
    /// Starts the engine: its data under `data`, the app's pages read from
    /// `assets`, with [`PRIVATE`] and [`DEVELOPMENT`] in `flags`.
    fn open(&mut self, data: &Path, assets: &Path, flags: u32, tell: Tell);
    /// A frame, hidden until placed.
    fn create(&mut self, id: u32);
    /// What frame `id` shows, as document `document`.
    fn show(&mut self, id: u32, src: &str, sandbox: Option<&str>, document: u32);
    /// The frame's content box, `size` in device pixels at `scale`; hidden
    /// unless `shown`.
    fn place(&mut self, id: u32, size: [i32; 2], scale: f32, shown: bool);
    /// Whether the window can be seen.
    fn seen(&mut self, seen: bool);
    /// The app's post.
    fn post(&mut self, id: u32, text: &str);
    /// The person's input.
    fn input(&mut self, id: u32, input: &Input);
    /// The frame's newest picture into `into` (premultiplied RGBA), all of
    /// it if `whole`.
    fn take(&mut self, id: u32, into: &mut Pixmap, whole: bool) -> Taken;
    /// Closes frame `id`.
    fn destroy(&mut self, id: u32);
}

/// Makes the engine, at the first frame.
pub type Loader = Box<dyn FnOnce() -> Result<Box<dyn Engine>, String>>;

/// The system's engine: the module beside the executable, its ABI checked.
#[cfg(target_os = "linux")]
pub fn system() -> Result<Box<dyn Engine>, String> {
    module::Module::load().map(|m| Box::new(m) as Box<dyn Engine>)
}

/// Linux shows a frame in the system's engine, which the presenter drives
/// and draws itself, on every display and headless: its pages under the
/// app's assets, private under the agent, inspectable in development.
#[cfg(target_os = "linux")]
pub(crate) fn serve<D: exact_runner::DataSource>(
    p: &mut crate::Presenter<D>,
    config: &crate::app::Config,
) {
    p.serve_web_engine(
        Box::new(system),
        config.assets.clone(),
        config.agent,
        !exact_runner::delivery::production(&config.compat),
    );
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
mod module {
    use super::{Input, Taken, Tell, Told};
    use libloading::Library;
    use std::ffi::c_void;
    use std::os::unix::ffi::OsStrExt;

    /// The module's ABI version, as `host/linux/web/src/lib.rs` defines it.
    const ABI: u32 = 1;
    /// The module's file, beside the executable.
    const FILE: &str = "libexact_web.so";

    type EventFn = unsafe extern "C" fn(*mut c_void, u32, u32, u32, *const u8, u32);
    type Text = (*const u8, u32);

    /// The module's entry points.
    pub(super) struct Module {
        open:
            unsafe extern "C" fn(*const u8, u32, *const u8, u32, u32, *mut c_void, EventFn) -> u32,
        create: unsafe extern "C" fn(u32),
        #[allow(clippy::type_complexity)]
        show: unsafe extern "C" fn(u32, *const u8, u32, u32, *const u8, u32, u32, u32),
        place: unsafe extern "C" fn(u32, i32, i32, f64, u32),
        seen: unsafe extern "C" fn(u32),
        post: unsafe extern "C" fn(u32, *const u8, u32),
        pointer: unsafe extern "C" fn(u32, u32, f64, f64, u32, u32, u32),
        scroll: unsafe extern "C" fn(u32, f64, f64, f64, f64, u32),
        key: unsafe extern "C" fn(u32, u32, *const u8, u32, *const u8, u32, u32),
        focus: unsafe extern "C" fn(u32, u32),
        take: unsafe extern "C" fn(u32, *mut u8, u32, u32, u32, u32, *mut i32) -> u32,
        destroy: unsafe extern "C" fn(u32),
    }

    impl Module {
        /// Opens the module beside the executable and checks its ABI.
        pub(super) fn load() -> Result<Self, String> {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let path = exe.with_file_name(FILE);
            // SAFETY: the app's own module, its ABI checked before any other call.
            let library = unsafe { Library::new(&path) }
                .map_err(|e| format!("{} did not load ({e})", path.display()))?;
            // Never unloaded: its thread runs WebKit's main loop, and the
            // types it registers live in GObject's, for the rest of the
            // process. Dropping the engine closes its frames, not the module.
            let library: &'static Library = Box::leak(Box::new(library));
            let missing = |name: &str| format!("{} has no {name}", path.display());
            macro_rules! entry {
                ($name:literal) => {
                    // SAFETY: the symbol has the type `host/linux/web` gives
                    // it, under the ABI checked first.
                    *unsafe { library.get(concat!($name, "\0").as_bytes()) }
                        .map_err(|_| missing($name))?
                };
            }
            let abi: unsafe extern "C" fn() -> u32 = entry!("exact_web_abi");
            // SAFETY: the module's own answer.
            let version = unsafe { abi() };
            if version != ABI {
                return Err(format!("{} has ABI {version}, not {ABI}", path.display()));
            }
            Ok(Self {
                open: entry!("exact_web_open"),
                create: entry!("exact_web_create"),
                show: entry!("exact_web_show"),
                place: entry!("exact_web_place"),
                seen: entry!("exact_web_seen"),
                post: entry!("exact_web_post_message"),
                pointer: entry!("exact_web_pointer"),
                scroll: entry!("exact_web_scroll"),
                key: entry!("exact_web_key"),
                focus: entry!("exact_web_focus"),
                take: entry!("exact_web_take_frame"),
                destroy: entry!("exact_web_destroy"),
            })
        }
    }

    fn text(s: &str) -> Text {
        (s.as_ptr(), s.len() as u32)
    }

    /// What the module tells, from its thread, to the [`Tell`] the open leaked.
    unsafe extern "C" fn told(
        context: *mut c_void,
        id: u32,
        document: u32,
        kind: u32,
        bytes: *const u8,
        length: u32,
    ) {
        // SAFETY: the tell `open` leaked for the module, and the module's bytes.
        let (tell, text) = unsafe {
            let text = if bytes.is_null() {
                &[][..]
            } else {
                std::slice::from_raw_parts(bytes, length as usize)
            };
            (
                &*(context as *const Tell),
                String::from_utf8_lossy(text).into_owned(),
            )
        };
        tell(Told {
            id,
            document,
            kind,
            text,
        });
    }

    impl super::Engine for Module {
        fn open(
            &mut self,
            data: &std::path::Path,
            assets: &std::path::Path,
            flags: u32,
            tell: Tell,
        ) {
            // The module calls it while the process lives.
            let tell: &'static Tell = Box::leak(Box::new(tell));
            let (data, assets) = (data.as_os_str().as_bytes(), assets.as_os_str().as_bytes());
            // SAFETY: bytes the module copies, and a callback it may call from any thread.
            unsafe {
                (self.open)(
                    data.as_ptr(),
                    data.len() as u32,
                    assets.as_ptr(),
                    assets.len() as u32,
                    flags,
                    tell as *const Tell as *mut c_void,
                    told,
                )
            };
        }
        fn create(&mut self, id: u32) {
            // SAFETY: the module's entry point.
            unsafe { (self.create)(id) }
        }
        fn show(&mut self, id: u32, src: &str, sandbox: Option<&str>, document: u32) {
            let ((s, sl), (b, bl)) = (text(src), text(sandbox.unwrap_or_default()));
            // SAFETY: bytes the module copies.
            unsafe { (self.show)(id, s, sl, 1, b, bl, u32::from(sandbox.is_some()), document) }
        }
        fn place(&mut self, id: u32, [width, height]: [i32; 2], scale: f32, shown: bool) {
            // SAFETY: the module's entry point.
            unsafe { (self.place)(id, width, height, f64::from(scale), u32::from(shown)) }
        }
        fn seen(&mut self, seen: bool) {
            // SAFETY: the module's entry point.
            unsafe { (self.seen)(u32::from(seen)) }
        }
        fn post(&mut self, id: u32, message: &str) {
            let (p, l) = text(message);
            // SAFETY: bytes the module copies.
            unsafe { (self.post)(id, p, l) }
        }
        fn input(&mut self, id: u32, input: &Input) {
            // SAFETY: the module's entry points, with bytes it copies.
            unsafe {
                match input {
                    Input::Pointer {
                        kind,
                        x,
                        y,
                        button,
                        clicks,
                        modifiers,
                    } => (self.pointer)(id, *kind, *x, *y, *button, *clicks, *modifiers),
                    Input::Scroll {
                        x,
                        y,
                        dx,
                        dy,
                        modifiers,
                    } => (self.scroll)(id, *x, *y, *dx, *dy, *modifiers),
                    Input::Key {
                        down,
                        code,
                        key,
                        modifiers,
                    } => {
                        let ((c, cl), (k, kl)) = (text(code), text(key));
                        (self.key)(id, u32::from(*down), c, cl, k, kl, *modifiers)
                    }
                    Input::Focus(focused) => (self.focus)(id, u32::from(*focused)),
                }
            }
        }
        fn take(&mut self, id: u32, into: &mut tiny_skia::Pixmap, whole: bool) -> Taken {
            let (width, height) = (into.width(), into.height());
            let mut rect = [0i32; 4];
            // SAFETY: the pixmap's rows, four bytes a pixel, and four i32s.
            let answer = unsafe {
                (self.take)(
                    id,
                    into.data_mut().as_mut_ptr(),
                    width * 4,
                    width,
                    height,
                    u32::from(whole),
                    rect.as_mut_ptr(),
                )
            };
            match answer {
                1 => Taken::Copied(rect),
                2 => Taken::Size(rect[2].max(0) as u32, rect[3].max(0) as u32),
                _ => Taken::Nothing,
            }
        }
        fn destroy(&mut self, id: u32) {
            // SAFETY: the module's entry point.
            unsafe { (self.destroy)(id) }
        }
    }
}
