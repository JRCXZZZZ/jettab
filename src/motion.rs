//! The short animation when a zone is added or removed.
//!
//! Made to be cheap. The zone is drawn once, and each frame only copies that picture more
//! or less see-through. To change its size only the four sides move: the inside is a single
//! color, which is much faster to mix than a picture. What the zone says is a separate small
//! picture that stays in the center. It lasts a moment and then nothing keeps running.

use crate::canvas::{faded, Canvas};
use crate::zones::Rect;
use std::time::{Duration, Instant};

const LENGTH: Duration = Duration::from_millis(170);
/// From this many pixels on, half the frames are enough.
const LARGE: i64 = 3_000_000;

pub struct Motion {
    pub id: u32,
    /// `true` when the zone is being added, `false` when it goes away.
    pub appears: bool,
    body: Canvas,
    text: Canvas,
    /// Color of the inside, and how far from the sides it begins.
    inside: u32,
    side: i32,
    area: Rect,
    start: Instant,
}

/// Size (1 = normal) and opacity at moment `p`, which goes from 0 to 1.
fn pose(appears: bool, p: f32) -> (f32, f32) {
    let p = p.clamp(0.0, 1.0);
    if appears {
        // Goes slightly past its size and comes back, like the island.
        let q = p - 1.0;
        let bounce = 1.0 + 2.6 * q * q * q + 1.6 * q * q;
        (0.92 + 0.08 * bounce, (0.4 + p * 1.5).min(1.0))
    } else {
        (1.0 - 0.10 * p * p, 1.0 - p)
    }
}

impl Motion {
    /// `body` is the box at rest, taking the space `area`. `text` goes in its center.
    /// The sides, with their curves, are `side` pixels wide.
    pub fn new(
        id: u32,
        appears: bool,
        mut body: Canvas,
        text: Canvas,
        area: Rect,
        side: i32,
    ) -> Self {
        let middle = body.height / 2 * body.width + body.width / 2;
        let inside = body.pixels()[middle as usize];
        Self {
            id,
            appears,
            body,
            text,
            inside,
            side: side.min(area.width() / 3).min(area.height() / 3),
            area,
            start: Instant::now(),
        }
    }

    pub fn finished(&self) -> bool {
        self.start.elapsed() >= LENGTH
    }

    /// Everything it can touch, counting the bounce.
    pub fn reach(&self) -> Rect {
        let (x, y) = (self.area.width() / 40 + 2, self.area.height() / 40 + 2);
        let a = self.area;
        Rect::new(a.left - x, a.top - y, a.right + x, a.bottom + y)
    }

    pub fn paint(&self, l: &Canvas) {
        let p = self.start.elapsed().as_secs_f32() / LENGTH.as_secs_f32();
        let (size, opacity) = pose(self.appears, p);
        let (cx, cy) = self.area.center();
        let half = |v: i32| (v as f32 * size / 2.0).round() as i32;
        let (w, h) = (half(self.area.width()), half(self.area.height()));
        let opacity = (opacity * 255.0) as u8;
        let (width, height, n) = (self.body.width, self.body.height, self.side);
        let (left, top, right, bottom) = (cx - w, cy - h, cx + w, cy + h);
        // Top and bottom, each in two halves that meet in the middle, and then both sides.
        for (x, y, wide, tall, to) in [
            (0, 0, w, n, (left, top)),
            (width - w, 0, w, n, (cx, top)),
            (0, height - n, w, n, (left, bottom - n)),
            (width - w, height - n, w, n, (cx, bottom - n)),
            (0, n, n, h - n, (left, top + n)),
            (0, height - h, n, h - n, (left, cy)),
            (width - n, n, n, h - n, (right - n, top + n)),
            (width - n, height - h, n, h - n, (right - n, cy)),
        ] {
            l.blend(&self.body, Rect::new(x, y, x + wide, y + tall), to, opacity);
        }
        let inside = Rect::new(left + n, top + n, right - n, bottom - n);
        l.tint(inside, faded(self.inside, opacity));
        let t = Rect::new(0, 0, self.text.width, self.text.height);
        let to = (cx - t.width() / 2, cy - t.height() / 2);
        l.blend(&self.text, t, to, opacity);
    }
}

/// Milliseconds between frames: fewer frames when there is a lot to copy.
pub fn frame(all: &[Motion]) -> u32 {
    if all.iter().map(|m| m.area.area()).sum::<i64>() > LARGE {
        30
    } else {
        15
    }
}

/// Whether Windows is set to show animations (Settings > Ease of Access > Display).
pub fn allowed() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::*;
    let mut on = windows::Win32::Foundation::BOOL(1);
    let value = Some(&mut on as *mut _ as *mut _);
    let flags = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0);
    let r = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, value, flags) };
    r.is_err() || on.as_bool()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_and_ends_where_it_should() {
        let (size, opacity) = pose(true, 1.0);
        assert!(
            (size - 1.0).abs() < 0.001 && opacity == 1.0,
            "no jump at the end"
        );
        assert_eq!(pose(false, 0.0), (1.0, 1.0), "no jump at the start");
        assert_eq!(pose(false, 1.0).1, 0.0, "completely gone");
        // The bounce must stay inside what `reach` refreshes, or it would leave traces.
        for i in 0..=100 {
            for appears in [true, false] {
                let (size, opacity) = pose(appears, i as f32 / 100.0);
                assert!((0.85..1.05).contains(&size), "{size}");
                assert!((0.0..=1.0).contains(&opacity));
            }
        }
    }
}
