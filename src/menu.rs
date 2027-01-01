//! JetTab's own menu, shown when you right-click the icon next to the clock.
//! See-through black like the zones; whatever is under the mouse turns white.
//!
//! It only draws and reports: each choice goes to the main window as `MSG_MENU` with the
//! number of the option. Switches and gaps keep it open, so you can see them change.

use crate::canvas::{Canvas, Weight};
use crate::monitors::Monitor;
use crate::style;
use crate::zones::Rect;
use std::cell::RefCell;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const MSG_MENU: u32 = WM_APP + 20;
const CLASS: PCWSTR = w!("JetTabMenu");
const MSG_MOUSE_LEFT: u32 = 0x02A3; // WM_MOUSELEAVE

const WIDTH: f32 = 310.0;
const PAD: f32 = 10.0;
const ROW: f32 = 38.0;
/// Width of an on/off switch.
const SWITCH: f32 = 38.0;
/// Options from this number on are the small buttons in a row of choices.
pub const FIRST_CHOICE: usize = 100;

pub enum Row {
    Title,
    /// Option number, text and shortcut.
    Action(usize, &'static str, String),
    /// The same, plus whether it is on.
    Switch(usize, &'static str, String, bool),
    /// Text and choices: option number, label and whether it is the current one.
    Choices(&'static str, Vec<(usize, String, bool)>),
    Line,
}

struct Item {
    area: Rect,
    id: usize,
    /// Choosing it leaves the menu open.
    stays: bool,
}

struct Menu {
    hwnd: HWND,
    main_window: HWND,
    size: (i32, i32),
    scale: f32,
    rows: Vec<Row>,
    items: Vec<Item>,
    selected: Option<usize>,
}

thread_local! {
    static MENU: RefCell<Option<Menu>> = const { RefCell::new(None) };
}

fn with_menu<T>(f: impl FnOnce(&mut Menu) -> T) -> Option<T> {
    MENU.with(|m| m.try_borrow_mut().ok()?.as_mut().map(f))
}

pub fn register_class() {
    unsafe {
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: GetModuleHandleW(None).unwrap_or_default().into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: CLASS,
            ..Default::default()
        });
    }
}

fn height_of(r: &Row) -> f32 {
    match r {
        Row::Title => 48.0,
        Row::Action(..) | Row::Switch(..) => ROW,
        Row::Choices(..) => 72.0,
        Row::Line => 13.0,
    }
}

/// Size of the menu and position of everything that can be chosen.
fn lay_out(rows: &[Row], k: f32) -> (i32, i32, Vec<Item>) {
    let px = |v: f32| (v * k).round() as i32;
    let (left, right) = (px(PAD), px(WIDTH - PAD));
    let mut items = Vec::new();
    let mut y = PAD;
    for r in rows {
        let bottom = y + height_of(r);
        match r {
            Row::Action(id, ..) | Row::Switch(id, ..) => items.push(Item {
                area: Rect::new(left, px(y), right, px(bottom)),
                id: *id,
                stays: matches!(r, Row::Switch(..)),
            }),
            Row::Choices(_, list) => {
                let n = list.len().max(1) as f32;
                let step = (WIDTH - PAD * 2.0 - 12.0) / n;
                for (i, (id, ..)) in list.iter().enumerate() {
                    let x = PAD + 6.0 + step * i as f32;
                    items.push(Item {
                        area: Rect::new(
                            px(x + 2.0),
                            px(y + 34.0),
                            px(x + step - 2.0),
                            px(y + 64.0),
                        ),
                        id: *id,
                        stays: true,
                    });
                }
            }
            Row::Title | Row::Line => {}
        }
        y = bottom;
    }
    (px(WIDTH), px(y + PAD), items)
}

/// Opens the menu next to `at`, always inside the display.
pub fn open(main_window: HWND, monitor: &Monitor, at: (i32, i32), rows: Vec<Row>) {
    close();
    let k = monitor.scale;
    let (width, height, items) = lay_out(&rows, k);
    let (work, margin) = (monitor.work, (8.0 * k) as i32);
    let x = (at.0 - width / 2).min(work.right - width - margin);
    let y = (at.1 - height).min(work.bottom - height - margin);
    let (x, y) = (x.max(work.left + margin), y.max(work.top + margin));
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            CLASS,
            w!("JetTab menu"),
            WS_POPUP,
            x,
            y,
            width,
            height,
            HWND::default(),
            HMENU::default(),
            GetModuleHandleW(None).unwrap_or_default(),
            None,
        )
    };
    let Ok(hwnd) = hwnd else { return };
    let m = Menu {
        hwnd,
        main_window,
        size: (width, height),
        scale: k,
        rows,
        items,
        selected: None,
    };
    m.paint();
    MENU.with(|s| *s.borrow_mut() = Some(m));
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        // With the keyboard here, clicking anywhere else closes it.
        let _ = SetForegroundWindow(hwnd);
    }
}

/// Shows new values without closing.
pub fn update(rows: Vec<Row>) {
    with_menu(|m| {
        m.rows = rows;
        m.paint();
    });
}

pub fn is_open() -> bool {
    MENU.with(|m| m.try_borrow().map_or(true, |m| m.is_some()))
}

pub fn close() {
    // Take the state out first: destroying the window calls `window_proc` again.
    let m = MENU.with(|m| m.try_borrow_mut().ok()?.take());
    if let Some(m) = m {
        let _ = unsafe { DestroyWindow(m.hwnd) };
    }
}

impl Menu {
    fn paint(&self) {
        // Drawn several times bigger and then reduced, so curves and letters are smooth.
        let times = if self.scale < 1.75 { 4 } else { 2 };
        let big = Canvas::new(self.size.0 * times, self.size.1 * times);
        let Some(mut big) = big else { return };
        big.clear(0);
        self.draw(&big, self.scale * times as f32);
        if let Some(l) = big.reduced(times) {
            l.present(self.hwnd);
        }
    }

    fn draw(&self, l: &Canvas, k: f32) {
        let px = |v: f32| (v * k).round() as i32;
        let whole = Rect::new(0, 0, l.width, l.height);
        l.fill(whole, 18.0 * k, style::MENU);
        let m = px(0.5);
        let inner = Rect::new(m, m, l.width - m, l.height - m);
        l.border(inner, 17.5 * k, style::EDGE, k, false);

        // Bold text that starts at `x`, or that ends there.
        let write = |s: &str, x: i32, r: Rect, size: f32, color: u32| {
            let end = x + l.measure(s, size * k, Weight::Bold) + px(4.0);
            let r = Rect::new(x, r.top, end, r.bottom);
            l.text(s, r, size * k, Weight::Bold, color);
        };
        let write_until = |s: &str, x: i32, r: Rect, color: u32| {
            let start = x - l.measure(s, 13.0 * k, Weight::Bold) - px(4.0);
            write(s, start, r, 13.0, color);
        };
        let (_, _, items) = lay_out(&self.rows, k);
        let mut choices = items.iter().filter(|i| i.id >= FIRST_CHOICE);
        let hovered = self.selected.map(|i| self.items[i].id);
        let mut y = PAD;
        for row in &self.rows {
            let bottom = y + height_of(row);
            let r = Rect::new(px(PAD), px(y), px(WIDTH - PAD), px(bottom));
            y = bottom;
            let x = r.left + px(12.0);
            match row {
                Row::Title => {
                    let side = px(36.0);
                    let top = r.top + (r.height() - side) / 2 - px(2.0);
                    style::logo(l, Rect::new(x, top, x + side, top + side), style::WHITE);
                    write("JetTab", x + side + px(8.0), r, 18.0, style::WHITE);
                }
                Row::Action(id, text, keys) | Row::Switch(id, text, keys, _) => {
                    let on = hovered == Some(*id);
                    let (color, soft) = if on {
                        l.fill(r, 10.0 * k, style::WHITE);
                        (style::BLACK, 0xFF50_5050)
                    } else {
                        (style::WHITE, 0xFFB8_B8B8)
                    };
                    write(text, x, r, 15.0, color);
                    let mut end = r.right - px(12.0);
                    if let Row::Switch(.., active) = row {
                        let (w, h) = (px(SWITCH), px(20.0));
                        let top = r.center().1 - h / 2;
                        switch(l, Rect::new(end - w, top, end, top + h), k, *active, on);
                        end -= w + px(8.0);
                    }
                    write_until(keys, end, r, soft);
                }
                Row::Choices(text, list) => {
                    let head = Rect::new(r.left, r.top, r.right, r.top + px(32.0));
                    write(text, x, head, 15.0, style::WHITE);
                    for ((id, label, current), item) in list.iter().zip(&mut choices) {
                        let white = *current || hovered == Some(*id);
                        let (back, color) = if white {
                            (style::WHITE, style::BLACK)
                        } else {
                            (0x26FF_FFFF, style::WHITE)
                        };
                        l.fill(item.area, 9.0 * k, back);
                        l.text(label, item.area, 14.0 * k, Weight::Bold, color);
                    }
                }
                Row::Line => {
                    let y = r.center().1;
                    let (a, b) = (r.left + px(8.0), r.right - px(8.0));
                    l.line((a, y), (b, y), 0x40FF_FFFF, k);
                }
            }
        }
    }

    fn select(&mut self, i: Option<usize>) {
        if self.selected != i {
            self.selected = i;
            self.paint();
        }
    }

    fn at(&self, x: i32, y: i32) -> Option<usize> {
        self.items.iter().position(|i| i.area.contains(x, y))
    }

    /// Moves the selection with the keyboard, going around at the ends.
    fn step(&mut self, forward: bool) {
        let n = self.items.len();
        let next = match self.selected {
            None if forward => 0,
            None => n - 1,
            Some(i) if forward => (i + 1) % n,
            Some(i) => (i + n - 1) % n,
        };
        self.select(Some(next));
    }
}

/// A small on/off switch. `inverted` is for rows that are already white.
pub fn switch(l: &Canvas, r: Rect, k: f32, active: bool, inverted: bool) {
    let (ink, paper) = if inverted {
        (style::BLACK, style::WHITE)
    } else {
        (style::WHITE, style::BLACK)
    };
    let radius = r.height() as f32 / 2.0;
    let m = (3.0 * k).round() as i32;
    let side = r.height() - m * 2;
    let x = if active {
        r.right - m - side
    } else {
        r.left + m
    };
    let knob = Rect::new(x, r.top + m, x + side, r.top + m + side);
    if active {
        l.fill(r, radius, ink);
        l.fill(knob, side as f32 / 2.0, paper);
    } else {
        l.border(r, radius, ink, 1.5 * k, false);
        l.fill(knob, side as f32 / 2.0, ink);
    }
}

fn choose(i: Option<usize>) {
    let chosen = with_menu(|m| {
        let item = &m.items[i?];
        Some((m.main_window, item.id, item.stays))
    });
    if let Some(Some((main_window, id, stays))) = chosen {
        if !stays {
            close();
        }
        let _ = unsafe { PostMessageW(main_window, MSG_MENU, WPARAM(id), LPARAM(0)) };
    }
}

unsafe extern "system" fn window_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let (x, y) = (i32::from(l.0 as i16), i32::from((l.0 >> 16) as i16));
    match msg {
        WM_MOUSEMOVE => {
            let mut t = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: h,
                dwHoverTime: 0,
            };
            let _ = TrackMouseEvent(&mut t);
            with_menu(|m| m.select(m.at(x, y)));
        }
        MSG_MOUSE_LEFT => {
            with_menu(|m| m.select(None));
        }
        WM_LBUTTONUP => choose(with_menu(|m| m.at(x, y)).flatten()),
        WM_KEYDOWN => match VIRTUAL_KEY(w.0 as u16) {
            VK_ESCAPE => close(),
            VK_DOWN | VK_RIGHT | VK_TAB => {
                with_menu(|m| m.step(true));
            }
            VK_UP | VK_LEFT => {
                with_menu(|m| m.step(false));
            }
            VK_RETURN | VK_SPACE => choose(with_menu(|m| m.selected).flatten()),
            _ => {}
        },
        WM_ACTIVATE if w.0 & 0xFFFF == 0 => close(), // clicked somewhere else
        _ => return DefWindowProcW(h, msg, w, l),
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_overlaps_and_everything_fits() {
        let rows = [
            Row::Title,
            Row::Action(1, "a", String::new()),
            Row::Switch(2, "b", String::new(), true),
            Row::Choices(
                "c",
                (0..6)
                    .map(|i| (FIRST_CHOICE + i, i.to_string(), i == 2))
                    .collect(),
            ),
            Row::Line,
            Row::Action(3, "d", String::new()),
        ];
        for k in [1.0, 1.25, 1.5, 2.0] {
            let (width, height, items) = lay_out(&rows, k);
            let whole = Rect::new(0, 0, width, height);
            let ids: Vec<usize> = items.iter().map(|i| i.id).collect();
            assert_eq!(ids, [1, 2, 100, 101, 102, 103, 104, 105, 3]);
            for (i, a) in items.iter().enumerate() {
                assert_eq!(a.area.intersection(&whole), a.area);
                for b in &items[i + 1..] {
                    assert_eq!(a.area.intersection(&b.area).area(), 0);
                }
            }
            let staying = items.iter().filter(|i| i.stays).count();
            assert_eq!(staying, 7, "the switch and the six gaps");
        }
    }
}
