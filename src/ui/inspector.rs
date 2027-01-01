#![forbid(unsafe_code)]

use rune::{Cursor, El, ScrollSpec, TextEdit, Tx, col, el, icon, row, text};
use rune_kit::{ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, TextArea, TextInput};

use crate::app::{
    ActiveModal, AppState, ConnectionState, DeleteTarget, GitAction, RefreshTarget, VcsAction,
    WorkspaceTab,
};
use crate::ui::rail::connection_status_look;
use crate::ui::theme::{
    Button, ICON_BRANCH, ICON_CHECK, ICON_COMPOSE, ICON_CPU, ICON_DIFF, ICON_SERVER, ICON_STOP,
    SCROLL_FADE, compact_host, count_label, diff_stat, field_kit, h_rule, meta_text,
    platform_label, pr_look, pressable, refresh_icon_button, runtime_mode_label, scroll_pane,
    sentence_case, small_button, status_label, status_text, thread_state, toggle,
};

/// Changed files listed here before the rest are left to the diff.
const FILES_SHOWN: usize = 12;

/// Branches the server sends at once. A list this long may not be all of them.
const BRANCH_PAGE: usize = 50;

/// A list of branches to switch to, with a field that filters it.
pub(crate) struct BranchPicker {
    /// What its keys start with: `{prefix}/{branch}`, `{prefix}-filter` and `{prefix}-list`.
    pub prefix: &'static str,
    /// The tallest the list gets before it scrolls.
    pub max_h: f32,
    pub filter: fn(&AppState) -> &TextEdit,
    pub filter_mut: fn(&mut AppState) -> &mut TextEdit,
    /// Puts away a picker that is a menu: after a branch is picked, and on Esc.
    pub close: Option<fn(&mut AppState)>,
}

impl BranchPicker {
    fn pick(&self) -> impl Fn(&mut AppState, String) + 'static {
        let (filter_mut, close) = (self.filter_mut, self.close);
        move |s: &mut AppState, name: String| {
            *filter_mut(s) = TextEdit::new("");
            if let Some(close) = close {
                close(s);
            }
            s.switch_vcs_branch(name);
        }
    }

    pub(crate) fn build(self, s: &AppState, k: &Kit) -> El {
        let c = &k.c;
        let prefix = self.prefix;
        let can_switch = s.can_change_repo();
        let query = (self.filter)(s).text.trim().to_owned();
        let found = s.branches_matching(&query);

        let mut list = col().key(format!("{prefix}-rows")).w_full().gap(2.0);
        for r in &found {
            let name = r.name.clone();
            let mut item = row()
                .key(format!("{prefix}/{}", r.name))
                .role("button")
                .label(format!("Switch to {}", r.name))
                .w_full()
                .h(28.0)
                .shrink_by(0.0)
                .px(8.0)
                .gap(6.0)
                .radius(k.radius.sm)
                .center_y()
                .child(
                    text(r.name.clone())
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small.mono())
                        .color(if r.current || can_switch { c.text_base } else { c.text_muted })
                        .truncate(),
                );
            if r.current {
                item = item.fill(c.layer_02).child(icon(&ICON_CHECK, 12.0).color(c.text_accent));
            } else if can_switch {
                let pick = self.pick();
                item = pressable(item, false, k)
                    .on_press(move |s: &mut AppState| pick(s, name.clone()));
            }
            list = list.child(item);
        }

        // Only the first branches are sent, so one that is not among them is named in full.
        let unlisted = s.vcs_refs.len() >= BRANCH_PAGE
            && !query.is_empty()
            && !query.contains(char::is_whitespace)
            && !s.vcs_refs.iter().any(|r| r.name == query);
        if unlisted && can_switch {
            let (pick, name) = (self.pick(), query.clone());
            list = list.child(
                pressable(
                    row()
                        .key(format!("{prefix}-typed"))
                        .role("button")
                        .label(format!("Switch to {query}"))
                        .w_full()
                        .h(28.0)
                        .shrink_by(0.0)
                        .px(8.0)
                        .radius(k.radius.sm)
                        .center_y()
                        .child(
                            text(format!("Switch to “{query}”"))
                                .shrink()
                                .min_w(0.0)
                                .font(k.ty.small)
                                .color(c.text_accent)
                                .truncate(),
                        ),
                    false,
                    k,
                )
                .on_press(move |s: &mut AppState| pick(s, name.clone())),
            );
        } else if found.is_empty() {
            list = list.child(
                text(if s.vcs_refs.is_empty() { "No branches loaded" } else { "No branches match" })
                    .key(format!("{prefix}-none"))
                    .font(k.ty.small)
                    .color(c.text_faint)
                    .px(8.0)
                    .py(4.0),
            );
        }

        let (filter, filter_mut, close) = (self.filter, self.filter_mut, self.close);
        let pick = self.pick();
        col()
            .w_full()
            .gap(4.0)
            .children((!s.vcs_refs.is_empty()).then(|| {
                TextInput::new(filter(s))
                    .width(None)
                    .placeholder("Filter branches")
                    .on_edit(filter_mut)
                    .on_submit(move |s: &mut AppState, _| {
                        // Enter switches only when it is clear to which branch. When the server
                        // truncated the list and an unlisted typed option is offered, Enter honors
                        // that exact typed name rather than a substring match like `release/90`.
                        let query = filter(s).text.trim().to_owned();
                        if query.is_empty() || !s.can_change_repo() {
                            return;
                        }
                        let found = s.branches_matching(&query);
                        let exact = found.iter().find(|r| r.name == query);
                        let unlisted = s.vcs_refs.len() >= BRANCH_PAGE
                            && !query.contains(char::is_whitespace)
                            && !s.vcs_refs.iter().any(|r| r.name == query);
                        let chosen = if let Some(r) = exact {
                            (!r.current).then(|| r.name.clone())
                        } else if unlisted {
                            Some(query)
                        } else if found.len() == 1 {
                            found.first().filter(|r| !r.current).map(|r| r.name.clone())
                        } else {
                            None
                        };
                        if let Some(name) = chosen {
                            pick(s, name);
                        }
                    })
                    .on_key_preview(move |s: &mut AppState, ev, _| {
                        if ev.key != rune::Key::Escape {
                            return false;
                        }
                        if !filter(s).text.is_empty() {
                            // It stays typed in, so another Esc closes it.
                            let mut empty = TextEdit::new("");
                            empty.focused = true;
                            *filter_mut(s) = empty;
                            return true;
                        }
                        close.is_some_and(|close| {
                            close(s);
                            true
                        })
                    })
                    .build(&field_kit(k))
                    .key(format!("{prefix}-filter"))
            }))
            .child(
                col()
                    .key(format!("{prefix}-list"))
                    .w_full()
                    .max_h(self.max_h)
                    .scroll(ScrollSpec { stick_bottom: false })
                    .scroll_edge_fade(SCROLL_FADE)
                    .child(list),
            )
    }
}

fn section_title(label: &'static str, k: &Kit) -> El {
    text(label).font(k.ty.ui_medium).color(k.c.text_base)
}

fn section(header: El, body: El) -> El {
    col().w_full().gap(8.0).child(header).child(body)
}

fn card(k: &Kit) -> El {
    col()
        .w_full()
        .px(12.0)
        .py(12.0)
        .gap(8.0)
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_weak)
}

fn kv(label: &'static str, value: El, k: &Kit) -> El {
    row()
        .w_full()
        .gap(12.0)
        .center_y()
        .child(text(label).font(k.ty.small).color(k.c.text_muted).shrink_by(0.0))
        .child(el().grow(1.0))
        .child(value)
}

fn kv_row(label: &'static str, value: String, mono: bool, k: &Kit) -> El {
    kv(
        label,
        text(value)
            .shrink()
            .min_w(0.0)
            .font(if mono { k.ty.small.mono() } else { k.ty.small })
            .color(k.c.text_base)
            .truncate(),
        k,
    )
}

pub fn inspector_pane(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let can_operate = s.can("orchestration:operate");
    let can_change_repo = s.can_change_repo();
    let can_guest_share = s.can("access:write") && s.can("orchestration:read");
    let mut stack = col().w_full().px(14.0).py(14.0).gap(22.0);

    // 1. This thread and what you can do to it
    if let Some(thr) = s.active_thread() {
        let tid_rename = thr.id.clone();
        let title_rename = thr.title.clone();
        let (state, state_color) = thread_state(thr, k);

        let mut title_el = text(thr.title.clone())
            .key("thr-title")
            .font(k.ty.ui_medium)
            .color(if thr.is_regenerating_title() {
                c.text_muted
            } else {
                c.text_base
            })
            .wrap();
        if thr.is_regenerating_title() {
            title_el = title_el.shader(crate::ui::timeline::thinking_shimmer_shader(c.text_strong));
        }

        let mut thread_card = card(k)
            .key("inspector-thread-card")
            .child(title_el)
            .child(kv("Status", status_label(state, state_color, k), k).key("thr-status"))
            .child(kv_row("Model", s.model_name(&thr.model_selection), false, k).key("thr-model"))
            .child(
                kv_row("Permissions", runtime_mode_label(&thr.runtime_mode).to_owned(), false, k)
                    .key("thr-runtime"),
            );

        if let Some(wt) = thr.worktree_path.as_deref().filter(|w| !w.is_empty()) {
            thread_card =
                thread_card.child(kv_row("Worktree", wt.to_owned(), true, k).key("thr-worktree"));
        }

        let can_settle = s.can_settle_thread(thr);
        let can_snooze =
            if thr.is_snoozed() { can_operate } else { s.can_snooze_thread(thr) };
        let can_regenerate_title = s.can_regenerate_thread_title(thr);
        let regenerate_label = if thr.is_regenerating_title() {
            "Regenerating…"
        } else {
            "Regenerate title"
        };
        let action = |key: &'static str,
                      label: &'static str,
                      enabled: bool,
                      on_click: fn(&mut AppState)| {
            small_button(key, label, ButtonVariant::Neutral)
                .disabled(!enabled)
                .on_press(on_click)
                .build(k)
        };
        thread_card = thread_card.child(
            row()
                .key("thr-actions")
                .w_full()
                .gap(6.0)
                .pt(4.0)
                .flex_wrap()
                .child(
                    small_button("inspector-rename", "Rename", ButtonVariant::Neutral)
                        .disabled(!can_operate)
                        .on_press(move |s: &mut AppState| {
                            s.start_rename_thread(tid_rename.clone(), title_rename.clone())
                        })
                        .build(k),
                )
                .child(action(
                    "inspector-regenerate-title",
                    regenerate_label,
                    can_regenerate_title,
                    AppState::regenerate_active_thread_title,
                ))
                .child(action(
                    "inspector-pin",
                    if thr.is_pinned() { "Unpin" } else { "Pin" },
                    can_operate,
                    AppState::toggle_pin_active_thread,
                ))
                .child(action(
                    "inspector-settle",
                    if thr.is_settled() { "Reopen" } else { "Settle" },
                    can_settle,
                    AppState::toggle_settle_active_thread,
                ))
                .child(action(
                    "inspector-snooze",
                    if thr.is_snoozed() { "Wake" } else { "Snooze" },
                    can_snooze,
                    AppState::toggle_snooze_active_thread,
                ))
                .child(action("inspector-fork", "Fork", can_operate, AppState::fork_active_thread))
                .child(action(
                    "inspector-archive",
                    if thr.is_archived() { "Unarchive" } else { "Archive" },
                    can_operate,
                    AppState::toggle_archive_active_thread,
                ))
                .child(
                    small_button("inspector-guest-share", "Guest link", ButtonVariant::Neutral)
                        .disabled(
                            !(can_guest_share
                                || (s.thread_has_guest_share(&thr.id)
                                    && s.can_revoke_guest_link())),
                        )
                        .on_press(|s: &mut AppState| s.ask_guest_share_for_active_thread())
                        .build(k),
                )
                .child(
                    small_button("inspector-delete", "Delete", ButtonVariant::Danger)
                        .disabled(!can_operate)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            if let Some(id) = s.selected_thread.clone() {
                                s.ask_delete(DeleteTarget::Thread(id), tx);
                            }
                        })
                        .build(k),
                ),
        );

        if s.thread_has_guest_share(&thr.id) {
            let tid_revoke = thr.id.clone();
            let revoking = s.revoking_guest_shares.contains(&thr.id);
            let can_revoke = s.can_revoke_guest_link();
            let left = if let Some(share_url) = s.guest_share_url(&thr.id) {
                let share_edit = rune::TextEdit::new(share_url);
                TextInput::new(&share_edit)
                    .width(None)
                    .read_only(true)
                    .copy_button()
                    .build(&field_kit(k))
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .key("inspector-guest-url")
            } else {
                text("Active guest link")
                    .font(k.ty.small)
                    .color(c.text_muted)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .key("inspector-guest-url")
            };
            thread_card = thread_card.child(
                row()
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .child(left)
                    .children(can_revoke.then(|| {
                        Button::new(if revoking { "Revoking…" } else { "Revoke" })
                            .control_size(ControlSize::Small)
                            .variant(ButtonVariant::Ghost)
                            .disabled(revoking)
                            .on_press(move |s: &mut AppState| {
                                s.revoke_guest_share_for_thread(&tid_revoke);
                            })
                            .build(k)
                            .key("inspector-guest-revoke")
                    })),
            );
        }

        stack = stack.child(section(section_title("Thread", k), thread_card));

        // 1b. Per-thread MCP tools (`tools.list` + `thread.tool-overrides.set`)
        let tid_tools = thr.id.clone();
        let tools_loading = s.thread_agent_tools_loading.contains(&thr.id);
        let tools_saving = s.thread_tool_overrides_saving.contains(&thr.id);
        let tools_list = s.thread_agent_tools.get(&thr.id);
        if !s.draft_threads.contains(&thr.id)
            && (tools_loading || tools_list.is_some_and(|l| !l.mcp_servers.is_empty()))
        {
            let tid_refresh = tid_tools.clone();
            let tools_header = row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(section_title("Tools & MCP", k))
                .child(el().grow(1.0))
                .child(refresh_icon_button(
                    "inspector-tools-refresh",
                    "Refresh thread tools",
                    "Refreshing thread tools…",
                    tools_loading,
                    move |s: &mut AppState| s.load_thread_agent_tools(&tid_refresh),
                    k,
                ));
            let solid_k = crate::ui::custom::kit::solid(k);
            let sc = &solid_k.c;
            let mut tools_card = card(&solid_k).key("inspector-tools-card");
            if let Some(list) = tools_list {
                for srv in &list.mcp_servers {
                    let tid_toggle = tid_tools.clone();
                    let srv_name = srv.name.clone();
                    let srv_name_toggle = srv.name.clone();
                    let sub = if srv.summary.is_empty() {
                        srv.defined_by.clone()
                    } else {
                        srv.summary.clone()
                    };
                    tools_card = tools_card.child(
                        row()
                            .key(format!("inspector-mcp-row/{srv_name}"))
                            .w_full()
                            .gap(8.0)
                            .center_y()
                            .child(
                                col()
                                    .grow(1.0)
                                    .shrink()
                                    .min_w(0.0)
                                    .gap(1.0)
                                    .child(
                                        text(srv_name.clone())
                                            .font(solid_k.ty.small_medium)
                                            .color(sc.text_base)
                                            .truncate(),
                                    )
                                    .child(
                                        text(sub)
                                            .font(solid_k.ty.small)
                                            .color(sc.text_faint)
                                            .truncate(),
                                    ),
                            )
                            .child(
                                toggle(
                                    format!("inspector-mcp/{srv_name}"),
                                    format!("Toggle MCP server {srv_name}"),
                                    srv.enabled,
                                    move |s: &mut AppState| {
                                        s.toggle_thread_mcp_server(&tid_toggle, &srv_name_toggle);
                                    },
                                    &solid_k,
                                )
                                .disabled(!can_operate || tools_saving),
                            ),
                    );
                }
            } else {
                tools_card = tools_card.child(
                    text("Loading thread tools…")
                        .font(solid_k.ty.small)
                        .color(sc.text_muted),
                );
            }
            stack = stack.child(section(tools_header, tools_card));
        }
    }

    // 2. Git and branches
    let preparing_wt = s.is_active_thread_preparing_worktree();
    let branch_name = if preparing_wt {
        s.preparing_worktree_branch_label()
    } else {
        s.vcs_status
            .as_ref()
            .and_then(|status| status.ref_name.clone())
            .or_else(|| s.active_thread().and_then(|t| t.branch.as_deref().map(str::to_owned)))
            .unwrap_or_else(|| "No branch".to_owned())
    };

    let git_header = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(section_title("Git", k))
        .child(el().grow(1.0))
        .child(
            small_button("git-pull", "Pull", ButtonVariant::Ghost)
                .disabled(!can_change_repo)
                .on_press(AppState::pull_vcs)
                .build(k),
        )
        .child(refresh_icon_button(
            "git-refresh",
            "Refresh Git status",
            "Refreshing Git status…",
            s.is_refresh_spinning(RefreshTarget::Vcs),
            |s: &mut AppState| s.refresh_vcs(),
            k,
        ));

    let (ahead, behind) =
        s.vcs_status.as_ref().map_or((0, 0), |status| (status.ahead_count, status.behind_count));
    let ahead_behind = match (ahead > 0, behind > 0) {
        (true, true) => Some(format!("{ahead} ahead, {behind} behind")),
        (true, false) => Some(format!("{ahead} ahead")),
        (false, true) => Some(format!("{behind} behind")),
        (false, false) => None,
    };

    let mut git_card = card(k)
        .key("inspector-git-card")
        .child(
            row()
                .key("git-branch-row")
                .w_full()
                .gap(6.0)
                .center_y()
                .child(icon(&ICON_BRANCH, 13.0).color(c.icon_muted))
                .child(
                    text(branch_name)
                        .grow(1.0)
                        .shrink()
                        .font(k.ty.small_medium.mono())
                        .color(c.text_base)
                        .truncate(),
                )
                .children(ahead_behind.map(|label| {
                    meta_text(label, k).key("git-ahead-behind")
                }))
                .child(match (s.vcs_action_in_flight(), &s.vcs_status) {
                    (Some(action), _) => meta_text(
                        match action {
                            VcsAction::Commit { .. } => "Committing…",
                            VcsAction::CreateBranch(_) => "Creating branch…",
                            VcsAction::SwitchBranch => "Switching branch…",
                            VcsAction::Pull => "Pulling…",
                        },
                        k,
                    )
                    .key("git-busy"),
                    (None, Some(status)) if !status.is_repo => {
                        meta_text("Not a Git repository", k).key("git-no-repo")
                    }
                    (None, Some(status)) if status.has_working_tree_changes => {
                        status_label("Uncommitted changes", c.warning.fg, k)
                    }
                    (None, Some(_)) => status_label("Clean", c.success.fg, k),
                    (None, None) if s.vcs_error.is_some() => {
                        status_label("Unavailable", c.warning.fg, k)
                    }
                    (None, None) if preparing_wt => {
                        meta_text("Setting up worktree…", k).key("git-loading")
                    }
                    (None, None) => meta_text("Loading…", k).key("git-loading"),
                }),
        )
        .children(s.vcs_error.clone().map(|error| {
            text(error).font(k.ty.small).color(c.text_muted).key("git-error")
        }));

    if let Some(pr) = s.vcs_pull_request() {
        let look = pr_look(pr.state.as_deref(), pr.is_draft, k);
        let number = pr.number;
        let title = pr.title.clone().unwrap_or_else(|| "Pull request".to_owned());
        let tid = s.active_thread().map(|t| t.id.clone());
        git_card = git_card.child(
            row()
                .key("git-pr-row")
                .role("button")
                .label(format!("Open pull request #{number}"))
                .w_full()
                .px(8.0)
                .py(6.0)
                .gap(6.0)
                .radius(k.radius.sm)
                .fill(c.layer_02)
                .cursor(Cursor::Pointer)
                .hover_fill(c.layer_03)
                .on_press(move |s: &mut AppState| s.open_thread_pr(tid.clone(), pr.clone()))
                .center_y()
                .child(icon(look.icon, 12.5).color(look.color))
                .child(status_text(format!("#{number}"), look.color, k))
                .child(
                    text(title)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small)
                        .color(c.text_base)
                        .truncate(),
                ),
        );
    }

    // Commit message + stacked actions
    let dirty = s.vcs_status.as_ref().is_some_and(|status| status.has_working_tree_changes);
    let git_btn = |key: &'static str, variant: ButtonVariant, action: GitAction| {
        small_button(key, action.label(), variant)
            .disabled(!can_change_repo)
            .on_press(move |s: &mut AppState| s.run_git_action(action))
            .build(k)
    };
    git_card = git_card
        .child(
            TextArea::new(&s.commit_message)
                .width(None)
                .placeholder("Commit message, or leave blank to have one written")
                .auto_grow(1, 6)
                .on_edit(|s: &mut AppState| &mut s.commit_message)
                .on_submit(|s: &mut AppState, _: &mut Tx| s.run_git_action(GitAction::Commit))
                .build(&field_kit(k))
                .key("git-commit-input"),
        )
        .child(
            row()
                .w_full()
                .gap(6.0)
                .flex_wrap()
                .child(git_btn("git-commit-btn", ButtonVariant::Contrast, GitAction::Commit))
                .child(git_btn("git-push-btn", ButtonVariant::Neutral, GitAction::CommitPush))
                .child(git_btn("git-pr-btn", ButtonVariant::Neutral, GitAction::CommitPushPr))
                .child(
                    small_button("git-choose-files-btn", "Choose files…", ButtonVariant::Ghost)
                        .disabled(!can_change_repo || !dirty)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            s.ask_commit(GitAction::Commit);
                            s.apply_pending_layout_effects(tx);
                        })
                        .build(k),
                ),
        );

    // Branch switcher
    if !s.vcs_refs.is_empty() {
        git_card = git_card
            .child(h_rule(k).my(2.0))
            .child(text("Switch branch").font(k.ty.small_medium).color(c.text_muted))
            .child(
                BranchPicker {
                    prefix: "vcs-ref",
                    max_h: 208.0,
                    filter: |s| &s.details_branch_filter,
                    filter_mut: |s| &mut s.details_branch_filter,
                    close: None,
                }
                .build(s, k),
            );
    }

    // Create new branch
    git_card = git_card.child(
        row()
            .w_full()
            .gap(6.0)
            .center_y()
            .child(
                TextInput::new(&s.new_branch_name)
                    .width(None)
                    .placeholder("New branch name")
                    .on_edit(|s: &mut AppState| &mut s.new_branch_name)
                    .on_submit(|s: &mut AppState, _| s.create_vcs_branch())
                    .build(&field_kit(k))
                    .grow(1.0)
                    .shrink()
                    .key("git-new-branch-input"),
            )
            .child(
                Button::new("Create")
                    .control_size(ControlSize::Regular)
                    .variant(ButtonVariant::Neutral)
                    .disabled(!can_change_repo)
                    .on_press(|s: &mut AppState| s.create_vcs_branch())
                    .build(k)
                    .key("git-new-branch-btn"),
            ),
    );

    stack = stack.child(section(git_header, git_card));

    // 3. Changed files
    let uncommitted =
        s.vcs_status.as_ref().map_or(&[][..], |status| status.working_tree.files.as_slice());
    let changed: Vec<(&str, usize, usize)> = if uncommitted.is_empty() {
        s.diff_state.files().iter().map(|f| (f.path(), f.additions(), f.deletions())).collect()
    } else {
        uncommitted.iter().map(|f| (f.path.as_str(), f.insertions, f.deletions)).collect()
    };
    let changed_header = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(section_title("Changed files", k))
        .children((!changed.is_empty()).then(|| meta_text(changed.len().to_string(), k)))
        .child(el().grow(1.0))
        .child(
            small_button("inspector-open-diff", "Open diff", ButtonVariant::Ghost)
                .icon(&ICON_DIFF)
                .on_press(|s: &mut AppState| s.switch_tab(WorkspaceTab::Diff))
                .build(k),
        );

    let mut files_col = col().w_full().gap(2.0);
    if changed.is_empty() {
        files_col = files_col
            .child(text("Nothing has changed yet.").font(k.ty.small).color(c.text_muted));
    }
    for (idx, (path, added, removed)) in changed.iter().take(FILES_SHOWN).enumerate() {
        // The name first: a long path cut at the end would hide the part that says which file.
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
        let diff_path = (*path).to_owned();
        files_col = files_col.child(
            pressable(row(), false, k)
                .key(format!("changed-file-{idx}"))
                .role("button")
                .label(format!("Open the diff of {path}"))
                .w_full()
                .h(28.0)
                .px(8.0)
                .gap(8.0)
                .radius(k.radius.sm)
                .center_y()
                .on_press(move |s: &mut AppState| s.open_diff_of_file(diff_path.clone()))
                .child(
                    text(name.to_owned())
                        .font(k.ty.small.mono())
                        .color(c.text_base)
                        .shrink()
                        .truncate(),
                )
                .child(
                    text(dir.to_owned())
                        .grow(1.0)
                        .shrink_by(4.0)
                        .min_w(0.0)
                        .font(k.ty.small)
                        .color(c.text_faint)
                        .truncate(),
                )
                .child(diff_stat(*added, *removed, k)),
        );
    }
    if changed.len() > FILES_SHOWN {
        files_col = files_col.child(row().px(8.0).pt(2.0).child(meta_text(
            format!("and {} more in the diff", changed.len() - FILES_SHOWN),
            k,
        )));
    }
    stack = stack.child(section(changed_header, files_col));

    // 4. Side chats linked to this thread (Electron ThreadRelationshipsControl parity)
    if let Some(active_tid) = s.selected_thread.as_deref() {
        let side_chats = s.thread_side_chats(active_tid);
        if !side_chats.is_empty() {
            let mut sc_col = col().w_full().gap(2.0);
            for sc in side_chats {
                let sc_id = sc.id.clone();
                let sc_busy = sc.is_busy();
                let sc_title = if sc.title.trim().is_empty() {
                    "Side chat".to_owned()
                } else {
                    sc.title.clone()
                };
                let mut sc_row = pressable(row(), false, k)
                    .key(format!("inspector-side-chat/{sc_id}"))
                    .role("button")
                    .label(format!("Open side chat: {sc_title}"))
                    .w_full()
                    .h(28.0)
                    .px(8.0)
                    .gap(6.0)
                    .radius(k.radius.sm)
                    .center_y()
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.reopen_existing_side_chat(&sc_id);
                        s.apply_pending_layout_effects(tx);
                    })
                    .child(icon(&ICON_COMPOSE, 12.5).color(c.icon_muted))
                    .child(
                        text(sc_title)
                            .grow(1.0)
                            .shrink()
                            .font(k.ty.small)
                            .color(c.text_base)
                            .truncate(),
                    );
                if sc_busy {
                    sc_row = sc_row.child(status_label("Working", c.text_accent, k));
                }
                sc_col = sc_col.child(sc_row);
            }
            stack = stack.child(section(section_title("Side chats", k), sc_col));
        }

        // 6. Subagents linked to this thread (Electron ThreadSubagentsPanel / ThreadDetailsPanel parity)
        let subagents = s.child_subagent_threads(active_tid);
        if !subagents.is_empty() {
            let can_operate = s.can("orchestration:operate");
            let mut sub_col = col().w_full().gap(4.0);
            for sub in subagents {
                let sid = sub.id.clone();
                let sub_title = if sub.title.trim().is_empty() {
                    "Subagent".to_owned()
                } else {
                    sub.title.clone()
                };
                let sub_title_open = sub_title.clone();
                let sub_driver_open = Some(sub.model_selection.provider_label().to_owned());
                let (st_label, st_color) = if sub.pending_runtime_request.is_some() {
                    ("Approval", c.warning.fg)
                } else if sub.is_busy() {
                    ("Working", c.bg_accent)
                } else if sub.is_waiting() {
                    ("Waiting", c.text_muted)
                } else {
                    ("Done", c.success.fg)
                };
                let can_stop_sub = can_operate
                    && (sub.is_busy() || sub.is_waiting() || s.is_thread_effectively_busy(&sub.id))
                    && s.can_stop_subagent_child(&sub.id);
                let stop_id = sub.id.clone();
                let open_row = row()
                    .key(format!("inspector-subagent/{sid}"))
                    .role("button")
                    .label(format!("Inspect subagent: {sub_title}"))
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .px(8.0)
                    .py(5.0)
                    .gap(6.0)
                    .radius(k.radius.sm)
                    .fill(c.layer_01)
                    .center_y()
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.open_subagent_thread(
                            sid.clone(),
                            sub_title_open.clone(),
                            sub_driver_open.clone(),
                            false,
                        );
                        s.apply_pending_layout_effects(tx);
                    })
                    .child(icon(&ICON_CPU, 12.0).color(st_color))
                    .child(
                        text(sub_title)
                            .grow(1.0)
                            .shrink()
                            .font(k.ty.small)
                            .color(c.text_base)
                            .truncate(),
                    )
                    .child(text(st_label).font(k.ty.small_medium).color(st_color));
                let item_row = if can_stop_sub {
                    row()
                        .w_full()
                        .gap(4.0)
                        .center_y()
                        .child(open_row)
                        .child(
                            IconButton::new(&ICON_STOP)
                                .label("Stop subagent")
                                .control_size(ControlSize::Small)
                                .variant(IconButtonVariant::GhostMuted)
                                .on_press(move |s: &mut AppState| s.stop_subagent_child(&stop_id))
                                .build(k)
                                .key(format!("inspector-subagent-stop/{}", sub.id))
                                .shrink_by(0.0),
                        )
                } else {
                    open_row.w_full()
                };
                sub_col = sub_col.child(item_row);
            }
            stack = stack.child(section(section_title("Subagents", k), sub_col));
        }
    }

    // 5. The server this is running on
    let (conn_label, conn_color) = connection_status_look(&s.connection, k);
    let host_str = match &s.connection {
        ConnectionState::Disconnected => "Not connected".to_owned(),
        ConnectionState::Connecting(u) | ConnectionState::Connected { base_url: u, .. } => {
            compact_host(u).to_owned()
        }
        ConnectionState::Offline { label, .. } => {
            if label.trim().is_empty() {
                "Waiting for network".to_owned()
            } else {
                compact_host(label).to_owned()
            }
        }
    };

    let scope_count = s.auth_session.effective_scopes().len();

    let mut env_card = card(k)
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(icon(&ICON_SERVER, 13.0).color(c.icon_muted))
                .child(
                    text(s.environment.label.clone())
                        .grow(1.0)
                        .shrink()
                        .font(k.ty.ui_medium)
                        .color(c.text_base)
                        .truncate(),
                )
                .child(status_label(conn_label, conn_color, k)),
        )
        .child(kv_row("Host", host_str, false, k))
        .child(kv_row(
            "Platform",
            platform_label(&s.environment.platform.os, &s.environment.platform.arch),
            false,
            k,
        ))
        .child(kv_row(
            "Your access",
            match scope_count {
                _ if !s.auth_session.authenticated => "Everything".to_owned(),
                0 => "Not listed".to_owned(),
                n => format!("{n} permissions"),
            },
            false,
            k,
        ));
    if let Some(tunnel) = s.active_ssh_tunnel.as_ref() {
        let mut tunnel_desc = format!(
            "{} (127.0.0.1:{} → :{})",
            tunnel.destination, tunnel.local_port, tunnel.remote_port
        );
        if !tunnel.forwards.is_empty() {
            tunnel_desc.push_str(" · ");
            tunnel_desc.push_str(&count_label(tunnel.forwards.len(), "more port", "more ports"));
        }
        env_card = env_card.child(kv_row("SSH tunnel", tunnel_desc, true, k));
    }
    if let Some(hp) = s.host_pressure.as_ref() {
        let level = hp.worst_level();
        let mut details =
            vec![if level == "none" { "Normal".to_owned() } else { sentence_case(level) }];
        if hp.is_elevated_or_severe() {
            if hp.memory != "none" && !hp.memory.is_empty() {
                details.push(format!("memory {}", hp.memory));
            }
            if hp.cpu != "none" && !hp.cpu.is_empty() {
                details.push(format!("CPU {}", hp.cpu));
            }
            if hp.io != "none" && !hp.io.is_empty() {
                details.push(format!("I/O {}", hp.io));
            }
            if hp.disk != "none" && !hp.disk.is_empty() {
                details.push(format!("disk {}", hp.disk));
            }
        }
        if !hp.heaviest_agents.is_empty() {
            details.push(count_label(hp.heaviest_agents.len(), "busy agent", "busy agents"));
        }
        env_card = env_card.child(kv_row("Load", details.join(" · "), false, k));
    }
    if let Some(load) = crate::ui::host_pressure::machine_load_rows(s, "inspector", k) {
        env_card = env_card.child(col().w_full().pt(4.0).child(load));
    }
    env_card = env_card.child(
        row()
            .w_full()
            .pt(4.0)
            .child(
                small_button("inspector-connect", "Manage connections", ButtonVariant::Neutral)
                    .on_press(|s: &mut AppState| s.open_modal(ActiveModal::Connect))
                    .build(k),
            ),
    );

    stack = stack.child(section(section_title("Server", k), env_card));

    scroll_pane(
        "inspector-area",
        "inspector-scroll",
        col().fill(c.bg_deep).scroll(ScrollSpec::default()).child(stack),
        k,
    )
}
