#![forbid(unsafe_code)]

//! A change to r3 in the timeline: what it does, whether it is in use, and the way back.

use rune::{Color, Cursor, El, Tx, col, el, icon, row, text};
use rune_kit::{ButtonVariant, Kit};
use serde_json::Value;

use crate::app::AppState;
use crate::custom::fences::Found;
use crate::custom::spec::{Change, Layout};
use crate::custom::theme::Theme;
use crate::custom::store::Fate;
use crate::ui::theme::{
    ICON_ALERT, ICON_CHECK, ICON_CHEVRON_DOWN, ICON_CHEVRON_RIGHT, ICON_POINTER, ICON_SHIELD,
    ICON_THEME, ICON_UNDO, TabStop as _, count_label, h_rule, loading_spinner,
    neutral_selection_fill, small_button, small_prose,
};

/// What a change touches, in a few words.
fn touches(change: &Change) -> Vec<String> {
    let entries = |name: &str| {
        change.patch.get(name).and_then(|v| v.as_object()).into_iter().flatten().collect::<Vec<_>>()
    };
    let mut out = Vec::new();
    if change.replace {
        out.push("Starts over".to_owned());
    }
    match change.patch.get("theme") {
        None => {}
        Some(Value::Null) => out.push("r3’s own theme".to_owned()),
        Some(theme) => out.push(match theme.get("name").unwrap_or(theme).as_str() {
            Some(name) => format!("Theme “{name}”"),
            None => "Theme".to_owned(),
        }),
    }
    if !entries("layout").is_empty() {
        out.push("Layout".to_owned());
    }
    let several = [
        ("themes", "saved theme", "saved themes"),
        ("rules", "rule", "rules"),
        ("panels", "panel", "panels"),
        ("shortcuts", "shortcut", "shortcuts"),
    ];
    for (name, one, many) in several {
        let all = entries(name);
        let gone = all.iter().filter(|(_, v)| v.is_null()).count();
        let kept = all.len() - gone;
        if kept > 0 {
            out.push(count_label(kept, one, many));
        }
        if gone > 0 {
            out.push(format!("Removes {}", count_label(gone, one, many)));
        }
    }
    if change.sources.keys().any(|id| !entries("panels").iter().any(|(name, _)| *name == id)) {
        out.push("Panel source".to_owned());
    }
    out
}

/// The colors a theme starts from, as dots.
fn swatches(change: &Change, k: &Kit) -> Vec<El> {
    let mut patch = change.patch.get("theme").cloned().unwrap_or_default();
    if let Some(fields) = patch.as_object_mut() {
        fields.remove("name");
    }
    let Ok(theme) = serde_json::from_value::<Theme>(patch) else { return Vec::new() };
    let canvases = [&theme.canvas, &theme.light.canvas, &theme.dark.canvas];
    let accent = [&theme.accent, &theme.light.accent, &theme.dark.accent].into_iter().flatten().next();
    canvases
        .into_iter()
        .chain([&theme.text])
        .flatten()
        .chain(accent)
        .map(|paint| {
            el().size(11.0, 11.0)
                .radius(5.5)
                .shrink_by(0.0)
                .fill(paint.resolve(k))
                .border(1.0, k.c.border_strong)
        })
        .collect()
}

/// Over the composer of a thread the user changed r3 from.
pub fn linked_banner(thread: &str, k: &Kit) -> El {
    let c = &k.c;
    let thread = thread.to_owned();
    let small = |key: &str, label: &str, color: Color| {
        row()
            .key(key.to_owned())
            .role("button")
            .label(label.to_owned())
            .px(6.0)
            .py(2.0)
            .radius(5.0)
            .shrink_by(0.0)
            .tab_stop(k)
            .cursor(Cursor::Pointer)
            .hover_fill(c.layer_02)
            .child(text(label.to_owned()).font(k.ty.small_medium).color(color))
    };
    row()
        .key("custom-linked-banner")
        .w_full()
        .px(12.0)
        .py(6.0)
        .gap(8.0)
        .radius(10.0)
        .center_y()
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .child(icon(&ICON_THEME, 12.0).color(c.icon_accent))
        .child(
            text("Start a message with /ui to change r3")
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .font(k.ty.small)
                .color(c.text_muted)
                .truncate(),
        )
        .child(
            small("custom-pick-start", "Point at something", c.text_base)
                .on_press(|s: &mut AppState| s.start_picking()),
        )
        .child(
            small("custom-unlink", "Done", c.text_faint)
                .on_press(move |s: &mut AppState| s.unlink_ui_thread(&thread)),
        )
}

/// Protected single-line live-preview & undo strip for `/ui` customizations inside Hub.
pub fn hub_ui_preview_bar(s: &AppState, k: &Kit) -> Option<El> {
    let has_custom = !s.custom.doc.is_plain();
    let typing_ui = s
        .master
        .input
        .text
        .trim_start()
        .strip_prefix("/ui")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace));
    let picking = s.custom.picking;
    if !has_custom && !typing_ui && !picking {
        return None;
    }

    let c = &k.c;
    let spec = &s.custom.doc.spec;
    let mut parts = Vec::new();
    if let Some(name) = &spec.theme {
        parts.push(format!("Theme “{name}”"));
    }
    if !spec.rules.is_empty() {
        parts.push(count_label(spec.rules.len(), "rule", "rules"));
    }
    if !spec.panels.is_empty() {
        parts.push(count_label(spec.panels.len(), "panel", "panels"));
    }
    if spec.layout != Layout::default() {
        parts.push("layout".to_owned());
    }
    let summary = if !parts.is_empty() {
        parts.join(" · ")
    } else if picking {
        "Click an element to copy its key".to_owned()
    } else {
        "Live UI customization".to_owned()
    };

    let selection = neutral_selection_fill(k);
    let segment = |key: &'static str, label: &'static str, active: bool, off: bool| {
        row()
            .key(key)
            .role("button")
            .label(label)
            .a11y_selected(active)
            .h(20.0)
            .px(7.0)
            .radius(5.0)
            .center_y()
            .shrink_by(0.0)
            .tab_stop(k)
            .cursor(Cursor::Pointer)
            .fill(if active { selection } else { Color::TRANSPARENT })
            .hover_fill(if active { selection } else { c.layer_02 })
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.set_customizations_off(off);
                s.apply_pending_layout_effects(tx);
            })
            .child(
                text(label)
                    .font(if active { k.ty.small_medium } else { k.ty.small })
                    .color(if active { c.text_strong } else { c.text_muted }),
            )
    };

    let compare = row()
        .key("ui-preview-compare")
        .padding(2.0)
        .gap(2.0)
        .radius(7.0)
        .center_y()
        .shrink_by(0.0)
        .fill(c.bg_base)
        .border(1.0, c.border_weak)
        .child(segment("ui-preview-before", "Before", s.custom.off, true))
        .child(segment("ui-preview-after", "After", !s.custom.off, false));

    let inspect = row()
        .key("ui-preview-inspect")
        .role("button")
        .label("Inspect keys")
        .a11y_selected(picking)
        .h(24.0)
        .px(7.0)
        .gap(4.0)
        .radius(6.0)
        .center_y()
        .shrink_by(0.0)
        .tab_stop(k)
        .cursor(Cursor::Pointer)
        .fill(if picking { selection } else { Color::TRANSPARENT })
        .hover_fill(if picking { selection } else { c.layer_02 })
        .on_press(|s: &mut AppState| {
            if s.custom.picking {
                s.custom.picking = false;
                s.custom.picked = None;
            } else {
                s.start_picking();
            }
        })
        .child(icon(&ICON_POINTER, 11.0).color(if picking { c.icon_accent } else { c.icon_muted }))
        .child(
            text("Inspect keys")
                .font(k.ty.small_medium)
                .color(if picking { c.text_strong } else { c.text_base }),
        );

    let undo = (!s.custom.history.is_empty()).then(|| {
        row()
            .key("ui-preview-undo")
            .role("button")
            .label("Undo")
            .h(24.0)
            .px(7.0)
            .gap(4.0)
            .radius(6.0)
            .center_y()
            .shrink_by(0.0)
            .tab_stop(k)
            .cursor(Cursor::Pointer)
            .hover_fill(c.layer_02)
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.undo_ui_change();
                s.apply_pending_layout_effects(tx);
            })
            .child(icon(&ICON_UNDO, 11.0).color(c.icon_muted))
            .child(text("Undo").font(k.ty.small_medium).color(c.text_base))
    });

    let lock_hint = row()
        .key("ui-preview-lock")
        .gap(4.0)
        .center_y()
        .min_w(0.0)
        .shrink()
        .child(icon(&ICON_SHIELD, 11.0).color(c.text_faint).shrink_by(0.0))
        .child(
            text("Approvals, secrets & merge locked")
                .font(k.ty.small)
                .color(c.text_faint)
                .min_w(0.0)
                .shrink()
                .truncate(),
        );

    Some(
        row()
            .key("ui-preview-bar")
            .label("UI customization preview")
            .w_full()
            .min_w(0.0)
            .px(10.0)
            .py(5.0)
            .gap(8.0)
            .radius(k.radius.md)
            .center_y()
            .shrink_by(0.0)
            .fill(c.layer_01)
            .border(1.0, c.border_weak)
            .child(
                row()
                    .key("ui-preview-label")
                    .gap(5.0)
                    .center_y()
                    .shrink_by(0.0)
                    .child(icon(&ICON_THEME, 12.0).color(c.icon_accent).shrink_by(0.0))
                    .child(text("/ui").font(k.ty.small_medium.mono()).color(c.text_accent)),
            )
            .child(
                text(summary)
                    .key("ui-preview-summary")
                    .font(k.ty.small)
                    .color(c.text_muted)
                    .grow(1.0)
                    .min_w(0.0)
                    .shrink()
                    .truncate(),
            )
            .child(compare)
            .child(inspect)
            .children(undo)
            .child(lock_hint),
    )
}

/// The card for `found`, the change `id` in a message of `thread`.
pub fn change_card(
    s: &AppState,
    thread: &str,
    id: &str,
    found: &Found,
    streaming: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let custom = &s.custom;
    let key = |part: &str| format!("ui-change/{id}/{part}");
    let fate = custom.threads.changes.get(id).copied();
    let writing = streaming && !found.closed;
    let latest = custom.history.last().is_some_and(|e| e.change.as_deref() == Some(id));
    let can_apply = found.closed && !streaming;

    let name = match &found.change {
        Ok(change) if !change.name.is_empty() => change.name.clone(),
        _ => "Change to r3".to_owned(),
    };
    let errors: Vec<String> = match (&found.change, custom.threads.failures.get(id)) {
        (_, Some(errors)) => errors.clone(),
        (Err(why), _) => vec![why.clone()],
        _ => Vec::new(),
    };
    let broken = fate == Some(Fate::Failed) || found.change.is_err();
    let (sign, status, color) = if writing {
        (None, "Writing the change…", c.text_muted)
    } else if broken {
        (Some(&ICON_ALERT), "Not applied", c.danger.fg)
    } else {
        match fate {
            Some(Fate::Applied) => (Some(&ICON_CHECK), "Applied", c.success.fg),
            Some(Fate::Undone) => (None, "Undone", c.text_muted),
            _ if !can_apply => (None, "Checking…", c.text_muted),
            _ => (None, "Not applied yet", c.text_muted),
        }
    };

    let mut actions = row().gap(6.0).center_y().shrink_by(0.0);
    if let Ok(change) = &found.change
        && can_apply
    {
        let apply = |label: &str, variant| {
            let (thread, id, change) = (thread.to_owned(), id.to_owned(), change.clone());
            small_button(key("apply"), label, variant)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.apply_ui_change(&thread, &id, &change);
                    s.apply_pending_layout_effects(tx);
                })
                .build(k)
        };
        match fate {
            Some(Fate::Applied) if latest => {
                actions = actions.child(
                    small_button(key("undo"), "Undo", ButtonVariant::Outline)
                        .on_press(AppState::undo_ui_change)
                        .build(k),
                );
            }
            Some(Fate::Applied) => {
                let entry =
                    custom.history.iter().find(|e| e.change.as_deref() == Some(id)).map(|e| e.id);
                actions = actions.children(entry.map(|entry| {
                    small_button(key("back"), "Go back to before this", ButtonVariant::Ghost)
                        .on_press(move |s: &mut AppState| s.restore_before(entry))
                        .build(k)
                }));
            }
            Some(Fate::Undone) => {
                actions = actions.child(apply("Apply again", ButtonVariant::Outline));
            }
            Some(Fate::Failed) => {
                actions = actions.child(apply("Try again", ButtonVariant::Ghost));
            }
            Some(Fate::Seen) | None => {
                actions = actions.child(apply("Apply", ButtonVariant::Contrast));
            }
        }
    }
    if broken && !streaming && s.can("orchestration:operate") {
        let (thread, name, errors) = (thread.to_owned(), name.clone(), errors.clone());
        actions = actions.child(
            small_button(key("fix"), "Ask the agent to fix it", ButtonVariant::Outline)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.ask_to_fix(&thread, &name, &errors);
                    s.apply_pending_layout_effects(tx);
                })
                .build(k),
        );
    }

    let opened = custom.opened.contains(id);
    let toggle_id = id.to_owned();
    let has_source = !writing && found.change.is_ok();
    let mut title = row()
        .key(key("title"))
        .gap(8.0)
        .center_y()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .child(
            row()
                .size(26.0, 26.0)
                .radius(7.0)
                .center()
                .shrink_by(0.0)
                .fill(c.bg_accent.alpha(0.14))
                .child(if writing {
                    loading_spinner(13.0, c.text_accent)
                } else {
                    icon(&ICON_THEME, 14.0).color(c.icon_accent)
                }),
        )
        .child(
            col()
                .min_w(0.0)
                .shrink()
                .gap(1.0)
                .child(text(name).font(k.ty.ui_medium).color(c.text_strong).truncate())
                .child(
                    row()
                        .gap(5.0)
                        .center_y()
                        .min_w(0.0)
                        .children(sign.map(|sign| icon(sign, 11.0).color(color).shrink_by(0.0)))
                        .child(text(status).font(k.ty.small).color(color).shrink_by(0.0))
                        .children(found.change.as_ref().ok().filter(|_| !writing).map(|change| {
                            let what = touches(change);
                            text(format!("· {}", what.join(", ")))
                                .font(k.ty.small)
                                .color(c.text_faint)
                                .min_w(0.0)
                                .shrink()
                                .truncate()
                        }))
                        .children(found.change.iter().flat_map(|change| swatches(change, k))),
                ),
        );
    if has_source {
        title = title
            .child(
                icon(if opened { &ICON_CHEVRON_DOWN } else { &ICON_CHEVRON_RIGHT }, 12.0)
                    .color(c.text_faint)
                    .shrink_by(0.0),
            )
            .role("button")
            .label(if opened { "Hide the change" } else { "Show the change" })
            .cursor(Cursor::Pointer)
            .tab_stop(k)
            .on_press(move |s: &mut AppState| {
                if !s.custom.opened.remove(&toggle_id) {
                    s.custom.opened.insert(toggle_id.clone());
                }
            });
    }

    let mut card = col()
        .key(format!("ui-change/{id}"))
        .w_full()
        .min_w(0.0)
        .radius(10.0)
        .fill(c.layer_01)
        .border(1.0, if broken { c.danger.fg.alpha(0.4) } else { c.border_weak })
        .clip_rounded(10.0)
        .child(
            row()
                .key(key("head"))
                .w_full()
                .px(10.0)
                .py(9.0)
                .gap(12.0)
                .center_y()
                .child(title)
                .child(actions),
        );
    if !errors.is_empty() {
        let shown = errors.iter().take(6).map(|why| {
            if let Some((head, detail)) = why.split_once('\n') {
                col()
                    .w_full()
                    .min_w(0.0)
                    .gap(4.0)
                    .child(
                        text(head.to_owned())
                            .font(small_prose(k))
                            .color(c.text_base)
                            .selectable(true)
                            .wrap_anywhere(),
                    )
                    .child(
                        text(detail.to_owned())
                            .font(k.ty.small.mono())
                            .color(c.text_muted)
                            .selectable(true)
                            .wrap_anywhere(),
                    )
            } else {
                text(why.clone())
                    .font(small_prose(k))
                    .color(c.text_base)
                    .selectable(true)
                    .wrap_anywhere()
            }
        });
        let rest = errors.len().saturating_sub(6);
        card = card.child(line(key("errors-line"), k)).child(
            col()
                .key(key("errors"))
                .w_full()
                .px(12.0)
                .py(9.0)
                .gap(5.0)
                .children(shown)
                .children((rest > 0).then(|| {
                    text(format!("and {rest} more")).font(k.ty.small).color(c.text_muted)
                })),
        );
    }
    if latest && fate == Some(Fate::Applied) && !custom.off {
        let unmet = custom.look.unmet();
        let own: Vec<&str> = found
            .change
            .iter()
            .filter_map(|change| change.patch.get("rules")?.as_object())
            .flat_map(|rules| unmet.iter().copied().filter(|id| rules.contains_key(*id)))
            .collect();
        if !own.is_empty() {
            card = card.child(line(key("unmet-line"), k)).child(
                text(format!("Nothing on this page matches {}.", own.join(", ")))
                    .key(key("unmet"))
                    .px(12.0)
                    .py(8.0)
                    .font(small_prose(k))
                    .color(c.text_muted)
                    .wrap(),
            );
        }
    }
    if opened && let Ok(change) = &found.change {
        card = card.child(line(key("source-line"), k)).child(source(change, key("source"), k));
    }
    card
}

fn line(key: String, k: &Kit) -> El {
    h_rule(k).key(key).fill(k.c.border_weak.alpha(0.65))
}

/// The change as the agent wrote it.
fn source(change: &Change, key: String, k: &Kit) -> El {
    let c = &k.c;
    let mut parts = Vec::new();
    if !change.patch.is_empty() {
        parts.push(("r3-ui".to_owned(), serde_json::to_string_pretty(&change.patch).unwrap_or_default()));
    }
    for (id, source) in &change.sources {
        parts.push((format!("panels/{id}.js"), source.trim_end().to_owned()));
    }
    col()
        .key(key)
        .w_full()
        .max_h(360.0)
        .px(12.0)
        .py(10.0)
        .gap(10.0)
        .fill(Color::TRANSPARENT)
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .children(parts.into_iter().map(|(name, words)| {
            col()
                .key(name.clone())
                .w_full()
                .gap(4.0)
                .child(text(name).font(k.ty.small_medium).color(c.text_faint))
                .child(
                    text(words)
                        .font(k.ty.small.mono())
                        .color(c.text_base)
                        .selectable(true)
                        .wrap_anywhere(),
                )
        }))
}
