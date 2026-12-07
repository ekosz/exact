//! An `iframe` on Linux: the system's WPE WebKit in this module, which the
//! host opens beside its executable the first time a frame is committed
//! (@ref LLP 1020 D2/D3), as it opens the GPU module. An app without an
//! `iframe` never loads it.
//!
//! WebKit draws each frame through the WPEPlatform API into a display, a
//! view and a toplevel this module defines, so it connects to no window
//! system: with no DRM device named, every frame arrives as shared-memory
//! pixels, which the host copies and draws in the frame's box as part of
//! its own paint. That is one path for the Wayland window, KMS, VNC and a
//! headless run. Each frame shows a wrapper document ([`document`]) whose
//! inner `<iframe>` carries `src` and `sandbox`. The library and GLib are
//! opened at run time; where WPE WebKit 2.54 or later is missing, the
//! engine says why and no frame shows.
//!
//! WebKit's objects live on one thread this module starts, which runs their
//! GLib main context. Every entry point may be called from the host's
//! thread: it queues its work for that thread and returns at once, except
//! [`exact_web_take_frame`], which copies under a lock the engine thread
//! holds only to store a frame. What a frame tells reaches the host from
//! the engine thread.
//!
//! The C ABI, after [`exact_web_abi`] answers [`ABI`]:
//!
//! - `exact_web_open(folder, folder_len, assets, assets_len, flags, context,
//!   event)`, once: where WebKit keeps its data, the directory the app's
//!   pages are read from (both as the file system's bytes), and [`PRIVATE`]
//!   and [`DEVELOPMENT`] in `flags`. It answers 0, or 1 when it was opened
//!   before or its thread did not start; the engine starts on its thread,
//!   and its outcome arrives as [`ENGINE_READY`] or [`ENGINE_FAILED`].
//! - `exact_web_create(id)`: a frame, hidden until placed.
//!   `exact_web_destroy(id)` closes it.
//! - `exact_web_show(id, src, src_len, src_present, sandbox, sandbox_len,
//!   sandbox_present, document)`: what the frame shows; a new document is
//!   served when either changed, and `document` is the host's number for
//!   it, never 0.
//! - `exact_web_place(id, width, height, scale, shown)`: the frame's content
//!   box in device pixels, at `scale` device pixels to the CSS pixel;
//!   `shown` 0 hides it.
//! - `exact_web_seen(seen)`: whether the host's window can be seen; a frame
//!   is visible to its page only while it is shown and the window seen.
//! - `exact_web_post_message(id, bytes, len)`: the app's post.
//! - `exact_web_pointer(id, kind, x, y, button, clicks, modifiers)`,
//!   `exact_web_scroll(id, x, y, dx, dy, modifiers)`, `exact_web_key(id,
//!   down, code, code_len, key, key_len, modifiers)` and
//!   `exact_web_focus(id, focused)`: the person's input, at CSS pixels in
//!   the frame's content box; `kind` is [`POINTER_DOWN`] and its kin, a
//!   wheel's deltas are in CSS pixels with a positive `dy` scrolling down,
//!   a key is named by the DOM's `code` and `key`, and `modifiers` are
//!   WPE's (`WPEModifiers`).
//! - `exact_web_take_frame(id, pixels, stride, width, height, whole, rect)
//!   -> u32`: the frame's newest picture into the host's premultiplied RGBA
//!   `pixels`, `width` by `height` at `stride` bytes a row. It answers 0 when
//!   no picture came since the last call; 1 when it copied, with the part it
//!   copied (all of it if `whole`) in `rect` as `[x, y, width, height]`; 2
//!   when the picture is of another size, given in `rect`, and nothing was
//!   copied: the host makes pixels of that size and asks again with
//!   `whole`. Taking a picture tells WebKit it was shown, which paces the
//!   next.
//!
//! What a frame tells comes as `event(context, id, document, kind, bytes,
//! len)`, `id` 0 for the engine's own: the kinds are the constants below.
//! `document` is the number of the document the event came from, or 0 for
//! what concerns the frame rather than a document (the focus, a picture,
//! the cursor, the engine, most journal lines). [`LOAD`], [`MESSAGE`],
//! [`CLOSE`] and [`ERROR`] always carry it, so the host can drop one its
//! frame no longer shows, wherever it waited.
#![cfg_attr(target_os = "linux", allow(clippy::missing_safety_doc))]

pub mod document;
pub mod keys;
pub mod pixels;

#[cfg(target_os = "linux")]
mod api;
#[cfg(target_os = "linux")]
mod engine;
#[cfg(target_os = "linux")]
mod platform;

/// The ABI version [`exact_web_abi`] answers; the host refuses another.
pub const ABI: u32 = 1;
/// `flags`: frames keep no data across launches (the agent's runs).
pub const PRIVATE: u32 = 1;
/// `flags`: a development build, whose frames may be inspected.
pub const DEVELOPMENT: u32 = 2;

/// The guest's document loaded (an error page's included).
pub const LOAD: u32 = 0;
/// The guest posted the event's text.
pub const MESSAGE: u32 = 1;
/// The guest replaced its document and its channel closed.
pub const CLOSE: u32 = 8;
/// The person moved the focus out of the frame, Tab past its last element
/// (the text `next`) or Shift+Tab before its first (`previous`): the host
/// takes it and moves on in that direction.
pub const GIVE_FOCUS: u32 = 11;
/// The frame's `src` was refused, for the event's reason: the frame shows
/// why, and its `load` does not fire.
pub const ERROR: u32 = 12;
/// A new picture of the frame waits for [`exact_web_take_frame`].
pub const FRAME: u32 = 13;
/// The guest asked for the cursor the text names, a CSS cursor.
pub const CURSOR: u32 = 14;
/// The engine started.
pub const ENGINE_READY: u32 = 20;
/// The engine did not start, or stopped; the text says why.
pub const ENGINE_FAILED: u32 = 21;
/// A line for the app's journal.
pub const LOG: u32 = 22;

/// `exact_web_pointer`'s kinds, as WPE numbers them (`WPEEventType`).
pub const POINTER_DOWN: u32 = 1;
/// A button went up.
pub const POINTER_UP: u32 = 2;
/// The pointer moved.
pub const POINTER_MOVE: u32 = 3;
/// The pointer came into the frame.
pub const POINTER_ENTER: u32 = 4;
/// The pointer left the frame.
pub const POINTER_LEAVE: u32 = 5;

/// [`ABI`]: the host checks it before any other call.
#[no_mangle]
pub extern "C" fn exact_web_abi() -> u32 {
    ABI
}
