#![forbid(unsafe_code)]

use rune::{Color, Cursor, El, ScrollSpec, Tx, col, el, icon, row, text};
use rune_kit::{ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Placement};

use crate::app::{AppState, DeleteTarget, PanelOption, RightPanelSurface, RightPanelSurfaceKind};
use crate::protocol::{
    ResolvedThreadPr, ThreadShell, format_subagent_display_title, format_subagent_elapsed,
    is_subagent_status_active, parse_iso8601_utc_secs,
};
use crate::ui::theme::{
    ICON_ARROW_UP_RIGHT, ICON_CHEVRON_DOWN, ICON_CLOSE, ICON_COMPOSE, ICON_DIFF,
    ICON_DOCK_CARD, ICON_FILE, ICON_GLOBE, ICON_LINK, ICON_MAXIMIZE, ICON_MINIMIZE, ICON_PLUS,
    ICON_PR, ICON_SPARK, ICON_STOP, ICON_TERMINAL, ICON_TRASH, SCROLL_FADE, centered_status,
    close_icon_btn, group_label, h_rule, icon_tile, icon_tooltip, is_dark, key_cap,
    loading_spinner, meta_medium_font, pr_look, pr_state_rank, pressable, provider_badge_mark,
    scroll_pane, small_button, status_dot, v_hairline,
};
use crate::ui::{browser, composer, diff_view, files_view, inspector, pr_detail_view, terminal, timeline};

/// Longest side chat title, in characters, a panel tab shows whole.
const TAB_TITLE_MAX: usize = 22;

fn truncate_tab_title(raw: &str, fallback: &str) -> String {
    if raw.is_empty() {
        fallback.to_owned()
    } else if raw.chars().count() > TAB_TITLE_MAX {
        let mut t: String = raw.chars().take(TAB_TITLE_MAX - 1).collect();
        t.push('…');
        t
    } else {
        raw.to_owned()
    }
}

fn surface_tab_meta(
    s: &AppState,
    surface: &RightPanelSurface,
    k: &Kit,
) -> (&'static rune::Icon, Color, String, bool) {
    let c = &k.c;
    match &surface.kind {
        RightPanelSurfaceKind::Diff => (&ICON_DIFF, c.icon_muted, "Diff".to_owned(), false),
        RightPanelSurfaceKind::Files => (&ICON_FILE, c.icon_muted, "Files".to_owned(), false),
        RightPanelSurfaceKind::PullRequest(pr) => {
            let live = s.resolved_live_thread_pr(s.active_thread(), pr);
            let look = pr_look(live.state.as_deref(), live.is_draft, k);
            (look.icon, look.color, format!("#{}", pr.number), false)
        }
        RightPanelSurfaceKind::LinkedPullRequests => {
            (&ICON_LINK, c.icon_muted, "Linked PRs".to_owned(), false)
        }
        RightPanelSurfaceKind::SideChat { thread_id, title } => {
            let shell = s.thread_by_id(thread_id);
            let live_title = shell
                .map(|t| t.title.as_str())
                .filter(|t| !t.trim().is_empty())
                .unwrap_or(title.as_str());
            let short = truncate_tab_title(live_title, "Side chat");
            let busy = shell.is_some_and(ThreadShell::is_busy);
            (&ICON_COMPOSE, c.icon_muted, short, busy)
        }
        RightPanelSurfaceKind::Subagent {
            thread_id, title, ..
        } => {
            let shell = s.thread_by_id(thread_id);
            let live_rec = s.subagent_record_for_child(thread_id);
            let raw_title = shell
                .map(|t| t.title.as_str())
                .filter(|t| !t.trim().is_empty())
                .or_else(|| {
                    live_rec
                        .and_then(|r| r.title.as_deref())
                        .filter(|t| !t.trim().is_empty())
                })
                .unwrap_or(title.as_str());
            let clean = format_subagent_display_title(raw_title);
            let short = truncate_tab_title(&clean, "Subagent");
            let busy = s.is_thread_effectively_busy(thread_id);
            (&ICON_SPARK, c.icon_accent, short, busy)
        }
        RightPanelSurfaceKind::Terminal => {
            (&ICON_TERMINAL, c.icon_muted, "Terminal".to_owned(), false)
        }
        RightPanelSurfaceKind::Browser => {
            (&ICON_GLOBE, c.icon_muted, "Browser".to_owned(), false)
        }
        RightPanelSurfaceKind::Details => {
            (&ICON_DOCK_CARD, c.icon_muted, "Thread & Git".to_owned(), false)
        }
    }
}

fn option_icon(option: PanelOption) -> &'static rune::Icon {
    match option {
        PanelOption::Diff => &ICON_DIFF,
        PanelOption::Files => &ICON_FILE,
        PanelOption::PullRequest => &ICON_PR,
        PanelOption::LinkedPullRequests => &ICON_LINK,
        PanelOption::SideChat => &ICON_COMPOSE,
        PanelOption::Terminal => &ICON_TERMINAL,
        PanelOption::Browser => &ICON_GLOBE,
        PanelOption::Details => &ICON_DOCK_CARD,
    }
}

/// Everything the panel can open. The `+` menu and the empty panel show the same list; `prefix`
/// tells their rows apart.
fn option_rows(s: &AppState, prefix: &str, k: &Kit) -> El {
    let c = &k.c;
    let letters = s.panel_letters_active();
    col().w_full().gap(1.0).children(PanelOption::ALL.into_iter().map(|option| {
        let enabled = s.can_open_panel_option(option);
        let suffix = match option {
            PanelOption::Diff => "diff",
            PanelOption::Files => "files",
            PanelOption::PullRequest => "pr",
            PanelOption::LinkedPullRequests => "linked-prs",
            PanelOption::SideChat => "side-chat",
            PanelOption::Terminal => "terminal",
            PanelOption::Browser => "browser",
            PanelOption::Details => "details",
        };
        let r = row()
            .key(format!("{prefix}-{suffix}"))
            .role("button")
            .label(option.label())
            .w_full()
            .h(32.0)
            .px(9.0)
            .gap(10.0)
            .radius(7.0)
            .center_y()
            .child(icon(option_icon(option), 14.0).color(if enabled {
                c.icon_muted
            } else {
                c.text_faint.alpha(0.45)
            }))
            .child(
                text(option.label())
                    .grow(1.0)
                    .shrink()
                    .font(k.ty.ui)
                    .color(if enabled { c.text_base } else { c.text_faint.alpha(0.6) })
                    .truncate(),
            )
            .children((enabled && letters).then(|| key_cap(option.letter(), k)));
        if enabled {
            pressable(r, false, k).on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.open_panel_option(option);
                s.apply_pending_layout_effects(tx);
            })
        } else {
            r
        }
    }))
}

/// An open panel with nothing in it lists what it can show.
fn render_empty_launcher(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    col()
        .key("rp-empty-launcher")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .center()
        .px(24.0)
        .pb(38.0)
        .child(
            col()
                .w_full()
                .max_w(300.0)
                .gap(10.0)
                .child(
                    col()
                        .w_full()
                        .px(9.0)
                        .gap(2.0)
                        .child(text("Open beside the chat").font(k.ty.ui_medium).color(c.text_base))
                        .child(
                            text("Each one opens as a tab. Add more with +.")
                                .font(k.ty.small)
                                .color(c.text_muted)
                                .wrap(),
                        ),
                )
                .child(option_rows(s, "rp-launch", k)),
        )
}

struct EmbeddedThreadSpec {
    root_key: String,
    retry_key: String,
    scroll_bottom_key: String,
    loading_title: &'static str,
    loading_body: &'static str,
    error_title: &'static str,
    error_body: &'static str,
    empty_fallback: El,
    focus_composer_on_jump: bool,
    footer_divider: bool,
    custom_footer: Option<El>,
}

/// Shared embedded timeline stage for both right-panel Side Chat tabs and Subagent tabs:
/// renders the subheader, scrollable feed + loading/retry/empty states, fallback selection quote
/// toolbar, floating scroll-to-bottom button, model picker popover, and composer/read-only footer.
fn embedded_thread_stage(
    s: &AppState,
    thread_id: &str,
    shell: Option<&ThreadShell>,
    subheader: Option<El>,
    has_selection_anchor: bool,
    spec: EmbeddedThreadSpec,
    k: &Kit,
) -> El {
    let c = &k.c;
    let items = s
        .timelines
        .get(thread_id)
        .map(crate::tracked::TrackedVec::as_slice)
        .unwrap_or(&[]);

    let mut feed = col()
        .w_full()
        .min_w(0.0)
        .gap(timeline::message_gap(s).min(10.0));
    if items.is_empty() {
        let is_loading = s.loading_threads.contains(thread_id)
            || matches!(s.connection, crate::app::ConnectionState::Connecting(_));
        let expects_history = s.connection.is_live()
            && shell.is_some_and(|t| t.item_count > 0)
            && !s.timelines.contains_key(thread_id);
        if is_loading || expects_history {
            let retry_tid = thread_id.to_owned();
            let empty_box = centered_status(
                is_loading.then(|| loading_spinner(14.0, c.text_muted)),
                if is_loading {
                    spec.loading_title
                } else {
                    spec.error_title
                },
                Some(if is_loading {
                    spec.loading_body
                } else {
                    spec.error_body
                }),
                (!is_loading).then(|| {
                    small_button(spec.retry_key, "Retry loading", ButtonVariant::Outline)
                        .on_press(move |s: &mut AppState| s.retry_load_thread(&retry_tid, true))
                        .build(k)
                }),
                k,
            )
            .py(40.0);
            feed = feed.child(empty_box);
        } else {
            feed = feed.child(spec.empty_fallback);
        }
    } else {
        let chat_k = timeline::chat_kit(s, k);
        let panel_w = s.right_panel_w.get();
        let feed_w = ((if panel_w > 0.0 { panel_w } else { s.inspector.width() }) - 32.0)
            .max(200.0)
            .floor();
        feed = timeline::append_timeline_items_plain(
            feed, s, items, shell, None, feed_w, false, &chat_k,
        );
    }

    let scroll_key = format!("side-chat-scroll/{thread_id}");
    let tid_bottom = thread_id.to_owned();
    let away_from_bottom = s.side_chat_away_from_bottom.contains(thread_id);
    let scroll_area = scroll_pane(
        format!("side-chat-area/{thread_id}"),
        scroll_key.clone(),
        col()
            .key(scroll_key.clone())
            .px(16.0)
            .py(14.0)
            .scroll(ScrollSpec { stick_bottom: true })
            .scroll_anchor()
            .on_at_bottom_if(move |s: &mut AppState, at_bottom: bool| {
                if at_bottom {
                    s.side_chat_away_from_bottom.remove(&tid_bottom)
                } else {
                    s.side_chat_away_from_bottom.insert(tid_bottom.clone())
                }
            })
            .child(feed),
        k,
    );

    let mut stage = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(scroll_area)
        // Fallback when no live selection rect exists; live drags anchor above the selection.
        .children(timeline::fallback_selection_quote_toolbar(
            s,
            thread_id,
            has_selection_anchor,
            false,
            0.0,
            if away_from_bottom { 46.0 } else { 12.0 },
            k,
        ));

    if away_from_bottom {
        let sk_jump = scroll_key.clone();
        let tid_jump = thread_id.to_owned();
        let focus_on_jump = spec.focus_composer_on_jump;
        let jump_btn = icon_tooltip(
            icon_tile(
                28.0,
                14.0,
                "Scroll to bottom",
                &ICON_CHEVRON_DOWN,
                13.0,
                c.text_base,
                k,
            )
            .fill(c.layer_01)
            .border(1.0, c.border_base)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.side_chat_away_from_bottom.remove(&tid_jump);
                tx.scroll_to_bottom(&sk_jump);
                if focus_on_jump && s.can("orchestration:operate") {
                    s.side_chat_composer_mut(&tid_jump).focused = true;
                    tx.focus(format!("side-chat-input/{tid_jump}"), false);
                }
            }),
            spec.scroll_bottom_key,
            "Scroll to bottom",
            None,
            Placement::Top,
        );
        stage = stage.child(
            col()
                .pin(None, None, Some(14.0), Some(10.0))
                .child(jump_btn),
        );
    }

    let footer = if let Some(custom_footer) = spec.custom_footer {
        custom_footer
    } else {
        if s.side_chat_model_picker_thread.as_deref() == Some(thread_id) {
            stage = stage.child(
                row()
                    .pin(Some(12.0), None, Some(12.0), Some(6.0))
                    .justify_end()
                    .child(composer::side_chat_model_picker_popover(s, thread_id, k)),
            );
        }
        composer::side_chat_composer(s, thread_id, &scroll_key, k)
    };

    let mut root = col()
        .key(spec.root_key)
        .w_full()
        .grow(1.0)
        .min_h(0.0);
    if let Some(bar) = subheader {
        root = root.child(bar).child(h_rule(k));
    }
    root = root.child(stage);
    if spec.footer_divider {
        root = root.child(h_rule(k));
    }
    root.child(footer)
}

fn side_chat_live_title<'a>(s: &'a AppState, thread_id: &str, fallback: &'a str) -> &'a str {
    s.all_threads_iter()
        .find(|t| t.id == thread_id)
        .map(|t| t.title.as_str())
        .filter(|t| !t.trim().is_empty())
        .unwrap_or(if fallback.is_empty() { "Side chat" } else { fallback })
}

/// Trailing Side Chat actions (`Add to chat` + Delete), shared between the inline `rp-tabbar` slot
/// and the fallback secondary strip when narrow or when the tab truncated the title.
fn side_chat_actions(s: &AppState, thread_id: &str, k: &Kit) -> (El, El) {
    let c = &k.c;
    let can_operate = s.can("orchestration:operate");
    let can_add_to_chat = s.side_chat_has_user_message(thread_id);
    let tid_add = thread_id.to_owned();
    let tid_del = thread_id.to_owned();

    let mut add_btn = row()
        .role("button")
        .label("Add to chat")
        .h(24.0)
        .px(8.0)
        .radius(k.radius.sm)
        .center_y()
        .shrink_by(0.0)
        .cursor(if can_add_to_chat {
            Cursor::Pointer
        } else {
            Cursor::Default
        })
        .hover_fill(if can_add_to_chat { c.layer_02 } else { Color::TRANSPARENT })
        .fill(Color::TRANSPARENT)
        .child(
            text("Add to chat")
                .font(meta_medium_font(k))
                .color(if can_add_to_chat {
                    c.text_muted
                } else {
                    c.text_faint.alpha(0.45)
                })
                .nowrap(),
        );
    if can_add_to_chat {
        add_btn = add_btn
            .hover_fill(c.layer_02)
            .on_press(move |s: &mut AppState| s.add_side_chat_to_main_composer(&tid_add));
    }
    let add_btn = icon_tooltip(
        add_btn,
        format!("side-chat-add/{thread_id}"),
        if can_add_to_chat {
            "Add side chat to main thread"
        } else {
            "Available after the first message"
        },
        None,
        Placement::Bottom,
    );

    let delete_btn = icon_tooltip(
        IconButton::new(&ICON_TRASH)
            .label("Delete side chat")
            .control_size(ControlSize::Small)
            .variant(IconButtonVariant::GhostMuted)
            .disabled(!can_operate)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.ask_delete(DeleteTarget::SideChat(tid_del.clone()), tx)
            })
            .build(k),
        format!("side-chat-delete/{thread_id}"),
        "Delete side chat",
        None,
        Placement::Bottom,
    );
    (add_btn, delete_btn)
}

/// Whether Side Chat's actions (`Add to chat` + Delete) can fold directly into the trailing edge
/// of `rp-tabbar` so the mostly-empty second header bar disappears and reclaims ~36px of height.
fn fold_side_chat_into_tabbar(
    s: &AppState,
    thread_id: &str,
    title: &str,
    tab_count: usize,
) -> bool {
    let live_title = side_chat_live_title(s, thread_id, title);
    if live_title.chars().count() > TAB_TITLE_MAX {
        return false;
    }
    let panel_w = s.right_panel_w.get();
    let effective_w = if panel_w.is_finite() && panel_w > 0.0 {
        panel_w
    } else {
        s.inspector.width()
    };
    // Need enough room for open tabs + inline actions (~120px) + maximize/close (~56px).
    let needed = (tab_count.min(4) as f32) * 96.0 + 210.0;
    effective_w >= needed.max(340.0)
}

/// Mirrors Electron `SideThreadPane` + embedded `<ChatView embedded={parentPanel} />`:
/// clean embedded timeline with scroll-to-bottom and shared composer; header actions fold into
/// `rp-tabbar` whenever room permits and only drop to a compact secondary strip when narrow or
/// when the tab truncated a long title.
fn render_side_chat_surface(
    s: &AppState,
    thread_id: &str,
    title: &str,
    folded_in_tabbar: bool,
    has_selection_anchor: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let side_shell = s.all_threads_iter().find(|t| t.id == thread_id);
    let live_title = side_chat_live_title(s, thread_id, title);

    let subheader = (!folded_in_tabbar).then(|| {
        let (add_btn, delete_btn) = side_chat_actions(s, thread_id, k);
        let mut bar = row()
            .key(format!("side-chat-header/{thread_id}"))
            .w_full()
            .h(32.0)
            .pl(12.0)
            .pr(6.0)
            .gap(4.0)
            .center_y();
        // Only a title the tab had to cut is worth repeating.
        bar = if live_title.chars().count() > TAB_TITLE_MAX {
            bar.child(
                text(live_title.to_owned())
                    .key(format!("side-chat-title/{thread_id}"))
                    .grow(1.0)
                    .shrink()
                    .font(meta_medium_font(k))
                    .color(c.text_base)
                    .truncate(),
            )
        } else {
            bar.child(el().grow(1.0))
        };
        bar.child(add_btn).child(delete_btn)
    });

    let empty_fallback = centered_status(
        None,
        "Ask a side question",
        Some("Explore a tangent without interrupting the main thread."),
        None,
        k,
    )
    .py(40.0);

    embedded_thread_stage(
        s,
        thread_id,
        side_shell,
        subheader,
        has_selection_anchor,
        EmbeddedThreadSpec {
            root_key: format!("rp-side-chat/{thread_id}"),
            retry_key: format!("side-chat-retry/{thread_id}"),
            scroll_bottom_key: format!("side-chat-scroll-bottom/{thread_id}"),
            loading_title: "Loading side chat…",
            loading_body: "Syncing messages from the connected host.",
            error_title: "Side chat didn't load",
            error_body: "The connection may have blipped while opening this side chat.",
            empty_fallback,
            focus_composer_on_jump: true,
            footer_divider: false,
            custom_footer: None,
        },
        k,
    )
}

/// Mirrors Electron `SideThreadPane` (`SubagentPaneHeader` + embedded timeline + read-only
/// `ProviderSubagentBar` for provider-native subagents or composer for app-owned subagents).
fn render_subagent_surface(
    s: &AppState,
    thread_id: &str,
    title: &str,
    driver_hint: Option<&str>,
    has_selection_anchor: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let dark = is_dark(k);
    let can_operate = s.can("orchestration:operate");
    let sub_shell = s.all_threads_iter().find(|t| t.id == thread_id);
    let live_rec = s.subagent_record_for_child(thread_id);
    let raw_title = sub_shell
        .map(|t| t.title.as_str())
        .filter(|t| !t.trim().is_empty())
        .or_else(|| {
            live_rec
                .and_then(|r| r.title.as_deref())
                .filter(|t| !t.trim().is_empty())
        })
        .unwrap_or(if title.is_empty() { "Subagent" } else { title });
    let live_title = format_subagent_display_title(raw_title);

    let effective_driver = driver_hint
        .filter(|d| !d.is_empty())
        .or_else(|| live_rec.and_then(|r| r.driver.as_deref()))
        .or_else(|| sub_shell.map(|sh| sh.model_selection.provider_label()));

    let live_status = live_rec
        .map(|r| r.status.as_str())
        .filter(|st| !st.is_empty())
        .or_else(|| {
            sub_shell
                .and_then(|sh| sh.activity_run_status.as_deref())
                .filter(|st| !st.is_empty())
        })
        .or_else(|| sub_shell.map(|sh| sh.status.as_str()))
        .unwrap_or("idle");
    let active = is_subagent_status_active(live_status) || s.is_thread_effectively_busy(thread_id);
    let failed = live_status == "failed" || live_status == "error";
    let status_label = match live_status {
        "pending" | "queued" => "Queued",
        "starting" | "running" | "in_progress" => "Running",
        "waiting" => "Waiting",
        "completed" => "Completed",
        "failed" | "error" => "Failed",
        "cancelled" | "interrupted" => "Stopped",
        _ if active => "Running",
        _ => "Idle",
    };

    let started_secs = live_rec
        .and_then(|r| r.started_at.as_deref())
        .or_else(|| {
            sub_shell.and_then(|sh| {
                sh.activity_run_started_at
                    .as_deref()
                    .or(sh.latest_run_started_at.as_deref())
            })
        })
        .and_then(parse_iso8601_utc_secs);
    let completed_secs = if active {
        None
    } else {
        live_rec
            .and_then(|r| r.completed_at.as_deref().or(r.updated_at.as_deref()))
            .or_else(|| sub_shell.and_then(|sh| sh.latest_run_completed_at.as_deref()))
            .and_then(parse_iso8601_utc_secs)
    };
    let elapsed_label = started_secs.map(|start| {
        let end = if active {
            s.clock_now_secs()
        } else {
            completed_secs.unwrap_or_else(|| s.clock_now_secs())
        };
        format_subagent_elapsed((end - start).max(0))
    });

    let is_provider_native = sub_shell.is_some_and(ThreadShell::is_provider_native_subagent)
        || live_rec.is_some_and(|r| r.origin.as_deref() == Some("provider_native"));

    let leading_icon = match effective_driver {
        Some(drv) if !drv.is_empty() => provider_badge_mark(drv, 15.0, dark, k),
        _ => icon(&ICON_SPARK, 13.5).color(c.icon_accent),
    };

    let tid_main = thread_id.to_owned();
    let open_main_btn = icon_tooltip(
        IconButton::new(&ICON_ARROW_UP_RIGHT)
            .label("Open in main view")
            .control_size(ControlSize::Small)
            .variant(IconButtonVariant::GhostMuted)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.select_thread(tid_main.clone());
                s.apply_pending_layout_effects(tx);
            })
            .build(k),
        format!("subagent-open-main/{thread_id}"),
        "Open in main view",
        None,
        Placement::Bottom,
    );

    let mut subheader = row()
        .key(format!("subagent-header/{thread_id}"))
        .w_full()
        .h(36.0)
        .pl(10.0)
        .pr(6.0)
        .gap(6.0)
        .center_y()
        .child(leading_icon)
        .child(
            text(live_title.clone())
                .key(format!("subagent-title/{thread_id}"))
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .font(k.ty.small_medium)
                .color(c.text_base)
                .truncate(),
        );

    let status_color = if active {
        c.info.fg
    } else if failed {
        c.danger.fg
    } else {
        c.text_muted
    };
    let mut status_row = row().gap(4.0).center_y().shrink_by(0.0).child(
        text(status_label)
            .font(k.ty.small_medium)
            .color(status_color),
    );
    if let Some(elapsed) = elapsed_label {
        status_row = status_row
            .child(text("·").font(k.ty.small).color(c.text_faint))
            .child(
                text(elapsed)
                    .font(k.ty.small)
                    .font_features([(*b"tnum", 1)])
                    .color(c.text_muted),
            );
    }
    subheader = subheader.child(status_row);

    if can_operate && active && s.can_stop_subagent_child(thread_id) {
        let tid_stop = thread_id.to_owned();
        subheader = subheader.child(icon_tooltip(
            IconButton::new(&ICON_STOP)
                .label("Stop subagent")
                .control_size(ControlSize::Small)
                .variant(IconButtonVariant::GhostMuted)
                .on_press(move |s: &mut AppState| s.stop_subagent_child(&tid_stop))
                .build(k),
            format!("subagent-stop/{thread_id}"),
            "Stop subagent",
            None,
            Placement::Bottom,
        ));
    }
    subheader = subheader.child(open_main_btn);

    let empty_fallback = if active {
        let detail = live_rec
            .and_then(|r| r.progress.as_deref())
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .unwrap_or("Waiting for the first steps from the agent.");
        centered_status(
            Some(loading_spinner(14.0, c.bg_accent)),
            "Subagent is running…",
            Some(detail),
            None,
            k,
        )
        .py(40.0)
    } else {
        let result_text = live_rec
            .and_then(|r| r.result.as_deref())
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .unwrap_or("This subagent completed without additional transcript steps.");
        centered_status(
            None,
            "No subagent steps recorded yet",
            Some(result_text),
            None,
            k,
        )
        .py(40.0)
    };

    let custom_footer = is_provider_native.then(|| {
        let model_label = live_rec
            .and_then(|r| r.model.as_deref())
            .filter(|m| !m.trim().is_empty())
            .or_else(|| {
                sub_shell
                    .map(|sh| sh.model_selection.model.as_str())
                    .filter(|m| !m.trim().is_empty())
            })
            .unwrap_or("Provider subagent");
        let bar_icon = match effective_driver {
            Some(drv) if !drv.is_empty() => provider_badge_mark(drv, 14.0, dark, k),
            _ => icon(&ICON_SPARK, 13.0).color(c.icon_accent),
        };
        row()
            .key(format!("subagent-readonly-bar/{thread_id}"))
            .w_full()
            .px(12.0)
            .py(10.0)
            .gap(8.0)
            .center_y()
            .fill(c.layer_01.alpha(0.65))
            .child(bar_icon)
            .child(
                text(model_label.to_owned())
                    .font(k.ty.small_medium)
                    .color(c.text_base)
                    .truncate()
                    .shrink(),
            )
            .child(el().grow(1.0))
            .child(
                text("Read-only provider subagent")
                    .font(k.ty.small)
                    .color(c.text_faint)
                    .shrink_by(0.0),
            )
    });

    embedded_thread_stage(
        s,
        thread_id,
        sub_shell,
        Some(subheader),
        has_selection_anchor,
        EmbeddedThreadSpec {
            root_key: format!("rp-subagent/{thread_id}"),
            retry_key: format!("subagent-retry/{thread_id}"),
            scroll_bottom_key: format!("subagent-scroll-bottom/{thread_id}"),
            loading_title: "Loading subagent…",
            loading_body: "Syncing live activity from the connected host.",
            error_title: "Subagent didn't load",
            error_body: "The connection may have blipped while opening this subagent.",
            empty_fallback,
            focus_composer_on_jump: false,
            footer_divider: true,
            custom_footer,
        },
        k,
    )
}

fn render_linked_pull_requests_surface(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let Some(thr) = s.active_thread() else {
        return centered_status(
            None,
            "Select a thread to see its pull requests.",
            None,
            None,
            k,
        )
        .grow(1.0)
        .min_h(0.0);
    };

    let mut prs: Vec<ResolvedThreadPr> = thr
        .active_pull_requests()
        .into_iter()
        .map(|pr| s.resolved_live_thread_pr(Some(thr), &pr))
        .collect();
    prs.sort_by(|a, b| {
        pr_state_rank(a)
            .cmp(&pr_state_rank(b))
            .then_with(|| b.number.cmp(&a.number))
    });

    let mut list = col()
        .key("rp-linked-prs-list")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(12.0)
        .py(10.0)
        .gap(4.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            row().px(6.0).pb(4.0).child(group_label(
                "Linked pull requests",
                (!prs.is_empty()).then_some(prs.len()),
                k,
            )),
        );

    if prs.is_empty() {
        list = list.child(
            text("No pull requests linked to this thread yet.")
                .px(6.0)
                .pt(8.0)
                .font(k.ty.ui)
                .color(c.text_muted),
        );
    } else {
        for pr in prs {
            let (ic, color, state_label) = timeline::pr_health_visual(s, Some(thr), &pr, k);
            let title = pr
                .title
                .clone()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| format!("Pull request #{}", pr.number));
            let tid = thr.id.clone();
            let pr_open = pr.clone();
            list = list.child(
                row()
                    .key(format!("rp-linked-pr/{}", pr.key()))
                    .role("button")
                    .label(format!("Inspect {} #{}", pr.repository, pr.number))
                    .w_full()
                    .px(10.0)
                    .py(8.0)
                    .gap(10.0)
                    .radius(8.0)
                    .center_y()
                    .fill(c.layer_01)
                    .cursor(Cursor::Pointer)
                    .hover_fill(c.layer_02)
                    .press_fill(c.layer_03)
                    .on_press(move |s: &mut AppState| {
                        s.open_thread_pr(Some(tid.clone()), pr_open.clone());
                    })
                    .child(icon(ic, 14.0).color(color))
                    .child(
                        col()
                            .grow(1.0)
                            .shrink()
                            .gap(2.0)
                            .child(
                                row()
                                    .w_full()
                                    .gap(6.0)
                                    .center_y()
                                    .child(
                                        text(format!("#{}", pr.number))
                                            .font(k.ty.small_medium.mono())
                                            .color(color),
                                    )
                                    .child(
                                        text(title)
                                            .grow(1.0)
                                            .shrink()
                                            .font(k.ty.ui_medium)
                                            .color(c.text_base)
                                            .truncate(),
                                    ),
                            )
                            .child(
                                row()
                                    .w_full()
                                    .gap(8.0)
                                    .center_y()
                                    .child(
                                        text(pr.repository.clone())
                                            .font(k.ty.small)
                                            .color(c.text_faint)
                                            .truncate()
                                            .shrink(),
                                    )
                                    .child(text(state_label).font(k.ty.small).color(color)),
                            ),
                    ),
            );
        }
    }

    list
}

/// Electron-parity multi-surface tabbed Right Panel (`ChatRightPanel` + `RightPanelTabs`).
/// Flush `bg_deep` surface with 1px left hairline, compact borderless `h(24.0)` tabs, a `+` menu
/// ([`mount_add_menu`]), and a list of what it can show while it's empty.
pub fn right_panel_pane(s: &AppState, has_selection_anchor: bool, k: &Kit) -> El {
    let c = &k.c;
    let panel = s.active_right_panel();
    let surfaces: &[RightPanelSurface] = panel.map(|p| p.surfaces.as_slice()).unwrap_or(&[]);
    let active_id = panel.and_then(|p| p.active_surface_id.as_deref());
    let maximized = s.is_right_panel_maximized();

    let tab_ver = {
        use std::hash::{Hash, Hasher};
        let mut vh = crate::ui::theme::FastHasher::new();
        is_dark(k).hash(&mut vh);
        k.ty.small.size.to_bits().hash(&mut vh);
        s.right_panel_add_menu_open.hash(&mut vh);
        active_id.hash(&mut vh);
        surfaces.len().hash(&mut vh);
        for surf in surfaces {
            surf.id.hash(&mut vh);
            match &surf.kind {
                RightPanelSurfaceKind::Diff => 0u8.hash(&mut vh),
                RightPanelSurfaceKind::Files => 1u8.hash(&mut vh),
                RightPanelSurfaceKind::PullRequest(pr) => {
                    let live = s.resolved_live_thread_pr(s.active_thread(), pr);
                    (2u8, pr.number, live.state.as_deref(), live.is_draft).hash(&mut vh);
                }
                RightPanelSurfaceKind::LinkedPullRequests => 3u8.hash(&mut vh),
                RightPanelSurfaceKind::SideChat { thread_id, title } => {
                    let shell = s.thread_by_id(thread_id);
                    (
                        4u8,
                        thread_id.as_str(),
                        title.as_str(),
                        shell.map(|t| t.title.as_str()),
                        shell.is_some_and(ThreadShell::is_busy),
                        shell.is_some_and(|t| s.is_side_chat_done_unseen(t)),
                    )
                        .hash(&mut vh);
                }
                RightPanelSurfaceKind::Subagent { thread_id, title, .. } => {
                    let shell = s.thread_by_id(thread_id);
                    let live_rec = s.subagent_record_for_child(thread_id);
                    (
                        5u8,
                        thread_id.as_str(),
                        title.as_str(),
                        shell.map(|t| t.title.as_str()),
                        live_rec.and_then(|r| r.title.as_deref()),
                        s.is_thread_effectively_busy(thread_id),
                    )
                        .hash(&mut vh);
                }
                RightPanelSurfaceKind::Terminal => 6u8.hash(&mut vh),
                RightPanelSurfaceKind::Browser => 7u8.hash(&mut vh),
                RightPanelSurfaceKind::Details => 8u8.hash(&mut vh),
            }
        }
        vh.finish()
    };

    let tabs_strip = crate::ui::custom::memo("rp-tab-strip", tab_ver, || {
        let mut tabs_strip = row()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .gap(2.0)
            .center_y()
            .scroll_x()
            .scroll_x_wheel(true)
            .scroll_edge_fade(SCROLL_FADE)
            .scroll_margin(SCROLL_FADE);

        for surf in surfaces {
            let is_active = active_id == Some(surf.id.as_str());
            let (ic, ic_color, title, is_busy) = surface_tab_meta(s, surf, k);
            let id_act = surf.id.clone();
            let id_close = surf.id.clone();

            let close_tab_btn = icon_tooltip(
                close_icon_btn(20.0, "Close tab", k)
                    .hover_fill(c.layer_04)
                    .opacity(if is_active { 1.0 } else { 0.7 })
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.right_panel_close_surface(&id_close);
                        s.apply_pending_layout_effects(tx);
                    }),
                format!("rp-tab-close/{}", surf.id),
                "Close tab",
                None,
                Placement::Bottom,
            );

            let side_chat_tid = match &surf.kind {
                RightPanelSurfaceKind::SideChat { thread_id, .. } => Some(thread_id.clone()),
                _ => None,
            };
            let is_side_chat_unread = side_chat_tid
                .as_deref()
                .and_then(|tid| s.thread_by_id(tid))
                .is_some_and(|t| s.is_side_chat_done_unseen(t));

            let mut tab_btn = row()
                .key(format!("rp-tab/{}", surf.id))
                .role("button")
                .label(format!("Switch to {title}"))
                .h(24.0)
                .pl(7.0)
                .pr(2.0)
                .gap(4.0)
                .radius(6.0)
                .center_y()
                .cursor(Cursor::Pointer)
                .fill(if is_active {
                    c.layer_02
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(c.layer_02)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.right_panel_activate_surface(&id_act);
                    s.apply_pending_layout_effects(tx);
                });
            if let Some(side_ctx) = side_chat_tid {
                tab_btn = tab_btn.on_secondary_press(move |s: &mut AppState, p, tx| {
                    crate::ui::native_menus::open_side_chat_context_menu(
                        s,
                        side_ctx.clone(),
                        p,
                        tx,
                    );
                });
            }
            tab_btn = tab_btn
                .child(icon(ic, 12.0).color(if is_active {
                    ic_color
                } else {
                    ic_color.alpha(0.7)
                }))
                .child(
                    text(title)
                        .font(if is_active {
                            k.ty.small_medium
                        } else {
                            k.ty.small
                        })
                        .color(if is_active {
                            c.text_base
                        } else {
                            c.text_muted
                        }),
                );
            if is_busy {
                tab_btn = tab_btn.child(status_dot(c.text_accent));
            } else if is_side_chat_unread {
                tab_btn = tab_btn.child(status_dot(c.success.fg));
            }
            tab_btn = tab_btn.child(close_tab_btn);
            tabs_strip = tabs_strip.child(tab_btn);
        }

        tabs_strip.child(icon_tooltip(
            IconButton::new(&ICON_PLUS)
                .label("Open something else")
                .control_size(ControlSize::Small)
                .variant(if s.right_panel_add_menu_open {
                    IconButtonVariant::Contrast
                } else {
                    IconButtonVariant::GhostMuted
                })
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    crate::ui::native_menus::open_right_panel_add_menu(s, tx);
                })
                .build(k),
            "rp-add-toggle",
            "Open something else",
            Some("⌘T"),
            Placement::Bottom,
        ))
    });

    let active_surface = s.active_right_panel_surface();
    let inline_side_chat = match active_surface.map(|surf| &surf.kind) {
        Some(RightPanelSurfaceKind::SideChat { thread_id, title })
            if fold_side_chat_into_tabbar(s, thread_id, title, surfaces.len()) =>
        {
            let (add_btn, delete_btn) = side_chat_actions(s, thread_id, k);
            Some(
                row()
                    .key(format!("side-chat-header/{thread_id}"))
                    .gap(2.0)
                    .center_y()
                    .shrink_by(0.0)
                    .child(add_btn)
                    .child(delete_btn)
                    .child(v_hairline(k).h(14.0).mx(2.0).shrink_by(0.0)),
            )
        }
        _ => None,
    };
    let folded_side_chat = inline_side_chat.is_some();

    let tab_bar = row()
        .key("rp-tabbar")
        .w_full()
        .h(38.0)
        .px(8.0)
        .gap(2.0)
        .center_y()
        .fill(c.bg_deep)
        .child(tabs_strip)
        .children(inline_side_chat)
        .child(icon_tooltip(
            IconButton::new(if maximized {
                &ICON_MINIMIZE
            } else {
                &ICON_MAXIMIZE
            })
            .label(if maximized {
                "Restore right panel"
            } else {
                "Maximize right panel"
            })
            .control_size(ControlSize::Small)
            .variant(IconButtonVariant::GhostMuted)
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.toggle_right_panel_maximized();
                s.apply_pending_layout_effects(tx);
            })
            .build(k),
            "rp-maximize-toggle",
            if maximized {
                "Restore right panel"
            } else {
                "Maximize right panel"
            },
            Some("⌥⌘E"),
            Placement::Bottom,
        ))
        .child(icon_tooltip(
            IconButton::new(&ICON_CLOSE)
                .label("Close right panel")
                .control_size(ControlSize::Small)
                .variant(IconButtonVariant::GhostMuted)
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.close_right_panel();
                    s.apply_pending_layout_effects(tx);
                })
                .build(k),
            "rp-close",
            "Close right panel",
            Some("⌥⌘B"),
            Placement::Bottom,
        ));

    let surface_body = match active_surface.map(|surf| &surf.kind) {
        None => render_empty_launcher(s, k),
        Some(RightPanelSurfaceKind::Diff) => diff_view::diff_workspace(s, k),
        Some(RightPanelSurfaceKind::Files) => files_view::files_workspace(s, k),
        Some(RightPanelSurfaceKind::PullRequest(_)) => s
            .active_pr_view
            .as_ref()
            .map(|view| {
                let panel_w = s.right_panel_w.get();
                let w = if panel_w > 0.0 {
                    panel_w
                } else {
                    s.inspector.width()
                };
                pr_detail_view::pr_detail_view(s, view, pr_detail_view::PrDetailHost::RightPanel, w, k)
            })
            .unwrap_or_else(|| render_empty_launcher(s, k)),
        Some(RightPanelSurfaceKind::LinkedPullRequests) => {
            render_linked_pull_requests_surface(s, k)
        }
        Some(RightPanelSurfaceKind::SideChat { thread_id, title }) => {
            render_side_chat_surface(s, thread_id, title, folded_side_chat, has_selection_anchor, k)
        }
        Some(RightPanelSurfaceKind::Subagent {
            thread_id,
            title,
            driver,
        }) => render_subagent_surface(
            s,
            thread_id,
            title,
            driver.as_deref(),
            has_selection_anchor,
            k,
        ),
        Some(RightPanelSurfaceKind::Terminal) => terminal::terminal_panel_surface(s, k),
        Some(RightPanelSurfaceKind::Browser) => browser::browser_surface(s, k),
        Some(RightPanelSurfaceKind::Details) => inspector::inspector_pane(s, k),
    };

    col()
        .key("right-panel-root")
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(c.bg_deep)
        .child(tab_bar)
        .child(h_rule(k))
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(surface_body),
        )
}
