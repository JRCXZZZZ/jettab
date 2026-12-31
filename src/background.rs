//! Reproduces your wallpaper as you see it, without the windows you have open.
//!
//! 1. Animated wallpapers (Wallpaper Engine, Lively…): they are windows hidden behind
//!    the desktop icons, so we take a capture of them.
//! 2. Normal Windows wallpaper: read the image and place it like Windows does.
//! 3. No image: the solid desktop color stays.

use crate::canvas::Canvas;
use crate::monitors::{from_rect, text, Monitor};
use crate::zones::Rect;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub fn paint(m: &Monitor, every: &[Monitor]) -> Option<Canvas> {
    let mut l = Canvas::new(m.total.width(), m.total.height())?;
    l.clear(0xFF00_0000);
    if !animated(m, &mut l) {
        // If the query fails it stays black: the editor is still usable.
        let _ = normal(m, every, &mut l);
    }
    l.make_opaque();
    Some(l)
}

fn class_name(h: HWND) -> String {
    let mut b = [0u16; 128];
    let n = unsafe { GetClassNameW(h, &mut b) };
    text(&b[..n.max(0) as usize])
}

unsafe extern "system" fn collect_handle(h: HWND, data: LPARAM) -> BOOL {
    // SAFETY: `data` points to the Vec of `background_windows`, alive during the enumeration.
    (*(data.0 as *mut Vec<HWND>)).push(h);
    true.into()
}

/// Windows that some program placed behind the desktop icons.
fn background_windows() -> Vec<(HWND, Rect)> {
    let mut top_level: Vec<HWND> = Vec::new();
    let mut backgrounds = Vec::new();
    unsafe {
        let _ = EnumWindows(
            Some(collect_handle),
            LPARAM(&mut top_level as *mut _ as isize),
        );
        for h in top_level {
            if !IsWindowVisible(h).as_bool() || !matches!(&*class_name(h), "WorkerW" | "Progman") {
                continue;
            }
            let mut children: Vec<HWND> = Vec::new();
            let _ = EnumChildWindows(
                h,
                Some(collect_handle),
                LPARAM(&mut children as *mut _ as isize),
            );
            for k in children {
                let direct = GetAncestor(k, GA_PARENT) == h;
                let c = class_name(k);
                if !direct
                    || !IsWindowVisible(k).as_bool()
                    || c == "SHELLDLL_DefView"
                    || c == "WorkerW"
                {
                    continue;
                }
                let mut r = RECT::default();
                if GetWindowRect(k, &mut r).is_ok() && !IsHungAppWindow(k).as_bool() {
                    backgrounds.push((k, from_rect(r)));
                }
            }
        }
    }
    backgrounds
}

fn animated(m: &Monitor, l: &mut Canvas) -> bool {
    let mut painted = false;
    for (h, r) in background_windows() {
        if r.intersection(&m.total).area() * 2 < m.total.area() {
            continue;
        }
        let Some(mut capture) = Canvas::new(r.width(), r.height()) else {
            continue;
        };
        capture.clear(0);
        // 2 = PW_RENDERFULLCONTENT: without it, DirectX wallpapers come out black.
        let good = unsafe { PrintWindow(h, capture.hdc, PRINT_WINDOW_FLAGS(2)).as_bool() };
        if good && !capture.all_black() {
            capture.copy_to(l.hdc, r.left - m.total.left, r.top - m.total.top);
            painted = true;
        }
    }
    painted
}

fn normal(m: &Monitor, every: &[Monitor], l: &mut Canvas) -> windows::core::Result<()> {
    unsafe {
        let d: IDesktopWallpaper = CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL)?;
        let c = d.GetBackgroundColor()?.0; // comes as 0x00BBGGRR
        l.clear(0xFF00_0000 | (c & 0xFF) << 16 | (c & 0xFF00) | (c >> 16) & 0xFF);
        let mode = d.GetPosition()?;
        for i in 0..d.GetMonitorDevicePathCount()? {
            let id = d.GetMonitorDevicePathAt(i)?;
            // Unplugged monitors stay in the list and fail here.
            let its = d.GetMonitorRECT(PCWSTR(id.0)).map(from_rect);
            if its.is_ok_and(|r| r == m.total) {
                if let Ok(path) = d.GetWallpaper(PCWSTR(id.0)) {
                    let file = path.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(path.0 as *const _));
                    if !file.is_empty() {
                        l.file(&file, |w, h| place_image(mode, (w, h), m.total, every));
                    }
                }
            }
            CoTaskMemFree(Some(id.0 as *const _));
        }
        Ok(())
    }
}

/// Where the image goes for the mode chosen in Windows, relative to this monitor.
fn place_image(
    mode: DESKTOP_WALLPAPER_POSITION,
    (w, h): (i32, i32),
    total: Rect,
    every: &[Monitor],
) -> Vec<Rect> {
    let own = Rect::new(0, 0, total.width(), total.height());
    let center_in = |frame: Rect, w: i32, h: i32| {
        let x = frame.left + (frame.width() - w) / 2;
        let y = frame.top + (frame.height() - h) / 2;
        Rect::new(x, y, x + w, y + h)
    };
    let scale_to = |frame: Rect, cover: bool| {
        let ex = f64::from(frame.width()) / f64::from(w);
        let ey = f64::from(frame.height()) / f64::from(h);
        let e = if cover { ex.max(ey) } else { ex.min(ey) };
        center_in(
            frame,
            (f64::from(w) * e).round() as i32,
            (f64::from(h) * e).round() as i32,
        )
    };
    match mode {
        DWPOS_CENTER => vec![center_in(own, w, h)],
        DWPOS_STRETCH => vec![own],
        DWPOS_FIT => vec![scale_to(own, false)],
        DWPOS_TILE => (0..=own.height() / h)
            .flat_map(|f| (0..=own.width() / w).map(move |c| (c * w, f * h)))
            .map(|(x, y)| Rect::new(x, y, x + w, y + h))
            .collect(),
        DWPOS_SPAN => {
            let mut u = total;
            for m in every {
                u = Rect::new(
                    u.left.min(m.total.left),
                    u.top.min(m.total.top),
                    u.right.max(m.total.right),
                    u.bottom.max(m.total.bottom),
                );
            }
            vec![scale_to(u.shift_by(-total.left, -total.top), true)]
        }
        _ => vec![scale_to(own, true)],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_wallpaper_modes() {
        let t = Rect::new(0, 0, 200, 100);
        let u = |m, size| place_image(m, size, t, &[])[0];
        assert_eq!(u(DWPOS_FILL, (100, 100)), Rect::new(0, -50, 200, 150));
        assert_eq!(u(DWPOS_FIT, (100, 100)), Rect::new(50, 0, 150, 100));
        assert_eq!(u(DWPOS_CENTER, (50, 50)), Rect::new(75, 25, 125, 75));
        assert_eq!(u(DWPOS_STRETCH, (9, 9)), t);
        assert_eq!(place_image(DWPOS_TILE, (100, 60), t, &[]).len(), 6);
    }
}
