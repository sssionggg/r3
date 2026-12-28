#![forbid(unsafe_code)]

//! The issue open beside the list on the Issues page: everything it says, and a thread to work
//! on it. Nothing here changes the issue.

use rune::{Cursor, El, ScrollSpec, TextStyle, Tx, col, el, icon, row, text};
use rune_kit::{
    Badge, BadgeVariant, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Markdown,
    Placement, TextArea,
};

use crate::app::{AppState, IssueView, open_external_url};
use crate::protocol::{
    IssueComment, IssueDetail, IssueEntry, IssueLinkedPullRequest, IssueLinkedThread,
    PullRequestActor, format_relative_time, safe_external_url,
};
use crate::ui::pr_detail_view::{load_error, not_loaded};
use crate::ui::prs_issues_view::is_closed;
use crate::ui::theme::{
    AccentBadge as _, Button, ICON_CLOSE, ICON_LINK, ICON_SPARK, TabStop as _, group_label,
    icon_tooltip, merged_color, meta_font, pr_look, refresh_text_button, small_button,
    status_label,
};

/// Below this width the buttons go under the title.
const STACKED_HEADER_W: f32 = 680.0;

pub(crate) const START_THREAD_HINT: &str =
    "Opens a new thread with this issue ready to send · ⌘-click starts it in background";

/// What people call a tracker.
pub(crate) fn tracker_name(kind: &str) -> String {
    match kind.to_ascii_lowercase().as_str() {
        "github" => "GitHub".to_owned(),
        "gitlab" => "GitLab".to_owned(),
        "linear" => "Linear".to_owned(),
        "jira" => "Jira".to_owned(),
        "" => "the tracker".to_owned(),
        _ => kind.to_owned(),
    }
}

/// "3h ago", or the day where it is too long ago for that.
fn when(iso: &str) -> Option<String> {
    let age = format_relative_time(iso);
    match age.as_str() {
        "" => None,
        "now" => Some("just now".to_owned()),
        _ if age.starts_with(|c: char| c.is_ascii_digit()) => Some(format!("{age} ago")),
        _ => Some(format!("on {age}")),
    }
}

pub(crate) fn state_label(issue: &IssueEntry, k: &Kit) -> El {
    let closed = is_closed(issue);
    let name = match issue.state.name.trim() {
        "" if closed => "Closed",
        "" => "Open",
        name => name,
    };
    status_label(name.to_owned(), if closed { merged_color(k) } else { k.c.success.fg }, k)
}

fn fact(label: &'static str, value: El, k: &Kit) -> El {
    row()
        .w_full()
        .gap(10.0)
        .items_start()
        .child(
            text(label)
                .w(76.0)
                .shrink_by(0.0)
                .pt(1.0)
                .font(k.ty.small)
                .color(k.c.text_faint),
        )
        .child(value.grow(1.0).shrink().min_w(0.0))
}

fn people(who: &[PullRequestActor], k: &Kit) -> El {
    text(
        who.iter()
            .map(|a| a.name.as_deref().filter(|n| !n.trim().is_empty()).unwrap_or(&a.login))
            .collect::<Vec<_>>()
            .join(", "),
    )
    .font(k.ty.small_medium)
    .color(k.c.text_base)
    .wrap()
}

fn pull_request(pr: &IssueLinkedPullRequest, k: &Kit) -> El {
    let c = &k.c;
    let look = pr_look(Some(&pr.state), pr.is_draft, k);
    let open = pr.clone();
    let key = format!("issue-pr/{}/{}", pr.repository, pr.number);
    let pill = row()
        .role("button")
        .label(format!("Open pull request #{}: {}, {}", pr.number, pr.title, look.label))
        .h(24.0)
        .max_w(340.0)
        .px(8.0)
        .gap(5.0)
        .radius(999.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .tab_stop(k)
        .fill(c.layer_01)
        .hover_fill(c.layer_02)
        .border(1.0, c.border_weak)
        .on_press(move |s: &mut AppState, tx: &mut Tx| s.open_issue_pull_request(&open, tx))
        .child(icon(look.icon, 11.5).color(look.color).shrink_by(0.0))
        .child(
            text(format!("#{}", pr.number))
                .font(k.ty.small_medium)
                .color(c.text_base)
                .shrink_by(0.0),
        )
        .child(
            text(pr.title.clone())
                .font(k.ty.small)
                .color(c.text_muted)
                .shrink()
                .min_w(0.0)
                .truncate(),
        );
    let says = match (pr.closes_issue, look.label) {
        (true, "Merged") => "This closed the issue",
        (true, _) => "Merging this closes the issue",
        (false, _) => "This mentions the issue",
    };
    icon_tooltip(pill, key, format!("{says} · ⌘-click opens it in your browser"), None, Placement::Bottom)
}

fn linked_thread_pill(
    thr: &IssueLinkedThread,
    can_operate: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let tid_open = thr.id.clone();
    let tid_unlink = thr.id.clone();
    let title = if thr.title.trim().is_empty() {
        "Thread".to_owned()
    } else {
        thr.title.clone()
    };
    row()
        .key(format!("issue-linked-thread/{}", thr.id))
        .h(24.0)
        .max_w(320.0)
        .pl(8.0)
        .pr(4.0)
        .gap(5.0)
        .radius(999.0)
        .center_y()
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .child(
            row()
                .role("button")
                .label(format!("Open linked thread: {title}"))
                .gap(5.0)
                .center_y()
                .cursor(Cursor::Pointer)
                .shrink()
                .min_w(0.0)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.open_issue_linked_thread(tid_open.clone(), tx);
                })
                .child(icon(&ICON_LINK, 11.0).color(c.icon_muted).shrink_by(0.0))
                .child(
                    text(title)
                        .font(k.ty.small_medium)
                        .color(c.text_base)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                ),
        )
        .children(can_operate.then(|| {
            IconButton::new(&ICON_CLOSE)
                .label("Unlink thread")
                .control_size(ControlSize::Small)
                .variant(IconButtonVariant::GhostMuted)
                .on_press(move |s: &mut AppState| s.unlink_thread_from_open_issue(&tid_unlink))
                .build(k)
                .key(format!("issue-unlink-thread/{}", thr.id))
                .shrink_by(0.0)
        }))
}

fn actions(s: &AppState, issue: &IssueEntry, view: &IssueView, can_operate: bool, k: &Kit) -> El {
    let start = issue.clone();
    let url = safe_external_url(&issue.url);
    let next_state = s.open_issue_next_state();
    let state_busy = s
        .issue_action_busy
        .as_deref()
        .is_some_and(|b| b == format!("state:{}", view.key));
    let any_busy = s.issue_action_busy.is_some();
    let linked = s.issue_linked_threads.get(&view.key);
    let can_link_active = s.is_focused_env(view.environment_id.as_deref())
        && s.connection.is_live()
        && can_operate
        && !issue.host.trim().is_empty()
        && s.selected_thread
            .as_deref()
            .is_some_and(|tid| {
                !s.draft_threads.contains(tid)
                    && linked.is_none_or(|list| !list.iter().any(|t| t.id == tid))
            });
    row()
        .key("issue-actions")
        .gap(6.0)
        .center_y()
        .shrink_by(0.0)
        .child(refresh_text_button(
            "issue-refresh",
            "Refresh",
            "Refreshing…",
            view.loading,
            view.loading,
            false,
            AppState::refresh_open_issue,
            k,
        ))
        .children(next_state.map(|(_, label)| {
            let solid_k = crate::ui::custom::kit::solid(k);
            Button::new(if state_busy {
                "Updating…".to_owned()
            } else {
                label
            })
            .control_size(ControlSize::Small)
            .variant(ButtonVariant::Outline)
            .disabled(any_busy)
            .on_press(AppState::toggle_open_issue_state)
            .build(&solid_k)
            .key("issue-toggle-state")
        }))
        .children(can_link_active.then(|| {
            Button::new("Link thread")
                .icon(&ICON_LINK)
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Outline)
                .on_press(AppState::link_active_thread_to_open_issue)
                .build(k)
                .key("issue-link-active-thread")
        }))
        .children(url.map(|url| {
            icon_tooltip(
                Button::new("Open in tracker")
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Outline)
                    .on_press(move |_: &mut AppState| open_external_url(&url))
                    .build(k),
                "issue-open-tracker",
                format!("Opens it on {} in your browser", tracker_name(&issue.tracker)),
                None,
                Placement::Bottom,
            )
        }))
        .child(icon_tooltip(
            Button::new("Start thread")
                .icon(&ICON_SPARK)
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Contrast)
                .disabled(!can_operate)
                .on_press(move |s: &mut AppState, tx: &mut Tx| s.start_issue_thread(&start, tx))
                .build(k),
            "issue-start-thread",
            START_THREAD_HINT,
            None,
            Placement::Bottom,
        ))
}

fn header(s: &AppState, view: &IssueView, issue: &IssueEntry, w: f32, k: &Kit) -> El {
    let c = &k.c;
    let detail = s.open_issue_detail();
    let title = text(issue.title.clone())
        .key("issue-title")
        .min_w(0.0)
        .font(TextStyle { size: 18.0, line_height: 25.0, ..k.ty.body_medium })
        .color(c.text_strong)
        .selectable(true)
        .wrap();
    let opened = detail.and_then(|d| when(&d.created_at));
    let mut byline = match (&issue.author, opened) {
        (Some(who), Some(when)) => format!("{} opened it {when}", who.login),
        (Some(who), None) => format!("by {}", who.login),
        (None, Some(when)) => format!("Opened {when}"),
        (None, None) => String::new(),
    };
    let last = match detail.and_then(|d| d.closed_at.as_deref()).filter(|_| is_closed(issue)) {
        Some(closed) => when(closed).map(|when| format!("closed {when}")),
        None => when(&issue.updated_at).map(|when| format!("updated {when}")),
    };
    if let Some(last) = last {
        if !byline.is_empty() {
            byline.push_str(" · ");
        }
        byline.push_str(&last);
    }
    let meta = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text(issue.display_key.clone())
                .key("issue-display-key")
                .font(k.ty.small_medium.mono())
                .color(c.text_base)
                .shrink_by(0.0),
        )
        .child(state_label(issue, k).key("issue-state"))
        .child(
            text(byline)
                .key("issue-byline")
                .font(k.ty.small)
                .color(c.text_muted)
                .shrink()
                .min_w(0.0)
                .truncate(),
        );

    let eid = view
        .environment_id
        .as_deref()
        .unwrap_or(&s.environment.environment_id);
    let (_, project) = s.resolved_issue_project_in_env(eid, issue);
    let mut place = vec![project];
    place.push(tracker_name(&issue.tracker));
    if !place[0].eq_ignore_ascii_case(&issue.scope) {
        place.push(issue.scope.clone());
    }
    let mut facts = col().key("issue-facts").w_full().gap(6.0).child(fact(
        "Project",
        text(place.join(" · ")).font(k.ty.small_medium).color(c.text_base).wrap(),
        k,
    ));
    if let Some(detail) = detail.filter(|d| !d.assignees.is_empty()) {
        facts = facts.child(fact("Assigned to", people(&detail.assignees, k), k));
    }
    if !issue.labels.is_empty() {
        let labels = issue.labels.iter().map(|label| {
            Badge::new(label.name.clone()).tinted(BadgeVariant::Subtle, k).build(k)
        });
        facts = facts.child(fact(
            "Labels",
            row().key("issue-labels").gap(5.0).flex_wrap().children(labels),
            k,
        ));
    }
    if let Some(detail) = detail.filter(|d| !d.linked_pull_requests.is_empty()) {
        let pills = detail.linked_pull_requests.iter().map(|pr| pull_request(pr, k));
        facts = facts.child(fact(
            "Linked",
            row().key("issue-pull-requests").gap(5.0).flex_wrap().children(pills),
            k,
        ));
    }
    let env_id = view.environment_id.as_deref();
    if let Some(threads) = s.issue_linked_threads.get(&view.key).filter(|t| !t.is_empty()) {
        let can_operate = s.env_can(env_id, "orchestration:operate");
        let pills = threads.iter().map(|t| linked_thread_pill(t, can_operate, k));
        facts = facts.child(fact(
            "Threads",
            row().key("issue-linked-threads").gap(5.0).flex_wrap().children(pills),
            k,
        ));
    }

    let buttons = actions(s, issue, view, s.env_can(env_id, "orchestration:operate"), k);
    let top = if w < STACKED_HEADER_W {
        col().w_full().gap(8.0).child(title.w_full()).child(meta).child(buttons.w_full().flex_wrap())
    } else {
        col()
            .w_full()
            .gap(8.0)
            .child(
                row()
                    .w_full()
                    .gap(16.0)
                    .items_start()
                    .child(title.grow(1.0).shrink().pt(3.0))
                    .child(buttons),
            )
            .child(meta)
    };
    top.child(facts.pt(4.0))
}

fn card(k: &Kit) -> El {
    let c = &k.c;
    col()
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(6.0)
        .radius(10.0)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
}

fn hash_str(s: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = crate::ui::theme::FastHasher::new();
    s.hash(&mut h);
    h.finish()
}

fn prose(body: &str, text_w: f32, k: &Kit) -> El {
    crate::ui::timeline::build_scroll_wide_markdown(
        Markdown::new(body)
            .selectable(true)
            .on_link_tx(AppState::handle_markdown_link_tx)
            .on_link_hover(AppState::handle_markdown_link_hover),
        body,
        text_w,
        k,
    )
}

fn comment(comment: &IssueComment, text_w: f32, k: &Kit) -> El {
    let c = &k.c;
    let who = comment.author.as_ref().map_or("Someone", |a| a.login.as_str());
    let rel = when(&comment.created_at).unwrap_or_default();
    let body = comment.body.trim();
    let ver = (
        crate::ui::theme::is_dark(k),
        text_w.to_bits(),
        who,
        comment.internal,
        rel.as_str(),
        hash_str(body),
        body.len(),
    );
    crate::ui::custom::memo(format!("issue-comment/{}", comment.id), ver, || {
        let head = row()
            .w_full()
            .gap(6.0)
            .center_y()
            .child(text(who.to_owned()).font(k.ty.small_medium).color(c.text_base))
            .children(comment.internal.then(|| {
                Badge::new("Internal").tinted(BadgeVariant::Warning, k).build(k)
            }))
            .child(el().grow(1.0))
            .child(
                text(rel.clone())
                    .font(k.ty.small)
                    .color(c.text_faint),
            );
        card(k)
            .child(head)
            .children((!body.is_empty()).then(|| prose(body, text_w, k)))
    })
}

fn comments(detail: &IssueDetail, text_w: f32, k: &Kit) -> El {
    let c = &k.c;
    let section = col().key("issue-comments").w_full().gap(8.0);
    let note = |words: String| text(words).font(k.ty.ui).color(c.text_faint).wrap();
    let shown = detail.comments.len();
    if detail.comments_unavailable && shown == 0 {
        return section.child(group_label("Comments", None, k)).child(note(format!(
            "Comments unavailable. {} answered without them.",
            tracker_name(&detail.summary.tracker)
        )));
    }
    let total = detail.summary.comment_count.max(shown);
    if total == 0 {
        return section
            .child(group_label("Comments", None, k))
            .child(note("No comments yet.".to_owned()));
    }
    let mut section = section.child(group_label("Comments", Some(total), k));
    if detail.comments_cursor.is_some() || total > shown {
        section = section.child(note(format!(
            "Showing the newest {shown} of {total}. Open it in the tracker to read the others."
        )));
    }
    section.children(detail.comments.iter().map(|c| comment(c, text_w, k)))
}

fn body(s: &AppState, view: &IssueView, text_w: f32, k: &Kit) -> El {
    let c = &k.c;
    let mut body = col().w_full().gap(14.0);
    let detail = s.open_issue_detail();
    if let Some(error) = view.error.as_deref() {
        let title = if detail.is_some() {
            "Couldn’t refresh this issue"
        } else {
            "Couldn’t load this issue"
        };
        body = body.child(load_error("issue-retry", title, error, AppState::refresh_open_issue, k));
    }
    let Some(detail) = detail else {
        if view.loading {
            body = body.child(not_loaded("Loading the issue…", true, k));
        } else if view.error.is_none() {
            body = body.child(not_loaded("Connect to a server to read this issue.", false, k));
        }
        return body;
    };
    let words = detail.body.trim();
    let mut out = body
        .child(
            card(k)
                .key("issue-body")
                .child(text("Description").font(k.ty.small_medium).color(c.text_faint))
                .child(if words.is_empty() {
                    text("No description provided.").font(k.ty.ui).color(c.text_faint)
                } else {
                    let ver = (
                        crate::ui::theme::is_dark(k),
                        text_w.to_bits(),
                        hash_str(words),
                        words.len(),
                    );
                    crate::ui::custom::memo(format!("issue-body-md/{}", view.key), ver, || {
                        prose(words, text_w, k)
                    })
                }),
        )
        .child(comments(detail, text_w, k));

    if s.can_comment_open_issue() {
        let sending = s
            .issue_action_busy
            .as_deref()
            .is_some_and(|b| b == format!("comment:{}", view.key));
        let busy = s.issue_action_busy.is_some();
        let solid_k = crate::ui::custom::kit::solid(k);
        let sc = &solid_k.c;
        out = out.child(
            card(&solid_k)
                .key("issue-comment-box")
                .gap(8.0)
                .child(
                    row()
                        .w_full()
                        .px(10.0)
                        .py(7.0)
                        .radius(solid_k.radius.md)
                        .fill(sc.bg_base)
                        .border(
                            1.0,
                            if s.issue_comment.focused {
                                sc.border_focus
                            } else {
                                sc.border_base
                            },
                        )
                        .opacity(if sending { 0.6 } else { 1.0 })
                        .child(
                            TextArea::new(&s.issue_comment)
                                .plain()
                                .width(None)
                                .placeholder("Add a comment…")
                                .auto_grow(2, 8)
                                .read_only(sending)
                                .return_inserts_newline(true)
                                .on_edit(|s: &mut AppState| &mut s.issue_comment)
                                .on_submit(|s: &mut AppState, _: &mut Tx| s.send_issue_comment())
                                .build(&solid_k)
                                .grow(1.0)
                                .key("issue-comment-input"),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(
                            text("⌘↩ to comment")
                                .grow(1.0)
                                .font(meta_font(&solid_k))
                                .color(sc.text_faint),
                        )
                        .child(
                            small_button(
                                "issue-comment-send",
                                if sending { "Commenting…" } else { "Comment" },
                                ButtonVariant::Contrast,
                            )
                            .disabled(busy || s.issue_comment.text.trim().is_empty())
                            .on_press(AppState::send_issue_comment)
                            .build(&solid_k),
                        ),
                ),
        );
    }
    out
}

/// The open issue, `w` wide, or what to do to open one.
pub(crate) fn pane(s: &AppState, w: f32, k: &Kit) -> El {
    let c = &k.c;
    let pane = col().key("issue-detail").grow(1.0).shrink().min_w(0.0).h_full().min_h(0.0);
    let (Some(view), Some(issue)) = (s.issue_view.as_ref(), s.open_issue_entry()) else {
        return if !s.any_env_has_issues() {
            pane
        } else {
            pane.center().child(
                text("Choose an issue from the list.").font(k.ty.ui).color(c.text_faint),
            )
        };
    };
    let pad = if w < 700.0 { 18.0 } else { 26.0 };
    let back = || {
        row().w_full().child(
            Button::new("← Back to issues")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.close_issue();
                    s.apply_pending_layout_effects(tx);
                })
                .build(k)
                .key("issue-back"),
        )
    };
    let text_w = ((w - 2.0 * pad).min(860.0) - 24.0).max(200.0).floor();
    pane.child(
        col()
            .w_full()
            .px(pad)
            .pt(16.0)
            .pb(12.0)
            .gap(12.0)
            .children(s.pr_page_single_pane.get().then(back))
            .child(header(s, view, issue, w, k)),
    )
    .child(el().key("issue-head-div").w_full().h(1.0).fill(c.border_weak))
    .child(
        col()
            .key(format!("issue-scroll/{}", view.key))
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .px(pad)
            .py(14.0)
            .scroll(ScrollSpec::default())
            .child(col().w_full().max_w(860.0).child(body(s, view, text_w, k))),
    )
}
