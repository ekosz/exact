//! An `iframe` on Windows: WebView2 in this DLL, which the host opens the
//! first time a frame is committed (@ref LLP 1020 D2/D3), as the Apple hosts
//! open their web arm. An app without an `iframe` never loads it.
//!
//! Each frame is a WebView2 controller in a child window of the app's
//! window, placed at the frame's content box and clipped to the part its
//! ancestors' clips leave visible. It shows a wrapper document
//! ([`document`]) whose inner `<iframe>` carries `src` and `sandbox`.
//!
//! The host calls everything on its window's thread, and WebView2 answers
//! there through that thread's message loop: nothing here waits.
//!
//! The C ABI, after [`exact_web_abi`] answers [`ABI`]:
//!
//! - `exact_web_open(folder, folder_len, assets, assets_len, flags,
//!   context, event) -> u32`, once: WebView2's user data folder and the
//!   directory the app's pages are read from, in UTF-16 code units as
//!   Windows spells paths (neither need be valid Unicode), and [`PRIVATE`] and
//!   [`DEVELOPMENT`] in `flags`. It starts the WebView2 environment and
//!   answers 0, or 1 when that cannot start; either way the outcome arrives
//!   as [`ENGINE_READY`] or [`ENGINE_FAILED`].
//! - `exact_web_create(id, parent) -> handle`: a frame under window `parent`,
//!   hidden until placed. `exact_web_destroy(handle)` closes it.
//! - `exact_web_set_sandbox(handle, bytes, len, present)` and then
//!   `exact_web_set_src(handle, bytes, len, present, document)`: what the
//!   frame shows; the second serves a new document when either changed, and
//!   `document` is the host's number for it, never 0.
//! - `exact_web_place(handle, x, y, width, height, vx, vy, vwidth, vheight,
//!   shown)`: its content box and the visible part of it in the parent's
//!   client area, in device pixels; `shown` 0 hides it.
//! - `exact_web_parent_moved(handle)`: the parent window moved on screen.
//! - `exact_web_post_message(handle, bytes, len)`: the app's post.
//!
//! What a frame tells comes as `event(context, id, document, kind, bytes,
//! len)`, `id` 0 for the engine's own: the kinds are the constants below.
//! `document` is the number of the document the event came from, given
//! with the `src` that document was served for, or 0 for what concerns the
//! web view rather than a document (the focus, the engine, most journal
//! lines). [`LOAD`], [`MESSAGE`], [`CLOSE`] and [`ERROR`] always carry it,
//! so the host can drop one its frame no longer shows, wherever it waited.
#![cfg_attr(windows, allow(clippy::missing_safety_doc))]

pub mod document;

#[cfg(windows)]
mod arm;

/// The ABI version [`exact_web_abi`] answers; the host refuses another.
pub const ABI: u32 = 2;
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
/// The web view took the keyboard focus.
pub const FOCUSED: u32 = 9;
/// The web view lost the keyboard focus.
pub const BLURRED: u32 = 10;
/// The person moved the focus out of the web view, Tab past its last
/// element (the text `next`) or Shift+Tab before its first (`previous`):
/// the host takes it and moves on in that direction.
pub const GIVE_FOCUS: u32 = 11;
/// The frame's `src` was refused, for the event's reason: the frame shows
/// why, and its `load` does not fire.
pub const ERROR: u32 = 12;
/// The WebView2 environment started.
pub const ENGINE_READY: u32 = 20;
/// The WebView2 environment did not start; the text says why.
pub const ENGINE_FAILED: u32 = 21;
/// A line for the app's journal.
pub const LOG: u32 = 22;

/// [`ABI`]: the host checks it before any other call.
#[no_mangle]
pub extern "C" fn exact_web_abi() -> u32 {
    ABI
}
