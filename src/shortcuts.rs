//! Turns written shortcuts, like "alt+q", into what Windows needs to register them.

use windows::Win32::UI::Input::KeyboardAndMouse::*;

#[derive(Clone, Debug, PartialEq)]
pub struct Shortcut {
    pub modifiers: HOT_KEY_MODIFIERS,
    /// Empty when another key completes the shortcut: "alt" + the zone number.
    pub vkey: Option<VIRTUAL_KEY>,
    /// How it is shown: "Alt+Q".
    pub name: String,
}

/// `None` if empty or badly written. Needs at least one modifier: without it, the app
/// would take a normal letter away from all of Windows.
pub fn parse(text: &str) -> Option<Shortcut> {
    let mut modifiers = HOT_KEY_MODIFIERS(0);
    let mut vkey = None;
    let mut partes = Vec::new();
    for p in text.split('+').map(|p| p.trim().to_lowercase()) {
        let (bit, name) = match p.as_str() {
            "ctrl" => (MOD_CONTROL, "Ctrl"),
            "alt" => (MOD_ALT, "Alt"),
            "shift" => (MOD_SHIFT, "Shift"),
            "win" => (MOD_WIN, "Win"),
            other => {
                let c = other.bytes().next()?.to_ascii_uppercase();
                if other.len() != 1 || !c.is_ascii_alphanumeric() || vkey.is_some() {
                    return None;
                }
                vkey = Some(VIRTUAL_KEY(u16::from(c)));
                partes.push(char::from(c).to_string());
                continue;
            }
        };
        modifiers |= bit;
        partes.push(name.into());
    }
    (modifiers.0 != 0).then(|| Shortcut {
        modifiers,
        vkey,
        name: partes.join("+"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_good_shortcuts() {
        let a = parse("alt+q").unwrap();
        assert_eq!((a.modifiers, a.vkey), (MOD_ALT, Some(VK_Q)));
        assert_eq!(parse(" Ctrl + ALT + 7 ").unwrap().name, "Ctrl+Alt+7");
        let a = parse("alt+shift").unwrap();
        assert_eq!((a.modifiers, a.vkey), (MOD_ALT | MOD_SHIFT, None));
    }

    #[test]
    fn rejects_bad_shortcuts() {
        for bad in ["", "q", "alt+", "alt+qw", "alt+q+w", "alt+ñ"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }
}
