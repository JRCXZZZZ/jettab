//! The zones that show up on screen while you drag a window with Shift.
//! They are transparent windows that let the mouse through.

use crate::canvas::Canvas;
use crate::monitors::Monitor;
use crate::style::{self, Content, Look};
use crate::zones::{with_gap, Rect};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION, HDC};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

const CLASS: PCWSTR = w!("JetTabOverlay");

pub struct Overlay {
    hwnd: HWND,
    canvas: Canvas,
    monitor: Monitor,
    zones: Vec<Rect>,
    selected: Option<Option<usize>>,
    gap: i32,
}

pub fn register_class() {
    unsafe extern "system" fn window_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    unsafe {
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: GetModuleHandleW(None).unwrap_or_default().into(),
            lpszClassName: CLASS,
            ..Default::default()
        });
    }
}

impl Overlay {
    /// `zones` is in desktop coordinates; `gap` is already in pixels of this monitor.
    pub fn new(monitor: &Monitor, zones: Vec<Rect>, gap: i32) -> Option<Self> {
        let t = monitor.work;
        let canvas = Canvas::new(t.width(), t.height())?;
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE,
                CLASS,
                w!("JetTab: zones"),
                WS_POPUP,
                t.izq,
                t.top,
                t.width(),
                t.height(),
                HWND::default(),
                HMENU::default(),
                GetModuleHandleW(None).unwrap_or_default(),
                None,
            )
            .ok()?
        };
        Some(Self {
            hwnd,
            canvas,
            monitor: monitor.clone(),
            zones,
            selected: None,
            gap,
        })
    }

    pub fn show(&mut self, selected: Option<usize>) {
        if self.selected == Some(selected) {
            return; // nothing changed: do not paint again
        }
        self.selected = Some(selected);
        self.canvas.clear(0);
        let t = self.monitor.work;
        let k = self.monitor.scale;
        let mut order: Vec<usize> = (0..self.zones.len()).collect();
        order.sort_by_key(|&i| std::cmp::Reverse(self.zones[i].area()));
        for i in order {
            let r = with_gap(self.zones[i], t, self.gap).shift_by(-t.izq, -t.top);
            let a = if selected == Some(i) {
                Look::Selected
            } else {
                Look::Normal
            };
            let title = &(i + 1).to_string();
            style::zone(
                &self.canvas,
                r,
                k,
                Content {
                    title,
                    ..Default::default()
                },
                a,
            );
        }
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
            ..Default::default()
        };
        let size = SIZE {
            cx: t.width(),
            cy: t.height(),
        };
        let source = POINT::default();
        unsafe {
            let _ = UpdateLayeredWindow(
                self.hwnd,
                HDC::default(),
                None,
                Some(&size),
                self.canvas.hdc,
                Some(&source),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}
