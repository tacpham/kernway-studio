//! macOS: a dialog stays above kernway's main window.
//!
//! A dialog is its own OS window. Without more, clicking the main window
//! raises it over the dialog: the dialog disappears behind while the main
//! window is still dimmed and ignores clicks — the person is stuck. AppKit's
//! answer is a **child window** (`-[NSWindow addChildWindow:ordered:]`): it is
//! always ordered above its parent, moves with it, and still goes behind
//! other apps' windows like the parent does (unlike an "always on top"
//! window). egui / winit create the dialog's window without a parent, so it
//! is attached here once it exists, found by its title.

use objc2::runtime::AnyObject;
use objc2::{class, msg_send};
use std::ffi::CStr;

/// `NSWindowAbove`.
const ABOVE: isize = 1;

unsafe fn title_of(window: *mut AnyObject) -> String {
    let t: *mut AnyObject = unsafe { msg_send![window, title] };
    if t.is_null() {
        return String::new();
    }
    let s: *const std::ffi::c_char = unsafe { msg_send![t, UTF8String] };
    if s.is_null() { String::new() } else { unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned() }
}

/// Make the window titled `dialog` a child of kernway's main window (the
/// one whose title starts with the product's name, [`crate::brand::name`]). True once it is attached; false
/// while either window does not exist yet (call again next frame).
pub fn keep_above_main(dialog: &str) -> bool {
    // SAFETY: AppKit calls on the main thread (egui's UI runs there on macOS);
    // every object comes from NSApp's window list and is checked for null.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        if app.is_null() {
            return false;
        }
        let windows: *mut AnyObject = msg_send![app, windows];
        if windows.is_null() {
            return false;
        }
        let n: usize = msg_send![windows, count];
        let (mut child, mut main): (*mut AnyObject, *mut AnyObject) = (std::ptr::null_mut(), std::ptr::null_mut());
        for i in 0..n {
            let w: *mut AnyObject = msg_send![windows, objectAtIndex: i];
            let t = title_of(w);
            if t == dialog {
                child = w;
            } else if main.is_null() && t.starts_with(crate::brand::name()) {
                main = w;
            }
        }
        if child.is_null() || main.is_null() {
            return false;
        }
        let parent: *mut AnyObject = msg_send![child, parentWindow];
        if parent != main {
            let _: () = msg_send![main, addChildWindow: child, ordered: ABOVE];
        }
        true
    }
}
