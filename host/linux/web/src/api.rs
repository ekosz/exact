//! The few functions of GLib, WPE WebKit and its WPEPlatform API this module
//! calls, declared by hand from their 2.54 headers and found at run time in
//! the system's `libWPEWebKit-2.0.so.1` (whose own dependencies bring GLib,
//! GObject, GIO and JavaScriptCore), so nothing here needs their headers or
//! libraries to build.
#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_void};

pub type gboolean = i32;
pub type GType = usize;
pub type Ptr = *mut c_void;

/// The library the module opens, by its SONAME.
pub const LIBRARY: &str = "libWPEWebKit-2.0.so.1";

/// The oldest WPE WebKit whose WPEPlatform API this module was written for.
pub const OLDEST: (u32, u32) = (2, 54);

/// `GError`.
#[repr(C)]
pub struct GError {
    pub domain: u32,
    pub code: i32,
    pub message: *mut c_char,
}

/// `GTypeInfo`.
#[repr(C)]
pub struct GTypeInfo {
    pub class_size: u16,
    pub base_init: Option<unsafe extern "C" fn(Ptr)>,
    pub base_finalize: Option<unsafe extern "C" fn(Ptr)>,
    pub class_init: Option<unsafe extern "C" fn(Ptr, Ptr)>,
    pub class_finalize: Option<unsafe extern "C" fn(Ptr, Ptr)>,
    pub class_data: *const c_void,
    pub instance_size: u16,
    pub n_preallocs: u16,
    pub instance_init: Option<unsafe extern "C" fn(Ptr, Ptr)>,
    pub value_table: *const c_void,
}

/// `GTypeQuery`.
#[repr(C)]
pub struct GTypeQuery {
    pub type_: GType,
    pub type_name: *const c_char,
    pub class_size: u32,
    pub instance_size: u32,
}

/// `WPERectangle`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct WPERectangle {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// `WebKitColor`.
#[repr(C)]
pub struct WebKitColor {
    pub red: f64,
    pub green: f64,
    pub blue: f64,
    pub alpha: f64,
}

/// `sizeof (GObjectClass)`: seventeen words (its `GType`, ten pointers,
/// three `gsize`s and three padding pointers), 136 bytes on a 64-bit target.
pub const OBJECT_CLASS: usize = 17 * std::mem::size_of::<usize>();
/// The offsets of the slots this module fills, past the parent class, and
/// each class's size, from the 2.54 headers (`WPEDisplayClass`,
/// `WPEViewClass`, `WPEToplevelClass`); the module refuses a library whose
/// classes are of another size.
pub mod slots {
    const P: usize = std::mem::size_of::<usize>();
    pub const DISPLAY_CONNECT: usize = super::OBJECT_CLASS;
    pub const DISPLAY_CREATE_VIEW: usize = super::OBJECT_CLASS + P;
    pub const DISPLAY_CREATE_TOPLEVEL: usize = super::OBJECT_CLASS + 11 * P;
    pub const DISPLAY_CLASS: usize = super::OBJECT_CLASS + 13 * P + 32 * P;
    pub const VIEW_RENDER_BUFFER: usize = super::OBJECT_CLASS + P;
    pub const VIEW_SET_CURSOR_FROM_NAME: usize = super::OBJECT_CLASS + 4 * P;
    pub const VIEW_CLASS: usize = super::OBJECT_CLASS + 9 * P + 32 * P;
    pub const TOPLEVEL_RESIZE: usize = super::OBJECT_CLASS + 2 * P;
    pub const TOPLEVEL_CLASS: usize = super::OBJECT_CLASS + 7 * P + 32 * P;
}

pub const G_PRIORITY_DEFAULT: i32 = 0;
pub const WEBKIT_LOAD_STARTED: u32 = 0;
pub const WEBKIT_LOAD_COMMITTED: u32 = 2;
pub const WEBKIT_POLICY_DECISION_TYPE_NEW_WINDOW_ACTION: u32 = 1;
pub const WEBKIT_POLICY_DECISION_TYPE_RESPONSE: u32 = 2;
pub const WEBKIT_USER_CONTENT_INJECT_ALL_FRAMES: u32 = 0;
pub const WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_START: u32 = 0;
pub const WPE_TOPLEVEL_STATE_ACTIVE: u32 = 1 << 2;
pub const WPE_INPUT_SOURCE_MOUSE: u32 = 0;
pub const WPE_INPUT_SOURCE_KEYBOARD: u32 = 2;
pub const WPE_EVENT_KEYBOARD_KEY_DOWN: u32 = 7;
pub const WPE_EVENT_KEYBOARD_KEY_UP: u32 = 8;

macro_rules! api {
    ($($name:ident: $ty:ty;)*) => {
        /// The functions, found in the opened library.
        pub struct Api {
            $(pub $name: $ty,)*
            _library: libloading::Library,
        }

        impl Api {
            /// Opens [`LIBRARY`] and finds every function; `Err` names what
            /// is missing.
            pub fn open() -> Result<Self, String> {
                // SAFETY: the system's WebKit, whose initialisers are its own;
                // each symbol is read as the type its header declares.
                unsafe {
                    let library = libloading::Library::new(LIBRARY).map_err(|e| e.to_string())?;
                    $(let $name = *library
                        .get::<$ty>(concat!(stringify!($name), "\0").as_bytes())
                        .map_err(|_| format!("{} has no {}", LIBRARY, stringify!($name)))?;)*
                    Ok(Self { $($name,)* _library: library })
                }
            }
        }
    };
}

api! {
    g_free: unsafe extern "C" fn(Ptr);
    g_main_context_new: unsafe extern "C" fn() -> Ptr;
    g_main_context_push_thread_default: unsafe extern "C" fn(Ptr);
    g_main_context_invoke_full: unsafe extern "C" fn(Ptr, i32, unsafe extern "C" fn(Ptr) -> gboolean, Ptr, Option<unsafe extern "C" fn(Ptr)>);
    g_main_loop_new: unsafe extern "C" fn(Ptr, gboolean) -> Ptr;
    g_main_loop_run: unsafe extern "C" fn(Ptr);
    g_bytes_new: unsafe extern "C" fn(*const c_void, usize) -> Ptr;
    g_bytes_get_data: unsafe extern "C" fn(Ptr, *mut usize) -> *const u8;
    g_bytes_unref: unsafe extern "C" fn(Ptr);
    g_quark_from_static_string: unsafe extern "C" fn(*const c_char) -> u32;
    g_error_new_literal: unsafe extern "C" fn(u32, i32, *const c_char) -> *mut GError;
    g_error_free: unsafe extern "C" fn(*mut GError);
    g_memory_input_stream_new_from_bytes: unsafe extern "C" fn(Ptr) -> Ptr;
    g_object_new: unsafe extern "C" fn(GType, *const c_char, ...) -> Ptr;
    g_object_ref: unsafe extern "C" fn(Ptr) -> Ptr;
    g_object_unref: unsafe extern "C" fn(Ptr);
    g_object_set_data: unsafe extern "C" fn(Ptr, *const c_char, Ptr);
    g_object_get_data: unsafe extern "C" fn(Ptr, *const c_char) -> Ptr;
    g_signal_connect_data: unsafe extern "C" fn(Ptr, *const c_char, *const c_void, Ptr, Ptr, u32) -> u64;
    g_type_register_static: unsafe extern "C" fn(GType, *const c_char, *const GTypeInfo, u32) -> GType;
    g_type_query: unsafe extern "C" fn(GType, *mut GTypeQuery);
    g_type_check_instance_is_a: unsafe extern "C" fn(Ptr, GType) -> gboolean;
    jsc_value_to_string: unsafe extern "C" fn(Ptr) -> *mut c_char;
    webkit_get_major_version: unsafe extern "C" fn() -> u32;
    webkit_get_minor_version: unsafe extern "C" fn() -> u32;
    webkit_get_micro_version: unsafe extern "C" fn() -> u32;
    wpe_display_get_type: unsafe extern "C" fn() -> GType;
    wpe_view_get_type: unsafe extern "C" fn() -> GType;
    wpe_toplevel_get_type: unsafe extern "C" fn() -> GType;
    wpe_buffer_shm_get_type: unsafe extern "C" fn() -> GType;
    wpe_display_connect: unsafe extern "C" fn(Ptr, *mut *mut GError) -> gboolean;
    wpe_view_get_toplevel: unsafe extern "C" fn(Ptr) -> Ptr;
    wpe_view_resized: unsafe extern "C" fn(Ptr, i32, i32);
    wpe_view_map: unsafe extern "C" fn(Ptr);
    wpe_view_set_visible: unsafe extern "C" fn(Ptr, gboolean);
    wpe_view_focus_in: unsafe extern "C" fn(Ptr);
    wpe_view_focus_out: unsafe extern "C" fn(Ptr);
    wpe_view_buffer_rendered: unsafe extern "C" fn(Ptr, Ptr);
    wpe_view_buffer_released: unsafe extern "C" fn(Ptr, Ptr);
    wpe_view_event: unsafe extern "C" fn(Ptr, Ptr);
    wpe_toplevel_resize: unsafe extern "C" fn(Ptr, i32, i32) -> gboolean;
    wpe_toplevel_resized: unsafe extern "C" fn(Ptr, i32, i32);
    wpe_toplevel_foreach_view: unsafe extern "C" fn(Ptr, unsafe extern "C" fn(Ptr, Ptr, Ptr) -> gboolean, Ptr);
    wpe_toplevel_state_changed: unsafe extern "C" fn(Ptr, u32);
    wpe_toplevel_scale_changed: unsafe extern "C" fn(Ptr, f64);
    wpe_buffer_get_width: unsafe extern "C" fn(Ptr) -> i32;
    wpe_buffer_get_height: unsafe extern "C" fn(Ptr) -> i32;
    wpe_buffer_import_to_pixels: unsafe extern "C" fn(Ptr, *mut *mut GError) -> Ptr;
    wpe_buffer_shm_get_stride: unsafe extern "C" fn(Ptr) -> u32;
    wpe_event_pointer_button_new: unsafe extern "C" fn(u32, Ptr, u32, u32, u32, u32, f64, f64, u32) -> Ptr;
    wpe_event_pointer_move_new: unsafe extern "C" fn(u32, Ptr, u32, u32, u32, f64, f64, f64, f64) -> Ptr;
    wpe_event_scroll_new: unsafe extern "C" fn(Ptr, u32, u32, u32, f64, f64, gboolean, gboolean, f64, f64) -> Ptr;
    wpe_event_keyboard_new: unsafe extern "C" fn(u32, Ptr, u32, u32, u32, u32, u32) -> Ptr;
    wpe_event_unref: unsafe extern "C" fn(Ptr);
    webkit_web_view_get_type: unsafe extern "C" fn() -> GType;
    webkit_web_view_get_wpe_view: unsafe extern "C" fn(Ptr) -> Ptr;
    webkit_web_view_load_html: unsafe extern "C" fn(Ptr, *const c_char, *const c_char);
    webkit_web_view_evaluate_javascript: unsafe extern "C" fn(Ptr, *const c_char, isize, *const c_char, *const c_char, Ptr, Ptr, Ptr);
    webkit_web_view_stop_loading: unsafe extern "C" fn(Ptr);
    webkit_web_view_set_background_color: unsafe extern "C" fn(Ptr, *const WebKitColor);
    webkit_web_context_new: unsafe extern "C" fn() -> Ptr;
    webkit_web_context_register_uri_scheme: unsafe extern "C" fn(Ptr, *const c_char, unsafe extern "C" fn(Ptr, Ptr), Ptr, Ptr);
    webkit_web_context_get_security_manager: unsafe extern "C" fn(Ptr) -> Ptr;
    webkit_security_manager_register_uri_scheme_as_secure: unsafe extern "C" fn(Ptr, *const c_char);
    webkit_security_manager_register_uri_scheme_as_cors_enabled: unsafe extern "C" fn(Ptr, *const c_char);
    webkit_network_session_new: unsafe extern "C" fn(*const c_char, *const c_char) -> Ptr;
    webkit_network_session_new_ephemeral: unsafe extern "C" fn() -> Ptr;
    webkit_settings_new: unsafe extern "C" fn() -> Ptr;
    webkit_settings_set_enable_page_cache: unsafe extern "C" fn(Ptr, gboolean);
    webkit_settings_set_enable_developer_extras: unsafe extern "C" fn(Ptr, gboolean);
    webkit_user_content_manager_new: unsafe extern "C" fn() -> Ptr;
    webkit_user_content_manager_register_script_message_handler: unsafe extern "C" fn(Ptr, *const c_char, *const c_char) -> gboolean;
    webkit_user_content_manager_add_script: unsafe extern "C" fn(Ptr, Ptr);
    webkit_user_script_new_for_world: unsafe extern "C" fn(*const c_char, u32, u32, *const c_char, *const *const c_char, *const *const c_char) -> Ptr;
    webkit_user_script_unref: unsafe extern "C" fn(Ptr);
    webkit_uri_scheme_request_get_uri: unsafe extern "C" fn(Ptr) -> *const c_char;
    webkit_uri_scheme_request_get_web_view: unsafe extern "C" fn(Ptr) -> Ptr;
    webkit_uri_scheme_request_finish: unsafe extern "C" fn(Ptr, Ptr, i64, *const c_char);
    webkit_uri_scheme_request_finish_error: unsafe extern "C" fn(Ptr, *mut GError);
    webkit_policy_decision_ignore: unsafe extern "C" fn(Ptr);
    webkit_navigation_policy_decision_get_navigation_action: unsafe extern "C" fn(Ptr) -> Ptr;
    webkit_navigation_action_get_request: unsafe extern "C" fn(Ptr) -> Ptr;
    webkit_uri_request_get_uri: unsafe extern "C" fn(Ptr) -> *const c_char;
    webkit_response_policy_decision_is_mime_type_supported: unsafe extern "C" fn(Ptr) -> gboolean;
    webkit_permission_request_deny: unsafe extern "C" fn(Ptr);
}

/// A NUL-terminated copy of `text`, cut at its first NUL.
pub fn c(text: &str) -> std::ffi::CString {
    let end = text.find('\0').unwrap_or(text.len());
    std::ffi::CString::new(&text[..end]).unwrap_or_default()
}

/// The text at `p`, or empty for null.
///
/// # Safety
/// `p` is null or a NUL-terminated string.
pub unsafe fn text(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: the caller's.
    unsafe { std::ffi::CStr::from_ptr(p) }
        .to_string_lossy()
        .into_owned()
}
