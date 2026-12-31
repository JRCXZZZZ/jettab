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

pub fn zone(l: &Canvas, r: Rect, k: f32, c: Content, a: Look) {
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
        let line = Rect::new(r.izq, y, r.der, y + (28.0 * k) as i32);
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
            Rect::new(r.izq + px(8.0), y, r.der - px(8.0), y + px(height))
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
