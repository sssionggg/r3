#![forbid(unsafe_code)]

//! Turning a theme into the colors, type and corners r3's views are built with.

use rune::{Color, Family, TextStyle};
use rune_kit::{Kit, PaletteFocus, PaletteSeed, Radius, over};

use crate::custom::color::{Paint, contrast, readable, set_role};
use crate::custom::theme::{Appearance, Theme};
use crate::ui::theme::{apply_t3_elevation, segmented_look};

/// Whether r3 is dark under `theme`, when it is to be `dark` if that can be either.
pub fn is_dark(theme: &Theme, dark: bool) -> bool {
    theme.only().map_or(dark, Appearance::is_dark)
}

/// The theme's colors for one side: its own, over the ones for both.
fn seeds(theme: &Theme, side: Appearance) -> [Option<&Paint>; 3] {
    let own = theme.variant(side);
    let text = own.text.as_ref().or(theme.text.as_ref());
    [theme.canvas_for(side), text, own.accent.as_ref().or(theme.accent.as_ref())]
}

pub fn with_theme(mut k: Kit, theme: &Theme, dark: bool) -> Kit {
    if *theme == Theme::default() {
        return k;
    }
    let side = Appearance::of(dark);
    let [canvas, text, accent] = seeds(theme, side).map(|p| p.and_then(|p| p.fixed()));
    if canvas.is_some() || text.is_some() {
        ladder(&mut k, canvas, text, dark);
    }
    if let Some(accent) = accent {
        use_accent(&mut k, accent);
    }
    let canvas = k.c.bg_deep;
    for colors in [&theme.colors, &theme.variant(side).colors] {
        for (role, paint) in colors {
            let color = paint.resolve(&k);
            set_role(&mut k, role, color);
        }
    }
    // Nothing is behind the canvas, so nothing can show through it.
    for back in [&mut k.c.page, &mut k.c.bg_deep, &mut k.c.surface_base] {
        *back = over(*back, canvas);
    }
    keep_readable(&mut k);

    apply_t3_elevation(&mut k);
    k.metrics.segmented_look = Some(segmented_look(&k));
    if let Some(radius) = theme.radius {
        let scale = radius / k.radius.md.max(1.0);
        k.radius = Radius {
            xs: k.radius.xs * scale,
            sm: k.radius.sm * scale,
            md: radius,
            lg: k.radius.lg * scale,
            xl: k.radius.xl * scale,
        };
    }
    if let Some(name) = &theme.font {
        let family = family(name);
        each_style(&mut k, |s| {
            if s.family == Family::Sans {
                s.family = family;
            }
        });
    }
    if let Some(name) = &theme.mono_font {
        k.ty.mono.family = family(name);
    }
    k
}

fn each_style(k: &mut Kit, f: impl Fn(&mut TextStyle)) {
    let ty = &mut k.ty;
    for style in [
        &mut ty.ui,
        &mut ty.ui_medium,
        &mut ty.ui_compact,
        &mut ty.small,
        &mut ty.small_medium,
        &mut ty.body,
        &mut ty.body_medium,
        &mut ty.text_small,
        &mut ty.text_small_medium,
        &mut ty.text_xsmall,
        &mut ty.text_xsmall_medium,
        &mut ty.mono,
    ] {
        f(style);
    }
}

pub fn family(name: &str) -> Family {
    match name.trim().to_ascii_lowercase().as_str() {
        "" | "system" | "sans" | "system-ui" => Family::Sans,
        "mono" | "monospace" => Family::SystemMono,
        _ => Family::try_intern(name.trim()).unwrap_or(Family::Sans),
    }
}

/// `t` of the way from `a` to `b`, by how light they look.
fn blend(a: Color, b: Color, t: f32) -> Color {
    let (x, y) = (a.to_oklab(), b.to_oklab());
    Color::from_oklab(std::array::from_fn(|i| x[i] + (y[i] - x[i]) * t))
}

/// Every surface, border and shade of ink, stepped from a canvas toward the text on it the way
/// r3's own theme steps.
fn ladder(k: &mut Kit, canvas: Option<Color>, text: Option<Color>, dark: bool) {
    let canvas = canvas.unwrap_or(k.c.bg_deep);
    let text = readable(text.unwrap_or(k.c.text_base), canvas, 7.0);
    let accent = k.c.bg_accent;
    let built = Kit::from_palette_focus(
        PaletteSeed { bg: canvas, fg: text, accent },
        PaletteFocus::Accent,
    );
    let (status, link, hover, pressed, scrim) = (
        (k.c.success, k.c.warning, k.c.danger, k.c.info),
        k.c.text_accent,
        k.c.hover,
        k.c.pressed,
        k.c.scrim,
    );
    k.c = built.c;
    k.elevation = built.elevation;
    (k.c.success, k.c.warning, k.c.danger, k.c.info) = status;
    k.c.hover = hover;
    k.c.pressed = pressed;
    k.c.scrim = scrim;
    k.c.knob = Color::WHITE;
    k.c.knob_on = Color::WHITE;

    let step = |t: f32| blend(canvas, text, t);
    let c = &mut k.c;
    c.page = canvas;
    c.bg_deep = canvas;
    c.surface_base = canvas;
    if dark {
        c.bg_base = blend(canvas, Color::BLACK, 0.28);
        c.layer_01 = step(0.055);
        c.layer_02 = step(0.115);
        c.layer_03 = step(0.17);
        c.layer_04 = step(0.23);
        c.bg_button_neutral = c.layer_02;
        c.border_muted = step(0.10);
        c.border_weak = step(0.145);
        c.border_base = step(0.22);
        c.border_strong = step(0.34);
        c.text_muted = step(0.74);
        c.text_faint = step(0.57);
    } else {
        c.bg_base = step(0.045);
        c.layer_01 = blend(canvas, Color::WHITE, 0.75);
        c.layer_02 = step(0.075);
        c.layer_03 = step(0.13);
        c.layer_04 = step(0.19);
        c.bg_button_neutral = c.layer_01;
        c.border_muted = step(0.09);
        c.border_weak = step(0.14);
        c.border_base = step(0.22);
        c.border_strong = step(0.38);
        c.text_muted = step(0.81);
        c.text_faint = step(0.65);
    }
    c.surface_raised = c.layer_01;
    c.surface_float = if dark { step(0.075) } else { c.layer_01 };
    c.surface_weak = c.layer_02;
    c.text_base = text;
    c.text_strong = blend(text, if dark { Color::WHITE } else { Color::BLACK }, 0.6);
    c.icon_muted = c.text_muted;
    c.icon_base = c.text_base;
    c.border_focus = accent;
    c.bg_accent = accent;
    c.text_accent = link;
    c.icon_accent = link;
    k.roles.link = Some(link);
    k.roles.code = Some(text);
}

fn use_accent(k: &mut Kit, accent: Color) {
    k.c.bg_accent = accent;
    k.c.border_focus = accent;
    let on = if contrast(Color::WHITE, accent) >= 3.0 { Color::WHITE } else { Color::BLACK };
    k.c.submit_fg = on;
    k.c.submit_icon = on;
    // As ink, an accent has to read on the page.
    let link = readable(accent, k.c.bg_deep, 4.5);
    set_role(k, "link", link);
    k.c.info.fg = link;
}

/// Moves `ink` toward white or black — choosing whichever single polarity gives the best worst-case
/// contrast across every surface in `backs` — so mid-tone themes never flip back and forth.
fn readable_across(ink: Color, backs: &[Color], least: f32) -> Color {
    let min_c = |color: Color| {
        backs
            .iter()
            .map(|&b| contrast(color, b))
            .fold(f32::INFINITY, f32::min)
    };
    let ink = ink.alpha(1.0);
    if min_c(ink) >= least {
        return ink;
    }
    let toward = |goal: Color| {
        let mut lo = 0.0f32;
        let mut hi = 1.0f32;
        for _ in 0..14 {
            let mid = (lo + hi) * 0.5;
            if min_c(blend(ink, goal, mid)) >= least {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        blend(ink, goal, hi)
    };
    let light = toward(Color::WHITE);
    let dark = toward(Color::BLACK);
    match (min_c(light) >= least, min_c(dark) >= least) {
        (true, true) => {
            if min_c(light) >= min_c(dark) {
                light
            } else {
                dark
            }
        }
        (true, false) => light,
        (false, true) => dark,
        (false, false) => {
            if min_c(Color::WHITE) >= min_c(Color::BLACK) {
                Color::WHITE
            } else {
                Color::BLACK
            }
        }
    }
}

/// Nudges a secondary surface (`layer_02` / `layer_03`) gently away from the settled inks when a
/// mid-tone canvas's stepped shades would otherwise drop below `least`.
fn keep_surface_readable(surface: Color, canvas: Color, inks: &[(Color, f32)]) -> Color {
    let min_ok = |cand: Color| {
        let shown = over(cand, canvas);
        inks.iter().all(|&(ink, least)| contrast(ink, shown) >= least)
    };
    if min_ok(surface) {
        return surface;
    }
    let alpha = surface.a;
    let shown = over(surface, canvas);
    let primary_ink = inks.first().map_or(Color::WHITE, |&(ink, _)| ink);
    let goal = if contrast(primary_ink, Color::BLACK) >= contrast(primary_ink, Color::WHITE) {
        Color::BLACK
    } else {
        Color::WHITE
    };
    let mut lo = 0.0f32;
    let mut hi = 1.0f32;
    for _ in 0..14 {
        let mid = (lo + hi) * 0.5;
        let cand = blend(shown, goal, mid);
        if min_ok(cand) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let moved = blend(shown, goal, hi);
    if alpha < 1.0 && !min_ok(moved.alpha(alpha)) {
        moved
    } else {
        moved.alpha(alpha)
    }
}

/// Whatever was asked for, words stay readable on what they are drawn on.
fn keep_readable(k: &mut Kit) {
    let canvas = k.c.bg_deep;
    let primary = [k.c.bg_deep, k.c.bg_base, k.c.layer_01].map(|back| over(back, canvas));
    let all_backs = |k: &Kit| {
        [k.c.bg_deep, k.c.bg_base, k.c.layer_01, k.c.layer_02, k.c.layer_03]
            .map(|back| over(back, canvas))
    };
    let settle = |ink: Color, backs: &[Color], least: f32| {
        let first = readable_across(ink, &primary, least);
        let with_secondary = readable_across(first, backs, least);
        let keeps_primary = primary.iter().all(|&b| contrast(with_secondary, b) >= least);
        if keeps_primary { with_secondary } else { first }
    };
    let initial_all = all_backs(k);
    k.c.text_base = settle(k.c.text_base, &initial_all, 4.5);
    k.c.text_strong = settle(k.c.text_strong, &initial_all, 4.5);
    k.c.text_muted = settle(k.c.text_muted, &initial_all, 4.5);
    k.c.text_faint = settle(k.c.text_faint, &initial_all, 4.5);
    let required_inks = [
        (k.c.text_base, 4.5),
        (k.c.text_strong, 4.5),
        (k.c.text_muted, 4.5),
        (k.c.text_faint, 4.5),
    ];
    k.c.layer_02 = keep_surface_readable(k.c.layer_02, canvas, &required_inks);
    k.c.layer_03 = keep_surface_readable(k.c.layer_03, canvas, &required_inks);
    let settled_all = all_backs(k);
    k.c.icon_muted = settle(k.c.icon_muted, &settled_all, 2.6);
    k.c.text_accent = settle(k.c.text_accent, &settled_all, 3.2);
    k.roles.link = Some(k.c.text_accent);
    k.roles.code = k.roles.code.map(|c| settle(c, &settled_all, 4.5));
    for state in [&mut k.c.success, &mut k.c.warning, &mut k.c.danger, &mut k.c.info] {
        state.fg = settle(state.fg, &settled_all, 3.0);
    }
    // The same goes for the words on buttons.
    let [button, accent] = [k.c.bg_button_neutral, k.c.bg_accent].map(|c| over(c, k.c.layer_01));
    if contrast(k.c.text_base, over(button, k.c.bg_deep)) < 3.0 {
        k.c.bg_button_neutral = k.c.layer_02;
    }
    k.c.submit_fg = readable(k.c.submit_fg, over(accent, k.c.bg_deep), 3.0);
    k.c.submit_icon = k.c.submit_fg;
}

/// The kit for what asks for a decision or reports something. Elsewhere a card can be see-through,
/// and the canvas so unlike the cards that no ink can be read on both; here every word can be read
/// wherever it is.
pub fn solid(k: &Kit) -> std::rc::Rc<Kit> {
    super::derived_kit_rc(k, super::KIT_SLOT_SOLID, build_solid)
}

fn build_solid(k: &Kit) -> Kit {
    let mut k = k.clone();
    let c = &mut k.c;
    let canvas = c.bg_deep;
    let card = over(c.layer_01, canvas);
    c.text_base = readable(c.text_base, card, 4.5);
    c.text_strong = readable(c.text_strong, card, 4.5);
    c.text_muted = readable(c.text_muted, card, 4.5);
    c.text_faint = readable(c.text_faint, card, 4.5);
    let tinted = over(c.warning.bg.alpha(0.14), card);
    for state in [&mut c.success, &mut c.warning, &mut c.danger, &mut c.info] {
        state.fg = readable_across(state.fg, &[card, tinted], 4.5);
    }
    let inks = [
        (c.text_base, 4.5),
        (c.text_strong, 4.5),
        (c.text_muted, 4.5),
        (c.text_faint, 4.5),
        (c.success.fg, 3.0),
        (c.warning.fg, 3.0),
        (c.danger.fg, 3.0),
        (c.info.fg, 3.0),
    ];
    for back in [
        &mut c.bg_deep,
        &mut c.bg_base,
        &mut c.layer_01,
        &mut c.layer_02,
        &mut c.layer_03,
        &mut c.layer_04,
        &mut c.surface_raised,
        &mut c.surface_float,
        &mut c.surface_weak,
    ] {
        let shown = over(*back, canvas);
        let reads = inks
            .iter()
            .all(|&(ink, least)| contrast(over(ink, shown), shown) >= least);
        *back = if reads { shown } else { card };
    }
    k
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::custom::spec::{Change, UiDoc};
    use crate::ui::theme::{switch_kit, t3_kit};

    #[test]
    fn a_switch_that_is_off_stands_out_from_its_card() {
        for k in [t3_kit(true), t3_kit(false)] {
            let s = solid(&k);
            for k in [&*s, &k] {
                let card = over(k.c.layer_01, k.c.bg_deep);
                let track = over(switch_kit(k).c.layer_04, card);
                assert!(contrast(track, card) >= 1.5, "{:?} on {card:?}", track);
            }
        }
    }

    fn theme(json: &str) -> Theme {
        let change = Change::parse(&format!("{{\"theme\":{json}}}")).unwrap();
        change.apply_to(&UiDoc::default()).unwrap().spec.current_theme().clone()
    }

    #[test]
    fn no_theme_leaves_r3s_own() {
        for dark in [true, false] {
            let (own, themed) = (t3_kit(dark), with_theme(t3_kit(dark), &Theme::default(), dark));
            assert_eq!(format!("{own:?}"), format!("{themed:?}"));
        }
    }

    #[test]
    fn a_canvas_decides_the_appearance() {
        assert!(is_dark(&theme(r##"{"canvas":"#1c1917"}"##), false));
        assert!(!is_dark(&theme(r##"{"canvas":"#faf6ef"}"##), true));
        assert!(is_dark(&theme(r#"{"appearance":"dark"}"#), false));
        let both = theme(r##"{"dark":{"canvas":"#101418"},"light":{"canvas":"#f4f1ea"}}"##);
        assert!(is_dark(&both, true) && !is_dark(&both, false), "it follows the system");
        let tint = theme(r##"{"accent":"#d97706"}"##);
        assert!(is_dark(&tint, true) && !is_dark(&tint, false), "so does one on r3's backgrounds");
    }

    #[test]
    fn every_canvas_gets_readable_ink_and_distinct_surfaces() {
        for canvas in [
            "#1c1917", "#0b1020", "#faf6ef", "#ffffff", "#000000", "#2d353b", "#c9d6df",
            "#5b6470", "#848484", "#586e75", "#556b2f",
        ] {
            let t = theme(&format!("{{\"canvas\":\"{canvas}\",\"accent\":\"#e06c75\"}}"));
            let dark = is_dark(&t, true);
            let k = with_theme(t3_kit(dark), &t, dark);
            let c = &k.c;
            for back in [c.bg_deep, c.bg_base, c.layer_01, c.layer_02, c.layer_03] {
                assert!(contrast(c.text_base, back) >= 4.5, "{canvas} text");
                assert!(contrast(c.text_muted, back) >= 4.5, "{canvas} muted");
                assert!(contrast(c.text_faint, back) >= 4.5, "{canvas} faint");
                assert!(contrast(c.danger.fg, back) >= 2.9, "{canvas} danger");
            }
            assert_ne!(c.bg_deep, c.layer_02, "{canvas}");
            assert_ne!(c.bg_deep, c.border_base, "{canvas}");
        }
    }

    #[test]
    fn ink_that_cannot_be_read_is_moved() {
        let t = theme(r##"{"canvas":"#101010","colors":{"text":"#151515","textMuted":"canvas"}}"##);
        let k = with_theme(t3_kit(true), &t, true);
        assert!(contrast(k.c.text_base, k.c.bg_deep) >= 4.5);
        assert!(contrast(k.c.text_muted, k.c.bg_deep) >= 4.5);
    }

    #[test]
    fn see_through_colors_never_hide_words() {
        let t = theme(
            r##"{"colors":{"text":"transparent","heading":"#ffffff08","textMuted":"text/2",
                "danger":"transparent","onAccent":"transparent","button":"#ffffff","canvas":"transparent",
                "card":"transparent"}}"##,
        );
        for dark in [true, false] {
            let k = with_theme(t3_kit(dark), &t, dark);
            let asks = solid(&k);
            assert_eq!([asks.c.bg_deep.a, asks.c.layer_01.a, asks.c.surface_raised.a], [1.0; 3]);
            for back in [asks.c.bg_deep, asks.c.bg_base, asks.c.layer_01, asks.c.layer_02, asks.c.layer_03] {
                for (name, ink, least) in [
                    ("text", asks.c.text_base, 4.0),
                    ("heading", asks.c.text_strong, 4.0),
                    ("muted", asks.c.text_muted, 4.5),
                    ("faint", asks.c.text_faint, 4.5),
                    ("danger", asks.c.danger.fg, 2.6),
                ] {
                    assert!(contrast(over(ink, back), back) >= least, "{name}, dark {dark}: {ink:?}");
                }
            }
            assert!(contrast(over(k.c.submit_fg, k.c.bg_accent), k.c.bg_accent) >= 2.9);
            let button = over(k.c.bg_button_neutral, k.c.bg_deep);
            assert!(contrast(k.c.text_base, button) >= 3.0, "dark {dark}");
        }
    }

    #[test]
    fn a_question_can_be_read_whatever_the_colors_around_it() {
        for colors in [
            r##"{"canvas":"#000000","card":"#ffffff"}"##,
            r##"{"canvas":"#ffffff","card":"#0a0a0a","text":"#ffffff"}"##,
            r##"{"sidebar":"#ffffff","card":"#777777","text":"#777777","textMuted":"#777777"}"##,
            r##"{"card":"#ffffff10","raised":"#ffffff","canvas":"#202020","text":"#ffffff00"}"##,
        ] {
            let t = theme(&format!("{{\"colors\":{colors}}}"));
            for dark in [true, false] {
                let c = solid(&with_theme(t3_kit(dark), &t, dark)).c;
                for back in [c.bg_deep, c.bg_base, c.layer_01, c.layer_02, c.layer_03] {
                    assert_eq!(back.a, 1.0);
                    assert!(contrast(over(c.text_base, back), back) >= 4.0, "{colors} {dark}: {back:?}");
                    assert!(contrast(over(c.text_muted, back), back) >= 4.5, "{colors} {dark}");
                    assert!(contrast(over(c.text_faint, back), back) >= 4.5, "{colors} {dark}");
                }
            }
        }
    }

    #[test]
    fn roles_type_and_corners_follow_the_theme() {
        let t = theme(
            r##"{"accent":"#d97706","colors":{"sidebar":"#112233","card":"accent/50"},
                "dark":{"colors":{"sidebar":"#223344"}},"radius":2,"font":"Georgia"}"##,
        );
        let own = t3_kit(true);
        let k = with_theme(own.clone(), &t, true);
        assert_eq!(k.c.bg_base, Color::srgb(0x223344), "the dark one wins");
        assert_eq!(with_theme(t3_kit(false), &t, false).c.bg_base, Color::srgb(0x112233));
        assert_eq!(k.c.layer_01, Color::srgb(0xd97706).alpha(0.5));
        assert_eq!(k.radius.md, 2.0);
        assert!(k.radius.lg < 4.0);
        assert_ne!(k.ty.ui.family, own.ty.ui.family);
        assert_eq!(k.ty.mono.family, own.ty.mono.family, "code keeps its font");
    }
}
