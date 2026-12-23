//! macOS: **New Window** in the Dock icon's menu (right click on the Dock
//! icon), as IntelliJ has. Each kernway window is its own process, so a new
//! window is a new copy of the app (`open -n`), started empty (the welcome
//! screen): see `app/windows.rs`.
//!
//! AppKit asks the app delegate for that menu (`applicationDockMenu:`);
//! winit's delegate has none, so kernway adds it — on `NSObject`, as
//! `macos_open` does, since the delegate's class only exists once eframe has
//! made its event loop. The menu item's action goes to the delegate too.

//!
//! Every window is a process of the same app, so the Dock names them all
//! alike and macOS lets no process change that label (tried: the Launch
//! Services display name, before and after the Dock knows the app). So the
//! icon itself says the project: a band in its colour with [`short_name`],
//! and its full name heads the icon's menu.

use objc2::encode::{Encode, Encoding};
use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::{class, msg_send, sel};
use std::sync::Mutex;

/// The open project, for the icon's menu.
static PROJECT: Mutex<Option<String>> = Mutex::new(None);

#[repr(C)]
#[derive(Clone, Copy)]
struct Point(f64, f64);
#[repr(C)]
#[derive(Clone, Copy)]
struct Size(f64, f64);
#[repr(C)]
#[derive(Clone, Copy)]
struct Rect(Point, Size);
unsafe impl Encode for Point {
    const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
}
unsafe impl Encode for Size {
    const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
}
unsafe impl Encode for Rect {
    const ENCODING: Encoding = Encoding::Struct("CGRect", &[Point::ENCODING, Size::ENCODING]);
}

/// A project's name as the icon has room for: up to 8 letters as it is
/// (`joy-pos`), a longer one by its words' first letters
/// (`kernway-studio-ultimate` → `KSU`), a single long word cut.
pub fn short_name(name: &str) -> String {
    if name.chars().count() <= 8 {
        return name.to_string();
    }
    let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    if words.len() < 2 {
        return name.chars().take(7).chain(['…']).collect();
    }
    words.iter().take(4).filter_map(|w| w.chars().next()).flat_map(char::to_uppercase).collect()
}

/// Show the project on this window's Dock icon (`None`: kernway's own icon).
/// On the main thread, when the project changes.
pub fn set_project(name: Option<&str>, color: [u8; 3]) {
    *PROJECT.lock().unwrap() = name.map(String::from);
    unsafe extern "C" {
        fn pthread_main_np() -> i32;
    }
    // AppKit draws on the main thread only (UI tests run the app on others).
    if unsafe { pthread_main_np() } == 0 {
        return;
    }
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        if app.is_null() {
            return;
        }
        let Some(name) = name else {
            let _: () = msg_send![app, setApplicationIconImage: std::ptr::null_mut::<AnyObject>()];
            return;
        };
        // The app's own icon each time, not the one drawn for the last project.
        let _: () = msg_send![app, setApplicationIconImage: std::ptr::null_mut::<AnyObject>()];
        let base: *mut AnyObject = msg_send![app, applicationIconImage];
        const S: f64 = 512.0;
        let whole = Rect(Point(0.0, 0.0), Size(S, S));
        let img: *mut AnyObject = msg_send![class!(NSImage), alloc];
        let img: *mut AnyObject = msg_send![img, initWithSize: Size(S, S)];
        let _: () = msg_send![img, lockFocus];
        let _: () = msg_send![base, drawInRect: whole];
        // The band: the icon's own width, over its lower part.
        let band = Rect(Point(50.0, 46.0), Size(S - 100.0, 172.0));
        let rgb = |c: u8| f64::from(c) / 255.0;
        let fill: *mut AnyObject = msg_send![class!(NSColor), colorWithSRGBRed: rgb(color[0]), green: rgb(color[1]), blue: rgb(color[2]), alpha: 1.0f64];
        let _: () = msg_send![fill, setFill];
        let path: *mut AnyObject = msg_send![class!(NSBezierPath), bezierPathWithRoundedRect: band, xRadius: 44.0f64, yRadius: 44.0f64];
        let _: () = msg_send![path, fill];
        let text = std::ffi::CString::new(short_name(name)).unwrap_or_default();
        let text = ns_string(&text);
        let white: *mut AnyObject = msg_send![class!(NSColor), whiteColor];
        let attrs = |size: f64| -> *mut AnyObject {
            let font: *mut AnyObject = msg_send![class!(NSFont), boldSystemFontOfSize: size];
            let d: *mut AnyObject = msg_send![class!(NSMutableDictionary), dictionary];
            let _: () = msg_send![d, setObject: font, forKey: ns_string(c"NSFont")];
            let _: () = msg_send![d, setObject: white, forKey: ns_string(c"NSColor")];
            d
        };
        // As large as fits the band.
        let mut size = 150.0;
        let mut a = attrs(size);
        let mut s: Size = msg_send![text, sizeWithAttributes: a];
        let room = band.1.0 - 30.0;
        if s.0 > room {
            size *= room / s.0;
            a = attrs(size);
            s = msg_send![text, sizeWithAttributes: a];
        }
        let at = Point(band.0.0 + (band.1.0 - s.0) / 2.0, band.0.1 + (band.1.1 - s.1) / 2.0);
        let _: () = msg_send![text, drawAtPoint: at, withAttributes: a];
        let _: () = msg_send![img, unlockFocus];
        let _: () = msg_send![app, setApplicationIconImage: img];
        let _: () = msg_send![img, release];
    }
}

unsafe fn ns_string(s: &std::ffi::CStr) -> *mut AnyObject {
    unsafe { msg_send![class!(NSString), stringWithUTF8String: s.as_ptr()] }
}

extern "C-unwind" fn dock_menu(this: *mut AnyObject, _sel: Sel, _app: *mut AnyObject) -> *mut AnyObject {
    unsafe {
        let menu: *mut AnyObject = msg_send![class!(NSMenu), new];
        // The project this window has open: a title, not a command.
        if let Some(name) = PROJECT.lock().unwrap().as_deref().and_then(|n| std::ffi::CString::new(n).ok()) {
            let item: *mut AnyObject = msg_send![class!(NSMenuItem), alloc];
            let item: *mut AnyObject = msg_send![item, initWithTitle: ns_string(&name), action: Option::<Sel>::None, keyEquivalent: ns_string(c"")];
            let _: () = msg_send![item, setEnabled: false];
            let _: () = msg_send![menu, addItem: item];
            let _: () = msg_send![item, release];
            let sep: *mut AnyObject = msg_send![class!(NSMenuItem), separatorItem];
            let _: () = msg_send![menu, addItem: sep];
        }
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

#[cfg(test)]
mod tests {
    /// Purpose: several projects open are told apart by their Dock icons.
    /// Input: the names of projects open at once on 2026-12-24. Expected:
    /// each its own short text, readable on an icon (8 characters at most).
    #[test]
    fn projects_open_together_have_different_short_names() {
        let names = ["kernway-lang", "kernway-studio-ultimate", "kernway-studio", "joy-pos", "wt6c", "wt7", "supercalifragilistic"];
        let short: Vec<String> = names.iter().map(|n| super::short_name(n)).collect();
        assert_eq!(short, ["KL", "KSU", "KS", "joy-pos", "wt6c", "wt7", "superca…"]);
        assert!(short.iter().all(|s| s.chars().count() <= 8));
    }
}
