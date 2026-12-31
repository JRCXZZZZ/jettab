//! The island: a pill at the top center with your open apps that grows as you approach.
//!
//! `t` goes from 0 (closed) to 1 (open) and a spring moves it, hence the small bounce.
//! Every position is a blend of the closed and open shapes according to `t`.

use crate::apps::App;
use crate::canvas::{Canvas, Weight};
use crate::style;
use crate::zones::Rect;
use std::time::Instant;

/// Icons that peek out while the island is closed.
const PEEKING: usize = 6;
const CELL: f32 = 96.0;
const TEXT_CLOSED: &str = "Place your apps";
const TEXT_EMPTY: &str = "No open apps";
const HINT: &str = "Drag an app to a zone, or click it to use the selected or next free one";
const HINT_NO_ZONES: &str = "First, draw a zone with Ctrl + drag";

#[derive(Default)]
pub struct Island {
    pub t: f32,
    velocity: f32,
    pub opened: bool,
    last_tick: Option<Instant>,
}

impl Island {
    /// Changes the goal. Returns whether the animation has to start.
    pub fn open(&mut self, si: bool) -> bool {
        let changes = self.opened != si;
        self.opened = si;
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
        let continues = self.step(dt);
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
    icons: Vec<Rect>,
}

fn blend(a: i32, b: i32, t: f32) -> i32 {
    (a as f32 + (b - a) as f32 * t).round() as i32
}

fn blend_rect(a: Rect, b: Rect, t: f32) -> Rect {
    Rect::new(
        blend(a.izq, b.izq, t),
        blend(a.top, b.top, t),
        blend(a.der, b.der, t),
        blend(a.bottom, b.bottom, t),
    )
}

/// `widths` are those of the closed text and the hint, already measured in pixels.
pub fn lay_out(n: usize, area: Rect, k: f32, t: f32, widths: (i32, i32)) -> Arrangement {
    let px = |v: f32| (v * k).round() as i32;
    let cx = area.center().0;
    let y = area.top + px(12.0);
    let centered = |width: i32, height: i32| {
        let width = width.min(area.width() - px(16.0));
        Rect::new(cx - width / 2, y, cx - width / 2 + width, y + height)
    };

    let peeking = n.min(PEEKING) as i32;
    let row = peeking * px(32.0);
    let closed = centered(row + widths.0 + px(36.0), px(44.0));

    let fit = ((area.width() - px(48.0)) / px(CELL)).clamp(1, 10) as usize;
    let columns = n.clamp(1, fit);
    let rows = n.div_ceil(columns).max(1) as i32;
    let width = (columns as i32 * px(CELL)).max(widths.1) + px(32.0);
    let opened = centered(width, rows * px(CELL) + px(50.0));
    // Without apps there is nothing to open.
    let t = if n == 0 { 0.0 } else { t };

    let mut cells = Vec::new();
    let mut icons = Vec::new();
    for i in 0..n {
        let (f, c) = ((i / columns) as i32, (i % columns) as i32);
        // The last row may be incomplete: center it.
        let in_row = (n - f as usize * columns).min(columns) as i32;
        let x = cx - in_row * px(CELL) / 2 + c * px(CELL);
        let y0 = opened.top + px(10.0) + f * px(CELL);
        cells.push(Rect::new(x, y0, x + px(CELL), y0 + px(CELL)));
        let side = px(48.0);
        let ix = x + (px(CELL) - side) / 2;
        let big = Rect::new(ix, y0 + px(10.0), ix + side, y0 + px(10.0) + side);
        // The ones that do not peek grow out of the last visible one.
        let spot = i.min(PEEKING - 1) as i32;
        let side = if i < PEEKING { px(24.0) } else { 0 };
        let (mx, my) = (
            closed.izq + px(16.0) + spot * px(32.0) + px(12.0),
            closed.center().1,
        );
        let small = Rect::new(
            mx - side / 2,
            my - side / 2,
            mx - side / 2 + side,
            my - side / 2 + side,
        );
        icons.push(blend_rect(small, big, t));
    }
    Arrangement {
        bounds: blend_rect(closed, opened, t),
        cells,
        icons,
    }
}

pub fn closed_text(n: usize) -> &'static str {
    if n == 0 {
        TEXT_EMPTY
    } else {
        TEXT_CLOSED
    }
}

pub fn measure(l: &Canvas, n: usize, k: f32) -> (i32, i32) {
    (
        l.measure(closed_text(n), 15.0 * k, Weight::Strong),
        l.measure(HINT, 14.0 * k, Weight::Normal),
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
}

pub fn paint(l: &Canvas, d: &Arrangement, k: f32, t: f32, x: &Detail) {
    let px = |v: f32| (v * k).round() as i32;
    let radius = (22.0 + 10.0 * t.clamp(0.0, 1.0)) * k;
    l.fill(d.bounds, radius, style::GLASS);
    l.border(d.bounds, radius, style::EDGE, k, false);

    let n = x.apps.len();
    // The text of each shape fades out before the other one appears.
    let closed = if n == 0 { 1.0 } else { 1.0 - t * 3.0 };
    let opened = if n == 0 { 0.0 } else { (t - 0.6) * 2.5 };
    if closed > 0.05 {
        let izq = d.bounds.izq + px(16.0) + n.min(PEEKING) as i32 * px(32.0);
        let r = Rect {
            izq,
            der: d.bounds.der - px(12.0),
            ..d.bounds
        };
        let color = fade(style::WHITE, closed);
        l.text(closed_text(n), r, 15.0 * k, Weight::Strong, color);
    }
    for (i, a) in x.apps.iter().enumerate() {
        let (cell, r) = (d.cells[i], d.icons[i]);
        if x.hovered == Some(i) && opened > 0.05 {
            let c = Rect::new(
                cell.izq + px(3.0),
                cell.top + px(2.0),
                cell.der - px(3.0),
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
            let name = Rect::new(
                cell.izq + px(4.0),
                cell.top + px(62.0),
                cell.der - px(4.0),
                cell.top + px(86.0),
            );
            let color = fade(style::WHITE, opened);
            l.text(&a.name, name, 13.0 * k, Weight::Normal, color);
        }
        if let (Some(z), true) = (x.numbers[i], opened > 0.3) {
            let (bx, by) = (r.der - px(2.0), r.top + px(2.0));
            let m = px(11.0);
            let balloon = Rect::new(bx - m, by - m, bx + m, by + m);
            l.fill(balloon, m as f32, style::WHITE);
            l.text(
                &z.to_string(),
                balloon,
                13.0 * k,
                Weight::Strong,
                style::BLACK,
            );
        }
    }
    if opened > 0.05 {
        let r = Rect {
            top: d.bounds.bottom - px(36.0),
            bottom: d.bounds.bottom - px(10.0),
            ..d.bounds
        };
        let s = if x.has_zones { HINT } else { HINT_NO_ZONES };
        l.text(s, r, 14.0 * k, Weight::Normal, fade(style::GRAY, opened));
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
        for (area, k) in [(AREA, 1.0), (Rect::new(0, 0, 2160, 3760), 2.0)] {
            for n in [1, 5, 10, 11, 27] {
                let d = lay_out(n, area, k, 1.0, (120, 500));
                assert_eq!(d.cells.len(), n);
                for c in d.cells.iter().chain(&d.icons) {
                    assert_eq!(c.intersection(&d.bounds), *c, "n={n}");
                }
                assert_eq!(d.bounds.intersection(&area), d.bounds);
                let c = lay_out(n, area, k, 0.0, (120, 500));
                assert!(c.bounds.height() < d.bounds.height());
            }
        }
        assert!(lay_out(0, AREA, 1.0, 1.0, (120, 500)).cells.is_empty());
    }
}
