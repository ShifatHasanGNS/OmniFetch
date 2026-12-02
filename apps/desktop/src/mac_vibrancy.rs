use std::ffi::{CStr, c_char, c_void};

type Id = *mut c_void;
type Sel = *mut c_void;

#[link(name = "objc", kind = "dylib")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn sel_registerName(name: *const c_char) -> Sel;
    fn objc_msgSend();
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NSPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NSSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NSRect {
    origin: NSPoint,
    size: NSSize,
}

unsafe fn cls(name: &CStr) -> Id {
    unsafe { objc_getClass(name.as_ptr()) }
}

unsafe fn sel(name: &CStr) -> Sel {
    unsafe { sel_registerName(name.as_ptr()) }
}

unsafe fn msg0(obj: Id, s: Sel) -> Id {
    let f: unsafe extern "C" fn(Id, Sel) -> Id =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s) }
}

unsafe fn msg1_id(obj: Id, s: Sel, a1: Id) -> Id {
    let f: unsafe extern "C" fn(Id, Sel, Id) -> Id =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s, a1) }
}

unsafe fn msg1_usize(obj: Id, s: Sel, a1: usize) -> Id {
    let f: unsafe extern "C" fn(Id, Sel, usize) -> Id =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s, a1) }
}

unsafe fn msg1_isize(obj: Id, s: Sel, a1: isize) {
    let f: unsafe extern "C" fn(Id, Sel, isize) =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s, a1) }
}

unsafe fn msg_rect(obj: Id, s: Sel) -> NSRect {
    let f: unsafe extern "C" fn(Id, Sel) -> NSRect =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s) }
}

unsafe fn msg1_rect(obj: Id, s: Sel, r: NSRect) -> Id {
    let f: unsafe extern "C" fn(Id, Sel, NSRect) -> Id =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s, r) }
}

unsafe fn nsstring(text: &CStr) -> Id {
    unsafe {
        let str_cls = cls(c"NSString");
        let f: unsafe extern "C" fn(Id, Sel, *const c_char) -> Id =
            std::mem::transmute(objc_msgSend as *const ());
        f(str_cls, sel(c"stringWithUTF8String:"), text.as_ptr())
    }
}

/// Attaches a native `NSVisualEffectView` behind GPUI's content view
/// and syncs `DarkAqua` / `Aqua` appearance for macOS vibrancy blur.
pub fn apply_glossy_vibrancy(is_dark: bool) {
    unsafe {
        let app_cls = cls(c"NSApplication");
        let app = msg0(app_cls, sel(c"sharedApplication"));
        if app.is_null() {
            return;
        }
        let windows = msg0(app, sel(c"windows"));
        if windows.is_null() {
            return;
        }
        let count_f: unsafe extern "C" fn(Id, Sel) -> usize =
            std::mem::transmute(objc_msgSend as *const ());
        let count = count_f(windows, sel(c"count"));
        if count == 0 {
            return;
        }
        let window = msg1_usize(windows, sel(c"objectAtIndex:"), 0);
        if window.is_null() {
            return;
        }

        let app_name = if is_dark {
            nsstring(c"NSAppearanceNameDarkAqua")
        } else {
            nsstring(c"NSAppearanceNameAqua")
        };
        let appearance_cls = cls(c"NSAppearance");
        let appearance = msg1_id(appearance_cls, sel(c"appearanceNamed:"), app_name);
        if !appearance.is_null() {
            let _ = msg1_id(window, sel(c"setAppearance:"), appearance);
        }

        let content_view = msg0(window, sel(c"contentView"));
        if content_view.is_null() {
            return;
        }

        let subviews = msg0(content_view, sel(c"subviews"));
        let sub_count = count_f(subviews, sel(c"count"));
        let vev_cls = cls(c"NSVisualEffectView");
        let is_member_sel = sel(c"isMemberOfClass:");
        let is_member_f: unsafe extern "C" fn(Id, Sel, Id) -> bool =
            std::mem::transmute(objc_msgSend as *const ());
        for i in 0..sub_count {
            let sub = msg1_usize(subviews, sel(c"objectAtIndex:"), i);
            if !sub.is_null() && is_member_f(sub, is_member_sel, vev_cls) {
                return;
            }
        }

        let bounds = msg_rect(content_view, sel(c"bounds"));
        let blur_alloc = msg0(vev_cls, sel(c"alloc"));
        let blur_view = msg1_rect(blur_alloc, sel(c"initWithFrame:"), bounds);
        if blur_view.is_null() {
            return;
        }

        let _ = msg1_usize(blur_view, sel(c"setAutoresizingMask:"), 18);
        msg1_isize(blur_view, sel(c"setMaterial:"), 6);
        msg1_isize(blur_view, sel(c"setBlendingMode:"), 0);
        msg1_isize(blur_view, sel(c"setState:"), 1);

        let add_subview_f: unsafe extern "C" fn(Id, Sel, Id, isize, Id) =
            std::mem::transmute(objc_msgSend as *const ());
        add_subview_f(
            content_view,
            sel(c"addSubview:positioned:relativeTo:"),
            blur_view,
            -1,
            std::ptr::null_mut(),
        );
    }
}
