//! The change from one plan to another: a picture of the display covers it while the windows
//! move, and then fades away. The graphics card does the fading, so it costs almost nothing.

use crate::canvas::Canvas;
use crate::motion;
use crate::zones::Rect;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{sleep, spawn};
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

const CLASS: PCWSTR = w!("JetTabCurtain");
/// Time for the programs to draw themselves in their new size, still covered.
const HOLD: Duration = Duration::from_millis(110);
const FADE: Duration = Duration::from_millis(280);
/// If something gets stuck, the picture does not stay there.
const LONGEST: Duration = Duration::from_millis(900);

struct Curtain {
    hwnd: HWND,
    /// Only until the window has drawn it once: Windows keeps its own copy.
    picture: Option<Canvas>,
    ready: Arc<AtomicBool>,
}

thread_local! {
    static CURTAIN: RefCell<Option<Curtain>> = const { RefCell::new(None) };
}

pub fn register_class() {
    unsafe {
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: GetModuleHandleW(None).unwrap_or_default().into(),
            lpszClassName: CLASS,
            ..Default::default()
        });
    }
}

/// Covers that part of the desktop with a picture of itself. The mouse goes through it.
pub fn cover(area: Rect) {
    if !motion::allowed() {
        return;
    }
    // Taken before removing the last one, in case it is still fading.
    let picture = photo(area);
    let last = CURTAIN.with(|c| c.borrow_mut().take());
    let hwnd = picture.as_ref().and_then(|_| unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            CLASS,
            w!("JetTab: change"),
            WS_POPUP,
            area.left,
            area.top,
            area.width(),
            area.height(),
            HWND::default(),
            HMENU::default(),
            GetModuleHandleW(None).unwrap_or_default(),
            None,
        )
        .ok()
    });
    if let Some(hwnd) = hwnd {
        let ready = Arc::new(AtomicBool::new(false));
        let new = Curtain {
            hwnd,
            picture,
            ready: ready.clone(),
        };
        CURTAIN.with(|c| *c.borrow_mut() = Some(new));
        unsafe {
            // Invisible until it is drawn, so there is never a black flash.
            set_opacity(hwnd, 0.0);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = UpdateWindow(hwnd);
            set_opacity(hwnd, 1.0);
            let _ = DwmFlush();
        }
        CURTAIN.with(|c| {
            if let Some(c) = c.borrow_mut().as_mut() {
                c.picture = None;
            }
        });
        let window = hwnd.0 as isize;
        spawn(move || fade(HWND(window as *mut _), &ready));
    }
    if let Some(last) = last {
        let _ = unsafe { DestroyWindow(last.hwnd) };
    }
}

/// Everything is in its place: it can fade.
pub fn reveal() {
    CURTAIN.with(|c| {
        if let Some(c) = c.borrow().as_ref() {
            c.ready.store(true, Ordering::Relaxed);
        }
    });
}

fn photo(area: Rect) -> Option<Canvas> {
    let l = Canvas::new(area.width(), area.height())?;
    unsafe {
        let screen = GetDC(HWND::default());
        let (w, h) = (l.width, l.height);
        let r = BitBlt(l.hdc, 0, 0, w, h, screen, area.left, area.top, SRCCOPY);
        ReleaseDC(HWND::default(), screen);
        r.is_ok().then_some(l)
    }
}

fn set_opacity(h: HWND, opacity: f32) -> bool {
    let a = (opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
    unsafe { SetLayeredWindowAttributes(h, COLORREF(0), a, LWA_ALPHA).is_ok() }
}

/// How much of the picture is left at moment `t`, from 0 to 1. Starts and ends slowly.
fn left(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - t * t * (3.0 - 2.0 * t)
}

/// In its own thread: it stays smooth even if a program takes long to move.
fn fade(h: HWND, ready: &AtomicBool) {
    let start = Instant::now();
    while !ready.load(Ordering::Relaxed) && start.elapsed() < LONGEST {
        sleep(Duration::from_millis(8));
    }
    sleep(HOLD);
    let start = Instant::now();
    while start.elapsed() < FADE {
        let t = start.elapsed().as_secs_f32() / FADE.as_secs_f32();
        if !set_opacity(h, left(t)) {
            return; // another change took its place
        }
        // Once per frame of the screen.
        if unsafe { DwmFlush() }.is_err() {
            sleep(Duration::from_millis(15));
        }
    }
    let _ = unsafe { PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0)) };
}

unsafe extern "system" fn window_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            CURTAIN.with(|c| {
                let c = c.try_borrow().ok();
                let c = c.as_ref().and_then(|c| c.as_ref());
                if let Some(p) = c.and_then(|c| c.picture.as_ref()) {
                    p.copy_region(dc, Rect::new(0, 0, p.width, p.height));
                }
            });
            let _ = EndPaint(h, &ps);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_DESTROY => CURTAIN.with(|c| {
            if let Ok(mut c) = c.try_borrow_mut() {
                if c.as_ref().is_some_and(|c| c.hwnd == h) {
                    *c = None;
                }
            }
        }),
        _ => return DefWindowProcW(h, msg, w, l),
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fades_without_jumps() {
        assert_eq!((left(0.0), left(1.0), left(7.0)), (1.0, 0.0, 0.0));
        let all: Vec<f32> = (0..=17).map(|i| left(i as f32 / 17.0)).collect();
        assert!(all.windows(2).all(|p| p[0] > p[1] && p[0] - p[1] < 0.1));
    }
}
