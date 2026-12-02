//! macOS: files and folders opened with kernway from Finder (Open With,
//! double-click when kernway is the default app, a drop on the Dock icon,
//! `open -a "kernway studio" file`).
//!
//! AppKit does not pass them as arguments: it calls the app delegate's
//! `application:openURLs:`. winit's delegate does not implement it, so kernway
//! adds it — before the event loop starts ([`register`], from `main`): a file
//! that *launches* kernway is delivered while AppKit finishes launching,
//! before the app's constructor runs. The method goes on `NSObject` (the
//! delegate's class only exists once eframe has made its event loop); only
//! the app delegate is ever sent this selector. The paths wait in a queue
//! that the UI takes each frame ([`take`]).

use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::{class, msg_send, sel};
#[allow(unused_imports)]
use objc2::runtime::AnyClass as _;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

static QUEUE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
static CTX: OnceLock<eframe::egui::Context> = OnceLock::new();

extern "C-unwind" fn open_urls(_this: *mut AnyObject, _sel: Sel, _app: *mut AnyObject, urls: *mut AnyObject) {
    if urls.is_null() {
        return;
    }
    let mut got = vec![];
    unsafe {
        let n: usize = msg_send![urls, count];
        for i in 0..n {
            let url: *mut AnyObject = msg_send![urls, objectAtIndex: i];
            if url.is_null() {
                continue;
            }
            let path: *mut AnyObject = msg_send![url, path];
            if path.is_null() {
                continue;
            }
            let utf8: *const std::ffi::c_char = msg_send![path, UTF8String];
            if !utf8.is_null() {
                got.push(PathBuf::from(std::ffi::CStr::from_ptr(utf8).to_string_lossy().into_owned()));
            }
        }
    }
    if let Ok(mut q) = QUEUE.lock() {
        q.extend(got);
    }
    if let Some(c) = CTX.get() {
        c.request_repaint();
    }
}

/// Answer `application:openURLs:` (call once from `main`, before eframe runs).
pub fn register() {
    unsafe {
        let cls = class!(NSObject) as *const AnyClass as *mut AnyClass;
        // void (v), self (@), _cmd (:), application (@), urls (@).
        let imp: Imp = std::mem::transmute::<extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject, *mut AnyObject), Imp>(open_urls);
        objc2::ffi::class_addMethod(cls, sel!(application:openURLs:), imp, c"v@:@@".as_ptr());
    }
}

/// The UI exists: wake it when files arrive (from the app's constructor).
pub fn install(ctx: &eframe::egui::Context) {
    let _ = CTX.set(ctx.clone());
    ctx.request_repaint();
}

/// The paths opened since the last call.
pub fn take() -> Vec<PathBuf> {
    QUEUE.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default()
}

/// Tests: as if Finder opened these.
pub fn push_for_test(paths: Vec<PathBuf>) {
    if let Ok(mut q) = QUEUE.lock() {
        q.extend(paths);
    }
}
