#![forbid(unsafe_code)]

//! Settings › Customize: how r3 looks, asking for a change, everything that is in use, and the way
//! back.

use rune::{Cursor, El, TextEdit, Tx, col, el, icon, row, text};
use rune_kit::{ButtonVariant, Kit, TextArea};

use crate::app::AppState;
use crate::custom::shortcut;
use crate::custom::spec::{Anchor, Layout, Len, Panel, Place, RailSide, Rule, Slot};
use crate::custom::theme::Theme;
use crate::protocol::format_relative_time_at;
use crate::ui::dialogs::settings::{empty_row, settings_card, settings_row, settings_section};
use crate::ui::theme::{
    ICON_ALERT_TRIANGLE, TabStop as _, count_label, key_cap, segmented, small_button, small_prose,
    toggle,
};

/// Things to ask for, to show what is possible.
const IDEAS: [(&str, &str); 4] = [
    ("Warm paper", "A warm paper theme: cream background, dark brown text, a rust accent, softer corners"),
    ("Status bar", "A status bar at the bottom with the time, how many threads are working, and how many need me"),
    ("Focus", "A calm focus mode: hide the icon rail and the toolbar’s Diff and Files buttons, and widen the chat"),
    ("Standup page", "A page of its own called Standup that lists my open pull requests and the threads that need me"),
];

fn ask_section(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let empty = s.custom.ask.text.trim().is_empty();
    let field = TextArea::new(&s.custom.ask)
        .width(None)
        .plain()
        .placeholder("Make the sidebar narrower and quieter, and add a clock to the toolbar")
        .label("What to change")
        .on_edit(|s: &mut AppState| &mut s.custom.ask)
        .on_submit(|s: &mut AppState, tx: &mut Tx| {
            s.ask_for_ui_change();
            s.apply_pending_layout_effects(tx);
        })
        .auto_grow(2, 6)
        .build(k)
        .key("custom-ask-input")
        .w_full();
    let ideas = row().w_full().gap(6.0).flex_wrap().children(IDEAS.iter().map(|(name, request)| {
        row()
            .key(format!("custom-idea/{name}"))
            .role("button")
            .label(format!("Suggest: {name}"))
            .h(24.0)
            .px(9.0)
            .radius(12.0)
            .center_y()
            .cursor(Cursor::Pointer)
            .border(1.0, c.border_weak)
            .hover_fill(c.layer_02)
            .tab_stop(k)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.custom.ask = TextEdit::new(*request);
                s.custom.ask.focused = true;
                tx.focus("custom-ask-input", false);
            })
            .child(text(*name).font(k.ty.small).color(c.text_muted))
    }));
    let card = col()
        .w_full()
        .px(12.0)
        .py(12.0)
        .gap(10.0)
        .radius(10.0)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .child(field)
        .child(
            row()
                .w_full()
                .gap(10.0)
                .items_end()
                .child(ideas.grow(1.0).shrink().min_w(0.0))
                .child(
                    small_button("custom-ask-send", "Ask an agent", ButtonVariant::Contrast)
                        .disabled(empty)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            s.ask_for_ui_change();
                            s.apply_pending_layout_effects(tx);
                        })
                        .build(k),
                ),
        );
    settings_section(
        "Change r3",
        Some(
            "Say what you want and an agent changes this window while you watch. A message that \
             starts with /ui does the same in any thread.",
        ),
        None,
        card,
        k,
    )
}

fn text_section(s: &AppState, k: &Kit) -> El {
    let chat = settings_row(
        "Chat text",
        "Compact uses smaller text and less space, so more of a conversation fits.",
        segmented(
            "settings-chat-text",
            &[
                ("settings-chat-text-comfortable", "Comfortable", false),
                ("settings-chat-text-compact", "Compact", true),
            ],
            s.persisted.compact_chat,
            |s, compact, _| s.set_compact_chat(compact),
            k,
        ),
        k,
    );
    settings_section("Text", None, None, settings_card(vec![chat], k), k)
}

fn theme_words(t: &Theme) -> String {
    let mut out = vec![t.only().map_or("light and dark", |only| only.name()).to_owned()];
    let seeds = [("canvas", &t.canvas), ("text", &t.text), ("accent", &t.accent)];
    out.extend(seeds.iter().filter_map(|(name, p)| {
        p.as_ref().map(|p| format!("{name} {}", String::from(p.clone())))
    }));
    let single = t.colors.len() + t.dark.colors.len() + t.light.colors.len();
    if single > 0 {
        out.push(count_label(single, "single color", "single colors"));
    }
    out.extend(t.font.iter().chain(&t.mono_font).cloned());
    out.extend(t.radius.map(|n| format!("corners {n}")));
    sentence(out.join(", "))
}

fn sentence(words: String) -> String {
    let mut chars = words.chars();
    chars.next().map_or(String::new(), |first| first.to_uppercase().chain(chars).collect())
}

fn layout_words(l: &Layout) -> String {
    let mut out = Vec::new();
    match l.chat_width {
        Some(Len::Full) => out.push("Chat as wide as the window".to_owned()),
        Some(Len::Points(w)) => out.push(format!("Chat {w} wide")),
        None => {}
    }
    out.extend(l.sidebar_width.map(|w| format!("thread list {w} wide")));
    out.extend(l.right_panel_width.map(|w| format!("right panel {w} wide")));
    match l.rail {
        Some(RailSide::Hidden) => out.push("no icon rail".to_owned()),
        Some(RailSide::Right) => out.push("icon rail on the right".to_owned()),
        Some(RailSide::Left) | None => {}
    }
    out.extend(l.text_scale.map(|n| format!("text at {:.0}%", n * 100.0)));
    out.extend(l.zoom.map(|n| format!("everything at {:.0}%", n * 100.0)));
    sentence(out.join(", "))
}

fn rule_words(rule: &Rule) -> String {
    let t = &rule.target;
    let mut what = match (&t.key, &t.text, &t.role) {
        (Some(key), ..) => key.clone(),
        (_, Some(words), _) => format!("“{words}”"),
        (_, _, Some(role)) => role.clone(),
        _ => String::new(),
    };
    if let Some(within) = &t.within {
        what.push_str(&format!(" in {within}"));
    }
    let set: Vec<String> = serde_json::to_value(&rule.set)
        .ok()
        .and_then(|v| v.as_object().map(|map| map.keys().cloned().collect()))
        .unwrap_or_default();
    let mut does = match set.as_slice() {
        [only] if only == "hide" => vec!["hidden".to_owned()],
        fields => fields.to_vec(),
    };
    if rule.place.is_some() {
        does.push("moved".to_owned());
    }
    format!("{what}: {}", does.join(", "))
}

fn panel_words(panel: &Panel) -> String {
    match &panel.place {
        Place::Slot(slot) => {
            let what = Slot::ALL.iter().find(|(_, s, _)| s == slot).map_or("", |(.., what)| *what);
            sentence(what.split(" (").next().unwrap_or(what).to_owned())
        }
        Place::At(Anchor::Before(key)) => format!("Before {key}"),
        Place::At(Anchor::After(key)) => format!("After {key}"),
        Place::At(Anchor::First(key)) => format!("First in {key}"),
        Place::At(Anchor::Last(key)) => format!("Last in {key}"),
        Place::Replace(key) => format!("In place of {key}"),
    }
}

fn in_use(s: &AppState, k: &Kit) -> El {
    let doc = &s.custom.doc;
    let spec = &doc.spec;
    let mut rows = Vec::new();
    let remove = |key: String, name: String, edit: fn(&mut crate::custom::spec::UiDoc, &str), id: String| {
        small_button(key, "Remove", ButtonVariant::Ghost)
            .on_press(move |s: &mut AppState| {
                s.edit_ui_doc(&format!("Remove {name}"), |doc| edit(doc, &id));
            })
            .build(k)
    };
    if let Some(name) = &spec.theme {
        rows.push(settings_row(
            name,
            &format!("Theme. {}", theme_words(spec.current_theme())),
            small_button("custom-use-own-theme", "Use r3’s own", ButtonVariant::Ghost)
                .on_press(|s: &mut AppState| s.use_theme(None))
                .build(k),
            k,
        ));
    }
    if spec.layout != Layout::default() {
        rows.push(settings_row(
            "Layout",
            &layout_words(&spec.layout),
            remove(
                "custom-remove-layout".to_owned(),
                "the layout".to_owned(),
                |doc, _| doc.spec.layout = Layout::default(),
                String::new(),
            ),
            k,
        ));
    }
    for (id, panel) in &spec.panels {
        let trouble = s.custom.panels.get(id).and_then(|live| live.trouble());
        let title = panel.title(id).to_owned();
        let mut control = row().gap(4.0).center_y().shrink_by(0.0);
        if let Some(why) = trouble.clone() {
            let panel_id = id.clone();
            control = control.child(
                small_button(format!("custom-fix/{id}"), "Ask an agent to fix it", ButtonVariant::Outline)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.ask_to_fix_panel(&panel_id, &why);
                        s.apply_pending_layout_effects(tx);
                    })
                    .build(k),
            );
        } else if panel.place == Place::Slot(Slot::Page) && !s.custom.off {
            let panel_id = id.clone();
            control = control.child(
                small_button(format!("custom-open/{id}"), "Open", ButtonVariant::Ghost)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.close_modals();
                        s.open_panel_page(&panel_id);
                        s.apply_pending_layout_effects(tx);
                    })
                    .build(k),
            );
        }
        control = control.child(remove(
            format!("custom-remove-panel/{id}"),
            format!("the panel “{title}”"),
            |doc, id| _ = doc.spec.panels.remove(id),
            id.clone(),
        ));
        let about = match &trouble {
            Some(why) => format!("Has a problem: {why}"),
            None => format!("Panel. {}", panel_words(panel)),
        };
        rows.push(settings_row(&title, &about, control, k));
    }
    let unmet = s.custom.look.unmet();
    for (id, rule) in &spec.rules {
        let mut about = rule_words(rule);
        if !s.custom.off && unmet.contains(&id.as_str()) {
            about.push_str(". Nothing seen so far matches it.");
        }
        rows.push(settings_row(
            id,
            &about,
            remove(
                format!("custom-remove-rule/{id}"),
                format!("the rule “{id}”"),
                |doc, id| _ = doc.spec.rules.remove(id),
                id.clone(),
            ),
            k,
        ));
    }
    for (keys, command) in &spec.shortcuts {
        let label = shortcut::parse(keys).map_or_else(|_| keys.clone(), |s| s.label());
        rows.push(settings_row(
            &label,
            &format!("Shortcut. Runs {command}"),
            remove(
                format!("custom-remove-shortcut/{keys}"),
                format!("the shortcut {label}"),
                |doc, keys| _ = doc.spec.shortcuts.remove(keys),
                keys.clone(),
            ),
            k,
        ));
    }
    let action = (!rows.is_empty()).then(|| {
        small_button("custom-reset", "Remove all", ButtonVariant::Ghost)
            .on_press(AppState::reset_ui)
            .build(k)
    });
    if rows.is_empty() {
        rows.push(empty_row("Nothing yet. r3 looks as it ships.", k));
    }
    settings_section("In use", None, action, settings_card(rows, k), k)
}

fn history(s: &AppState, k: &Kit) -> Option<El> {
    const SHOWN: usize = 12;
    let entries = &s.custom.history;
    if entries.is_empty() {
        return None;
    }
    let now = crate::protocol::epoch_secs_now();
    let latest = entries.last().map(|e| e.id);
    let rows = entries
        .iter()
        .rev()
        .take(SHOWN)
        .map(|entry| {
            let id = entry.id;
            let when = crate::protocol::iso8601_utc_from_epoch_secs(entry.at);
            settings_row(
                &entry.name,
                &format_relative_time_at(&when, now),
                small_button(
                    format!("custom-restore/{id}"),
                    if latest == Some(id) { "Undo" } else { "Go back to before this" },
                    ButtonVariant::Ghost,
                )
                .on_press(move |s: &mut AppState| s.restore_before(id))
                .build(k),
                k,
            )
        })
        .collect();
    Some(settings_section("History", None, None, settings_card(rows, k), k))
}

pub fn customize_settings(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let custom = &s.custom;
    let mut page = col().key("custom-settings").w_full().gap(24.0);
    if !custom.disk_errors.is_empty() {
        page = page.child(
            row()
                .key("custom-disk-errors")
                .w_full()
                .px(12.0)
                .py(12.0)
                .gap(10.0)
                .items_start()
                .radius(10.0)
                .fill(c.warning.fg.alpha(0.1))
                .border(1.0, c.warning.fg.alpha(0.4))
                .child(icon(&ICON_ALERT_TRIANGLE, 14.0).color(c.warning.fg).shrink_by(0.0))
                .child(
                    col()
                        .min_w(0.0)
                        .shrink()
                        .gap(4.0)
                        .child(
                            text("The files were edited, but the edit can’t be used")
                                .font(k.ty.ui_medium)
                                .color(c.text_base)
                                .wrap(),
                        )
                        .child(
                            text(
                                "r3 still looks as it did before. The next change replaces the \
                                 edit and keeps a copy of it beside the file.",
                            )
                            .font(small_prose(k))
                            .color(c.text_muted)
                            .wrap(),
                        )
                        .children(custom.disk_errors.iter().take(5).map(|why| {
                            text(why.clone())
                                .font(small_prose(k))
                                .color(c.text_muted)
                                .selectable(true)
                                .wrap_anywhere()
                        })),
                ),
        );
    }
    page = page
        .child(ask_section(s, k))
        .child(super::themes::theme_settings(s, k))
        .child(text_section(s, k));
    // With nothing to turn off, the switch would only raise questions. It comes and goes as themes
    // are picked, so it stays below them.
    if custom.off || !custom.doc.is_plain() {
        page = page.child(settings_card(
            vec![settings_row(
                "Use my customizations",
                "Turn this off to see r3 as it ships. Nothing is lost.",
                row()
                    .gap(10.0)
                    .center_y()
                    .shrink_by(0.0)
                    .child(key_cap("⌥⇧⌘U", k))
                    .child(toggle(
                        "custom-toggle",
                        "Use my customizations",
                        !custom.off,
                        |s: &mut AppState| {
                            let off = !s.custom.off;
                            s.set_customizations_off(off);
                        },
                        k,
                    )),
                k,
            )],
            k,
        ));
    }
    page = page.child(in_use(s, k)).child(super::access::settings(s, k)).children(history(s, k));
    if let Some(root) = custom.store().map(|store| store.root().to_owned()) {
        let place = root.display().to_string();
        let (copied, opened) = (place.clone(), place.clone());
        page = page.child(settings_section(
            "Files",
            Some("r3 follows edits to these right away. `r3 ui check` tells what is wrong with one."),
            None,
            settings_card(
                vec![settings_row(
                    "ui.json and panels/",
                    &place,
                    row()
                        .gap(4.0)
                        .shrink_by(0.0)
                        .child(
                            small_button("custom-copy-path", "Copy path", ButtonVariant::Ghost)
                                .on_press(move |_: &mut AppState, tx: &mut Tx| tx.copy(copied.clone()))
                                .build(k),
                        )
                        .child(
                            small_button("custom-open-folder", "Open folder", ButtonVariant::Ghost)
                                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                    let shown = std::fs::create_dir_all(&root)
                                        .map_err(|why| why.to_string())
                                        .and_then(|()| {
                                            tx.open_path(&opened).map_err(|why| why.to_string())
                                        });
                                    if let Err(why) = shown {
                                        s.set_error_banner(format!("Couldn’t open the folder: {why}"));
                                    }
                                })
                                .build(k),
                        ),
                    k,
                )],
                k,
            ),
            k,
        ));
    }
    page.child(el().h(4.0))
}
