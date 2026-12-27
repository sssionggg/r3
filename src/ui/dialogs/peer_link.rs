#![forbid(unsafe_code)]

//! Dialogs for linking environments together (`peerLinks.link` & `Link several…`).

use rune::{Cursor, El, col, icon, row, text};
use rune_kit::{ButtonVariant, Callout, CalloutVariant, Dialog, Kit, TextInput};

use crate::app::{ActiveModal, AppState, Reach};
use crate::protocol::PeerLinkAccess;
use crate::ui::environments_map::access_bars_meter;
use crate::ui::theme::{
    Button, ICON_CHECK, TabStop, loading_spinner, meta_font, meta_medium_font, small_button,
    small_prose, toggle,
};

use super::labeled_field;

pub(super) fn mount_peer_link_dialogs(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    match s.active_modal {
        ActiveModal::LinkEnvironment => mount_link_environment(s, k, layer),
        ActiveModal::LinkSeveral => mount_link_several(s, k, layer),
        _ => {}
    }
}

fn access_level_picker(
    key_prefix: &'static str,
    selected: PeerLinkAccess,
    disabled: bool,
    on_pick: impl Fn(&mut AppState, PeerLinkAccess) + Copy + 'static,
    k: &Kit,
) -> El {
    let c = &k.c;
    let mut list = col().w_full().gap(5.0);
    for level in PeerLinkAccess::ALL {
        let active = selected == level;
        let bar_col = if active { c.text_accent } else { c.warning.fg };
        let mut row_el = row()
            .key(format!("{key_prefix}/{}", level.as_wire()))
            .role("button")
            .label(level.label())
            .w_full()
            .px(10.0)
            .py(7.0)
            .gap(10.0)
            .center_y()
            .radius(k.radius.md)
            .fill(if active { c.layer_02 } else { c.layer_01 })
            .border(
                1.0,
                if active {
                    c.border_focus
                } else {
                    c.border_weak
                },
            )
            .cursor(if disabled {
                Cursor::Default
            } else {
                Cursor::Pointer
            })
            .on_press(move |s: &mut AppState| {
                if !disabled {
                    on_pick(s, level);
                }
            })
            .child(access_bars_meter(level, bar_col, c.border_base))
            .child(
                col()
                    .grow(1.0)
                    .gap(1.0)
                    .child(
                        text(level.label())
                            .font(k.ty.ui_medium)
                            .color(c.text_strong),
                    )
                    .child(
                        text(level.description())
                            .font(meta_font(k))
                            .color(c.text_muted),
                    ),
            )
            .children(active.then(|| icon(&ICON_CHECK, 13.0).color(c.text_accent)));
        if !disabled {
            row_el = row_el.tab_stop(k);
        }
        list = list.child(row_el);
    }
    list
}

fn mount_link_environment(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(dlg) = s.peer_link_dialog.as_ref() else {
        return;
    };
    let c = &k.c;
    let envs = s.connected_environment_summaries();
    let source_label = envs
        .iter()
        .find(|e| e.environment_id == dlg.source_env_id)
        .map(|e| e.label.clone())
        .unwrap_or_else(|| dlg.source_env_id.clone());
    let targets: Vec<_> = envs
        .iter()
        .filter(|e| e.environment_id != dlg.source_env_id && e.reach == Reach::Live)
        .collect();

    let mut body = col().w_full().gap(12.0).child(
        text(format!(
            "Allow agents running on {source_label} to delegate or hand off threads to another environment."
        ))
        .font(small_prose(k))
        .color(c.text_muted)
        .wrap(),
    );

    if !targets.is_empty() {
        let mode_row = row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                small_button(
                    "peer-link-mode-connected",
                    "Connected machine",
                    if !dlg.manual_mode {
                        ButtonVariant::Contrast
                    } else {
                        ButtonVariant::Outline
                    },
                )
                .disabled(dlg.busy)
                .on_press(|s: &mut AppState| {
                    if let Some(d) = s.peer_link_dialog.as_mut()
                        && !d.busy
                    {
                        d.manual_mode = false;
                        d.error = None;
                    }
                })
                .build(k),
            )
            .child(
                small_button(
                    "peer-link-mode-manual",
                    "URL & pairing code",
                    if dlg.manual_mode {
                        ButtonVariant::Contrast
                    } else {
                        ButtonVariant::Outline
                    },
                )
                .disabled(dlg.busy)
                .on_press(|s: &mut AppState| {
                    if let Some(d) = s.peer_link_dialog.as_mut()
                        && !d.busy
                    {
                        d.manual_mode = true;
                        d.error = None;
                    }
                })
                .build(k),
            );
        body = body.child(mode_row);
    }

    if dlg.manual_mode || targets.is_empty() {
        body = body
            .child(labeled_field(
                "Target environment URL",
                TextInput::new(&dlg.manual_url)
                    .width(None)
                    .read_only(dlg.busy)
                    .placeholder("https://machine.tailnet.ts.net (HTTPS or Tailscale recommended)")
                    .on_edit(|s: &mut AppState| {
                        s.peer_link_dialog
                            .as_mut()
                            .filter(|d| !d.busy)
                            .map_or(&mut s.fallback_text_edit, |d| &mut d.manual_url)
                    })
                    .build(k)
                    .key("peer-link-manual-url"),
                k,
            ))
            .child(labeled_field(
                "Pairing code (from `t3 pair --link`)",
                TextInput::new(&dlg.manual_code)
                    .width(None)
                    .read_only(dlg.busy)
                    .placeholder("One-time peer pairing code")
                    .on_edit(|s: &mut AppState| {
                        s.peer_link_dialog
                            .as_mut()
                            .filter(|d| !d.busy)
                            .map_or(&mut s.fallback_text_edit, |d| &mut d.manual_code)
                    })
                    .build(k)
                    .key("peer-link-manual-code"),
                k,
            ));
    } else {
        let mut target_list = col().w_full().gap(5.0);
        for target in &targets {
            let tid = target.environment_id.clone();
            let active = dlg.target_env_id.as_deref() == Some(tid.as_str());
            let mut target_row = row()
                .key(format!("peer-link-target/{tid}"))
                .role("button")
                .label(target.label.clone())
                .w_full()
                .px(10.0)
                .py(8.0)
                .gap(8.0)
                .center_y()
                .radius(k.radius.md)
                .fill(if active { c.layer_02 } else { c.layer_01 })
                .border(
                    1.0,
                    if active {
                        c.border_focus
                    } else {
                        c.border_weak
                    },
                )
                .cursor(if dlg.busy {
                    Cursor::Default
                } else {
                    Cursor::Pointer
                })
                .on_press(move |s: &mut AppState| {
                    if let Some(d) = s.peer_link_dialog.as_mut()
                        && !d.busy
                    {
                        d.target_env_id = Some(tid.clone());
                        d.error = None;
                    }
                })
                .child(
                    text(target.label.clone())
                        .font(k.ty.ui_medium)
                        .color(c.text_strong)
                        .grow(1.0),
                )
                .children(active.then(|| icon(&ICON_CHECK, 13.0).color(c.text_accent)));
            if !dlg.busy {
                target_row = target_row.tab_stop(k);
            }
            target_list = target_list.child(target_row);
        }
        body = body.child(labeled_field("Target environment", target_list, k));
        body = body.child(
            row()
                .w_full()
                .px(2.0)
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .gap(1.0)
                        .child(
                            text("Also link back (two-way)")
                                .font(k.ty.ui_medium)
                                .color(c.text_base),
                        )
                        .child(
                            text("Let both machines delegate work to each other.")
                                .font(meta_font(k))
                                .color(c.text_muted),
                        ),
                )
                .child(toggle(
                    "peer-link-also-back",
                    "Also link back",
                    dlg.also_link_back,
                    |s: &mut AppState| {
                        if let Some(d) = s.peer_link_dialog.as_mut()
                            && !d.busy
                        {
                            d.also_link_back = !d.also_link_back;
                        }
                    },
                    k,
                )),
        );
    }

    body = body.child(labeled_field(
        "Access granted to agents",
        access_level_picker(
            "peer-link-access",
            dlg.access,
            dlg.busy,
            |s, level| {
                if let Some(d) = s.peer_link_dialog.as_mut()
                    && !d.busy
                {
                    d.access = level;
                }
            },
            k,
        ),
        k,
    ));

    if let Some(err) = dlg.error.as_deref() {
        body = body.child(
            Callout::new()
                .variant(CalloutVariant::Danger)
                .description(err)
                .build(k)
                .key("peer-link-error"),
        );
    }

    let footer = row()
        .gap(8.0)
        .center_y()
        .children(dlg.busy.then(|| loading_spinner(14.0, c.text_muted)))
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Neutral)
                .on_press(AppState::close_peer_link_dialogs)
                .build(k)
                .key("peer-link-cancel"),
        )
        .child(
            Button::new(if dlg.busy { "Linking…" } else { "Link environment" })
                .variant(ButtonVariant::Contrast)
                .disabled(dlg.busy)
                .on_press(AppState::submit_link_environment_dialog)
                .build(k)
                .key("peer-link-submit"),
        );

    Dialog::new("peer-link-dialog", format!("Link {source_label}"))
        .open(true)
        .width(480.0)
        .fit()
        .body_padded(true)
        .child(body)
        .footer(footer)
        .on_close(AppState::close_peer_link_dialogs)
        .build(k, layer);
}

fn mount_link_several(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(dlg) = s.link_several_dialog.as_ref() else {
        return;
    };
    let c = &k.c;
    let live_envs: Vec<_> = s
        .connected_environment_summaries()
        .into_iter()
        .filter(|e| e.reach == Reach::Live)
        .collect();

    let mut env_list = col().w_full().gap(5.0);
    for env in &live_envs {
        let eid = env.environment_id.clone();
        let checked = dlg.selected_env_ids.contains(&eid);
        let mut env_row = row()
            .key(format!("link-several-env/{eid}"))
            .role("button")
            .label(env.label.clone())
            .w_full()
            .px(10.0)
            .py(7.0)
            .gap(8.0)
            .center_y()
            .radius(k.radius.md)
            .fill(if checked { c.layer_02 } else { c.layer_01 })
            .border(
                1.0,
                if checked {
                    c.border_focus
                } else {
                    c.border_weak
                },
            )
            .cursor(if dlg.busy {
                Cursor::Default
            } else {
                Cursor::Pointer
            })
            .on_press(move |s: &mut AppState| {
                if let Some(d) = s.link_several_dialog.as_mut()
                    && !d.busy
                    && !d.selected_env_ids.remove(&eid)
                {
                    d.selected_env_ids.insert(eid.clone());
                }
            })
            .child(
                text(env.label.clone())
                    .font(k.ty.ui_medium)
                    .color(c.text_strong)
                    .grow(1.0),
            )
            .children(checked.then(|| icon(&ICON_CHECK, 13.0).color(c.text_accent)));
        if !dlg.busy {
            env_row = env_row.tab_stop(k);
        }
        env_list = env_list.child(env_row);
    }

    let n = dlg.selected_env_ids.len();
    let pairs = if n >= 2 { n * (n - 1) } else { 0 };
    let mut body = col()
        .w_full()
        .gap(12.0)
        .child(
            text("Link selected machines to each other in both directions so agents can delegate across your fleet without typing pairing codes.")
                .font(small_prose(k))
                .color(c.text_muted)
                .wrap(),
        )
        .child(labeled_field("Environments to link", env_list, k))
        .child(labeled_field(
            "Access granted between machines",
            access_level_picker(
                "link-several-access",
                dlg.access,
                dlg.busy,
                |s, level| {
                    if let Some(d) = s.link_several_dialog.as_mut()
                        && !d.busy
                    {
                        d.access = level;
                    }
                },
                k,
            ),
            k,
        ));

    if dlg.busy {
        body = body.child(
            row()
                .gap(8.0)
                .center_y()
                .child(loading_spinner(14.0, c.text_muted))
                .child(
                    text(format!("Linking {} of {} pairs…", dlg.completed, dlg.total))
                        .font(meta_medium_font(k))
                        .color(c.text_muted),
                ),
        );
    }
    if !dlg.errors.is_empty() {
        body = body.child(
            Callout::new()
                .variant(CalloutVariant::Danger)
                .description(dlg.errors.join("\n"))
                .build(k)
                .key("link-several-errors"),
        );
    }

    let footer = row()
        .gap(8.0)
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Neutral)
                .on_press(AppState::close_peer_link_dialogs)
                .build(k)
                .key("link-several-cancel"),
        )
        .child(
            Button::new(if dlg.busy {
                "Linking…".to_owned()
            } else {
                format!("Link {n} machines ({pairs} links)")
            })
            .variant(ButtonVariant::Contrast)
            .disabled(dlg.busy || n < 2)
            .on_press(AppState::submit_link_several_dialog)
            .build(k)
            .key("link-several-submit"),
        );

    Dialog::new("link-several-dialog", "Link several environments")
        .open(true)
        .width(480.0)
        .fit()
        .body_padded(true)
        .child(body)
        .footer(footer)
        .on_close(AppState::close_peer_link_dialogs)
        .build(k, layer);
}
