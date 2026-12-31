//! The panel with instructions and buttons, shared by the screens that cover everything.

use crate::canvas::{Canvas, Weight};
use crate::style;
use crate::zones::Rect;

/// Height of the strip where the panel goes, at 100 % scale.
pub const STRIP: f32 = 180.0;

/// Strip at the bottom of the work area, or at the top when something else is down there.
pub fn strip(area: Rect, k: f32, on_top: bool) -> Rect {
    let tall = (STRIP * k) as i32;
    if on_top {
        Rect {
            bottom: area.top + tall,
            ..area
        }
    } else {
        Rect {
            top: area.bottom - tall,
            ..area
        }
    }
}

/// Whether `busy` would be under the panel in its usual place.
pub fn in_the_way(area: Rect, k: f32, busy: Rect) -> bool {
    let half = (390.0 * k) as i32;
    let (cx, _) = area.center();
    let usual = Rect {
        left: cx - half,
        right: cx + half,
        ..strip(area, k, false)
    };
    usual.intersection(&busy).area() > 0
}

/// Draws it at the bottom of `area`. The first button is the main one. Returns where each
/// button ended up.
pub fn paint<B: Copy>(
    l: &Canvas,
    area: Rect,
    k: f32,
    (line1, line2): (&str, &str),
    buttons: &[(&str, B)],
    pointer: Option<(i32, i32)>,
) -> Vec<(Rect, B)> {
    let px = |v: f32| (v * k).round() as i32;
    let widths: Vec<i32> = buttons
        .iter()
        .map(|(t, _)| l.measure(t, 14.0 * k, Weight::Bold) + px(32.0))
        .collect();
    let row = widths.iter().sum::<i32>() + px(10.0) * (widths.len() as i32 - 1);
    let width = l
        .measure(line1, 17.0 * k, Weight::Bold)
        .max(l.measure(line2, 14.0 * k, Weight::Bold))
        .max(row)
        + px(48.0);
    let width = width.min(area.width() - px(16.0));
    let height = px(136.0);
    let x = area.center().0 - width / 2;
    let y = area.bottom - height - px(28.0);
    let whole = Rect::new(x, y, x + width, y + height);
    l.fill(whole, 22.0 * k, style::GLASS);
    l.border(whole, 22.0 * k, style::EDGE, k, false);
    let line = |a: f32, b: f32| Rect::new(x, y + px(a), x + width, y + px(b));
    l.text(
        line1,
        line(14.0, 40.0),
        16.0 * k,
        Weight::Bold,
        style::WHITE,
    );
    l.text(line2, line(40.0, 64.0), 13.0 * k, Weight::Bold, style::GRAY);

    let mut bx = area.center().0 - row / 2;
    let mut places = Vec::new();
    for (i, ((t, b), w)) in buttons.iter().zip(widths).enumerate() {
        let r = Rect::new(bx, y + px(78.0), bx + w, y + px(118.0));
        let hovered = pointer.is_some_and(|(x, y)| r.contains(x, y));
        let (back, color) = match (i, hovered) {
            (0, false) => (0xE6FF_FFFF, style::BLACK),
            (0, true) => (style::WHITE, style::BLACK),
            (_, false) => (0x26FF_FFFF, style::WHITE),
            (_, true) => (0x52FF_FFFF, style::WHITE),
        };
        l.fill(r, 12.0 * k, back);
        l.text(t, r, 14.0 * k, Weight::Bold, color);
        places.push((r, *b));
        bx += w + px(10.0);
    }
    places
}
