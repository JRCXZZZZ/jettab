//! Colors and shape of the zones. Shared by the editor and by dragging windows.

use crate::canvas::{Canvas, Icon, Weight};
use crate::zones::Rect;

// Colors as 0xAARRGGBB (AA = opacity). Everything is see-through black and white:
// normal is dark and selected is light, so they stand out on any wallpaper.
pub const WHITE: u32 = 0xFFFF_FFFF;
pub const GRAY: u32 = 0xFFD6_D6D6;
pub const BLACK: u32 = 0xFF10_1010;
/// Background of the button panel and the island.
pub const GLASS: u32 = 0xB40C_0C0C;
/// Thin edge of the panel and the island.
pub const EDGE: u32 = 0x59FF_FFFF;
/// Background of the menu: a bit darker, because it opens on top of other programs.
pub const MENU: u32 = 0xE20C_0C0C;
const INK: u32 = 0xA810_1010;
const INK_SOFT: u32 = 0x7810_1010;
const INK_LIGHT: u32 = 0xD0FF_FFFF;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Normal,
    Hovered,
    Selected,
    /// The spot that was just left.
    Hole,
}

/// What you read inside a zone.
#[derive(Clone, Copy, Default)]
pub struct Content<'a> {
    pub title: &'a str,
    pub detail: &'a str,
    /// App placed there: its icon and name.
    pub app: Option<(Option<&'a Icon>, &'a str)>,
}

/// The logo, two eyes and a mouth, traced from `logo/jettab-logo.png`. `r` is a square.
pub fn logo(l: &Canvas, r: Rect, color: u32) {
    let k = r.width() as f32 / 1024.0;
    let part = |left: f32, top: f32, right: f32, bottom: f32, radius: f32| {
        let px = |v: f32| (v * k).round() as i32;
        let p = Rect::new(px(left), px(top), px(right), px(bottom));
        l.fill(p.shift_by(r.left, r.top), radius * k, color);
    };
    part(22.0, 282.0, 298.0, 563.0, 70.0);
    part(726.0, 282.0, 1003.0, 563.0, 70.0);
    part(293.0, 642.0, 731.0, 726.0, 34.5);
}

/// Shades what is outside the work area (the taskbar), where nothing can go.
pub fn outside(l: &Canvas, area: Rect, k: f32) {
    let whole = Rect::new(0, 0, l.width, l.height);
    for r in [
        Rect {
            bottom: area.top,
            ..whole
        },
        Rect {
            top: area.bottom,
            ..whole
        },
        Rect {
            right: area.left,
            ..whole
        },
        Rect {
            left: area.right,
            ..whole
        },
    ] {
        if r.area() > 0 {
            l.fill(r, 0.0, 0xD80C_0C0C);
            if r.width() > r.height() && r.height() as f32 > 20.0 * k {
                l.text("Taskbar", r, 14.0 * k, Weight::Normal, GRAY);
            }
        }
    }
}

pub fn zone(l: &Canvas, r: Rect, k: f32, c: Content, a: Look) {
    body(l, r, k, a);
    content(l, r, k, c, a);
}

/// The box, without what it says.
pub fn body(l: &Canvas, r: Rect, k: f32, a: Look) {
    let radius = 8.0 * k;
    let (ink, stroke, thickness) = match a {
        Look::Normal => (INK, 0xE6FF_FFFF, 1.5),
        Look::Hovered => (INK, WHITE, 2.5),
        Look::Selected => (INK_LIGHT, WHITE, 3.0),
        Look::Hole => (INK_SOFT, 0xE6FF_FFFF, 1.5),
    };
    l.fill(r, radius, ink);
    if a == Look::Selected {
        // A white zone would get lost on a white wallpaper without this dark edge.
        l.border(r, radius, 0xC010_1010, (thickness + 3.0) * k, false);
    }
    l.border(r, radius, stroke, thickness * k, a == Look::Hole);
}

/// What a zone says, in its center.
pub fn content(l: &Canvas, r: Rect, k: f32, c: Content, a: Look) {
    let color = if a == Look::Selected { BLACK } else { WHITE };
    match c.app {
        Some(app) => with_app(l, r, k, c, app, color),
        None => text_only(l, r, k, c, color),
    }
}

fn text_only(l: &Canvas, r: Rect, k: f32, c: Content, color: u32) {
    let (_, cy) = r.center();
    let has_detail = !c.detail.is_empty() && r.height() as f32 > 110.0 * k;
    // A number can be big; a phrase has to fit the width.
    let length = c.title.chars().count().max(1) as f32;
    let size = (72.0 * k)
        .min(r.height() as f32 * 0.35)
        .min(r.width() as f32 * 1.3 / length);
    let lift = if has_detail { (14.0 * k) as i32 } else { 0 };
    l.text(c.title, r.shift_by(0, -lift), size, Weight::Strong, color);
    if has_detail {
        let y = cy - lift + (size * 0.62) as i32;
        let line = Rect::new(r.left, y, r.right, y + (28.0 * k) as i32);
        l.text(c.detail, line, 17.0 * k, Weight::Normal, color);
    }
}

fn with_app(
    l: &Canvas,
    r: Rect,
    k: f32,
    c: Content,
    (icon, name): (Option<&Icon>, &str),
    color: u32,
) {
    let px = |v: f32| (v * k).round() as i32;
    let side = px(72.0).min(r.height() * 2 / 5).min(r.width() / 2);
    let has_text = r.height() > side + px(70.0);
    let (cx, cy) = r.center();
    let y = cy - side / 2 - if has_text { px(28.0) } else { 0 };
    let slot = Rect::new(cx - side / 2, y, cx - side / 2 + side, y + side);
    match icon {
        Some(i) => l.icon(i, slot),
        None => l.border(slot, 12.0 * k, color, 2.0 * k, false),
    }
    if has_text {
        let text_row = |a: i32, height: f32| {
            let y = y + side + a;
            Rect::new(r.left + px(8.0), y, r.right - px(8.0), y + px(height))
        };
        l.text(
            name,
            text_row(px(8.0), 28.0),
            19.0 * k,
            Weight::Strong,
            color,
        );
        let caption = format!("{}  ·  {}", c.title, c.detail);
        l.text(
            &caption,
            text_row(px(36.0), 24.0),
            15.0 * k,
            Weight::Normal,
            color,
        );
    }
}
