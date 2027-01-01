//! The list of plans that opens with a shortcut: press a number and everything moves to
//! that arrangement. It goes away as soon as you choose or click somewhere else.

use crate::canvas::{Canvas, Weight};
use crate::curtain;
use crate::island;
use crate::menu;
use crate::monitors::Monitor;
use crate::plans::{self, Shelf, State};
use crate::style;
use crate::zones::Rect;
use std::cell::RefCell;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const MSG_PLAN: u32 = WM_APP + 40;
/// The switch changed: 1 to minimize the apps of the plan you leave, 0 to close them.
pub const MSG_MINIMIZE: u32 = WM_APP + 41;
const CLASS: PCWSTR = w!("JetTabSwitcher");
const PAD: f32 = 20.0;
const BOX: (f32, f32) = (150.0, 104.0);
const GAP: f32 = 14.0;
const TOP: f32 = 58.0;
/// Where the switch starts, and the room for it and its text.
const SWITCH: (f32, f32) = (176.0, 216.0);

struct Switcher {
    hwnd: HWND,
    main_window: HWND,
    /// Window that had the keyboard, to give it back.
    previous: HWND,
    scale: f32,
    size: (i32, i32),
    /// Display whose plans are shown, and its width and height.
    monitor: String,
    area: Rect,
    shelf: Shelf,
    selected: Option<usize>,
    minimize: bool,
}

thread_local! {
    static SWITCHER: RefCell<Option<Switcher>> = const { RefCell::new(None) };
    static CHOICE: RefCell<Option<(String, usize)>> = const { RefCell::new(None) };
}

fn with_state<T>(f: impl FnOnce(&mut Switcher) -> T) -> Option<T> {
    SWITCHER.with(|s| s.try_borrow_mut().ok()?.as_mut().map(f))
}

/// Display and number of the plan that was chosen.
pub fn take_choice() -> Option<(String, usize)> {
    CHOICE.take()
}

pub fn is_open() -> bool {
    SWITCHER.with(|s| s.try_borrow().map_or(true, |s| s.is_some()))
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

/// Box number `i` at scale `k`.
fn box_at(i: usize, k: f32) -> Rect {
    let px = |v: f32| (v * k).round() as i32;
    let x = PAD + (BOX.0 + GAP) * i as f32;
    Rect::new(px(x), px(TOP), px(x + BOX.0), px(TOP + BOX.1))
}

/// The switch and its text, at scale `k`.
fn switch_area(k: f32) -> Rect {
    let px = |v: f32| (v * k).round() as i32;
    Rect::new(px(SWITCH.0), px(14.0), px(SWITCH.0 + SWITCH.1), px(46.0))
}

pub fn open(main_window: HWND, monitor: &Monitor, shelf: Shelf, minimize: bool) {
    close();
    let k = monitor.scale;
    let px = |v: f32| (v * k).round() as i32;
    let n = plans::MAX as f32;
    let width = px(PAD * 2.0 + BOX.0 * n + GAP * (n - 1.0));
    let height = px(TOP + BOX.1 + 44.0);
    let (cx, cy) = monitor.work.center();
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            CLASS,
            w!("JetTab: JetPlans"),
            WS_POPUP,
            cx - width / 2,
            cy - height / 2,
            width,
            height,
            HWND::default(),
            HMENU::default(),
            GetModuleHandleW(None).unwrap_or_default(),
            None,
        )
    };
    let Ok(hwnd) = hwnd else { return };
    let s = Switcher {
        hwnd,
        main_window,
        previous: unsafe { GetForegroundWindow() },
        scale: k,
        size: (width, height),
        monitor: monitor.key.clone(),
        area: monitor.work,
        minimize,
        selected: shelf.active,
        shelf,
    };
    s.paint();
    SWITCHER.with(|x| *x.borrow_mut() = Some(s));
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
}

pub fn close() {
    // Take the state out first: destroying the window calls `window_proc` again.
    let s = SWITCHER.with(|s| s.try_borrow_mut().ok()?.take());
    if let Some(s) = s {
        unsafe {
            if GetForegroundWindow() == s.hwnd && IsWindow(s.previous).as_bool() {
                let _ = SetForegroundWindow(s.previous);
            }
            let _ = DestroyWindow(s.hwnd);
        }
    }
}

/// The shortcut again, with the list already open: goes to the next one.
pub fn next() {
    with_state(|s| s.step(true));
}

impl Switcher {
    fn there(&self, i: usize) -> bool {
        self.shelf.list.get(i).is_some_and(|p| p.is_some())
    }

    fn select(&mut self, i: Option<usize>) {
        if self.selected != i {
            self.selected = i;
            self.paint();
        }
    }

    fn step(&mut self, forward: bool) {
        let n = plans::MAX;
        let by = if forward { 1 } else { n - 1 };
        let start = self.selected.unwrap_or(if forward { n - 1 } else { 0 });
        let next = (1..=n).map(|j| (start + by * j) % n);
        if let Some(i) = next.into_iter().find(|i| self.there(*i)) {
            self.select(Some(i));
        }
    }

    fn at(&self, x: i32, y: i32) -> Option<usize> {
        let inside = |i: &usize| box_at(*i, self.scale).contains(x, y);
        (0..plans::MAX).find(|i| inside(i) && self.there(*i))
    }

    fn flip(&mut self) {
        self.minimize = !self.minimize;
        self.paint();
        let on = WPARAM(usize::from(self.minimize));
        let _ = unsafe { PostMessageW(self.main_window, MSG_MINIMIZE, on, LPARAM(0)) };
    }

    fn paint(&self) {
        // Drawn several times bigger and then reduced, so curves and letters are smooth.
        let times = if self.scale < 1.75 { 3 } else { 2 };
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
        l.fill(Rect::new(0, 0, l.width, l.height), 22.0 * k, style::MENU);
        let m = px(0.5);
        let inner = Rect::new(m, m, l.width - m, l.height - m);
        l.border(inner, 21.5 * k, style::EDGE, k, false);
        let left = px(PAD);
        if let Some(icon) = island::folder_icon(false) {
            l.icon(&icon, Rect::new(left, px(13.0), left + px(34.0), px(47.0)));
        }
        let write = |s: &str, x: i32, size: f32, color: u32| {
            let end = x + l.measure(s, size * k, Weight::Bold) + px(4.0);
            let r = Rect::new(x, px(12.0), end, px(48.0));
            l.text(s, r, size * k, Weight::Bold, color);
        };
        write("JetPlans", left + px(42.0), 18.0, style::WHITE);
        let hint = if !self.shelf.is_empty() {
            "Press its number"
        } else {
            "Save one first: Alt+Q, then the folder"
        };
        let wide = l.measure(hint, 13.0 * k, Weight::Bold);
        write(hint, l.width - left - wide - px(4.0), 13.0, style::GRAY);
        let area = switch_area(k);
        let (x, y) = (area.left, area.center().1);
        let r = Rect::new(x, y - px(10.0), x + px(38.0), y + px(10.0));
        menu::switch(l, r, k, self.minimize, false);
        // Bold only when it is going to close them, to call attention.
        let (text, weight) = if self.minimize {
            ("Minimize the old plan", Weight::Normal)
        } else {
            ("Close the old plan", Weight::Bold)
        };
        let x = r.right + px(8.0);
        let end = x + l.measure(text, 13.0 * k, weight) + px(4.0);
        let r = Rect::new(x, area.top, end, area.bottom);
        l.text(text, r, 13.0 * k, weight, style::WHITE);
        for i in 0..plans::MAX {
            let r = box_at(i, k);
            let plan = self.shelf.list.get(i).and_then(|p| p.as_ref());
            let state = State {
                active: self.shelf.active == Some(i),
                hovered: self.selected == Some(i),
                adds: false,
            };
            let f = if plan.is_some() { 1.0 } else { 0.4 };
            let shape = (self.area.width(), self.area.height());
            plans::draw(l, r, k, plan, shape, state, f);
            let name = Rect::new(r.left, r.bottom + px(8.0), r.right, r.bottom + px(34.0));
            let color = if plan.is_some() {
                style::WHITE
            } else {
                0x66FF_FFFF
            };
            let number = (i + 1).to_string();
            let label = match plan.filter(|p| !p.name.is_empty()) {
                Some(p) => format!("{number}  {}", p.name),
                None => number,
            };
            l.text(&label, name, 15.0 * k, Weight::Bold, color);
        }
    }
}

fn choose(i: Option<usize>) {
    let chosen = with_state(|s| {
        i.filter(|i| s.there(*i))
            .map(|i| (s.main_window, s.monitor.clone(), s.area, i))
    });
    if let Some(Some((main_window, monitor, area, i))) = chosen {
        CHOICE.set(Some((monitor, i)));
        // With the list still there, so it fades away together with the old plan.
        curtain::cover(area);
        close();
        let _ = unsafe { PostMessageW(main_window, MSG_PLAN, WPARAM(0), LPARAM(0)) };
    }
}

unsafe extern "system" fn window_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let (x, y) = (i32::from(l.0 as i16), i32::from((l.0 >> 16) as i16));
    match msg {
        WM_MOUSEMOVE => {
            with_state(|s| {
                let i = s.at(x, y);
                if i.is_some() {
                    s.select(i);
                }
            });
        }
        WM_LBUTTONUP => {
            let on_switch = |s: &Switcher| switch_area(s.scale).contains(x, y);
            if with_state(|s| on_switch(s).then(|| s.flip()))
                .flatten()
                .is_none()
            {
                choose(with_state(|s| s.at(x, y)).flatten());
            }
        }
        // With Alt still down the numbers arrive as "system" keys.
        WM_KEYDOWN | WM_SYSKEYDOWN => match VIRTUAL_KEY(w.0 as u16) {
            VIRTUAL_KEY(n @ 0x31..=0x39) => choose(Some(usize::from(n - 0x31))),
            VIRTUAL_KEY(n @ 0x61..=0x69) => choose(Some(usize::from(n - 0x61))),
            VK_ESCAPE => close(),
            VK_RIGHT | VK_DOWN | VK_TAB => {
                with_state(|s| s.step(true));
            }
            VK_LEFT | VK_UP => {
                with_state(|s| s.step(false));
            }
            VK_RETURN | VK_SPACE => choose(with_state(|s| s.selected).flatten()),
            _ => {}
        },
        WM_SYSKEYUP | WM_SYSCHAR | WM_CHAR => {}
        WM_ACTIVATE if w.0 & 0xFFFF == 0 => close(), // clicked somewhere else
        _ => return DefWindowProcW(h, msg, w, l),
    }
    LRESULT(0)
}
