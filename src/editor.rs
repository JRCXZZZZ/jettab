//! The full-screen editor: shows your wallpaper and lets you draw on it.
//!
//! There is one window per monitor. Each one turns mouse and keyboard into calls to
//! `Model` and paints the result. On save it tells the main window with `MSG_SAVED`,
//! which then collects the zones with `take_result`.

use crate::apps::App;
use crate::background;
use crate::canvas::{Canvas, Icon};
use crate::config::{Config, Layout};
use crate::engine::Slot;
use crate::island::{self, Arrangement, Island, Placement};
use crate::model::{Action, Edges, Guide, Model, Pane};
use crate::monitors::{from_rect, Monitor};
use crate::motion::{self, Motion};
use crate::panel;
use crate::plans::{self, Open, Plan, Shelf};
use crate::style::{self, Content, Look};
use crate::winctl;
use crate::zones::{under_point, with_gap, Rect};
use std::cell::RefCell;
use std::collections::BTreeMap;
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
const TIMER_MOTION: usize = 2;

#[derive(Default)]
pub struct Saved {
    /// What is in use now: the zones of every display, even unplugged ones.
    pub monitors: BTreeMap<String, Layout>,
    pub jetplans: BTreeMap<String, Shelf>,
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
    Save,
    Exit,
}

#[derive(PartialEq)]
struct Appearance {
    hovered: Option<usize>,
    panes: Vec<Pane>,
    guides: Vec<Guide>,
    sel: Option<usize>,
    stroke: Option<Rect>,
    swap_with: Option<usize>,
    /// App that would drop here, and on which pane.
    arriving: Option<(usize, usize)>,
    /// Pane being moved and the spot it left.
    left: Option<(usize, Rect)>,
    slots: Vec<Option<Slot>>,
}

/// The same for what floats on top: the panel and the island. They are small, so a change
/// here does not need the zones to be drawn again.
#[derive(PartialEq)]
struct Floating {
    shows_panel: bool,
    button: Option<Button>,
    app: Option<usize>,
    /// Plan under the mouse, whether the folder is open and which plans there are.
    plan: Option<(usize, bool)>,
    name: Option<usize>,
    naming: Option<Naming>,
    folder: bool,
    plans: (Option<usize>, Vec<bool>),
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
    /// Wallpaper and zones already drawn. The panel, the island and the animations are
    /// painted on top without redoing this, so they are cheap even on a 4K display.
    base: Canvas,
    base_dirty: bool,
    canvas: Canvas,
    island: Island,
    widths: (i32, i32),
    model: Model,
    buttons: Vec<(Rect, Button)>,
    pointer: Option<(i32, i32)>,
    /// Panes as they were last drawn, to notice which ones are new or gone.
    shown: Option<Vec<Shown>>,
    motions: Vec<Motion>,
    /// The panel and the closed island, already drawn. Their texts are the slowest thing
    /// to paint and they are the same in every frame of an animation.
    panel: Option<(PanelLook, Canvas, Buttons)>,
    closed_island: Option<(Option<usize>, Canvas)>,
    /// The panel moves up when the island is where it usually goes.
    panel_on_top: bool,
    /// Goes up with every change of plan: its zones are other zones, even with equal ids.
    round: u32,
    /// Apps and zones of this display when the plan was opened.
    initial_seats: Vec<(usize, u32)>,
}

/// Name of a plan while you write it.
#[derive(Clone, PartialEq)]
struct Naming {
    view: usize,
    plan: usize,
    text: String,
}

type Buttons = Vec<(Rect, Button)>;

/// What changes the look of the panel: no zones yet, and the button under the mouse.
type PanelLook = (bool, Option<Button>);

/// A pane at rest: enough to draw it again after it is gone.
struct Shown {
    id: u32,
    area: Rect,
    title: String,
    detail: String,
    app: Option<(Option<Rc<Icon>>, String)>,
    look: Look,
}

impl Shown {
    fn content(&self) -> Content<'_> {
        let app = self.app.as_ref();
        Content {
            title: &self.title,
            detail: &self.detail,
            app: app.map(|(icon, name)| (icon.as_deref(), name.as_str())),
        }
    }

    /// Draws it once, on its own, for the animation.
    fn motion(&self, appears: bool, k: f32) -> Option<Motion> {
        let m = (6.0 * k) as i32; // room for the edge
        let a = Rect::new(
            self.area.left - m,
            self.area.top - m,
            self.area.right + m,
            self.area.bottom + m,
        );
        let mut l = Canvas::new(a.width(), a.height())?;
        l.clear(0);
        let r = self.area.shift_by(-a.left, -a.top);
        style::body(&l, r, k, self.look);
        // The text only needs the center of the zone.
        let width = self.area.width().min((420.0 * k) as i32);
        let height = self.area.height().min((240.0 * k) as i32);
        let mut text = Canvas::new(width, height)?;
        text.clear(0);
        let (x, y) = ((width - r.width()) / 2, (height - r.height()) / 2);
        let r = Rect::new(x, y, x + r.width(), y + r.height());
        style::content(&text, r, k, self.content(), self.look);
        Some(Motion::new(
            self.id,
            appears,
            l,
            text,
            a,
            m + (10.0 * k) as i32,
        ))
    }
}

struct Editor {
    main_window: HWND,
    views: Vec<View>,
    gap: i32,
    ctrl: bool,
    /// Last display that was used: Ctrl+Z and "Undo" act there.
    last_view: usize,
    apps: Vec<App>,
    carried: Option<Carried>,
    /// Off when Windows is set to show no animations.
    animated: bool,
    placement: Placement,
    /// Whether to show the panel with instructions.
    help: bool,
    /// The plans of every display.
    shelves: BTreeMap<String, Shelf>,
    initial_shelves: BTreeMap<String, Shelf>,
    /// Zones of the displays that are not plugged in now.
    unplugged: BTreeMap<String, Layout>,
    naming: Option<Naming>,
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
        let area = m.work.shift_by(-m.total.left, -m.total.top);
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                CLASS,
                w!("JetTab: draw zones"),
                WS_POPUP,
                m.total.left,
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
            widths: island::measure(&canvas, m.scale * cfg.island.size as f32),
            panel_on_top: false,
            round: 0,
            initial_seats: Vec::new(),
            base,
            base_dirty: true,
            canvas,
            island: Island::default(),
            buttons: Vec::new(),
            pointer: None,
            shown: None,
            motions: Vec::new(),
            panel: None,
            closed_island: None,
        });
    }
    if views.is_empty() {
        return;
    }
    for v in &mut views {
        let (area, k, n) = (v.model.area, v.monitor.scale, apps.len());
        v.panel_on_top = [0.0, 1.0].into_iter().any(|t| {
            let d = island::lay_out(n, area, k, t, v.widths, &cfg.island);
            panel::in_the_way(area, k, d.bounds)
        });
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
    let mut shelves = cfg.jetplans.clone();
    for m in monitors {
        shelves.entry(m.key.clone()).or_default();
    }
    EDITOR.with(|e| {
        *e.borrow_mut() = Some(Editor {
            main_window,
            views,
            gap,
            ctrl: false,
            last_view,
            apps,
            carried: None,
            animated: motion::allowed(),
            placement: cfg.island,
            help: cfg.show_help,
            initial_shelves: shelves.clone(),
            shelves,
            unplugged: unplugged(&cfg.monitors, monitors),
            naming: None,
        });
    });
    with_state(|e| (0..e.views.len()).for_each(|i| e.settle(i)));
    unsafe {
        for h in &hwnds {
            let _ = ShowWindow(*h, SW_SHOWNOACTIVATE);
        }
        let _ = SetForegroundWindow(hwnds[last_view]);
        let _ = SetFocus(hwnds[last_view]);
    }
}

/// The layouts of the displays that are not in the list.
fn unplugged(all: &BTreeMap<String, Layout>, monitors: &[Monitor]) -> BTreeMap<String, Layout> {
    let gone = |key: &String| monitors.iter().all(|m| m.key != *key);
    let kept = all.iter().filter(|(key, _)| gone(key));
    kept.map(|(k, l)| (k.clone(), l.clone())).collect()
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
            left: r.left,
            top: r.top,
            right: r.right,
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
        island::lay_out(n, v.model.area, k, v.island.t, v.widths, &self.placement)
    }

    fn in_island(&self, i: usize, x: i32, y: i32) -> bool {
        self.shows_panel() && self.arrangement(i).bounds.contains(x, y)
    }

    /// App of the island under the mouse.
    fn app_at(&self, i: usize) -> Option<usize> {
        let (x, y) = self.views[i].pointer?;
        let island = &self.views[i].island;
        if !island.opened || island.folder || !self.in_island(i, x, y) {
            return None;
        }
        self.arrangement(i)
            .cells
            .iter()
            .position(|c| c.contains(x, y))
    }

    /// Plan of the folder under the mouse, and whether it is over its delete button.
    fn plan_at(&self, i: usize) -> Option<(usize, bool)> {
        let (x, y) = self.views[i].pointer?;
        let island = &self.views[i].island;
        // While the folder is still opening, a click would land on something unseen.
        if !island.folder || island.swap < 0.6 || !self.in_island(i, x, y) {
            return None;
        }
        let d = self.arrangement(i);
        (0..d.plans.len()).find_map(|p| {
            let there = self.shelf(i).list.get(p).is_some_and(|p| p.is_some());
            let delete = there && island::delete_button(d.plans[p], &d).contains(x, y);
            (delete || d.plans[p].contains(x, y)).then_some((p, delete))
        })
    }

    /// Plan whose name is under the mouse.
    fn name_at(&self, i: usize) -> Option<usize> {
        let (x, y) = self.views[i].pointer?;
        let island = &self.views[i].island;
        if !island.folder || island.swap < 0.6 || !self.in_island(i, x, y) {
            return None;
        }
        let d = self.arrangement(i);
        let list = &self.shelf(i).list;
        (0..d.plans.len()).find(|&p| {
            let there = list.get(p).is_some_and(|p| p.is_some());
            there && island::name_area(d.plans[p], &d).contains(x, y)
        })
    }

    /// Opens or closes each island depending on where the mouse is.
    fn update_islands(&mut self) {
        let carrying = self.carried.as_ref().is_some_and(|l| l.moved);
        for i in 0..self.views.len() {
            let inside = self.views[i]
                .pointer
                .is_some_and(|(x, y)| self.in_island(i, x, y));
            // Touching the folder opens it, and it stays open until the mouse leaves, or
            // until the name you are writing is ready.
            let inside = inside || self.naming.as_ref().is_some_and(|n| n.view == i);
            let on_folder = inside
                && self.views[i].island.t > 0.5
                && self.views[i]
                    .pointer
                    .is_some_and(|(x, y)| self.arrangement(i).folder.contains(x, y));
            // It folds while carrying an app, to uncover the zones at the top.
            let v = &mut self.views[i];
            let folder = inside && !carrying && (v.island.folder || on_folder);
            let turned = v.island.folder != folder;
            v.island.folder = folder;
            if (v.island.open(inside && !carrying) || turned) && !v.hwnd.is_invalid() {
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
        // The folder may have arrived under a mouse that is not moving.
        self.update_islands();
        let continues = continues || self.views[i].island.folder && self.views[i].island.swap < 1.0;
        let now = self.arrangement(i).bounds;
        let m = (4.0 * self.views[i].monitor.scale) as i32;
        // It grows from the center: the larger box always contains the smaller one.
        self.refresh(
            i,
            Rect::new(
                before.left.min(now.left) - m,
                before.top.min(now.top) - m,
                before.right.max(now.right) + m,
                before.bottom.max(now.bottom) + m,
            ),
        );
        continues
    }

    /// Starts the animation of the panes that were added or removed since the last drawing.
    fn notice_changes(&mut self, i: usize, now: Vec<Shown>) {
        let (busy, animated) = (self.drawing(), self.animated);
        let v = &mut self.views[i];
        if busy {
            // The pane may be moving already: show the real one right away.
            v.motions.retain(|m| !m.appears);
        }
        if let Some(before) = v.shown.take().filter(|_| animated && !busy) {
            let k = v.monitor.scale;
            let new = now.iter().filter(|n| before.iter().all(|b| b.id != n.id));
            let gone = before.iter().filter(|b| now.iter().all(|n| n.id != b.id));
            let started: Vec<Motion> = new
                .filter_map(|n| n.motion(true, k))
                .chain(gone.filter_map(|g| g.motion(false, k)))
                .collect();
            if !started.is_empty() {
                v.motions.retain(|m| started.iter().all(|s| s.id != m.id));
                v.motions.extend(started);
                if !v.hwnd.is_invalid() {
                    let every = motion::frame(&v.motions);
                    unsafe { SetTimer(v.hwnd, TIMER_MOTION, every, None) };
                }
            }
        }
        v.shown = Some(now);
    }

    /// One frame of the panes that are appearing or going away. Returns whether to go on.
    fn advance_motions(&mut self, h: HWND) -> bool {
        let Some(i) = self.index_of(h) else {
            return false;
        };
        let areas: Vec<Rect> = self.views[i].motions.iter().map(Motion::reach).collect();
        for r in areas {
            self.refresh(i, r);
        }
        let before = self.views[i].motions.len();
        self.views[i].motions.retain(|m| !m.finished());
        let left = self.views[i].motions.len();
        if left < before {
            self.mark_dirty(i); // from here on they are part of the still picture
        }
        left > 0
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
        let (x, y) = (l.pos.0 - t.left, l.pos.1 - t.top);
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

    /// Apps placed on a display, with their zone.
    fn seats(&self, i: usize) -> Vec<(usize, u32)> {
        let key = &self.views[i].monitor.key;
        let slots = self.slots().into_iter().enumerate();
        slots
            .filter_map(|(a, s)| s.filter(|s| s.key == *key).map(|s| (a, s.id)))
            .collect()
    }

    /// Whether the zones or the apps of a display changed since its plan was opened.
    fn edited(&self, i: usize) -> bool {
        let v = &self.views[i];
        v.model.changed() || self.seats(i) != v.initial_seats
    }

    fn changed(&self) -> bool {
        (0..self.views.len()).any(|i| self.edited(i)) || self.shelves != self.initial_shelves
    }

    // ------------------------------------------------------------------ the plans

    /// The plans of a display.
    fn shelf(&self, i: usize) -> &Shelf {
        &self.shelves[&self.views[i].monitor.key]
    }

    /// The plans as the folder shows them: the one in use, with what is on screen now.
    fn shown_shelf(&self, i: usize) -> Shelf {
        let mut shelf = self.shelf(i).clone();
        if let Some(plan) = shelf.active.and_then(|a| shelf.list[a].as_mut()) {
            plan.zones = self.views[i].model.zones();
        }
        shelf
    }

    fn shelf_mut(&mut self, i: usize) -> &mut Shelf {
        let key = self.views[i].monitor.key.clone();
        self.shelves.entry(key).or_default()
    }

    fn open_windows(&self) -> Vec<Open> {
        let window = |a: &App| Open {
            program: a.program.clone(),
            title: winctl::title(a.window),
            path: a.path.clone(),
        };
        self.apps.iter().map(window).collect()
    }

    /// Zones of every display as they are now.
    fn monitors(&self) -> BTreeMap<String, Layout> {
        let mut all = self.unplugged.clone();
        for v in &self.views {
            let zones = v.model.zones();
            if !zones.is_empty() {
                let display = v.monitor.name.clone();
                all.insert(v.monitor.key.clone(), Layout { display, zones });
            }
        }
        all
    }

    /// What a display shows now, as a plan. The closed programs keep the seat they had.
    fn captured(&self, i: usize) -> Plan {
        let before = self.shelf(i).current();
        let open = self.open_windows();
        let seat = |(a, zone): (usize, u32)| open[a].seat(zone);
        let mut plan = Plan {
            name: before.map_or(String::new(), |b| b.name.clone()),
            zones: self.views[i].model.zones(),
            apps: before.map_or(Vec::new(), |b| b.apps.clone()),
        };
        plan.reseat(&open, self.seats(i).into_iter().map(seat).collect());
        plan
    }

    /// Puts the changes in the plan in use, so they are not lost when going to another.
    fn keep_changes(&mut self, i: usize) {
        // The first plan comes from before there were plans, so it still has no apps.
        let bare = self.shelf(i).current().is_some_and(|p| p.apps.is_empty());
        let new = bare && !self.seats(i).is_empty();
        if self.edited(i) || new {
            let now = self.captured(i);
            let shelf = self.shelf_mut(i);
            if let Some(a) = shelf.active {
                shelf.list[a] = Some(now);
            }
        }
    }

    /// A click on box `p` of the folder of display `i`.
    fn click_plan(&mut self, i: usize, p: usize, delete: bool) {
        if delete {
            let shelf = self.shelf_mut(i);
            shelf.list[p] = None;
            if shelf.active == Some(p) {
                shelf.active = None;
            }
        } else if self.shelf(i).list[p].is_none() {
            // The one in use stays as it was saved: these changes go to the new one. But if
            // it never had apps, it keeps the ones that are in its zones now.
            let mut now = self.captured(i);
            now.name.clear();
            let open = self.open_windows();
            let shelf = self.shelf_mut(i);
            let before = shelf.active.and_then(|a| shelf.list[a].as_mut());
            if let Some(before) = before.filter(|p| p.apps.is_empty()) {
                before.reseat(&open, now.apps.clone());
            }
            shelf.list[p] = Some(now);
            shelf.active = Some(p);
            self.settle(i);
        } else if self.shelf(i).active != Some(p) {
            self.keep_changes(i);
            self.show_plan(i, p);
        }
    }

    fn start_naming(&mut self, i: usize, p: usize) {
        if let Some(plan) = &self.shelf(i).list[p] {
            self.naming = Some(Naming {
                view: i,
                plan: p,
                text: plan.name.clone(),
            });
        }
    }

    /// Keeps the name that was being written.
    fn end_naming(&mut self) {
        if let Some(n) = self.naming.take() {
            if let Some(plan) = &mut self.shelf_mut(n.view).list[n.plan] {
                plan.name = n.text.trim().to_string();
            }
        }
    }

    fn on_char(&mut self, c: char) {
        // Our font has no emoji, and those arrive in two halves anyway.
        if let Some(n) = self.naming.as_mut().filter(|_| !c.is_control()) {
            if n.text.chars().count() < plans::NAME {
                n.text.push(c);
            }
        }
    }

    fn show_plan(&mut self, i: usize, p: usize) {
        let Some(plan) = self.shelf(i).list[p].clone() else {
            return;
        };
        self.shelf_mut(i).active = Some(p);
        let seats = plan.seats(&self.open_windows());
        let key = self.views[i].monitor.key.clone();
        for (a, seat) in seats.into_iter().enumerate() {
            let here = self.apps[a].slot.as_ref().is_some_and(|s| s.key == key);
            if let Some(id) = seat {
                let key = key.clone();
                self.apps[a].slot = Some(Slot { key, id });
                // Coming from another display does not change the plan it had there.
                for v in &mut self.views {
                    v.initial_seats.retain(|s| s.0 != a);
                }
            } else if here {
                self.apps[a].slot = None;
            }
        }
        let v = &mut self.views[i];
        v.round += 1;
        v.model.load(&plan.zones);
        self.settle(i);
    }

    /// From here on, what a display shows counts as unchanged.
    fn settle(&mut self, i: usize) {
        let seats = self.seats(i);
        let v = &mut self.views[i];
        v.model.settle();
        v.initial_seats = seats;
    }

    /// Everything to save when pressing Enter.
    fn finished(&mut self) -> Saved {
        self.end_naming();
        for i in 0..self.views.len() {
            let drawn = !self.views[i].model.panes.is_empty();
            if self.shelf(i).is_empty() && drawn {
                let now = self.captured(i);
                let shelf = self.shelf_mut(i);
                shelf.list[0] = Some(now);
                shelf.active = Some(0);
            }
            self.keep_changes(i);
        }
        let windows = self.apps.iter().map(|a| a.window);
        Saved {
            monitors: self.monitors(),
            jetplans: self.shelves.clone(),
            apps: windows.zip(self.slots()).collect(),
        }
    }

    fn press(&mut self, h: HWND, x: i32, y: i32, ctrl: bool) -> Order {
        let Some(i) = self.index_of(h) else {
            return Order::Nothing;
        };
        self.end_naming();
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
                if let Some(plan) = self.name_at(i) {
                    self.start_naming(i, plan);
                    return Order::Nothing;
                }
                if let Some((plan, delete)) = self.plan_at(i) {
                    self.click_plan(i, plan, delete);
                    return Order::Nothing;
                }
                if let Some(app) = self.app_at(i) {
                    let t = self.views[i].monitor.total;
                    let p = (x + t.left, y + t.top);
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
        Order::Nothing
    }

    fn button(&mut self, b: Button) -> Order {
        match b {
            Button::Save => return Order::Save,
            Button::Cancel => return Order::Exit,
            Button::Undo => self.views[self.last_view].model.undo(),
            Button::ClearAll => self.views[self.last_view].model.clear_all(),
        }
        Order::Nothing
    }

    fn move_to(&mut self, h: HWND, x: i32, y: i32, ctrl: bool, button: bool) {
        let Some(i) = self.index_of(h) else {
            return;
        };
        if self.carried.is_some() {
            let t = self.views[i].monitor.total;
            if button {
                self.move_carried((x + t.left, y + t.top));
            } else {
                self.drop_carried(); // the button was released where we could not see it
            }
            return;
        }
        self.update(|e| {
            e.ctrl = ctrl;
            for (j, v) in e.views.iter_mut().enumerate() {
                v.pointer = (j == i).then_some((x, y));
            }
            let free = key_down(VK_MENU);
            e.views[i].model.move_to(x, y, ctrl, button, free);
        });
    }

    /// Everything that changes how a display looks when the mouse moves. If it stays the
    /// same, redrawing would waste processor time.
    fn appearance(&self, i: usize) -> Appearance {
        let v = &self.views[i];
        let m = &v.model;
        let pointer = self.free_pointer(i);
        Appearance {
            hovered: pointer.and_then(|(x, y)| m.hit_test(x, y)).map(|(c, _)| c),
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
            left: match m.action {
                Action::Moving { pane, original, .. } => Some((pane, original)),
                _ => None,
            },
            slots: self.apps.iter().map(|a| a.slot.clone()).collect(),
        }
    }

    fn floating(&self, i: usize) -> Floating {
        let buttons = &self.views[i].buttons;
        let button = self.free_pointer(i).and_then(|(x, y)| {
            let b = buttons.iter().find(|(r, _)| r.contains(x, y));
            b.map(|b| b.1)
        });
        Floating {
            shows_panel: self.shows_panel(),
            button,
            app: self.app_at(i),
            plan: self.plan_at(i),
            name: self.name_at(i),
            naming: self.naming.clone().filter(|n| n.view == i),
            folder: self.views[i].island.folder,
            plans: (
                self.shelf(i).active,
                self.shelf(i).list.iter().map(|p| p.is_some()).collect(),
            ),
        }
    }

    /// The mouse, when it is free to act on the zones of this display.
    fn free_pointer(&self, i: usize) -> Option<(i32, i32)> {
        let free = self.shows_panel() && self.carried.is_none();
        self.views[i]
            .pointer
            .filter(|&(x, y)| free && !self.in_island(i, x, y))
    }

    /// Makes a change and draws again only what now looks different.
    fn update<T>(&mut self, change: impl FnOnce(&mut Self) -> T) -> T {
        let all = 0..self.views.len();
        let look = |e: &Self, i| (e.appearance(i), e.floating(i));
        let before: Vec<_> = all.clone().map(|i| look(self, i)).collect();
        let result = change(self);
        self.update_islands();
        for (i, (zones, floating)) in all.zip(before) {
            if self.appearance(i) != zones {
                self.mark_dirty(i);
            } else if self.floating(i) != floating {
                self.refresh(i, self.views[i].panel_area());
                let (b, m) = (self.arrangement(i).bounds, self.views[i].border());
                self.refresh(
                    i,
                    Rect::new(b.left - m, b.top - m, b.right + m, b.bottom + m),
                );
            }
        }
        result
    }

    fn on_key(&mut self, vk: VIRTUAL_KEY) -> Order {
        if let Some(n) = &mut self.naming {
            // The letters arrive on their own, in `on_char`.
            match vk {
                VK_RETURN => self.end_naming(),
                VK_ESCAPE => self.naming = None,
                VK_BACK => {
                    n.text.pop();
                }
                _ => {}
            }
            return Order::Nothing;
        }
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
                if had {
                    self.repaint(); // the icon that followed the mouse is gone
                }
                for v in &mut self.views {
                    had |= v.model.cancel();
                }
                if !had {
                    return Order::Exit;
                }
            }
            VK_DELETE | VK_BACK => self.views[i].model.delete(),
            VK_Z if self.ctrl || key_down(VK_CONTROL) => self.views[self.last_view].model.undo(),
            VK_X if self.ctrl || key_down(VK_CONTROL) => {
                // Clears the display you are looking at, which is the one with the mouse.
                let here = self.views.iter().position(|v| v.pointer.is_some());
                self.last_view = here.unwrap_or(self.last_view); // Ctrl+Z brings it back
                self.views[self.last_view].model.clear_all();
            }
            VIRTUAL_KEY(n @ 0x31..=0x39) => self.views[i].model.renumber(usize::from(n - 0x30)),
            VIRTUAL_KEY(n @ 0x61..=0x69) => self.views[i].model.renumber(usize::from(n - 0x60)),
            _ => return Order::Nothing,
        }
        Order::Nothing
    }

    fn release_ctrl(&mut self) {
        self.ctrl = false;
        for v in &mut self.views {
            if matches!(v.model.action, Action::Drawing { .. }) {
                v.model.release();
            }
        }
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
            if self.name_at(self.index_of(h).unwrap_or(0)).is_some() {
                return IDC_IBEAM;
            }
            let found = self.arrangement(self.index_of(h).unwrap_or(0));
            let on_app = !v.island.folder && found.cells.iter().any(|c| c.contains(x, y));
            let on_plan = v.island.folder && found.plans.iter().any(|c| c.contains(x, y));
            return if v.island.opened && (on_app || on_plan) {
                IDC_HAND
            } else {
                IDC_ARROW
            };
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
        match (edges.left || edges.right, edges.top || edges.bottom) {
            (true, true) if edges.left == edges.top => IDC_SIZENWSE,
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
        let shows_panel = self.shows_panel();
        let v = &mut self.views[i];
        let k = v.monitor.scale;
        v.base.copy_region(v.canvas.hdc, r);
        for m in &v.motions {
            if m.reach().intersection(&r).area() > 0 {
                m.paint(&v.canvas);
            }
        }
        // The panel hides while drawing or moving, so it never covers anything.
        if !shows_panel || !self.help {
            v.buttons.clear();
        } else if v.panel_area().intersection(&r).area() > 0 {
            v.paint_panel();
        }
        if self.shows_panel() {
            let d = self.arrangement(i);
            if d.bounds.intersection(&r).area() > 0 {
                let number = |a: &App| Some(self.pane_of(a.slot.as_ref()?)?.1 + 1);
                let numbers: Vec<Option<usize>> = self.apps.iter().map(number).collect();
                let (shelf, area) = (self.shown_shelf(i), self.views[i].model.area);
                let detail = island::Detail {
                    apps: &self.apps,
                    numbers: &numbers,
                    hovered: self.app_at(i),
                    carried: self.carried.as_ref().filter(|l| l.moved).map(|l| l.app),
                    has_zones: self.views.iter().any(|v| !v.model.panes.is_empty()),
                    folder: island::Folder {
                        plans: &shelf.list,
                        active: shelf.active,
                        shape: (area.width(), area.height()),
                        swap: self.views[i].island.swap,
                        hovered: self.plan_at(i),
                        naming: self
                            .naming
                            .as_ref()
                            .filter(|n| n.view == i)
                            .map(|n| (n.plan, &*n.text)),
                        over_name: self.name_at(i),
                    },
                };
                let (carried, m) = (detail.carried, self.views[i].border());
                let v = &mut self.views[i];
                if v.island.t != 0.0 {
                    island::paint(&v.canvas, &d, v.island.t, &detail);
                } else {
                    let b = d.bounds;
                    let b = Rect::new(b.left - m, b.top - m, b.right + m, b.bottom + m);
                    if v.closed_island.as_ref().is_none_or(|c| c.0 != carried) {
                        if let Some(mut l) = Canvas::new(b.width(), b.height()) {
                            l.clear(0);
                            island::paint(&l, &d.shifted(-b.left, -b.top), 0.0, &detail);
                            v.closed_island = Some((carried, l));
                        }
                    }
                    if let Some((_, l)) = &v.closed_island {
                        let own = Rect::new(0, 0, l.width, l.height);
                        v.canvas.blend(l, own, (b.left, b.top), 255);
                    }
                }
            }
        }
        let v = &self.views[i];
        if let Some(l) = self.carried.as_ref().filter(|l| l.moved) {
            let f = v.ghost(l.pos);
            if f.intersection(&r).area() > 0 {
                let margin = |m: f32| {
                    let m = (m * k) as i32;
                    Rect::new(f.left + m, f.top + m, f.right - m, f.bottom - m)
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

    /// Paints the wallpaper and the zones, without anything that floats on top.
    fn compose(&mut self, i: usize) {
        let sep = self.gap;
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
        let k = self.views[i].monitor.scale;
        let sep = (sep as f32 * k).round() as i32;
        let size_text = |r: Rect| format!("{} × {}", r.width(), r.height());
        let round = self.views[i].round * 100_000;
        let model = &self.views[i].model;
        let now = (model.panes.iter().zip(&placed).enumerate())
            .map(|(c, (pane, app))| Shown {
                id: round + pane.id,
                area: with_gap(pane.r, model.area, sep),
                title: (c + 1).to_string(),
                detail: size_text(pane.r),
                app: app.clone(),
                look: if model.sel == Some(c) {
                    Look::Selected
                } else {
                    Look::Normal
                },
            })
            .collect();
        self.notice_changes(i, now);
        let v = &mut self.views[i];
        let m = &v.model;
        let l = &v.base;
        v.background.copy_to(l.hdc, 0, 0);

        style::outside(l, m.area, k);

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
        let mut order: Vec<usize> = (0..m.panes.len())
            .filter(|&c| Some(c) != moved)
            // The ones still appearing are painted on top, frame by frame.
            .filter(|&c| {
                !v.motions
                    .iter()
                    .any(|o| o.appears && o.id == round + m.panes[c].id)
            })
            .collect();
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
                Guide::Horizontal(y) => ((a.left, y), (a.right, y)),
            };
            // White with a black edge: visible on any wallpaper.
            l.line(p, q, 0xA010_1010, 3.0 * k);
            l.line(p, q, style::WHITE, k);
        }
    }
}

impl View {
    fn paint_panel(&mut self) {
        let strip = self.panel_area();
        let pointer = self.pointer;
        let over = |all: &[(Rect, Button)]| {
            let (x, y) = pointer?;
            all.iter().find(|(r, _)| r.contains(x, y)).map(|b| b.1)
        };
        let empty = self.model.panes.is_empty();
        // Where the buttons are only depends on the text of the panel.
        let known = self.panel.as_ref().filter(|p| p.0 .0 == empty);
        let look = (empty, known.and_then(|p| over(&p.2)));
        if self.panel.as_ref().is_none_or(|p| p.0 != look) {
            let Some(mut l) = Canvas::new(strip.width(), strip.height()) else {
                return;
            };
            l.clear(0);
            let own = Rect::new(0, 0, strip.width(), strip.height());
            let pointer = pointer.map(|(x, y)| (x - strip.left, y - strip.top));
            let mut buttons = help(&l, own, self.monitor.scale, look.0, pointer);
            for (r, _) in &mut buttons {
                *r = r.shift_by(strip.left, strip.top);
            }
            // The first time the buttons were still unknown: note which one was drawn lit.
            self.panel = Some(((look.0, over(&buttons)), l, buttons));
        }
        if let Some((_, l, buttons)) = &self.panel {
            let own = Rect::new(0, 0, l.width, l.height);
            self.canvas.blend(l, own, (strip.left, strip.top), 255);
            self.buttons.clone_from(buttons);
        }
    }

    /// Room for the outline of the island, which goes slightly past its box.
    fn border(&self) -> i32 {
        (2.0 * self.monitor.scale).ceil() as i32
    }

    /// Strip where the panel goes.
    fn panel_area(&self) -> Rect {
        panel::strip(self.model.area, self.monitor.scale, self.panel_on_top)
    }

    /// Space taken, on this display, by the icon that follows the mouse.
    fn ghost(&self, pos: (i32, i32)) -> Rect {
        let t = self.monitor.total;
        let (x, y) = (pos.0 - t.left, pos.1 - t.top);
        let m = (36.0 * self.monitor.scale) as i32;
        Rect::new(x - m, y - m, x + m, y + m)
    }
}

/// Instructions and buttons. Returns where each button ended up.
fn help(l: &Canvas, area: Rect, k: f32, empty: bool, pointer: Option<(i32, i32)>) -> Buttons {
    let lines = if empty {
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
        ("Clear all (Ctrl+X)", Button::ClearAll),
        ("Cancel (Esc)", Button::Cancel),
    ];
    panel::paint(l, area, k, lines, &buttons, pointer)
}

fn point(l: LPARAM) -> (i32, i32) {
    // Coordinates arrive as two signed 16-bit numbers.
    (i32::from(l.0 as i16), i32::from((l.0 >> 16) as i16))
}

fn save() {
    let data = with_state(|e| (e.main_window, e.finished()));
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
            with_state(|e| e.update(|e| e.press(h, x, y, ctrl)))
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
                    e.update(|e| e.views[i].model.release());
                }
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
        WM_TIMER if w.0 == TIMER_MOTION => {
            if with_state(|e| e.advance_motions(h)) != Some(true) {
                let _ = KillTimer(h, TIMER_MOTION);
            }
            Some(Order::Nothing)
        }
        WM_SETCURSOR => {
            if let Some(c) = with_state(|e| e.cursor(h)) {
                SetCursor(LoadCursorW(None, c).unwrap_or_default());
            }
            return LRESULT(1);
        }
        WM_KEYDOWN => with_state(|e| e.update(|e| e.on_key(VIRTUAL_KEY(w.0 as u16)))),
        WM_CHAR => {
            if let Some(c) = char::from_u32(w.0 as u32) {
                with_state(|e| e.update(|e| e.on_char(c)));
            }
            Some(Order::Nothing)
        }
        WM_KEYUP if w.0 == usize::from(VK_CONTROL.0) => {
            with_state(|e| e.update(Editor::release_ctrl));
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
    use crate::zones::Zone;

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
            shown: None,
            motions: Vec::new(),
            panel: None,
            closed_island: None,
            panel_on_top: false,
            round: 0,
            initial_seats: Vec::new(),
        };
        let apps = ["one", "two", "three"].map(|n| App {
            window: HWND::default(),
            name: n.into(),
            icon: None,
            program: format!("{n}.exe"),
            path: format!("C:\\{n}.exe"),
            slot: None,
        });
        Editor {
            main_window: HWND::default(),
            views: vec![view],
            gap: 8,
            ctrl: false,
            last_view: 0,
            apps: apps.into(),
            carried: None,
            animated: true,
            placement: Placement::default(),
            help: true,
            shelves: BTreeMap::from([("M".into(), Shelf::default())]),
            initial_shelves: BTreeMap::from([("M".into(), Shelf::default())]),
            unplugged: BTreeMap::new(),
            naming: None,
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

    #[test]
    fn ctrl_x_clears_the_display_with_the_mouse() {
        let mut e = editor();
        let mut second = editor().views.remove(0);
        second.monitor.key = "N".into();
        e.views.push(second);
        e.views[1].pointer = Some((10, 10));
        e.ctrl = true;
        e.on_key(VK_X);
        let count = |e: &Editor| [0, 1].map(|i| e.views[i].model.panes.len());
        assert_eq!(count(&e), [2, 0]);
        e.on_key(VK_Z);
        assert_eq!(count(&e), [2, 2], "Ctrl+Z brings them back");
        e.ctrl = false;
        e.on_key(VK_X);
        assert_eq!(count(&e), [2, 2], "X on its own does nothing");
    }

    #[test]
    fn only_new_or_gone_panes_move() {
        let mut e = editor();
        let moving = |e: &Editor| -> Vec<(u32, bool)> {
            let m = &e.views[0].motions;
            m.iter().map(|m| (m.id, m.appears)).collect()
        };
        e.compose(0);
        assert!(
            moving(&e).is_empty(),
            "opening the editor is not adding zones"
        );
        e.views[0].model.sel = Some(0);
        e.views[0].model.renumber(2);
        e.compose(0);
        assert!(
            moving(&e).is_empty(),
            "changing the number does not move anything"
        );
        e.views[0].model.delete();
        e.compose(0);
        assert_eq!(moving(&e), [(1, false)]);
        e.views[0].model.undo();
        e.compose(0);
        assert_eq!(moving(&e), [(1, true)], "coming back replaces going away");
        // Grabbing a pane shows the real one at once.
        e.views[0].model.press(200, 300, false, false);
        e.compose(0);
        assert!(moving(&e).is_empty());
        e.views[0].model.release();
        e.animated = false;
        e.views[0].model.clear_all();
        e.compose(0);
        assert!(moving(&e).is_empty(), "Windows says no animations");
    }

    /// Zone of each app and number of zones on screen.
    fn state(e: &Editor) -> (Vec<Option<u32>>, usize) {
        (ids(e), e.views[0].model.panes.len())
    }

    #[test]
    fn each_plan_keeps_its_own_zones_and_apps() {
        let mut e = editor();
        carry(&mut e, 0, (200, 400));
        e.click_plan(0, 0, false); // the plus sign keeps what is on screen
        assert_eq!(e.shelf(0).active, Some(0));
        // The second one starts as a copy, and changing it does not touch the first.
        e.click_plan(0, 1, false);
        carry(&mut e, 0, (800, 400));
        carry(&mut e, 1, (200, 400));
        let second = state(&e);
        assert_eq!(second, (vec![Some(2), Some(1), None], 2));
        e.click_plan(0, 0, false);
        assert_eq!(state(&e), (vec![Some(1), None, None], 2));
        e.click_plan(0, 1, false);
        assert_eq!(state(&e), second, "the changes were not lost on the way");
        // Another drawing in the first one.
        e.click_plan(0, 0, false);
        e.views[0].model.clear_all();
        e.click_plan(0, 1, false);
        assert_eq!(state(&e), second);
        e.click_plan(0, 0, false);
        assert_eq!(state(&e), (vec![None, None, None], 0));
    }

    #[test]
    fn deleting_a_plan_leaves_the_screen_alone() {
        let mut e = editor();
        e.click_plan(0, 0, false);
        e.click_plan(0, 0, true);
        assert_eq!((e.shelf(0).active, state(&e).1), (None, 2));
        assert!(e.shelf(0).is_empty());
        // Saving without any plan makes the first one, so nothing is ever lost.
        let saved = e.finished();
        let shelf = &saved.jetplans["M"];
        assert_eq!(shelf.active, Some(0));
        assert_eq!(shelf.current().unwrap().zones, saved.monitors["M"].zones);
    }

    #[test]
    fn the_folder_opens_and_closes_with_the_mouse() {
        let mut e = editor();
        open_island(&mut e, 0);
        let folder = e.arrangement(0).folder.center();
        mouse(&mut e, folder, false, false);
        assert!(e.views[0].island.folder && e.app_at(0).is_none());
        e.views[0].island.swap = 1.0;
        // On the way to the boxes it stays open.
        let first = e.arrangement(0).plans[0].center();
        mouse(&mut e, first, false, false);
        assert_eq!(e.plan_at(0), Some((0, false)));
        e.press(HWND::default(), first.0, first.1, false);
        assert_eq!(e.shelf(0).active, Some(0));
        // Out of the island, the apps are back.
        mouse(&mut e, (500, 700), false, false);
        assert!(!e.views[0].island.folder);
    }

    #[test]
    fn a_first_plan_without_apps_gets_them() {
        let mut e = editor();
        e.click_plan(0, 0, false);
        carry(&mut e, 0, (200, 400));
        e.click_plan(0, 1, false);
        carry(&mut e, 0, (800, 400));
        e.click_plan(0, 0, false);
        assert_eq!(ids(&e), [Some(1), None, None]);
        // From then on, the plus sign leaves the one in use as it was saved.
        carry(&mut e, 0, (800, 400));
        e.click_plan(0, 2, false);
        e.click_plan(0, 0, false);
        assert_eq!(ids(&e), [Some(1), None, None]);
    }

    #[test]
    fn each_display_has_its_own_plans() {
        let mut e = editor();
        let mut second = editor().views.remove(0);
        second.monitor.key = "N".into();
        e.views.push(second);
        e.shelves.insert("N".into(), Shelf::default());
        let slot = |key: &str, id| {
            Some(Slot {
                key: key.into(),
                id,
            })
        };
        e.apps[0].slot = slot("M", 1);
        e.apps[1].slot = slot("N", 1);
        e.click_plan(0, 0, false);
        assert_eq!(
            e.shelf(1),
            &Shelf::default(),
            "the other folder is still empty"
        );
        e.click_plan(1, 0, false);
        let programs = |e: &Editor, i| {
            let apps = &e.shelf(i).current().unwrap().apps;
            apps.iter().map(|s| s.program.clone()).collect::<Vec<_>>()
        };
        assert_eq!(
            (programs(&e, 0), programs(&e, 1)),
            (vec!["one.exe".into()], vec!["two.exe".into()])
        );
        // Another plan on the first display takes the app of the second one...
        e.click_plan(0, 1, false);
        e.apps[1].slot = slot("M", 2);
        e.apps[0].slot = None;
        e.views[1].initial_seats.clear();
        e.click_plan(0, 0, false);
        assert_eq!(e.apps[0].slot, slot("M", 1));
        assert_eq!(e.views[1].model.panes.len(), 2, "its zones do not change");
        e.click_plan(0, 1, false);
        assert_eq!(e.apps[1].slot, slot("M", 2));
        // ...without erasing it from the plan it has there.
        let saved = e.finished();
        assert_eq!(saved.jetplans["N"].current().unwrap().apps.len(), 1);
        assert_eq!(saved.jetplans["M"].active, Some(1));
    }

    #[test]
    fn the_folder_shows_what_is_on_screen() {
        let mut e = editor();
        e.click_plan(0, 0, false);
        e.click_plan(0, 1, false);
        e.views[0].model.clear_all();
        let zones: Vec<usize> = (e.shown_shelf(0).list.iter().flatten())
            .map(|p| p.zones.len())
            .collect();
        assert_eq!(zones, [2, 0]);
        assert_eq!(
            e.shelf(0).current().unwrap().zones.len(),
            2,
            "not saved yet"
        );
    }

    #[test]
    fn plans_get_a_name() {
        let mut e = editor();
        e.click_plan(0, 0, false);
        mouse(&mut e, (500, 30), false, false);
        e.views[0].island.t = 1.0;
        let folder = e.arrangement(0).folder.center();
        mouse(&mut e, folder, false, false);
        e.views[0].island.swap = 1.0;
        let d = e.arrangement(0);
        let name = island::name_area(d.plans[0], &d).center();
        // The name of an empty box does nothing.
        let empty = island::name_area(d.plans[1], &d).center();
        e.press(HWND::default(), empty.0, empty.1, false);
        assert!(e.naming.is_none());

        let write = |e: &mut Editor, s: &str| s.chars().for_each(|c| e.on_char(c));
        write(&mut e, "lost");
        e.press(HWND::default(), name.0, name.1, false);
        write(&mut e, "Niño 1x\r\u{8}");
        // Numbers, Backspace and Enter belong to the name, not to the zones.
        for vk in [VK_BACK, VIRTUAL_KEY(0x31), VK_DELETE, VK_X] {
            assert!(matches!(e.on_key(vk), Order::Nothing));
        }
        // It stays open even if the mouse leaves.
        mouse(&mut e, (500, 600), false, false);
        assert!(e.views[0].island.folder);
        assert!(matches!(e.on_key(VK_RETURN), Order::Nothing));
        assert_eq!(e.shelf(0).current().unwrap().name, "Niño 1");
        assert_eq!(e.views[0].model.panes.len(), 2);
        mouse(&mut e, (500, 601), false, false);
        assert!(!e.views[0].island.folder);

        // Esc keeps the one it had, and the name survives other changes.
        e.start_naming(0, 0);
        write(&mut e, " and many more letters");
        assert_eq!(e.naming.as_ref().unwrap().text.chars().count(), plans::NAME);
        assert!(matches!(e.on_key(VK_ESCAPE), Order::Nothing));
        e.views[0].model.clear_all();
        e.click_plan(0, 1, false);
        assert_eq!(e.shelf(0).list[1].as_ref().unwrap().name, "");
        e.click_plan(0, 0, false);
        e.views[0].model.clear_all();
        // Saving without pressing Enter first also keeps it.
        e.start_naming(0, 1);
        write(&mut e, "Play");
        let saved = e.finished();
        let list = &saved.jetplans["M"].list;
        let names: Vec<&str> = list.iter().flatten().map(|p| &*p.name).collect();
        assert_eq!(names, ["Niño 1", "Play"]);
    }
}
