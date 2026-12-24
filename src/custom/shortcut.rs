#![forbid(unsafe_code)]

//! Extra shortcuts, written `cmd+shift+y`.

use rune::{Key, KeyEvent};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shortcut {
    pub key: char,
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

/// Keys the system or a text field owns, and the one that turns customizations off.
const RESERVED: &[(char, bool, bool)] = &[
    ('q', false, false),
    ('w', false, false),
    ('a', false, false),
    ('c', false, false),
    ('v', false, false),
    ('v', true, false),
    ('x', false, false),
    ('z', false, false),
    ('z', true, false),
    ('h', false, false),
    ('m', false, false),
    (',', false, false),
    ('u', true, true),
];

pub fn parse(keys: &str) -> Result<Shortcut, String> {
    let mut found = Shortcut { key: ' ', shift: false, alt: false, ctrl: false };
    let (mut cmd, mut key) = (false, None);
    for part in keys.split('+').map(|p| p.trim().to_ascii_lowercase()) {
        match part.as_str() {
            "cmd" | "command" | "mod" | "meta" => cmd = true,
            "shift" => found.shift = true,
            "alt" | "option" | "opt" => found.alt = true,
            "ctrl" | "control" => found.ctrl = true,
            one if one.chars().count() == 1 && key.is_none() => key = one.chars().next(),
            _ => {
                return Err(format!(
                    "\"{keys}\" is not a shortcut; write one like \"cmd+shift+y\""
                ));
            }
        }
    }
    let Some(key) = key else {
        return Err(format!("\"{keys}\" has no key; write one like \"cmd+shift+y\""));
    };
    if !cmd {
        return Err(format!("\"{keys}\" needs cmd, so that it can't get in the way of typing"));
    }
    found.key = key;
    if !found.ctrl && RESERVED.contains(&(key, found.shift, found.alt)) {
        return Err(format!("\"{keys}\" is taken by the system or by r3; pick another"));
    }
    Ok(found)
}

impl Shortcut {
    pub fn is(&self, ev: &KeyEvent) -> bool {
        matches!(&ev.key, Key::Command(k) if k.to_lowercase().eq(self.key.to_lowercase()))
            && ev.mods.shift == self.shift
            && ev.mods.alt == self.alt
            // Off macOS, Ctrl is what `cmd` means.
            && (!cfg!(target_os = "macos") || ev.mods.ctrl == self.ctrl)
    }

    /// `⇧⌘Y`, as menus show it.
    pub fn label(&self) -> String {
        let mut out = String::new();
        for (on, sign) in [(self.ctrl, '⌃'), (self.alt, '⌥'), (self.shift, '⇧'), (true, '⌘')] {
            if on {
                out.push(sign);
            }
        }
        out.extend(self.key.to_uppercase());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_need_cmd_and_leave_the_systems_alone() {
        let y = parse("cmd+shift+y").expect("valid");
        assert_eq!(y, Shortcut { key: 'y', shift: true, alt: false, ctrl: false });
        assert_eq!(y.label(), "⇧⌘Y");
        assert_eq!(parse("Option + Cmd + J").map(|s| s.label()), Ok("⌥⌘J".to_owned()));
        for bad in ["y", "shift+y", "cmd+", "cmd+yy", "cmd+q", "cmd+c", "alt+shift+cmd+u", ""] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_shortcut_matches_its_exact_keys() {
        let y = parse("cmd+shift+y").expect("valid");
        let press = |shift, alt| KeyEvent {
            key: Key::Command('y'),
            mods: rune::Mods { shift, cmd: true, alt, ..rune::Mods::default() },
        };
        assert!(y.is(&press(true, false)));
        assert!(!y.is(&press(false, false)) && !y.is(&press(true, true)));
    }
}
