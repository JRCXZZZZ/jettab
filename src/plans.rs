//! JetPlans: up to four saved arrangements for each display. Each one keeps the zones and
//! which app goes in each zone.

use crate::canvas::{Canvas, Weight};
use crate::config::Layout;
use crate::style;
use crate::zones::{Rect, Zone};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MAX: usize = 4;
/// Letters that fit under the box of a plan.
pub const NAME: usize = 14;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Plan {
    /// The one you gave it. Empty = "Plan 1", "Plan 2"...
    pub name: String,
    pub zones: Vec<Zone>,
    pub apps: Vec<Seat>,
}

/// The plans of one display, and which one is in use.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Shelf {
    pub list: Vec<Option<Plan>>,
    pub active: Option<usize>,
}

impl Default for Shelf {
    fn default() -> Self {
        Self {
            list: vec![None; MAX],
            active: None,
        }
    }
}

impl Shelf {
    pub fn is_empty(&self) -> bool {
        self.list.iter().all(|p| p.is_none())
    }

    pub fn current(&self) -> Option<&Plan> {
        self.list.get(self.active?)?.as_ref()
    }

    /// Fixes impossible values, in case someone edits the file by hand.
    pub fn fixed(mut self) -> Self {
        self.list.resize(MAX, None);
        if self.current().is_none() {
            self.active = None;
        }
        self
    }
}

/// How plans were saved for a short time, with all the displays together.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Joint {
    monitors: BTreeMap<String, Layout>,
    apps: Vec<JointSeat>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
struct JointSeat {
    monitor: String,
    zone: u32,
    program: String,
    title: String,
}

/// Gives each display its part of those plans.
pub fn split(joint: &[Option<Joint>], active: Option<usize>) -> BTreeMap<String, Shelf> {
    let mut all: BTreeMap<String, Shelf> = BTreeMap::new();
    for (i, plan) in joint.iter().enumerate() {
        let Some(plan) = plan else { continue };
        for (key, layout) in plan.monitors.iter().filter(|m| !m.1.zones.is_empty()) {
            let seats = plan.apps.iter().filter(|s| s.monitor == *key);
            let part = Plan {
                name: String::new(),
                zones: layout.zones.clone(),
                apps: seats
                    .map(|s| Seat {
                        zone: s.zone,
                        program: s.program.clone(),
                        title: s.title.clone(),
                        path: String::new(),
                    })
                    .collect(),
            };
            let shelf = all.entry(key.clone()).or_default();
            // Two plans that only differed on the other display are the same one here.
            let same = shelf.list.iter().position(|p| p.as_ref() == Some(&part));
            let place = same.or_else(|| shelf.list.iter().position(|p| p.is_none()));
            if let Some(place) = place {
                shelf.list[place] = Some(part);
                if active == Some(i) {
                    shelf.active = Some(place);
                }
            }
        }
    }
    all
}

/// The zone of an app. The program finds it again tomorrow; the title only helps when
/// two windows of the same program are open.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(default)]
pub struct Seat {
    pub zone: u32,
    pub program: String,
    pub title: String,
    /// What to run to open it when it is closed.
    pub path: String,
}

/// An open window, as far as plans care.
pub struct Open {
    pub program: String,
    pub title: String,
    pub path: String,
}

impl Open {
    /// This window, sitting in a zone.
    pub fn seat(&self, zone: u32) -> Seat {
        Seat {
            zone,
            program: self.program.clone(),
            title: self.title.clone(),
            path: self.path.clone(),
        }
    }
}

impl Plan {
    /// What to call it on screen, being number `i`.
    pub fn label(&self, i: usize) -> String {
        if self.name.is_empty() {
            format!("Plan {}", i + 1)
        } else {
            self.name.clone()
        }
    }

    fn has_zone(&self, zone: u32) -> bool {
        self.zones.iter().any(|z| z.id == zone)
    }

    /// Zone of each open window, in the same order. First the ones whose title matches
    /// too, then any window of the same program.
    pub fn seats(&self, open: &[Open]) -> Vec<Option<u32>> {
        self.matches(open).0
    }

    /// The seats that nobody took: their apps are closed.
    pub fn missing(&self, open: &[Open]) -> Vec<Seat> {
        let taken = self.matches(open).1;
        let free = self.apps.iter().zip(taken).filter(|(_, taken)| !taken);
        free.map(|(s, _)| s.clone())
            .filter(|s| self.has_zone(s.zone))
            .collect()
    }

    /// Notes where the open programs are, to open them another day. Returns whether
    /// there was something new.
    pub fn learn(&mut self, open: &[Open]) -> bool {
        let mut news = false;
        for s in &mut self.apps {
            let now = open.iter().find(|o| o.program == s.program);
            if let Some(o) = now.filter(|o| !o.path.is_empty() && o.path != s.path) {
                s.path.clone_from(&o.path);
                news = true;
            }
        }
        news
    }

    /// Zone of each window, and which seats are taken.
    fn matches(&self, open: &[Open]) -> (Vec<Option<u32>>, Vec<bool>) {
        let mut found: Vec<Option<u32>> = vec![None; open.len()];
        let mut taken = vec![false; self.apps.len()];
        for exact in [true, false] {
            for (s, taken) in self.apps.iter().zip(&mut taken) {
                if *taken || !self.has_zone(s.zone) {
                    continue;
                }
                let fits = |o: &Open| o.program == s.program && (!exact || o.title == s.title);
                let window = (0..open.len()).find(|&i| found[i].is_none() && fits(&open[i]));
                if let Some(i) = window {
                    found[i] = Some(s.zone);
                    *taken = true;
                }
            }
        }
        (found, taken)
    }

    /// Changes the seats to those of the windows that are open now. Programs that are
    /// closed keep theirs, unless another app took the zone.
    pub fn reseat(&mut self, open: &[Open], now: Vec<Seat>) {
        let kept: Vec<Seat> = (self.apps.drain(..))
            .filter(|s| open.iter().all(|o| o.program != s.program))
            .filter(|s| now.iter().all(|n| n.zone != s.zone))
            .collect();
        self.apps = now;
        self.apps.extend(kept);
        let zones = &self.zones;
        self.apps.retain(|s| zones.iter().any(|z| z.id == s.zone));
        self.apps.sort();
    }
}

fn fade(color: u32, f: f32) -> u32 {
    let a = ((color >> 24) as f32 * f.clamp(0.0, 1.0)) as u32;
    (a << 24) | (color & 0x00FF_FFFF)
}

/// How a box looks.
#[derive(Clone, Copy, Default)]
pub struct State {
    pub active: bool,
    pub hovered: bool,
    /// Whether a free box shows the plus sign, because a click there saves a plan.
    pub adds: bool,
}

/// The box of a plan with a small drawing of its zones, or a plus sign when it is free.
/// `shape` is the width and height of its display.
pub fn draw(l: &Canvas, r: Rect, k: f32, plan: Option<&Plan>, shape: (i32, i32), s: State, f: f32) {
    let px = |v: f32| (v * k).round() as i32;
    let back = if s.hovered { 0x4DFF_FFFF } else { 0x1AFF_FFFF };
    l.fill(r, 12.0 * k, fade(back, f));
    let (edge, thickness) = match (s.active, s.hovered) {
        (true, _) => (style::WHITE, 2.5),
        (_, true) => (0xE6FF_FFFF, 1.5),
        _ => (0x80FF_FFFF, 1.5),
    };
    l.border(r, 12.0 * k, fade(edge, f), thickness * k, false);
    let Some(plan) = plan else {
        if !s.adds {
            return;
        }
        l.text(
            "+",
            r.shift_by(0, -px(3.0)),
            32.0 * k,
            Weight::Bold,
            fade(style::WHITE, f),
        );
        return;
    };
    // The display, centered and as big as it fits.
    let (w, h) = (
        (r.width() - px(16.0)) as f32,
        (r.height() - px(16.0)) as f32,
    );
    let (sw, sh) = (shape.0.max(1) as f32, shape.1.max(1) as f32);
    let size = (w / sw).min(h / sh);
    let (w, h) = ((sw * size) as i32, (sh * size) as i32);
    let (x, y) = (r.center().0 - w / 2, r.center().1 - h / 2);
    let screen = Rect::new(x, y, x + w, y + h);
    l.fill(screen, 3.0 * k, fade(0x6600_0000, f));
    for z in &plan.zones {
        let z = z.to_pixels(screen);
        let m = px(1.0).max(1);
        let z = Rect::new(z.left + m, z.top + m, z.right - m, z.bottom - m);
        if z.width() > 0 && z.height() > 0 {
            l.fill(z, 2.0 * k, fade(0xD9FF_FFFF, f));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zone(id: u32) -> Zone {
        Zone {
            id,
            left: 0.0,
            top: 0.0,
            right: 1.0,
            bottom: 1.0,
        }
    }

    fn plan(seats: &[(u32, &str, &str)]) -> Plan {
        let seat = |s: &(u32, &str, &str)| Seat {
            zone: s.0,
            program: s.1.into(),
            title: s.2.into(),
            path: String::new(),
        };
        Plan {
            name: String::new(),
            zones: vec![zone(1), zone(2)],
            apps: seats.iter().map(seat).collect(),
        }
    }

    fn open(list: &[(&str, &str)]) -> Vec<Open> {
        let one = |o: &(&str, &str)| Open {
            program: o.0.into(),
            title: o.1.into(),
            path: format!("C:\\{}", o.0),
        };
        list.iter().map(one).collect()
    }

    fn zones(p: &Plan, list: &[(&str, &str)]) -> Vec<Option<u32>> {
        p.seats(&open(list))
    }

    #[test]
    fn windows_find_their_seat() {
        let p = plan(&[(1, "web", "Mail"), (2, "web", "Music")]);
        // The title decides between two windows of the same program.
        let both = [("web", "Music"), ("web", "Mail"), ("notes", "x")];
        assert_eq!(zones(&p, &both), [Some(2), Some(1), None]);
        // Titles change all the time: the program is enough.
        assert_eq!(zones(&p, &[("web", "News")]), [Some(1)]);
        assert_eq!(zones(&p, &[]), []);
        // A seat in a zone that is gone does not count.
        assert_eq!(
            zones(&plan(&[(9, "web", "Mail")]), &both),
            [None, None, None]
        );
    }

    #[test]
    fn closed_programs_keep_their_seat() {
        let mut p = plan(&[(1, "web", "Mail"), (2, "music", "Song")]);
        let new = |zone| plan(&[(zone, "web", "News")]).apps;
        p.reseat(&open(&[("web", "News")]), new(1));
        assert_eq!(
            p.apps,
            plan(&[(1, "web", "News"), (2, "music", "Song")]).apps
        );
        // Unless someone else sits there now, or the zone was deleted.
        p.reseat(&open(&[("web", "News")]), new(2));
        assert_eq!(p.apps, new(2));
        p.reseat(&open(&[("web", "News")]), new(7));
        assert!(p.apps.is_empty());
    }

    #[test]
    fn joint_plans_are_split_by_display() {
        let layout = |id| Layout {
            zones: vec![zone(id)],
            ..Default::default()
        };
        let seat = |monitor: &str, zone, program: &str| JointSeat {
            monitor: monitor.into(),
            zone,
            program: program.into(),
            title: String::new(),
        };
        // The second plan only changes display B.
        let joint = |b| Joint {
            monitors: BTreeMap::from([("A".into(), layout(1)), ("B".into(), layout(b))]),
            apps: vec![seat("A", 1, "web"), seat("B", b, "music")],
        };
        let all = split(&[Some(joint(5)), None, Some(joint(6))], Some(2));
        let (a, b) = (&all["A"], &all["B"]);
        let count = |s: &Shelf| s.list.iter().flatten().count();
        assert_eq!((count(a), a.active), (1, Some(0)));
        assert_eq!((count(b), b.active), (2, Some(1)));
        let now = b.current().unwrap();
        assert_eq!((now.zones[0].id, now.apps.len()), (6, 1));
        assert_eq!(now.apps[0].program, "music");
    }

    #[test]
    fn closed_apps_are_missing() {
        let mut p = plan(&[(1, "web", "Mail"), (2, "music", "Song"), (9, "old", "")]);
        let names = |p: &Plan, list| {
            let all = p.missing(&open(list)).into_iter();
            all.map(|s| s.program).collect::<Vec<_>>()
        };
        // The one whose zone is gone is not opened.
        assert_eq!(names(&p, &[]), ["web", "music"]);
        assert_eq!(names(&p, &[("web", "News")]), ["music"]);
        assert!(names(&p, &[("web", "News"), ("music", "x")]).is_empty());
        // Two windows of one program and only one is open: the other is missing.
        let two = plan(&[(1, "web", "Mail"), (2, "web", "Music")]);
        assert_eq!(names(&two, &[("web", "Music")]), ["web"]);
        assert_eq!(two.missing(&open(&[("web", "Music")]))[0].title, "Mail");

        assert!(p.learn(&open(&[("web", "News")])));
        assert_eq!((&*p.apps[0].path, &*p.apps[1].path), ("C:\\web", ""));
        assert!(!p.learn(&open(&[("web", "News")])), "nothing new");
    }

    #[test]
    fn names() {
        let mut p = plan(&[]);
        assert_eq!(p.label(1), "Plan 2");
        p.name = "Study".into();
        assert_eq!(p.label(1), "Study");
    }
}
