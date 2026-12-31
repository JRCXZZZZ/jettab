//! The "brain" of the editor: what happens when drawing, moving, resizing or deleting panes.
//! It only works with numbers; the window and the colors live in `editor.rs`.

use crate::zones::{under_point, Rect, Zone};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pane {
    pub id: u32,
    pub r: Rect,
}

/// Which edges are being resized. Two at once make a corner.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Edges {
    pub left: bool,
    pub top: bool,
    pub right: bool,
    pub bottom: bool,
}

impl Edges {
    pub fn any_edge(&self) -> bool {
        self.left || self.top || self.right || self.bottom
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Top,
    Right,
    Bottom,
}

impl Side {
    fn opposite(self) -> Self {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
            Side::Top => Side::Bottom,
            Side::Bottom => Side::Top,
        }
    }
}

/// A neighboring pane whose edge follows the one being resized.
#[derive(Clone, Copy, Debug)]
struct Link {
    pane: usize,
    own: Side,
    its: Side,
}

#[derive(Clone, Debug, Default)]
pub enum Action {
    #[default]
    Nothing,
    Drawing {
        anchor: (i32, i32),
        current: Rect,
    },
    Moving {
        pane: usize,
        start: (i32, i32),
        original: Rect,
        /// Pane it would swap places with if released now.
        swap_with: Option<usize>,
    },
    Resizing {
        pane: usize,
        edges: Edges,
        start: (i32, i32),
        originals: Vec<Pane>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Guide {
    Vertical(i32),
    Horizontal(i32),
}

pub struct Model {
    pub area: Rect,
    pub panes: Vec<Pane>,
    pub sel: Option<usize>,
    pub action: Action,
    pub guides: Vec<Guide>,
    history: Vec<Vec<Pane>>,
    /// Ids are never reused: an app placed in a deleted zone must not show up in the
    /// next one you draw.
    next_id: u32,
    initial: Vec<Pane>,
    links: Vec<Link>,
    /// Distance, in pixels, at which snapping acts.
    snap: i32,
    /// Distance at which an edge can be grabbed.
    grab: i32,
    minimum: i32,
}

/// Takes `v` to the nearest line if it is within reach.
fn snap_to(v: i32, lines: &[i32], reach: i32) -> i32 {
    lines
        .iter()
        .copied()
        .filter(|l| (l - v).abs() <= reach)
        .min_by_key(|l| (l - v).abs())
        .unwrap_or(v)
}

fn side_value(r: &Rect, l: Side) -> i32 {
    match l {
        Side::Left => r.left,
        Side::Top => r.top,
        Side::Right => r.right,
        Side::Bottom => r.bottom,
    }
}

fn put(r: &mut Rect, l: Side, v: i32) {
    match l {
        Side::Left => r.left = v,
        Side::Top => r.top = v,
        Side::Right => r.right = v,
        Side::Bottom => r.bottom = v,
    }
}

impl Model {
    /// `area` is the work area inside the editor window; `scale` is the monitor's.
    pub fn new(area: Rect, zones: &[Zone], scale: f32) -> Self {
        let px = |v: f32| (v * scale).round() as i32;
        let panes: Vec<Pane> = zones
            .iter()
            .map(|z| Pane {
                id: z.id,
                r: z.to_pixels(area),
            })
            .collect();
        Self {
            area,
            next_id: panes.iter().map(|c| c.id).max().unwrap_or(0) + 1,
            initial: panes.clone(),
            panes,
            sel: None,
            action: Action::Nothing,
            guides: Vec::new(),
            history: Vec::new(),
            links: Vec::new(),
            snap: px(12.0),
            grab: px(9.0),
            minimum: px(90.0),
        }
    }

    pub fn zones(&self) -> Vec<Zone> {
        self.panes
            .iter()
            .map(|c| Zone::from_pixels(c.id, c.r, self.area))
            .collect()
    }

    /// Starts over with other zones, as if they had just been opened.
    pub fn load(&mut self, zones: &[Zone]) {
        self.cancel();
        let pane = |z: &Zone| Pane {
            id: z.id,
            r: z.to_pixels(self.area),
        };
        self.panes = zones.iter().map(pane).collect();
        self.initial = self.panes.clone();
        let last = self.panes.iter().map(|p| p.id).max().unwrap_or(0);
        self.next_id = self.next_id.max(last + 1);
        self.history.clear();
        self.sel = None;
    }

    /// What there is now counts as unchanged from here on.
    pub fn settle(&mut self) {
        self.initial = self.panes.clone();
    }

    pub fn changed(&self) -> bool {
        self.panes != self.initial
    }

    pub fn busy(&self) -> bool {
        !matches!(self.action, Action::Nothing)
    }

    fn rects(&self) -> Vec<Rect> {
        self.panes.iter().map(|c| c.r).collect()
    }

    /// What is under the mouse: the pane and the edges that would be grabbed.
    pub fn hit_test(&self, x: i32, y: i32) -> Option<(usize, Edges)> {
        let g = self.grab;
        let edges = |r: &Rect| {
            let inside = x >= r.left - g && x < r.right + g && y >= r.top - g && y < r.bottom + g;
            let mut b = Edges::default();
            if inside {
                b.left = (x - r.left).abs() <= g;
                b.right = !b.left && (x - r.right).abs() <= g;
                b.top = (y - r.top).abs() <= g;
                b.bottom = !b.top && (y - r.bottom).abs() <= g;
            }
            b
        };
        // The selected one wins: it can be grabbed even if it shares an edge with another.
        if let Some(i) = self.sel {
            let b = edges(&self.panes[i].r);
            if b.any_edge() {
                return Some((i, b));
            }
        }
        if let Some(i) = under_point(&self.rects(), x, y) {
            return Some((i, edges(&self.panes[i].r)));
        }
        (0..self.panes.len())
            .map(|i| (i, edges(&self.panes[i].r)))
            .find(|(_, b)| b.any_edge())
    }

    /// Lines that panes snap to: edges and center of the area, and the other panes.
    fn lines(&self, except: &[usize]) -> (Vec<i32>, Vec<i32>) {
        let (cx, cy) = self.area.center();
        let mut xs = vec![self.area.left, self.area.right, cx];
        let mut ys = vec![self.area.top, self.area.bottom, cy];
        for (i, c) in self.panes.iter().enumerate() {
            if !except.contains(&i) {
                xs.extend([c.r.left, c.r.right]);
                ys.extend([c.r.top, c.r.bottom]);
            }
        }
        (xs, ys)
    }

    fn clamp_to_area(&self, x: i32, y: i32) -> (i32, i32) {
        (
            x.clamp(self.area.left, self.area.right),
            y.clamp(self.area.top, self.area.bottom),
        )
    }

    fn remember(&mut self) {
        self.history.push(self.panes.clone());
        if self.history.len() > 200 {
            self.history.remove(0);
        }
    }

    pub fn press(&mut self, x: i32, y: i32, ctrl: bool, free: bool) {
        if self.busy() {
            self.release();
        }
        if ctrl {
            let (x, y) = self.clamp_to_area(x, y);
            let (xs, ys) = self.lines(&[]);
            let reach = if free { 0 } else { self.snap };
            let anchor = (snap_to(x, &xs, reach), snap_to(y, &ys, reach));
            self.sel = None;
            self.action = Action::Drawing {
                anchor,
                current: Rect::between(anchor, anchor),
            };
            return;
        }
        let Some((i, edges)) = self.hit_test(x, y) else {
            self.sel = None;
            return;
        };
        self.sel = Some(i);
        self.remember();
        if edges.any_edge() {
            self.links = if free {
                Vec::new()
            } else {
                self.find_links(i, edges)
            };
            self.action = Action::Resizing {
                pane: i,
                edges,
                start: (x, y),
                originals: self.panes.clone(),
            };
        } else {
            self.action = Action::Moving {
                pane: i,
                start: (x, y),
                original: self.panes[i].r,
                swap_with: None,
            };
        }
    }

    /// Neighbors joined to the resized edge, so no gaps or overlaps appear.
    /// It works as a chain: if the edge moves a neighbor, it also moves those it touches there.
    fn find_links(&self, i: usize, b: Edges) -> Vec<Link> {
        let mut links = Vec::new();
        for (enabled, own) in [
            (b.left, Side::Left),
            (b.right, Side::Right),
            (b.top, Side::Top),
            (b.bottom, Side::Bottom),
        ] {
            if !enabled {
                continue;
            }
            let line = side_value(&self.panes[i].r, own);
            let mut visited = vec![(i, own)];
            let mut n = 0;
            while n < visited.len() {
                let (current, side) = visited[n];
                n += 1;
                let r = self.panes[current].r;
                let its = side.opposite();
                for (j, c) in self.panes.iter().enumerate() {
                    let facing = if matches!(side, Side::Left | Side::Right) {
                        c.r.top < r.bottom && c.r.bottom > r.top
                    } else {
                        c.r.left < r.right && c.r.right > r.left
                    };
                    let free = !visited.iter().any(|(k, _)| *k == j);
                    if free && facing && side_value(&c.r, its) == line {
                        visited.push((j, its));
                        links.push(Link { pane: j, own, its });
                    }
                }
            }
        }
        links
    }

    /// Moves the mouse. `ctrl` and `button` are the current state; `free` (Alt) turns off snapping and swaps.
    pub fn move_to(&mut self, x: i32, y: i32, ctrl: bool, button: bool, free: bool) {
        let drawing = matches!(self.action, Action::Drawing { .. });
        if self.busy() && (!button || (drawing && !ctrl)) {
            // The button was released outside the window, or Ctrl was released: the pane is done.
            self.release();
            return;
        }
        let reach = if free { 0 } else { self.snap };
        self.guides.clear();
        match std::mem::take(&mut self.action) {
            Action::Nothing => {}
            Action::Drawing { anchor, .. } => {
                let (x, y) = self.clamp_to_area(x, y);
                let (xs, ys) = self.lines(&[]);
                let p = (snap_to(x, &xs, reach), snap_to(y, &ys, reach));
                if !free {
                    self.mark_guides(&xs, &ys, &[p.0], &[p.1]);
                }
                self.action = Action::Drawing {
                    anchor,
                    current: Rect::between(anchor, p),
                };
            }
            Action::Moving {
                pane,
                start,
                original,
                ..
            } => {
                let a = self.area;
                let mut r = original.shift_by(x - start.0, y - start.1);
                let (xs, ys) = self.lines(&[pane]);
                let best = |edges: [i32; 2], lines: &[i32]| {
                    edges
                        .iter()
                        .map(|&v| snap_to(v, lines, reach) - v)
                        .filter(|d| *d != 0 || edges.iter().any(|b| lines.contains(b)))
                        .min_by_key(|d| d.abs())
                        .unwrap_or(0)
                };
                r = r.shift_by(best([r.left, r.right], &xs), best([r.top, r.bottom], &ys));
                r = r.shift_by(
                    (a.left - r.left).max(0) + (a.right - r.right).min(0),
                    (a.top - r.top).max(0) + (a.bottom - r.bottom).min(0),
                );
                self.panes[pane].r = r;
                let other_rects: Vec<Rect> = self
                    .panes
                    .iter()
                    .enumerate()
                    .map(|(i, c)| if i == pane { Rect::default() } else { c.r })
                    .collect();
                // Inside its own original spot there is no swap, even if it overlaps.
                let swap_with = if free || original.contains(x, y) {
                    None
                } else {
                    under_point(&other_rects, x, y)
                };
                if swap_with.is_none() && !free {
                    self.mark_guides(&xs, &ys, &[r.left, r.right], &[r.top, r.bottom]);
                }
                self.action = Action::Moving {
                    pane,
                    start,
                    original,
                    swap_with,
                };
            }
            Action::Resizing {
                pane,
                edges,
                start,
                originals,
            } => {
                self.panes.clone_from(&originals);
                let except: Vec<usize> = std::iter::once(pane)
                    .chain(self.links.iter().map(|e| e.pane))
                    .collect();
                let (xs, ys) = self.lines(&except);
                let original = originals[pane].r;
                let (mut gx, mut gy) = (Vec::new(), Vec::new());
                for (enabled, side) in [
                    (edges.left, Side::Left),
                    (edges.right, Side::Right),
                    (edges.top, Side::Top),
                    (edges.bottom, Side::Bottom),
                ] {
                    if !enabled {
                        continue;
                    }
                    let horizontal = matches!(side, Side::Left | Side::Right);
                    let (delta, lines) = if horizontal {
                        (x - start.0, &xs)
                    } else {
                        (y - start.1, &ys)
                    };
                    let v = snap_to(side_value(&original, side) + delta, lines, reach);
                    let v = self.limit(pane, side, v);
                    put(&mut self.panes[pane].r, side, v);
                    for e in self.links.iter().filter(|e| e.own == side) {
                        put(&mut self.panes[e.pane].r, e.its, v);
                    }
                    if horizontal {
                        gx.push(v)
                    } else {
                        gy.push(v)
                    }
                }
                if !free {
                    self.mark_guides(&xs, &ys, &gx, &gy);
                }
                self.action = Action::Resizing {
                    pane,
                    edges,
                    start,
                    originals,
                };
            }
        }
    }

    /// Prevents leaving the area or making a pane (or its neighbor) too small.
    fn limit(&self, pane: usize, side: Side, v: i32) -> i32 {
        let (mut min, mut max) = match side {
            Side::Left | Side::Right => (self.area.left, self.area.right),
            Side::Top | Side::Bottom => (self.area.top, self.area.bottom),
        };
        let m = self.minimum;
        let mut apply = |r: &Rect, l: Side| match l {
            Side::Left => max = max.min(r.right - m),
            Side::Top => max = max.min(r.bottom - m),
            Side::Right => min = min.max(r.left + m),
            Side::Bottom => min = min.max(r.top + m),
        };
        apply(&self.panes[pane].r, side);
        for e in self.links.iter().filter(|e| e.own == side) {
            apply(&self.panes[e.pane].r, e.its);
        }
        if min > max {
            side_value(&self.panes[pane].r, side)
        } else {
            v.clamp(min, max)
        }
    }

    fn mark_guides(&mut self, xs: &[i32], ys: &[i32], px: &[i32], py: &[i32]) {
        self.guides.extend(
            px.iter()
                .filter(|v| xs.contains(v))
                .map(|&v| Guide::Vertical(v)),
        );
        self.guides.extend(
            py.iter()
                .filter(|v| ys.contains(v))
                .map(|&v| Guide::Horizontal(v)),
        );
    }

    /// Ends the current action and keeps the result.
    pub fn release(&mut self) {
        self.guides.clear();
        match std::mem::take(&mut self.action) {
            Action::Nothing => {}
            Action::Drawing { current, .. } => {
                if current.width() >= self.minimum && current.height() >= self.minimum {
                    self.remember();
                    let id = self.next_id;
                    self.next_id += 1;
                    self.panes.push(Pane { id, r: current });
                    self.sel = Some(self.panes.len() - 1);
                }
            }
            Action::Moving {
                pane,
                original,
                swap_with,
                ..
            } => {
                if let Some(other) = swap_with {
                    self.panes[pane].r = self.panes[other].r;
                    self.panes[other].r = original;
                }
                self.forget_if_same();
            }
            Action::Resizing { .. } => self.forget_if_same(),
        }
        self.links.clear();
    }

    fn forget_if_same(&mut self) {
        if self.history.last() == Some(&self.panes) {
            self.history.pop();
        }
    }

    /// Drops the current action. Returns `false` if there was none.
    pub fn cancel(&mut self) -> bool {
        self.guides.clear();
        self.links.clear();
        match std::mem::take(&mut self.action) {
            Action::Nothing => false,
            Action::Drawing { .. } => true,
            Action::Moving { .. } | Action::Resizing { .. } => {
                if let Some(c) = self.history.pop() {
                    self.panes = c;
                }
                true
            }
        }
    }

    pub fn undo(&mut self) {
        if !self.cancel() {
            if let Some(c) = self.history.pop() {
                self.panes = c;
                self.sel = None;
            }
        }
    }

    pub fn delete(&mut self) {
        self.cancel();
        if let Some(i) = self.sel.take() {
            self.remember();
            self.panes.remove(i);
        }
    }

    pub fn clear_all(&mut self) {
        self.cancel();
        if !self.panes.is_empty() {
            self.remember();
            self.panes.clear();
            self.sel = None;
        }
    }

    /// Gives number `n` to the selected pane; the one that had it gets the other number.
    pub fn renumber(&mut self, n: usize) {
        if let Some(i) = self.sel {
            if !self.busy() && n >= 1 && n <= self.panes.len() && n - 1 != i {
                self.remember();
                self.panes.swap(i, n - 1);
                self.sel = Some(n - 1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> Model {
        Model::new(Rect::new(0, 0, 1000, 800), &[], 1.0)
    }

    fn draw(m: &mut Model, a: (i32, i32), b: (i32, i32)) {
        m.press(a.0, a.1, true, false);
        m.move_to(b.0, b.1, true, true, false);
        m.release();
    }

    fn drag_by(m: &mut Model, a: (i32, i32), b: (i32, i32)) {
        m.press(a.0, a.1, false, false);
        m.move_to(b.0, b.1, false, true, false);
        m.release();
    }

    /// Two halves: 1 on the left, 2 on the right.
    fn halves() -> Model {
        let mut m = model();
        draw(&mut m, (3, 4), (495, 797));
        draw(&mut m, (506, 2), (998, 795));
        m
    }

    #[test]
    fn drawing_snaps_to_edges_and_center() {
        let m = halves();
        assert_eq!(m.panes[0].r, Rect::new(0, 0, 500, 800));
        assert_eq!(m.panes[1].r, Rect::new(500, 0, 1000, 800));
        assert_eq!((m.panes[0].id, m.panes[1].id), (1, 2));
    }

    #[test]
    fn no_drawing_without_ctrl() {
        let mut m = model();
        drag_by(&mut m, (10, 10), (600, 600));
        assert!(m.panes.is_empty() && !m.changed());
    }

    #[test]
    fn releasing_ctrl_mid_draw_keeps_the_pane() {
        let mut m = model();
        m.press(100, 100, true, false);
        m.move_to(400, 400, true, true, false);
        m.move_to(700, 700, false, true, false);
        assert_eq!(
            m.panes[0].r,
            Rect::new(100, 100, 400, 400).intersection(&m.area)
        );
        assert!(!m.busy());
    }

    #[test]
    fn tiny_panes_are_ignored() {
        let mut m = model();
        draw(&mut m, (200, 200), (230, 230));
        assert!(m.panes.is_empty());
    }

    #[test]
    fn moving_stays_on_screen() {
        let mut m = model();
        draw(&mut m, (100, 100), (300, 300));
        drag_by(&mut m, (200, 200), (5000, -5000));
        assert_eq!(m.panes[0].r, Rect::new(800, 0, 1000, 200));
    }

    #[test]
    fn moving_snaps_to_another_pane() {
        let mut m = model();
        draw(&mut m, (0, 0), (300, 300));
        draw(&mut m, (550, 420), (750, 620));
        drag_by(&mut m, (650, 520), (408, 520));
        assert_eq!(m.panes[1].r.left, 300);
    }

    #[test]
    fn dropping_on_another_swaps() {
        let mut m = halves();
        drag_by(&mut m, (250, 400), (750, 400));
        assert_eq!(m.panes[0].r, Rect::new(500, 0, 1000, 800));
        assert_eq!(m.panes[1].r, Rect::new(0, 0, 500, 800));
    }

    #[test]
    fn resizing_a_shared_edge_moves_both() {
        let mut m = halves();
        drag_by(&mut m, (500, 400), (650, 400));
        assert_eq!((m.panes[0].r.right, m.panes[1].r.left), (650, 650));
    }

    #[test]
    fn resizing_moves_the_whole_chain() {
        let mut m = model();
        draw(&mut m, (0, 0), (500, 800)); // full left side
        draw(&mut m, (500, 0), (1000, 400)); // top right
        draw(&mut m, (500, 400), (1000, 800)); // bottom right
        m.sel = Some(1);
        drag_by(&mut m, (500, 200), (650, 200));
        assert_eq!(
            m.panes
                .iter()
                .map(|c| (c.r.left, c.r.right))
                .collect::<Vec<_>>(),
            [(0, 650), (650, 1000), (650, 1000)]
        );
    }

    #[test]
    fn in_a_grid_only_its_row_moves() {
        let mut m = model();
        for (a, b) in [((0, 0), (500, 400)), ((500, 0), (1000, 400))] {
            draw(&mut m, a, b);
            draw(&mut m, (a.0, 400), (b.0, 800));
        }
        m.sel = Some(0);
        drag_by(&mut m, (500, 200), (650, 200));
        let edges: Vec<_> = m.panes.iter().map(|c| (c.r.left, c.r.right)).collect();
        assert_eq!(edges, [(0, 650), (0, 500), (650, 1000), (500, 1000)]);
    }

    #[test]
    fn resizing_respects_the_neighbor_minimum() {
        let mut m = halves();
        drag_by(&mut m, (499, 400), (990, 400));
        assert_eq!((m.panes[0].r.right, m.panes[1].r.width()), (910, 90));
    }

    #[test]
    fn undo_and_cancel() {
        let mut m = halves();
        let before = m.panes.clone();
        drag_by(&mut m, (250, 400), (750, 400));
        m.undo();
        assert_eq!(m.panes, before);
        m.press(250, 400, false, false);
        m.move_to(900, 400, false, true, false);
        assert!(m.cancel());
        assert_eq!(m.panes, before);
        // A click without moving does not use up an undo step.
        m.press(250, 400, false, false);
        m.release();
        m.undo();
        assert_eq!(m.panes.len(), 1);
    }

    #[test]
    fn delete_and_number() {
        let mut m = halves();
        m.renumber(1);
        assert_eq!((m.panes[0].id, m.sel), (2, Some(0)));
        m.renumber(9);
        assert_eq!(m.sel, Some(0));
        m.delete();
        assert_eq!((m.panes.len(), m.panes[0].id, m.sel), (1, 1, None));
    }
}
