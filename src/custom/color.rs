#![forbid(unsafe_code)]

//! Colors as a customization writes them: a hex color, or one of r3's own roles, with an optional
//! share of it (`accent/20`). A role follows the theme it is used in.

use rune::Color;
use rune_kit::{Kit, over};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Paint(String);

macro_rules! define_roles {
    (@count $only:literal) => { 1usize };
    (@count $_head:literal $($tail:literal)+) => { 1usize + define_roles!(@count $($tail)+) };

    (@read $k:expr, ($($first:ident).+ $(, $($also:ident).+)*)) => { $k.c.$($first).+ };
    (@read $k:expr, { get($gk:ident) { $($get:tt)* } set($sk:ident, $col:ident) { $($set:tt)* } }) => {{
        let $gk: &Kit = $k;
        $($get)*
    }};

    (@write $k:expr, $color:expr, ($($first:ident).+ $(, $($also:ident).+)*)) => {{
        $k.c.$($first).+ = $color;
        $($k.c.$($also).+ = $color;)*
    }};
    (@write $k:expr, $color:expr, { get($gk:ident) { $($get:tt)* } set($sk:ident, $col:ident) { $($set:tt)* } }) => {{
        let $sk: &mut Kit = $k;
        let $col: Color = $color;
        $($set)*
    }};

    ($($name:literal => $spec:tt,)*) => {
        /// The color roles, from the back of the window to the front.
        pub const ROLES: [&str; define_roles!(@count $($name)*)] = [$($name,)*];

        pub fn role(k: &Kit, name: &str) -> Option<Color> {
            Some(match name {
                $($name => define_roles!(@read k, $spec),)*
                _ => return None,
            })
        }

        /// Gives `name` a color everywhere the kit keeps it.
        pub fn set_role(k: &mut Kit, name: &str, color: Color) {
            match name {
                $($name => define_roles!(@write k, color, $spec),)*
                _ => {}
            }
        }
    };
}

define_roles! {
    "canvas" => (bg_deep, page, surface_base),
    "sidebar" => (bg_base),
    "card" => (layer_01, surface_raised, surface_float),
    "raised" => (layer_02, surface_weak),
    "raisedStrong" => (layer_03, layer_04),
    "borderFaint" => (border_muted),
    "borderWeak" => (border_weak),
    "border" => (border_base),
    "borderStrong" => (border_strong),
    "focus" => (border_focus),
    "text" => (text_base),
    "heading" => (text_strong),
    "textMuted" => (text_muted),
    "textFaint" => (text_faint),
    "link" => {
        get(k) { k.c.text_accent }
        set(k, color) {
            k.c.text_accent = color;
            k.c.icon_accent = color;
            k.roles.link = Some(color);
        }
    },
    "code" => {
        get(k) { k.roles.code.unwrap_or(k.c.text_base) }
        set(k, color) { k.roles.code = Some(color); }
    },
    "icon" => (icon_base),
    "iconMuted" => (icon_muted),
    "accent" => (bg_accent),
    "onAccent" => (submit_fg, submit_icon),
    "button" => (bg_button_neutral),
    "hover" => (hover),
    "pressed" => (pressed),
    "scrim" => (scrim),
    "success" => (success.fg),
    "warning" => (warning.fg),
    "danger" => (danger.fg),
    "info" => (info.fg),
}

/// Whether a background of this color wants light text.
pub fn is_dark_color(c: Color) -> bool {
    c.luminance() < 0.22
}

/// `#rgb`, `#rgba`, `#rrggbb` or `#rrggbbaa`.
fn parse_hex(s: &str) -> Option<Color> {
    let digits = s.strip_prefix('#')?;
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let full = match digits.len() {
        3 | 4 => digits.chars().flat_map(|c| [c, c]).collect::<String>(),
        6 | 8 => digits.to_owned(),
        _ => return None,
    };
    let n = u32::from_str_radix(&full, 16).ok()?;
    Some(if full.len() == 6 { Color::srgb(n) } else { Color::srgba(n) })
}

fn named(s: &str) -> Option<Color> {
    match s {
        "transparent" => Some(Color::TRANSPARENT),
        "white" => Some(Color::WHITE),
        "black" => Some(Color::BLACK),
        _ => parse_hex(s),
    }
}

/// `accent/20` as `accent` and `0.2`.
fn split_share(s: &str) -> (&str, Option<f32>) {
    match s.split_once('/') {
        Some((base, share)) => {
            (base.trim(), share.trim().trim_end_matches('%').parse::<f32>().ok().map(|n| n / 100.0))
        }
        None => (s, None),
    }
}

impl Paint {
    /// The color itself, when it doesn't come from the theme.
    pub fn fixed(&self) -> Option<Color> {
        let (base, share) = split_share(&self.0);
        named(base).map(|c| share.map_or(c, |a| c.alpha(a)))
    }

    pub fn is_solid(&self) -> bool {
        self.fixed().is_some_and(|c| c.a > 0.99)
    }

    pub fn resolve(&self, k: &Kit) -> Color {
        let (base, share) = split_share(&self.0);
        let color = named(base).or_else(|| role(k, base)).unwrap_or(k.c.text_base);
        share.map_or(color, |a| color.alpha(a))
    }
}

impl TryFrom<String> for Paint {
    type Error = String;

    fn try_from(s: String) -> Result<Self, String> {
        let trimmed = s.trim();
        let (base, share) = split_share(trimmed);
        let share_ok =
            !trimmed.contains('/') || share.is_some_and(|a| (0.0..=1.0).contains(&a));
        if share_ok && (named(base).is_some() || ROLES.contains(&base)) {
            Ok(Paint(trimmed.to_owned()))
        } else {
            Err(format!(
                "\"{s}\" is not a color; write \"#rrggbb\", \"#rrggbbaa\", \"transparent\", or a \
                 role such as \"accent\" or \"accent/20\" (roles: {})",
                ROLES.join(", ")
            ))
        }
    }
}

impl From<Paint> for String {
    fn from(p: Paint) -> String {
        p.0
    }
}

#[cfg(test)]
impl From<&str> for Paint {
    fn from(s: &str) -> Paint {
        Paint::try_from(s.to_owned()).expect("a color")
    }
}

/// How far apart two colors read, from 1 (the same) to 21 (black on white), as WCAG counts it.
pub fn contrast(a: Color, b: Color) -> f32 {
    let (a, b) = (a.luminance() + 0.05, b.luminance() + 0.05);
    if a > b { a / b } else { b / a }
}

/// How well `ink` reads on `back`, with what shows through it.
pub fn ink_contrast(ink: Color, back: Color) -> f32 {
    contrast(over(ink, back), back)
}

/// `ink`, moved toward black or white just far enough to read on `back`. Ink that is too thin is
/// made solid first.
pub fn readable(ink: Color, back: Color, least: f32) -> Color {
    if ink_contrast(ink, back) >= least {
        return ink;
    }
    let ink = ink.alpha(1.0);
    let pole = if contrast(Color::WHITE, back) > contrast(Color::BLACK, back) {
        Color::WHITE
    } else {
        Color::BLACK
    };
    (0..=20)
        .map(|step| ink.mix(pole, step as f32 / 20.0))
        .find(|c| contrast(*c, back) >= least)
        .unwrap_or(pole)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_are_hex_or_roles_with_a_share() {
        let k = crate::ui::theme::t3_kit(true);
        assert_eq!(Paint::from("#fff").resolve(&k), Color::WHITE);
        assert_eq!(Paint::from("accent").resolve(&k), k.c.bg_accent);
        assert_eq!(Paint::from("accent/20").resolve(&k), k.c.bg_accent.alpha(0.2));
        assert!(Paint::from("transparent").resolve(&k).a < 0.01);
        assert!(!Paint::from("#00000080").is_solid() && Paint::from("#1c1917").is_solid());
        for bad in ["", "#12", "#12345", "blurple", "accent/abc", "accent/300", "rgb(1,2,3)"] {
            let why = Paint::try_from(bad.to_owned()).expect_err(bad);
            assert!(why.contains("is not a color"), "{why}");
        }
    }

    #[test]
    fn every_role_can_be_read_and_set() {
        let mut k = crate::ui::theme::t3_kit(true);
        for (i, name) in ROLES.iter().enumerate() {
            let color = Color::srgb(0x102030 + i as u32);
            set_role(&mut k, name, color);
            assert_eq!(role(&k, name), Some(color), "{name}");
        }
        assert_eq!(role(&k, "nope"), None);
    }

    #[test]
    fn unreadable_ink_moves_until_it_reads() {
        let back = Color::srgb(0x202020);
        let ink = Color::srgb(0x282828);
        let fixed = readable(ink, back, 4.5);
        assert!(contrast(fixed, back) >= 4.5);
        assert_eq!(readable(Color::WHITE, back, 4.5), Color::WHITE, "readable ink is left alone");
        let thin = Color::WHITE.alpha(0.8);
        assert_eq!(readable(thin, back, 4.5), thin, "and so is thin ink that reads");
        for faint in [Color::WHITE.alpha(0.05), Color::TRANSPARENT] {
            let fixed = readable(faint, back, 4.5);
            assert!(fixed.a > 0.99 && contrast(fixed, back) >= 4.5, "{fixed:?}");
        }
        assert!((contrast(Color::BLACK, Color::WHITE) - 21.0).abs() < 0.1);
    }
}
