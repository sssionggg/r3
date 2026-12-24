#![forbid(unsafe_code)]

//! What a key is called in a web page.

use rune::{Key, Mods, PhysicalKeyCode};

use crate::protocol::{PAGE_ALT, PAGE_CTRL, PAGE_META, PAGE_SHIFT, PageKey};

/// The keys held with another one, as a page counts them.
pub(super) fn held(mods: Mods) -> u8 {
    let mut held = 0;
    for (is_held, bit) in [
        (mods.alt, PAGE_ALT),
        (mods.ctrl, PAGE_CTRL),
        // Off a Mac, `cmd` is Ctrl.
        (mods.logo || (cfg!(target_os = "macos") && mods.cmd), PAGE_META),
        (!cfg!(target_os = "macos") && mods.cmd, PAGE_CTRL),
        (mods.shift, PAGE_SHIFT),
    ] {
        if is_held {
            held |= bit;
        }
    }
    held
}

/// Where the key is on the keyboard.
fn place(physical: PhysicalKeyCode) -> String {
    match physical {
        PhysicalKeyCode::SuperLeft => "MetaLeft".to_owned(),
        PhysicalKeyCode::SuperRight => "MetaRight".to_owned(),
        // The rest are called what the web calls them.
        other => format!("{other:?}"),
    }
}

/// The key number of a character on a US keyboard, which is what pages compare with.
fn number_of(c: char) -> u8 {
    match c {
        'a'..='z' => c.to_ascii_uppercase() as u8,
        'A'..='Z' | '0'..='9' | ' ' => c as u8,
        ';' | ':' => 186,
        '=' | '+' => 187,
        ',' | '<' => 188,
        '-' | '_' => 189,
        '.' | '>' => 190,
        '/' | '?' => 191,
        '`' | '~' => 192,
        '[' | '{' => 219,
        '\\' | '|' => 220,
        ']' | '}' => 221,
        '\'' | '"' => 222,
        _ => 0,
    }
}

fn named(key: &Key) -> Option<(&'static str, u8)> {
    Some(match key {
        Key::Enter => ("Enter", 13),
        Key::Backspace => ("Backspace", 8),
        Key::Delete => ("Delete", 46),
        Key::Left => ("ArrowLeft", 37),
        Key::Up => ("ArrowUp", 38),
        Key::Right => ("ArrowRight", 39),
        Key::Down => ("ArrowDown", 40),
        Key::Home => ("Home", 36),
        Key::End => ("End", 35),
        Key::PageUp => ("PageUp", 33),
        Key::PageDown => ("PageDown", 34),
        Key::Insert => ("Insert", 45),
        Key::Escape => ("Escape", 27),
        Key::Tab => ("Tab", 9),
        Key::ContextMenu => ("ContextMenu", 93),
        _ => return None,
    })
}

/// The key as a page knows it, and the text it types. `None` for keys that mean nothing there.
pub(super) fn page_key(
    key: &Key,
    mods: Mods,
    physical: Option<PhysicalKeyCode>,
    base: Option<char>,
) -> Option<(PageKey, Option<String>)> {
    let types = !mods.cmd && !mods.logo && !mods.ctrl;
    let (name, number, text) = match key {
        Key::Text(text) => {
            let number = base.or_else(|| text.chars().next()).map_or(0, number_of);
            (text.clone(), number, types.then(|| text.clone()))
        }
        Key::Command(c) => {
            let shifted = if mods.shift { c.to_ascii_uppercase() } else { *c };
            (shifted.to_string(), number_of(*c), None)
        }
        Key::Function(n @ 1..=24) => (format!("F{n}"), 111 + n, None),
        key => {
            let (name, number) = named(key)?;
            // Without it a form isn't sent and a line isn't broken.
            let text = (*key == Key::Enter && types).then(|| "\r".to_owned());
            (name.to_owned(), number, text)
        }
    };
    // Keys that come without a place, as from a script, still need one that sites can compare.
    let code = physical.map(place).unwrap_or_else(|| match key {
        Key::Text(_) | Key::Command(_) => match number {
            65..=90 => format!("Key{}", number as char),
            48..=57 => format!("Digit{}", number as char),
            32 => "Space".to_owned(),
            _ => String::new(),
        },
        _ => name.clone(),
    });
    Some((PageKey { key: name, code, number }, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: &str, code: &str, number: u8) -> PageKey {
        PageKey { key: name.to_owned(), code: code.to_owned(), number }
    }

    #[test]
    fn keys_have_the_names_the_web_gives_them() {
        let plain = Mods::default();
        let named = |k: Key, physical| page_key(&k, plain, physical, None).unwrap();
        assert_eq!(
            named(Key::Text("a".into()), Some(PhysicalKeyCode::KeyA)),
            (key("a", "KeyA", 65), Some("a".to_owned()))
        );
        assert_eq!(
            named(Key::Text("?".into()), Some(PhysicalKeyCode::Slash)),
            (key("?", "Slash", 191), Some("?".to_owned()))
        );
        assert_eq!(
            named(Key::Text(" ".into()), None),
            (key(" ", "Space", 32), Some(" ".to_owned()))
        );
        assert_eq!(
            named(Key::Enter, Some(PhysicalKeyCode::NumpadEnter)),
            (key("Enter", "NumpadEnter", 13), Some("\r".to_owned()))
        );
        assert_eq!(named(Key::Left, None), (key("ArrowLeft", "ArrowLeft", 37), None));
        assert_eq!(named(Key::Function(5), None), (key("F5", "F5", 116), None));
        assert_eq!(page_key(&Key::CapsLock, plain, None, None), None);
    }

    #[test]
    fn a_shortcut_types_nothing() {
        let cmd = Mods { cmd: true, ..Mods::default() };
        let (copy, text) = page_key(&Key::Command('c'), cmd, Some(PhysicalKeyCode::KeyC), None).unwrap();
        assert_eq!((copy, text), (key("c", "KeyC", 67), None));
        let redo = Mods { shift: true, ..cmd };
        assert_eq!(page_key(&Key::Command('z'), redo, None, None).unwrap().0, key("Z", "KeyZ", 90));
        let ctrl = Mods { ctrl: true, ..Mods::default() };
        assert_eq!(page_key(&Key::Text("a".into()), ctrl, None, None).unwrap().1, None);
    }

    #[test]
    fn held_keys_are_counted_as_the_page_does() {
        assert_eq!(held(Mods { shift: true, alt: true, ..Mods::default() }), PAGE_SHIFT | PAGE_ALT);
        let primary = if cfg!(target_os = "macos") { PAGE_META } else { PAGE_CTRL };
        assert_eq!(held(Mods { cmd: true, ..Mods::default() }), primary);
    }
}
