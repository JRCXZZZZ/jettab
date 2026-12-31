//! The full-screen editor: shows your wallpaper and lets you draw on it.
//!
//! There is one window per monitor. Each one turns mouse and keyboard into calls to
//! `Model` and paints the result. On save it tells the main window with `MSG_SAVED`,
//! which then collects the zones with `take_result`.

use crate::apps::App;
use crate::background;
use crate::canvas::{Canvas, Icon, Weight};
use crate::config::Config;
use crate::engine::Slot;
use crate::island::{self, Arrangement, Island};
use crate::model::{Action, Edges, Guide, Model, Pane};
use crate::monitors::{from_rect, Monitor};
use crate::style::{self, Content, Look};
use crate::zones::{under_point, with_gap, Rect, Zone};
use std::cell::RefCell;
use std::rc::Rc;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const MSG_SAVED: u32 = WM_APP + 10;
const CLASS: PCWSTR = w!("JetTabEditor");
const TIMER_ISLAND: usize = 1;

pub struct MonitorResult {
    pub key: String,
    pub name: String,
    pub zones: Vec<Zone>,
}

#[derive(Default)]
pub struct Saved {
    pub layouts: Vec<MonitorResult>,
    /// Every app that was shown and the zone it got.
    pub apps: Vec<(HWND, Option<Slot>)>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Button {
    Save,
    Cancel,
    Undo,
    ClearAll,
}

/// What to do after handling a message, once the state is no longer borrowed.
#[derive(Clone, Copy, PartialEq)]
enum Order {
    Nothing,
    Repaint,
    Save,
    Exit,
}

#[derive(PartialEq)]
struct Appearance {
    shows_panel: bool,
    hovered: Option<usize>,
    button: Option<Button>,
    panes: Vec<Pane>,
    guides: Vec<Guide>,
    sel: Option<usize>,
    stroke: Option<Rect>,
    swap_with: Option<usize>,
    /// App that would drop here, and on which pane.
    arriving: Option<(usize, usize)>,
}

/// An app being carried from the island to a zone. The position is in desktop
/// coordinates, because it can cross from one display to another.
struct Carried {
    app: usize,
    origin: (i32, i32),
    pos: (i32, i32),
    /// A click without moving is not a drag.
    moved: bool,
}

struct View {
    hwnd: HWND,
    monitor: Monitor,
    background: Canvas,
    /// Wallpaper, zones and panel already drawn. The island is painted on top without
    /// redoing this, so its animation stays smooth even on a 4K display.
    base: Canvas,
    base_dirty: bool,
    canvas: Canvas,
    island: Island,
    widths: (i32, i32),
    model: Model,
    buttons: Vec<(Rect, Button)>,
    pointer: Option<(i32, i32)>,
}

struct Editor {
    main_window: HWND,
    views: Vec<View>,
    gap: i32,
    ctrl: bool,
    /// Last display that was used: Ctrl+Z and "Undo" act there.
    last_view: usize,
    apps: Vec<App>,
    initial_slots: Vec<Option<Slot>>,
    carried: Option<Carried>,
}

thread_local! {
    static EDITOR: RefCell<Option<Editor>> = const { RefCell::new(None) };
    static RESULT: RefCell<Saved> = RefCell::default();
}

fn with_state<T>(f: impl FnOnce(&mut Editor) -> T) -> Option<T> {
    EDITOR.with(|e| e.try_borrow_mut().ok()?.as_mut().map(f))
}

pub fn is_open() -> bool {
    EDITOR.with(|e| e.try_borrow().map_or(true, |e| e.is_some()))
}

pub fn take_result() -> Saved {
    RESULT.with(|r| std::mem::take(&mut *r.borrow_mut()))
}

pub fn register_class() {
    unsafe {
        let c = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: GetModuleHandleW(None).unwrap_or_default().into(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassW(&c);
    }
}

pub fn bring_to_front() {
    if let Some(h) = with_state(|e| e.views[0].hwnd) {
        let _ = unsafe { SetForegroundWindow(h) };
    }
}

pub fn open(main_window: HWND, monitors: &[Monitor], cfg: &Config, apps: Vec<App>) {
    let mut views = Vec::new();
    for m in monitors {
        // Wallpaper first, while our own windows do not exist yet.
        let (width, height) = (m.total.width(), m.total.height());
        let (Some(background), Some(base), Some(canvas)) = (
            background::paint(m, monitors),
            Canvas::new(width, height),
            Canvas::new(width, height),
        ) else {
            continue;
        };
        let area = m.work.shift_by(-m.total.izq, -m.total.top);
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                CLASS,
                w!("JetTab: draw zones"),
                WS_POPUP,
                m.total.izq,
                m.total.top,
                m.total.width(),
                m.total.height(),
                HWND::default(),
                HMENU::default(),
                GetModuleHandleW(None).unwrap_or_default(),
                None,
            )
        };
        let Ok(hwnd) = hwnd else { continue };
        views.push(View {
            hwnd,
            model: Model::new(area, cfg.zones(&m.key), m.scale),
            monitor: m.clone(),
            background,
            widths: island::measure(&canvas, apps.len(), m.scale),
            base,
            base_dirty: true,
            canvas,
            island: Island::default(),
            buttons: Vec::new(),
            pointer: None,
        });
    }
    if views.is_empty() {
        return;
    }
    // Focus goes to the display where the mouse is.
    let mut p = POINT::default();
    let _ = unsafe { GetCursorPos(&mut p) };
    let last_view = views
        .iter()
        .position(|v| v.monitor.total.contains(p.x, p.y))
        .unwrap_or(0);
    let hwnds: Vec<HWND> = views.iter().map(|v| v.hwnd).collect();
    let gap = cfg.gap;
    EDITOR.with(|e| {
        *e.borrow_mut() = Some(Editor {
            main_window,
            views,
            gap,
            ctrl: false,
            last_view,
            initial_slots: apps.iter().map(|a| a.slot.clone()).collect(),
            apps,
            carried: None,
        });
    });
    unsafe {
        for h in &hwnds {
            let _ = ShowWindow(*h, SW_SHOWNOACTIVATE);
        }
        let _ = SetForegroundWindow(hwnds[last_view]);
        let _ = SetFocus(hwnds[last_view]);
    }
}

pub fn close() {
    // Take the state out before destroying, because destroying calls `window_proc` again.
    if let Some(e) = EDITOR.with(|e| e.borrow_mut().take()) {
        for v in &e.views {
            let _ = unsafe { DestroyWindow(v.hwnd) };
        }
    }
}

fn key_down(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(i32::from(vk.0)) < 0 }
}

impl Editor {
    fn index_of(&self, h: HWND) -> Option<usize> {
        self.views.iter().position(|v| v.hwnd == h)
    }

    fn drawing(&self) -> bool {
        self.views.iter().any(|v| v.model.busy())
    }

    /// Redraws a whole display.
    fn mark_dirty(&mut self, i: usize) {
        let v = &mut self.views[i];
        v.base_dirty = true;
        if !v.hwnd.is_invalid() {
            let _ = unsafe { InvalidateRect(v.hwnd, None, false) };
        }
    }

    fn repaint(&mut self) {
        for i in 0..self.views.len() {
            self.mark_dirty(i);
        }
    }

    /// Refreshes only one region, without redoing the zones.
    fn refresh(&self, i: usize, r: Rect) {
        let r = RECT {
            left: r.izq,
            top: r.top,
            right: r.der,
            bottom: r.bottom,
        };
        let h = self.views[i].hwnd;
        if !h.is_invalid() {
            let _ = unsafe { InvalidateRect(h, Some(&r), false) };
        }
    }

    // ---------------------------------------------------------------- the app island

    fn shows_panel(&self) -> bool {
        !self.ctrl && !self.drawing()
    }

    fn arrangement(&self, i: usize) -> Arrangement {
        let v = &self.views[i];
        let (k, n) = (v.monitor.scale, self.apps.len());
        island::lay_out(n, v.model.area, k, v.island.t, v.widths)
    }

    fn in_island(&self, i: usize, x: i32, y: i32) -> bool {
        self.shows_panel() && self.arrangement(i).bounds.contains(x, y)
    }

    /// App of the island under the mouse.
    fn app_at(&self, i: usize) -> Option<usize> {
        let (x, y) = self.views[i].pointer?;
        if !self.views[i].island.opened || !self.in_island(i, x, y) {
            return None;
        }
        self.arrangement(i)
            .cells
            .iter()
            .position(|c| c.contains(x, y))
    }

    /// Opens or closes each island depending on where the mouse is.
    fn update_islands(&mut self) {
        let carrying = self.carried.as_ref().is_some_and(|l| l.moved);
        for i in 0..self.views.len() {
            let inside = self.views[i]
                .pointer
                .is_some_and(|(x, y)| self.in_island(i, x, y));
            // It folds while carrying an app, to uncover the zones at the top.
            let v = &mut self.views[i];
            if v.island.open(inside && !carrying) && !v.hwnd.is_invalid() {
                unsafe { SetTimer(v.hwnd, TIMER_ISLAND, 15, None) };
            }
        }
    }

    /// One animation frame. Returns whether there is more to come.
    fn animate(&mut self, h: HWND) -> bool {
        let Some(i) = self.index_of(h) else {
            return false;
        };
        let before = self.arrangement(i).bounds;
        let continues = self.views[i].island.tick();
        let now = self.arrangement(i).bounds;
        let m = (4.0 * self.views[i].monitor.scale) as i32;
        // It grows from the center: the larger box always contains the smaller one.
        self.refresh(
            i,
            Rect::new(
                before.izq.min(now.izq) - m,
                before.top.min(now.top) - m,
                before.der.max(now.der) + m,
                before.bottom.max(now.bottom) + m,
            ),
        );
        continues
    }

    /// Pane of a zone, if it still exists.
    fn pane_of(&self, s: &Slot) -> Option<(usize, usize)> {
        let i = self.views.iter().position(|v| v.monitor.key == s.key)?;
        let c = self.views[i]
            .model
            .panes
            .iter()
            .position(|c| c.id == s.id)?;
        Some((i, c))
    }

    fn slot(&self, i: usize, c: usize) -> Slot {
        let v = &self.views[i];
        Slot {
            key: v.monitor.key.clone(),
            id: v.model.panes[c].id,
        }
    }

    fn app_of(&self, i: usize, c: usize) -> Option<usize> {
        self.apps
            .iter()
            .position(|a| a.slot.as_ref().and_then(|s| self.pane_of(s)) == Some((i, c)))
    }

    /// Display and pane where the carried app would land.
    fn carried_target(&self) -> Option<(usize, usize)> {
        let l = self.carried.as_ref().filter(|l| l.moved)?;
        let i = self
            .views
            .iter()
            .position(|v| v.monitor.total.contains(l.pos.0, l.pos.1))?;
        let t = self.views[i].monitor.total;
        let (x, y) = (l.pos.0 - t.izq, l.pos.1 - t.top);
        if self.in_island(i, x, y) {
            return None; // dropping it on the island means changing your mind
        }
        let rects: Vec<Rect> = self.views[i].model.panes.iter().map(|c| c.r).collect();
        under_point(&rects, x, y).map(|c| (i, c))
    }

    /// Gives a zone to the app. If another app was there, it gets the spot this one leaves.
    fn assign(&mut self, app: usize, (i, c): (usize, usize)) {
        let new = self.slot(i, c);
        if let Some(other) = self.app_of(i, c).filter(|o| *o != app) {
            self.apps[other].slot = self.apps[app].slot.take();
        }
        self.apps[app].slot = Some(new);
    }

    /// For a click: the selected zone or, if there is none, the first empty one.
    fn next_zone(&self) -> Option<(usize, usize)> {
        let selected = (0..self.views.len()).find_map(|i| Some((i, self.views[i].model.sel?)));
        selected.or_else(|| {
            let others = (0..self.views.len()).filter(|i| *i != self.last_view);
            std::iter::once(self.last_view)
                .chain(others)
                .flat_map(|i| (0..self.views[i].model.panes.len()).map(move |c| (i, c)))
                .find(|&(i, c)| self.app_of(i, c).is_none())
        })
    }

    fn move_carried(&mut self, pos: (i32, i32)) {
        let before = self.carried_target();
        let Some(l) = &mut self.carried else { return };
        let old = l.pos;
        l.pos = pos;
        let far = (pos.0 - l.origin.0).abs().max((pos.1 - l.origin.1).abs()) > 6;
        let starts = far && !l.moved;
        l.moved |= far;
        if !l.moved {
            return;
        }
        self.update_islands();
        let now = self.carried_target();
        if starts {
            return self.repaint();
        }
        if before != now {
            for (i, _) in before.into_iter().chain(now) {
                self.mark_dirty(i);
            }
        }
        for i in 0..self.views.len() {
            for p in [old, pos] {
                self.refresh(i, self.views[i].ghost(p));
            }
        }
    }

    fn drop_carried(&mut self) {
        let target = self.carried_target();
        let Some(l) = self.carried.take() else { return };
        if l.moved {
            match target {
                Some(d) => self.assign(l.app, d),
                None => self.apps[l.app].slot = None,
            }
        } else if self.apps[l.app]
            .slot
            .as_ref()
            .is_some_and(|s| self.pane_of(s).is_some())
        {
            self.apps[l.app].slot = None; // a second click removes it
        } else if let Some(d) = self.next_zone() {
            self.assign(l.app, d);
        }
        self.update_islands();
        self.repaint();
    }

    /// Slot of each app, ignoring zones that were deleted.
    fn slots(&self) -> Vec<Option<Slot>> {
        let alive = |a: &App| a.slot.clone().filter(|s| self.pane_of(s).is_some());
        self.apps.iter().map(alive).collect()
    }

    fn changed(&self) -> bool {
        self.views.iter().any(|v| v.model.changed()) || self.slots() != self.initial_slots
    }

    fn press(&mut self, h: HWND, x: i32, y: i32, ctrl: bool) -> Order {
        let Some(i) = self.index_of(h) else {
            return Order::Nothing;
        };
        self.ctrl = ctrl;
        self.last_view = i;
        if !ctrl {
            let b = self.views[i]
                .buttons
                .iter()
                .find(|(r, _)| r.contains(x, y))
                .map(|b| b.1);
            if let Some(b) = b {
                return self.button(b);
            }
            if self.in_island(i, x, y) {
                self.views[i].pointer = Some((x, y));
                if let Some(app) = self.app_at(i) {
                    let t = self.views[i].monitor.total;
                    let p = (x + t.izq, y + t.top);
                    self.carried = Some(Carried {
                        app,
                        origin: p,
                        pos: p,
                        moved: false,
                    });
                }
                return Order::Nothing;
            }
        }
        for (j, v) in self.views.iter_mut().enumerate() {
            if j != i {
                v.model.sel = None;
            }
        }
        self.views[i].model.press(x, y, ctrl, key_down(VK_MENU));
        Order::Repaint
    }

    fn button(&mut self, b: Button) -> Order {
        match b {
            Button::Save => return Order::Save,
            Button::Cancel => return Order::Exit,
            Button::Undo => self.views[self.last_view].model.undo(),
            Button::ClearAll => self.views[self.last_view].model.clear_all(),
        }
        Order::Repaint
    }

    fn move_to(&mut self, h: HWND, x: i32, y: i32, ctrl: bool, button: bool) {
        let Some(i) = self.index_of(h) else {
            return;
        };
        if self.carried.is_some() {
            let t = self.views[i].monitor.total;
            if button {
                self.move_carried((x + t.izq, y + t.top));
            } else {
                self.drop_carried(); // the button was released where we could not see it
            }
            return;
        }
        let before: Vec<_> = (0..self.views.len())
            .map(|j| (self.appearance(j), self.app_at(j)))
            .collect();
        self.ctrl = ctrl;
        for (j, v) in self.views.iter_mut().enumerate() {
            v.pointer = (j == i).then_some((x, y));
        }
        let free = key_down(VK_MENU);
        self.views[i].model.move_to(x, y, ctrl, button, free);
        self.update_islands();
        for (j, (before, app)) in before.iter().enumerate() {
            if self.appearance(j) != *before {
                self.mark_dirty(j);
            } else if self.app_at(j) != *app {
                self.refresh(j, self.arrangement(j).bounds);
            }
        }
    }

    /// Everything that changes how a display looks when the mouse moves. If it stays the
    /// same, redrawing would waste processor time.
    fn appearance(&self, i: usize) -> Appearance {
        let v = &self.views[i];
        let m = &v.model;
        let shows_panel = self.shows_panel();
        let pointer = v
            .pointer
            .filter(|&(x, y)| shows_panel && self.carried.is_none() && !self.in_island(i, x, y));
        Appearance {
            shows_panel,
            hovered: pointer.and_then(|(x, y)| m.hit_test(x, y)).map(|(c, _)| c),
            button: pointer.and_then(|(x, y)| {
                v.buttons
                    .iter()
                    .find(|(r, _)| r.contains(x, y))
                    .map(|b| b.1)
            }),
            panes: m.panes.clone(),
            guides: m.guides.clone(),
            sel: m.sel,
            stroke: match m.action {
                Action::Drawing { current, .. } => Some(current),
                _ => None,
            },
            swap_with: match m.action {
                Action::Moving { swap_with, .. } => swap_with,
                _ => None,
            },
            arriving: self
                .carried_target()
                .filter(|d| d.0 == i)
                .and_then(|d| Some((self.carried.as_ref()?.app, d.1))),
        }
    }

    fn on_key(&mut self, vk: VIRTUAL_KEY) -> Order {
        let i = self
            .views
            .iter()
            .position(|v| v.model.sel.is_some())
            .unwrap_or(self.last_view);
        match vk {
            VK_CONTROL if self.ctrl => return Order::Nothing, // key auto-repeat
            VK_CONTROL => self.ctrl = true,
            VK_RETURN => return Order::Save,
            VK_ESCAPE => {
                let mut had = self.carried.take().is_some();
                for v in &mut self.views {
                    had |= v.model.cancel();
                }
                if !had {
                    return Order::Exit;
                }
            }
            VK_DELETE | VK_BACK => self.views[i].model.delete(),
            VK_Z if self.ctrl || key_down(VK_CONTROL) => self.views[self.last_view].model.undo(),
            VIRTUAL_KEY(n @ 0x31..=0x39) => self.views[i].model.renumber(usize::from(n - 0x30)),
            VIRTUAL_KEY(n @ 0x61..=0x69) => self.views[i].model.renumber(usize::from(n - 0x60)),
            _ => return Order::Nothing,
        }
        self.repaint();
        Order::Nothing
    }

    fn release_ctrl(&mut self) {
        self.ctrl = false;
        for v in &mut self.views {
            if matches!(v.model.action, Action::Drawing { .. }) {
                v.model.release();
            }
        }
        self.repaint();
    }

    fn cursor(&self, h: HWND) -> PCWSTR {
        let Some(v) = self.index_of(h).map(|i| &self.views[i]) else {
            return IDC_ARROW;
        };
        if self.ctrl || matches!(v.model.action, Action::Drawing { .. }) {
            return IDC_CROSS;
        }
        if self.carried.is_some() {
            return IDC_HAND;
        }
        if let Some((x, y)) = v
            .pointer
            .filter(|&(x, y)| self.index_of(h).is_some_and(|i| self.in_island(i, x, y)))
        {
            let found = self.arrangement(self.index_of(h).unwrap_or(0));
            let over_app = v.island.opened && found.cells.iter().any(|c| c.contains(x, y));
            return if over_app { IDC_HAND } else { IDC_ARROW };
        }
        let edges = match (&v.model.action, v.pointer) {
            (Action::Resizing { edges, .. }, _) => *edges,
            (Action::Moving { .. }, _) => Edges::default(),
            (_, Some((x, y))) => {
                if v.buttons.iter().any(|(r, _)| r.contains(x, y)) {
                    return IDC_HAND;
                }
                match v.model.hit_test(x, y) {
                    Some((_, b)) => b,
                    None => return IDC_ARROW,
                }
            }
            _ => return IDC_ARROW,
        };
        match (edges.izq || edges.der, edges.top || edges.bottom) {
            (true, true) if edges.izq == edges.top => IDC_SIZENWSE,
            (true, true) => IDC_SIZENESW,
            (true, false) => IDC_SIZEWE,
            (false, true) => IDC_SIZENS,
            (false, false) => IDC_SIZEALL,
        }
    }

    /// Paints region `r` of a display: the finished zones and the island on top.
    fn paint(&mut self, i: usize, r: Rect) {
        if self.views[i].base_dirty {
            self.compose(i);
            self.views[i].base_dirty = false;
        }
        let v = &self.views[i];
        let k = v.monitor.scale;
        v.base.copy_region(v.canvas.hdc, r);
        if self.shows_panel() {
            let d = self.arrangement(i);
            if d.bounds.intersection(&r).area() > 0 {
                let number = |a: &App| Some(self.pane_of(a.slot.as_ref()?)?.1 + 1);
                let numbers: Vec<Option<usize>> = self.apps.iter().map(number).collect();
                let detail = island::Detail {
                    apps: &self.apps,
                    numbers: &numbers,
                    hovered: self.app_at(i),
                    carried: self.carried.as_ref().filter(|l| l.moved).map(|l| l.app),
                    has_zones: self.views.iter().any(|v| !v.model.panes.is_empty()),
                };
                island::paint(&v.canvas, &d, k, v.island.t, &detail);
            }
        }
        if let Some(l) = self.carried.as_ref().filter(|l| l.moved) {
            let f = v.ghost(l.pos);
            if f.intersection(&r).area() > 0 {
                let margin = |m: f32| {
                    let m = (m * k) as i32;
                    Rect::new(f.izq + m, f.top + m, f.der - m, f.bottom - m)
                };
                v.canvas.fill(margin(2.0), 18.0 * k, style::GLASS);
                v.canvas
                    .border(margin(2.0), 18.0 * k, style::EDGE, k, false);
                if let Some(icon) = &self.apps[l.app].icon {
                    v.canvas.icon(icon, margin(12.0));
                }
            }
        }
    }

    /// Paints everything except the island.
    fn compose(&mut self, i: usize) {
        let (sep, ctrl, busy) = (self.gap, self.ctrl, self.drawing());
        let Appearance {
            hovered, arriving, ..
        } = self.appearance(i);
        // App of each pane, to show its icon inside.
        let placed: Vec<Option<(Option<Rc<Icon>>, String)>> = (0..self.views[i].model.panes.len())
            .map(|c| {
                let incoming = arriving.filter(|l| l.1 == c).map(|l| l.0);
                let a = &self.apps[incoming.or_else(|| self.app_of(i, c))?];
                Some((a.icon.clone(), a.name.clone()))
            })
            .collect();
        let app = |c: usize| {
            let (icon, name) = placed.get(c)?.as_ref()?;
            Some((icon.as_deref(), name.as_str()))
        };
        let v = &mut self.views[i];
        let k = v.monitor.scale;
        let sep = (sep as f32 * k).round() as i32;
        let m = &v.model;
        let l = &v.base;
        v.background.copy_to(l.hdc, 0, 0);

        // Outside the work area (the taskbar) you cannot draw.
        let whole = Rect::new(0, 0, l.width, l.height);
        for r in [
            Rect {
                bottom: m.area.top,
                ..whole
            },
            Rect {
                top: m.area.bottom,
                ..whole
            },
            Rect {
                der: m.area.izq,
                ..whole
            },
            Rect {
                izq: m.area.der,
                ..whole
            },
        ] {
            if r.area() > 0 {
                l.fill(r, 0.0, 0xD80C_0C0C);
                if r.width() > r.height() && r.height() as f32 > 20.0 * k {
                    l.text("Taskbar", r, 14.0 * k, Weight::Normal, style::GRAY);
                }
            }
        }

        let size_text = |r: Rect| format!("{} × {}", r.width(), r.height());
        let (moved, original, swap_with) = match m.action {
            Action::Moving {
                pane,
                original,
                swap_with,
                ..
            } => (Some(pane), original, swap_with),
            _ => (None, Rect::default(), None),
        };
        if moved.is_some_and(|c| m.panes[c].r != original) {
            let r = with_gap(original, m.area, sep);
            // If there is a swap, the other pane will come to this spot.
            let n = swap_with.map_or(String::new(), |o| (o + 1).to_string());
            let text = if swap_with.is_some() {
                "moves here"
            } else {
                ""
            };
            let c = Content {
                title: &n,
                detail: text,
                app: swap_with.and_then(app),
            };
            style::zone(l, r, k, c, Look::Hole);
        }
        // Big ones first, so small overlapping ones stay visible.
        let mut order: Vec<usize> = (0..m.panes.len()).filter(|&c| Some(c) != moved).collect();
        order.sort_by_key(|&c| std::cmp::Reverse(m.panes[c].r.area()));
        for c in order {
            let r = m.panes[c].r;
            let visible = with_gap(r, m.area, sep);
            if Some(c) == swap_with {
                let n = moved.map_or(String::new(), |c| (c + 1).to_string());
                let c = Content {
                    title: &n,
                    detail: "goes here",
                    app: moved.and_then(app),
                };
                style::zone(l, visible, k, c, Look::Selected);
                continue;
            }
            let receives = arriving.is_some_and(|l| l.1 == c);
            let a = if receives || (m.sel == Some(c) && arriving.is_none()) {
                Look::Selected
            } else if hovered == Some(c) {
                Look::Hovered
            } else {
                Look::Normal
            };
            let detail = if receives {
                "goes here".into()
            } else {
                size_text(r)
            };
            let c = Content {
                title: &(c + 1).to_string(),
                detail: &detail,
                app: app(c),
            };
            style::zone(l, visible, k, c, a);
        }
        if let Some(c) = moved {
            let r = m.panes[c].r;
            let visible = with_gap(r, m.area, sep);
            if swap_with.is_some() {
                // Only the outline: what matters is seeing where each one ends up.
                l.border(visible, 8.0 * k, style::BLACK, 4.0 * k, false);
                l.border(visible, 8.0 * k, style::WHITE, 2.0 * k, false);
            } else {
                let c = Content {
                    title: &(c + 1).to_string(),
                    detail: &size_text(r),
                    app: app(c),
                };
                style::zone(l, visible, k, c, Look::Selected);
            }
        }
        if let Action::Drawing { current, .. } = m.action {
            if current.width() > 1 && current.height() > 1 {
                let n = (m.panes.len() + 1).to_string();
                let c = Content {
                    title: &n,
                    detail: &size_text(current),
                    app: None,
                };
                style::zone(l, current, k, c, Look::Selected);
            }
        }
        for g in &m.guides {
            let a = m.area;
            let (p, q) = match *g {
                Guide::Vertical(x) => ((x, a.top), (x, a.bottom)),
                Guide::Horizontal(y) => ((a.izq, y), (a.der, y)),
            };
            // White with a black edge: visible on any wallpaper.
            l.line(p, q, 0xA010_1010, 3.0 * k);
            l.line(p, q, style::WHITE, k);
        }

        // The panel hides while drawing or moving, so it never covers anything.
        v.buttons.clear();
        if !ctrl && !busy {
            v.buttons = panel(l, m.area, k, m.panes.is_empty(), v.pointer);
        }
    }
}

impl View {
    /// Space taken, on this display, by the icon that follows the mouse.
    fn ghost(&self, pos: (i32, i32)) -> Rect {
        let t = self.monitor.total;
        let (x, y) = (pos.0 - t.izq, pos.1 - t.top);
        let m = (36.0 * self.monitor.scale) as i32;
        Rect::new(x - m, y - m, x + m, y + m)
    }
}

/// Instructions and buttons. Returns where each button ended up.
fn panel(
    l: &Canvas,
    area: Rect,
    k: f32,
    empty: bool,
    pointer: Option<(i32, i32)>,
) -> Vec<(Rect, Button)> {
    let px = |v: f32| (v * k).round() as i32;
    let (line1, line2) = if empty {
        (
            "Hold Ctrl and drag the mouse to draw a zone",
            "Release Ctrl, then click the zone to move or resize it",
        )
    } else {
        (
            "Ctrl + drag: draw    ·    Drag a zone: move    ·    Drag its edges: resize",
            "Drop it on another to swap them  ·  1-9 sets its number  ·  Del removes it  ·  Alt turns off snapping",
        )
    };
    let buttons = [
        ("Save (Enter)", Button::Save),
        ("Undo", Button::Undo),
        ("Clear all", Button::ClearAll),
        ("Cancel (Esc)", Button::Cancel),
    ];
    let widths: Vec<i32> = buttons
        .iter()
        .map(|(t, _)| l.measure(t, 14.0 * k, Weight::Strong) + px(32.0))
        .collect();
    let row = widths.iter().sum::<i32>() + px(10.0) * (widths.len() as i32 - 1);
    let width = l
        .measure(line1, 17.0 * k, Weight::Strong)
        .max(l.measure(line2, 14.0 * k, Weight::Normal))
        .max(row)
        + px(48.0);
    let width = width.min(area.width() - px(16.0));
    let height = px(136.0);
    let x = area.center().0 - width / 2;
    let y = area.bottom - height - px(28.0);
    let pane = Rect::new(x, y, x + width, y + height);
    l.fill(pane, 22.0 * k, style::GLASS);
    l.border(pane, 22.0 * k, style::EDGE, k, false);
    let text_row = |a: f32, b: f32| Rect::new(x, y + px(a), x + width, y + px(b));
    l.text(
        line1,
        text_row(14.0, 40.0),
        16.0 * k,
        Weight::Strong,
        style::WHITE,
    );
    l.text(
        line2,
        text_row(40.0, 64.0),
        13.0 * k,
        Weight::Normal,
        style::GRAY,
    );

    let mut bx = area.center().0 - row / 2;
    let mut slots = Vec::new();
    for ((t, b), w) in buttons.into_iter().zip(widths) {
        let r = Rect::new(bx, y + px(78.0), bx + w, y + px(118.0));
        let hovered = pointer.is_some_and(|(x, y)| r.contains(x, y));
        let (background, weight) = match (b, hovered) {
            (Button::Save, false) => (0xE6FF_FFFF, style::BLACK),
            (Button::Save, true) => (style::WHITE, style::BLACK),
            (_, false) => (0x26FF_FFFF, style::WHITE),
            (_, true) => (0x52FF_FFFF, style::WHITE),
        };
        l.fill(r, 12.0 * k, background);
        l.text(t, r, 14.0 * k, Weight::Strong, weight);
        slots.push((r, b));
        bx += w + px(10.0);
    }
    slots
}

fn point(l: LPARAM) -> (i32, i32) {
    // Coordinates arrive as two signed 16-bit numbers.
    (i32::from(l.0 as i16), i32::from((l.0 >> 16) as i16))
}

fn save() {
    let data = with_state(|e| {
        let layouts = e
            .views
            .iter()
            .map(|v| MonitorResult {
                key: v.monitor.key.clone(),
                name: v.monitor.name.clone(),
                zones: v.model.zones(),
            })
            .collect();
        let apps = e.apps.iter().map(|a| a.window).zip(e.slots()).collect();
        (e.main_window, Saved { layouts, apps })
    });
    if let Some((main_window, r)) = data {
        RESULT.with(|x| *x.borrow_mut() = r);
        close();
        let _ = unsafe { PostMessageW(main_window, MSG_SAVED, WPARAM(0), LPARAM(0)) };
    }
}

fn exit(h: HWND) {
    if with_state(|e| e.changed()) == Some(true) {
        let r = unsafe {
            MessageBoxW(
                h,
                w!("You have unsaved changes. Exit and lose them?"),
                w!("JetTab"),
                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
            )
        };
        if r != IDYES {
            return;
        }
    }
    close();
}

unsafe extern "system" fn window_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let ctrl = w.0 & 0x0008 != 0; // MK_CONTROL
    let button = w.0 & 0x0001 != 0; // MK_LBUTTON
    let (x, y) = point(l);
    let order = match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            with_state(|e| {
                if let Some(i) = e.index_of(h) {
                    let r = from_rect(ps.rcPaint);
                    e.paint(i, r);
                    e.views[i].canvas.copy_region(dc, r);
                }
            });
            let _ = EndPaint(h, &ps);
            Some(Order::Nothing)
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_LBUTTONDOWN => {
            SetCapture(h);
            let _ = SetFocus(h);
            with_state(|e| e.press(h, x, y, ctrl))
        }
        WM_MOUSEMOVE => {
            with_state(|e| e.move_to(h, x, y, ctrl, button));
            if let Some(c) = with_state(|e| e.cursor(h)) {
                SetCursor(LoadCursorW(None, c).unwrap_or_default());
            }
            Some(Order::Nothing)
        }
        WM_LBUTTONUP => {
            with_state(|e| {
                if e.carried.is_some() {
                    return e.drop_carried();
                }
                if let Some(i) = e.index_of(h) {
                    e.views[i].model.release();
                }
                e.repaint();
            });
            let _ = ReleaseCapture();
            Some(Order::Nothing)
        }
        WM_TIMER if w.0 == TIMER_ISLAND => {
            if with_state(|e| e.animate(h)) != Some(true) {
                let _ = KillTimer(h, TIMER_ISLAND);
            }
            Some(Order::Nothing)
        }
        WM_SETCURSOR => {
            if let Some(c) = with_state(|e| e.cursor(h)) {
                SetCursor(LoadCursorW(None, c).unwrap_or_default());
            }
            return LRESULT(1);
        }
        WM_KEYDOWN => with_state(|e| e.on_key(VIRTUAL_KEY(w.0 as u16))),
        WM_KEYUP if w.0 == usize::from(VK_CONTROL.0) => {
            with_state(Editor::release_ctrl);
            Some(Order::Nothing)
        }
        // Alt turns off snapping: do not try to open a menu that does not exist.
        WM_SYSKEYDOWN | WM_SYSKEYUP if w.0 == usize::from(VK_MENU.0) => return LRESULT(0),
        // Alt+F4.
        WM_CLOSE => Some(Order::Exit),
        _ => return DefWindowProcW(h, msg, w, l),
    };
    match order.unwrap_or(Order::Nothing) {
        Order::Nothing => {}
        Order::Repaint => {
            with_state(Editor::repaint);
        }
        Order::Save => save(),
        Order::Exit => {
            let _ = ReleaseCapture();
            exit(h);
        }
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect::new(0, 0, 1000, 800);

    /// Editor without a window, with two halves and three apps.
    fn editor() -> Editor {
        assert!(crate::canvas::start_gdiplus());
        let zone = |id, r| Zone::from_pixels(id, r, AREA);
        let zones = [
            zone(1, Rect::new(0, 0, 500, 800)),
            zone(2, Rect::new(500, 0, 1000, 800)),
        ];
        let small = || Canvas::new(10, 10).unwrap();
        let view = View {
            hwnd: HWND::default(),
            monitor: Monitor {
                key: "M".into(),
                name: String::new(),
                total: AREA,
                work: AREA,
                scale: 1.0,
            },
            background: small(),
            base: small(),
            base_dirty: false,
            canvas: small(),
            island: Island::default(),
            widths: (120, 500),
            model: Model::new(AREA, &zones, 1.0),
            buttons: vec![(Rect::new(100, 700, 200, 740), Button::Save)],
            pointer: None,
        };
        let apps = ["one", "two", "three"].map(|n| App {
            window: HWND::default(),
            name: n.into(),
            icon: None,
            slot: None,
        });
        Editor {
            main_window: HWND::default(),
            views: vec![view],
            gap: 8,
            ctrl: false,
            last_view: 0,
            apps: apps.into(),
            initial_slots: vec![None; 3],
            carried: None,
        }
    }

    fn mouse(e: &mut Editor, p: (i32, i32), ctrl: bool, button: bool) {
        e.move_to(HWND::default(), p.0, p.1, ctrl, button);
    }

    /// Opens the island and returns the center of app `n`.
    fn open_island(e: &mut Editor, n: usize) -> (i32, i32) {
        mouse(e, (500, 30), false, false);
        assert!(e.views[0].island.opened);
        e.views[0].island.t = 1.0;
        let p = e.arrangement(0).cells[n].center();
        mouse(e, p, false, false);
        assert_eq!(e.app_at(0), Some(n));
        p
    }

    fn carry(e: &mut Editor, n: usize, a: (i32, i32)) {
        let p = open_island(e, n);
        e.press(HWND::default(), p.0, p.1, false);
        mouse(e, a, false, true);
        e.views[0].island.t = 0.0;
        mouse(e, a, false, true);
        e.drop_carried();
    }

    fn ids(e: &Editor) -> Vec<Option<u32>> {
        e.slots().into_iter().map(|s| s.map(|s| s.id)).collect()
    }

    /// Moving the mouse without changing anything must not redraw: it used to take
    /// almost a full core just to move the cursor around.
    #[test]
    fn redraws_only_when_something_changes() {
        let mut e = editor();
        let mut redraws = |p, ctrl| {
            e.views[0].base_dirty = false;
            mouse(&mut e, p, ctrl, false);
            e.views[0].base_dirty
        };
        redraws((200, 300), false);
        assert!(!redraws((300, 450), false), "same zone");
        assert!(
            redraws((800, 300), false),
            "another zone: the highlight changes"
        );
        assert!(redraws((150, 720), false), "over a button: it lights up");
        assert!(redraws((200, 300), true), "Ctrl hides the panel");
        assert!(!redraws((900, 100), true), "with Ctrl and not drawing");
    }

    #[test]
    fn carry_apps_to_zones() {
        let mut e = editor();
        carry(&mut e, 0, (200, 400));
        assert_eq!(ids(&e), [Some(1), None, None]);
        assert!(e.changed() && !e.views[0].model.changed());
        carry(&mut e, 1, (800, 400));
        // Onto a taken one: they swap. With no spot of its own, the other is left out.
        carry(&mut e, 0, (800, 400));
        assert_eq!(ids(&e), [Some(2), Some(1), None]);
        carry(&mut e, 2, (800, 400));
        assert_eq!(ids(&e), [None, Some(1), Some(2)]);
        // Back to the island: changed your mind.
        carry(&mut e, 2, (500, 25));
        assert_eq!(ids(&e), [None, Some(1), None]);
    }

    #[test]
    fn click_uses_the_selected_or_first_free() {
        let mut e = editor();
        let mut click = |n, sel| {
            e.views[0].model.sel = sel;
            let p = open_island(&mut e, n);
            e.press(HWND::default(), p.0, p.1, false);
            e.drop_carried();
            ids(&e)
        };
        assert_eq!(click(0, None), [Some(1), None, None]);
        assert_eq!(click(1, None), [Some(1), Some(2), None]);
        assert_eq!(
            click(2, None),
            [Some(1), Some(2), None],
            "nothing happens without a free zone"
        );
        assert_eq!(
            click(1, None),
            [Some(1), None, None],
            "a second click removes it"
        );
        assert_eq!(click(2, Some(0)), [None, None, Some(1)]);
    }

    #[test]
    fn deleting_a_zone_releases_its_app() {
        let mut e = editor();
        carry(&mut e, 0, (800, 400));
        e.views[0].model.sel = Some(1);
        e.views[0].model.delete();
        assert_eq!(ids(&e), [None, None, None]);
        // The new zone does not inherit the app of the deleted one.
        let m = &mut e.views[0].model;
        m.press(500, 0, true, false);
        m.move_to(1000, 800, true, true, false);
        m.release();
        assert_eq!((m.panes.len(), ids(&e)), (2, vec![None, None, None]));
    }
}
