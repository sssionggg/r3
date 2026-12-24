#![forbid(unsafe_code)]

//! Settings › Customize › Theme: r3's own theme, the ones the user had an agent make, and whether
//! r3 is light or dark.

use rune::{Cursor, El, col, el, icon, row, text};
use rune_kit::{ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Placement};

use super::kit::{is_dark, with_theme};
use crate::app::AppState;
use crate::custom::theme::{OWN_NAME, Theme};
use crate::ui::dialogs::settings::{settings_card, settings_row, settings_section};
use crate::ui::theme::{
    ICON_CHECK, ICON_PLUS, ICON_TRASH, TabStop as _, icon_tooltip, segmented, small_button,
    small_prose, t3_kit,
};

const PER_ROW: usize = 3;
const PICTURE_H: f32 = 64.0;
const CARD_PAD: f32 = 8.0;

/// What a theme makes of r3, very small.
fn picture_of(theme: &Theme, dark: bool) -> El {
    let k = with_theme(t3_kit(dark), theme, dark);
    let c = &k.c;
    let line = |w: f32, color| el().w(w).h(4.0).radius(2.0).fill(color);
    row()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .fill(c.bg_deep)
        .child(
            col()
                .w(26.0)
                .h_full()
                .shrink_by(0.0)
                .px(6.0)
                .py(9.0)
                .gap(5.0)
                .fill(c.bg_base)
                .child(line(14.0, c.text_faint))
                .child(line(10.0, c.text_faint))
                .child(line(12.0, c.text_faint)),
        )
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .h_full()
                .px(8.0)
                .py(7.0)
                .gap(5.0)
                .child(text("Aa").font(k.ty.ui_medium).color(c.text_strong))
                .child(line(44.0, c.text_muted))
                .child(
                    el().w(24.0).h(9.0).radius(k.radius.md.min(4.5)).fill(c.bg_accent),
                ),
        )
}

fn picture(theme: &Theme, dark: Option<bool>, k: &Kit) -> El {
    // Both sides of what follows the system.
    let sides = match dark {
        Some(dark) => vec![dark],
        None => vec![false, true],
    };
    row()
        .w_full()
        .h(PICTURE_H)
        .radius(7.0)
        .border(1.0, k.c.border_weak)
        .clip_rounded(7.0)
        .children(sides.into_iter().map(|dark| picture_of(theme, dark)))
}

fn card(key: String, label: String, k: &Kit) -> El {
    let c = &k.c;
    col()
        .key(key)
        .role("button")
        .label(label)
        .w(0.0)
        .grow(1.0)
        .min_w(0.0)
        .padding(CARD_PAD)
        .gap(6.0)
        .radius(10.0)
        .cursor(Cursor::Pointer)
        .fill(c.layer_01)
        .hover_fill(c.layer_02)
        .border(1.0, c.border_weak)
        .tab_stop(k)
}

fn theme_card(s: &AppState, name: Option<&str>, theme: &Theme, k: &Kit) -> El {
    let c = &k.c;
    // With customizations off, r3 shows its own, whatever is in use otherwise.
    let current = s.custom.doc.spec.theme.as_deref().filter(|_| !s.custom.off);
    let selected = current == name;
    let dark = match theme.only() {
        Some(_) => Some(is_dark(theme, true)),
        None => s.theme_override,
    };
    let shown = name.unwrap_or(OWN_NAME);
    let key = name.map_or("settings-theme-own".to_owned(), |name| format!("settings-theme/{name}"));
    let picked = name.map(str::to_owned);
    let state = if selected { ", in use" } else { "" };
    let mut line = row().w_full().h(22.0).gap(6.0).center_y().child(
        text(shown.to_owned())
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .font(if selected { k.ty.small_medium } else { k.ty.small })
            .color(if selected { c.text_strong } else { c.text_base })
            .truncate(),
    );
    if selected {
        line = line.child(icon(&ICON_CHECK, 12.0).color(c.icon_accent).shrink_by(0.0));
    }
    if let Some(name) = name {
        let deleted = name.to_owned();
        line = line.child(icon_tooltip(
            IconButton::new(&ICON_TRASH)
                .label(format!("Delete {name}"))
                .control_size(ControlSize::Small)
                .variant(IconButtonVariant::GhostMuted)
                .on_press(move |s: &mut AppState| s.delete_theme(&deleted))
                .build(k),
            format!("settings-theme-delete/{name}"),
            "Delete this theme",
            None,
            Placement::Top,
        ));
    }
    let mut card = card(key, format!("{shown} theme{state}"), k)
        .on_press(move |s: &mut AppState| s.pick_theme(picked.as_deref()))
        .child(picture(theme, dark, k))
        .child(line);
    if selected {
        card = card.border(1.5, c.bg_accent);
    } else if s.custom.off && name.is_some() {
        card = card.opacity(0.6);
    }
    card
}

fn new_card(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let about = match s.why_no_agent() {
        None => "Tell an agent how it looks",
        Some(_) if s.connection.is_live() => "This session is read-only",
        Some(_) => "Needs a server connection",
    };
    card("settings-theme-new".to_owned(), "New theme".to_owned(), k)
        .on_press(|s: &mut AppState| s.ask_for_theme("A new theme: "))
        .child(
            col()
                .w_full()
                .h(PICTURE_H)
                .px(8.0)
                .gap(7.0)
                .radius(7.0)
                .center()
                .fill(c.bg_deep)
                .border(1.0, c.border_weak)
                .child(icon(&ICON_PLUS, 16.0).color(c.icon_muted))
                .child(text(about).font(k.ty.small).color(c.text_muted).truncate()),
        )
        .child(
            row().w_full().h(22.0).gap(6.0).center_y().child(
                text("New theme").font(k.ty.small_medium).color(c.text_base).shrink_by(0.0),
            ),
        )
}

/// A line under the cards about something that just happened or is in the way, with a button.
fn note(key: &'static str, words: String, button: El, k: &Kit) -> El {
    row()
        .key(key)
        .w_full()
        .px(12.0)
        .py(7.0)
        .gap(10.0)
        .center_y()
        .radius(10.0)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_weak)
        .child(
            text(words)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .font(small_prose(k))
                .color(k.c.text_base)
                .wrap(),
        )
        .child(button.shrink_by(0.0))
}

/// Whether r3 is light or dark, as far as the theme leaves that open.
fn side_row(s: &AppState, k: &Kit) -> El {
    let spec = &s.custom.look.spec;
    let row = match (spec.current_theme().only(), &spec.theme) {
        (Some(only), Some(name)) => {
            let words = format!("“{name}” is always {}.", only.name());
            let (label, ask): (_, fn(&mut AppState)) = if only.is_dark() {
                ("Add a light side", |s| s.ask_for_theme("Give the theme I use a light side"))
            } else {
                ("Add a dark side", |s| s.ask_for_theme("Give the theme I use a dark side"))
            };
            settings_row(
                "Light or dark",
                &words,
                small_button("settings-theme-side", label, ButtonVariant::Outline)
                    .on_press(ask)
                    .build(k),
                k,
            )
        }
        _ => settings_row(
            "Light or dark",
            "Follow Mac switches together with your Mac.",
            segmented(
                "settings-theme-mode",
                &[
                    ("settings-theme-follow", "Follow Mac", None),
                    ("settings-theme-light", "Light", Some(false)),
                    ("settings-theme-dark", "Dark", Some(true)),
                ],
                s.theme_override,
                |s, dark, _| s.set_theme_override(dark),
                k,
            ),
            k,
        ),
    };
    settings_card(vec![row], k)
}

pub fn theme_settings(s: &AppState, k: &Kit) -> El {
    let themes = &s.custom.doc.spec.themes;
    let own = Theme::default();
    let mut cards = vec![theme_card(s, None, &own, k)];
    cards.extend(themes.iter().map(|(name, theme)| theme_card(s, Some(name), theme, k)));
    cards.push(new_card(s, k));
    let gaps = cards.len().next_multiple_of(PER_ROW) - cards.len();
    // As wide as a card, with its padding.
    cards.extend((0..gaps).map(|_| el().w(0.0).grow(1.0).px(CARD_PAD)));

    let mut rows = Vec::new();
    let mut cards = cards.into_iter();
    loop {
        let some: Vec<El> = cards.by_ref().take(PER_ROW).collect();
        if some.is_empty() {
            break;
        }
        rows.push(row().w_full().gap(10.0).children(some));
    }
    let deleted = s.just_deleted_theme().map(|name| {
        note(
            "settings-theme-deleted",
            format!("Deleted “{name}”."),
            small_button("settings-theme-undo", "Undo", ButtonVariant::Outline)
                .on_press(AppState::undo_ui_change)
                .build(k),
            k,
        )
    });
    let off = (s.custom.off && !themes.is_empty()).then(|| {
        note(
            "settings-theme-off",
            "Your customizations are off, so r3 shows its own theme.".to_owned(),
            small_button("settings-theme-turn-on", "Turn on", ButtonVariant::Outline)
                .on_press(|s: &mut AppState| s.set_customizations_off(false))
                .build(k),
            k,
        )
    });
    let body = col()
        .w_full()
        .gap(10.0)
        .children(rows)
        .children(deleted)
        .children(off)
        .child(side_row(s, k));
    settings_section("Theme", Some("r3’s own, and the ones you had an agent make."), None, body, k)
}
