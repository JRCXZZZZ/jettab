//! Decides which window goes in which zone: Shift + drag, shortcuts or automatic mode.

use crate::apps::{self, App};
use crate::config::{Config, Layout};
use crate::editor::Saved;
use crate::monitors::{self, Monitor};
use crate::overlay::Overlay;
use crate::plans::{Open, Seat};
use crate::winctl;
use crate::zones::{neighbor, under_point, with_gap, Direction, Rect};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::*;

/// A specific zone on a specific monitor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    pub key: String,
    pub id: u32,
}

struct Drag {
    window: HWND,
    origin: Rect,
    /// Visible layers, with the key of their monitor. Empty until Shift is pressed.
    layers: Vec<(String, Overlay)>,
    target: Option<Slot>,
}

enum Task {
    /// Window that just appeared: see if it gets a zone.
    New,
    Place(Slot),
    /// Put it there once more, if it is still its place.
    Again(Slot),
}

/// A program that a plan opened, whose window has not arrived yet.
struct Expected {
    program: String,
    slot: Slot,
    /// The one that arrived. It may only be the loading screen: if it closes soon, the
    /// real one takes its place.
    window: Option<HWND>,
    until: Instant,
    /// You changed to another plan before it arrived: minimize it when it does.
    gone: bool,
}

impl Expected {
    fn leave(&mut self) {
        self.gone = true;
        self.until = self.until.min(Instant::now() + LATE);
    }
}

/// How long to wait for the window of a program.
const PATIENCE: Duration = Duration::from_secs(90);
/// Choosing the plan again in this time does not open the program twice.
const OPENING: Duration = Duration::from_secs(15);
/// How long a program of the plan you left can still show up, to put it away too.
const LATE: Duration = Duration::from_secs(15);

struct Pending {
    window: HWND,
    due: Instant,
    attempts: u8,
    task: Task,
}

pub struct Engine {
    pub cfg: Config,
    pub monitors: Vec<Monitor>,
    slots: HashMap<isize, Slot>,
    /// Windows you took out of their zone by hand: automatic mode leaves them alone.
    floating: HashSet<isize>,
    drag: Option<Drag>,
    pending: Vec<Pending>,
    expected: Vec<Expected>,
    opening: Vec<(String, Instant)>,
    /// Windows that left with their plan: automatic mode does not bring them back.
    leaving: HashSet<isize>,
}

fn key_of(h: HWND) -> isize {
    h.0 as isize
}

fn window_of(k: isize) -> HWND {
    HWND(k as *mut _)
}

fn pointer() -> (i32, i32) {
    let mut p = POINT::default();
    let _ = unsafe { GetCursorPos(&mut p) };
    (p.x, p.y)
}

/// With the arrows cursor the window is being resized, not moved.
fn is_resizing() -> bool {
    let mut c = CURSORINFO {
        cbSize: std::mem::size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        if GetCursorInfo(&mut c).is_err() {
            return false;
        }
        [IDC_SIZENS, IDC_SIZEWE, IDC_SIZENWSE, IDC_SIZENESW]
            .into_iter()
            .any(|id| LoadCursorW(None, id).is_ok_and(|f| f == c.hCursor))
    }
}

impl Engine {
    pub fn new(cfg: Config) -> Self {
        Self {
            cfg,
            monitors: monitors::list_all(),
            slots: HashMap::new(),
            floating: HashSet::new(),
            drag: None,
            pending: Vec::new(),
            expected: Vec::new(),
            opening: Vec::new(),
            leaving: HashSet::new(),
        }
    }

    pub fn no_zones(&self) -> bool {
        self.monitors
            .iter()
            .all(|m| self.cfg.zones(&m.key).is_empty())
    }

    fn gap(&self, m: &Monitor) -> i32 {
        (self.cfg.gap as f32 * m.scale).round() as i32
    }

    /// Zones of a monitor in desktop coordinates.
    fn rects(&self, m: &Monitor) -> Vec<Rect> {
        self.cfg
            .zones(&m.key)
            .iter()
            .map(|z| z.to_pixels(m.work))
            .collect()
    }

    fn slots_of(&self, m: &Monitor) -> Vec<Slot> {
        let slot = |id| Slot {
            key: m.key.clone(),
            id,
        };
        self.cfg.zones(&m.key).iter().map(|z| slot(z.id)).collect()
    }

    /// Where a window must end up in that slot, with the gap already applied.
    fn target(&self, s: &Slot) -> Option<Rect> {
        let m = self.monitors.iter().find(|m| m.key == s.key)?;
        let z = self.cfg.zones(&s.key).iter().find(|z| z.id == s.id)?;
        Some(with_gap(z.to_pixels(m.work), m.work, self.gap(m)))
    }

    fn monitor_at(&self, x: i32, y: i32) -> Option<&Monitor> {
        self.monitors.iter().find(|m| m.total.contains(x, y))
    }

    fn monitor_of(&self, h: HWND) -> Option<&Monitor> {
        let r = winctl::visible_rect(h);
        self.monitors
            .iter()
            .max_by_key(|m| m.total.intersection(&r).area())
            .filter(|m| m.total.intersection(&r).area() > 0)
    }

    /// Window in the slot right now. Minimized ones or those on another desktop do not count.
    fn occupant(&self, s: &Slot, except: HWND) -> Option<HWND> {
        self.slots
            .iter()
            .filter(|(k, v)| *v == s && **k != key_of(except))
            .map(|(k, _)| window_of(*k))
            .find(|h| winctl::active(*h))
    }

    fn place(&mut self, h: HWND, s: Slot) -> bool {
        let Some(r) = self.target(&s) else {
            return false;
        };
        let good = winctl::move_to(h, r);
        if good {
            self.floating.remove(&key_of(h));
            self.leaving.remove(&key_of(h));
            self.slots.insert(key_of(h), s);
        }
        good
    }

    /// Sends the window to the slot. In automatic mode, they swap if another was there.
    fn send_to(&mut self, h: HWND, s: Slot) {
        // You chose who goes here: it is no longer kept for the app that was opening.
        self.expected.retain(|e| e.window.is_some() || e.slot != s);
        let before = self.slots.get(&key_of(h)).cloned();
        let other = if self.cfg.automatic {
            self.occupant(&s, h)
        } else {
            None
        };
        if !self.place(h, s) {
            return;
        }
        if let Some(other) = other {
            self.slots.remove(&key_of(other));
            let free = before.filter(|a| self.occupant(a, other).is_none());
            if let Some(a) = free.or_else(|| self.free_slot(other)) {
                self.place(other, a);
            }
        }
    }

    /// First free zone: those on the window's monitor first, then the rest.
    fn free_slot(&self, h: HWND) -> Option<Slot> {
        let own = self.monitor_of(h)?;
        if self.cfg.zones(&own.key).is_empty() {
            return None; // nothing is touched on a display without zones
        }
        std::iter::once(own)
            .chain(self.monitors.iter().filter(|m| m.key != own.key))
            .flat_map(|m| self.slots_of(m))
            .find(|s| self.occupant(s, h).is_none() && !self.reserved(s))
    }

    /// Kept for an app that is still opening.
    fn reserved(&self, s: &Slot) -> bool {
        let now = Instant::now();
        let waiting = |e: &Expected| e.window.is_none() && !e.gone && e.until > now;
        self.expected.iter().any(|e| waiting(e) && e.slot == *s)
    }

    fn waiting(&self) -> bool {
        self.expected.iter().any(|e| e.window.is_none() || e.gone)
    }

    // ---------------------------------------------------------------- Shift + drag

    /// A window starts moving. Returns whether to watch the mouse.
    pub fn drag_started(&mut self, h: HWND) -> bool {
        self.drag = None;
        if self.no_zones() || is_resizing() || !winctl::manageable(h, &self.cfg.ignore) {
            return false;
        }
        let origin = winctl::rect(h);
        self.drag = Some(Drag {
            window: h,
            origin,
            layers: Vec::new(),
            target: None,
        });
        true
    }

    /// Called many times per second during the drag.
    pub fn drag_tick(&mut self) {
        let shift = unsafe { GetAsyncKeyState(i32::from(VK_SHIFT.0)) } < 0;
        let Some(mut a) = self.drag.take() else {
            return;
        };
        if !shift {
            a.layers.clear();
            a.target = None;
        } else {
            if a.layers.is_empty() {
                for m in &self.monitors {
                    let zones = self.rects(m);
                    if !zones.is_empty() {
                        if let Some(s) = Overlay::new(m, zones, self.gap(m)) {
                            a.layers.push((m.key.clone(), s));
                        }
                    }
                }
            }
            let (x, y) = pointer();
            let here = self
                .monitor_at(x, y)
                .and_then(|m| under_point(&self.rects(m), x, y).map(|i| (m.key.clone(), i)));
            for (key, layer) in &mut a.layers {
                layer.show(here.as_ref().filter(|(c, _)| c == key).map(|(_, i)| *i));
            }
            a.target = here.map(|(key, i)| {
                let id = self.cfg.zones(&key)[i].id;
                Slot { key, id }
            });
        }
        self.drag = Some(a);
    }

    /// The window was released. Returns whether there is pending work.
    pub fn drag_ended(&mut self, h: HWND) -> bool {
        let Some(a) = self.drag.take().filter(|a| a.window == h) else {
            return false;
        };
        if let Some(s) = a.target {
            // A short pause, so Windows can finish its own edge snapping.
            self.schedule(h, Task::Place(s), 40);
            return true;
        }
        let r = winctl::rect(h);
        if (r.left - a.origin.left).abs() + (r.top - a.origin.top).abs() > 8 {
            self.slots.remove(&key_of(h));
            self.floating.insert(key_of(h));
        }
        false
    }

    // ------------------------------------------------------------------------- automatic mode

    /// A window appeared, was restored or came back. Returns whether there is pending work.
    pub fn appears(&mut self, h: HWND) -> bool {
        let now = Instant::now();
        if self.leaving.remove(&key_of(h)) {
            // You brought it back: do not put it away again.
            let program = apps::program(h);
            self.expected.retain(|e| !e.gone || e.program != program);
        }
        self.expected.retain(|e| e.until > now);
        let useful = self.cfg.automatic || self.waiting();
        if !useful || self.pending.iter().any(|p| p.window == h) {
            return false;
        }
        self.schedule(h, Task::New, 120);
        true
    }

    /// Returns whether there is pending work.
    pub fn disappears(&mut self, h: HWND) -> bool {
        self.slots.remove(&key_of(h));
        self.floating.remove(&key_of(h));
        self.leaving.remove(&key_of(h));
        self.pending.retain(|p| p.window != h);
        if self.drag.as_ref().is_some_and(|a| a.window == h) {
            self.drag = None;
        }
        let its = self.expected.iter_mut().find(|e| e.window == Some(h));
        let Some(e) = its else { return false };
        e.window = None;
        // The real window may have opened before the loading screen closed.
        let program = e.program.clone();
        for h in apps::windows(&self.cfg.ignore) {
            if !self.slots.contains_key(&key_of(h)) && apps::program(h) == program {
                self.schedule(h, Task::New, 0);
            }
        }
        !self.pending.is_empty()
    }

    fn schedule(&mut self, window: HWND, task: Task, ms: u64) {
        let due = Instant::now() + Duration::from_millis(ms);
        self.pending.push(Pending {
            window,
            due,
            attempts: 0,
            task,
        });
    }

    /// Runs whatever is due. Returns whether something is left.
    pub fn run_pending(&mut self) -> bool {
        let now = Instant::now();
        let (ready, rest) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|p| p.due <= now);
        self.pending = rest;
        let ready: Vec<Pending> = ready;
        for mut p in ready {
            match &p.task {
                Task::Place(s) => self.send_to(p.window, s.clone()),
                Task::Again(s) => {
                    if self.slots.get(&key_of(p.window)) == Some(s) {
                        self.place(p.window, s.clone());
                    }
                }
                Task::New if self.arrange_new(p.window) => {}
                // Many apps set their title or frame a moment after opening.
                Task::New if p.attempts < if self.waiting() { 25 } else { 4 } => {
                    p.attempts += 1;
                    p.due = now + Duration::from_millis(200);
                    self.pending.push(p);
                }
                Task::New => {}
            }
        }
        !self.pending.is_empty()
    }

    /// Returns `false` if the window does not look ready yet.
    fn arrange_new(&mut self, h: HWND) -> bool {
        let useful = self.cfg.automatic || self.waiting();
        let apart = self.floating.contains(&key_of(h)) || self.leaving.contains(&key_of(h));
        if !useful || apart {
            return true;
        }
        if !winctl::arrangeable(h, &self.cfg.ignore) {
            return false;
        }
        // A full-screen game or video is left alone.
        if self
            .monitors
            .iter()
            .any(|m| m.total == winctl::rect(h) && m.total != m.work)
        {
            return true;
        }
        if self.arrived_late(h) {
            return true;
        }
        if let Some(s) = self.expected_slot(h) {
            if self.place(h, s.clone()) {
                // Many programs go back to where they were a moment after opening.
                self.schedule(h, Task::Again(s), 1200);
            }
            return true;
        }
        if !self.cfg.automatic {
            return true;
        }
        // If it comes back from being minimized, it recovers its slot when still free.
        let its = self.slots.get(&key_of(h)).cloned();
        let its = its.filter(|s| self.target(s).is_some() && self.occupant(s, h).is_none());
        if let Some(s) = its.or_else(|| self.free_slot(h)) {
            self.place(h, s);
        }
        true
    }

    /// A program of a plan you already left: it is put away.
    fn arrived_late(&mut self, h: HWND) -> bool {
        if !self.expected.iter().any(|e| e.gone) || self.slots.contains_key(&key_of(h)) {
            return false;
        }
        let program = apps::program(h);
        let its = || self.expected.iter().filter(|e| e.program == program);
        // If the plan in use wants it too, that one goes first.
        if !its().any(|e| e.gone) || its().any(|e| !e.gone && e.window.is_none()) {
            return false;
        }
        self.opening_done(&program);
        self.leaving.insert(key_of(h));
        winctl::minimize(h);
        true
    }

    /// The place kept for this window, if a plan opened its program.
    fn expected_slot(&mut self, h: HWND) -> Option<Slot> {
        if !self.waiting() || self.slots.contains_key(&key_of(h)) {
            return None;
        }
        let program = apps::program(h);
        let mut all = self.expected.iter_mut();
        let e = all.find(|e| e.window.is_none() && !e.gone && e.program == program)?;
        e.window = Some(h);
        let slot = e.slot.clone();
        self.opening_done(&program);
        Some(slot)
    }

    /// Spreads everything visible across the zones.
    pub fn arrange_all(&mut self) {
        self.floating.clear();
        self.leaving.clear();
        self.forget_stale();
        let ignore = self.cfg.ignore.clone();
        let visible_windows: Vec<HWND> = winctl::all_windows()
            .into_iter()
            .filter(|h| winctl::arrangeable(*h, &ignore))
            .collect();
        // First the ones that already had a slot, so no other takes it.
        let mut used: Vec<Slot> = Vec::new();
        let mut remaining = Vec::new();
        for h in visible_windows {
            match self.slots.get(&key_of(h)).cloned() {
                Some(s) if !used.contains(&s) && self.place(h, s.clone()) => used.push(s),
                _ => {
                    self.slots.remove(&key_of(h));
                    remaining.push(h);
                }
            }
        }
        for h in remaining {
            if let Some(s) = self.free_slot(h) {
                self.place(h, s);
            }
        }
    }

    pub fn toggle_auto(&mut self) -> bool {
        self.cfg.automatic = !self.cfg.automatic;
        if self.cfg.automatic {
            self.arrange_all();
        }
        self.cfg.automatic
    }

    /// Forgets closed windows and slots that no longer exist.
    fn forget_stale(&mut self) {
        let alive_ids: HashSet<(String, u32)> = self
            .cfg
            .monitors
            .iter()
            .flat_map(|(c, d)| d.zones.iter().map(move |z| (c.clone(), z.id)))
            .collect();
        let window_exists = |k: &isize| unsafe { IsWindow(window_of(*k)).as_bool() };
        self.slots
            .retain(|k, s| window_exists(k) && alive_ids.contains(&(s.key.clone(), s.id)));
        self.floating.retain(window_exists);
        self.leaving.retain(window_exists);
    }

    /// Places every window in its zone again, in case the zone changed.
    pub fn reapply(&mut self) {
        self.forget_stale();
        let list: Vec<(isize, Slot)> = self.slots.iter().map(|(k, s)| (*k, s.clone())).collect();
        for (k, s) in list {
            if winctl::active(window_of(k)) {
                self.place(window_of(k), s);
            }
        }
    }

    // ---------------------------------------------------------------------------- shortcuts

    fn focused(&self) -> Option<HWND> {
        let h = unsafe { GetForegroundWindow() };
        winctl::manageable(h, &self.cfg.ignore).then_some(h)
    }

    /// Sends the window in use to zone `n` of its monitor.
    pub fn send_to_zone(&mut self, n: usize) {
        let Some(h) = self.focused() else { return };
        let s = self
            .monitor_of(h)
            .and_then(|m| self.slots_of(m).into_iter().nth(n - 1));
        if let Some(s) = s {
            self.send_to(h, s);
        }
    }

    /// Moves the window in use to the neighboring zone, even on another monitor.
    pub fn toward(&mut self, d: Direction) {
        let Some(h) = self.focused() else { return };
        let current = self
            .slots
            .get(&key_of(h))
            .and_then(|s| self.target(s))
            .unwrap_or_else(|| winctl::visible_rect(h));
        let every: Vec<Slot> = self
            .monitors
            .iter()
            .flat_map(|m| self.slots_of(m))
            .collect();
        let rects: Vec<Rect> = every.iter().filter_map(|s| self.target(s)).collect();
        if let Some(i) = neighbor(&rects, current, d) {
            self.send_to(h, every[i].clone());
        }
    }

    // --------------------------------------------------------------------------- changes

    /// What the editor's island offers.
    pub fn apps(&self) -> Vec<App> {
        apps::list_all(&self.cfg.ignore, |h| self.slots.get(&key_of(h)).cloned())
    }

    /// Applies what was decided in the editor. Returns the apps that refused to move.
    pub fn apply(&mut self, saved: Saved) -> Vec<HWND> {
        self.cfg.monitors = saved.monitors;
        self.cfg.jetplans = saved.jetplans;
        self.expected.clear();
        self.learn();
        self.settle(saved.apps)
    }

    /// Goes to a saved plan of one display: its zones, and every open app to its seat.
    /// The other displays stay as they are. Opens the apps that are closed. Returns the ones
    /// that refused to move, and the programs that could not be opened.
    pub fn use_plan(&mut self, monitor: &str, i: usize) -> (Vec<HWND>, Vec<String>) {
        self.learn();
        let shelf = self.cfg.jetplans.get(monitor);
        let Some(plan) = shelf.and_then(|s| s.list.get(i).cloned().flatten()) else {
            return Default::default();
        };
        let (windows, open) = self.open_windows();
        self.remember_seats(monitor, &windows, &open);
        // What the plan in use had, and where: those apps leave with it.
        let shelf = self.cfg.jetplans.get(monitor);
        let changes = shelf.is_some_and(|s| s.active != Some(i));
        let old = shelf.and_then(|s| s.current()).map(|p| p.seats(&open));
        let seats = plan.seats(&open);
        let missing = plan.missing(&open);
        let display = self.monitors.iter().find(|m| m.key == monitor);
        let layout = Layout {
            display: display.map_or(String::new(), |m| m.name.clone()),
            zones: plan.zones,
        };
        self.cfg.monitors.insert(monitor.to_string(), layout);
        if let Some(shelf) = self.cfg.jetplans.get_mut(monitor) {
            shelf.active = Some(i);
        }
        let mut moving = Vec::new();
        for (n, (h, seat)) in windows.into_iter().zip(seats).enumerate() {
            let here = self.slots.get(&key_of(h)).is_some_and(|s| s.key == monitor);
            if let Some(id) = seat {
                self.still_opening(monitor, h, &open[n].program, id);
            } else if here {
                if !changes {
                    self.expected.retain(|e| e.window != Some(h));
                } else {
                    // It may be the loading screen: the real window has to leave too.
                    let its = self.expected.iter_mut().filter(|e| e.window == Some(h));
                    its.for_each(|e| e.leave());
                    let its = old.as_ref().and_then(|o| o[n]);
                    self.put_away(h, its);
                    continue;
                }
            }
            if here || seat.is_some() {
                // Nobody was taken out by hand: the ones without a seat can be arranged.
                self.slots.remove(&key_of(h));
                self.floating.remove(&key_of(h));
                let slot = seat.map(|id| Slot {
                    key: monitor.to_string(),
                    id,
                });
                moving.push((h, slot));
            }
        }
        let waiting = |e: &Expected| e.window.is_none() && e.slot.key == monitor;
        if changes {
            let late = self.expected.iter_mut().filter(|e| waiting(e));
            late.for_each(|e| e.leave());
        } else {
            self.expected.retain(|e| !waiting(e));
        }
        // First, so automatic mode does not give those zones to other windows.
        let lost = self.open_missing(monitor, missing);
        (self.settle(moving), lost)
    }

    /// A window leaves with its plan. Only the apps saved in the plan are ever closed, and
    /// only from their own zone, `its`: anything else there is just minimized.
    fn put_away(&mut self, h: HWND, its: Option<u32>) {
        let slot = self.slots.remove(&key_of(h));
        let saved = its.is_some() && slot.map(|s| s.id) == its;
        self.floating.remove(&key_of(h));
        self.pending.retain(|p| p.window != h);
        self.leaving.insert(key_of(h));
        if saved && !self.cfg.minimize {
            winctl::close(h);
        } else {
            winctl::minimize(h);
        }
    }

    /// The plan was chosen again, or changed, while this program was opening: what we can
    /// see may be its loading screen, so keep waiting for the real window.
    fn still_opening(&mut self, monitor: &str, h: HWND, program: &str, zone: u32) {
        let now = Instant::now();
        self.expected.retain(|e| e.until > now);
        let new = !self.slots.contains_key(&key_of(h));
        let arrives = |e: &Expected| new && e.window.is_none() && e.program == program;
        let mut all = self.expected.iter_mut();
        let Some(e) = all.find(|e| e.window == Some(h) || arrives(e)) else {
            return;
        };
        e.slot = Slot {
            key: monitor.to_string(),
            id: zone,
        };
        e.gone = false;
        if e.window.replace(h).is_none() {
            let again = Task::Again(e.slot.clone());
            self.opening_done(program);
            self.schedule(h, again, 1200);
        }
    }

    fn opening_done(&mut self, program: &str) {
        if let Some(i) = self.opening.iter().position(|o| o.0 == program) {
            self.opening.remove(i);
        }
    }

    /// Opens the programs of the empty seats, and remembers where their windows go. Returns
    /// the ones it does not know how to open.
    fn open_missing(&mut self, monitor: &str, missing: Vec<Seat>) -> Vec<String> {
        let now = Instant::now();
        self.opening.retain(|o| now.duration_since(o.1) < OPENING);
        if !self.cfg.open_apps {
            return Vec::new();
        }
        let mut opening: Vec<String> = self.opening.iter().map(|o| o.0.clone()).collect();
        let (mut paths, mut lost) = (Vec::new(), Vec::new());
        for seat in missing {
            let Some(path) = apps::openable(&seat.path) else {
                lost.push(seat.program);
                continue;
            };
            // It is wanted again: do not put it away when it arrives.
            let again = |e: &Expected| e.gone && e.program == seat.program;
            if let Some(i) = self.expected.iter().position(again) {
                self.expected.remove(i);
            }
            match opening.iter().position(|p| *p == seat.program) {
                Some(i) => {
                    opening.remove(i); // on its way since a moment ago
                }
                None => {
                    self.opening.push((seat.program.clone(), now));
                    paths.push(path);
                }
            }
            self.expected.push(Expected {
                program: seat.program,
                slot: Slot {
                    key: monitor.to_string(),
                    id: seat.zone,
                },
                window: None,
                until: now + PATIENCE,
                gone: false,
            });
        }
        apps::open(paths);
        lost
    }

    fn open_windows(&self) -> (Vec<HWND>, Vec<Open>) {
        let windows = apps::windows(&self.cfg.ignore);
        let one = |h: &HWND| Open {
            program: apps::program(*h),
            title: winctl::title(*h),
            path: apps::path(*h),
        };
        let open = windows.iter().map(one).collect();
        (windows, open)
    }

    /// Notes in the plans where the open programs are. Returns whether there is news.
    pub fn learn(&mut self) -> bool {
        let open = self.open_windows().1;
        let shelves = self.cfg.jetplans.values_mut();
        let plans = shelves.flat_map(|s| s.list.iter_mut().flatten());
        // All of them, not only until the first one with news.
        plans.filter_map(|p| p.learn(&open).then_some(())).count() > 0
    }

    /// The first plan comes from before there were plans, so it has no apps: before
    /// leaving it, keep the ones that are in place.
    fn remember_seats(&mut self, monitor: &str, windows: &[HWND], open: &[Open]) {
        let shelf = self.cfg.jetplans.get_mut(monitor);
        let plan = shelf.and_then(|s| s.list.get_mut(s.active?)?.as_mut());
        let Some(plan) = plan.filter(|p| p.apps.is_empty()) else {
            return;
        };
        let seated = windows.iter().zip(open);
        let seats = seated.filter_map(|(h, o)| {
            let slot = self.slots.get(&key_of(*h)).filter(|s| s.key == monitor);
            slot.map(|s| o.seat(s.id))
        });
        plan.reseat(open, seats.collect());
    }

    /// Gives every app its new slot. Returns the ones that refused to move.
    fn settle(&mut self, all: Vec<(HWND, Option<Slot>)>) -> Vec<HWND> {
        // Release them all first: if two swapped places, they do not get in each other's way.
        let mut place = Vec::new();
        for (h, new) in all {
            let before = self.slots.remove(&key_of(h));
            match new {
                Some(s) => place.push((h, s)),
                // You took it out of a zone that still exists: automatic mode respects that.
                None if before.is_some_and(|s| self.target(&s).is_some()) => {
                    self.floating.insert(key_of(h));
                }
                None => {}
            }
        }
        let mut failed_windows = Vec::new();
        for (h, s) in place {
            if self.place(h, s) {
                winctl::bring_to_front(h);
            } else {
                failed_windows.push(h);
            }
        }
        self.rearrange();
        failed_windows
    }

    /// A display was plugged in or out, or the resolution or the taskbar changed.
    /// Returns whether anything really changed.
    pub fn check_displays(&mut self) -> bool {
        let new_monitors = monitors::list_all();
        if new_monitors == self.monitors {
            return false;
        }
        self.monitors = new_monitors;
        self.rearrange();
        true
    }

    pub fn rearrange(&mut self) {
        if self.cfg.automatic {
            let floating = self.floating.clone();
            self.reapply();
            for h in winctl::all_windows() {
                let k = key_of(h);
                if !floating.contains(&k) && !self.slots.contains_key(&k) {
                    self.arrange_new(h);
                }
            }
        } else {
            self.reapply();
        }
    }
}
