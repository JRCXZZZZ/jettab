//! The island, which users know as JetDeck: a pill with your open apps that grows as you approach.
//!
//! It starts at the top center. `Placement` says where you moved it and how big it is.
//!
//! `t` goes from 0 (closed) to 1 (open) and a spring moves it, hence the small bounce.
//! Every position is a blend of the closed and open shapes according to `t`.

use crate::apps::App;
use crate::canvas::{Canvas, Icon, Weight};
use crate::plans::{self, Plan};
use crate::style;
use crate::zones::Rect;
use serde::{Deserialize, Serialize};
use std::rc::Rc;
use std::time::Instant;

/// Icons that peek out while the island is closed.
const PEEKING: usize = 6;
const CELL: f32 = 108.0; // wide enough for bold names
const TEXT_CLOSED: &str = "JetDeck";
const FOLDER: &str = "JetPlans";
const HINT: &str = "Drag an app to a zone, or click it to use the selected or next free one";
const HINT_NO_ZONES: &str = "First, draw a zone with Ctrl + drag";
const HINT_PLANS: &str =
    "Click a plan to use it  ·  Click its name to change it  ·  + saves a new one";
const HINT_NAME: &str = "Type a name and press Enter";

/// Space between the island and the edge of the screen.
const MARGIN: f32 = 12.0;
pub const SMALLEST: f64 = 0.6;
pub const LARGEST: f64 = 2.0;

/// Where the island goes and its size. It is the same on every display, so the position
/// is a fraction of the free space: 0 touches the left (or top) edge and 1 the opposite.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Placement {
    pub x: f64,
    pub y: f64,
    /// 1 = normal size.
    pub size: f64,
    /// Icons in a column, for the sides of the screen.
    pub vertical: bool,
}

impl Default for Placement {
    fn default() -> Self {
        Self {
            x: 0.5,
            y: 0.0,
            size: 1.0,
            vertical: false,
        }
    }
}

impl Placement {
    /// Fixes impossible values, in case someone edits the file by hand.
    pub fn fixed(self) -> Self {
        let within = |v: f64, usual: f64, low: f64, high: f64| {
            if v.is_finite() {
                v.clamp(low, high)
            } else {
                usual
            }
        };
        Self {
            x: within(self.x, 0.5, 0.0, 1.0),
            y: within(self.y, 0.0, 0.0, 1.0),
            size: within(self.size, 1.0, SMALLEST, LARGEST),
            vertical: self.vertical,
        }
    }

    /// The box of the given size, in its place.
    fn place(&self, area: Rect, k: f32, (w, h): (i32, i32)) -> Rect {
        let m = (MARGIN * k).round() as i32;
        let start =
            |from: i32, room: i32, at: f64| from + m + (f64::from(room) * at).round() as i32;
        let x = start(area.left, (area.width() - 2 * m - w).max(0), self.x);
        let y = start(area.top, (area.height() - 2 * m - h).max(0), self.y);
        Rect::new(x, y, x + w, y + h)
    }

    /// The opened box: it grows away from the edges it touches and never leaves the area.
    fn grow(&self, area: Rect, k: f32, closed: Rect, (w, h): (i32, i32)) -> Rect {
        let m = (8.0 * k).round() as i32;
        let along = |at: f64, low: i32, high: i32, from: i32, to: i32, long: i32| {
            let start = if at <= 0.0 {
                low
            } else if at >= 1.0 {
                high - long
            } else {
                low + (high - low - long) / 2
            };
            start.min(to - m - long).max(from + m)
        };
        let x = along(self.x, closed.left, closed.right, area.left, area.right, w);
        let y = along(self.y, closed.top, closed.bottom, area.top, area.bottom, h);
        Rect::new(x, y, x + w, y + h)
    }

    /// Where it goes when its center is dragged to `(cx, cy)`. Near the left and right
    /// edges it turns vertical. `free` turns off snapping.
    pub fn dragged(
        &self,
        (cx, cy): (i32, i32),
        area: Rect,
        k: f32,
        sizes: &Sizes,
        free: bool,
    ) -> Self {
        let px = |v: f32| (v * k).round() as i32;
        let near = |v: i32, from: i32, to: i32| v < from + px(70.0) || v > to - px(70.0);
        let vertical = near(cx, area.left, area.right) && !near(cy, area.top, area.bottom);
        let (w, h) = if vertical {
            sizes.vertical
        } else {
            sizes.horizontal
        };
        let m = px(MARGIN);
        let along = |v: i32, long: i32, from: i32, total: i32| {
            let room = (total - 2 * m - long).max(1);
            let at = v - long / 2 - from - m;
            let near = [0, room / 2, room]
                .into_iter()
                .find(|s| !free && (s - at).abs() <= px(18.0));
            match near {
                Some(s) if s == room / 2 => 0.5,
                other => (f64::from(other.unwrap_or(at)) / f64::from(room)).clamp(0.0, 1.0),
            }
        };
        let x = if vertical {
            f64::from(u8::from(cx > area.center().0))
        } else {
            along(cx, w, area.left, area.width())
        };
        let y = along(cy, h, area.top, area.height());
        Self {
            x,
            y,
            vertical,
            ..*self
        }
    }
}

/// Size of the closed island in both directions.
pub struct Sizes {
    horizontal: (i32, i32),
    vertical: (i32, i32),
}

/// `k` already includes the size chosen by the user.
pub fn sizes(n: usize, k: f32, text: i32) -> Sizes {
    let px = |v: f32| (v * k).round() as i32;
    let row = (n + 1).min(PEEKING) as i32 * px(32.0);
    Sizes {
        horizontal: (row + text + px(36.0), px(44.0)),
        vertical: (px(44.0), (row + px(24.0)).max(px(44.0))),
    }
}

#[derive(Default)]
pub struct Island {
    pub t: f32,
    velocity: f32,
    pub opened: bool,
    /// Whether the folder is open, showing the plans instead of the apps, and how far
    /// that change has gone, from 0 to 1.
    pub folder: bool,
    pub swap: f32,
    last_tick: Option<Instant>,
}

impl Island {
    /// Changes the goal. Returns whether the animation has to start.
    pub fn open(&mut self, on: bool) -> bool {
        let changes = self.opened != on;
        self.opened = on;
        changes
    }

    /// Advances the animation by real time. Returns whether it is still moving.
    pub fn tick(&mut self) -> bool {
        let now = Instant::now();
        let dt = self
            .last_tick
            .map_or(0.016, |u| (now - u).as_secs_f32())
            .min(0.05);
        self.last_tick = Some(now);
        let goal = if self.folder { 1.0 } else { 0.0 };
        let step = dt / 0.16;
        self.swap += (goal - self.swap).clamp(-step, step);
        let continues = self.step(dt) | (self.swap != goal);
        if !continues {
            self.last_tick = None;
        }
        continues
    }

    fn step(&mut self, dt: f32) -> bool {
        let goal = if self.opened { 1.0 } else { 0.0 };
        // Short steps: with a long one, the spring would blow up.
        let n = (dt / 0.004).ceil().max(1.0);
        for _ in 0..n as i32 {
            let force = 420.0 * (goal - self.t) - 31.0 * self.velocity;
            self.velocity += force * dt / n;
            self.t += self.velocity * dt / n;
        }
        if (goal - self.t).abs() < 0.002 && self.velocity.abs() < 0.05 {
            self.t = goal;
            self.velocity = 0.0;
            return false;
        }
        true
    }
}

/// Where everything is at a given moment.
pub struct Arrangement {
    pub bounds: Rect,
    /// Space of each app with the island open: what reacts to the mouse.
    pub cells: Vec<Rect>,
    /// The folder, and the boxes of the plans that take the place of the apps.
    pub folder: Rect,
    pub plans: Vec<Rect>,
    folder_icon: Rect,
    icons: Vec<Rect>,
    /// Scale of the display times the size chosen by the user.
    k: f32,
    vertical: bool,
}

impl Arrangement {
    pub fn shifted(&self, dx: i32, dy: i32) -> Self {
        let all = |v: &[Rect]| v.iter().map(|r| r.shift_by(dx, dy)).collect();
        Self {
            bounds: self.bounds.shift_by(dx, dy),
            cells: all(&self.cells),
            folder: self.folder.shift_by(dx, dy),
            plans: all(&self.plans),
            folder_icon: self.folder_icon.shift_by(dx, dy),
            icons: all(&self.icons),
            ..*self
        }
    }
}

fn blend(a: i32, b: i32, t: f32) -> i32 {
    (a as f32 + (b - a) as f32 * t).round() as i32
}

fn blend_rect(a: Rect, b: Rect, t: f32) -> Rect {
    Rect::new(
        blend(a.left, b.left, t),
        blend(a.top, b.top, t),
        blend(a.right, b.right, t),
        blend(a.bottom, b.bottom, t),
    )
}

/// `widths` are those of the closed text and the hint, already measured in pixels.
pub fn lay_out(
    n: usize,
    area: Rect,
    scale: f32,
    t: f32,
    widths: (i32, i32),
    p: &Placement,
) -> Arrangement {
    let k = scale * p.size as f32;
    let px = |v: f32| (v * k).round() as i32;
    let sizes = sizes(n, k, widths.0);
    let cell = px(CELL);
    // Lines go along the island: rows when it is horizontal, columns when it is vertical.
    let (long, size) = if p.vertical {
        (area.height(), sizes.vertical)
    } else {
        (area.width(), sizes.horizontal)
    };
    let closed = p.place(area, scale, size);
    let fit = ((long - px(48.0)) / cell).clamp(1, 10) as usize;
    // The folder goes first, and there is always room for all the plans.
    let count = (n + 1).max(plans::MAX + 1);
    let in_line = count.clamp(1, fit);
    let lines = count.div_ceil(in_line) as i32;
    let along = in_line as i32 * cell;
    let opened = if p.vertical {
        (lines * cell + px(20.0), along + px(20.0))
    } else {
        let width = along.max(widths.1) + px(32.0);
        (width.min(area.width() - px(16.0)), lines * cell + px(50.0))
    };
    let opened = p.grow(area, scale, closed, opened);
    let place = |i: usize| {
        let (line, at) = ((i / in_line) as i32, (i % in_line) as i32);
        let (cx, cy) = opened.center();
        let (x, y) = if p.vertical {
            (
                opened.left + px(10.0) + line * cell,
                cy - along / 2 + at * cell,
            )
        } else {
            (
                cx - along / 2 + at * cell,
                opened.top + px(10.0) + line * cell,
            )
        };
        Rect::new(x, y, x + cell, y + cell)
    };
    let icon = |i: usize| {
        let c = place(i);
        let side = px(48.0);
        let (x, y) = (c.left + (cell - side) / 2, c.top + px(10.0));
        let big = Rect::new(x, y, x + side, y + side);
        // The ones that do not peek grow out of the last visible one.
        let spot = i.min(PEEKING - 1) as i32;
        let side = if i < PEEKING { px(24.0) } else { 0 };
        let step = px(16.0) + spot * px(32.0) + px(12.0);
        let (mx, my) = if p.vertical {
            (closed.center().0, closed.top + step - px(4.0))
        } else {
            (closed.left + step, closed.center().1)
        };
        let (x, y) = (mx - side / 2, my - side / 2);
        blend_rect(Rect::new(x, y, x + side, y + side), big, t)
    };
    let box_of = |i: usize| {
        let c = place(i);
        Rect::new(
            c.left + px(7.0),
            c.top + px(8.0),
            c.right - px(7.0),
            c.bottom - px(28.0),
        )
    };
    Arrangement {
        bounds: blend_rect(closed, opened, t),
        cells: (1..=n).map(place).collect(),
        folder: place(0),
        plans: (1..=plans::MAX).map(box_of).collect(),
        folder_icon: icon(0),
        icons: (1..=n).map(icon).collect(),
        k,
        vertical: p.vertical,
    }
}

pub fn measure(l: &Canvas, k: f32) -> (i32, i32) {
    (
        l.measure(TEXT_CLOSED, 15.0 * k, Weight::Bold),
        l.measure(HINT, 14.0 * k, Weight::Bold),
    )
}

/// Scales the opacity of a color by the given fraction.
fn fade(color: u32, f: f32) -> u32 {
    let a = ((color >> 24) as f32 * f.clamp(0.0, 1.0)) as u32;
    (a << 24) | (color & 0x00FF_FFFF)
}

/// What changes from one drawing to the next, besides the position.
pub struct Detail<'a> {
    pub apps: &'a [App],
    /// Zone number shown on each app that already has a place.
    pub numbers: &'a [Option<usize>],
    pub hovered: Option<usize>,
    /// App being dragged: it leaves its hole.
    pub carried: Option<usize>,
    pub has_zones: bool,
    pub folder: Folder<'a>,
}

/// The folder with the plans.
#[derive(Clone, Copy)]
pub struct Folder<'a> {
    pub plans: &'a [Option<Plan>],
    pub active: Option<usize>,
    /// Width and height of the display.
    pub shape: (i32, i32),
    /// 0 shows the apps and 1 the plans.
    pub swap: f32,
    /// Plan under the mouse, and whether it is over its delete button.
    pub hovered: Option<(usize, bool)>,
    /// Plan that is getting a name, and what is written so far.
    pub naming: Option<(usize, &'a str)>,
    /// Plan whose name is under the mouse.
    pub over_name: Option<usize>,
}

/// Where the name of a plan goes, under its box.
pub fn name_area(plan: Rect, d: &Arrangement) -> Rect {
    let px = |v: f32| (v * d.k).round() as i32;
    let (top, bottom) = (plan.bottom + px(3.0), plan.bottom + px(23.0));
    Rect::new(plan.left - px(2.0), top, plan.right + px(2.0), bottom)
}

/// The small button that deletes a plan, in the corner of its box.
pub fn delete_button(plan: Rect, d: &Arrangement) -> Rect {
    let m = (10.0 * d.k).round() as i32;
    let (x, y) = (plan.right - m / 3, plan.top + m / 3);
    Rect::new(x - m, y - m, x + m, y + m)
}

/// The folder with a face: closed, or open once the mouse is on it.
pub fn folder_icon(open: bool) -> Option<Rc<Icon>> {
    thread_local!(static ICONS: [Option<Rc<Icon>>; 2] = [
        include_bytes!("../logo/jetplans-closed.png").as_slice(),
        include_bytes!("../logo/jetplans-open.png").as_slice(),
    ].map(|png| Icon::from_png(png).map(Rc::new)));
    ICONS.with(|i| i[usize::from(open)].clone())
}

/// A rectangle at a fraction of its size, around its center.
fn shrunk(r: Rect, f: f32) -> Rect {
    let (cx, cy) = r.center();
    let half = |v: i32| (v as f32 * f / 2.0).round() as i32;
    let (w, h) = (half(r.width()), half(r.height()));
    Rect::new(cx - w, cy - h, cx + w, cy + h)
}

pub fn paint(l: &Canvas, d: &Arrangement, t: f32, x: &Detail) {
    let k = d.k;
    let px = |v: f32| (v * k).round() as i32;
    let radius = (22.0 + 10.0 * t.clamp(0.0, 1.0)) * k;
    l.fill(d.bounds, radius, style::GLASS);
    l.border(d.bounds, radius, style::EDGE, k, false);

    let n = x.apps.len() + 1;
    // The text of each shape fades out before the other one appears.
    let closed = 1.0 - t * 3.0;
    let opened = (t - 0.6) * 2.5;
    // The apps leave during the first half of the change and the plans come in the second.
    let apps = (1.0 - x.folder.swap * 2.0).clamp(0.0, 1.0);
    let boxes = (x.folder.swap * 2.0 - 1.0).clamp(0.0, 1.0);
    // In a column there is only room for the icons.
    if closed > 0.05 && !d.vertical {
        let left = d.bounds.left + px(16.0) + n.min(PEEKING) as i32 * px(32.0);
        let r = Rect {
            left,
            right: d.bounds.right - px(12.0),
            ..d.bounds
        };
        let color = fade(style::WHITE, closed);
        l.text(TEXT_CLOSED, r, 15.0 * k, Weight::Bold, color);
    }
    let label = |s: &str, cell: Rect, f: f32| {
        let r = Rect::new(
            cell.left + px(4.0),
            cell.top + px(62.0),
            cell.right - px(4.0),
            cell.top + px(86.0),
        );
        l.text(s, r, 13.0 * k, Weight::Bold, fade(style::WHITE, f));
    };
    if x.folder.swap > 0.0 && opened > 0.05 {
        let c = Rect::new(
            d.folder.left + px(3.0),
            d.folder.top + px(2.0),
            d.folder.right - px(3.0),
            d.folder.bottom - px(2.0),
        );
        l.fill(c, 14.0 * k, fade(0x38FF_FFFF, opened * x.folder.swap));
    }
    if let Some(icon) = folder_icon(x.folder.swap >= 0.5) {
        l.icon(&icon, d.folder_icon);
    }
    if opened > 0.05 {
        label(FOLDER, d.folder, opened);
    }
    if boxes > 0.0 && opened > 0.05 {
        for (i, r) in d.plans.iter().enumerate() {
            let plan = x.folder.plans.get(i).and_then(|p| p.as_ref());
            let hovered = x.folder.hovered.filter(|h| h.0 == i);
            let state = plans::State {
                active: x.folder.active == Some(i),
                hovered: hovered.is_some(),
                adds: true,
            };
            let f = boxes * opened.min(1.0);
            let grown = shrunk(*r, 0.85 + 0.15 * boxes);
            plans::draw(l, grown, k, plan, x.folder.shape, state, f);
            let name = name_area(*r, d);
            let naming = x.folder.naming.filter(|n| n.0 == i);
            let (text, color) = match (naming, plan) {
                (Some((_, text)), _) => (format!("{text}|"), style::BLACK),
                (_, Some(plan)) => (plan.label(i), style::WHITE),
                _ => ("Save here".to_string(), 0xB3FF_FFFF),
            };
            if naming.is_some() {
                l.fill(name, 6.0 * k, fade(style::WHITE, f));
            } else if x.folder.over_name == Some(i) {
                l.fill(name, 6.0 * k, fade(0x38FF_FFFF, f));
            }
            l.text(&text, name, 13.0 * k, Weight::Bold, fade(color, f));
            if let (Some(_), Some((_, over))) = (plan, hovered) {
                let b = delete_button(*r, d);
                let round = b.height() as f32 / 2.0;
                let (back, ink) = if over {
                    (style::WHITE, style::BLACK)
                } else {
                    (style::BLACK, style::WHITE)
                };
                l.fill(b, round, back);
                l.border(b, round, style::WHITE, 1.5 * k, false);
                let (cx, cy) = b.center();
                let m = px(3.5);
                l.line((cx - m, cy - m), (cx + m, cy + m), ink, 2.0 * k);
                l.line((cx - m, cy + m), (cx + m, cy - m), ink, 2.0 * k);
            }
        }
    }
    for (i, a) in x.apps.iter().enumerate().filter(|_| apps > 0.0) {
        let (cell, r) = (d.cells[i], shrunk(d.icons[i], apps));
        if x.hovered == Some(i) && opened > 0.05 {
            let c = Rect::new(
                cell.left + px(3.0),
                cell.top + px(2.0),
                cell.right - px(3.0),
                cell.bottom - px(2.0),
            );
            l.fill(c, 14.0 * k, fade(0x38FF_FFFF, opened));
        }
        if r.width() < 2 {
            continue;
        }
        match &a.icon {
            _ if x.carried == Some(i) => l.border(r, 10.0 * k, 0x80FF_FFFF, 1.5 * k, true),
            Some(icon) => l.icon(icon, r),
            None => l.border(r, r.width() as f32 * 0.22, style::WHITE, 1.5 * k, false),
        }
        if opened > 0.05 {
            label(&a.name, cell, opened * apps);
        }
        if let (Some(z), true) = (x.numbers[i], opened > 0.3 && apps > 0.7) {
            let (bx, by) = (r.right - px(2.0), r.top + px(2.0));
            let m = px(11.0);
            let balloon = Rect::new(bx - m, by - m, bx + m, by + m);
            l.fill(balloon, m as f32, style::WHITE);
            l.text(
                &z.to_string(),
                balloon,
                13.0 * k,
                Weight::Bold,
                style::BLACK,
            );
        }
    }
    if opened > 0.05 && !d.vertical {
        let r = Rect {
            top: d.bounds.bottom - px(36.0),
            bottom: d.bounds.bottom - px(10.0),
            ..d.bounds
        };
        let (s, f) = match (x.folder.swap >= 0.5, x.has_zones) {
            (true, _) if x.folder.naming.is_some() => (HINT_NAME, boxes),
            (true, _) => (HINT_PLANS, boxes),
            (false, true) => (HINT, apps),
            (false, false) => (HINT_NO_ZONES, apps),
        };
        l.text(s, r, 14.0 * k, Weight::Bold, fade(style::GRAY, opened * f));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect::new(0, 0, 2560, 1400);

    #[test]
    fn spring_arrives_and_stops() {
        let mut i = Island::default();
        assert!(i.open(true) && !i.open(true));
        let mut steps = 0;
        let mut highest = 0.0f32;
        while i.step(0.016) {
            highest = highest.max(i.t);
            steps += 1;
            assert!(steps < 90, "takes more than a second and a half");
        }
        assert_eq!(i.t, 1.0);
        assert!(highest < 1.1, "bounces too much: {highest}");
        // A system hiccup must not make it blow up.
        i.open(false);
        for _ in 0..40 {
            i.step(0.05);
            assert!((-0.2..1.2).contains(&i.t));
        }
    }

    #[test]
    fn everything_fits_in_the_island() {
        let tall = Rect::new(0, 0, 2160, 3760);
        let mut places = Vec::new();
        for size in [SMALLEST, 1.0, 1.5] {
            for (x, y) in [(0.5, 0.0), (0.5, 1.0), (0.0, 0.0), (1.0, 1.0), (0.3, 0.4)] {
                places.push(Placement {
                    x,
                    y,
                    size,
                    vertical: false,
                });
            }
            for (x, y) in [(0.0, 0.5), (1.0, 0.5), (0.0, 1.0), (1.0, 0.2)] {
                places.push(Placement {
                    x,
                    y,
                    size,
                    vertical: true,
                });
            }
        }
        for (area, k) in [(AREA, 1.0), (tall, 2.0)] {
            for p in &places {
                for n in [0, 1, 5, 10, 11, 27] {
                    let d = lay_out(n, area, k, 1.0, (120, 500), p);
                    assert_eq!(d.cells.len(), n);
                    assert_eq!(d.plans.len(), plans::MAX);
                    let own = [d.folder, d.folder_icon];
                    for c in d.cells.iter().chain(&d.icons).chain(&d.plans).chain(&own) {
                        assert_eq!(c.intersection(&d.bounds), *c, "n={n} {p:?}");
                    }
                    assert_eq!(d.bounds.intersection(&area), d.bounds, "n={n} {p:?}");
                    let c = lay_out(n, area, k, 0.0, (120, 500), p);
                    assert_eq!(c.bounds.intersection(&area), c.bounds);
                    assert!(c.bounds.area() < d.bounds.area());
                }
            }
        }
    }

    #[test]
    fn dragging_snaps_and_turns() {
        let usual = Placement::default();
        let s = sizes(4, 1.0, 120);
        let to = |x, y, free| usual.dragged((x, y), AREA, 1.0, &s, free);
        assert_eq!(to(1290, 40, false), usual, "back to the top center");
        assert_eq!(to(1275, 1390, false), Placement { y: 1.0, ..usual });
        // The sides turn it vertical, but not the corners.
        let left = Placement {
            x: 0.0,
            y: 0.5,
            size: 1.0,
            vertical: true,
        };
        assert_eq!(to(10, 705, false), left);
        assert_eq!(to(2550, 705, false), Placement { x: 1.0, ..left });
        assert!(!to(10, 10, false).vertical);
        // Free, it stays exactly where it is dropped.
        let p = to(1000, 500, true);
        let c = lay_out(4, AREA, 1.0, 0.0, (120, 500), &p).bounds.center();
        assert!((c.0 - 1000).abs() <= 1 && (c.1 - 500).abs() <= 1, "{c:?}");
    }

    #[test]
    fn impossible_values_are_fixed() {
        let p = Placement {
            x: f64::NAN,
            y: -3.0,
            size: 99.0,
            vertical: true,
        };
        let good = Placement {
            x: 0.5,
            y: 0.0,
            size: LARGEST,
            vertical: true,
        };
        assert_eq!(p.fixed(), good);
    }
}
