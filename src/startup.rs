//! "Start with Windows": an entry in your user's registry, no special permissions.

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::*;

const PATH: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const NAME: PCWSTR = w!("JetTab");

pub fn enabled() -> bool {
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PATH,
            NAME,
            RRF_RT_REG_SZ,
            None,
            None,
            None,
        ) == ERROR_SUCCESS
    }
}

/// Does the taskbar use the light Windows theme?
pub fn light_taskbar() -> bool {
    let path = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let (mut v, mut n) = (0u32, 4u32);
    let target = Some(&mut v as *mut u32 as *mut _);
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            path,
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            target,
            Some(&mut n),
        )
    };
    r == ERROR_SUCCESS && v == 1
}

pub fn set_enabled(si: bool) -> bool {
    unsafe {
        if !si {
            return RegDeleteKeyValueW(HKEY_CURRENT_USER, PATH, NAME) == ERROR_SUCCESS;
        }
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        let v = HSTRING::from(format!("\"{}\"", exe.display()));
        let bytes = (v.len() as u32 + 1) * 2; // includes the final zero
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            PATH,
            NAME,
            REG_SZ.0,
            Some(v.as_ptr().cast()),
            bytes,
        ) == ERROR_SUCCESS
    }
}
