//! macOS: ask before the app quits, not only when its window closes.
//!
//! Clicking the red button closes the window → egui sees `close_requested`
//! and kernway can cancel it (to ask "Save quick session?"). But **Cmd+Q**, the
//! app menu's *Quit*, the Dock's *Quit* and logging out go another way: AppKit
//! calls `-[NSApplication terminate:]`, which quits the process without the
//! window ever hearing about it. The documented hook for that is the app
//! delegate's `applicationShouldTerminate:`; winit's delegate does not
//! implement it, so kernway adds it at runtime: while there is something to
//! ask about ([`set_guard`]) it answers *cancel* and raises [`take_request`]
//! for the UI, which then shows its dialog and closes the window itself once
//! the user has answered ([`allow`]).

use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::{class, msg_send, sel};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// Something unsaved would be lost: quitting must ask first.
static GUARD: AtomicBool = AtomicBool::new(false);
/// The user already answered: let `terminate:` through.
static ALLOW: AtomicBool = AtomicBool::new(false);
/// A quit was asked for and cancelled; the UI should ask the user.
static REQUESTED: AtomicBool = AtomicBool::new(false);
static CTX: OnceLock<eframe::egui::Context> = OnceLock::new();

const NS_TERMINATE_CANCEL: usize = 0;
const NS_TERMINATE_NOW: usize = 1;

extern "C-unwind" fn should_terminate(_this: *mut AnyObject, _sel: Sel, _app: *mut AnyObject) -> usize {
    if quit_requested() { NS_TERMINATE_NOW } else { NS_TERMINATE_CANCEL }
}

/// What AppKit's "should the app quit?" does: true = quit now; false =
/// cancelled, the UI asks first. Public so UI tests can play Cmd+Q / Dock ▸
/// Quit without AppKit.
pub fn quit_requested() -> bool {
    if ALLOW.load(Ordering::SeqCst) || !GUARD.load(Ordering::SeqCst) {
        return true;
    }
    REQUESTED.store(true, Ordering::SeqCst);
    if let Some(c) = CTX.get() {
        c.request_repaint();
    }
    false
}

/// Forget a previous "allow" (tests run several app instances in one process).
pub fn reset() {
    ALLOW.store(false, Ordering::SeqCst);
    REQUESTED.store(false, Ordering::SeqCst);
}

/// Add `applicationShouldTerminate:` to the app delegate (call once, after
/// the event loop exists — i.e. from the app's constructor).
pub fn install(ctx: &eframe::egui::Context) {
    let _ = CTX.set(ctx.clone());
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        if app.is_null() {
            return;
        }
        let delegate: *mut AnyObject = msg_send![app, delegate];
        if delegate.is_null() {
            return;
        }
        let cls = objc2::ffi::object_getClass(delegate) as *mut AnyClass;
        // Returns NSUInteger (Q), takes self (@), _cmd (:), sender (@).
        let imp: Imp = std::mem::transmute::<extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> usize, Imp>(should_terminate);
        objc2::ffi::class_addMethod(cls, sel!(applicationShouldTerminate:), imp, c"Q@:@".as_ptr());
    }
}

/// Whether quitting has to ask first (updated every frame).
pub fn set_guard(on: bool) {
    GUARD.store(on, Ordering::SeqCst);
}

/// The user answered: the next quit goes through.
pub fn allow() {
    ALLOW.store(true, Ordering::SeqCst);
}

/// A cancelled quit is waiting for the UI (cleared by reading it).
pub fn take_request() -> bool {
    REQUESTED.swap(false, Ordering::SeqCst)
}
