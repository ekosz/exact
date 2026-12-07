//! The display, view and toplevel this module gives WebKit (WPEPlatform's
//! `WPEDisplay`, `WPEView` and `WPEToplevel`), as GObject types registered
//! at run time. The display names no DRM device and no EGL display, so
//! WebKit renders into shared memory and hands each frame to the view's
//! `render_buffer`; the toplevel takes the size the host gives it. See
//! <https://webkitgtk.org/reference/wpe-platform-2.0/stable/> for the
//! classes.
use crate::api::{self, gboolean, slots, GType, GTypeInfo, GTypeQuery, Ptr, WPERectangle};
use std::ffi::{c_char, c_void};
use std::sync::OnceLock;

/// The registered types.
#[derive(Clone, Copy)]
pub struct Types {
    pub display: GType,
    pub view: GType,
    pub toplevel: GType,
}

static TYPES: OnceLock<Types> = OnceLock::new();

/// What the view tells the engine: a frame's picture and the cursor its
/// guest asked for.
pub struct Sink {
    pub rendered: fn(view: Ptr, buffer: Ptr, damage: &[WPERectangle]),
    pub cursor: fn(view: Ptr, name: String),
}

static SINK: OnceLock<Sink> = OnceLock::new();

fn api() -> &'static api::Api {
    crate::engine::api()
}

/// Registers the three types once, after checking that the library's
/// classes are the size this module's slots were taken from.
pub fn register(api: &api::Api, sink: Sink) -> Result<Types, String> {
    if let Some(types) = TYPES.get() {
        return Ok(*types);
    }
    let _ = SINK.set(sink);
    // SAFETY: each `*_get_type` is the library's own, and each class_init
    // writes only slots inside the class size checked first.
    let types = unsafe {
        Types {
            display: subclass(
                api,
                (api.wpe_display_get_type)(),
                slots::DISPLAY_CLASS,
                c"ExactWebDisplay",
                display_class_init,
            )?,
            view: subclass(
                api,
                (api.wpe_view_get_type)(),
                slots::VIEW_CLASS,
                c"ExactWebView",
                view_class_init,
            )?,
            toplevel: subclass(
                api,
                (api.wpe_toplevel_get_type)(),
                slots::TOPLEVEL_CLASS,
                c"ExactWebToplevel",
                toplevel_class_init,
            )?,
        }
    };
    Ok(*TYPES.get_or_init(|| types))
}

/// # Safety
/// `parent` is a registered class type.
unsafe fn subclass(
    api: &api::Api,
    parent: GType,
    expected: usize,
    name: &std::ffi::CStr,
    class_init: unsafe extern "C" fn(Ptr, Ptr),
) -> Result<GType, String> {
    let mut query = GTypeQuery {
        type_: 0,
        type_name: std::ptr::null(),
        class_size: 0,
        instance_size: 0,
    };
    // SAFETY: the caller's; `query` is written by GObject.
    unsafe { (api.g_type_query)(parent, &mut query) };
    let parent_name = unsafe { api::text(query.type_name) };
    if query.class_size as usize != expected {
        return Err(format!(
            "its {parent_name} class is {} bytes, not the {expected} of WPE WebKit 2.54",
            query.class_size
        ));
    }
    let info = GTypeInfo {
        class_size: query.class_size as u16,
        base_init: None,
        base_finalize: None,
        class_init: Some(class_init),
        class_finalize: None,
        class_data: std::ptr::null(),
        instance_size: query.instance_size as u16,
        n_preallocs: 0,
        instance_init: None,
        value_table: std::ptr::null(),
    };
    // SAFETY: a new type of the parent's sizes, whose class_init fills its slots.
    let made = unsafe { (api.g_type_register_static)(parent, name.as_ptr(), &info, 0) };
    if made == 0 {
        return Err(format!(
            "{} could not be registered",
            name.to_string_lossy()
        ));
    }
    Ok(made)
}

/// # Safety
/// `class` is a class of at least `offset` plus a pointer's bytes.
unsafe fn fill(class: Ptr, offset: usize, function: *const c_void) {
    // SAFETY: the caller's.
    unsafe { *class.cast::<u8>().add(offset).cast::<*const c_void>() = function };
}

unsafe extern "C" fn display_class_init(class: Ptr, _: Ptr) {
    // SAFETY: a `WPEDisplayClass`, whose size `register` checked.
    unsafe {
        fill(
            class,
            slots::DISPLAY_CONNECT,
            display_connect as *const c_void,
        );
        fill(
            class,
            slots::DISPLAY_CREATE_VIEW,
            display_create_view as *const c_void,
        );
        fill(
            class,
            slots::DISPLAY_CREATE_TOPLEVEL,
            display_create_toplevel as *const c_void,
        );
    }
}

/// The display connects to nothing.
unsafe extern "C" fn display_connect(_: Ptr, _: Ptr) -> gboolean {
    1
}

unsafe extern "C" fn display_create_view(display: Ptr) -> Ptr {
    let Some(types) = TYPES.get() else {
        return std::ptr::null_mut();
    };
    // SAFETY: a type registered here, with the display as WPEView's property.
    unsafe {
        (api().g_object_new)(
            types.view,
            c"display".as_ptr(),
            display,
            std::ptr::null::<c_char>(),
        )
    }
}

unsafe extern "C" fn display_create_toplevel(display: Ptr, _max_views: u32) -> Ptr {
    let Some(types) = TYPES.get() else {
        return std::ptr::null_mut();
    };
    // SAFETY: as above, with WPEToplevel's property.
    unsafe {
        (api().g_object_new)(
            types.toplevel,
            c"display".as_ptr(),
            display,
            std::ptr::null::<c_char>(),
        )
    }
}

unsafe extern "C" fn view_class_init(class: Ptr, _: Ptr) {
    // SAFETY: a `WPEViewClass`, whose size `register` checked.
    unsafe {
        fill(
            class,
            slots::VIEW_RENDER_BUFFER,
            view_render_buffer as *const c_void,
        );
        fill(
            class,
            slots::VIEW_SET_CURSOR_FROM_NAME,
            view_set_cursor_from_name as *const c_void,
        );
    }
}

unsafe extern "C" fn view_render_buffer(
    view: Ptr,
    buffer: Ptr,
    damage: *const WPERectangle,
    n_damage: u32,
    _: Ptr,
) -> gboolean {
    let damage = if damage.is_null() || n_damage == 0 {
        &[][..]
    } else {
        // SAFETY: WebKit's `n_damage` rectangles.
        unsafe { std::slice::from_raw_parts(damage, n_damage as usize) }
    };
    if let Some(sink) = SINK.get() {
        (sink.rendered)(view, buffer, damage);
    }
    1
}

unsafe extern "C" fn view_set_cursor_from_name(view: Ptr, name: *const c_char) {
    if let Some(sink) = SINK.get() {
        // SAFETY: WebKit's NUL-terminated name.
        (sink.cursor)(view, unsafe { api::text(name) });
    }
}

unsafe extern "C" fn toplevel_class_init(class: Ptr, _: Ptr) {
    // SAFETY: a `WPEToplevelClass`, whose size `register` checked.
    unsafe {
        fill(
            class,
            slots::TOPLEVEL_RESIZE,
            toplevel_resize as *const c_void,
        )
    };
}

/// The toplevel takes any size it is given, and so do its views.
unsafe extern "C" fn toplevel_resize(toplevel: Ptr, width: i32, height: i32) -> gboolean {
    let api = api();
    let mut size = [width, height];
    // SAFETY: the toplevel WebKit asked to resize, and a size that outlives the walk.
    unsafe {
        (api.wpe_toplevel_resized)(toplevel, width, height);
        (api.wpe_toplevel_foreach_view)(toplevel, resize_view, size.as_mut_ptr().cast());
    }
    1
}

unsafe extern "C" fn resize_view(_: Ptr, view: Ptr, size: Ptr) -> gboolean {
    // SAFETY: the size `toplevel_resize` passed.
    let [width, height] = unsafe { *size.cast::<[i32; 2]>() };
    unsafe { (api().wpe_view_resized)(view, width, height) };
    0
}
