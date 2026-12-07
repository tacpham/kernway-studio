//! macOS: **New Window** in the Dock icon's menu (right click on the Dock
//! icon), as IntelliJ has. Each kernway window is its own process, so a new
//! window is a new copy of the app (`open -n`), started empty (the welcome
//! screen): see `app/windows.rs`.
//!
//! AppKit asks the app delegate for that menu (`applicationDockMenu:`);
//! winit's delegate has none, so kernway adds it — on `NSObject`, as
//! `macos_open` does, since the delegate's class only exists once eframe has
//! made its event loop. The menu item's action goes to the delegate too.

use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::{class, msg_send, sel};

unsafe fn ns_string(s: &std::ffi::CStr) -> *mut AnyObject {
    unsafe { msg_send![class!(NSString), stringWithUTF8String: s.as_ptr()] }
}

extern "C-unwind" fn dock_menu(this: *mut AnyObject, _sel: Sel, _app: *mut AnyObject) -> *mut AnyObject {
    unsafe {
        let menu: *mut AnyObject = msg_send![class!(NSMenu), new];
        let item: *mut AnyObject = msg_send![class!(NSMenuItem), alloc];
        let item: *mut AnyObject = msg_send![item, initWithTitle: ns_string(c"New Window"), action: sel!(kernwayNewWindow:), keyEquivalent: ns_string(c"")];
        let _: () = msg_send![item, setTarget: this];
        let _: () = msg_send![menu, addItem: item];
        let _: () = msg_send![item, release];
        // AppKit keeps it while shown.
        let menu: *mut AnyObject = msg_send![menu, autorelease];
        menu
    }
}

extern "C-unwind" fn new_window(_this: *mut AnyObject, _sel: Sel, _sender: *mut AnyObject) {
    let _ = crate::app::start_window(None);
}

/// Add the Dock menu (call once from `main`, before eframe runs).
pub fn register() {
    unsafe {
        let cls = class!(NSObject) as *const AnyClass as *mut AnyClass;
        // id (@) self (@) _cmd (:) application (@).
        let imp: Imp = std::mem::transmute::<extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> *mut AnyObject, Imp>(dock_menu);
        objc2::ffi::class_addMethod(cls, sel!(applicationDockMenu:), imp, c"@@:@".as_ptr());
        let imp: Imp = std::mem::transmute::<extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject), Imp>(new_window);
        objc2::ffi::class_addMethod(cls, sel!(kernwayNewWindow:), imp, c"v@:@".as_ptr());
    }
}
