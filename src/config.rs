//! What is kept between sessions: your zones and preferences, in a JSON file.

use crate::island::Placement;
use crate::plans::{self, Joint, Plan, Shelf};
use crate::zones::Zone;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layout {
    /// Only here to make the file easier to read.
    #[serde(alias = "pantalla")]
    pub display: String,
    #[serde(alias = "zonas")]
    pub zones: Vec<Zone>,
}

/// Keyboard shortcuts, written like "alt+q". Empty = no shortcut.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Shortcuts {
    pub editor: String,
    /// Opens the screen to move and resize the island.
    pub island: String,
    /// Opens the list of plans.
    pub plans: String,
    #[serde(alias = "automatico")]
    pub automatic: String,
    #[serde(alias = "acomodar")]
    pub arrange: String,
    /// Completed with the zone number, 1 to 9.
    #[serde(alias = "zona")]
    pub zone: String,
    /// Completed with an arrow key.
    #[serde(alias = "mover")]
    pub move_to: String,
}

impl Default for Shortcuts {
    fn default() -> Self {
        Self {
            editor: "alt+q".into(),
            island: "alt+x".into(),
            plans: "alt+a".into(),
            automatic: "alt+w".into(),
            arrange: "alt+e".into(),
            // Not "alt": Seelen UI and others keep Alt+number for themselves.
            zone: "ctrl+shift".into(),
            move_to: "alt+shift".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Place new windows automatically.
    #[serde(alias = "automatico")]
    pub automatic: bool,
    /// Space between windows, in pixels at 100 % scale.
    #[serde(alias = "separacion")]
    pub gap: i32,
    #[serde(alias = "atajos")]
    pub shortcuts: Shortcuts,
    /// Instructions and buttons of the screens that cover everything.
    pub show_help: bool,
    /// Whether choosing a plan opens its apps that are closed.
    pub open_apps: bool,
    /// What happens to the apps of a plan when you change to another: minimized, or closed.
    pub minimize: bool,
    pub island: Placement,
    /// Programs that are never touched, for example "game.exe".
    #[serde(alias = "ignorar")]
    pub ignore: Vec<String>,
    /// The saved arrangements of each monitor.
    pub jetplans: BTreeMap<String, Shelf>,
    /// The same as they were saved at first, all monitors together: only to read them.
    #[serde(rename = "plans", skip_serializing)]
    joint_plans: Vec<Option<Joint>>,
    #[serde(rename = "active_plan", skip_serializing)]
    joint_active: Option<usize>,
    /// One layout per monitor, by its Windows identifier: what is in use now.
    #[serde(alias = "monitores")]
    pub monitors: BTreeMap<String, Layout>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            automatic: false,
            gap: 8,
            shortcuts: Shortcuts::default(),
            show_help: true,
            open_apps: true,
            minimize: true,
            island: Placement::default(),
            ignore: vec!["seelen-ui.exe".into()],
            jetplans: BTreeMap::new(),
            joint_plans: Vec::new(),
            joint_active: None,
            monitors: BTreeMap::new(),
        }
    }
}

impl Config {
    /// Reads the file and fixes impossible values.
    fn parse(text: &str) -> Result<Self, serde_json::Error> {
        // Notepad may save an invisible mark at the start.
        let mut c: Config = serde_json::from_str(text.trim_start_matches('\u{feff}'))?;
        c.gap = c.gap.clamp(0, 64);
        c.island = c.island.fixed();
        let mut all = std::mem::take(&mut c.jetplans);
        all = all.into_iter().map(|(k, s)| (k, s.fixed())).collect();
        let saved = all.values_mut().flat_map(|s| s.list.iter_mut().flatten());
        let used = c.monitors.values_mut().map(|l| &mut l.zones);
        for zones in saved.map(|p| &mut p.zones).chain(used) {
            let mut visited = Vec::new();
            zones.retain(|z| {
                z.is_valid() && !visited.contains(&z.id) && {
                    visited.push(z.id);
                    true
                }
            });
        }
        c.jetplans = all;
        Ok(c)
    }

    /// Brings older settings up to date: plans that had all the monitors together, and
    /// arrangements from before there were plans, which become the first one.
    fn adopt(mut self) -> Self {
        let joint = std::mem::take(&mut self.joint_plans);
        let active = self.joint_active.take();
        if self.jetplans.is_empty() {
            self.jetplans = plans::split(&joint, active);
        }
        for (key, layout) in self.monitors.iter().filter(|m| !m.1.zones.is_empty()) {
            let shelf = self.jetplans.entry(key.clone()).or_default();
            if shelf.is_empty() {
                shelf.list[0] = Some(Plan {
                    zones: layout.zones.clone(),
                    ..Default::default()
                });
                shelf.active = Some(0);
            }
        }
        self
    }

    pub fn load() -> Self {
        let path = path();
        if std::env::var_os("TAB_CONFIG").is_none() {
            migrate(&home().join(".tab").join("config.json"), &path);
        }
        let Ok(text) = fs::read_to_string(&path) else {
            return Self::default();
        };
        Self::parse(&text).map(Self::adopt).unwrap_or_else(|_| {
            // Never overwrite a damaged file: it may hold hours of work worth recovering.
            let _ = fs::rename(&path, path.with_extension("damaged.json"));
            Self::default()
        })
    }

    /// Writes to a separate file first, so a power cut never leaves it half done.
    pub fn save(&self) -> io::Result<()> {
        let path = path();
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        let temp_file = path.with_extension("tmp");
        fs::write(&temp_file, serde_json::to_string_pretty(self)?)?;
        fs::rename(temp_file, path)
    }

    pub fn zones(&self, key: &str) -> &[Zone] {
        self.monitors.get(key).map_or(&[], |d| &d.zones)
    }
}

/// Brings the settings from when the app was called Tab. Keeps the old file and never overwrites.
fn migrate(old: &Path, new_path: &Path) {
    if old.exists() && !new_path.exists() {
        if let Some(folder) = new_path.parent() {
            let _ = fs::create_dir_all(folder);
        }
        let _ = fs::copy(old, new_path);
    }
}

fn home() -> PathBuf {
    std::env::var_os("USERPROFILE").map_or_else(std::env::temp_dir, PathBuf::from)
}

/// `C:\Users\<you>\.jettab\config.json`, or whatever `TAB_CONFIG` says.
pub fn path() -> PathBuf {
    if let Some(r) = std::env::var_os("TAB_CONFIG") {
        return r.into();
    }
    home().join(".jettab").join("config.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_from_tab_to_jettab() {
        let d = std::env::temp_dir().join(format!("jettab-test-{}", std::process::id()));
        let (old, new_path) = (d.join("a").join("c.json"), d.join("b").join("c.json"));
        migrate(&old, &new_path);
        assert!(!new_path.exists(), "creates nothing without old settings");
        fs::create_dir_all(old.parent().unwrap()).unwrap();
        fs::write(&old, "one").unwrap();
        migrate(&old, &new_path);
        assert_eq!(fs::read_to_string(&new_path).unwrap(), "one");
        fs::write(&old, "two").unwrap();
        migrate(&old, &new_path);
        assert_eq!(
            fs::read_to_string(&new_path).unwrap(),
            "one",
            "does not overwrite the new ones"
        );
        assert!(old.exists());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn round_trip() {
        let mut c = Config::default();
        let z = Zone {
            id: 3,
            left: 0.0,
            top: 0.0,
            right: 1.0 / 3.0,
            bottom: 1.0,
        };
        c.monitors.insert(
            "M".into(),
            Layout {
                display: "x".into(),
                zones: vec![z],
            },
        );
        assert_eq!(
            Config::parse(&serde_json::to_string(&c).unwrap()).unwrap(),
            c
        );
    }

    #[test]
    fn the_arrangement_from_before_becomes_the_first_plan() {
        let old =
            r#"{"monitors":{"M":{"zones":[{"id":1,"left":0,"top":0,"right":1,"bottom":1}]}}}"#;
        let c = Config::parse(old).unwrap().adopt();
        let shelf = &c.jetplans["M"];
        assert_eq!((shelf.list.len(), shelf.active), (plans::MAX, Some(0)));
        assert_eq!(shelf.current().unwrap().zones, c.zones("M"));
        assert_eq!(c.clone().adopt(), c, "only once");
        // Without zones there is nothing to keep, and a missing plan cannot be in use.
        let c = Config::parse(r#"{"jetplans":{"M":{"active":3}}}"#);
        assert_eq!(c.unwrap().adopt().jetplans["M"], Shelf::default());
    }

    #[test]
    fn plans_saved_with_all_the_monitors_together() {
        let z = r#"{"zones":[{"id":1,"left":0,"top":0,"right":1,"bottom":1}]}"#;
        let seat = r#"{"monitor":"B","zone":1,"program":"web.exe","title":"x"}"#;
        let m = format!(r#"{{"A":{z},"B":{z}}}"#);
        let old = format!(
            r#"{{"monitors":{m},"active_plan":0,"plans":[{{"monitors":{m},"apps":[{seat}]}},null]}}"#
        );
        let c = Config::parse(&old).unwrap().adopt();
        let apps = |key: &str| c.jetplans[key].current().unwrap().apps.len();
        assert_eq!((apps("A"), apps("B")), (0, 1));
        // Once saved, only the new way remains.
        let text = serde_json::to_string(&c).unwrap();
        assert!(!text.contains("active_plan"));
        assert_eq!(Config::parse(&text).unwrap().adopt(), c);
    }

    #[test]
    fn incomplete_or_odd_file() {
        let c = Config::parse("\u{feff}{\"separacion\": 9000}").unwrap();
        assert_eq!((c.gap, c.shortcuts.editor.as_str()), (64, "alt+q"));
        assert!(Config::parse("{not json").is_err());
        let z = r#"{"id":1,"izq":0,"arr":0,"der":0.5,"aba":1}"#;
        let bad = r#"{"id":2,"izq":0.9,"arr":0,"der":0.1,"aba":1}"#;
        let c = Config::parse(&format!(
            r#"{{"monitores":{{"M":{{"zonas":[{z},{z},{bad}]}}}}}}"#
        ));
        assert_eq!(c.unwrap().zones("M").len(), 1);
    }
}
