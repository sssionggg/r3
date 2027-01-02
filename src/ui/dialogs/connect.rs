#![forbid(unsafe_code)]


use rune::{El, TextEdit, col, el, icon, row, text};
use rune_kit::{
    ButtonVariant, Callout, CalloutVariant, ControlSize, CopyButton, CopyButtonState, Dialog,
    IconButton, IconButtonVariant, Kit, Placement, SegmentedControl,
    TextInput,
};

use crate::app::{
    ActiveModal, AppState, ConnectModalTab, ConnectionState, RefreshTarget,
};
use crate::client::AuthMode;
use crate::protocol::is_loopback_host;
use crate::ssh::SshTunnelTarget;
use crate::t3_connect::ClerkAuthStep;
use crate::ui::theme::{
    Button, ICON_COPY, ICON_SERVER, ICON_SHIELD, ICON_TRASH, compact_host, flush_end, icon_tooltip,
    h_rule, loading_spinner, meta_font, meta_text, mono_small, mono_tiny, refresh_text_button, segmented,
    small_button, small_prose, status_dot, status_label,
};

use super::*;

fn is_active_env(s: &AppState, id: &str) -> bool {
    s.connection.is_live()
        && !s.environment.environment_id.is_empty()
        && s.environment.environment_id == id
}

fn is_pooled_live_env(s: &AppState, id: &str) -> bool {
    !id.is_empty()
        && s.other_servers
            .get(id)
            .is_some_and(|o| o.reach == crate::app::Reach::Live)
}

fn info_card(k: &Kit) -> El {
    row()
        .w_full()
        .px(12.0)
        .py(12.0)
        .gap(10.0)
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_weak)
        .center_y()
}

/// A button as tall as the small ones it stands among.
fn as_small(button: El, k: &Kit) -> El {
    let sizes = k.metrics.button.unwrap_or_else(|| rune_kit::ButtonMetrics::kit(k));
    button.h(sizes.small.height)
}

fn small_copy_button(
    key: &'static str,
    label: &'static str,
    value: String,
    state: &CopyButtonState,
    lens: fn(&mut AppState) -> &mut CopyButtonState,
    k: &Kit,
) -> El {
    CopyButton::new(value)
        .icon(&ICON_COPY)
        .show_label(true)
        .label(label)
        .copied_label("Copied")
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Neutral)
        .bind(state, lens)
        .build(k)
        .border(1.0, k.c.border_base)
        .key(key)
}

#[allow(clippy::too_many_arguments)]
fn input_action_row(
    input_key: &'static str,
    edit: &TextEdit,
    placeholder: &'static str,
    secure: bool,
    on_edit: fn(&mut AppState) -> &mut TextEdit,
    on_submit: fn(&mut AppState),
    submit_btn: Button,
    k: &Kit,
) -> El {
    let mut input = TextInput::new(edit)
        .width(None)
        .placeholder(placeholder)
        .on_edit(on_edit);
    if secure {
        input = input.secure();
    }
    action_row(input_key, input, on_submit, submit_btn, k)
}

/// An input with a button beside it, which does what Enter does.
fn action_row(
    input_key: &'static str,
    input: TextInput,
    on_submit: fn(&mut AppState),
    submit_btn: Button,
    k: &Kit,
) -> El {
    let input = input.on_submit(move |s: &mut AppState, _| on_submit(s));
    row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(input.build(k).grow(1.0).key(input_key))
        .child(submit_btn.on_press(on_submit).build(k))
}

/// Where a server's address is typed, or a pairing link pasted. Both tabs have one.
fn server_url_input(s: &AppState, placeholder: &'static str) -> TextInput {
    TextInput::new(&s.server_url)
        .width(None)
        .placeholder(placeholder)
        .on_edit(|s: &mut AppState| &mut s.server_url)
        .on_change(|s: &mut AppState, _| s.server_url_edited())
}

/// Warns when the address typed, or the one in a pairing link, sends the token over the network
/// for anyone on it to read.
fn plain_http_warning(s: &AppState, k: &Kit) -> Option<El> {
    let typed = &s.server_url.text;
    let origin = crate::client::parse_pairing_url(typed)
        .map(|(origin, _)| origin)
        .or_else(|| crate::client::normalize_base_url(typed).ok())?;
    let url = url::Url::parse(&origin).ok()?;
    let is_exposed = url.scheme() == "http" && url.host_str().is_some_and(|h| !is_loopback_host(h));
    is_exposed.then(|| {
        Callout::new()
            .variant(CalloutVariant::Warning)
            .title("This address isn't encrypted")
            .description("Anyone on the network could read your token. Use https://, Tailscale or T3 Connect instead.")
            .build(k)
            .key("plain-http-warning")
    })
}

/// One server to connect to, wherever it came from. `here` is the one that's connected now.
fn host_row(key: String, name: String, address: String, here: bool, trailing: Vec<El>, k: &Kit) -> El {
    let c = &k.c;
    info_card(k)
        .key(key)
        .py(9.0)
        .border(1.0, if here { c.success.fg.alpha(0.35) } else { c.border_weak })
        .child(icon(&ICON_SERVER, 14.0).color(if here { c.success.fg } else { c.icon_muted }))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(1.0)
                .child(text(name).font(k.ty.ui_medium).color(c.text_base).truncate())
                .child(text(address).font(mono_tiny(k)).color(c.text_muted).truncate()),
        )
        .children(trailing.into_iter().map(|e| e.shrink_by(0.0)))
        .children(here.then(|| status_label("Connected", c.success.fg, k)))
}

/// A titled list of [`host_row`]s, with an optional action across from the title.
fn host_list(label: &'static str, action: Option<El>, rows: Vec<El>, k: &Kit) -> El {
    col()
        .w_full()
        .gap(6.0)
        .child(
            row()
                .w_full()
                .min_h(24.0)
                .center_y()
                .child(field_label(label, k))
                .child(el().grow(1.0))
                .children(action),
        )
        .children(rows)
}

fn scan_button(
    key: &'static str,
    refreshing: bool,
    scan: fn(&mut AppState),
    k: &Kit,
) -> El {
    let button = refresh_text_button(key, "Scan again", "Scanning…", refreshing, false, false, scan, k);
    flush_end(button, k)
}

fn forget_button(
    key: String,
    disabled: bool,
    forget: impl Fn(&mut AppState) + 'static,
    k: &Kit,
) -> El {
    icon_tooltip(
        IconButton::new(&ICON_TRASH)
            .label("Forget this server")
            .control_size(ControlSize::Small)
            .variant(IconButtonVariant::GhostMuted)
            .disabled(disabled)
            .on_press(forget)
            .build(k),
        key,
        "Forget this server",
        None,
        Placement::Top,
    )
}

/// How to sign in, and the token or code itself, to an SSH server or to one reached directly.
fn credential_fields(s: &AppState, ssh: bool, k: &Kit) -> El {
    let (key, credential, auth_mode) = if ssh {
        ("ssh-cred-input", &s.ssh_credential, s.ssh_auth_mode)
    } else {
        ("connect-cred-input", &s.credential, s.auth_mode)
    };
    let pairing = auth_mode == AuthMode::PairingCode;
    let mut input = TextInput::new(credential)
        .width(None)
        .placeholder(if pairing { "One-time code from t3 pair" } else { "Session token" })
        .on_edit(move |s: &mut AppState| {
            if ssh { &mut s.ssh_credential } else { &mut s.credential }
        })
        .on_change(move |s: &mut AppState, _| {
            if !ssh {
                s.credential_edited();
            }
        })
        .on_submit(|s: &mut AppState, _| s.submit_connect_modal());
    if !s.credential_visible {
        input = input.secure();
    }
    // Inside the field it is about, up to its edge.
    let reveal = small_button(
        "auth-toggle-visibility",
        if s.credential_visible { "Hide" } else { "Show" },
        ButtonVariant::Ghost,
    )
    .on_press(|s: &mut AppState| s.credential_visible = !s.credential_visible)
    .build(k);
    input = input.trailing(flush_end(reveal, k));
    col()
        .w_full()
        .gap(6.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(field_label("Sign in with", k))
                .child(segmented(
                    "auth-mode",
                    &[
                        ("auth-mode-bearer", "Token", false),
                        ("auth-mode-pairing", "Pairing code", true),
                    ],
                    pairing,
                    move |s, pairing, tx| {
                        let mode = if ssh { &mut s.ssh_auth_mode } else { &mut s.auth_mode };
                        *mode =
                            if pairing { AuthMode::PairingCode } else { AuthMode::BearerToken };
                        tx.focus(key, false);
                    },
                    k,
                )),
        )
        .child(input.build(k).key(key))
        .child(
            text("Leave this empty if you've paired with it before.")
                .font(small_prose(k))
                .color(k.c.text_muted)
                .wrap(),
        )
}

pub(super) fn build_t3_connect_tab(s: &AppState, k: &Kit, is_connecting: bool) -> El {
    let c = &k.c;
    let mut col_body = col().w_full().gap(12.0);

    if let Some(acct) = s.cloud_account() {
        let email_label = if acct.email.is_empty() {
            "Signed in to T3 Connect".to_owned()
        } else {
            acct.email.clone()
        };
        let mut acct_card = info_card(k)
            .py(10.0)
            .child(status_dot(c.success.fg))
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .gap(2.0)
                    .child(
                        text(email_label)
                            .font(k.ty.ui_medium)
                            .color(c.text_base)
                            .truncate(),
                    )
                    .children((!acct.email.is_empty()).then(|| {
                        text("Signed in to T3 Connect")
                            .font(meta_font(k))
                            .color(c.text_muted)
                            .truncate()
                    })),
            );
        if let Some(code) = s.dpop_verification_code() {
            acct_card = acct_card.child(meta_text(format!("This device: {code}"), k));
        }
        let cloud_refreshing = s.is_refresh_spinning(RefreshTarget::CloudEnvironments);
        acct_card = acct_card
            .child(as_small(
                refresh_text_button(
                    "cloud-refresh-envs",
                    "Refresh",
                    "Refreshing…",
                    cloud_refreshing,
                    s.cloud_busy,
                    true,
                    |s: &mut AppState| s.cloud_refresh_environments(),
                    k,
                ),
                k,
            ))
            .child(
                small_button("cloud-sign-out", "Sign out", ButtonVariant::Outline)
                    .on_press(|s: &mut AppState| s.cloud_sign_out())
                    .build(k),
            );
        col_body = col_body.child(acct_card);

        if let Some(prompt) = s.pending_connect_approval.as_ref() {
            let approve_cmd = format!("t3 auth connect-device approve {}", prompt.verification_code);
            let verify_code = prompt.verification_code.clone();
            let cmd_row = row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .px(10.0)
                        .py(7.0)
                        .radius(k.radius.sm)
                        .fill(c.bg_deep)
                        .border(1.0, c.border_weak)
                        .child(
                            text(approve_cmd.clone())
                                .key("cloud-approval-cmd")
                                .w_full()
                                .min_w(0.0)
                                .font(mono_small(k))
                                .color(c.text_base)
                                .wrap_anywhere()
                                .selectable(true),
                        ),
                )
                .child(small_copy_button(
                    "cloud-copy-approve-cmd",
                    "Copy command",
                    approve_cmd,
                    &s.approval_cmd_copy,
                    |s: &mut AppState| &mut s.approval_cmd_copy,
                    k,
                ));

            let action_row = row()
                .gap(8.0)
                .center_y()
                .child(
                    small_button("cloud-retry-approval", "Try again", ButtonVariant::Contrast)
                        .disabled(is_connecting || s.cloud_busy)
                        .on_press(|s: &mut AppState| s.retry_pending_connect_approval())
                        .build(k),
                )
                .child(small_copy_button(
                    "cloud-copy-approve-code",
                    "Copy code",
                    verify_code,
                    &s.approval_code_copy,
                    |s: &mut AppState| &mut s.approval_code_copy,
                    k,
                ));

            col_body = col_body.child(
                Callout::new()
                    .variant(CalloutVariant::Warning)
                    .title(format!("Approve this device on {}", prompt.label))
                    .description(format!(
                        "On that machine, approve code {} in Settings → Access, or run:",
                        prompt.verification_code
                    ))
                    .child(cmd_row)
                    .action(action_row)
                    .build(k)
                    .key("cloud-approval-callout"),
            );
        }

        if let Some(cloud_err) = s.cloud_environments_error.as_ref() {
            col_body = col_body.child(
                Callout::new()
                    .variant(CalloutVariant::Warning)
                    .title("Could not refresh T3 Connect machines")
                    .description(cloud_err.clone())
                    .action(refresh_text_button(
                        "cloud-retry-refresh-envs",
                        "Retry",
                        "Checking…",
                        cloud_refreshing,
                        s.cloud_busy,
                        true,
                        |s: &mut AppState| s.cloud_refresh_environments(),
                        k,
                    ))
                    .build(k)
                    .key("cloud-envs-error-callout"),
            );
        }

        let active_host_label = if s.environment.label.trim().is_empty() {
            "this host".to_owned()
        } else {
            s.environment.label.clone()
        };
        let host_can_link = s.connection.is_live()
            && s.host_cloud_link_state
                .as_ref()
                .is_some_and(|st| st.linkable_here && !st.linked);
        let active_host_already_listed = !s.environment.environment_id.is_empty()
            && s.cloud_environments
                .iter()
                .any(|e| e.environment_id == s.environment.environment_id);

        let mut env_list = col().w_full().gap(6.0);
        if s.cloud_environments.is_empty() {
            let empty_title = if s.cloud_busy {
                "Looking for your machines…"
            } else if s.cloud_environments_error.is_some() {
                "T3 Connect machines unavailable offline"
            } else {
                "No machines linked yet"
            };
            let empty_desc = if s.cloud_environments_error.is_some() {
                "Connect directly to a local server or URL below, or retry once you're back online."
            } else if host_can_link {
                "Enable T3 Connect on your active host right here, or connect directly to another server below."
            } else {
                "On the machine you want to reach, turn on T3 Connect in Settings or run t3 connect, or connect directly below."
            };

            let mut quick_actions = row().gap(6.0).center_y();
            let mut has_quick_action = false;
            if host_can_link {
                has_quick_action = true;
                quick_actions = quick_actions.child(
                    small_button(
                        "cloud-enable-current-host",
                        if s.host_cloud_link_busy {
                            "Enabling T3 Connect…".to_owned()
                        } else {
                            format!("Enable T3 Connect on {active_host_label}")
                        },
                        ButtonVariant::Contrast,
                    )
                    .disabled(s.host_cloud_link_busy || s.cloud_busy)
                    .on_press(|s: &mut AppState| s.link_current_host_to_t3_connect())
                    .build(k),
                );
            }
            if let Some((idx, srv)) = s
                .discovered_local_servers
                .iter()
                .enumerate()
                .find(|(_, srv)| !is_active_env(s, &srv.environment_id))
            {
                let variant = if has_quick_action {
                    ButtonVariant::Outline
                } else {
                    ButtonVariant::Contrast
                };
                has_quick_action = true;
                quick_actions = quick_actions.child(
                    small_button(
                        "cloud-attach-local-0",
                        format!("Connect to {}", srv.label),
                        variant,
                    )
                    .disabled(is_connecting)
                    .on_press(move |s: &mut AppState| s.attach_discovered_local_server(idx))
                    .build(k),
                );
            } else if !s.connection.is_live() && !s.local_server_running {
                let variant = if has_quick_action {
                    ButtonVariant::Outline
                } else {
                    ButtonVariant::Contrast
                };
                has_quick_action = true;
                quick_actions = quick_actions.child(
                    small_button("cloud-start-local", "Start local server", variant)
                        .disabled(is_connecting)
                        .on_press(|s: &mut AppState| s.start_local_server())
                        .build(k),
                );
            }
            if let Some(saved) = s
                .persisted
                .saved_environments
                .iter()
                .find(|env| !is_active_env(s, &env.id))
            {
                let saved_clone = saved.clone();
                let label = if saved.label.trim().is_empty() {
                    compact_host(&saved.base_url).to_owned()
                } else {
                    saved.label.clone()
                };
                has_quick_action = true;
                quick_actions = quick_actions.child(
                    small_button(
                        "cloud-connect-saved-0",
                        format!("Connect to {label}"),
                        ButtonVariant::Outline,
                    )
                    .disabled(is_connecting)
                    .on_press(move |s: &mut AppState| {
                        s.connect_saved_environment(saved_clone.clone())
                    })
                    .build(k),
                );
            }

            let direct_row = action_row(
                "cloud-direct-url-input",
                server_url_input(s, "Server URL or t3 pair link (e.g. http://127.0.0.1:3773)"),
                AppState::connect_to_server,
                small_button(
                    "cloud-direct-connect-btn",
                    if is_connecting {
                        "Connecting…"
                    } else {
                        "Connect"
                    },
                    if has_quick_action {
                        ButtonVariant::Neutral
                    } else {
                        ButtonVariant::Contrast
                    },
                )
                .disabled(is_connecting),
                k,
            )
            .gap(6.0)
            .child(
                small_button("cloud-direct-ssh-btn", "SSH", ButtonVariant::Ghost)
                    .on_press(|s: &mut AppState| {
                        if s.discovered_ssh_hosts.is_empty() && !s.suppress_auto_connect {
                            s.discover_ssh_hosts();
                        }
                        s.connect_tab = ConnectModalTab::Ssh;
                    })
                    .build(k),
            );

            let mut empty_card = col()
                .w_full()
                .px(14.0)
                .py(16.0)
                .gap(10.0)
                .radius(k.radius.md)
                .fill(c.layer_01)
                .border(1.0, c.border_weak)
                .items_center()
                .child(
                    col()
                        .w_full()
                        .gap(4.0)
                        .items_center()
                        .child(if s.cloud_busy {
                            row()
                                .gap(7.0)
                                .center_y()
                                .child(loading_spinner(13.5, c.text_muted))
                                .child(text(empty_title).font(k.ty.ui_medium).color(c.text_base))
                        } else {
                            text(empty_title).font(k.ty.ui_medium).color(c.text_base)
                        })
                        .child(
                            text(empty_desc)
                                .font(small_prose(k))
                                .color(c.text_muted)
                                .wrap(),
                        ),
                );
            if has_quick_action {
                empty_card = empty_card.child(quick_actions);
            }
            empty_card = empty_card
                .child(h_rule(k))
                .child(direct_row)
                .children(plain_http_warning(s, k).map(|warning| warning.w_full()));
            env_list = env_list.child(empty_card);
        } else {
            for (idx, env) in s.cloud_environments.iter().enumerate() {
                let env_id = env.environment_id.clone();
                let env_label = env.label.clone();
                let is_connected_here = is_active_env(s, &env.environment_id);
                let is_pooled_here = is_pooled_live_env(s, &env.environment_id);
                let ws_live_here = matches!(
                    s.connection,
                    ConnectionState::Connected { ws_live: true, .. }
                );
                let online = (is_connected_here && ws_live_here)
                    || is_pooled_here
                    || env.live_status.as_deref() == Some("online");
                let host_subtitle = if env.endpoint.http_base_url.trim().is_empty() {
                    "T3 Connect relay".to_owned()
                } else {
                    compact_host(&env.endpoint.http_base_url).to_owned()
                };
                let mut trailing = Vec::new();
                if is_connected_here && !ws_live_here {
                    trailing.push(status_label("Reconnecting", c.warning.fg, k));
                    trailing.push(
                        small_button(format!("cloud-reconnect-{idx}"), "Retry", ButtonVariant::Outline)
                            .on_press(|s: &mut AppState| s.reconnect_now())
                            .build(k),
                    );
                } else if is_pooled_here {
                    let focus_id = env_id.clone();
                    trailing.push(
                        small_button(format!("cloud-focus-{idx}"), "Focus", ButtonVariant::Outline)
                            .on_press(move |s: &mut AppState| {
                                s.focus_environment(&focus_id, None);
                                s.close_connect();
                            })
                            .build(k),
                    );
                } else if !is_connected_here {
                    let (label, color) = match env.live_status.as_deref() {
                        Some("online") => ("Online", c.success.fg),
                        Some("offline") => ("Offline", c.text_faint),
                        _ => ("Checking…", c.text_muted),
                    };
                    let additive = s.connection.is_live();
                    trailing.push(status_label(label, color, k));
                    trailing.push(
                        small_button(
                            format!("cloud-connect-{idx}"),
                            if additive { "Add & connect" } else { "Connect" },
                            if online && s.pending_connect_approval.is_none() {
                                ButtonVariant::Contrast
                            } else {
                                ButtonVariant::Neutral
                            },
                        )
                        .disabled(is_connecting || s.cloud_busy)
                        .on_press(move |s: &mut AppState| {
                            if s.connection.is_live() {
                                s.add_t3_connect_environment_simultaneously(
                                    env_id.clone(),
                                    env_label.clone(),
                                );
                                s.close_connect();
                            } else {
                                s.connect_t3_connect_environment(env_id.clone(), env_label.clone());
                            }
                        })
                        .build(k),
                    );
                }
                let env_row = host_row(
                    format!("cloud-env-{idx}"),
                    env.label.clone(),
                    host_subtitle,
                    (is_connected_here && ws_live_here) || is_pooled_here,
                    trailing,
                    k,
                );
                env_list = env_list.child(env_row);
            }

            if host_can_link && !active_host_already_listed {
                env_list = env_list.child(host_row(
                    "cloud-link-current-host-row".to_owned(),
                    format!("{active_host_label} (current host)"),
                    "Not yet linked to T3 Connect".to_owned(),
                    false,
                    vec![
                        small_button(
                            "cloud-enable-current-host",
                            if s.host_cloud_link_busy {
                                "Enabling…"
                            } else {
                                "Enable T3 Connect"
                            },
                            ButtonVariant::Contrast,
                        )
                        .disabled(s.host_cloud_link_busy || s.cloud_busy)
                        .on_press(|s: &mut AppState| s.link_current_host_to_t3_connect())
                        .build(k),
                    ],
                    k,
                ));
            }
        }

        col_body = col_body.child(labeled_field("Linked machines", env_list, k));
        return col_body;
    }

    // Signed-out T3 Connect authentication card.
    col_body = col_body.child(
        info_card(k)
            .child(icon(&ICON_SHIELD, 18.0).color(c.info.fg))
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .gap(2.0)
                    .child(
                        text("Sign in to T3 Connect")
                            .font(k.ty.ui_medium)
                            .color(c.text_base),
                    )
                    .child(
                        text("Use your T3 account's email to reach the machines you've linked.")
                            .font(small_prose(k))
                            .color(c.text_muted)
                            .wrap(),
                    ),
            ),
    );

    match &s.cloud_auth_step {
        ClerkAuthStep::Idle => {
            let method_row = row()
                .w_full()
                .gap(4.0)
                .center_y()
                .child(field_label("Email address", k))
                .child(el().grow(1.0))
                .child(segmented(
                    "cloud-method",
                    &[
                        ("cloud-method-otp", "Email code", false),
                        ("cloud-method-pw", "Password", true),
                    ],
                    s.cloud_use_password,
                    |s, use_password, tx| {
                        if !s.cloud_busy {
                            s.cloud_use_password = use_password;
                            tx.focus("cloud-email-input", false);
                        }
                    },
                    k,
                ));

            col_body = col_body.child(
                col()
                    .w_full()
                    .gap(6.0)
                    .child(method_row)
                    .child(input_action_row(
                        "cloud-email-input",
                        &s.cloud_email,
                        "you@company.com",
                        false,
                        |s: &mut AppState| &mut s.cloud_email,
                        AppState::cloud_start_email_sign_in,
                        Button::new(if s.cloud_busy {
                            "Sending…"
                        } else if s.cloud_use_password {
                            "Continue"
                        } else {
                            "Send code"
                        })
                        .variant(ButtonVariant::Contrast)
                        .disabled(s.cloud_busy)
                        .key("cloud-email-submit"),
                        k,
                    ))
                    .child(
                        text("Signed up with GitHub or Google? Use the same email address here.")
                            .font(small_prose(k))
                            .color(c.text_muted)
                            .wrap(),
                    ),
            );
        }
        ClerkAuthStep::AwaitingEmailCode { email, .. } => {
            col_body = col_body
                .child(
                    Callout::new()
                        .variant(CalloutVariant::Info)
                        .title("Check your email")
                        .description(format!(
                            "Enter the 6-digit verification code sent to {email}."
                        ))
                        .build(k)
                        .key("cloud-otp-callout"),
                )
                .child(
                    input_action_row(
                        "cloud-otp-input",
                        &s.cloud_code_input,
                        "6-digit verification code",
                        false,
                        |s: &mut AppState| &mut s.cloud_code_input,
                        AppState::cloud_submit_first_factor,
                        Button::new(if s.cloud_busy { "Verifying…" } else { "Verify" })
                            .variant(ButtonVariant::Contrast)
                            .disabled(s.cloud_busy)
                            .key("cloud-otp-submit"),
                        k,
                    )
                    .child(
                        Button::new("Resend")
                            .variant(ButtonVariant::Outline)
                            .disabled(s.cloud_busy)
                            .on_press(AppState::cloud_resend_email_code)
                            .build(k)
                            .key("cloud-otp-resend"),
                    )
                    .child(
                        Button::new("Back")
                            .variant(ButtonVariant::Outline)
                            .on_press(AppState::cloud_cancel_auth)
                            .build(k)
                            .key("cloud-otp-back"),
                    ),
                );
        }
        ClerkAuthStep::AwaitingPassword { email, .. } => {
            col_body = col_body
                .child(field_label("T3 Connect password", k))
                .child(
                    text(format!("Signing in as {email}"))
                        .font(meta_font(k))
                        .color(c.text_muted),
                )
                .child(
                    input_action_row(
                        "cloud-pw-input",
                        &s.cloud_password_input,
                        "Password",
                        true,
                        |s: &mut AppState| &mut s.cloud_password_input,
                        AppState::cloud_submit_first_factor,
                        Button::new(if s.cloud_busy { "Signing in…" } else { "Sign in" })
                            .variant(ButtonVariant::Contrast)
                            .disabled(s.cloud_busy)
                            .key("cloud-pw-submit"),
                        k,
                    )
                    .child(
                        Button::new("Back")
                            .variant(ButtonVariant::Outline)
                            .on_press(AppState::cloud_cancel_auth)
                            .build(k)
                            .key("cloud-pw-back"),
                    ),
                );
        }
        ClerkAuthStep::AwaitingSecondFactor {
            email, strategy, ..
        } => {
            col_body = col_body
                .child(
                    Callout::new()
                        .variant(CalloutVariant::Info)
                        .title("Two-factor verification")
                        .description(format!(
                            "Enter your {strategy} verification code for {email}."
                        ))
                        .build(k)
                        .key("cloud-2fa-callout"),
                )
                .child(
                    input_action_row(
                        "cloud-2fa-input",
                        &s.cloud_code_input,
                        "Authenticator or backup code",
                        false,
                        |s: &mut AppState| &mut s.cloud_code_input,
                        AppState::cloud_submit_second_factor,
                        Button::new(if s.cloud_busy { "Verifying…" } else { "Verify" })
                            .variant(ButtonVariant::Contrast)
                            .disabled(s.cloud_busy)
                            .key("cloud-2fa-submit"),
                        k,
                    )
                    .child(
                        Button::new("Cancel")
                            .variant(ButtonVariant::Outline)
                            .on_press(AppState::cloud_cancel_auth)
                            .build(k)
                            .key("cloud-2fa-cancel"),
                    ),
                );
        }
    }

    col_body
}

fn build_ssh_tab(s: &AppState, k: &Kit, is_connecting: bool) -> El {
    let c = &k.c;
    let mut body = col().w_full().gap(12.0);

    // 1. Active SSH tunnel & extra port forwards
    if let Some(tunnel) = s.active_ssh_tunnel.as_ref() {
        let mut tunnel_card = col()
            .key("ssh-active-tunnel-card")
            .w_full()
            .px(12.0)
            .py(10.0)
            .gap(8.0)
            .radius(k.radius.md)
            .fill(c.layer_01)
            .border(1.0, c.border_weak)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(icon(&ICON_SERVER, 14.0).color(c.success.fg))
                    .child(
                        col()
                            .grow(1.0)
                            .shrink()
                            .gap(1.0)
                            .child(
                                text(format!("SSH tunnel to {}", tunnel.destination))
                                    .font(k.ty.ui_medium)
                                    .color(c.text_base)
                                    .truncate(),
                            )
                            .child(
                                text(format!(
                                    "127.0.0.1:{} → remote 127.0.0.1:{}",
                                    tunnel.local_port, tunnel.remote_port
                                ))
                                .font(mono_tiny(k))
                                .color(c.text_muted)
                                .truncate(),
                            ),
                    )
                    .child(status_label("Connected", c.success.fg, k)),
            );

        // Extra remote port forwards multiplexed over the active SSH connection.
        let fwd_bar = input_action_row(
            "ssh-forward-port-input",
            &s.ssh_forward_port_input,
            "Forward another port, such as 5173",
            false,
            |s: &mut AppState| &mut s.ssh_forward_port_input,
            AppState::ssh_add_port_forward,
            small_button("ssh-forward-port-btn", "Forward", ButtonVariant::Outline),
            k,
        )
        .gap(6.0);
        tunnel_card = tunnel_card.child(fwd_bar);

        if !tunnel.forwards.is_empty() {
            let mut fwd_list = col().w_full().gap(4.0);
            for fwd in &tunnel.forwards {
                let remote_port = fwd.remote_port;
                let url = format!("http://127.0.0.1:{}", fwd.local_port);
                fwd_list = fwd_list.child(
                    row()
                        .key(format!("ssh-fwd-{remote_port}"))
                        .w_full()
                        .px(8.0)
                        .py(5.0)
                        .gap(8.0)
                        .radius(k.radius.sm)
                        .fill(c.bg_deep)
                        .center_y()
                        .child(
                            text(format!("127.0.0.1:{} → :{remote_port}", fwd.local_port))
                                .grow(1.0)
                                .shrink()
                                .font(mono_tiny(k))
                                .color(c.text_base)
                                .truncate(),
                        )
                        .child(
                            small_button("", "Copy URL", ButtonVariant::Outline)
                                .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
                                    tx.copy(url.clone());
                                    s.set_notice_banner(format!("Copied {url}"));
                                })
                                .build(k),
                        )
                        .child(
                            small_button("", "Stop", ButtonVariant::Outline)
                                .on_press(move |s: &mut AppState| {
                                    s.ssh_stop_port_forward(remote_port);
                                })
                                .build(k),
                        ),
                );
            }
            tunnel_card = tunnel_card.child(fwd_list);
        }

        body = body.child(tunnel_card);
    }

    // 2. Inline masked SSH password / key passphrase prompt (via SSH_ASKPASS)
    if let Some(prompt) = s.pending_ssh_password_prompt.as_ref() {
        let prompt_row = input_action_row(
            "ssh-password-input",
            &s.ssh_password_input,
            "SSH password or key passphrase",
            true,
            |s: &mut AppState| &mut s.ssh_password_input,
            AppState::submit_ssh_password_prompt,
            small_button("ssh-password-submit", "Sign in", ButtonVariant::Contrast)
                .disabled(is_connecting),
            k,
        )
        .child(
            small_button("ssh-password-cancel", "Cancel", ButtonVariant::Outline)
                .on_press(AppState::cancel_ssh_password_prompt)
                .build(k),
        );
        body = body.child(
            Callout::new()
                .variant(CalloutVariant::Warning)
                .title(format!("{} needs you to sign in", prompt.destination))
                .description(prompt.prompt.clone())
                .child(prompt_row)
                .build(k)
                .key("ssh-password-callout"),
        );
    }

    // 3. Saved SSH Targets
    if !s.persisted.saved_ssh_targets.is_empty() {
        let mut saved_rows = Vec::new();
        for (idx, saved) in s.persisted.saved_ssh_targets.iter().enumerate() {
            let saved_connect = saved.clone();
            let forget = SshTunnelTarget {
                host: saved.host.clone(),
                user: saved.user.clone(),
                ssh_port: saved.ssh_port,
                remote_port: saved.remote_port,
            };
            let title = saved
                .label
                .as_deref()
                .filter(|l| !l.trim().is_empty())
                .unwrap_or(&saved.host)
                .to_owned();
            let dest = match saved.user.as_deref() {
                Some(u) if !u.is_empty() => format!("{u}@{}", saved.host),
                _ => saved.host.clone(),
            };
            let detail = match saved.ssh_port {
                Some(p) if p != 22 => format!("{dest}:{p} · remote :{}", saved.remote_port),
                _ => format!("{dest} · remote :{}", saved.remote_port),
            };
            let is_connected_here = (s.connection.is_live()
                && s.active_ssh_tunnel.as_ref().is_some_and(|t| {
                    t.destination == dest && t.remote_port == saved.remote_port
                }))
                || saved
                    .environment_id
                    .as_deref()
                    .is_some_and(|id| is_active_env(s, id));
            let trailing = if is_connected_here {
                Vec::new()
            } else {
                vec![
                    small_button("", "Connect", ButtonVariant::Neutral)
                        .disabled(is_connecting)
                        .on_press(move |s: &mut AppState| {
                            s.connect_saved_ssh_target(saved_connect.clone());
                        })
                        .build(k),
                    forget_button(
                        format!("forget-ssh-{idx}"),
                        is_connecting,
                        move |s| s.request_remove_saved_ssh_target(forget.clone()),
                        k,
                    ),
                ]
            };
            saved_rows.push(host_row(
                format!("saved-ssh-{idx}"),
                title,
                detail,
                is_connected_here,
                trailing,
                k,
            ));
        }
        body = body.child(host_list("Saved servers", None, saved_rows, k));
    }

    // 4. Discovered ~/.ssh/config & known_hosts entries
    let mut found = Vec::new();
    if s.discovered_ssh_hosts.is_empty() {
        found.push(
            text("None found yet. Add a host below, or scan again after you change ~/.ssh/config.")
                .font(small_prose(k))
                .color(c.text_muted)
                .wrap(),
        );
    }
    for (idx, host) in s.discovered_ssh_hosts.iter().enumerate() {
        let (edit, connect) = (host.clone(), host.clone());
        found.push(host_row(
            format!("ssh-discovered-{idx}"),
            host.alias.clone(),
            host.display_target(),
            false,
            vec![
                meta_text(host.source, k),
                small_button("", "Edit below", ButtonVariant::Outline)
                    .on_press(move |s: &mut AppState| s.prefill_ssh_host(&edit))
                    .build(k),
                small_button("", "Connect", ButtonVariant::Neutral)
                    .disabled(is_connecting)
                    .on_press(move |s: &mut AppState| {
                        s.prefill_ssh_host(&connect);
                        s.submit_connect_modal();
                    })
                    .build(k),
            ],
            k,
        ));
    }
    body = body.child(host_list(
        "From your SSH config",
        Some(scan_button(
            "ssh-scan-hosts",
            s.is_refresh_spinning(RefreshTarget::SshHosts),
            AppState::discover_ssh_hosts,
            k,
        )),
        found,
        k,
    ));

    // 5. Custom SSH Tunnel Form
    let port_field = |label: &'static str,
                      edit: &TextEdit,
                      placeholder: &'static str,
                      on_edit: fn(&mut AppState) -> &mut TextEdit,
                      key: &'static str| {
        col()
            .grow(1.0)
            .gap(4.0)
            .child(field_label(label, k))
            .child(
                TextInput::new(edit)
                    .width(None)
                    .placeholder(placeholder)
                    .on_edit(on_edit)
                    .on_change(|s: &mut AppState, _| s.ssh_target_edited())
                    .on_submit(|s: &mut AppState, _| s.submit_connect_modal())
                    .build(k)
                    .key(key),
            )
    };
    body = body
        .child(h_rule(k))
        .child(
            labeled_field(
                "Host",
                TextInput::new(&s.ssh_host_input)
                    .width(None)
                    .placeholder("devbox, or alice@gpu.internal")
                    .on_edit(|s: &mut AppState| &mut s.ssh_host_input)
                    .on_change(|s: &mut AppState, _| s.ssh_target_edited())
                    .on_submit(|s: &mut AppState, _| s.submit_connect_modal())
                    .build(k)
                    .key("ssh-host-input"),
                k,
            )
            .gap(6.0)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(port_field(
                        "SSH port",
                        &s.ssh_port_input,
                        "22",
                        |s: &mut AppState| &mut s.ssh_port_input,
                        "ssh-port-input",
                    ))
                    .child(port_field(
                        "T3 Code port on the server",
                        &s.ssh_remote_port_input,
                        "3773",
                        |s: &mut AppState| &mut s.ssh_remote_port_input,
                        "ssh-remote-port-input",
                    )),
            ),
        )
        .child(credential_fields(s, true, k));

    body
}

pub(super) fn mount_connect(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if s.active_modal != ActiveModal::Connect {
        return;
    }
    let c = &k.c;
    let is_connecting = s.is_connecting();
    // Three equal thirds of the dialog, whatever their words take.
    const TABS: [(&str, &str, ConnectModalTab); 3] = [
        ("connect-mode-cloud", "T3 Connect", ConnectModalTab::T3Connect),
        ("connect-mode-direct", "Direct or local", ConnectModalTab::Direct),
        ("connect-mode-ssh", "SSH", ConnectModalTab::Ssh),
    ];
    let mut mode_tabs = SegmentedControl::new(
        &TABS.map(|tab| tab.1),
        TABS.iter().position(|tab| tab.2 == s.connect_tab),
    )
    .key("connect-mode-tabs")
    .width(None);
    for (i, tab) in TABS.iter().enumerate() {
        mode_tabs = mode_tabs.segment_key(i, tab.0);
    }
    let mode_tabs = mode_tabs
        .on_pick(|s: &mut AppState, i, tx| {
            let tab = TABS[i].2;
            if tab == ConnectModalTab::Ssh
                && s.discovered_ssh_hosts.is_empty()
                && !s.suppress_auto_connect
            {
                s.discover_ssh_hosts();
            }
            s.connect_tab = tab;
            let target = match tab {
                ConnectModalTab::Ssh => "ssh-host-input",
                ConnectModalTab::Direct => "connect-url-input",
                ConnectModalTab::T3Connect if s.cloud_account().is_some() => return,
                ConnectModalTab::T3Connect => match s.cloud_auth_step {
                    ClerkAuthStep::Idle => "cloud-email-input",
                    ClerkAuthStep::AwaitingEmailCode { .. } => "cloud-otp-input",
                    ClerkAuthStep::AwaitingPassword { .. } => "cloud-pw-input",
                    _ => "cloud-2fa-input",
                },
            };
            tx.focus(target, false);
        })
        .build(k);

    // The dialog body clips at its top edge, which hides the control's top border.
    let mut body = col().w_full().pt(1.0).gap(12.0).child(mode_tabs);

    if let Some(status) = s.pending_additive_status.as_ref() {
        body = body.child(
            Callout::new()
                .variant(CalloutVariant::Info)
                .title("Adding environment")
                .description(status.clone())
                .build(k)
                .key("connect-additive-status"),
        );
    }

    if let Some(err) = s.connect_error.as_ref() {
        body = body.child(
            Callout::new()
                .variant(CalloutVariant::Danger)
                .title("Couldn’t connect")
                .description(err.clone())
                .build(k)
                .key("connect-modal-error"),
        );
    }

    // Explicit approval when a saved server answers with a different environmentId, whichever tab
    // it was reached from.
    if let Some(mismatch) = s.pending_identity_mismatch.as_ref() {
        body = body.child(
            Callout::new()
                .variant(CalloutVariant::Danger)
                .title("This isn't the server you saved")
                .description(format!(
                    "{} answered as {} ({}) instead of {}, so your token wasn't sent. Continue only if you know why it changed.",
                    mismatch.destination(), mismatch.actual_label, mismatch.actual_id, mismatch.expected_id
                ))
                .action(
                    small_button("trust-mismatch-btn", "Trust it and connect", ButtonVariant::Danger)
                        .disabled(is_connecting || mismatch.request.is_none())
                        .on_press(|s: &mut AppState| s.trust_mismatched_environment())
                        .build(k),
                )
                .build(k)
                .key("identity-mismatch-callout"),
        );
    }

    if s.connect_tab == ConnectModalTab::T3Connect {
        body = body.child(build_t3_connect_tab(s, k, is_connecting));
    } else if s.connect_tab == ConnectModalTab::Ssh {
        body = body.child(build_ssh_tab(s, k, is_connecting));
    } else {
        let local_card = info_card(k)
            .child(icon(&ICON_SERVER, 14.0).color(if s.local_server_running {
                c.success.fg
            } else {
                c.info.fg
            }))
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .gap(2.0)
                    .child(
                        text(if s.local_server_running {
                            "Local server is running"
                        } else {
                            "Local server"
                        })
                        .font(k.ty.ui_medium)
                        .color(c.text_base),
                    )
                    .child(
                        text(s.local_server_url.clone().unwrap_or_else(|| {
                            "Run a private server on this computer. You're signed in automatically."
                                .to_owned()
                        }))
                        .font(small_prose(k))
                        .color(c.text_muted)
                        .wrap(),
                    ),
            )
            .child(if s.local_server_running {
                small_button("stop-local-server", "Stop", ButtonVariant::Danger)
                    .on_press(|s: &mut AppState| s.stop_local_server())
                    .build(k)
            } else {
                small_button("start-local-server", "Start local server", ButtonVariant::Neutral)
                    .disabled(is_connecting)
                    .on_press(|s: &mut AppState| s.start_local_server())
                    .build(k)
            });

        body = body.child(local_card);

        // Discovered already-running local servers (e.g. Electron host or `t3 serve` / `t3 up`).
        let mut found = Vec::new();
        for (idx, srv) in s.discovered_local_servers.iter().enumerate() {
            let ver = srv
                .server_version
                .as_deref()
                .map(|v| format!(" · v{v}"))
                .unwrap_or_default();
            let is_connected_here = is_active_env(s, &srv.environment_id);
            let is_pooled_here = is_pooled_live_env(s, &srv.environment_id);
            let srv_id = srv.environment_id.clone();
            let trailing = if is_connected_here {
                Vec::new()
            } else if is_pooled_here {
                vec![
                    small_button(
                        format!("focus-discovered-{idx}"),
                        "Focus",
                        ButtonVariant::Outline,
                    )
                    .on_press(move |s: &mut AppState| {
                        s.focus_environment(&srv_id, None);
                        s.close_connect();
                    })
                    .build(k),
                ]
            } else {
                vec![
                    small_button(
                        format!("prefill-discovered-{idx}"),
                        "Use a code",
                        ButtonVariant::Outline,
                    )
                    .on_press(move |s: &mut AppState| {
                        s.prefill_discovered_local_server(idx);
                    })
                    .build(k),
                    small_button(
                        format!("attach-discovered-{idx}"),
                        if s.connection.is_live() { "Add" } else { "Connect" },
                        ButtonVariant::Neutral,
                    )
                    .disabled(is_connecting)
                    .on_press(move |s: &mut AppState| {
                        if s.connection.is_live() {
                            s.add_discovered_local_server(idx);
                        } else {
                            s.attach_discovered_local_server(idx);
                        }
                    })
                    .build(k),
                ]
            };
            found.push(host_row(
                format!("discovered-local-{idx}"),
                srv.label.clone(),
                format!("{}{ver}", compact_host(&srv.origin)),
                is_connected_here || is_pooled_here,
                trailing,
                k,
            ));
        }
        body = body.child(host_list(
            "Running on this computer",
            Some(scan_button(
                "scan-local-servers",
                s.is_refresh_spinning(RefreshTarget::LocalServers),
                AppState::discover_local_servers,
                k,
            )),
            found,
            k,
        ));

        if !s.persisted.saved_environments.is_empty() {
            let mut saved_rows = Vec::new();
            for (idx, env) in s.persisted.saved_environments.iter().enumerate() {
                let env_connect = env.clone();
                let env_focus_id = env.id.clone();
                let env_remove = env.id.clone();
                let is_connected_here = is_active_env(s, &env.id);
                let is_pooled_here = is_pooled_live_env(s, &env.id);
                let mut trailing = Vec::new();
                if env.paired_over_https {
                    trailing.push(meta_text("HTTPS only", k));
                }
                if is_pooled_here {
                    trailing.push(
                        small_button(
                            format!("saved-env-focus-{idx}"),
                            "Focus",
                            ButtonVariant::Outline,
                        )
                        .on_press(move |s: &mut AppState| {
                            s.focus_environment(&env_focus_id, None);
                            s.close_connect();
                        })
                        .build(k),
                    );
                } else if !is_connected_here {
                    trailing.push(
                        small_button(
                            format!("saved-env-connect-{idx}"),
                            if s.connect_additive_mode && s.connection.is_live() {
                                "Add"
                            } else {
                                "Connect"
                            },
                            ButtonVariant::Neutral,
                        )
                        .disabled(is_connecting)
                        .on_press(move |s: &mut AppState| {
                            s.connect_saved_environment(env_connect.clone())
                        })
                        .build(k),
                    );
                    trailing.push(forget_button(
                        format!("forget-env-{idx}"),
                        is_connecting,
                        move |s| s.remove_saved_environment(&env_remove),
                        k,
                    ));
                }
                saved_rows.push(host_row(
                    format!("saved-env-{idx}"),
                    env.label.clone(),
                    compact_host(&env.base_url).to_owned(),
                    is_connected_here || is_pooled_here,
                    trailing,
                    k,
                ));
            }
            body = body.child(host_list("Saved servers", None, saved_rows, k));
        }

        body = body
            .child(h_rule(k))
            .child(
                labeled_field(
                    "Server URL or pairing link",
                    server_url_input(s, "http://127.0.0.1:3773, or a pairing link")
                        .on_submit(|s: &mut AppState, _| s.submit_connect_modal())
                        .build(k)
                        .key("connect-url-input"),
                    k,
                )
                .child(
                    text("To get a link, run t3 pair on the server. Add --tailscale to reach it over Tailscale.")
                        .font(small_prose(k))
                        .color(c.text_muted)
                        .wrap(),
                ),
            );

        body = body.children(plain_http_warning(s, k));
        body = body.child(credential_fields(s, false, k));
    }

    let mut footer = row().w_full().gap(8.0).center_y();
    if s.connection.is_live() || matches!(s.connection, ConnectionState::Offline { .. }) {
        footer = footer.child(
            Button::new(if matches!(s.connection, ConnectionState::Offline { .. }) {
                "Stop reconnecting"
            } else {
                "Disconnect"
            })
            .variant(ButtonVariant::Outline)
            .on_press(|s: &mut AppState| s.disconnect_from_server())
            .build(k)
            .key("connect-disconnect"),
        );
    }
    footer = footer.child(el().grow(1.0)).child(
        Button::new(if s.connect_tab == ConnectModalTab::T3Connect && !is_connecting {
            "Close"
        } else {
            "Cancel"
        })
        .variant(ButtonVariant::Neutral)
        .on_press(|s: &mut AppState| {
            if s.is_connecting() {
                s.cancel_connecting();
            } else {
                s.close_connect();
                s.resume_workspace_focus();
            }
        })
        .build(k)
        .key("connect-cancel"),
    );
    let additive = s.connect_additive_mode && s.connection.is_live();
    let submit_key = match s.connect_tab {
        ConnectModalTab::Direct => Some("connect-submit"),
        ConnectModalTab::Ssh => Some("connect-ssh-submit"),
        ConnectModalTab::T3Connect => None,
    };
    if let Some(key) = submit_key {
        footer = footer.child(
            Button::new(if is_connecting {
                "Connecting…"
            } else if additive {
                "Add environment"
            } else {
                "Connect"
            })
            .variant(ButtonVariant::Contrast)
            .disabled(is_connecting)
            .on_press(AppState::submit_connect_modal)
            .build(k)
            .key(key),
        );
    }

    let dialog_title = if additive {
        "Add environment"
    } else {
        "Connect to T3 Code"
    };
    Dialog::new("connect", dialog_title)
        .open(true)
        .width(600.0)
        .fit()
        .body_padded(true)
        .body_scrollable(true)
        .child(body)
        .footer(footer)
        .on_close(|s: &mut AppState| {
            s.close_connect();
            s.resume_workspace_focus();
        })
        .build(k, layer);
}
