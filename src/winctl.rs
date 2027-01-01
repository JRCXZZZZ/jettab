//! Everything done to the windows of other programs: recognizing and moving them.

use crate::monitors::{from_rect, text};
use crate::zones::Rect;
use std::ffi::c_void;
use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, BOOL, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Parts of Windows itself that look like windows but are not.
const SYSTEM_CLASSES: [&str; 9] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Windows.UI.Core.CoreWindow",
    "ForegroundStaging",
    "MultitaskingViewFrame",
    "XamlExplorerHostIslandWindow",
    "NotifyIconOverflowWindow",
];

pub fn class_name(h: HWND) -> String {
    let mut b = [0u16; 128];
    let n = unsafe { GetClassNameW(h, &mut b) };
    text(&b[..n.max(0) as usize])
}

/// Where the program that owns the window is. Empty if Windows will not say.
pub fn exe_path(h: HWND) -> String {
    let mut pid = 0;
    let mut b = [0u16; 1024];
    let mut n = b.len() as u32;
    unsafe {
        GetWindowThreadProcessId(h, Some(&mut pid));
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let r = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n);
        let _ = CloseHandle(p);
        if r.is_err() {
            return String::new();
        }
    }
    String::from_utf16_lossy(&b[..n as usize])
}

/// Id of a program that was installed as a package, such as those of the store.
pub fn package_id(h: HWND) -> Option<String> {
    let mut pid = 0;
    let mut b = [0u16; 256];
    let mut n = b.len() as u32;
    unsafe {
        GetWindowThreadProcessId(h, Some(&mut pid));
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let r = GetApplicationUserModelId(p, &mut n, PWSTR(b.as_mut_ptr()));
        let _ = CloseHandle(p);
        r.is_ok().then(|| text(&b))
    }
}

/// Name of the program, in lowercase: "notepad.exe".
pub fn exe_name(h: HWND) -> String {
    let path = exe_path(h);
    path.rsplit('\\').next().unwrap_or_default().to_lowercase()
}

pub fn title(h: HWND) -> String {
    let mut b = [0u16; 256];
    let n = unsafe { GetWindowTextW(h, &mut b) };
    text(&b[..n.max(0) as usize])
}

/// Hidden by Windows: on another virtual desktop, or a suspended app.
pub fn cloaked(h: HWND) -> bool {
    let mut v = 0u32;
    let r = unsafe { DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut v as *mut _ as *mut c_void, 4) };
    r.is_ok() && v != 0
}

/// Open on this desktop, even if minimized.
fn present(h: HWND) -> bool {
    unsafe { IsWindow(h).as_bool() && IsWindowVisible(h).as_bool() && !cloaked(h) }
}

fn minimized(h: HWND) -> bool {
    unsafe { IsIconic(h).as_bool() }
}

/// Visible right now.
pub fn active(h: HWND) -> bool {
    present(h) && !minimized(h)
}

fn styles(h: HWND) -> (WINDOW_STYLE, WINDOW_EX_STYLE) {
    unsafe {
        (
            WINDOW_STYLE(GetWindowLongPtrW(h, GWL_STYLE) as u32),
            WINDOW_EX_STYLE(GetWindowLongPtrW(h, GWL_EXSTYLE) as u32),
        )
    }
}

/// Is it a normal window, one that makes sense to put in a zone?
pub fn manageable(h: HWND, ignore: &[String]) -> bool {
    !minimized(h) && is_app(h, ignore)
}

fn is_app(h: HWND, ignore: &[String]) -> bool {
    let (e, x) = styles(h);
    let mut pid = 0;
    unsafe {
        if !present(h) || GetAncestor(h, GA_ROOT) != h {
            return false;
        }
        GetWindowThreadProcessId(h, Some(&mut pid));
        if pid == GetCurrentProcessId() {
            return false;
        }
    }
    if e.contains(WS_CHILD)
        || x.contains(WS_EX_NOACTIVATE)
        || (x.contains(WS_EX_TOOLWINDOW) && !x.contains(WS_EX_APPWINDOW))
        || !(e.contains(WS_CAPTION) || e.contains(WS_THICKFRAME))
        || SYSTEM_CLASSES.contains(&&*class_name(h))
    {
        return false;
    }
    let exe = exe_name(h);
    // For testing: with TAB_SOLO, the app does not touch any other program.
    if let Ok(only) = std::env::var("TAB_SOLO") {
        if !only.to_lowercase().split(';').any(|s| s == exe) {
            return false;
        }
    }
    !ignore.iter().any(|i| i.to_lowercase() == exe)
}

/// Stricter: it can also be placed automatically without being a nuisance. Leaves out
/// dialogs, floating videos and fixed-size windows.
pub fn arrangeable(h: HWND, ignore: &[String]) -> bool {
    !minimized(h) && opened(h, ignore)
}

/// The same, but counting minimized ones too: what the island offers.
pub fn opened(h: HWND, ignore: &[String]) -> bool {
    let (e, x) = styles(h);
    unsafe {
        e.contains(WS_THICKFRAME)
            && !x.contains(WS_EX_TOPMOST)
            && GetWindow(h, GW_OWNER).map_or(true, |d| d.is_invalid())
            && GetWindowTextLengthW(h) > 0
            && class_name(h) != "#32770"
            && is_app(h, ignore)
    }
}

unsafe extern "system" fn collect_handle(h: HWND, data: LPARAM) -> BOOL {
    // SAFETY: `data` points to the Vec of `all_windows`, alive during the enumeration.
    (*(data.0 as *mut Vec<HWND>)).push(h);
    true.into()
}

/// All main windows, from front to back.
pub fn all_windows() -> Vec<HWND> {
    let mut v: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect_handle), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

pub fn rect(h: HWND) -> Rect {
    let mut r = RECT::default();
    let _ = unsafe { GetWindowRect(h, &mut r) };
    from_rect(r)
}

/// The rectangle you really see. Windows 10 adds invisible borders around every
/// window, and without this there would be gaps between them.
pub fn visible_rect(h: HWND) -> Rect {
    let mut r = RECT::default();
    let size = std::mem::size_of::<RECT>() as u32;
    let p = &mut r as *mut _ as *mut c_void;
    match unsafe { DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, p, size) } {
        Ok(()) => from_rect(r),
        Err(_) => rect(h),
    }
}

/// Takes the window to `target`. Fails with programs running as administrator,
/// because Windows does not let a normal app move them.
pub fn move_to(h: HWND, target: Rect) -> bool {
    unsafe {
        if IsHungAppWindow(h).as_bool() {
            return false;
        }
        // Twice: a minimized window may come back maximized first.
        for _ in 0..2 {
            if IsZoomed(h).as_bool() || IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            }
        }
        // When moving to a monitor with another scale the window resizes itself,
        // so check the result and correct it.
        for _ in 0..3 {
            let (total, visible) = (rect(h), visible_rect(h));
            if visible == target {
                return true;
            }
            let margin = |v: i32| v.clamp(0, 64);
            let r = Rect::new(
                target.left - margin(visible.left - total.left),
                target.top - margin(visible.top - total.top),
                target.right + margin(total.right - visible.right),
                target.bottom + margin(total.bottom - visible.bottom),
            );
            let options = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
            if SetWindowPos(
                h,
                HWND::default(),
                r.left,
                r.top,
                r.width(),
                r.height(),
                options,
            )
            .is_err()
            {
                return false;
            }
        }
    }
    true
}

/// Without waiting for the program, which may be busy.
pub fn minimize(h: HWND) {
    let _ = unsafe { ShowWindowAsync(h, SW_SHOWMINNOACTIVE) };
}

/// The same as its X button: the program can still ask to save your work.
pub fn close(h: HWND) {
    let _ = unsafe { PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0)) };
}

/// Puts it in front of the others without taking the keyboard from the one in use.
pub fn bring_to_front(h: HWND) {
    let options = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
    let _ = unsafe { SetWindowPos(h, HWND_TOP, 0, 0, 0, 0, options) };
}
