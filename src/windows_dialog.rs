//! Windows: a dialog stays above kernway's main window.
//!
//! The same problem as on macOS (src/macos_dialog.rs): a dialog is its own
//! top-level window, and a click on the main window would raise it over the
//! dialog. Win32's answer is an **owned window**: a window whose owner is the
//! main window is always above it, minimizes and is restored with it, and
//! goes behind other apps like it. egui / winit create the dialog without an
//! owner, so it is set here once the window exists, found by its title
//! among this process's windows.

use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GWLP_HWNDPARENT, GetWindowLongPtrW, GetWindowTextW, GetWindowThreadProcessId, SetWindowLongPtrW};

struct Search {
    pid: u32,
    title: String,
    dialog: HWND,
    main: HWND,
}

unsafe extern "system" fn each(h: HWND, l: LPARAM) -> i32 {
    // SAFETY: `l` is the `Search` passed to EnumWindows below, alive for the call.
    let s = unsafe { &mut *(l as *mut Search) };
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, &mut pid) };
    if pid != s.pid {
        return 1;
    }
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32) }.max(0) as usize;
    let t = String::from_utf16_lossy(&buf[..n]);
    if t == s.title {
        s.dialog = h;
    } else if s.main.is_null() && t.starts_with(crate::brand::name()) {
        s.main = h;
    }
    1 // go on
}

/// Make the window titled `dialog` owned by kernway's main window. True once
/// it is; false while either window does not exist yet (call again next frame).
pub fn keep_above_main(dialog: &str) -> bool {
    let mut s = Search { pid: unsafe { GetCurrentProcessId() }, title: dialog.to_string(), dialog: std::ptr::null_mut(), main: std::ptr::null_mut() };
    // SAFETY: `each` only reads windows of this process and writes into `s`.
    unsafe { EnumWindows(Some(each), &mut s as *mut Search as LPARAM) };
    if s.dialog.is_null() || s.main.is_null() {
        return false;
    }
    unsafe {
        if GetWindowLongPtrW(s.dialog, GWLP_HWNDPARENT) != s.main as isize {
            SetWindowLongPtrW(s.dialog, GWLP_HWNDPARENT, s.main as isize);
        }
    }
    true
}
