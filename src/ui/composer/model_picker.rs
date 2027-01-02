#![forbid(unsafe_code)]


use rune::{
    Color, Cursor, El, Key, PointerButton, PointerEvent, ScrollSpec, Tx, col, el, icon, row, text,
};
use rune_kit::{
    ControlSize, IconButton, IconButtonVariant, Kit, Placement, TextInput,
};

use crate::app::{AppState, RefreshTarget};
use crate::protocol::{
    ModelSelection, ProviderOptionDescriptor, ServerProvider, ServerProviderModel, ThreadShell,
};
use crate::ui::theme::{
    ICON_ALERT, ICON_CHECK, ICON_CHEVRON_DOWN, ICON_CHEVRON_RIGHT, ICON_CHEVRON_UP, ICON_CLOSE,
    CONTROL_H_TOOLBAR, ICON_PLUS, ICON_SEARCH, ICON_SHIELD, ICON_ZAP, SCROLL_FADE, TabStop,
    elevate_floating, h_hairline, icon_tile, icon_tooltip, is_dark, menu_option_row, meta_font,
    meta_medium_font, neutral_selection_fill, num, pill_segment, pill_track, provider_badge_mark,
    refresh_icon_button, selection_fill, small_prose, v_hairline,
};

pub(super) fn is_speed_descriptor(desc: &ProviderOptionDescriptor) -> bool {
    matches!(desc.id.as_str(), "fastMode" | "serviceTier" | "ultracode")
}

pub(super) fn is_reasoning_descriptor(desc: &ProviderOptionDescriptor) -> bool {
    desc.role.as_deref() == Some("reasoning")
        || matches!(
            desc.id.as_str(),
            "reasoningEffort" | "effort" | "thinkingLevel" | "thought_level" | "thinking" | "reasoning"
        )
        || crate::app::contains_ignore_ascii_case(&desc.label, "effort")
        || crate::app::contains_ignore_ascii_case(&desc.label, "reasoning")
        || crate::app::contains_ignore_ascii_case(&desc.label, "thinking")
}

pub(super) fn current_select_choice<'a>(
    desc: &'a ProviderOptionDescriptor,
    active: Option<&'a ThreadShell>,
) -> (&'a str, &'a str) {
    let cur_id = active
        .and_then(|t| t.model_selection.option_str(&desc.id))
        .or_else(|| desc.current_value.as_ref().and_then(|v| v.as_str()))
        .or_else(|| {
            desc.options
                .iter()
                .find(|o| o.is_default == Some(true))
                .map(|o| o.id.as_str())
        })
        .unwrap_or("");
    let cur_label = desc
        .options
        .iter()
        .find(|o| o.id == cur_id)
        .map(|o| o.label.as_str())
        .unwrap_or(desc.label.as_str());
    (cur_id, cur_label)
}

pub(super) fn current_bool_value(desc: &ProviderOptionDescriptor, active: Option<&ThreadShell>) -> bool {
    let default_val = desc
        .current_value
        .as_ref()
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    active
        .and_then(|t| t.model_selection.option_bool(&desc.id))
        .unwrap_or(default_val)
}

/// Height of the top strip of each column, so the rules under them meet in one line.
const HEADER_H: f32 = 42.0;

/// Height of a row in each column, so the columns' rows line up with each other.
const ROW_H: f32 = 30.0;

/// The gap between rows, and the padding above and below them.
const ROW_GAP: f32 = 2.0;
const LIST_PAD: f32 = 6.0;

/// How tall the columns get. Between the two they are as tall as the longest list in them.
const BODY_H: std::ops::RangeInclusive<f32> = 160.0..=300.0;

/// The height of the columns with `rows` in the longest of them, and `extra` above those.
fn body_height(rows: usize, extra: f32) -> f32 {
    let rows = rows as f32 * (ROW_H + ROW_GAP) - ROW_GAP + 2.0 * LIST_PAD;
    (HEADER_H + 1.0 + rows + extra).clamp(*BODY_H.start(), *BODY_H.end())
}

/// A column's top strip and the rule under it.
fn column_header(content: El, k: &Kit) -> [El; 2] {
    [
        content.w_full().h(HEADER_H).shrink_by(0.0).center_y(),
        h_hairline(k).shrink_by(0.0),
    ]
}

/// The scrolling part of a column, below its header.
fn column_list(key: String) -> El {
    col()
        .key(key)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(6.0)
        .py(LIST_PAD)
        .gap(ROW_GAP)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(SCROLL_FADE)
}

/// Right column of Electron's unified Model Picker (`ComposerEffortColumn`):
/// lists reasoning effort radio rows + any extra non-speed model options.
pub(super) fn render_effort_column(
    target_tid: Option<&str>,
    option_descriptors: &[ProviderOptionDescriptor],
    active: Option<&ThreadShell>,
    compact: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let kp = if target_tid.is_some() { "sc-" } else { "" };
    let column_descs: Vec<&ProviderOptionDescriptor> = option_descriptors
        .iter()
        .filter(|d| !is_speed_descriptor(d))
        .collect();

    let title = |label: &str| {
        text(label.to_owned())
            .shrink()
            .font(meta_medium_font(k))
            .color(c.text_muted)
            .truncate()
    };
    // The first group's name heads the column; later groups are named in the list.
    let heading = column_descs.first().map_or("Reasoning", |desc| desc.label.as_str());
    let column = col()
        .key(format!("{kp}model-picker-effort-column"))
        .w(if compact { 112.0 } else { 156.0 })
        .shrink_by(0.0)
        .h_full()
        .children(column_header(row().px(14.0).child(title(heading)), k));
    let mut col_el = column_list(format!("{kp}model-picker-effort-list"));

    if column_descs.is_empty() {
        return column.child(
            col_el.child(
                text("Default for this model")
                    .px(8.0)
                    .py(6.0)
                    .font(small_prose(k))
                    .color(c.text_muted)
                    .wrap(),
            ),
        );
    }

    for (idx, desc) in column_descs.iter().enumerate() {
        if idx > 0 {
            col_el = col_el
                .child(h_hairline(k).shrink_by(0.0).my(5.0))
                .child(row().px(8.0).pb(3.0).shrink_by(0.0).child(title(&desc.label)));
        }
        if desc.kind == "select" && !desc.options.is_empty() {
            let (cur_id, _) = current_select_choice(desc, active);
            for choice in &desc.options {
                let is_selected = choice.id == cur_id;
                let opt_id = desc.id.clone();
                let val = choice.id.clone();
                let target_owned = target_tid.map(str::to_owned);
                let mut r = menu_option_row(
                    format!("{kp}opt-choice/{}/{}", desc.id, choice.id),
                    choice.label.clone(),
                    is_selected,
                    ROW_H,
                    k,
                )
                .gap(6.0)
                .radius(k.radius.sm)
                .hover_fill(c.layer_02)
                .on_press(move |s: &mut AppState| {
                    if let Some(tid) = target_owned.as_deref() {
                        s.set_thread_model_option_str(tid, &opt_id, val.clone());
                    } else {
                        s.set_active_model_option_str(&opt_id, val.clone());
                    }
                })
                .child(
                    text(choice.label.clone())
                        .grow(1.0)
                        .shrink()
                        .font(if is_selected { k.ty.ui_medium } else { k.ty.ui })
                        .color(if is_selected {
                            c.text_base
                        } else {
                            c.text_muted
                        })
                        .truncate(),
                );
                if is_selected {
                    r = r.child(icon(&ICON_CHECK, 12.0).color(c.bg_accent));
                } else if choice.is_default == Some(true) {
                    r = r.child(text("Default").font(meta_font(k)).color(c.text_faint));
                }
                col_el = col_el.child(r);
            }
        } else if desc.kind == "boolean" {
            let default_val = desc
                .current_value
                .as_ref()
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let enabled = current_bool_value(desc, active);
            let opt_id = desc.id.clone();
            let target_owned = target_tid.map(str::to_owned);
            col_el = col_el.child(
                menu_option_row(
                    format!("{kp}opt-bool/{}", desc.id),
                    desc.label.clone(),
                    enabled,
                    ROW_H,
                    k,
                )
                .gap(6.0)
                .radius(k.radius.sm)
                .hover_fill(c.layer_02)
                .on_press(move |s: &mut AppState| {
                    if let Some(tid) = target_owned.as_deref() {
                        s.toggle_thread_model_option_bool(tid, &opt_id, default_val);
                    } else {
                        s.toggle_active_model_option_bool(&opt_id, default_val);
                    }
                })
                .child(
                    text(if enabled { "On" } else { "Off" })
                        .grow(1.0)
                        .font(k.ty.ui)
                        .color(if enabled { c.text_base } else { c.text_muted }),
                )
                .children(enabled.then(|| icon(&ICON_CHECK, 12.0).color(c.bg_accent))),
            );
        }
    }

    column.child(col_el)
}

/// Bottom footer of Electron's unified Model Picker (`ComposerPickerFooter`):
/// holds Speed (`Standard | Fast`), Mode (`Build | Plan`), and Permissions (`Full access / Auto edits / Supervised`).
pub(super) fn render_picker_footer(
    s: &AppState,
    target_tid: Option<&str>,
    option_descriptors: &[ProviderOptionDescriptor],
    active: Option<&ThreadShell>,
    k: &Kit,
) -> El {
    let c = &k.c;
    let kp = if target_tid.is_some() { "sc-" } else { "" };
    let runtime_mode = active
        .map(|t| t.runtime_mode.as_str())
        .unwrap_or("full-access");
    let perm_label = crate::ui::theme::runtime_mode_label(runtime_mode);
    let plan_mode = active.is_some_and(|t| t.interaction_mode == "plan");

    let mut footer_row = row()
        .key(format!("{kp}model-picker-footer"))
        .w_full()
        .px(10.0)
        .py(7.0)
        .gap(8.0)
        .center_y()
        .fill(c.bg_deep.alpha(0.65));

    // Speed control (`fastMode` boolean or `serviceTier` select)
    if let Some(fast_desc) = option_descriptors
        .iter()
        .find(|d| d.id == "fastMode" && d.kind == "boolean")
    {
        let fast_on = current_bool_value(fast_desc, active);
        let default_val = fast_desc
            .current_value
            .as_ref()
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let seg = |key: &'static str, label: &'static str, want_fast: bool| {
            let checked = fast_on == want_fast;
            let opt_id = fast_desc.id.clone();
            let target_owned = target_tid.map(str::to_owned);
            let leading = want_fast.then(|| {
                icon(&ICON_ZAP, 11.0).color(if checked { c.warning.fg } else { c.text_faint })
            });
            pill_segment(format!("{kp}{key}"), label, checked, leading, k).on_press(
                move |s: &mut AppState| {
                    let cur_bool = match target_owned.as_deref() {
                        Some(tid) if tid == crate::app::MASTER_NEW_WORK_MODEL_TARGET => s
                            .master_new_work_model_selection()
                            .option_bool(&opt_id)
                            .unwrap_or(default_val),
                        Some(tid) if tid == crate::app::PR_COMPOSER_MODEL_TARGET => s
                            .pr_composer_model_selection()
                            .option_bool(&opt_id)
                            .unwrap_or(default_val),
                        Some(tid) if tid == crate::app::MASTER_MODEL_TARGET => s
                            .master_model_selection()
                            .option_bool(&opt_id)
                            .unwrap_or(default_val),
                        Some(tid) => s
                            .thread_by_id(tid)
                            .and_then(|t| t.model_selection.option_bool(&opt_id))
                            .unwrap_or(default_val),
                        None => s
                            .active_thread()
                            .and_then(|t| t.model_selection.option_bool(&opt_id))
                            .unwrap_or(default_val),
                    };
                    if cur_bool != want_fast {
                        if let Some(tid) = target_owned.as_deref() {
                            s.toggle_thread_model_option_bool(tid, &opt_id, default_val);
                        } else {
                            s.toggle_active_model_option_bool(&opt_id, default_val);
                        }
                    }
                },
            )
        };
        footer_row = footer_row.child(
            pill_track(k)
                .child(seg("picker-speed-standard", "Standard", false))
                .child(seg("picker-speed-fast", "Fast", true)),
        );
    } else if let Some(tier_desc) = option_descriptors
        .iter()
        .find(|d| d.id == "serviceTier" && d.kind == "select" && !d.options.is_empty())
    {
        let (cur_id, _) = current_select_choice(tier_desc, active);
        let mut group = pill_track(k);
        for choice in &tier_desc.options {
            let checked = choice.id == cur_id;
            let opt_id = tier_desc.id.clone();
            let val = choice.id.clone();
            let target_owned = target_tid.map(str::to_owned);
            let is_fast = crate::app::contains_ignore_ascii_case(&choice.id, "fast");
            let leading = is_fast.then(|| {
                icon(&ICON_ZAP, 11.0).color(if checked { c.warning.fg } else { c.text_faint })
            });
            group = group.child(
                pill_segment(
                    format!("{kp}picker-tier/{}", choice.id),
                    &choice.label,
                    checked,
                    leading,
                    k,
                )
                .on_press(move |s: &mut AppState| {
                    if let Some(tid) = target_owned.as_deref() {
                        s.set_thread_model_option_str(tid, &opt_id, val.clone());
                    } else {
                        s.set_active_model_option_str(&opt_id, val.clone());
                    }
                }),
            );
        }
        footer_row = footer_row.child(group);
    }

    // Mode segmented pill (`Build | Plan`)
    let mode_seg = |key: &'static str, label: &'static str, mode_val: &'static str, active_m: bool| {
        let target_owned = target_tid.map(str::to_owned);
        pill_segment(format!("{kp}{key}"), label, active_m, None, k).on_press(
            move |s: &mut AppState| {
                if let Some(tid) = target_owned.as_deref() {
                    s.set_thread_interaction_mode(tid, mode_val);
                } else {
                    s.set_interaction_mode(mode_val);
                }
            },
        )
    };
    footer_row = footer_row.child(
        pill_track(k)
            .child(mode_seg("picker-mode-build", "Build", "default", !plan_mode))
            .child(mode_seg("picker-mode-plan", "Plan", "plan", plan_mode)),
    );

    footer_row = footer_row.child(el().grow(1.0));

    // Permissions trigger on right (`Full access ▾`) matching Electron `PermissionsMenu`
    footer_row = footer_row.child(
        row()
            .key(format!("{kp}picker-permissions-toggle"))
            .role("button")
            .label(format!("Permissions: {perm_label}"))
            .h(CONTROL_H_TOOLBAR)
            .px(8.0)
            .gap(5.0)
            .radius(k.radius.md)
            .center_y()
            .cursor(Cursor::Pointer)
            .hover_fill(c.layer_02)
            .fill(if s.model_picker_permissions_open {
                c.layer_02
            } else {
                Color::TRANSPARENT
            })
            .on_press(|s: &mut AppState| {
                s.model_picker_permissions_open = !s.model_picker_permissions_open;
            })
            .child(icon(&ICON_SHIELD, 12.0).color(if runtime_mode == "full-access" {
                c.text_muted
            } else {
                c.warning.fg
            }))
            .child(
                text(perm_label)
                    .font(meta_medium_font(k))
                    .color(if runtime_mode == "full-access" {
                        c.text_muted
                    } else {
                        c.text_base
                    }),
            )
            .child(
                icon(
                    if s.model_picker_permissions_open {
                        &ICON_CHEVRON_DOWN
                    } else {
                        &ICON_CHEVRON_UP
                    },
                    11.0,
                )
                .color(c.text_faint),
            ),
    );

    let mut wrapper = col().w_full().child(footer_row);
    if s.model_picker_permissions_open {
        let perm_opt = |key: &'static str, mode: &'static str, label: &'static str, desc: &'static str| {
            let checked = runtime_mode == mode;
            let target_owned = target_tid.map(str::to_owned);
            row()
                .key(format!("{kp}{key}"))
                .role("button")
                .label(label)
                .grow(1.0)
                .shrink()
                .px(8.0)
                .py(6.0)
                .gap(6.0)
                .radius(k.radius.sm)
                .center_y()
                .cursor(Cursor::Pointer)
                .hover_fill(c.layer_02)
                .fill(if checked { neutral_selection_fill(k) } else { Color::TRANSPARENT })
                .border(1.0, if checked { c.border_base } else { c.border_weak })
                .on_press(move |s: &mut AppState| {
                    if let Some(tid) = target_owned.as_deref() {
                        s.set_thread_runtime_mode(tid, mode);
                    } else {
                        s.set_runtime_mode(mode);
                    }
                })
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .gap(1.0)
                        .child(
                            text(label)
                                .font(meta_medium_font(k))
                                .color(if checked { c.text_base } else { c.text_muted }),
                        )
                        .child(
                            text(desc)
                                .font(meta_font(k))
                                .color(c.text_faint)
                                .truncate(),
                        ),
                )
                .children(checked.then(|| icon(&ICON_CHECK, 12.0).color(c.bg_accent)))
        };
        wrapper = wrapper
            .child(h_hairline(k))
            .child(
                row()
                    .key(format!("{kp}picker-permissions-menu"))
                    .w_full()
                    .px(10.0)
                    .py(7.0)
                    .gap(6.0)
                    .fill(c.bg_deep)
                    .child(perm_opt(
                        "perm-full-access",
                        "full-access",
                        "Full access",
                        "Run tools freely",
                    ))
                    .child(perm_opt(
                        "perm-auto-accept-edits",
                        "auto-accept-edits",
                        "Auto edits",
                        "Approve commands",
                    ))
                    .child(perm_opt(
                        "perm-approval-required",
                        "approval-required",
                        "Supervised",
                        "Ask before changes",
                    )),
            );
    }

    wrapper
}

fn select_provider(s: &mut AppState, id: &str, prefix: &str, tx: &mut Tx) {
    s.model_picker_provider = id.to_owned();
    s.model_picker_search = rune::TextEdit::new("");
    s.model_picker_cursor = None;
    s.model_picker_show_legacy = false;
    tx.scroll_to_y(format!("{prefix}model-picker-list"), 0.0);
    tx.focus(format!("{prefix}model-picker-search"), false);
}

fn active_provider_rail<'a>(
    s: &'a AppState,
    usable_providers: &[&'a crate::protocol::ServerProvider],
) -> &'a str {
    if s.model_picker_provider.is_empty() {
        usable_providers
            .first()
            .map(|p| p.instance_id.as_str())
            .unwrap_or("favorites")
    } else {
        s.model_picker_provider.as_str()
    }
}

/// Whether the picker lists a model: when searching, one that has every term in its name or its
/// provider's, and otherwise one of the provider (or the favorites) picked in the rail.
fn is_model_listed(
    s: &AppState,
    prov: &ServerProvider,
    model: &ServerProviderModel,
    query_terms: &[&str],
    active_rail: &str,
) -> bool {
    if !query_terms.is_empty() {
        return query_terms.iter().all(|term| {
            [model.name.as_str(), &model.slug, prov.label()]
                .iter()
                .any(|name| crate::app::contains_ignore_ascii_case(name, term))
        });
    }
    if active_rail == "favorites" {
        return s.is_model_favorite(&prov.instance_id, &model.slug);
    }
    prov.instance_id == active_rail
}

fn visible_model_choices(s: &AppState, target_tid: Option<&str>) -> Vec<ModelSelection> {
    let usable_providers: Vec<_> = s
        .providers_for_target(target_tid)
        .iter()
        .filter(|p| p.is_usable() && !p.models.is_empty())
        .collect();
    let query = s.model_picker_search.text.trim().to_ascii_lowercase();
    let query_terms: Vec<&str> = query.split_whitespace().collect();
    let is_searching = !query_terms.is_empty();
    let active_rail = active_provider_rail(s, &usable_providers);

    let mut primary = Vec::new();
    let mut legacy = Vec::new();
    for prov in &usable_providers {
        for m in &prov.models {
            if !is_model_listed(s, prov, m, &query_terms, active_rail) {
                continue;
            }
            let sel = ModelSelection::new(&prov.instance_id, &m.slug);
            if m.is_legacy.unwrap_or(false) && !is_searching && active_rail != "favorites" {
                legacy.push(sel);
            } else {
                primary.push(sel);
            }
        }
    }
    if s.model_picker_show_legacy {
        primary.extend(legacy);
    }
    primary
}

fn apply_model_choice(
    s: &mut AppState,
    target_tid: Option<&str>,
    choice: ModelSelection,
    tx: &mut Tx,
) {
    let Some(id) = target_tid
        .map(str::to_owned)
        .or_else(|| s.selected_thread.clone())
    else {
        return;
    };
    s.set_thread_model(&id, choice.clone());
    let applied = if id == crate::app::MASTER_NEW_WORK_MODEL_TARGET {
        let sel = s.master_new_work_model_selection();
        sel.model == choice.model && sel.provider_label() == choice.provider_label()
    } else if id == crate::app::PR_COMPOSER_MODEL_TARGET {
        let sel = s.pr_composer_model_selection();
        sel.model == choice.model && sel.provider_label() == choice.provider_label()
    } else if id == crate::app::MASTER_MODEL_TARGET {
        let sel = s.master_model_selection();
        sel.model == choice.model && sel.provider_label() == choice.provider_label()
    } else {
        s.thread_by_id(&id).is_some_and(|t| {
            t.model_selection.model == choice.model
                && t.model_selection.provider_label() == choice.provider_label()
        })
    };
    if applied {
        s.close_model_picker(tx);
    }
}

/// Handles Electron model-picker shortcuts while the picker is open:
/// - `⇧⌘↑` / `⇧⌘↓`: previous / next provider in the left rail (`modelPicker.previousProvider` / `nextProvider`)
/// - `⌘1`–`⌘9`: jump directly to the N-th visible model (`modelPicker.jump.1..9`)
/// - `⇧⌘M` / `⇧⌘E`: close the picker
pub fn handle_model_picker_shortcut(
    s: &mut AppState,
    target_tid: Option<&str>,
    ev: &rune::KeyEvent,
    tx: &mut Tx,
) -> bool {
    let kp = if target_tid.is_some() { "sc-" } else { "" };
    if matches!(ev.key, Key::Up | Key::Down)
        && ev.mods.cmd
        && ev.mods.shift
        && !ev.mods.alt
        && !ev.mods.ctrl
    {
        if !tx.key_repeat() {
            let usable: Vec<_> = s
                .providers_for_target(target_tid)
                .iter()
                .filter(|p| p.is_usable() && !p.models.is_empty())
                .collect();
            let mut rail_ids: Vec<String> = Vec::with_capacity(1 + usable.len());
            rail_ids.push("favorites".to_owned());
            for prov in &usable {
                rail_ids.push(prov.instance_id.clone());
            }
            if !rail_ids.is_empty() {
                let current_id = active_provider_rail(s, &usable);
                let cur = rail_ids.iter().position(|id| id == current_id).unwrap_or(0);
                let delta = if ev.key == Key::Up { -1 } else { 1 };
                let next = crate::app::step_selection(cur, rail_ids.len(), delta);
                select_provider(s, &rail_ids[next], kp, tx);
            }
        }
        return true;
    }
    if !ev.mods.shift
        && !ev.mods.alt
        && !(cfg!(target_os = "macos") && ev.mods.ctrl)
        && let Some(digit) = (1..=9).find(|&i| ev.is_command((b'0' + i) as char))
    {
        if !tx.key_repeat()
            && let Some(choice) =
                visible_model_choices(s, target_tid).into_iter().nth((digit - 1) as usize)
        {
            apply_model_choice(s, target_tid, choice, tx);
        }
        return true;
    }
    if (ev.is_command('m') || ev.is_command('e')) && ev.mods.shift && !ev.mods.alt {
        s.close_model_picker(tx);
        return true;
    }
    false
}

pub(super) fn render_model_picker_popover(
    s: &AppState,
    target_tid: Option<&str>,
    active: Option<&ThreadShell>,
    option_descriptors: &[ProviderOptionDescriptor],
    compact: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let kp = if target_tid.is_some() { "sc-" } else { "" };
    let current_model = active
        .map(|t| t.model_selection.model.as_str())
        .unwrap_or("");
    let current_prov = active
        .map(|t| t.model_selection.provider_label())
        .unwrap_or("");

    let usable_providers: Vec<_> = s
        .providers_for_target(target_tid)
        .iter()
        .filter(|p| p.is_usable() && !p.models.is_empty())
        .collect();

    let query = s.model_picker_search.text.trim().to_ascii_lowercase();
    let query_terms: Vec<&str> = query.split_whitespace().collect();
    let is_searching = !query_terms.is_empty();
    let active_rail = if s.model_picker_provider.is_empty() {
        usable_providers
            .first()
            .map(|p| p.instance_id.as_str())
            .unwrap_or("favorites")
    } else {
        s.model_picker_provider.as_str()
    };

    // Left rail: `★ Favorites` + every usable provider (matching Electron's `ModelPickerSidebar`).
    let dark = is_dark(k);
    let fav_selected = !is_searching && active_rail == "favorites";
    let fav_count = s.persisted.favorite_models.len();
    let favorites = row().px(6.0).child(
        menu_option_row(
            format!("{kp}model-prov/favorites"),
            "Favorites",
            fav_selected,
            ROW_H,
            k,
        )
        .radius(k.radius.sm)
        .hover_fill(c.layer_02)
        .fill(if fav_selected {
            neutral_selection_fill(k)
        } else {
            Color::TRANSPARENT
        })
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            select_provider(s, "favorites", kp, tx)
        })
        // As wide as the provider marks below it, so the names line up.
        .child(row().w(16.0).center().child(text("★").font(k.ty.small).color(c.warning.fg)))
        .child(
            text("Favorites")
                .grow(1.0)
                .shrink()
                .font(if fav_selected { k.ty.ui_medium } else { k.ty.ui })
                .color(if fav_selected {
                    c.text_base
                } else {
                    c.text_muted
                })
                .truncate(),
        )
        .children((fav_count > 0).then(|| {
            num(fav_count.to_string(), meta_font(k), c.text_faint)
        })),
    );
    let mut providers = column_list(format!("{kp}model-picker-providers"));

    for prov in &usable_providers {
        let selected = !is_searching && active_rail == prov.instance_id;
        let inst_id = prov.instance_id.clone();
        // ACP covers many agents, so only the label tells them apart.
        let mark = if prov.driver.eq_ignore_ascii_case("acp") {
            prov.label()
        } else {
            prov.driver.as_str()
        };
        providers = providers.child(
            menu_option_row(
                format!("{kp}model-prov/{}", prov.instance_id),
                prov.label(),
                selected,
                ROW_H,
                k,
            )
            .radius(k.radius.sm)
            .hover_fill(c.layer_02)
            .fill(if selected {
                neutral_selection_fill(k)
            } else {
                Color::TRANSPARENT
            })
            .on_press(move |s: &mut AppState, tx: &mut Tx| select_provider(s, &inst_id, kp, tx))
            .child(provider_badge_mark(mark, 16.0, dark, k))
            .child(
                text(prov.label().to_owned())
                    .grow(1.0)
                    .shrink()
                    .font(if selected { k.ty.ui_medium } else { k.ty.ui })
                    .color(if selected { c.text_base } else { c.text_muted })
                    .truncate(),
            )
            .children(prov.picker_problem().map(|(health, _)| {
                icon(&ICON_ALERT, 12.5)
                    .color(if health.cannot_run() { c.warning.fg } else { c.icon_muted })
                    .shrink_by(0.0)
                    .key(format!("{kp}model-prov-problem/{}", prov.instance_id))
                    .label(health.label())
            })),
        );
    }

    let rail = col()
        .key(format!("{kp}model-picker-rail"))
        .w(if compact { 138.0 } else { 156.0 })
        .shrink_by(0.0)
        .h_full()
        .children(column_header(favorites, k))
        .child(providers);

    // Collect models for current filter (global search, Favorites, or selected provider).
    struct RowModel<'a> {
        instance_id: &'a str,
        provider_label: &'a str,
        driver: &'a str,
        slug: &'a str,
        name: &'a str,
        badge: Option<&'a str>,
        notice: Option<&'a str>,
        is_legacy: bool,
        /// Why it can't run, in a word or two.
        blocked: Option<&'static str>,
    }

    let mut primary_rows: Vec<RowModel<'_>> = Vec::new();
    let mut legacy_rows: Vec<RowModel<'_>> = Vec::new();

    for prov in &usable_providers {
        let blocked = prov
            .picker_problem()
            .filter(|(health, _)| health.cannot_run())
            .map(|(health, _)| health.label());
        for m in &prov.models {
            if !is_model_listed(s, prov, m, &query_terms, active_rail) {
                continue;
            }
            let item = RowModel {
                instance_id: &prov.instance_id,
                provider_label: prov.label(),
                driver: &prov.driver,
                slug: &m.slug,
                name: if m.name.trim().is_empty() {
                    &m.slug
                } else {
                    &m.name
                },
                badge: m.badge.as_deref(),
                notice: m.notice.as_deref().map(str::trim).filter(|n| !n.is_empty()),
                is_legacy: m.is_legacy.unwrap_or(false),
                blocked,
            };
            if item.is_legacy && !is_searching && active_rail != "favorites" {
                legacy_rows.push(item);
            } else {
                primary_rows.push(item);
            }
        }
    }

    let show_provider_tag = is_searching || active_rail == "favorites";

    let mut list = column_list(format!("{kp}model-picker-list"));

    let selected = |m: &RowModel<'_>| {
        m.slug == current_model
            && (current_prov.is_empty()
                || current_prov == m.instance_id
                || current_prov == m.driver)
    };
    let visible_rows = primary_rows
        .iter()
        .chain(legacy_rows.iter().filter(|_| s.model_picker_show_legacy));
    let count = visible_rows.clone().count();
    let cursor = s
        .model_picker_cursor
        .or_else(|| {
            (!is_searching)
                .then(|| visible_rows.clone().position(selected))
                .flatten()
        })
        .unwrap_or(0)
        .min(count.saturating_sub(1));
    let enter_choice = visible_rows
        .clone()
        .nth(cursor)
        .map(|m| ModelSelection::new(m.instance_id, m.slug));
    let mut row_idx = 0usize;
    let render_row = |m: &RowModel<'_>, idx: usize| -> El {
        let is_selected = selected(m);
        let highlighted = cursor == idx;
        let is_fav = s.is_model_favorite(m.instance_id, m.slug);
        let sel = ModelSelection::new(m.instance_id, m.slug);
        let fav_inst = m.instance_id.to_owned();
        let fav_slug = m.slug.to_owned();
        let target_owned = target_tid.map(str::to_owned);

        let sel_press = sel.clone();
        let mut main_btn = row()
            .key(format!("{kp}pick-model-{idx}"))
            .role("button")
            .label(match m.blocked {
                Some(why) => format!("{} · {} · {why}", m.name, m.provider_label),
                None => format!("{} · {}", m.name, m.provider_label),
            })
            .a11y_selected(is_selected)
            .cursor(Cursor::Pointer)
            .grow(1.0)
            .min_w(0.0)
            .shrink()
            .h(ROW_H)
            .px(8.0)
            .gap(6.0)
            .center_y()
            .on_press(move |s: &mut AppState| {
                s.model_picker_cursor = Some(idx);
                if let Some(tid) = target_owned.as_deref() {
                    s.set_thread_model(tid, sel_press.clone());
                } else {
                    s.set_active_model(sel_press.clone());
                }
            })
            .child(
                text(m.name.to_owned())
                    .grow(1.0)
                    .shrink()
                    .font(if is_selected { k.ty.ui_medium } else { k.ty.ui })
                    .color(if is_selected { c.text_strong } else { c.text_base })
                    .truncate(),
            );

        if let Some(notice) = m.notice {
            main_btn = main_btn.child(icon_tooltip(
                row()
                    .size(18.0, 18.0)
                    .shrink_by(0.0)
                    .center()
                    .child(icon(&ICON_ALERT, 11.5).color(c.warning.fg)),
                format!("{kp}model-notice/{}/{}", m.instance_id, m.slug),
                notice.to_owned(),
                None,
                Placement::Top,
            ));
        }
        if let Some(badge) = m.badge
            && !badge.is_empty()
            && !compact
        {
            main_btn = main_btn.child(
                row()
                    .h(16.0)
                    .px(5.0)
                    .center_y()
                    .shrink_by(0.0)
                    .radius(k.radius.xs)
                    .fill(c.bg_accent.alpha(0.18))
                    .child(
                        text(badge.to_ascii_uppercase())
                            .font(k.ty.small)
                            .color(c.info.fg),
                    ),
            );
        }
        if show_provider_tag && let Some(why) = m.blocked {
            main_btn = main_btn
                .child(text(why).font(meta_font(k)).color(c.warning.fg).nowrap().shrink_by(0.0));
        }
        if show_provider_tag {
            main_btn = main_btn.child(if compact {
                provider_badge_mark(m.driver, 14.0, dark, k)
            } else {
                text(m.provider_label.to_owned())
                    .max_w(92.0)
                    .truncate()
                    .font(meta_font(k))
                    .color(c.text_muted)
            });
        }
        if is_selected {
            main_btn = main_btn.child(icon(&ICON_CHECK, 12.5).color(c.bg_accent));
        }

        let star_label = if is_fav {
            "Remove from favorites"
        } else {
            "Add to favorites"
        };
        let star_btn = icon_tooltip(
            row()
                .size(24.0, 24.0)
                .shrink_by(0.0)
                .radius(k.radius.xs)
                .center()
                .role("button")
                .label(star_label)
                .tab_stop(k)
                .cursor(Cursor::Pointer)
                .hover_fill(c.pressed)
                .on_press(move |s: &mut AppState| s.toggle_model_favorite(&fav_inst, &fav_slug))
                .child(
                    text(if is_fav { "★" } else { "☆" })
                        .font(k.ty.small)
                        .color(if is_fav { c.warning.fg } else { c.icon_muted }),
                ),
            format!("{kp}fav-model/{}/{}", m.instance_id, m.slug),
            star_label,
            None,
            Placement::Top,
        );

        let mut model_row = row()
            .key(format!("{kp}model-row/{}/{}", m.instance_id, m.slug))
            .w_full()
            .h(ROW_H)
            .shrink_by(0.0)
            .pr(3.0)
            .gap(2.0)
            .radius(k.radius.sm)
            .center_y()
            .fill(if highlighted {
                selection_fill(k)
            } else {
                Color::TRANSPARENT
            })
            .hover_fill(if highlighted { selection_fill(k) } else { c.layer_02 })
            .child(main_btn);
        if target_tid.is_none() {
            let in_fanout = s
                .composer_fanout_models
                .iter()
                .any(|fm| fm.provider_label() == sel.provider_label() && fm.model == sel.model);
            let full = !in_fanout && !s.can_compare_more_models();
            let sel_fan = sel.clone();
            // Which models go out together is spelled out in the Compare strip above the text
            // box once there is one; until then the tooltip has to say what `+` starts.
            let compare_label = if in_fanout {
                format!("Stop comparing {}", m.name)
            } else if full {
                "Compare is full: remove a model to add this one".to_owned()
            } else {
                format!("Compare: also send to {}", m.name)
            };
            let compare_tile = icon_tile(
                24.0,
                k.radius.xs,
                compare_label.clone(),
                if in_fanout { &ICON_CHECK } else { &ICON_PLUS },
                12.0,
                if in_fanout { c.info.fg } else { c.icon_muted },
                k,
            )
            .hover_fill(c.pressed)
            .fill(if in_fanout {
                c.bg_accent.alpha(0.22)
            } else {
                Color::TRANSPARENT
            });
            let compare = icon_tooltip(
                if full {
                    compare_tile
                        .cursor(Cursor::Default)
                        .hover_fill(Color::TRANSPARENT)
                        .disabled(true)
                        .opacity(0.4)
                } else {
                    compare_tile
                        .tab_stop(k)
                        .on_press(move |s: &mut AppState| s.toggle_fanout_model(sel_fan.clone()))
                },
                format!("{kp}compare-model/{}/{}", m.instance_id, m.slug),
                compare_label,
                None,
                Placement::Top,
            );
            model_row = model_row.child(compare);
        }
        model_row.child(star_btn)
    };

    // The models stay on offer, as the server's check can be wrong or out of date.
    let shown_problem = (!is_searching)
        .then(|| usable_providers.iter().find(|p| p.instance_id == active_rail))
        .flatten()
        .and_then(|p| p.picker_problem());
    let problem_room = if shown_problem.is_some() { 3.0 * ROW_H } else { 0.0 };
    if let Some((health, why)) = shown_problem {
        list = list.child(
            col()
                .key(format!("{kp}model-picker-problem"))
                .w_full()
                .shrink_by(0.0)
                .px(10.0)
                .py(8.0)
                .gap(4.0)
                .radius(k.radius.md)
                .fill(c.warning.bg)
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .center_y()
                        .child(icon(&ICON_ALERT, 13.0).color(c.warning.fg).shrink_by(0.0))
                        .child(
                            text(health.label())
                                .grow(1.0)
                                .font(meta_medium_font(k))
                                .color(c.text_base),
                        )
                        .child(refresh_icon_button(
                            if target_tid.is_some() {
                                "sc-model-picker-recheck"
                            } else {
                                "model-picker-recheck"
                            },
                            "Check again",
                            "Checking…",
                            s.is_refresh_spinning(RefreshTarget::Providers),
                            |s: &mut AppState| s.refresh_providers(),
                            k,
                        )),
                )
                .child(
                    text(why)
                        .w_full()
                        .selectable(true)
                        .font(small_prose(k))
                        .color(c.text_muted)
                        .wrap()
                        .max_lines(5),
                ),
        );
    }

    if primary_rows.is_empty() && legacy_rows.is_empty() {
        let empty_msg = if is_searching {
            format!("No models matching \"{}\"", s.model_picker_search.text.trim())
        } else if active_rail == "favorites" {
            "Star any model (☆) to pin it to Favorites.".to_owned()
        } else {
            "No models available for this provider.".to_owned()
        };
        list = list.child(
            col()
                .w_full()
                .py(28.0)
                .items_center()
                .child(text(empty_msg).font(meta_font(k)).color(c.text_muted)),
        );
    } else {
        for m in &primary_rows {
            list = list.child(render_row(m, row_idx));
            row_idx += 1;
        }
        if !legacy_rows.is_empty() {
            let legacy_count = legacy_rows.len();
            list = list.child(
                menu_option_row(
                    format!("{kp}model-picker-legacy-toggle"),
                    "Toggle legacy models",
                    false,
                    ROW_H,
                    k,
                )
                .gap(5.0)
                .radius(k.radius.sm)
                .on_press(|s: &mut AppState| {
                    s.model_picker_show_legacy = !s.model_picker_show_legacy;
                })
                .child(
                    icon(
                        if s.model_picker_show_legacy {
                            &ICON_CHEVRON_DOWN
                        } else {
                            &ICON_CHEVRON_RIGHT
                        },
                        11.0,
                    )
                    .color(c.icon_muted),
                )
                .child(
                    text(format!("Legacy models · {legacy_count}"))
                        .font(meta_font(k))
                        .color(c.text_muted),
                ),
            );
            if s.model_picker_show_legacy {
                for m in &legacy_rows {
                    list = list.child(render_row(m, row_idx));
                    row_idx += 1;
                }
            }
        }
    }

    let target = target_tid.map(str::to_owned);
    let search_bar = row()
        // The icon stands over the names of the models.
        .pl(14.0)
        .pr(8.0)
        .gap(8.0)
        .child(icon(&ICON_SEARCH, 14.0).color(c.icon_muted).shrink_by(0.0))
        .child(
            TextInput::new(&s.model_picker_search)
                .plain()
                .width(None)
                .placeholder("Search models…")
                .on_edit(|s: &mut AppState| &mut s.model_picker_search)
                .on_change(move |s: &mut AppState, tx| {
                    s.model_picker_cursor = None;
                    tx.scroll_to_y(format!("{kp}model-picker-list"), 0.0);
                })
                .on_key_preview(move |s: &mut AppState, ev, tx| {
                    if handle_model_picker_shortcut(s, target.as_deref(), ev, tx) {
                        return true;
                    }
                    match ev.key {
                        Key::Up | Key::Down if count != 0 => {
                            let delta = if ev.key == Key::Up { -1 } else { 1 };
                            let next = crate::app::step_selection(cursor, count, delta);
                            s.model_picker_cursor = Some(next);
                            tx.scroll_into_view(format!("{kp}pick-model-{next}"));
                        }
                        Key::Enter => {
                            if !tx.key_repeat()
                                && let Some(choice) = &enter_choice
                            {
                                apply_model_choice(s, target.as_deref(), choice.clone(), tx);
                            }
                        }
                        Key::Escape => s.close_model_picker(tx),
                        _ => return false,
                    }
                    true
                })
                .build(k)
                .key(format!("{kp}model-picker-search"))
                .grow(1.0),
        )
        .child(
            IconButton::new(&ICON_CLOSE)
                .label("Close model picker")
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Regular)
                .on_press(AppState::close_model_picker)
                .build(k)
                .key(format!("{kp}model-picker-close")),
        );

    let middle_pane = col()
        .grow(1.0)
        .h_full()
        .min_w(0.0)
        .children(column_header(search_bar, k))
        .child(list);

    // As tall as the longest list any provider brings, so that going from one to the next, or
    // searching them, doesn't move the picker about.
    let model_rows = usable_providers
        .iter()
        .map(|p| {
            let legacy = p.models.iter().filter(|m| m.is_legacy.unwrap_or(false)).count();
            let shown = if s.model_picker_show_legacy { p.models.len() } else { p.models.len() - legacy };
            shown + usize::from(legacy > 0)
        })
        .max()
        .unwrap_or(0);
    let effort_rows = option_descriptors
        .iter()
        .filter(|d| !is_speed_descriptor(d))
        // Each group after the first has its name and a rule above it.
        .map(|d| 1 + d.options.len().max(1))
        .sum::<usize>()
        .saturating_sub(1);
    let body_h = body_height(
        model_rows.max(usable_providers.len()).max(effort_rows),
        problem_room,
    );

    let effort_pane = render_effort_column(target_tid, option_descriptors, active, compact, k);
    let footer_pane = render_picker_footer(s, target_tid, option_descriptors, active, k);

    // Electron 3-pane Model + Effort + Settings Popover (`ProviderModelPicker` + `ComposerEffortColumn` + `ComposerPickerFooter`).
    let dismiss_side_tid = target_tid.map(str::to_owned);
    let drawer = col()
        .key(format!("{kp}model-picker-drawer"))
        .w_full()
        .max_w(640.0)
        .radius(k.radius.lg)
        .fill(c.surface_float)
        .border(1.0, c.border_weak)
        .clip_rounded(k.radius.lg);
    elevate_floating(drawer, k)
        .on_any_press(
            move |s: &mut AppState, _btn: PointerButton, p: PointerEvent, tx: &mut Tx| {
                if p.x < 0.0 || p.y < 0.0 || p.x > p.w || p.y > p.h {
                    if let Some(ref stid) = dismiss_side_tid {
                        let trigger_key = format!("side-chat-model-trigger/{stid}");
                        let perm_key = format!("side-chat-perm/{stid}");
                        if !tx.is_hovered(&trigger_key) && !tx.is_hovered(&perm_key) {
                            s.side_chat_model_picker_thread = None;
                            s.model_picker_search.focused = false;
                            s.model_picker_permissions_open = false;
                        }
                    } else if !tx.is_hovered("composer-model-picker")
                        && !tx.is_hovered("composer-runtime-mode")
                    {
                        s.model_picker_search.focused = false;
                        s.model_picker_open = false;
                        s.model_picker_permissions_open = false;
                    }
                }
            },
        )
        .child(
            row()
                .w_full()
                .h(body_h)
                .shrink()
                .min_h(0.0)
                .child(rail)
                .child(v_hairline(k))
                .child(middle_pane)
                .child(v_hairline(k))
                .child(effort_pane),
        )
        .child(h_hairline(k))
        .child(footer_pane)
}

/// Shared 3-pane Model + Thinking Level + Speed + Permissions popover for Side Chat panes and Master.
pub fn side_chat_model_picker_popover(s: &AppState, side_thread_id: &str, k: &Kit) -> El {
    let synthetic = match side_thread_id {
        crate::app::MASTER_MODEL_TARGET => Some(s.master_synthetic_shell()),
        crate::app::MASTER_NEW_WORK_MODEL_TARGET => Some(s.master_new_work_synthetic_shell()),
        crate::app::PR_COMPOSER_MODEL_TARGET => Some(s.pr_composer_synthetic_shell()),
        _ => None,
    };
    let side_thr = synthetic
        .as_ref()
        .or_else(|| s.thread_by_id(side_thread_id))
        .or_else(|| s.active_thread());
    let option_descriptors = s.model_option_descriptors_for_target(Some(side_thread_id), side_thr);
    render_model_picker_popover(
        s,
        Some(side_thread_id),
        side_thr,
        &option_descriptors,
        true,
        k,
    )
}

/// 3-pane Model + Reasoning Effort + Speed + Permissions popover for Hub's `+ New work` popup.
pub fn master_new_work_model_picker_popover(s: &AppState, compact: bool, k: &Kit) -> El {
    let synthetic = s.master_new_work_synthetic_shell();
    let option_descriptors = s.model_option_descriptors_for_target(
        Some(crate::app::MASTER_NEW_WORK_MODEL_TARGET),
        Some(&synthetic),
    );
    render_model_picker_popover(
        s,
        Some(crate::app::MASTER_NEW_WORK_MODEL_TARGET),
        Some(&synthetic),
        &option_descriptors,
        compact,
        k,
    )
}

/// 3-pane Model + Reasoning Effort + Speed + Permissions popover for the PR detail composer.
pub fn pr_composer_model_picker_popover(s: &AppState, compact: bool, k: &Kit) -> El {
    let synthetic = s.pr_composer_synthetic_shell();
    let option_descriptors = s.model_option_descriptors_for_target(
        Some(crate::app::PR_COMPOSER_MODEL_TARGET),
        Some(&synthetic),
    );
    render_model_picker_popover(
        s,
        Some(crate::app::PR_COMPOSER_MODEL_TARGET),
        Some(&synthetic),
        &option_descriptors,
        compact,
        k,
    )
}
