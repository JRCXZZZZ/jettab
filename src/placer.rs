//! The screen to move and resize the island, over your wallpaper and your zones.
//!
//! It shows the island as it is now, with a silhouette of the space it takes when open.
//! The place and the size are the same on every display, so all of them move at once.

use crate::apps::App;
use crate::background;
use crate::canvas::{Canvas, Weight};
use crate::config::Config;
use crate::island::{self, Arrangement, Placement, LARGEST, SMALLEST};
use crate::monitors::{from_rect, Monitor};
use crate::panel;
use crate::style::{self, Content, Look};
use crate::zones::{with_gap, Rect};
use std::cell::{Cell, RefCell};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const MSG_PLACED: u32 = WM_APP + 30;
const CLASS: PCWSTR = w!("JetTabPlacer");

#[derive(Clone, Copy, PartialEq)]
enum Button {
    Save,
    Reset,
    Cancel,
}

#[derive(Clone, Copy)]
enum Grab {
    /// From the mouse to the center of the island.
    Move(i32, i32),
    /// Size and distance to the fixed point when it was grabbed.
    Size(f64, f64),
}

struct Screen {
    hwnd: HWND,
    area: Rect,
    scale: f32,
    /// Wallpaper and zones, drawn once.
    base: Canvas,
    canvas: Canvas,
    buttons: Vec<(Rect, Button)>,
    /// Widths of the texts of the island at a given size: measuring them is slow.
    widths: Cell<(f64, (i32, i32))>,
}

struct Placer {
    main_window: HWND,
    screens: Vec<Screen>,
    apps: Vec<App>,
    placement: Placement,
    grab: Option<Grab>,
    /// Display and position of the mouse.
    pointer: Option<(usize, i32, i32)>,
    help: bool,
}

thread_local! {
    static PLACER: RefCell<Option<Placer>> = const { RefCell::new(None) };
    static RESULT: Cell<Option<Placement>> = const { Cell::new(None) };
}

fn with_state<T>(f: impl FnOnce(&mut Placer) -> T) -> Option<T> {
    PLACER.with(|p| p.try_borrow_mut().ok()?.as_mut().map(f))
}

pub fn is_open() -> bool {
    PLACER.with(|p| p.try_borrow().map_or(true, |p| p.is_some()))
}

pub fn take_result() -> Option<Placement> {
    RESULT.take()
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

/// Wallpaper with the zones on it, to see what the island would cover.
fn backdrop(m: &Monitor, all: &[Monitor], area: Rect, cfg: &Config) -> Option<Canvas> {
    let l = background::paint(m, all)?;
    let gap = (cfg.gap as f32 * m.scale).round() as i32;
    style::outside(&l, area, m.scale);
    for (i, z) in cfg.zones(&m.key).iter().enumerate() {
        let c = Content {
            title: &(i + 1).to_string(),
            ..Default::default()
        };
        let r = with_gap(z.to_pixels(area), area, gap);
        style::zone(&l, r, m.scale, c, Look::Normal);
    }
    Some(l)
}

pub fn open(main_window: HWND, monitors: &[Monitor], cfg: &Config, apps: Vec<App>) {
    let mut screens = Vec::new();
    for m in monitors {
        let t = m.total;
        let area = m.work.shift_by(-t.left, -t.top);
        let (Some(base), Some(canvas)) = (
            backdrop(m, monitors, area, cfg),
            Canvas::new(t.width(), t.height()),
        ) else {
            continue;
        };
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                CLASS,
                w!("JetTab: JetDeck"),
                WS_POPUP,
                t.left,
                t.top,
                t.width(),
                t.height(),
                HWND::default(),
                HMENU::default(),
                GetModuleHandleW(None).unwrap_or_default(),
                None,
            )
        };
        let Ok(hwnd) = hwnd else { continue };
        screens.push(Screen {
            hwnd,
            area,
            scale: m.scale,
            base,
            canvas,
            buttons: Vec::new(),
            widths: Cell::new((0.0, (0, 0))),
        });
    }
    if screens.is_empty() {
        return;
    }
    let mut p = POINT::default();
    let _ = unsafe { GetCursorPos(&mut p) };
    let here = monitors.iter().position(|m| m.total.contains(p.x, p.y));
    let hwnds: Vec<HWND> = screens.iter().map(|s| s.hwnd).collect();
    PLACER.with(|s| {
        *s.borrow_mut() = Some(Placer {
            main_window,
            screens,
            apps,
            placement: cfg.island,
            grab: None,
            pointer: None,
            help: cfg.show_help,
        });
    });
    unsafe {
        for h in &hwnds {
            let _ = ShowWindow(*h, SW_SHOWNOACTIVATE);
        }
        let front = hwnds[here.unwrap_or(0).min(hwnds.len() - 1)];
        let _ = SetForegroundWindow(front);
        let _ = SetFocus(front);
    }
}

pub fn close() {
    // Take the state out before destroying, because destroying calls `window_proc` again.
    if let Some(p) = PLACER.with(|p| p.borrow_mut().take()) {
        for s in &p.screens {
            let _ = unsafe { DestroyWindow(s.hwnd) };
        }
    }
}

/// Distance from a point to where the island is held: the edge it touches or its center.
fn reach(p: &Placement, r: Rect, (x, y): (i32, i32)) -> f64 {
    let along = |at: f64, low: i32, high: i32| match at {
        a if a <= 0.0 => low,
        a if a >= 1.0 => high,
        _ => (low + high) / 2,
    };
    let (ax, ay) = (along(p.x, r.left, r.right), along(p.y, r.top, r.bottom));
    f64::from(x - ax).hypot(f64::from(y - ay)).max(1.0)
}

/// Rounds to whole percents and catches the normal size, unless `free`.
fn tidy(size: f64, free: bool) -> f64 {
    let size = if !free && (size - 1.0).abs() < 0.04 {
        1.0
    } else {
        size
    };
    (size.clamp(SMALLEST, LARGEST) * 100.0).round() / 100.0
}

impl Placer {
    fn index_of(&self, h: HWND) -> Option<usize> {
        self.screens.iter().position(|s| s.hwnd == h)
    }

    /// The island on a display, closed (`t` = 0) or open (`t` = 1).
    fn island(&self, i: usize, t: f32) -> Arrangement {
        let s = &self.screens[i];
        let n = self.apps.len();
        island::lay_out(n, s.area, s.scale, t, self.widths(i), &self.placement)
    }

    fn widths(&self, i: usize) -> (i32, i32) {
        let (s, size) = (&self.screens[i], self.placement.size);
        if s.widths.get().0 != size {
            let k = s.scale * size as f32;
            let widths = island::measure(&s.canvas, k);
            s.widths.set((size, widths));
        }
        s.widths.get().1
    }

    /// Space touched by the island, its silhouette and the label with the size.
    fn touched(&self, i: usize) -> Rect {
        let (a, b) = (self.island(i, 0.0).bounds, self.island(i, 1.0).bounds);
        let m = (52.0 * self.screens[i].scale) as i32;
        Rect::new(
            a.left.min(b.left) - m,
            a.top.min(b.top) - m,
            a.right.max(b.right) + m,
            a.bottom.max(b.bottom) + m,
        )
    }

    fn strip(&self, i: usize) -> Rect {
        let s = &self.screens[i];
        let in_the_way = [0.0, 1.0]
            .into_iter()
            .any(|t| panel::in_the_way(s.area, s.scale, self.island(i, t).bounds));
        panel::strip(s.area, s.scale, in_the_way)
    }

    fn refresh(&self, i: usize, r: Rect) {
        let r = RECT {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        };
        let _ = unsafe { InvalidateRect(self.screens[i].hwnd, Some(&r), false) };
    }

    /// Makes a change and, if something looks different, draws again only those parts.
    fn update<T>(&mut self, change: impl FnOnce(&mut Self) -> T) -> T {
        let places = |p: &Self| -> Vec<[Rect; 2]> {
            let all = 0..p.screens.len();
            all.map(|i| [p.touched(i), p.strip(i)]).collect()
        };
        let look = |p: &Self| {
            let over = p.pointer.map(|(i, x, y)| {
                let edge = p.over(i, x, y).is_some();
                (i, edge, p.button_at(i, x, y))
            });
            (over, p.placement, p.grab.is_some())
        };
        let before = (look(self), places(self));
        let result = change(self);
        if look(self) != before.0 {
            for (i, (old, new)) in before.1.into_iter().zip(places(self)).enumerate() {
                for r in old.into_iter().chain(new) {
                    self.refresh(i, r);
                }
            }
        }
        result
    }

    /// What is under the mouse: `Some(true)` an edge, `Some(false)` the inside.
    fn over(&self, i: usize, x: i32, y: i32) -> Option<bool> {
        let r = self.island(i, 0.0).bounds;
        let m = (9.0 * self.screens[i].scale) as i32;
        let grown = |m: i32| Rect::new(r.left - m, r.top - m, r.right + m, r.bottom + m);
        if !grown(m).contains(x, y) {
            return None;
        }
        Some(!grown(-m * 2 / 3).contains(x, y))
    }

    fn button_at(&self, i: usize, x: i32, y: i32) -> Option<Button> {
        let all = &self.screens[i].buttons;
        all.iter().find(|(r, _)| r.contains(x, y)).map(|b| b.1)
    }

    fn press(&mut self, i: usize, x: i32, y: i32) -> Option<Button> {
        if let Some(b) = self.button_at(i, x, y) {
            return Some(b);
        }
        let r = self.island(i, 0.0).bounds;
        let (cx, cy) = r.center();
        self.grab = self.over(i, x, y).map(|edge| {
            if edge {
                Grab::Size(self.placement.size, reach(&self.placement, r, (x, y)))
            } else {
                Grab::Move(cx - x, cy - y)
            }
        });
        None
    }

    fn drag(&mut self, i: usize, x: i32, y: i32, free: bool) {
        let s = &self.screens[i];
        match self.grab {
            Some(Grab::Move(dx, dy)) => {
                let k = s.scale * self.placement.size as f32;
                let n = self.apps.len();
                let sizes = island::sizes(n, k, self.widths(i).0);
                let p = &self.placement;
                self.placement = p.dragged((x + dx, y + dy), s.area, s.scale, &sizes, free);
            }
            Some(Grab::Size(size, from)) => {
                let r = self.island(i, 0.0).bounds;
                let now = reach(&self.placement, r, (x, y));
                self.placement.size = tidy(size * now / from, free);
            }
            None => {}
        }
    }

    fn resize(&mut self, by: f64) {
        self.placement.size = tidy(self.placement.size + by, true);
    }

    fn cursor(&self, i: usize, x: i32, y: i32) -> PCWSTR {
        if self.button_at(i, x, y).is_some() {
            return IDC_HAND;
        }
        let sizing = match self.grab {
            Some(g) => matches!(g, Grab::Size(..)),
            None => match self.over(i, x, y) {
                Some(edge) => edge,
                None => return IDC_ARROW,
            },
        };
        if !sizing {
            return IDC_SIZEALL;
        }
        let (cx, cy) = self.island(i, 0.0).bounds.center();
        if (x > cx) == (y > cy) {
            IDC_SIZENWSE
        } else {
            IDC_SIZENESW
        }
    }

    fn paint(&mut self, i: usize, r: Rect) {
        let (closed, opened) = (self.island(i, 0.0), self.island(i, 1.0));
        let strip = self.strip(i);
        let pointer = self.pointer.filter(|p| p.0 == i).map(|p| (p.1, p.2));
        let hovered = pointer.is_some_and(|(x, y)| self.over(i, x, y).is_some());
        let sizing = matches!(self.grab, Some(Grab::Size(..)));
        let s = &mut self.screens[i];
        let (k, l) = (s.scale, &s.canvas);
        s.base.copy_region(l.hdc, r);

        // Silhouette: the space it will take when open.
        l.fill(opened.bounds, 28.0 * k, 0x40FF_FFFF);
        l.border(opened.bounds, 28.0 * k, style::BLACK, 3.0 * k, true);
        l.border(opened.bounds, 28.0 * k, style::WHITE, 1.5 * k, true);
        let detail = island::Detail {
            apps: &self.apps,
            numbers: &vec![None; self.apps.len()],
            hovered: None,
            carried: None,
            has_zones: true,
            folder: island::Folder {
                plans: &[],
                active: None,
                shape: (1, 1),
                naming: None,
                over_name: None,
                swap: 0.0,
                hovered: None,
            },
        };
        island::paint(l, &closed, 0.0, &detail);
        let b = closed.bounds;
        if hovered || self.grab.is_some() {
            l.border(b, 22.0 * k, style::WHITE, 2.0 * k, false);
            let m = (5.0 * k) as i32;
            for (x, y) in [
                (b.left, b.top),
                (b.right, b.top),
                (b.left, b.bottom),
                (b.right, b.bottom),
            ] {
                let dot = Rect::new(x - m, y - m, x + m, y + m);
                l.fill(dot, m as f32, style::BLACK);
                let m = m - (1.5 * k) as i32;
                l.fill(
                    Rect::new(x - m, y - m, x + m, y + m),
                    m as f32,
                    style::WHITE,
                );
            }
        }
        if sizing || self.placement.size != 1.0 {
            // Below the silhouette, or above it when there is no room.
            let text = format!("{:.0} %", self.placement.size * 100.0);
            let (w, h) = ((74.0 * k) as i32, (30.0 * k) as i32);
            let (o, gap) = (opened.bounds, (10.0 * k) as i32);
            let below = o.bottom + gap + h <= s.area.bottom;
            let y = if below {
                o.bottom + gap
            } else {
                o.top - gap - h
            };
            let x = b
                .center()
                .0
                .clamp(s.area.left + w / 2, s.area.right - w / 2)
                - w / 2;
            let label = Rect::new(x, y, x + w, y + h);
            l.fill(label, 10.0 * k, style::WHITE);
            l.text(&text, label, 15.0 * k, Weight::Bold, style::BLACK);
        }
        // The panel hides while moving the island, so it never gets in the way.
        s.buttons.clear();
        if self.help && self.grab.is_none() {
            let lines = (
                "Drag JetDeck where you want it    ·    Drag its edge: size",
                "The sides turn it vertical  ·  The mouse wheel also changes the size  ·  Alt turns off snapping",
            );
            let buttons = [
                ("Save (Enter)", Button::Save),
                ("Reset", Button::Reset),
                ("Cancel (Esc)", Button::Cancel),
            ];
            s.buttons = panel::paint(l, strip, k, lines, &buttons, pointer);
        }
    }
}

fn save() {
    if let Some((main_window, p)) = with_state(|p| (p.main_window, p.placement)) {
        RESULT.set(Some(p));
        close();
        let _ = unsafe { PostMessageW(main_window, MSG_PLACED, WPARAM(0), LPARAM(0)) };
    }
}

fn act(b: Option<Button>) {
    match b {
        Some(Button::Save) => save(),
        Some(Button::Reset) => {
            with_state(|p| p.update(|p| p.placement = Placement::default()));
        }
        Some(Button::Cancel) => close(),
        None => {}
    }
}

unsafe extern "system" fn window_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let (x, y) = (i32::from(l.0 as i16), i32::from((l.0 >> 16) as i16));
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            with_state(|p| {
                if let Some(i) = p.index_of(h) {
                    let r = from_rect(ps.rcPaint);
                    p.paint(i, r);
                    p.screens[i].canvas.copy_region(dc, r);
                }
            });
            let _ = EndPaint(h, &ps);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_LBUTTONDOWN => {
            SetCapture(h);
            let _ = SetFocus(h);
            let pressed = with_state(|p| {
                let i = p.index_of(h)?;
                p.update(|p| p.press(i, x, y))
            });
            if pressed.flatten().is_some() {
                let _ = ReleaseCapture();
                act(pressed.flatten());
            }
        }
        WM_MOUSEMOVE => {
            let held = w.0 & 0x0001 != 0; // MK_LBUTTON
            let free = GetKeyState(i32::from(VK_MENU.0)) < 0;
            let cursor = with_state(|p| {
                let i = p.index_of(h)?;
                p.update(|p| {
                    p.pointer = Some((i, x, y));
                    if held {
                        p.drag(i, x, y, free);
                    } else {
                        p.grab = None; // released where we could not see it
                    }
                });
                Some(p.cursor(i, x, y))
            });
            if let Some(c) = cursor.flatten() {
                SetCursor(LoadCursorW(None, c).unwrap_or_default());
            }
        }
        WM_LBUTTONUP => {
            with_state(|p| p.update(|p| p.grab = None));
            let _ = ReleaseCapture();
        }
        WM_MOUSEWHEEL => {
            let by = if (w.0 >> 16) as i16 > 0 { 0.05 } else { -0.05 };
            with_state(|p| p.update(|p| p.resize(by)));
        }
        WM_SETCURSOR => return LRESULT(1), // each mouse move sets it
        WM_KEYDOWN => match VIRTUAL_KEY(w.0 as u16) {
            VK_RETURN => save(),
            VK_ESCAPE => close(),
            VK_ADD | VK_OEM_PLUS => {
                with_state(|p| p.update(|p| p.resize(0.05)));
            }
            VK_SUBTRACT | VK_OEM_MINUS => {
                with_state(|p| p.update(|p| p.resize(-0.05)));
            }
            _ => {}
        },
        WM_SYSKEYDOWN | WM_SYSKEYUP if w.0 == usize::from(VK_MENU.0) => {}
        WM_CLOSE => close(),
        _ => return DefWindowProcW(h, msg, w, l),
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_grows_away_from_the_edge_it_touches() {
        let r = Rect::new(400, 12, 600, 56);
        let top = Placement::default();
        // Held by the middle of its top edge.
        assert_eq!(reach(&top, r, (500, 56)), 44.0);
        assert_eq!(reach(&Placement { y: 1.0, ..top }, r, (500, 12)), 44.0);
        assert_eq!(reach(&Placement { x: 0.0, ..top }, r, (600, 12)), 200.0);
    }

    #[test]
    fn sizes_are_tidy() {
        assert_eq!(tidy(1.03, false), 1.0);
        assert_eq!(tidy(1.03, true), 1.03);
        assert_eq!(tidy(1.23456, false), 1.23);
        assert_eq!((tidy(9.0, false), tidy(0.1, false)), (LARGEST, SMALLEST));
    }
}
