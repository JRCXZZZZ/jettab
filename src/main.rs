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
mod editor;
mod engine;
mod island;
mod model;
mod monitors;
mod overlay;
mod shortcuts;
mod startup;
mod style;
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
const ARROW: usize = 10; // 10..=13
const ZONE: usize = 20; // 21..=29
const GAP: usize = 100; // 100 + pixels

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
        EVENT_OBJECT_DESTROY => {
            with_state(|m| m.disappears(h));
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

/// The logo, two eyes and a mouth, traced from `logo/jettab-logo.png`.
fn logo(color: u32) -> Option<canvas::Canvas> {
    let mut l = canvas::Canvas::new(1024, 1024)?;
    l.clear(0);
    l.fill(Rect::new(22, 282, 298, 563), 70.0, color);
    l.fill(Rect::new(726, 282, 1003, 563), 70.0, color);
    l.fill(Rect::new(293, 642, 731, 726), 34.5, color);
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

fn menu(h: HWND) {
    let Some((auto, sep, keys)) =
        with_state(|m| (m.cfg.automatic, m.cfg.gap, m.cfg.shortcuts.clone()))
    else {
        return;
    };
    let vkey = |a: &str| shortcuts::parse(a).map_or(String::new(), |a| format!("\t{}", a.name));
    let check = |si: bool| if si { MF_CHECKED } else { MF_UNCHECKED };
    unsafe {
        let (Ok(m), Ok(s)) = (CreatePopupMenu(), CreatePopupMenu()) else {
            return;
        };
        let add = |m: HMENU, options: MENU_ITEM_FLAGS, id: usize, t: &str| {
            let _ = AppendMenuW(m, options, id, &HSTRING::from(t));
        };
        for v in [0, 4, 8, 12, 16, 24] {
            add(s, check(v == sep), GAP + v as usize, &format!("{v} pixels"));
        }
        add(
            m,
            MF_STRING,
            EDIT,
            &format!("Draw zones…{}", vkey(&keys.editor)),
        );
        add(
            m,
            check(auto),
            AUTO,
            &format!("Auto-arrange{}", vkey(&keys.automatic)),
        );
        add(
            m,
            MF_STRING,
            ARRANGE,
            &format!("Arrange all now{}", vkey(&keys.arrange)),
        );
        add(m, MF_POPUP, s.0 as usize, "Gap between windows");
        add(m, MF_SEPARATOR, 0, "");
        add(m, check(startup::enabled()), STARTUP, "Start with Windows");
        add(m, MF_STRING, EXIT, "Exit");
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        // Without this the menu does not close when you click elsewhere.
        let _ = SetForegroundWindow(h);
        let r = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, 0, h, None);
        let _ = DestroyMenu(m);
        execute(r.0 as usize);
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

fn open_editor() {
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
    if editor::is_open() && !matches!(order, 0 | EDIT | EXIT) {
        return;
    }
    match order {
        EDIT => open_editor(),
        AUTO => {
            if with_state(|m| m.no_zones()) == Some(true) {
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
            set_tray_icon(NIM_MODIFY, Some(t));
        }
        ARRANGE => {
            with_state(Engine::arrange_all);
        }
        STARTUP => {
            if !startup::set_enabled(!startup::enabled()) {
                message("Windows did not allow changing the startup setting.");
            }
        }
        EXIT => {
            editor::close();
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
            WM_RBUTTONUP => menu(h),
            _ => {}
        },
        MSG_WINDOW => handle_window(w.0 as u32, HWND(l.0 as *mut _)),
        MSG_OPEN_EDITOR => open_editor(),
        MSG_ICON => set_tray_icon(NIM_ADD, None),
        MSG_DISPLAYS => {
            set_tray_icon(NIM_MODIFY, None); // in case the Windows theme changed
            if with_state(Engine::check_displays) == Some(true) && editor::is_open() {
                // The editor's measurements are no longer valid.
                editor::close();
                message(
                    "Your displays changed while you were drawing. Please open the editor again.",
                );
            }
        }
        editor::MSG_SAVED => {
            let failed_windows = with_state(|m| m.apply(editor::take_result())).unwrap_or_default();
            save();
            if !failed_windows.is_empty() {
                let t: Vec<String> = failed_windows.into_iter().map(winctl::title).collect();
                let t = format!(
                    "Could not move: {}. Is it running as administrator?",
                    t.join(", ")
                );
                set_tray_icon(NIM_MODIFY, Some(&t));
            }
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
            if w.0 == EDIT {
                // Come to the front right now, while Windows allows it for having received the
                // shortcut. The editor then starts with the keyboard and releasing Alt affects no one.
                let _ = SetForegroundWindow(h);
            } else {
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
