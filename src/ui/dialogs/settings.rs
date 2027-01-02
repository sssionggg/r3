#![forbid(unsafe_code)]


use rune::{Color, Cursor, El, ScrollSpec, TextEdit, Tx, col, el, icon, row, text};
use rune_kit::{
    Badge, BadgeVariant, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, TextInput,
};

use crate::app::{
    ActiveModal, AppState, ConnectionState, DeleteTarget, RefreshTarget, SettingsTab,
};
use crate::protocol::ProviderHealth;
use crate::ui::sidebar::project_monogram_badge;
use crate::storage::{AlertWhen, QuitConfirmationMode};
use crate::ui::theme::{
    Button, CONTROL_H_MD, ICON_CHEVRON_RIGHT, ICON_CLOSE, ICON_FOLDER_GIT, ICON_GEAR, ICON_INFO,
    ICON_KEYBOARD, ICON_PLUS, ICON_SEARCH, ICON_SERVER, ICON_SHIELD, ICON_SPARK, ICON_THEME,
    TabStop, elevate_overlay, h_hairline, is_dark, key_cap, meta_font, meta_medium_font,
    meta_text, neutral_selection_fill, num, platform_label, pressable, provider_badge_mark,
    refresh_text_button, segmented, sentence_case, small_button, small_prose, status_dot,
    status_label, toggle, v_hairline,
};


pub(super) fn settings_section_heading(title: &str, subtitle: Option<&str>, k: &Kit) -> El {
    let c = &k.c;
    let mut hdr = col().w_full().gap(2.0).child(
        text(title.to_owned())
            .font(k.ty.ui_medium)
            .color(c.text_strong),
    );
    if let Some(sub) = subtitle {
        hdr = hdr.child(
            text(sub.to_owned())
                .font(small_prose(k))
                .color(c.text_muted)
                .wrap(),
        );
    }
    hdr
}

/// A titled group of settings, with an optional action across from its title.
pub(in crate::ui) fn settings_section(
    title: &str,
    subtitle: Option<&str>,
    action: Option<El>,
    body: El,
    k: &Kit,
) -> El {
    col()
        .w_full()
        .gap(8.0)
        .key(format!("settings-section/{title}"))
        .child(
            row()
                .w_full()
                .gap(12.0)
                .items_end()
                .child(settings_section_heading(title, subtitle, k).grow(1.0).shrink().min_w(0.0))
                .children(action.map(|a| a.shrink_by(0.0))),
        )
        .child(body)
}

/// What a card says when it has no rows.
pub(in crate::ui) fn empty_row(message: &str, k: &Kit) -> El {
    row().w_full().px(CARD_PAD_X).py(14.0).child(
        text(message.to_owned()).font(small_prose(k)).color(k.c.text_muted).wrap(),
    )
}

/// Left and right inset of the rows of a card, which the lines between them start and end at.
const CARD_PAD_X: f32 = 14.0;

/// The narrowest a setting's description gets beside its control. With less, the control goes
/// under it.
const DESCRIPTION_W: f32 = 240.0;

pub(in crate::ui) fn settings_card(rows: Vec<El>, k: &Kit) -> El {
    let c = &k.c;
    let mut card = col()
        .w_full()
        .radius(k.radius.lg)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .clip_rounded(k.radius.lg);
    for (idx, item) in rows.into_iter().enumerate() {
        if idx > 0 {
            card = card.child(row().w_full().px(CARD_PAD_X).child(h_hairline(k)));
        }
        card = card.child(item);
    }
    card
}

pub(in crate::ui) fn settings_row(title: &str, desc: &str, control: El, k: &Kit) -> El {
    let c = &k.c;
    row()
        .w_full()
        .px(CARD_PAD_X)
        .py(11.0)
        .gap(12.0)
        .center_y()
        .flex_wrap()
        .child(
            col()
                .w(DESCRIPTION_W)
                .min_w(DESCRIPTION_W)
                .grow(1.0)
                .gap(2.0)
                .child(
                    text(title.to_owned())
                        .font(k.ty.ui_medium)
                        .color(c.text_base),
                )
                .child(
                    text(desc.to_owned())
                        .font(small_prose(k))
                        .color(c.text_muted)
                        .wrap(),
                ),
        )
        .child(control)
}

/// A row with a switch, which is called what the row is.
fn settings_switch(
    key: &'static str,
    title: &'static str,
    desc: &str,
    on: bool,
    toggle_it: fn(&mut AppState),
    k: &Kit,
) -> El {
    settings_row(title, desc, toggle(key, title, on, toggle_it, k), k)
}

fn card_list_row(
    key: String,
    leading: El,
    title_el: El,
    subtitle_el: Option<El>,
    trailing: El,
) -> El {
    row()
        .key(key)
        .w_full()
        .px(CARD_PAD_X)
        .py(10.0)
        .gap(10.0)
        .center_y()
        .child(leading)
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(title_el)
                .children(subtitle_el),
        )
        .child(trailing.shrink_by(0.0))
}

/// Compact environment pill switcher shown at the top of per-host Settings pages
/// (Providers, Projects, Access) when >1 environment is connected simultaneously.
fn settings_env_switcher(s: &AppState, k: &Kit) -> Option<El> {
    let live_envs: Vec<_> = s
        .connected_environment_summaries()
        .into_iter()
        .filter(|e| e.reach == crate::app::Reach::Live)
        .collect();
    if live_envs.len() <= 1 {
        return None;
    }
    let c = &k.c;
    let mut pills = row()
        .key("settings-env-switcher")
        .w_full()
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .child(
            text("Environment")
                .font(meta_medium_font(k))
                .color(c.text_faint),
        );
    for env in live_envs {
        let eid = env.environment_id.clone();
        let active = env.is_focused;
        pills = pills.child(
            row()
                .key(format!("settings-env-pick/{eid}"))
                .role("button")
                .label(env.label.clone())
                .h(26.0)
                .px(10.0)
                .gap(6.0)
                .center_y()
                .radius(13.0)
                .fill(if active { neutral_selection_fill(k) } else { c.layer_01 })
                .border(
                    1.0,
                    if active {
                        c.border_strong
                    } else {
                        c.border_weak
                    },
                )
                .hover_fill(c.layer_02)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut AppState| {
                    s.focus_environment(&eid, None);
                })
                .child(status_dot(c.success.fg))
                .child(
                    text(env.label)
                        .font(if active { k.ty.ui_medium } else { meta_font(k) })
                        .color(if active { c.text_strong } else { c.text_muted }),
                ),
        );
    }
    Some(pills)
}

/// Sessions, pairing codes and devices for the connected server.
fn access_tab(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let can_write = s.can("access:write");
    let device_row = |key: String, dot: Color, title: String, meta: String, trailing: El| {
        card_list_row(
            key,
            status_dot(dot),
            text(title).font(k.ty.ui_medium).color(c.text_base).truncate(),
            (!meta.is_empty())
                .then(|| text(meta).font(meta_font(k)).color(c.text_muted).truncate()),
            trailing,
        )
    };
    let mut page = col().w_full().gap(22.0);
    if let Some(switcher) = settings_env_switcher(s, k) {
        page = page.child(switcher);
    }

    // Devices asking to join come first: someone is waiting on them.
    let waiting: Vec<_> = s
        .auth_access
        .pairing_links
        .iter()
        .filter_map(|link| Some((link, link.connect_device_request.as_ref()?)))
        .collect();
    if !waiting.is_empty() {
        let rows = waiting
            .into_iter()
            .map(|(link, req)| {
                let label = req
                    .client
                    .as_ref()
                    .and_then(|m| m.label.as_deref())
                    .or(link.label.as_deref())
                    .unwrap_or("New device");
                let (approve, decline) = (link.id.clone(), link.id.clone());
                device_row(
                    format!("pending-dev-{}", link.id),
                    c.warning.fg,
                    label.to_owned(),
                    format!("Code {}", req.verification_code),
                    row()
                        .gap(6.0)
                        .child(
                            small_button("", "Decline", ButtonVariant::Outline)
                                .disabled(!can_write)
                                .on_press(move |s: &mut AppState| {
                                    s.revoke_pairing_link(decline.clone())
                                })
                                .build(k),
                        )
                        .child(
                            small_button("", "Approve", ButtonVariant::Contrast)
                                .disabled(!can_write)
                                .on_press(move |s: &mut AppState| {
                                    s.approve_connect_device(approve.clone())
                                })
                                .build(k),
                        ),
                )
            })
            .collect();
        page = page.child(settings_section(
            "Waiting for approval",
            Some("Approve a device only if the code matches the one it shows."),
            None,
            settings_card(rows, k),
            k,
        ));
    }

    // Pair a new device
    let mut pair = col()
        .w_full()
        .px(CARD_PAD_X)
        .py(12.0)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    TextInput::new(&s.pairing_label_input)
                        .width(None)
                        .placeholder("Device name")
                        .on_edit(|s: &mut AppState| &mut s.pairing_label_input)
                        .on_submit(|s: &mut AppState, _| s.create_pairing_code())
                        .build(&super::dialog_kit(k))
                        .key("pairing-label-input")
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .child(segmented(
                    "pairing-access",
                    &[
                        ("pairing-access-full", "Full access", false),
                        ("pairing-access-read", "Read-only", true),
                    ],
                    s.pairing_read_only,
                    |s, read_only, _| s.pairing_read_only = read_only,
                    k,
                ))
                .child(
                    Button::new("Create code")
                        .variant(ButtonVariant::Contrast)
                        .disabled(!can_write)
                        .on_press(|s: &mut AppState| s.create_pairing_code())
                        .build(k)
                        .key("mint-pairing-btn")
                        .shrink_by(0.0),
                ),
        );
    if let Some(created) = s.last_created_pairing.as_ref() {
        let credential = TextEdit::new(&created.credential);
        let cred_copy = created.credential.clone();
        pair = pair
            .child(
                text("Copy it now. It isn't shown again.").font(meta_font(k)).color(c.success.fg),
            )
            .child(
                TextInput::new(&credential)
                    .width(None)
                    .read_only(true)
                    .copy_button()
                    .on_action(move |s: &mut AppState, tx: &mut Tx| {
                        let _ = tx.copy_secret(
                            cred_copy.clone(),
                            std::time::Duration::from_secs(60),
                        );
                        s.set_notice_banner("Copied pairing code");
                    })
                    .build(&super::dialog_kit(k)),
            );
    }
    page = page.child(settings_section(
        "Pair a device",
        Some("A code works once."),
        None,
        settings_card(vec![pair], k),
        k,
    ));

    // Sessions
    let sessions = &s.auth_access.client_sessions;
    let others = sessions.iter().any(|sess| !sess.current);
    let mut rows: Vec<El> = sessions
        .iter()
        .map(|sess| {
            let id = sess.session_id.clone();
            let meta = [
                Some(sentence_case(&sess.client.device_type)),
                sess.client.os.clone(),
                sess.client.ip_address.clone(),
                sess.proof_key_thumbprint
                    .as_ref()
                    .filter(|_| !sess.current)
                    .map(|_| "Device-bound key (revoking ends all sessions for this key)".to_owned()),
            ]
            .into_iter()
            .flatten()
            .filter(|part| !part.trim().is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
            device_row(
                format!("sess-{}", sess.session_id),
                if sess.connected { c.success.fg } else { c.border_base },
                sess.client.label.clone().unwrap_or_else(|| sess.subject.clone()),
                meta,
                if sess.current {
                    meta_text("This device", k)
                } else {
                    small_button("", "Revoke", ButtonVariant::Outline)
                        .disabled(!can_write)
                        .on_press(move |s: &mut AppState| s.revoke_client_session(id.clone()))
                        .build(k)
                },
            )
        })
        .collect();
    if rows.is_empty() {
        rows.push(empty_row(
            if s.connection.is_live() {
                "No sessions to show. Your access may not include them."
            } else {
                "Connect to a server to see who's signed in."
            },
            k,
        ));
    }
    page = page.child(settings_section(
        "Sessions",
        None,
        others.then(|| {
            if s.confirming_revoke_others {
                // Cancel takes the right-hand slot where "Revoke all others" sat so an accidental
                // double-click cannot confirm revoking every other session.
                row()
                    .key("settings-revoke-confirmation")
                    .gap(6.0)
                    .child(
                        small_button(
                            "settings-confirm-revoke",
                            "Confirm revoke all",
                            ButtonVariant::Danger,
                        )
                        .disabled(!can_write)
                        .on_press(|s: &mut AppState| {
                            if std::mem::take(&mut s.confirming_revoke_others)
                                && s.can("access:write")
                            {
                                s.revoke_other_clients();
                            }
                        })
                        .build(k),
                    )
                    .child(
                        small_button("settings-cancel-revoke", "Cancel", ButtonVariant::Neutral)
                            .on_press(|s: &mut AppState| s.confirming_revoke_others = false)
                            .build(k),
                    )
            } else {
                small_button("revoke-other-sessions", "Revoke all others", ButtonVariant::Danger)
                    .disabled(!can_write)
                    .on_press(|s: &mut AppState| s.confirming_revoke_others = true)
                    .build(k)
            }
        }),
        settings_card(rows, k),
        k,
    ));

    if !s.guest_shares.is_empty() || s.guest_shares_error.is_some() {
        let can_revoke = s.can_revoke_guest_link();
        let rows: Vec<El> = if let Some(err) = s.guest_shares_error.as_deref() {
            vec![
                row()
                    .key("settings-shared-threads-error")
                    .w_full()
                    .px(CARD_PAD_X)
                    .py(12.0)
                    .child(text(err.to_owned()).font(small_prose(k)).color(c.danger.fg).wrap()),
            ]
        } else {
            s.guest_shares
                .iter()
                .map(|share| {
                    let tid_open = share.thread_id.clone();
                    let tid_stop = share.thread_id.clone();
                    let sid_stop = share.share_id.clone();
                    let title = if share.title.trim().is_empty() {
                        "Untitled thread".to_owned()
                    } else {
                        share.title.clone()
                    };
                    let meta = match share
                        .guest_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|n| !n.is_empty())
                    {
                        Some(name) => format!("{name} is a guest"),
                        None => "Guest link active".to_owned(),
                    };
                    let revoking = s.revoking_guest_shares.contains(&share.thread_id);
                    let dot = if share.guest_name.is_some() {
                        c.success.fg
                    } else {
                        c.info.fg
                    };
                    card_list_row(
                        format!("settings-shared-thread/{}", share.thread_id),
                        status_dot(dot),
                        row()
                            .key(format!("settings-shared-thread-open/{}", share.thread_id))
                            .role("button")
                            .label(format!("Open shared thread: {title}"))
                            .cursor(Cursor::Pointer)
                            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                s.close_modals();
                                s.select_thread(tid_open.clone());
                                s.apply_pending_layout_effects(tx);
                            })
                            .child(
                                text(title)
                                    .font(k.ty.ui_medium)
                                    .color(c.text_base)
                                    .truncate(),
                            ),
                        Some(text(meta).font(meta_font(k)).color(c.text_muted).truncate()),
                        small_button(
                            format!("settings-stop-sharing/{}", share.thread_id),
                            if revoking { "Stopping…" } else { "Stop sharing" },
                            ButtonVariant::Outline,
                        )
                        .disabled(!can_revoke || revoking)
                        .on_press(move |s: &mut AppState| {
                            s.revoke_guest_share_entry(&tid_stop, &sid_stop);
                        })
                        .build(k),
                    )
                })
                .collect()
        };
        page = page.child(settings_section(
            "Shared threads",
            Some("Threads with an active guest link on this server."),
            None,
            settings_card(rows, k),
            k,
        ));
    }

    if !s.auth_access.connect_devices.is_empty() {
        let rows = s
            .auth_access
            .connect_devices
            .iter()
            .map(|dev| {
                let id = dev.proof_key_thumbprint.clone();
                let label = dev.client.as_ref().and_then(|m| m.label.as_deref());
                device_row(
                    format!("cdev-{}", dev.proof_key_thumbprint),
                    c.success.fg,
                    label.unwrap_or("T3 Connect device").to_owned(),
                    format!("Code {}", dev.verification_code),
                    small_button("", "Revoke", ButtonVariant::Outline)
                        .disabled(!can_write)
                        .on_press(move |s: &mut AppState| s.revoke_connect_device(id.clone()))
                        .build(k),
                )
            })
            .collect();
        page = page.child(settings_section(
            "Trusted devices",
            Some("They can connect through T3 Connect without a new code."),
            None,
            settings_card(rows, k),
            k,
        ));
    }

    if !s.peer_links.is_empty() {
        let rows = s
            .peer_links
            .iter()
            .map(|peer| {
                let color =
                    if peer.status == "reachable" { c.success.fg } else { c.warning.fg };
                device_row(
                    format!("peer-{}", peer.environment_id),
                    color,
                    peer.label.clone(),
                    sentence_case(&peer.access),
                    meta_text(sentence_case(&peer.status), k),
                )
            })
            .collect();
        page = page.child(settings_section(
            "Linked servers",
            None,
            None,
            settings_card(rows, k),
            k,
        ));
    }

    // What this session may do
    let scopes = s.auth_session.effective_scopes();
    let granted = if scopes.is_empty() {
        empty_row(
            if !s.connection.is_live() {
                "Connect to a server to see what you can do there."
            } else if s.auth_session.authenticated {
                "The server didn't say what this session can do."
            } else {
                "This server doesn't ask you to sign in, so you can do everything."
            },
            k,
        )
    } else {
        row().w_full().px(CARD_PAD_X).py(12.0).gap(6.0).flex_wrap().children(scopes.into_iter().map(
            |scope| {
                Badge::new(scope.to_string()).variant(BadgeVariant::Neutral).mono().build(k)
            },
        ))
    };
    let method = s.auth_session.session_method.as_deref().filter(|m| !m.trim().is_empty());
    page.child(settings_section(
        "Your permissions",
        None,
        method.map(|m| meta_text(format!("Signed in with {}", m.replace(['-', '_'], " ")), k)),
        settings_card(vec![granted], k),
        k,
    ))
}

/// Height of the bar over a settings page, and of the search over the list of pages beside it.
const HEADER_H: f32 = 48.0;

/// Height of the window's title bar, where macOS draws the traffic lights over the content.
const TITLE_BAR_H: f32 = 48.0;

/// Left and right inset shared by the settings header and the page below it.
const PANE_PAD_X: f32 = 28.0;

/// What goes over the window behind settings. When little of the window shows around the dialog,
/// what's left is slivers of text and controls, so they fade further than a full view would.
fn scrim((win_w, win_h): (f32, f32), (modal_w, modal_h): (f32, f32), k: &Kit) -> Color {
    let spare = ((win_w - modal_w) / 2.0).min((win_h - modal_h) / 2.0);
    let scrim = k.c.scrim;
    if spare < 60.0 { scrim.alpha((scrim.a * 1.45).min(1.0)) } else { scrim }
}

/// Settings' `(width, height, top)`: full size when the window has room, otherwise shrunk to
/// stay below the title bar and inside the window.
fn settings_frame((win_w, win_h): (f32, f32)) -> (f32, f32, f32) {
    let w = (win_w - 32.0).min(920.0);
    let h = (win_h - TITLE_BAR_H - 16.0).min(620.0);
    (w, h, ((win_h - h) / 2.0).max(TITLE_BAR_H))
}

type Shortcuts = &'static [(&'static [&'static str], &'static str)];
const GROUPS: [(&str, Shortcuts); 5] = [
    (
        "Threads",
        &[
            (&["⌘N", "⇧⌘N"], "New work over any tab (start in background or open)"),
            (&["⇧⌘O"], "New thread in a project you choose"),
            (&["⌥⌘N"], "New thread without a project, where the server allows it"),
            (&["⇧⌘F"], "Search threads and messages"),
            (&["⌘F"], "Find in this thread, focused Files or Diff, pull requests and issues, or Settings"),
            (&["⌘G", "⇧⌘G"], "Next and previous match in thread, file, or diff Find"),
            (&["⌘[", "⌘]"], "Back and forward between visited threads, pages, and Hub sheets"),
            (&["⇧⌘[", "⇧⌘]", "⌃⇧Tab", "⌃Tab"], "Previous and next thread in the list"),
            (&["⇧⌘P"], "Pin or unpin this thread"),
            (&["⇧⌘S"], "Settle or reopen this thread"),
            (&["⇧⌘U"], "Mark this thread unread or read"),
            (&["⌥⌘↑", "⌥⌘↓"], "Move this thread up or down the list"),
            (&["⇧⌘C"], "Copy the active PR, issue, browser URL, file path, or thread ID"),
            (&["⇧⌘K"], "Copy the active pull request's #number"),
            (&["⌘Z", "⇧⌘Z"], "Undo or redo the last sidebar thread change"),
        ],
    ),
    (
        "Composer",
        &[
            (&["⇧⌘M", "⇧⌘E"], "Choose a model and reasoning effort"),
            (&["⇧⌘↑", "⇧⌘↓", "⌘1–⌘9"], "Switch provider or jump to a model while the model picker is open"),
            (&["⌃⇧,", "⌃⇧."], "Decrease or increase reasoning effort"),
            (&["#"], "Mention a pull request"),
            (&["⇧⌘A"], "Switch between Build and Plan"),
            (&["⌘↩"], "Queue the message after the current run"),
            (&["⇧⌘↩", "⌃↩"], "Steer or start the first queued message"),
            (&["⌥↑"], "Edit the last queued message from the start of the composer"),
            (&["⌘S"], "Stash the current draft, or open saved stashes"),
            (&["⇧⌘D"], "Start or stop voice dictation"),
            (&["⇧⌘X"], "Switch a draft between Local and Worktree"),
            (&["⇧⌘G"], "Choose a branch when Find isn't open"),
            (&["⇧⌘H"], "Switch environment"),
            (&["⌘B", "⌘I", "⇧⌘X", "⌘E"], "Bold, italic, strikethrough, or inline code in the composer"),
            (&["/"], "Slash commands, such as /ui, /side, /fork and /clear"),
        ],
    ),
    (
        "Panels",
        &[
            (&["⌘B"], "Show or hide the thread list"),
            (&["⌥⌘B"], "Show or hide the right panel"),
            (&["⌥⌘E"], "Maximize or restore the right panel"),
            (&["⌘T"], "Open the + menu in the right panel (or new browser tab while focused)"),
            (&["⌘D", "⌘5"], "Diff"),
            (&["⌘P"], "Open a file by name"),
            (&["⌘6"], "Files"),
            (&["⇧⌘J"], "Browser"),
            (&["⌘J"], "Terminals"),
            (&["⌘N"], "New terminal, while one has the keyboard"),
            (&["⌘K"], "Clear terminal, while one has the keyboard"),
            (&["⇧⌘[", "⇧⌘]"], "Previous and next terminal, while one has the keyboard"),
            (&["⇧⌘B"], "Thread details"),
            (&["⌘W"], "Close the focused terminal or panel tab"),
            (&["⇧⌘T"], "Reopen the panel tab you closed"),
            (&["⌘S"], "Save the file you're editing"),
            (&["⌘O"], "Open the project in your editor"),
        ],
    ),
    (
        "Pages",
        &[
            (&["⌘1"], "Hub"),
            (&["⌘2"], "Pull requests and issues"),
            (&["⌘3"], "Automations"),
            (&["⌘4", "⌘U"], "Usage"),
            (&["⇧⌘1", "⇧⌘2", "⌥⌘3", "⌥⌘4"], "Usage range of 24 hours, 7 days, 30 days or 90 days"),
            (&["C", "T", "A", "L"], "Usage cost, tokens, activity or limits"),
            (&["J", "K"], "Next and previous pull request or issue"),
            (&["O"], "Open the pull request's linked thread"),
            (&["↩"], "Write the agent's prompt for the open pull request, for you to send"),
            (&["⌘↩"], "Start an agent on the open pull request, in the background"),
        ],
    ),
    (
        "App",
        &[
            (&["⌘K"], "Search the command palette for commands, threads, pull requests and issues"),
            (&["Tab", "⇧Tab"], "Change what the search covers"),
            (&["⇧⌘I"], "Approvals inbox: what waits on you, in every thread"),
            (&["⇧⌘,"], "Connect to a server"),
            (&["⌘,"], "Settings"),
            (&["⌥⌘A"], "Open Themes & Customizations"),
            (&["⌥⇧⌘A"], "Switch between light and dark, or a one-sided theme and r3's own"),
            (&["⌥⇧⌘U"], "Turn your customizations of r3 off or on"),
            (&["⌘Z", "⌘↩"], "Undo the last stroke or save the image annotation"),
            (&["Esc"], "Stop voice dictation, clear Settings search, or close what's open"),
            (&["Esc ×2"], "Stop the current run when the composer is empty"),
        ],
    ),
];

/// When r3 sends system notifications, and what macOS makes of that.
fn notification_settings(s: &AppState, k: &Kit) -> El {
    use rune_notify::Permission;
    let when = s.persisted.alert_when;
    let mut rows = vec![settings_row(
        "Notify me",
        match when {
            AlertWhen::Never => "r3 stays quiet. Its Dock icon still counts the threads that need you.",
            AlertWhen::NeedsYou => "While r3 is in the background, when a thread asks for something or fails.",
            AlertWhen::Always => {
                "While r3 is in the background, when a thread finishes, asks for something or fails."
            }
        },
        segmented(
            "settings-alert-when",
            &[
                ("settings-alert-never", "Never", AlertWhen::Never),
                ("settings-alert-needs-you", "When needed", AlertWhen::NeedsYou),
                ("settings-alert-always", "Also when finished", AlertWhen::Always),
            ],
            when,
            |s, when, _| s.set_alert_when(when),
            k,
        ),
        k,
    )];
    if when != AlertWhen::Never {
        match s.alerts.permission {
            Some(Permission::Denied) => rows.push(settings_row(
                "Blocked by macOS",
                "Allow notifications from r3 in System Settings to see them.",
                small_button("settings-alert-system", "Open System Settings", ButtonVariant::Outline)
                    .on_press(AppState::open_alert_settings)
                    .build(k),
                k,
            )),
            Some(Permission::Unavailable) => rows.push(settings_row(
                "Only in the app",
                "macOS shows notifications from r3.app, and this r3 was started without it.",
                el(),
                k,
            )),
            _ => {}
        }
        rows.push(settings_row(
            "Play a sound",
            "The sound macOS uses for notifications.",
            toggle(
                "settings-alert-sound",
                "Play a sound",
                s.persisted.alert_sound,
                AppState::toggle_alert_sound,
                k,
            ),
            k,
        ));
    }
    settings_section("Notifications", None, None, settings_card(rows, k), k)
}

struct SettingMatch {
    tab: SettingsTab,
    title: String,
    target: String,
}

/// Index actions and setting names, never credential fields or the contents of inputs.
fn setting_matches(s: &AppState) -> Vec<SettingMatch> {
    use SettingsTab::*;
    let query = s.settings_search.text.trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let look = &s.custom.look.spec;
    let appearance = if look.current_theme().only().is_some() && look.theme.is_some() {
        "settings-theme-side"
    } else {
        "settings-theme-mode"
    };
    let mut matches = Vec::new();
    let mut add = |tab, title: &str, keywords: &str, target: &str| {
        let name = title.to_lowercase();
        let terms = format!("{tab:?} {title} {keywords}").to_lowercase();
        if query.split_whitespace().all(|word| terms.contains(word)) {
            let rank = if name == query || format!("{tab:?}").eq_ignore_ascii_case(&query) {
                0
            } else if name.contains(&query) {
                1
            } else {
                2
            };
            matches.push((rank, SettingMatch { tab, title: title.to_owned(), target: target.to_owned() }));
        }
    };
    for (tab, title, synonyms, target) in [
        (General, "Reconnect on launch", "startup auto connect last server", "toggle-auto-connect"),
        (General, "Updates after waking", "wake daily weekly recap overnight", "toggle-wake-recaps"),
        (General, "On-device voice dictation only", "speech microphone privacy apple servers audio", "settings-dictation-on-device"),
        (General, "Quit with ⌘Q", "hold press twice double click direct confirmation", "settings-quit-mode"),
        (General, "Close to menu bar", "tray menu bar close window background hide", "settings-keep-running-in-tray"),
        (General, "Notify me", "notifications alerts banner finished done needs me approval permission", "settings-alert-when"),
        (General, "Play a sound", "notifications alerts sound", "settings-alert-sound"),
        (General, "Group threads by", "sidebar thread list activity project folders", "settings-sidebar-mode"),
        (General, "Keep running threads at the bottom", "working shelf sidebar thread list", "settings-working-shelf"),
        (General, "Fold background updates", "timeline chat subagent pull request monitor wake collapse", "settings-fold-bg-updates"),
        (General, "Start in", "new threads project folder worktree branch default", "settings-default-worktree"),
        (General, "Permissions", "new threads full access supervised commands edits default", "settings-default-runtime"),
        (General, "Allow full access for scheduled tasks", "scheduled tasks automations github full access permissions unattended webhook", "settings-scheduled-tasks-full-access"),
        (Customize, "Change r3", "ask agent interface ui", "custom-ask-input"),
        (Customize, "Theme", "appearance new themes font colors", "settings-section/Theme"),
        (Customize, "Light or dark", "appearance theme system follow mac", appearance),
        (Customize, "Chat text", "compact comfortable size density spacing", "settings-chat-text"),
        (Customize, "Use my customizations", "disable enable turn off", "custom-toggle"),
        (Customize, "In use", "layout rules panels remove reset undo", "settings-section/In use"),
        (Customize, "What panels may do", "panel permissions ask first full access", "custom-access"),
        (Customize, "History", "undo restore changes", "settings-section/History"),
        (Customize, "Files", "ui.json panels copy path open folder", "settings-section/Files"),
        (Providers, "Providers", "models claude codex cursor gemini opencode refresh auth sign in update", "settings-section/Providers"),
        (Providers, "MCP servers", "mcp tools model context protocol servers", "settings-section/MCP servers"),
        (Projects, "Projects", "repositories folders workspace paths add remove", "settings-section/Projects"),
        (Connections, "Local environment", "this computer local server toggle remote only", "settings-local-env-toggle"),
        (Connections, "Environments", "map list routes failover peer links machines add", "settings-section/Environments"),
        (Connections, "Server", "host environment switch connect", "settings-open-connect"),
        (Connections, "T3 Connect", "relay cloud account sign in manage", "settings-cloud-account"),
        (Connections, "T3 Connect on this host", "enable link cloud", "settings-host-link"),
        (Connections, "Publish T3 Connect activity", "privacy relay live activities notifications", "settings-t3-connect-activity"),
        (Connections, "Host settings", "fast worktree checkout keep awake browser access guest sharing review guides auto update providers", "settings-section/Host settings"),
        (Connections, "Storage & database", "cleanup storage reclaim database space vacuum", "settings-section/Storage & database"),
        (Access, "Waiting for approval", "approve device", "settings-section/Waiting for approval"),
        (Access, "Pair a device", "security pairing code create", "pairing-label-input"),
        (Access, "Sessions", "client revoke all others", "settings-section/Sessions"),
        (Access, "Shared threads", "guest link active stop sharing revoke", "settings-section/Shared threads"),
        (Access, "Trusted devices", "revoke connect", "settings-section/Trusted devices"),
        (Access, "Linked servers", "peer links", "settings-section/Linked servers"),
        (Access, "Your permissions", "scopes security signed in", "settings-section/Your permissions"),
        (About, "r3", "version rune ghostty native desktop client", "settings-version"),
        (About, "T3 Code server", "version update check npm release", "settings-server-version"),
        (About, "License", "MIT trademarks", "settings-license"),
    ] {
        let shown = match target {
            "settings-alert-sound" => s.persisted.alert_when != AlertWhen::Never,
            "custom-toggle" => s.custom.off || !s.custom.doc.is_plain(),
            "settings-section/History" => !s.custom.history.is_empty(),
            "settings-section/Files" => s.custom.store().is_some(),
            "settings-section/MCP servers" => !s.server_settings.mcp_servers.is_empty(),
            "settings-section/Host settings" | "settings-section/Storage & database" => {
                s.connection.is_live()
            }
            "settings-host-link" => s.connection.is_live() && s.host_cloud_link_state.is_some(),
            "settings-section/Waiting for approval" => s.auth_access.pairing_links.iter()
                .any(|link| link.connect_device_request.is_some()),
            "settings-section/Shared threads" => !s.guest_shares.is_empty() || s.guest_shares_error.is_some(),
            "settings-section/Trusted devices" => !s.auth_access.connect_devices.is_empty(),
            "settings-section/Linked servers" => !s.peer_links.is_empty(),
            _ => true,
        };
        if shown {
            add(tab, title, synonyms, target);
        }
    }
    let spec = &s.custom.doc.spec;
    for name in spec.themes.keys() {
        add(Customize, name, "theme", &format!("settings-theme/{name}"));
    }
    for (id, panel) in &spec.panels {
        add(Customize, panel.title(id), "panel", &format!("custom-remove-panel/{id}"));
    }
    for id in spec.rules.keys() {
        add(Customize, id, "rule", &format!("custom-remove-rule/{id}"));
    }
    for (keys, command) in &spec.shortcuts {
        add(Customize, keys, &format!("shortcut {command}"), &format!("custom-remove-shortcut/{keys}"));
    }
    for (i, p) in s.providers.iter().enumerate() {
        let models = p.models.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(" ");
        add(Providers, p.label(), &models, &format!("settings-provider-{i}"));
    }
    for (i, p) in s.projects.iter().enumerate().filter(|(_, p)| p.archived_at.is_none()) {
        add(Projects, &p.title, &p.workspace_root, &format!("settings-project-{i}"));
    }
    for (group, rows) in GROUPS {
        for (i, (keys, action)) in rows.iter().enumerate() {
            let terms = format!("{group} shortcuts keyboard hotkeys {}", keys.join(" "));
            add(Keybindings, action, &terms, &format!("settings-key/{group}/{i}"));
        }
    }
    matches.sort_by_key(|(rank, _)| *rank);
    matches.into_iter().map(|(_, hit)| hit).collect()
}

impl AppState {
    pub fn clear_settings_search(&mut self, tx: &mut Tx) {
        self.settings_search = TextEdit::new("");
        tx.focus("settings-search-input", false);
    }

    fn show_setting(&mut self, tab: SettingsTab, target: &str, tx: &mut Tx) {
        self.confirming_revoke_others = false;
        self.settings_tab = tab;
        tx.scroll_center_in_instant("settings-content-scroll", target);
    }

    fn first_setting(&mut self, tx: &mut Tx) {
        if let Some(hit) = setting_matches(self).first() {
            self.show_setting(hit.tab, &hit.target, tx);
        }
    }
}

pub(super) fn mount_settings(
    s: &AppState,
    k: &Kit,
    window: (f32, f32),
    layer: &mut Vec<El>,
) {
    if s.active_modal != ActiveModal::Settings {
        return;
    }
    let c = &k.c;

    let section_title = match s.settings_tab {
        SettingsTab::General => "General",
        SettingsTab::Customize => "Customize",
        SettingsTab::Keybindings => "Keybindings",
        SettingsTab::Providers => "Providers",
        SettingsTab::Projects => "Projects",
        SettingsTab::Connections => "Connections",
        SettingsTab::Access => "Access",
        SettingsTab::About => "About",
    };

    let tab_content = match s.settings_tab {
        SettingsTab::General => {
            let by_project = s.boring_sidebar_enabled;
            let startup = settings_card(
                vec![
                    settings_switch(
                        "toggle-auto-connect",
                        "Reconnect on launch",
                        "Open the last server you used.",
                        s.persisted.auto_connect_on_startup,
                        AppState::toggle_auto_connect_on_startup,
                        k,
                    ),
                    settings_switch(
                        "toggle-wake-recaps",
                        "Updates after waking",
                        "Offer a daily update after an overnight break. Include a weekly recap on the first morning back.",
                        s.persisted.show_wake_recaps,
                        AppState::toggle_wake_recaps,
                        k,
                    ),
                    settings_switch(
                        "settings-dictation-on-device",
                        "On-device voice dictation only",
                        "Keep macOS dictation audio on this Mac instead of sending it to Apple servers.",
                        s.persisted.dictation_on_device_only,
                        AppState::toggle_dictation_on_device_only,
                        k,
                    ),
                    settings_row(
                        "Quit with ⌘Q",
                        "Holding or pressing twice guards against quitting by accident.",
                        segmented(
                            "settings-quit-mode",
                            &QuitConfirmationMode::ALL.map(|mode| {
                                let key = match mode {
                                    QuitConfirmationMode::Hold => "settings-quit-hold",
                                    QuitConfirmationMode::DoubleClick => "settings-quit-twice",
                                    QuitConfirmationMode::Direct => "settings-quit-direct",
                                };
                                (key, mode.label(), mode)
                            }),
                            s.persisted.quit_confirmation_mode,
                            |s, mode, _| s.set_quit_confirmation_mode(mode),
                            k,
                        ),
                        k,
                    ),
                    settings_switch(
                        "settings-keep-running-in-tray",
                        "Close to menu bar",
                        "Closing the window hides r3 to the menu bar instead of quitting. Quit with ⌘Q or from the menu bar.",
                        s.persisted.keep_running_in_tray,
                        AppState::toggle_keep_running_in_tray,
                        k,
                    ),
                ],
                k,
            );

            let sidebar = settings_card(
                vec![
                    settings_row(
                        "Group threads by",
                        if by_project {
                            "Threads sit in a folder for each project."
                        } else {
                            "One list with the newest activity first, and a project filter."
                        },
                        segmented(
                            "settings-sidebar-mode",
                            &[
                                ("settings-sidebar-activity", "Activity", false),
                                ("settings-sidebar-project", "Project", true),
                            ],
                            by_project,
                            |s, by_project, _| {
                                if s.boring_sidebar_enabled != by_project {
                                    s.toggle_boring_sidebar();
                                }
                            },
                            k,
                        ),
                        k,
                    ),
                    settings_row(
                        "Keep running threads at the bottom",
                        if by_project {
                            "Switch to Activity grouping to move running threads to the bottom."
                        } else {
                            "Finished threads and ones that need you stay on top."
                        },
                        toggle(
                            "settings-working-shelf",
                            "Keep running threads at the bottom",
                            s.working_shelf_enabled,
                            AppState::toggle_working_shelf_enabled,
                            k,
                        ).disabled(by_project),
                        k,
                    ),
                ],
                k,
            );

            let conversations = settings_card(
                vec![
                    settings_switch(
                        "toggle-master-home-mode",
                        "Open Hub on launch",
                        "Start directly in Hub (⌘1) with your live stream and inline Needs You actions.",
                        s.persisted.master_home_mode,
                        AppState::toggle_master_home_mode,
                        k,
                    ),
                    settings_switch(
                        "settings-fold-bg-updates",
                        "Fold background updates",
                        "Fold short subagent and pull request updates once a newer reply replaces them.",
                        s.persisted.fold_background_updates,
                        AppState::toggle_fold_background_updates,
                        k,
                    ),
                    settings_row(
                        "Usage status bar",
                        "Show the bottom usage and quota target bar. When off, a compact usage pill appears beside Usage in the top bar.",
                        toggle(
                            "toggle-usage-status-bar",
                            "Usage status bar",
                            s.persisted.show_usage_status_bar,
                            AppState::toggle_usage_status_bar,
                            k,
                        ),
                        k,
                    ),
                ],
                k,
            );

            let new_threads = settings_card(
                vec![
                    settings_row(
                        "Start in",
                        "A worktree is a separate copy of the repository with its own branch.",
                        segmented(
                            "settings-default-worktree",
                            &[
                                ("settings-start-project", "Project folder", false),
                                ("settings-start-worktree", "New worktree", true),
                            ],
                            s.new_thread_worktree,
                            |s, worktree, _| s.set_new_thread_worktree(worktree),
                            k,
                        ),
                        k,
                    ),
                    settings_row(
                        "Permissions",
                        "Supervised threads ask before they run commands or edit files.",
                        segmented(
                            "settings-default-runtime",
                            &[
                                ("settings-runtime-supervised", "Supervised", true),
                                ("settings-runtime-full", "Full access", false),
                            ],
                            s.new_thread_runtime_mode != "full-access",
                            |s, supervised, _| s.set_new_thread_supervised(supervised),
                            k,
                        ),
                        k,
                    ),
                ],
                k,
            );

            let scheduled_tasks = settings_card(
                vec![settings_row(
                    "Allow full access",
                    if s.persisted.scheduled_tasks_allow_full_access {
                        "GitHub automation setup and new scheduled tasks run unattended with full access, without asking before running commands or editing files."
                    } else {
                        "GitHub automation setup uses restricted access by default. Turn on so GitHub and new scheduled tasks can run commands unattended with full access."
                    },
                    toggle(
                        "settings-scheduled-tasks-full-access",
                        "Allow full access for scheduled tasks",
                        s.persisted.scheduled_tasks_allow_full_access,
                        AppState::toggle_scheduled_tasks_allow_full_access,
                        k,
                    ),
                    k,
                )],
                k,
            );

            col()
                .w_full()
                .gap(22.0)
                .child(settings_section("Launch and quit", None, None, startup, k))
                .child(notification_settings(s, k))
                .child(settings_section("Thread list", None, None, sidebar, k))
                .child(settings_section("Conversations", None, None, conversations, k))
                .child(settings_section(
                    "New threads",
                    Some("Changing these on a draft changes them here too."),
                    None,
                    new_threads,
                    k,
                ))
                .child(settings_section(
                    "Scheduled tasks",
                    Some("Permissions for unattended automations, including GitHub → Hub."),
                    None,
                    scheduled_tasks,
                    k,
                ))
        }
        SettingsTab::Customize => crate::ui::custom::page::customize_settings(s, k),
        SettingsTab::Keybindings => {
            col().w_full().gap(22.0).children(GROUPS.into_iter().map(|(title, shortcuts)| {
                let rows = shortcuts
                    .iter()
                    .enumerate()
                    .map(|(index, (keys, does))| {
                        row()
                            .key(format!("settings-key/{title}/{index}"))
                            .w_full()
                            .px(CARD_PAD_X)
                            .py(8.0)
                            .gap(12.0)
                            .center_y()
                            .child(
                                text(*does)
                                    .grow(1.0)
                                    .shrink()
                                    .min_w(0.0)
                                    .font(k.ty.ui)
                                    .color(c.text_base)
                                    .wrap(),
                            )
                            .child(
                                row()
                                    .gap(5.0)
                                    .shrink_by(0.0)
                                    .children(keys.iter().map(|keys| key_cap(*keys, k))),
                            )
                    })
                    .collect();
                settings_section(title, None, None, settings_card(rows, k), k)
                    .key(format!("settings-keys/{title}"))
            }))
        }
        SettingsTab::Providers => {
            let can_manage = s.connection.is_live() && s.can("providers:manage");
            let mut provider_rows: Vec<El> = Vec::new();
            for (idx, p) in s.providers.iter().enumerate() {
                let health = p.health();
                let problem = p.problem();
                let preview_models: String = p
                    .models
                    .iter()
                    .take(4)
                    .map(|m| m.name.as_str())
                    .collect::<Vec<_>>()
                    .join(" · ");
                let models = match p.models.len() {
                    1 => "1 model".to_owned(),
                    n => format!("{n} models"),
                };
                let mut title_row = row()
                    .gap(7.0)
                    .center_y()
                    .child(text(p.label().to_owned()).font(k.ty.ui_medium).color(c.text_base))
                    .child(text(models).font(meta_font(k)).color(c.text_faint));
                if let Some(ver) = p.effective_version() {
                    title_row = title_row.child(
                        text(format!("v{}", ver.trim_start_matches('v')))
                            .font(meta_font(k))
                            .color(c.text_faint),
                    );
                }

                let auth_state = s.provider_auth_states.get(&p.instance_id);
                let mut subtitle_lines: Vec<El> = Vec::new();
                if let Some(why) = problem {
                    subtitle_lines.push(
                        text(why)
                            .key(format!("settings-provider-problem/{}", p.instance_id))
                            .selectable(true)
                            .font(small_prose(k))
                            .color(c.text_muted)
                            .wrap(),
                    );
                } else if !preview_models.is_empty() {
                    subtitle_lines.push(
                        text(preview_models).font(meta_font(k)).color(c.text_muted).truncate(),
                    );
                }
                if let Some(auth_st) = auth_state {
                    let mut auth_line = row().gap(8.0).center_y().flex_wrap();
                    let note = auth_st
                        .message
                        .as_deref()
                        .filter(|m| !m.trim().is_empty())
                        .or_else(|| {
                            (auth_st.phase == "waiting")
                                .then_some("Finish signing in in your browser.")
                        });
                    if let Some(msg) = note {
                        auth_line = auth_line.child(
                            text(msg.to_owned())
                                .font(meta_font(k))
                                .color(if auth_st.phase == "failed" {
                                    c.danger.fg
                                } else {
                                    c.text_muted
                                })
                                .wrap(),
                        );
                    }
                    if let Some(crate::protocol::ProviderAuthInteraction::DeviceCode {
                        user_code,
                        ..
                    }) = auth_st.interaction.as_ref()
                        && !user_code.trim().is_empty()
                    {
                        auth_line = auth_line.child(
                            text(format!("Code: {user_code}"))
                                .font(k.ty.mono)
                                .color(c.text_strong),
                        );
                    }
                    let auth_url = auth_st.effective_url();
                    if let Some(url) = auth_url {
                        let url_open = url.to_owned();
                        auth_line = auth_line.child(
                            small_button(
                                format!("settings-provider-auth-open/{}", p.instance_id),
                                "Open sign-in",
                                ButtonVariant::Ghost,
                            )
                            .on_press(move |_: &mut AppState| {
                                crate::app::open_external_url(&url_open);
                            })
                            .build(k),
                        );
                    }
                    if auth_st.is_active() {
                        let id_cancel = p.instance_id.clone();
                        auth_line = auth_line.child(
                            small_button(
                                format!("settings-provider-auth-cancel/{}", p.instance_id),
                                "Cancel",
                                ButtonVariant::Ghost,
                            )
                            .on_press(move |s: &mut AppState| s.cancel_provider_auth(&id_cancel))
                            .build(k),
                        );
                    }
                    if note.is_some() || auth_url.is_some() || auth_st.is_active() {
                        subtitle_lines.push(auth_line);
                    }
                }
                let subtitle_el = if subtitle_lines.is_empty() {
                    None
                } else if subtitle_lines.len() == 1 {
                    subtitle_lines.pop()
                } else {
                    Some(col().w_full().gap(4.0).children(subtitle_lines))
                };

                let mut trailing = row().gap(8.0).center_y();
                let updating = s.updating_providers.contains(&p.instance_id)
                    || p.update_state
                        .as_ref()
                        .is_some_and(|st| matches!(st.status.as_str(), "queued" | "running"));
                if p.can_update_cli() || updating {
                    let id_upd = p.instance_id.clone();
                    let upd_label = if updating {
                        "Updating…".to_owned()
                    } else if let Some(latest) = p
                        .version_advisory
                        .as_ref()
                        .and_then(|adv| adv.latest_version.as_deref())
                    {
                        format!("Update ({latest})")
                    } else {
                        "Update".to_owned()
                    };
                    trailing = trailing.child(
                        small_button(
                            format!("settings-provider-update/{}", p.instance_id),
                            upd_label,
                            ButtonVariant::Outline,
                        )
                        .disabled(!can_manage || updating)
                        .on_press(move |s: &mut AppState| s.update_provider_cli(&id_upd))
                        .build(k),
                    );
                }

                let can_auth = p.setup.as_ref().is_some_and(|st| st.can_authenticate);
                let auth_busy = s.provider_auth_busy.contains(&p.instance_id);
                if can_auth && p.is_signed_out() {
                    let id_in = p.instance_id.clone();
                    trailing = trailing.child(
                        small_button(
                            format!("settings-provider-signin/{}", p.instance_id),
                            if auth_busy { "Signing in…" } else { "Sign in" },
                            ButtonVariant::Contrast,
                        )
                        .disabled(!can_manage || auth_busy)
                        .on_press(move |s: &mut AppState| s.start_provider_auth(&id_in))
                        .build(k),
                    );
                } else if can_auth
                    && p.auth
                        .as_ref()
                        .is_some_and(|a| a.status == "authenticated")
                {
                    let id_out = p.instance_id.clone();
                    trailing = trailing.child(
                        small_button(
                            format!("settings-provider-signout/{}", p.instance_id),
                            if auth_busy { "Signing out…" } else { "Sign out" },
                            ButtonVariant::Outline,
                        )
                        .disabled(!can_manage || auth_busy)
                        .on_press(move |s: &mut AppState| s.logout_provider(&id_out))
                        .build(k),
                    );
                }

                trailing = trailing.child(status_label(
                    health.label(),
                    match health {
                        ProviderHealth::Ready => c.success.fg,
                        ProviderHealth::Unavailable => c.danger.fg,
                        ProviderHealth::SignedOut
                        | ProviderHealth::NeedsAttention
                        | ProviderHealth::NotInstalled => c.warning.fg,
                        ProviderHealth::Checking
                        | ProviderHealth::SignInUnchecked
                        | ProviderHealth::Disabled => c.text_muted,
                    },
                    k,
                ));

                provider_rows.push(
                    card_list_row(
                        format!("settings-provider-{idx}"),
                        provider_badge_mark(&p.driver, 20.0, is_dark(k), k),
                        title_row,
                        subtitle_el,
                        trailing,
                    )
                    .py(11.0)
                    .gap(12.0),
                );
            }

            if provider_rows.is_empty() {
                provider_rows.push(empty_row(
                    if s.connection.is_live() {
                        "This server hasn't reported any providers."
                    } else {
                        "Connect to a server to see its providers."
                    },
                    k,
                ));
            }

            let mut body = col().w_full().gap(22.0);
            if let Some(switcher) = settings_env_switcher(s, k) {
                body = body.child(switcher);
            }
            body = body.child(settings_section(
                "Providers",
                Some("The agents this server can run, and their models."),
                None,
                settings_card(provider_rows, k),
                k,
            ));

            if !s.server_settings.mcp_servers.is_empty() {
                let mcp_rows: Vec<El> = s
                    .server_settings
                    .mcp_servers
                    .iter()
                    .map(|srv| {
                        let name = srv.name.clone();
                        let name_toggle = srv.name.clone();
                        let desc = if srv.summary.is_empty() {
                            "Configured on this host".to_owned()
                        } else {
                            srv.summary.clone()
                        };
                        settings_row(
                            &name,
                            &desc,
                            toggle(
                                format!("settings-mcp/{name}"),
                                format!("Enable MCP server {name}"),
                                srv.enabled,
                                move |s: &mut AppState| s.toggle_global_mcp_server(&name_toggle),
                                k,
                            )
                            .disabled(!can_manage),
                            k,
                        )
                        .key(format!("settings-mcp-row/{name}"))
                    })
                    .collect();
                body = body.child(settings_section(
                    "MCP servers",
                    Some("Shared tool servers injected into agent sessions on this host."),
                    None,
                    settings_card(mcp_rows, k),
                    k,
                ));
            }
            body
        }
        SettingsTab::Projects => {
            let can_operate = s.can("orchestration:operate");
            let mut proj_rows: Vec<El> = Vec::new();
            for (idx, project) in s.projects.iter().enumerate() {
                if project.archived_at.is_some() {
                    continue;
                }
                let pid = project.id.clone();
                proj_rows.push(card_list_row(
                    format!("settings-project-{idx}"),
                    project_monogram_badge(&project.title, 22.0, k),
                    text(project.title.clone())
                        .font(k.ty.ui_medium)
                        .color(c.text_base)
                        .truncate(),
                    Some(
                        text(project.workspace_root.clone())
                            .font(k.ty.small.mono())
                            .color(c.text_faint)
                            .truncate(),
                    ),
                    small_button(
                        format!("settings-project-remove-{idx}"),
                        "Remove",
                        ButtonVariant::Outline,
                    )
                    .disabled(!can_operate)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.ask_delete(DeleteTarget::Project(pid.clone()), tx)
                    })
                    .build(k),
                ));
            }
            if proj_rows.is_empty() {
                proj_rows.push(empty_row(
                    if s.connection.is_live() {
                        "No projects yet. Add a folder on the server to start."
                    } else {
                        "Connect to a server to see its projects."
                    },
                    k,
                ));
            }

            let section = settings_section(
                "Projects",
                Some("Folders on the server that threads can work in."),
                None,
                settings_card(proj_rows, k),
                k,
            );
            match settings_env_switcher(s, k) {
                Some(switcher) => col().w_full().gap(16.0).child(switcher).child(section),
                None => section,
            }
        }
        SettingsTab::Connections => crate::ui::environments_map::environments_settings_page(s, k),
        SettingsTab::Access => access_tab(s, k),
        SettingsTab::About => {
            let connected = !s.environment.server_version.trim().is_empty();
            let current_ver = s.environment.server_version.trim();
            let newer_release = s.newer_server_release();
            let mut server_trailing = row().gap(8.0).center_y();
            if !current_ver.is_empty() {
                server_trailing = server_trailing.child(meta_text(current_ver, k));
            }
            if s.connection.is_live() {
                server_trailing = server_trailing.child(
                    small_button(
                        "settings-server-check-update",
                        if s.server_release_checking {
                            "Checking…"
                        } else {
                            "Check for update"
                        },
                        ButtonVariant::Outline,
                    )
                    .disabled(s.server_release_checking || s.server_updating)
                    .on_press(AppState::check_server_release)
                    .build(k),
                );
                if let Some(release) = newer_release
                    && s.can_self_update_server()
                {
                    server_trailing = server_trailing.child(
                        small_button(
                            "settings-server-update",
                            if s.server_updating {
                                "Updating…".to_owned()
                            } else {
                                format!("Update to {}", release.version)
                            },
                            ButtonVariant::Contrast,
                        )
                        .disabled(s.server_updating)
                        .on_press(AppState::update_server_now)
                        .build(k),
                    );
                }
            }
            let about_card = settings_card(
                vec![
                    settings_row(
                        "r3",
                        "An unofficial, native desktop client for T3 Code. Built with Rune and libghostty-vt.",
                        meta_text(
                            format!(
                                "{} · {}",
                                env!("CARGO_PKG_VERSION"),
                                platform_label(std::env::consts::OS, std::env::consts::ARCH)
                            ),
                            k,
                        ),
                        k,
                    ).key("settings-version"),
                    settings_row(
                        "T3 Code server",
                        if connected { s.environment.label.as_str() } else { "Not connected" },
                        server_trailing,
                        k,
                    ).key("settings-server-version"),
                    settings_row(
                        "License",
                        "T3 Code trademarks belong to T3 Tools Inc.",
                        meta_text("MIT", k),
                        k,
                    ).key("settings-license"),
                ],
                k,
            );
            settings_section("About", None, None, about_card, k)
        }
    };

    type SettingsNavItem = (
        SettingsTab,
        &'static rune::Icon,
        &'static str,
        Option<usize>,
    );
    type SettingsNavGroup<'a> = (&'static str, &'a [SettingsNavItem]);

    // Electron `SettingsSidebarNav`: 224px left navigation rail with live search + section groups.
    let matches = setting_matches(s);
    let searching = !s.settings_search.text.trim().is_empty();
    let active_projects_count = s.projects.iter().filter(|p| p.archived_at.is_none()).count();
    let live_env_count = s.live_environment_count();
    let nav_groups: &[SettingsNavGroup<'_>] = &[
        (
            "App",
            &[
                (SettingsTab::General, &ICON_GEAR, "General", None),
                (SettingsTab::Customize, &ICON_THEME, "Customize", None),
                (SettingsTab::Keybindings, &ICON_KEYBOARD, "Keybindings", None),
            ],
        ),
        (
            "Agents",
            &[
                (SettingsTab::Providers, &ICON_SPARK, "Providers", Some(s.providers.len())),
            ],
        ),
        (
            "Code",
            &[
                (SettingsTab::Projects, &ICON_FOLDER_GIT, "Projects", Some(active_projects_count)),
            ],
        ),
        (
            "Server",
            &[
                (
                    SettingsTab::Connections,
                    &ICON_SERVER,
                    "Environments",
                    (live_env_count > 1).then_some(live_env_count),
                ),
                (SettingsTab::Access, &ICON_SHIELD, "Access", None),
            ],
        ),
        (
            "",
            &[
                (SettingsTab::About, &ICON_INFO, "About", None),
            ],
        ),
    ];

    // Keep the first visible result in sync with the Enter shortcut.
    let mut results = Vec::new();
    let nav_groups = if searching {
        results.extend(nav_groups.iter().flat_map(|(_, entries)| entries.iter().copied()));
        results.retain(|(tab, ..)| matches.iter().any(|hit| hit.tab == *tab));
        results.sort_by_key(|(tab, ..)| matches.iter().position(|hit| hit.tab == *tab));
        &[("", results.as_slice())] as &[SettingsNavGroup<'_>]
    } else {
        nav_groups
    };
    let mut nav_list = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(10.0)
        .pt(4.0)
        .pb(8.0)
        .gap(12.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });

    let mut any_match = false;
    for (group_idx, (heading, entries)) in nav_groups.iter().enumerate() {
        if entries.is_empty() {
            continue;
        }
        any_match = true;
        let mut grp = col().key(format!("settings-nav-grp-{group_idx}")).w_full().gap(2.0);
        if !heading.is_empty() {
            grp = grp.child(
                text(*heading)
                    .px(8.0)
                    .pb(2.0)
                    .font(meta_medium_font(k))
                    .color(c.text_faint),
            );
        } else if group_idx > 0 {
            grp = grp.child(h_hairline(k).my(2.0));
        }
        for (tab, ic, label, badge_count) in *entries {
            let first = matches.iter().find(|hit| hit.tab == *tab).map(|hit| hit.target.clone());
            let tab_val = *tab;
            let active = s.settings_tab == tab_val;
            let mut item_row = pressable(row(), active, k);
            if active {
                let fill = neutral_selection_fill(k);
                item_row = item_row.fill(fill).hover_fill(fill);
            }
            item_row = item_row
                .key(format!("settings-nav-{label}"))
                .role("button")
                .label(format!("{label} settings"))
                .w_full()
                .h(CONTROL_H_MD)
                .px(8.0)
                .gap(8.0)
                .radius(k.radius.md)
                .center_y()
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if let Some(target) = &first {
                        s.show_setting(tab_val, target, tx);
                    } else {
                        s.confirming_revoke_others = false;
                        s.settings_tab = tab_val;
                        if tab_val == SettingsTab::Access {
                            s.refresh_guest_shares();
                        }
                        tx.scroll_to_instant("settings-content-scroll", 0.0, 0.0);
                    }
                })
                .tab_stop(k)
                .child(icon(ic, 14.0).color(if active { c.text_strong } else { c.icon_muted }))
                .child(
                    text(*label)
                        .grow(1.0)
                        .shrink()
                        .font(if active { k.ty.ui_medium } else { k.ty.ui })
                        .color(if active { c.text_strong } else { c.text_muted })
                        .truncate(),
                );
            if let Some(cnt) = badge_count
                && *cnt > 0
            {
                item_row = item_row.child(num(cnt.to_string(), meta_font(k), c.text_faint));
            }
            grp = grp.child(item_row);
            for hit in matches.iter().filter(|hit| hit.tab == tab_val) {
                let target = hit.target.clone();
                grp = grp.child(
                    text(hit.title.clone())
                        .key(format!("settings-match/{target}"))
                        .role("button")
                        .label(hit.title.clone())
                        .tab_stop(k)
                        .w_full()
                        .pl(16.0)
                        .py(5.0)
                        .font(meta_font(k))
                        .color(c.text_base)
                        .wrap()
                        .hover_fill(c.layer_02)
                        .cursor(Cursor::Pointer)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| s.show_setting(tab_val, &target, tx)),
                );
            }
        }
        nav_list = nav_list.child(grp);
    }
    if !any_match {
        nav_list = nav_list.child(
            text("No settings match").px(8.0).font(meta_font(k)).color(c.text_faint),
        );
    }

    // As tall as the page's header beside it, so that both sit on one line.
    let search_box = row()
        .w_full()
        .h(HEADER_H)
        .px(10.0)
        .center_y()
        .shrink_by(0.0)
        .child(
            row()
                .w_full()
                .h(CONTROL_H_MD)
                .px(8.0)
                .gap(6.0)
                .radius(k.radius.md)
                .center_y()
                .fill(c.layer_01)
                .border(1.0, c.border_weak)
                .child(icon(&ICON_SEARCH, 13.0).color(c.text_faint))
                .child(
                    TextInput::new(&s.settings_search)
                        .plain()
                        .placeholder("Search")
                        .width(None)
                        .on_edit(|s: &mut AppState| &mut s.settings_search)
                        .on_change(AppState::first_setting)
                        .on_submit(AppState::first_setting)
                        .build(k)
                        .key("settings-search-input")
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .children((!s.settings_search.text.is_empty()).then(|| {
                    IconButton::new(&ICON_CLOSE)
                        .label("Clear Settings search")
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .on_press(AppState::clear_settings_search)
                        .build(k)
                        .key("settings-search-clear")
                        .on_escape(AppState::clear_settings_search)
                })),
        );

    let env_dot = match &s.connection {
        ConnectionState::Connected { ws_live: true, .. } => c.success.fg,
        ConnectionState::Connected { ws_live: false, .. }
        | ConnectionState::Offline { .. }
        | ConnectionState::Connecting(_) => c.warning.fg,
        ConnectionState::Disconnected if live_env_count > 0 => c.success.fg,
        ConnectionState::Disconnected => c.text_faint,
    };
    let nav_footer_label = if !s.environment.label.trim().is_empty() {
        if live_env_count > 1 {
            format!("{} · +{} live", s.environment.label, live_env_count - 1)
        } else {
            s.environment.label.clone()
        }
    } else if live_env_count > 0 {
        format!("{live_env_count} live")
    } else {
        "Not connected".to_owned()
    };
    let nav_footer = row()
        .key("settings-nav-env")
        .role("button")
        .label("Environment connections")
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .hover_fill(c.layer_01)
        .on_press(|s: &mut AppState| {
            s.confirming_revoke_others = false;
            s.settings_tab = SettingsTab::Connections;
        })
        .tab_stop(k)
        .child(status_dot(env_dot))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(nav_footer_label)
                        .font(meta_medium_font(k))
                        .color(c.text_base)
                        .truncate(),
                )
                .children(s.persisted.cloud_account.as_ref().map(|acc| {
                    text(acc.email.clone())
                        .font(meta_font(k))
                        .color(c.text_faint)
                        .truncate()
                })),
        );

    let sidebar_nav = col()
        .key("settings-sidebar-nav")
        .w(224.0)
        .h_full()
        .shrink_by(0.0)
        .fill(c.bg_base)
        .child(search_box)
        .child(nav_list)
        .child(h_hairline(k))
        .child(nav_footer);

    // Right header with Electron breadcrumb (`Settings › Section`) + contextual action + Close (`✕`).
    let mut header = row()
        .key("settings-header")
        .w_full()
        .h(HEADER_H)
        .px(PANE_PAD_X)
        .gap(8.0)
        .center_y()
        .child(text("Settings").font(k.ty.ui).color(c.text_muted))
        .child(icon(&ICON_CHEVRON_RIGHT, 12.0).color(c.text_faint))
        .child(
            text(section_title)
                .font(k.ty.ui_medium)
                .color(c.text_strong),
        )
        .child(el().grow(1.0));

    match s.settings_tab {
        SettingsTab::Providers => {
            header = header.child(refresh_text_button(
                "settings-providers-refresh",
                "Refresh",
                "Refreshing…",
                s.is_refresh_spinning(RefreshTarget::Providers),
                false,
                true,
                |s: &mut AppState| s.refresh_providers(),
                k,
            ));
        }
        SettingsTab::Projects => {
            header = header.child(
                small_button("", "Add project", ButtonVariant::Outline)
                    .icon(&ICON_PLUS)
                    .disabled(!s.can("orchestration:operate"))
                    .on_press(|s: &mut AppState| s.open_modal(ActiveModal::AddProject))
                    .build(k),
            );
        }
        _ => {}
    }

    header = header.child(
        IconButton::new(&ICON_CLOSE)
            .label("Close settings")
            .variant(IconButtonVariant::GhostMuted)
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.close_modals();
                s.apply_pending_layout_effects(tx);
            })
            .build(k)
            .key("settings-close-btn"),
    );

    let content_scroll = col()
        .key("settings-content-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(PANE_PAD_X)
        .py(22.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            col()
                .key(format!("settings-tab-body-{:?}", s.settings_tab))
                .w_full()
                .max_w(640.0)
                .child(tab_content),
        );

    let content_pane = col()
        .key("settings-content-pane")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .fill(c.bg_deep)
        .child(header)
        .child(h_hairline(k))
        .child(content_scroll);

    let (modal_w, modal_h, modal_top) = settings_frame(window);
    let modal_shell = elevate_overlay(row(), k)
        .key("settings")
        .role("dialog")
        .label("Settings")
        .modal_tx(true, |s: &mut AppState, tx: &mut Tx| {
            s.close_modals();
            s.apply_pending_layout_effects(tx);
        })
        .w(modal_w)
        .h(modal_h)
        .radius(k.radius.xl)
        .fill(c.surface_float)
        .border(1.0, c.border_weak)
        .clip_rounded(k.radius.xl)
        .child(sidebar_nav)
        .child(v_hairline(k))
        .child(content_pane);

    layer.push(
        col()
            .key("settings-scrim")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .fill(scrim(window, (modal_w, modal_h), k))
            .pt(modal_top)
            .items_center()
            .child(modal_shell),
    );
}
