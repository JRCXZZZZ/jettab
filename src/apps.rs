//! The apps you have open, with name and icon, to show them in the island.

use crate::canvas::Icon;
use crate::engine::Slot;
use crate::winctl;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::Path;
use std::rc::Rc;
use windows::core::{w, GUID, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, SIZE};
use windows::Win32::Graphics::Gdi::DeleteObject;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::PropertiesSystem::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// Where Windows keeps the apps that open by their id instead of by their file.
const BY_ID: &str = "shell:AppsFolder\\";

/// The program that shows the windows of store apps.
const HOST: &str = "\\applicationframehost.exe";

/// Name and icon.
type Identity = (String, Option<Rc<Icon>>);

pub struct App {
    pub window: HWND,
    pub name: String,
    pub icon: Option<Rc<Icon>>,
    /// What identifies the program from one day to the next.
    pub program: String,
    /// What to run to open it again.
    pub path: String,
    /// Zone it is in, or the one you just gave it.
    pub slot: Option<Slot>,
}

thread_local! {
    /// Name and icon of each program: reading them from disk is slow and they don't change.
    static SEEN: RefCell<HashMap<String, Identity>> = RefCell::default();
}

/// The windows that count as open apps.
pub fn windows(ignore: &[String]) -> Vec<HWND> {
    let mut all = winctl::all_windows();
    all.retain(|h| winctl::opened(*h, ignore));
    all
}

pub fn list_all(ignore: &[String], slot: impl Fn(HWND) -> Option<Slot>) -> Vec<App> {
    let mut apps: Vec<App> = windows(ignore)
        .into_iter()
        .map(|h| {
            let (name, icon) = identity(h);
            App {
                window: h,
                name,
                icon,
                program: program(h),
                path: path(h),
                slot: slot(h),
            }
        })
        .collect();
    // With two windows of the same program, the title is what tells them apart.
    let names: Vec<String> = apps.iter().map(|a| a.name.clone()).collect();
    for a in &mut apps {
        if names.iter().filter(|n| **n == a.name).count() > 1 {
            if let Some(title) = readable(&winctl::title(a.window)) {
                a.name = title;
            }
        }
    }
    apps
}

/// The title without emoji, which our font would show as empty boxes. `None` if there
/// are no letters or numbers left to read.
fn readable(title: &str) -> Option<String> {
    let kept: String = title
        .chars()
        .filter(|c| (*c as u32) < 0x1F000 && !matches!(c, '\u{fe0f}' | '\u{200d}'))
        .collect();
    let kept = kept.trim();
    kept.contains(char::is_alphanumeric)
        .then(|| kept.to_string())
}

/// Where the program comes from, and whether it is a store app.
fn origin(h: HWND) -> (String, bool) {
    let path = winctl::exe_path(h);
    // Store apps share one host program; their id tells them apart.
    let is_store = path.to_lowercase().ends_with(HOST);
    let source = match store_id(h).filter(|_| is_store) {
        Some(id) => format!("{BY_ID}{id}"),
        None => path,
    };
    (source, is_store)
}

/// Name of the program file, or the id of a store app. Not the whole path: many programs
/// change folder with every update.
pub fn program(h: HWND) -> String {
    let (source, is_store) = origin(h);
    let name = if is_store {
        &source[..]
    } else {
        source.rsplit('\\').next().unwrap_or_default()
    };
    name.to_lowercase()
}

/// What to run to open the program again.
pub fn path(h: HWND) -> String {
    let (source, _) = origin(h);
    // Windows does not let the files of a package run on their own.
    if source.to_lowercase().contains("\\windowsapps\\") {
        if let Some(id) = winctl::package_id(h) {
            return format!("{BY_ID}{id}");
        }
    }
    source
}

/// What can really be run for a path saved some days ago. `None` if it is not there.
pub fn openable(path: &str) -> Option<String> {
    if path.starts_with(BY_ID) {
        return Some(path.into());
    }
    let file = Path::new(path);
    if !path.to_lowercase().ends_with(".exe") || path.to_lowercase().ends_with(HOST) {
        return None;
    }
    if file.is_file() {
        return Some(path.into());
    }
    // Some programs live in a folder with their version, like "app-1.2", and every update
    // brings another one: use the newest.
    let folder = file.parent()?;
    let base = |name: &str| {
        let digit = name.find(|c: char| c.is_ascii_digit())?;
        Some(name[..digit].to_lowercase())
    };
    let own = base(folder.file_name()?.to_str()?)?;
    let others = folder.parent()?.read_dir().ok()?.flatten();
    others
        .filter(|f| f.file_name().to_str().and_then(base).as_ref() == Some(&own))
        .map(|f| f.path().join(file.file_name().unwrap_or_default()))
        .filter(|f| f.is_file())
        .max_by_key(|f| f.metadata().and_then(|m| m.modified()).ok())
        .and_then(|f| Some(f.to_str()?.to_string()))
}

/// Opens programs, one after another. In its own thread: Windows may take seconds, or stop
/// to ask for permission.
pub fn open(paths: Vec<String>) {
    if paths.is_empty() {
        return;
    }
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        for path in paths {
            let folder = Path::new(&path).parent().and_then(|p| p.to_str());
            let folder = folder.filter(|_| !path.starts_with(BY_ID)).unwrap_or("");
            ShellExecuteW(
                HWND::default(),
                w!("open"),
                &HSTRING::from(&path),
                PCWSTR::null(),
                &HSTRING::from(folder),
                SW_SHOWNORMAL,
            );
        }
        CoUninitialize();
    });
}

fn identity(h: HWND) -> Identity {
    let (source, is_store) = origin(h);
    if let Some(v) = SEEN.with(|v| v.borrow().get(&source).cloned()) {
        return v;
    }
    let name = if is_store { None } else { description(&source) };
    let name = name.unwrap_or_else(|| {
        if is_store || source.is_empty() {
            return winctl::title(h);
        }
        let file = source.rsplit('\\').next().unwrap_or_default();
        file.rsplit_once('.').map_or(file, |p| p.0).to_string()
    });
    let v = (name, image(&source).map(Rc::new));
    if !source.is_empty() {
        SEEN.with(|x| x.borrow_mut().insert(source, v.clone()));
    }
    v
}

/// The icon in good resolution, the same one File Explorer shows.
fn image(source: &str) -> Option<Icon> {
    if source.is_empty() {
        return None;
    }
    unsafe {
        let item: IShellItemImageFactory =
            SHCreateItemFromParsingName(&HSTRING::from(source), None).ok()?;
        let b = item
            .GetImage(SIZE { cx: 128, cy: 128 }, SIIGBF_ICONONLY)
            .ok()?;
        let icon = Icon::from_bitmap(b);
        let _ = DeleteObject(b);
        icon
    }
}

fn store_id(h: HWND) -> Option<String> {
    // PKEY_AppUserModel_ID
    let key = PROPERTYKEY {
        fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
        pid: 5,
    };
    unsafe {
        let props: IPropertyStore = SHGetPropertyStoreForWindow(h).ok()?;
        let v = props.GetValue(&key).ok()?;
        let text = v.to_string();
        (!text.is_empty()).then_some(text)
    }
}

/// The name the program gives itself: "Brave Browser" instead of "brave".
fn description(path: &str) -> Option<String> {
    let r = HSTRING::from(path);
    unsafe {
        let n = GetFileVersionInfoSizeW(&r, None);
        if n == 0 {
            return None;
        }
        let mut data = vec![0u8; n as usize];
        GetFileVersionInfoW(&r, 0, n, data.as_mut_ptr().cast()).ok()?;
        let query = |what: &str| {
            let what = HSTRING::from(what);
            let (mut p, mut length) = (std::ptr::null_mut::<c_void>(), 0u32);
            let ok = VerQueryValueW(
                data.as_ptr().cast(),
                PCWSTR(what.as_ptr()),
                &mut p,
                &mut length,
            );
            (ok.as_bool() && !p.is_null() && length > 0).then_some((p, length as usize))
        };
        let (p, length) = query("\\VarFileInfo\\Translation")?;
        if length < 4 {
            return None;
        }
        let language = std::slice::from_raw_parts(p.cast::<u16>(), 2);
        let (p, length) = query(&format!(
            "\\StringFileInfo\\{:04x}{:04x}\\FileDescription",
            language[0], language[1]
        ))?;
        let s = crate::monitors::text(std::slice::from_raw_parts(p.cast::<u16>(), length));
        let s = s.trim().to_string();
        (!s.is_empty()).then_some(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_without_emoji() {
        assert_eq!(readable("\u{1f98b}"), None);
        assert_eq!(readable(""), None);
        assert_eq!(readable("\u{1f98b} My server"), Some("My server".into()));
        assert_eq!(readable("Música ñ 1"), Some("Música ñ 1".into()));
    }

    #[test]
    fn programs_are_found_after_an_update() {
        let d = std::env::temp_dir().join(format!("jettab-apps-{}", std::process::id()));
        let file = |folder: &str, name: &str| {
            let f = d.join(folder).join(name);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(&f, "").unwrap();
            f.to_str().unwrap().to_string()
        };
        let there = file("app-2.0", "chat.exe");
        file("other", "chat.exe");
        let old = d.join("app-1.0").join("chat.exe");
        assert_eq!(openable(&there).as_ref(), Some(&there));
        assert_eq!(openable(old.to_str().unwrap()), Some(there));
        // Another program with the same file name is not it.
        assert_eq!(
            openable(d.join("tool").join("chat.exe").to_str().unwrap()),
            None
        );
        // Only programs, and never the host of the store apps.
        assert_eq!(openable(&file("app-2.0", "notes.txt")), None);
        assert_eq!(openable(&file("app-2.0", "ApplicationFrameHost.exe")), None);
        assert_eq!(openable(""), None);
        assert!(openable("shell:AppsFolder\\Some.App!App").is_some());
        std::fs::remove_dir_all(d).unwrap();
    }
}
