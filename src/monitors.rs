//! Which displays are connected and how much usable space each one has.

use crate::zones::Rect;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    /// Identifier that Windows keeps even if you restart or swap the cables.
    pub key: String,
    pub name: String,
    /// Full display, in desktop coordinates.
    pub total: Rect,
    /// The same, without the taskbar.
    pub work: Rect,
    /// 1.0 = 100 %, 2.0 = 200 %.
    pub scale: f32,
}

pub fn from_rect(r: RECT) -> Rect {
    Rect::new(r.left, r.top, r.right, r.bottom)
}

/// Turns Windows text (zero-terminated UTF-16) into Rust text.
pub fn text(w: &[u16]) -> String {
    let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
    String::from_utf16_lossy(&w[..end])
}

unsafe extern "system" fn collect_handle(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
    // SAFETY: `data` points to the Vec passed by `list_all`, alive during the enumeration.
    let list = &mut *(data.0 as *mut Vec<HMONITOR>);
    list.push(m);
    true.into()
}

/// Lists the monitors from left to right.
pub fn list_all() -> Vec<Monitor> {
    let mut handles: Vec<HMONITOR> = Vec::new();
    let mut monitors = Vec::new();
    unsafe {
        let data = LPARAM(&mut handles as *mut _ as isize);
        let _ = EnumDisplayMonitors(HDC::default(), None, Some(collect_handle), data);
        for h in handles {
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            if !GetMonitorInfoW(h, &mut info as *mut _ as *mut MONITORINFO).as_bool() {
                continue;
            }
            let mut d = DISPLAY_DEVICEW {
                cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            // 1 = EDD_GET_DEVICE_INTERFACE_NAME: asks for the stable identifier.
            let found = EnumDisplayDevicesW(PCWSTR(info.szDevice.as_ptr()), 0, &mut d, 1).as_bool();
            let key = if found {
                text(&d.DeviceID)
            } else {
                String::new()
            };
            let (mut dx, mut dy) = (96, 96);
            let _ = GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            let total = from_rect(info.monitorInfo.rcMonitor);
            monitors.push(Monitor {
                key: if key.is_empty() {
                    text(&info.szDevice)
                } else {
                    key
                },
                name: format!("{} × {}", total.width(), total.height()),
                total,
                work: from_rect(info.monitorInfo.rcWork),
                scale: dx as f32 / 96.0,
            });
        }
    }
    monitors.sort_by_key(|m| (m.total.left, m.total.top));
    monitors
}
