//! Pure geometry: rectangles and zones. Uses nothing from Windows, so it is easy to test.

use serde::{Deserialize, Serialize};

/// Rectangle in pixels. `right` and `bottom` are exclusive, as in Windows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    /// Makes the rectangle between two corners, in any order.
    pub fn between(a: (i32, i32), b: (i32, i32)) -> Self {
        Self::new(a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1))
    }

    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }

    pub fn area(&self) -> i64 {
        i64::from(self.width().max(0)) * i64::from(self.height().max(0))
    }

    pub fn center(&self) -> (i32, i32) {
        (self.left + self.width() / 2, self.top + self.height() / 2)
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    pub fn shift_by(&self, dx: i32, dy: i32) -> Self {
        Self::new(
            self.left + dx,
            self.top + dy,
            self.right + dx,
            self.bottom + dy,
        )
    }

    pub fn intersection(&self, o: &Rect) -> Rect {
        let r = Rect::new(
            self.left.max(o.left),
            self.top.max(o.top),
            self.right.min(o.right),
            self.bottom.min(o.bottom),
        );
        if r.width() > 0 && r.height() > 0 {
            r
        } else {
            Rect::default()
        }
    }
}

/// A drawn zone. Stored as fractions (0 to 1) of the work area, so it still works if
/// you change the resolution. Storing the four edges, instead of position and size,
/// makes two neighboring zones land on the same pixel.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Zone {
    pub id: u32,
    #[serde(alias = "izq")]
    pub left: f64,
    #[serde(alias = "arr")]
    pub top: f64,
    #[serde(alias = "der")]
    pub right: f64,
    #[serde(alias = "aba")]
    pub bottom: f64,
}

impl Zone {
    pub fn from_pixels(id: u32, r: Rect, area: Rect) -> Self {
        let (w, h) = (
            f64::from(area.width().max(1)),
            f64::from(area.height().max(1)),
        );
        Self {
            id,
            left: f64::from(r.left - area.left) / w,
            top: f64::from(r.top - area.top) / h,
            right: f64::from(r.right - area.left) / w,
            bottom: f64::from(r.bottom - area.top) / h,
        }
    }

    pub fn to_pixels(self, area: Rect) -> Rect {
        let (w, h) = (f64::from(area.width()), f64::from(area.height()));
        Rect::new(
            area.left + (self.left * w).round() as i32,
            area.top + (self.top * h).round() as i32,
            area.left + (self.right * w).round() as i32,
            area.top + (self.bottom * h).round() as i32,
        )
    }

    /// Rejects impossible values, in case someone edits the file by hand.
    pub fn is_valid(&self) -> bool {
        let v = [self.left, self.top, self.right, self.bottom];
        v.iter()
            .all(|n| n.is_finite() && (-0.001..=1.001).contains(n))
            && self.right - self.left > 0.01
            && self.bottom - self.top > 0.01
    }
}

/// Applies the gap between windows: full against the screen edge and half each between
/// two neighboring zones, so every gap measures the same.
pub fn with_gap(r: Rect, area: Rect, sep: i32) -> Rect {
    let half = sep / 2;
    let rest = sep - half;
    let s = Rect::new(
        r.left + if r.left <= area.left { sep } else { half },
        r.top + if r.top <= area.top { sep } else { half },
        r.right - if r.right >= area.right { sep } else { rest },
        r.bottom - if r.bottom >= area.bottom { sep } else { rest },
    );
    if s.width() > 0 && s.height() > 0 {
        s
    } else {
        r
    }
}

/// Index of the rectangle under the point. If several overlap, the smallest wins,
/// which would otherwise be impossible to reach.
pub fn under_point(rects: &[Rect], x: i32, y: i32) -> Option<usize> {
    (0..rects.len())
        .filter(|&i| rects[i].contains(x, y))
        .min_by_key(|&i| rects[i].area())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// Finds the nearest zone in a direction. Prefers the ones straight ahead.
pub fn neighbor(rects: &[Rect], start: Rect, dir: Direction) -> Option<usize> {
    let (cx, cy) = start.center();
    (0..rects.len())
        .filter_map(|i| {
            let (x, y) = rects[i].center();
            let (advance, sideways) = match dir {
                Direction::Left => (cx - x, (cy - y).abs()),
                Direction::Right => (x - cx, (cy - y).abs()),
                Direction::Up => (cy - y, (cx - x).abs()),
                Direction::Down => (y - cy, (cx - x).abs()),
            };
            // It has to really advance: a few pixels do not count.
            (advance > 20).then_some((i64::from(advance) + 2 * i64::from(sideways), i))
        })
        .min()
        .map(|(_, i)| i)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect::new(-1080, 0, 0, 1880);

    #[test]
    fn pixels_round_trip() {
        for r in [
            Rect::new(-1080, 0, -540, 1880),
            Rect::new(-541, 13, -7, 999),
        ] {
            assert_eq!(Zone::from_pixels(1, r, AREA).to_pixels(AREA), r);
        }
    }

    #[test]
    fn neighbors_stay_joined_at_other_resolutions() {
        let smaller = Rect::new(0, 0, 1366, 728);
        let a = Zone::from_pixels(1, Rect::new(-1080, 0, -701, 1880), AREA);
        let b = Zone::from_pixels(2, Rect::new(-701, 0, 0, 1880), AREA);
        assert_eq!(a.to_pixels(smaller).right, b.to_pixels(smaller).left);
    }

    #[test]
    fn even_gap() {
        let area = Rect::new(0, 0, 1000, 500);
        for sep in [0, 7, 8] {
            let a = with_gap(Rect::new(0, 0, 500, 500), area, sep);
            let b = with_gap(Rect::new(500, 0, 1000, 500), area, sep);
            assert_eq!(
                (a.left, b.left - a.right, area.right - b.right),
                (sep, sep, sep)
            );
        }
    }

    #[test]
    fn smallest_overlapping_wins() {
        let rs = [Rect::new(0, 0, 100, 100), Rect::new(40, 40, 60, 60)];
        assert_eq!(under_point(&rs, 50, 50), Some(1));
        assert_eq!(under_point(&rs, 5, 5), Some(0));
        assert_eq!(under_point(&rs, 500, 5), None);
    }

    #[test]
    fn neighbor_by_direction() {
        let rs = [
            Rect::new(0, 0, 500, 1000),
            Rect::new(500, 0, 1000, 500),
            Rect::new(500, 500, 1000, 1000),
        ];
        assert_eq!(neighbor(&rs, rs[1], Direction::Down), Some(2));
        assert_eq!(neighbor(&rs, rs[2], Direction::Left), Some(0));
        assert_eq!(neighbor(&rs, rs[0], Direction::Left), None);
    }

    #[test]
    fn invalid_zones() {
        let z = |left, right| Zone {
            id: 1,
            left,
            top: 0.0,
            right,
            bottom: 1.0,
        };
        assert!(z(0.0, 0.5).is_valid());
        assert!(!z(0.5, 0.5).is_valid());
        assert!(!z(0.0, 7.0).is_valid());
        assert!(!z(f64::NAN, 1.0).is_valid());
    }
}
