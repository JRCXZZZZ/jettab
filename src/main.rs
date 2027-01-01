//! JetTab: a window manager where you draw your own zones.
//!
//! This file starts the app, puts the icon next to the clock and routes the messages
//! from Windows. Everything runs on one thread: messages come in one by one.

#![windows_subsystem = "windows"]
#![allow(non_snake_case)] // the program is called JetTab, with capitals

mod apps;
mod background;
mod canvas;
mod config;
mod curtain;
mod editor;
mod engine;
mod island;
mod menu;
mod model;
mod monitors;
mod motion;
mod overlay;
mod panel;
mod placer;
mod plans;
mod shortcuts;
mod startup;
mod style;
mod switcher;
mod winctl;
mod zones;

use engine::Engine;
use std::cell::{Cell, RefCell};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use zones::{Direction, Rect};

const CLASS: PCWSTR = w!("JetTabMain");

// Messages the app sends to itself.
const MSG_TRAY: u32 = WM_APP + 1;
const MSG_WINDOW: u32 = WM_APP + 2;
const MSG_DISPLAYS: u32 = WM_APP + 3;
const MSG_OPEN_EDITOR: u32 = WM_APP + 4;
const MSG_ICON: u32 = WM_APP + 5;

const TIMER_DRAG: usize = 1;
const TIMER_PENDING: usize = 2;

// Menu options. Keyboard shortcuts use the same numbers.
const EDIT: usize = 1;
const AUTO: usize = 2;
const ARRANGE: usize = 3;
const STARTUP: usize = 4;
const EXIT: usize = 5;
const ISLAND: usize = 6;
const HELP: usize = 7;
const PLANS: usize = 8;
const OPEN_APPS: usize = 9;
const ARROW: usize = 10; // 10..=13
const ZONE: usize = 20; // 21..=29
const GAP: usize = menu::FIRST_CHOICE; // 100 + pixels

thread_local! {
    static ENGINE: RefCell<Option<Engine>> = const { RefCell::new(None) };
    static MAIN: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
}

/// Lends the engine for a moment. If it is already in use it does nothing instead of failing.
fn with_state<T>(f: impl FnOnce(&mut Engine) -> T) -> Option<T> {
    ENGINE.with(|m| m.try_borrow_mut().ok()?.as_mut().map(f))
}

fn notify(msg: u32, w: usize, l: isize) {
    let _ = unsafe { PostMessageW(MAIN.get(), msg, WPARAM(w), LPARAM(l)) };
}

fn message(text: &str) {
    unsafe {
        MessageBoxW(
            MAIN.get(),
            &HSTRING::from(text),
            w!("JetTab"),
            MB_OK | MB_ICONWARNING,
        );
    }
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // The installer uses this to close JetTab before replacing or removing it.
        if std::env::args().any(|a| a == "--exit") {
            if let Ok(h) = FindWindowW(CLASS, None) {
                let _ = PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            return;
        }
        // If it is already open, the second copy only asks to show the editor.
        let _single = CreateMutexW(None, true, w!("JetTab.WindowManager"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Ok(h) = FindWindowW(CLASS, None) {
                let mut pid = 0;
                GetWindowThreadProcessId(h, Some(&mut pid));
                let _ = AllowSetForegroundWindow(pid);
                let _ = PostMessageW(h, MSG_OPEN_EDITOR, WPARAM(0), LPARAM(0));
            }
            return;
        }
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if !canvas::start_gdiplus() {
            message("Could not start the Windows drawing system (GDI+).");
            return;
        }
        editor::register_class();
        overlay::register_class();
        menu::register_class();
        placer::register_class();
        switcher::register_class();
        curtain::register_class();
        let module = GetModuleHandleW(None).unwrap_or_default();
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: module.into(),
            lpszClassName: CLASS,
            ..Default::default()
        });
        // Never shown; it exists to receive messages.
        let Ok(h) = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            CLASS,
            w!("JetTab"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            HWND::default(),
            HMENU::default(),
            module,
            None,
        ) else {
            return;
        };
        MAIN.set(h);
        TASKBAR_CREATED.set(RegisterWindowMessageW(w!("TaskbarCreated")));

        let cfg = config::Config::load();
        let failed = register_shortcuts(h, &cfg.shortcuts);
        let automatic = cfg.automatic;
        ENGINE.with(|m| *m.borrow_mut() = Some(Engine::new(cfg)));
        set_tray_icon(NIM_ADD, None);
        if !failed.is_empty() {
            let t = format!("These shortcuts are not available: {}", failed.join(", "));
            set_tray_icon(NIM_MODIFY, Some(&t));
        }
        for (start, end) in [
            (EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND),
            (EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZEEND),
            (EVENT_OBJECT_DESTROY, EVENT_OBJECT_SHOW),
            (EVENT_OBJECT_UNCLOAKED, EVENT_OBJECT_UNCLOAKED),
        ] {
            let options = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
            SetWinEventHook(
                start,
                end,
                HMODULE::default(),
                Some(on_event),
                0,
                0,
                options,
            );
        }
        if automatic {
            with_state(Engine::arrange_all);
        }
        if with_state(Engine::learn) == Some(true) {
            save();
        }
        if with_state(|m| m.no_zones()) == Some(true) {
            notify(MSG_OPEN_EDITOR, 0, 0);
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// Windows calls this when something happens to any window. We only take note:
/// handling it right here could step on another operation halfway through.
unsafe extern "system" fn on_event(
    _: HWINEVENTHOOK,
    event: u32,
    h: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if object != 0 || child != 0 || h.is_invalid() {
        return;
    }
    // Buttons, lists and other inner parts also report; only main windows matter.
    if IsWindow(h).as_bool() && GetAncestor(h, GA_ROOT) != h {
        return;
    }
    notify(MSG_WINDOW, event as usize, h.0 as isize);
}

fn handle_window(event: u32, h: HWND) {
    let main_window = MAIN.get();
    let timer = |id, ms| unsafe {
        SetTimer(main_window, id, ms, None);
    };
    match event {
        EVENT_SYSTEM_MOVESIZESTART => {
            if with_state(|m| m.drag_started(h)) == Some(true) {
                timer(TIMER_DRAG, 15);
            }
        }
        EVENT_SYSTEM_MOVESIZEEND => {
            let _ = unsafe { KillTimer(main_window, TIMER_DRAG) };
            if with_state(|m| m.drag_ended(h)) == Some(true) {
                timer(TIMER_PENDING, 30);
            }
        }
        EVENT_OBJECT_SHOW | EVENT_OBJECT_UNCLOAKED | EVENT_SYSTEM_MINIMIZEEND => {
            if with_state(|m| m.appears(h)) == Some(true) {
                timer(TIMER_PENDING, 30);
            }
        }
        EVENT_OBJECT_DESTROY if with_state(|m| m.disappears(h)) == Some(true) => {
            timer(TIMER_PENDING, 30);
        }
        _ => {}
    }
}

// ------------------------------------------------------------------------ keyboard shortcuts

/// Registers the shortcuts and returns the ones that failed.
fn register_shortcuts(h: HWND, a: &config::Shortcuts) -> Vec<String> {
    let mut list: Vec<(usize, HOT_KEY_MODIFIERS, VIRTUAL_KEY, String)> = Vec::new();
    let mut failed = Vec::new();
    for (id, text) in [
        (EDIT, &a.editor),
        (ISLAND, &a.island),
        (PLANS, &a.plans),
        (AUTO, &a.automatic),
        (ARRANGE, &a.arrange),
    ] {
        match shortcuts::parse(text) {
            Some(shortcuts::Shortcut {
                modifiers,
                vkey: Some(t),
                name,
            }) => {
                list.push((id, modifiers, t, name));
            }
            _ if text.is_empty() => {}
            _ => failed.push(text.clone()),
        }
    }
    if let Some(z) = shortcuts::parse(&a.zone).filter(|z| z.vkey.is_none()) {
        for n in 1..=9u16 {
            let name = format!("{}+{n}", z.name);
            list.push((
                ZONE + usize::from(n),
                z.modifiers,
                VIRTUAL_KEY(0x30 + n),
                name,
            ));
        }
    }
    if let Some(m) = shortcuts::parse(&a.move_to).filter(|m| m.vkey.is_none()) {
        let arrows = [
            (VK_LEFT, "←"),
            (VK_RIGHT, "→"),
            (VK_UP, "↑"),
            (VK_DOWN, "↓"),
        ];
        for (i, (vk, t)) in arrows.into_iter().enumerate() {
            list.push((ARROW + i, m.modifiers, vk, format!("{}+{t}", m.name)));
        }
    }
    for (id, modifiers, vk, name) in list {
        let m = modifiers | MOD_NOREPEAT;
        if unsafe { RegisterHotKey(h, id as i32, m, u32::from(vk.0)) }.is_err() {
            failed.push(name);
        }
    }
    failed
}

/// Windows keeps the letter of the shortcut, so the program in use only sees Alt go down
/// and up, and that opens its menu. A meaningless key in between avoids it.
fn mask_alt() {
    const UNUSED_KEY: u8 = 0xE8;
    unsafe {
        keybd_event(UNUSED_KEY, 0, KEYBD_EVENT_FLAGS(0), 0);
        keybd_event(UNUSED_KEY, 0, KEYEVENTF_KEYUP, 0);
    }
}

// ------------------------------------------------------------------------ icon and menu

/// The logo on its own, at full size.
fn logo(color: u32) -> Option<canvas::Canvas> {
    let mut l = canvas::Canvas::new(1024, 1024)?;
    l.clear(0);
    style::logo(&l, Rect::new(0, 0, 1024, 1024), color);
    Some(l)
}

/// The icon next to the clock. White on a dark taskbar and black on a light one,
/// so it is always visible.
fn icon() -> HICON {
    thread_local!(static ICON: Cell<(HICON, bool)> = Cell::default());
    let light = startup::light_taskbar();
    let (current, for_light) = ICON.get();
    if !current.is_invalid() && for_light == light {
        return current;
    }
    // Drawn big and then reduced, because curves do not fit in 16 pixels.
    let picture = logo(if light { style::BLACK } else { style::WHITE })
        .and_then(|l| l.resized(unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16) * 2));
    if let Some(l) = picture {
        ICON.set((l.to_icon(), light));
        if !current.is_invalid() {
            let _ = unsafe { DestroyIcon(current) };
        }
    }
    ICON.get().0
}

fn copy_text<const N: usize>(target: &mut [u16; N], text: &str) {
    for (d, c) in target[..N - 1].iter_mut().zip(text.encode_utf16()) {
        *d = c;
    }
}

fn set_tray_icon(action: NOTIFY_ICON_MESSAGE, balloon: Option<&str>) {
    let auto = with_state(|m| m.cfg.automatic).unwrap_or(false);
    let mut d = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: MAIN.get(),
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: MSG_TRAY,
        hIcon: icon(),
        ..Default::default()
    };
    copy_text(
        &mut d.szTip,
        if auto {
            "JetTab: auto-arrange on"
        } else {
            "JetTab: auto-arrange off"
        },
    );
    if let Some(t) = balloon {
        d.uFlags |= NIF_INFO;
        copy_text(&mut d.szInfoTitle, "JetTab");
        copy_text(&mut d.szInfo, t);
    }
    let _ = unsafe { Shell_NotifyIconW(action, &d) };
}

fn menu_rows() -> Vec<menu::Row> {
    use menu::Row;
    let Some((auto, gap, help, open, keys)) = with_state(|m| {
        let c = &m.cfg;
        (
            c.automatic,
            c.gap,
            c.show_help,
            c.open_apps,
            c.shortcuts.clone(),
        )
    }) else {
        return Vec::new();
    };
    let name = |s: &str| shortcuts::parse(s).map_or(String::new(), |s| s.name);
    let gaps = [0, 4, 8, 12, 16, 24]
        .map(|v| (GAP + v as usize, v.to_string(), v == gap))
        .to_vec();
    vec![
        Row::Title,
        Row::Action(EDIT, "Draw zones", name(&keys.editor)),
        Row::Action(ISLAND, "JetDeck", name(&keys.island)),
        Row::Action(PLANS, "JetPlans", name(&keys.plans)),
        Row::Switch(AUTO, "Auto-arrange", name(&keys.automatic), auto),
        Row::Action(ARRANGE, "Arrange all now", name(&keys.arrange)),
        Row::Choices("Gap between windows", gaps),
        Row::Line,
        Row::Switch(
            STARTUP,
            "Start with Windows",
            String::new(),
            startup::enabled(),
        ),
        Row::Switch(OPEN_APPS, "Plans open apps", String::new(), open),
        Row::Switch(HELP, "Show help panel", String::new(), help),
        Row::Action(EXIT, "Exit", String::new()),
    ]
}

fn open_menu(h: HWND) {
    if let Some((monitor, at)) = monitor_here() {
        menu::open(h, &monitor, at, menu_rows());
    }
}

fn save() {
    if let Some(Err(e)) = with_state(|m| m.cfg.save()) {
        message(&format!(
            "Could not save to {}:\n{e}",
            config::path().display()
        ));
    }
}

/// The monitor where the mouse is, and where exactly.
fn monitor_here() -> Option<(monitors::Monitor, (i32, i32))> {
    let mut p = POINT::default();
    let _ = unsafe { GetCursorPos(&mut p) };
    let monitor = with_state(|m| {
        let here = m.monitors.iter().find(|m| m.total.contains(p.x, p.y));
        here.or(m.monitors.first()).cloned()
    });
    Some((monitor??, (p.x, p.y)))
}

fn open_switcher() {
    if switcher::is_open() {
        return switcher::next();
    }
    // The plans are those of the display where the mouse is.
    if let Some((here, _)) = monitor_here() {
        let (shelf, minimize) =
            with_state(|m| (m.cfg.jetplans.get(&here.key).cloned(), m.cfg.minimize))
                .unwrap_or((None, true));
        switcher::open(MAIN.get(), &here, shelf.unwrap_or_default(), minimize);
    }
}

fn tell_failed(failed: Vec<HWND>) {
    if !failed.is_empty() {
        let names: Vec<String> = failed.into_iter().map(winctl::title).collect();
        let t = format!(
            "Could not move: {}. Is it running as administrator?",
            names.join(", ")
        );
        set_tray_icon(NIM_MODIFY, Some(&t));
    }
}

fn open_placer() {
    if let Some((monitors, cfg, apps)) =
        with_state(|m| (m.monitors.clone(), m.cfg.clone(), m.apps()))
    {
        placer::open(MAIN.get(), &monitors, &cfg, apps);
    }
}

fn open_editor() {
    if placer::is_open() {
        return;
    }
    if editor::is_open() {
        editor::bring_to_front();
        return;
    }
    if let Some((monitors, cfg, apps)) =
        with_state(|m| (m.monitors.clone(), m.cfg.clone(), m.apps()))
    {
        editor::open(MAIN.get(), &monitors, &cfg, apps);
    }
}

fn execute(order: usize) {
    // With the editor open, windows are not moved behind its back.
    let covered = editor::is_open() || placer::is_open();
    if covered && !matches!(order, 0 | EDIT | EXIT) {
        return;
    }
    match order {
        EDIT => open_editor(),
        AUTO => {
            if with_state(|m| m.no_zones()) == Some(true) {
                menu::close(); // the notification would cover it
                set_tray_icon(NIM_MODIFY, Some("Draw at least one zone first."));
                return;
            }
            let auto = with_state(Engine::toggle_auto) == Some(true);
            save();
            let t = if auto {
                "Auto-arrange on"
            } else {
                "Auto-arrange off"
            };
            // With the menu open its switch already shows it, and the notification would cover it.
            set_tray_icon(NIM_MODIFY, (!menu::is_open()).then_some(t));
        }
        ARRANGE => {
            with_state(Engine::arrange_all);
        }
        ISLAND => open_placer(),
        PLANS => open_switcher(),
        HELP => {
            with_state(|m| m.cfg.show_help = !m.cfg.show_help);
            save();
        }
        OPEN_APPS => {
            with_state(|m| m.cfg.open_apps = !m.cfg.open_apps);
            save();
        }
        STARTUP => {
            if !startup::set_enabled(!startup::enabled()) {
                message("Windows did not allow changing the startup setting.");
            }
        }
        EXIT => {
            editor::close();
            placer::close();
            let _ = unsafe { DestroyWindow(MAIN.get()) };
        }
        10..=13 => {
            let d = [
                Direction::Left,
                Direction::Right,
                Direction::Up,
                Direction::Down,
            ];
            with_state(|m| m.toward(d[order - ARROW]));
        }
        21..=29 => {
            with_state(|m| m.send_to_zone(order - ZONE));
        }
        GAP..=164 => {
            with_state(|m| {
                m.cfg.gap = (order - GAP) as i32;
                m.reapply();
            });
            save();
        }
        _ => {}
    }
}

unsafe extern "system" fn window_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        MSG_TRAY => match l.0 as u32 {
            WM_LBUTTONUP => open_editor(),
            WM_RBUTTONUP => open_menu(h),
            _ => {}
        },
        MSG_WINDOW => handle_window(w.0 as u32, HWND(l.0 as *mut _)),
        MSG_OPEN_EDITOR => open_editor(),
        menu::MSG_MENU => {
            execute(w.0);
            if menu::is_open() {
                menu::update(menu_rows());
            }
        }
        MSG_ICON => set_tray_icon(NIM_ADD, None),
        MSG_DISPLAYS => {
            set_tray_icon(NIM_MODIFY, None); // in case the Windows theme changed
            let changed = with_state(Engine::check_displays) == Some(true);
            if changed {
                placer::close();
            }
            if changed && editor::is_open() {
                // The editor's measurements are no longer valid.
                editor::close();
                message(
                    "Your displays changed while you were drawing. Please open the editor again.",
                );
            }
        }
        switcher::MSG_MINIMIZE => {
            with_state(|m| m.cfg.minimize = w.0 != 0);
            save();
        }
        switcher::MSG_PLAN => {
            if let Some((monitor, plan)) = switcher::take_choice() {
                let r = with_state(|m| m.use_plan(&monitor, plan));
                curtain::reveal();
                let (failed, lost) = r.unwrap_or_default();
                SetTimer(h, TIMER_PENDING, 30, None);
                save();
                if lost.is_empty() {
                    tell_failed(failed);
                } else {
                    let names = lost.join(", ").replace(".exe", "");
                    let t = format!("Open {names} once, and next time the plan will do it.");
                    set_tray_icon(NIM_MODIFY, Some(&t));
                }
            }
        }
        placer::MSG_PLACED => {
            if let Some(p) = placer::take_result() {
                with_state(|m| m.cfg.island = p);
                save();
            }
        }
        editor::MSG_SAVED => {
            let failed_windows = with_state(|m| m.apply(editor::take_result())).unwrap_or_default();
            save();
            tell_failed(failed_windows);
        }
        WM_TIMER if w.0 == TIMER_DRAG => {
            with_state(Engine::drag_tick);
        }
        WM_TIMER if w.0 == TIMER_PENDING => {
            if with_state(Engine::run_pending) == Some(false) {
                let _ = KillTimer(h, TIMER_PENDING);
            }
        }
        WM_SYSKEYDOWN | WM_SYSKEYUP => {}
        WM_HOTKEY => {
            if matches!(w.0, EDIT | ISLAND) {
                // Come to the front right now, while Windows allows it for having received the
                // shortcut. The editor then starts with the keyboard and releasing Alt affects no one.
                let _ = SetForegroundWindow(h);
            } else if w.0 != PLANS {
                // The list of plans takes the keyboard itself and gives it back later.
                mask_alt();
            }
            execute(w.0);
        }
        // These two can arrive at any time, so leave them for later.
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE => notify(MSG_DISPLAYS, 0, 0),
        WM_DESTROY => {
            set_tray_icon(NIM_DELETE, None);
            PostQuitMessage(0);
        }
        _ if msg == TASKBAR_CREATED.get() && msg != 0 => notify(MSG_ICON, 0, 0),
        _ => return DefWindowProcW(h, msg, w, l),
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logo_matches_the_original_image() {
        assert!(canvas::start_gdiplus());
        let mut drawn = logo(style::WHITE).unwrap();
        let mut original = canvas::Canvas::new(1024, 1024).unwrap();
        original.clear(0);
        let slot = |w, h| vec![Rect::new(-256, -24, w - 256, h - 24)];
        assert!(original.file("logo/jettab-logo.png", slot));
        let different = drawn
            .pixels()
            .iter()
            .zip(original.pixels())
            .filter(|(a, b)| (**a >> 24).abs_diff(**b >> 24) > 96)
            .count();
        assert!(
            different < 1000,
            "{different} different pixels out of 1048576"
        );
        println!("logo: {different} different pixels");
    }
}
