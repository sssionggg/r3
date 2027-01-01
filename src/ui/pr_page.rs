#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use rune::{Color, Cursor, El, ScrollSpec, TextStyle, Tx, col, el, icon, row, text};
use rune_kit::diff::{DiffView, FoldRow};
use rune_kit::{
    ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Placement, Popover, TextArea,
};

use crate::app::{AppState, EnvPr, OpenPullRequestView, PrReviews, PrViewTab, open_external_url};
use crate::protocol::{CheckOutcome, PullRequestEntry, ThreadShell, format_relative_time};
use crate::ui::pr_detail_view::{
    PrGate, host_name, merge_action_copy, merge_cancel_button, merge_explanation, pr_approve_button,
    pr_file_toggle_button, pr_file_viewed_button, pr_files_toolbar, pr_ready_button, pr_tab_button,
    queued_merge_controls, render_checks, render_commits, render_overview,
    review_thread_card, stack_position_badge, tab_count, view_entry, view_title,
};
use crate::ui::pr_review::{line_comment_card, more_button, reopen_button, review_button};
use crate::ui::prs_issues_view::{
    PrFacts, PrGroup, PrLane, PrSectionKind, classify_pr_lane_in_env, done_env_prs, folded,
    make_resolved_pr_link, open_env_pr_sections, page_head, pr_done_shown, pr_row_key,
    remembered_scroll,
};
use crate::ui::sidebar::{format_elapsed_since, project_monogram_badge};
use crate::ui::theme::{
    Button, ICON_BRANCH, ICON_CHECK, ICON_CHEVRON_DOWN, ICON_CHEVRON_RIGHT, ICON_CIRCLE_DOT_DASHED,
    ICON_CLOCK_HISTORY, ICON_CLOSE, ICON_PLUS, ICON_PR_MERGED, TabStop as _, centered_status,
    count_label, diff_kit, diff_stat, h_hairline, h_rule, icon_tooltip, is_dark, loading_spinner,
    meta_font, meta_medium_font, num, pr_look, pressable, provider_badge_mark, small_button,
    status_dot,
};

/// Below this width a pull request's buttons go under its title.
const STACKED_HEADER_W: f32 = 680.0;

/// Lines the text of a comment up with the code it's about, past the diff's line numbers.
const COMMENT_INDENT: f32 = 85.0;

fn author(pr: &PullRequestEntry) -> &str {
    pr.author.as_ref().map_or("", |a| a.login.as_str())
}

/// Everything stopping this pull request, in words.
fn reasons(pr: &PullRequestEntry, lane: PrLane, k: &Kit) -> Vec<(String, Color)> {
    let c = &k.c;
    let f = PrFacts::of(pr);
    if matches!(lane, PrLane::Merged | PrLane::Closed) {
        return vec![(lane.title().to_owned(), lane.dot_color(k))];
    }
    let mut out = Vec::new();
    if let Some(mq) = pr.merge_queue.as_ref() {
        out.push((
            mq.short_label(),
            if mq.is_unmergeable() {
                c.danger.fg
            } else if mq.state.eq_ignore_ascii_case("mergeable") {
                c.success.fg
            } else {
                c.info.fg
            },
        ));
    } else if pr.auto_merge_enabled == Some(true) {
        out.push(("Auto-merge".to_owned(), c.info.fg));
    }
    if f.checks_failing {
        out.push(("Checks failing".to_owned(), c.danger.fg));
    }
    if f.changes_requested {
        out.push(("Changes requested".to_owned(), c.danger.fg));
    }
    if f.conflicting {
        out.push(("Conflicts".to_owned(), c.danger.fg));
    } else if f.behind && !f.merge_queued {
        let base = if pr.base_branch.is_empty() { "its base" } else { &pr.base_branch };
        out.push((format!("Behind {base}"), c.warning.fg));
    }
    if f.checks_pending {
        out.push(("Checks running".to_owned(), c.warning.fg));
    }
    if out.is_empty() {
        out.push(match lane {
            PrLane::ReadyToMerge => (
                if f.approved { "Approved" } else { "Can merge" }.to_owned(),
                c.success.fg,
            ),
            PrLane::ReviewQueue if !author(pr).is_empty() => {
                (format!("by {}", author(pr)), c.text_muted)
            }
            PrLane::Draft => ("Draft".to_owned(), c.text_muted),
            _ if f.approved => ("Held by branch rules".to_owned(), c.text_muted),
            _ => ("No review yet".to_owned(), c.text_muted),
        });
    }
    out
}

fn needs_the_user(t: &ThreadShell) -> bool {
    t.pending_runtime_request.is_some() || t.waits_on_user_action()
}

fn agent_state(t: &ThreadShell, now: i64, k: &Kit) -> Option<El> {
    let c = &k.c;
    let (mark, label, color) = if needs_the_user(t) {
        (status_dot(c.warning.fg), "Needs you".to_owned(), c.warning.fg)
    } else if t.is_busy() {
        let label = format_elapsed_since(t.working_started_secs(), now)
            .map_or_else(|| "Working".to_owned(), |age| format!("Working {age}"));
        (status_dot(c.text_accent), label, c.text_accent)
    } else if t.is_waiting() {
        let label = format_elapsed_since(t.waiting_started_secs(), now)
            .map_or_else(|| "Waiting".to_owned(), |age| format!("Waiting {age}"));
        (icon(&ICON_CIRCLE_DOT_DASHED, 12.5).color(c.text_muted), label, c.text_muted)
    } else {
        return None;
    };
    Some(
        row()
            .gap(5.0)
            .center_y()
            .shrink_by(0.0)
            .child(mark)
            .child(
                text(label)
                    .font(k.ty.small_medium)
                    .font_features([(*b"tnum", 1)])
                    .color(color),
            ),
    )
}

fn provider_mark(t: &ThreadShell, size: f32, k: &Kit) -> El {
    let id = t.model_selection.instance_id.as_deref().unwrap_or("");
    provider_badge_mark(id, size, is_dark(k), k)
}

fn queue_row(
    s: &AppState,
    item: EnvPr<'_>,
    lane: PrLane,
    linked_thread: Option<&ThreadShell>,
    k: &Kit,
) -> El {
    let pr = item.pr;
    let env_id = item.env_id;
    let selected = s.pr_page_key.as_deref() == Some(pr.key().as_str())
        && s.active_pr_view
            .as_ref()
            .is_none_or(|v| v.key != pr.key() || s.same_view_env(v.environment_id.as_deref(), Some(env_id)));
    let (_, project, _) = s.resolved_pr_project_in_env(env_id, pr);
    let rel = format_relative_time(&pr.updated_at);
    let now = s.clock_now_secs();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.pr_list_rev().hash(&mut h);
    env_id.hash(&mut h);
    pr.key().hash(&mut h);
    is_dark(k).hash(&mut h);
    selected.hash(&mut h);
    lane.key().hash(&mut h);
    project.hash(&mut h);
    rel.hash(&mut h);
    if let Some(t) = linked_thread {
        let needs = needs_the_user(t);
        let busy = !needs && t.is_busy();
        let waiting = !needs && !busy && t.is_waiting();
        let age = if busy {
            format_elapsed_since(t.working_started_secs(), now)
        } else if waiting {
            format_elapsed_since(t.waiting_started_secs(), now)
        } else {
            None
        };
        let provider = t.model_selection.instance_id.as_deref().unwrap_or("");
        (1u8, needs, busy, waiting, age, provider).hash(&mut h);
    } else {
        0u8.hash(&mut h);
    }
    let row_ver = h.finish();
    crate::ui::custom::memo(pr_row_key(pr), row_ver, || {
        let c = &k.c;
        let mut sub = row().w_full().h(16.0).gap(5.0).center_y().child(num(
            format!("#{}", pr.number),
            meta_font(k),
            c.text_faint,
        ));
        for (i, (label, color)) in reasons(pr, lane, k).into_iter().enumerate() {
            if i > 0 {
                sub = sub.child(text("·").font(meta_font(k)).color(c.text_faint));
            }
            // Only the primary queue reason carries semantic status color; secondary reasons stay quiet.
            let ink = if i == 0 { color } else { c.text_muted };
            let font = if i == 0 { meta_medium_font(k) } else { meta_font(k) };
            sub = sub.child(text(label).font(font).color(ink).truncate().min_w(0.0).shrink());
        }
        sub = sub.child(el().grow(1.0));
        if let Some(t) = linked_thread {
            sub = sub
                .children(agent_state(t, now, k))
                .child(provider_mark(t, 14.0, k));
        }
        let hover_env = env_id.to_owned();
        let hover_key = pr.key();
        let open_env = hover_env.clone();
        let open_key = hover_key.clone();
        pressable(row(), selected, k)
            .role("button")
            .label(format!("#{} {}", pr.number, pr.title))
            .w_full()
            .px(9.0)
            .py(7.0)
            .gap(9.0)
            .radius(8.0)
            .on_hover_change(move |s: &mut AppState, over, tx| {
                let env_opt = (!hover_env.is_empty()).then(|| hover_env.clone());
                s.on_pr_row_hover(env_opt, &hover_key, over, tx);
            })
            .on_press(move |s: &mut AppState| {
                let env_opt = (!open_env.is_empty()).then_some(open_env.as_str());
                if let Some(entry) = s.find_env_pr_in(env_opt, &open_key) {
                    s.open_pull_request_entry_in_env(env_opt.map(str::to_owned), &entry);
                }
            })
            .child(row().pt(1.0).child(project_monogram_badge(&project, 16.0, k)))
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(3.0)
                    .child(
                        row()
                            .w_full()
                            .gap(8.0)
                            .center_y()
                            .child(
                                text(pr.title.clone())
                                    .grow(1.0)
                                    .shrink()
                                    .min_w(0.0)
                                    .font(k.ty.ui_medium)
                                    .color(if selected { c.text_strong } else { c.text_base })
                                    .truncate(),
                            )
                            .child(
                                text(rel.clone())
                                    .font(k.ty.small)
                                    .color(c.text_faint)
                                    .shrink_by(0.0),
                            ),
                    )
                    .child(sub),
            )
    })
}

fn queue_empty(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let filtered = !s.pr_search_query.text.trim().is_empty() || s.active_pr_filter_count() > 0;
    let has_any = s.any_env_has_prs();
    let is_live = s.any_pr_env_is_live();
    let is_loading = is_live
        && !has_any
        && !filtered
        && (s.pull_requests_loading() || s.is_pr_page_refreshing());
    let mut failed = false;
    let (title, hint) = if has_any {
        if filtered {
            ("Nothing matches", "Try another search, or clear your filters.")
        } else {
            ("No open pull requests", "New ones show up here.")
        }
    } else if filtered {
        ("Nothing matches", "Try another search, or clear your filters.")
    } else if !is_live {
        ("No pull requests", "Connect to a server to see them.")
    } else if is_loading {
        ("Loading pull requests…", "")
    } else if let Some(error) = s.any_pr_refresh_error() {
        failed = true;
        ("Couldn’t load the pull requests", error)
    } else {
        ("No pull requests", "Sign in to GitHub or GitLab on the server to see them.")
    };
    let action = if filtered {
        Some(row().pt(4.0).child(
            small_button("pr-empty-clear-filters", "Clear filters", ButtonVariant::Outline)
                .on_press(|s: &mut AppState| {
                    s.pr_search_query = rune::TextEdit::new("");
                    s.clear_all_pr_filters();
                })
                .build(k),
        ))
    } else if failed {
        Some(row().pt(4.0).child(
            small_button("pr-queue-retry", "Try again", ButtonVariant::Outline)
                .on_press(|s: &mut AppState| s.refresh_prs_and_issues())
                .build(k),
        ))
    } else {
        None
    };
    centered_status(
        is_loading.then(|| loading_spinner(14.0, c.text_muted)),
        title,
        Some(hint),
        action,
        k,
    )
    .key("pr-queue-empty")
    .py(36.0)
}

#[derive(Clone, Copy)]
struct ThreadSlot {
    archived: bool,
    idx: usize,
}

impl ThreadSlot {
    fn get(self, s: &AppState) -> Option<&ThreadShell> {
        if self.archived {
            s.archived_threads.get(self.idx)
        } else {
            s.threads.get(self.idx)
        }
    }
}

/// Precomputes the highest-priority linked thread per PR in a single O(T) pass and caches it
/// across frames by `(threads.rev(), archived_threads.rev())`.
struct PrThreadLookup {
    by_repo_num: HashMap<String, HashMap<u64, ThreadSlot>>,
    by_url: HashMap<String, ThreadSlot>,
    by_proj_num: HashMap<String, HashMap<u64, ThreadSlot>>,
    by_proj_branch: HashMap<String, HashMap<String, ThreadSlot>>,
    by_branch: HashMap<String, ThreadSlot>,
    by_id: HashMap<String, ThreadSlot>,
}

type CachedPrThreadLookup = ((u64, u64), Rc<PrThreadLookup>);

thread_local! {
    static PR_THREAD_LOOKUP_CACHE: RefCell<Option<CachedPrThreadLookup>> =
        const { RefCell::new(None) };
}

impl PrThreadLookup {
    fn cached(s: &AppState) -> Rc<Self> {
        let revs = (s.threads.rev(), s.archived_threads.rev());
        PR_THREAD_LOOKUP_CACHE.with_borrow_mut(|slot| {
            if let Some((cached_revs, lookup)) = slot.as_ref()
                && *cached_revs == revs
            {
                return Rc::clone(lookup);
            }
            let built = Rc::new(Self::build(s));
            *slot = Some((revs, Rc::clone(&built)));
            built
        })
    }

    fn build(s: &AppState) -> Self {
        let mut by_repo_num: HashMap<String, HashMap<u64, ThreadSlot>> = HashMap::new();
        let mut by_url: HashMap<String, ThreadSlot> = HashMap::new();
        let mut by_proj_num: HashMap<String, HashMap<u64, ThreadSlot>> = HashMap::new();
        let mut by_proj_branch: HashMap<String, HashMap<String, ThreadSlot>> = HashMap::new();
        let mut by_branch: HashMap<String, ThreadSlot> = HashMap::new();
        let mut by_id: HashMap<String, ThreadSlot> = HashMap::new();

        let better = |cand: &ThreadShell, cur: &ThreadShell| {
            (cand.is_working_or_waiting(), cand.updated_at.as_str(), std::cmp::Reverse(cand.id.as_str()))
                > (cur.is_working_or_waiting(), cur.updated_at.as_str(), std::cmp::Reverse(cur.id.as_str()))
        };
        let upsert = |map: &mut HashMap<String, ThreadSlot>,
                      key: String,
                      slot: ThreadSlot,
                      t: &ThreadShell| {
            match map.get_mut(&key) {
                Some(cur) => {
                    if cur.get(s).is_none_or(|cur_t| better(t, cur_t)) {
                        *cur = slot;
                    }
                }
                None => {
                    map.insert(key, slot);
                }
            }
        };
        let upsert_nested_num = |map: &mut HashMap<String, HashMap<u64, ThreadSlot>>,
                                 outer: String,
                                 num: u64,
                                 slot: ThreadSlot,
                                 t: &ThreadShell| {
            let inner = map.entry(outer).or_default();
            match inner.get_mut(&num) {
                Some(cur) => {
                    if cur.get(s).is_none_or(|cur_t| better(t, cur_t)) {
                        *cur = slot;
                    }
                }
                None => {
                    inner.insert(num, slot);
                }
            }
        };

        let iter = s
            .threads
            .iter()
            .enumerate()
            .map(|(idx, t)| (ThreadSlot { archived: false, idx }, t))
            .chain(
                s.archived_threads
                    .iter()
                    .enumerate()
                    .map(|(idx, t)| (ThreadSlot { archived: true, idx }, t)),
            );

        for (slot, t) in iter {
            if !t.is_listed() {
                continue;
            }
            by_id.insert(t.id.clone(), slot);
            for linked in t.active_pull_requests() {
                if !linked.repository.is_empty() {
                    upsert_nested_num(
                        &mut by_repo_num,
                        linked.repository.to_ascii_lowercase(),
                        linked.number,
                        slot,
                        t,
                    );
                }
                if !linked.url.is_empty() {
                    upsert(&mut by_url, linked.url, slot, t);
                }
                if !linked.project_id.is_empty() {
                    upsert_nested_num(&mut by_proj_num, linked.project_id, linked.number, slot, t);
                }
            }
            if let Some(br) = t.branch.as_deref().filter(|b| !b.is_empty()) {
                upsert(&mut by_branch, br.to_owned(), slot, t);
                if !t.project_id.is_empty() {
                    let inner = by_proj_branch.entry(t.project_id.clone()).or_default();
                    upsert(inner, br.to_owned(), slot, t);
                }
            }
        }

        Self {
            by_repo_num,
            by_url,
            by_proj_num,
            by_proj_branch,
            by_branch,
            by_id,
        }
    }

    fn best_for<'a>(
        &self,
        s: &'a AppState,
        env_id: &str,
        pr: &PullRequestEntry,
    ) -> Option<&'a ThreadShell> {
        if !s.is_focused_env(Some(env_id)) {
            return s
                .remembered_thread_for_pr_in_env(Some(env_id), pr)
                .or_else(|| s.threads_linked_to_pr_in_env(Some(env_id), pr).into_iter().next());
        }
        let repo_lower = pr.repository.to_ascii_lowercase();
        if s.persisted.pr_thread_memory_version >= 2
            && let Some(tid) = s.pr_quick_fix_threads.get(&(repo_lower.clone(), pr.number))
            && let Some(&slot) = self.by_id.get(tid.as_str())
            && let Some(t) = slot.get(s)
        {
            return Some(t);
        }
        let mut best: Option<&'a ThreadShell> = None;
        let mut consider = |cand: Option<ThreadSlot>| {
            let Some(t) = cand.and_then(|slot| slot.get(s)) else { return };
            let wins = match best {
                None => true,
                Some(cur) => {
                    (t.is_working_or_waiting(), t.updated_at.as_str(), std::cmp::Reverse(t.id.as_str()))
                        > (cur.is_working_or_waiting(), cur.updated_at.as_str(), std::cmp::Reverse(cur.id.as_str()))
                }
            };
            if wins {
                best = Some(t);
            }
        };
        if !repo_lower.is_empty() {
            consider(
                self.by_repo_num
                    .get(repo_lower.as_str())
                    .and_then(|m| m.get(&pr.number))
                    .copied(),
            );
        }
        if !pr.url.is_empty() {
            consider(self.by_url.get(pr.url.as_str()).copied());
        }
        if !pr.project_id.is_empty() {
            consider(
                self.by_proj_num
                    .get(pr.project_id.as_str())
                    .and_then(|m| m.get(&pr.number))
                    .copied(),
            );
        }
        if !pr.head_branch.is_empty() {
            if pr.project_id.is_empty() {
                consider(self.by_branch.get(pr.head_branch.as_str()).copied());
            } else {
                consider(
                    self.by_proj_branch
                        .get(pr.project_id.as_str())
                        .and_then(|m| m.get(pr.head_branch.as_str()))
                        .copied(),
                );
            }
        }
        best
    }
}

pub(crate) fn queue(s: &AppState, w: f32, k: &Kit) -> El {
    let c = &k.c;
    let thread_lookup_cell = std::cell::OnceCell::new();
    let thread_lookup = || thread_lookup_cell.get_or_init(|| PrThreadLookup::cached(s));
    let mut list = col().w_full().px(8.0).pb(8.0).gap(1.0);
    let sections = open_env_pr_sections(s);
    if sections.is_empty() {
        list = list.child(queue_empty(s, k));
    }
    for (section, prs) in sections {
        let lookup = thread_lookup();
        match section {
            PrSectionKind::Lane(group) => {
                let (key, title, color) = match group {
                    PrGroup::YourMove => ("your-move", "Your move", c.text_accent),
                    PrGroup::ToReview => ("review-queue", "To review", c.warning.fg),
                    PrGroup::Waiting => ("waiting", "Waiting", c.text_faint),
                };
                list = list.child(
                    row()
                        .key(format!("pr-lane-hdr/{key}"))
                        .w_full()
                        .px(9.0)
                        .pt(12.0)
                        .pb(5.0)
                        .gap(7.0)
                        .center_y()
                        .child(status_dot(color))
                        .child(text(title).font(k.ty.small_medium).color(c.text_muted))
                        .child(text(prs.len().to_string()).font(k.ty.small).color(c.text_faint)),
                );
            }
            PrSectionKind::Project { id, title } => {
                list = list.child(
                    row()
                        .key(format!("pr-project-hdr/{id}"))
                        .w_full()
                        .px(9.0)
                        .pt(12.0)
                        .pb(5.0)
                        .gap(7.0)
                        .center_y()
                        .child(project_monogram_badge(&title, 15.0, k))
                        .child(text(title).font(k.ty.small_medium).color(c.text_muted))
                        .child(text(prs.len().to_string()).font(k.ty.small).color(c.text_faint)),
                );
            }
            PrSectionKind::Flat => {}
        }
        for item in prs {
            list = list.child(queue_row(
                s,
                item,
                classify_pr_lane_in_env(s, item.env_id, item.pr),
                lookup.best_for(s, item.env_id, item.pr),
                k,
            ));
        }
    }

    let done = done_env_prs(s);
    if !done.is_empty() {
        let shown = pr_done_shown(s);
        let merged = done
            .iter()
            .filter(|p| classify_pr_lane_in_env(s, p.env_id, p.pr) == PrLane::Merged)
            .count();
        let counts = [(merged, "merged"), (done.len() - merged, "closed")]
            .iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, what)| format!("{n} {what}"))
            .collect::<Vec<_>>()
            .join(", ");
        list = list.child(
            row()
                .key("pr-done-toggle")
                .role("button")
                .label("Finished pull requests")
                .w_full()
                .px(9.0)
                .pt(14.0)
                .pb(5.0)
                .gap(6.0)
                .center_y()
                .cursor(Cursor::Pointer)
                .on_press(|s: &mut AppState| s.toggle_pr_done_open())
                .child(
                    icon(if shown { &ICON_CHEVRON_DOWN } else { &ICON_CHEVRON_RIGHT }, 10.5)
                        .color(c.text_muted),
                )
                .child(text("Done").font(k.ty.small_medium).color(c.text_muted))
                .child(text(counts).font(k.ty.small).color(c.text_faint)),
        );
        if shown {
            let lookup = thread_lookup();
            for item in done {
                list = list.child(queue_row(
                    s,
                    item,
                    classify_pr_lane_in_env(s, item.env_id, item.pr),
                    lookup.best_for(s, item.env_id, item.pr),
                    k,
                ));
            }
        }
    }

    col()
        .key("pr-queue")
        .w(w)
        .h_full()
        .min_h(0.0)
        .shrink_by(0.0)
        .border_sides([0.0, 1.0, 0.0, 0.0], c.border_weak)
        .child(page_head(s, w, k))
        .child(remembered_scroll(s, list, k))
}

#[derive(Clone, Copy, PartialEq)]
enum Tone {
    Passed,
    Queued,
    Waiting,
    Blocked,
}

/// One line of the status card: what's true of the pull request, and what to do about it.
fn fact_row(tone: Tone, title: String, detail: Option<El>, action: Option<El>, k: &Kit) -> El {
    let c = &k.c;
    let (glyph, color) = match tone {
        Tone::Passed => (&ICON_CHECK, c.success.fg),
        Tone::Queued => (&ICON_PR_MERGED, c.info.fg),
        Tone::Waiting => (&ICON_CLOCK_HISTORY, c.warning.fg),
        Tone::Blocked => (&ICON_CLOSE, c.danger.fg),
    };
    let passed = tone == Tone::Passed;
    row()
        .w_full()
        .px(14.0)
        .py(if detail.is_some() { 11.0 } else { 9.0 })
        .gap(11.0)
        .child(
            row()
                .size(18.0, 18.0)
                .radius(9.0)
                .center()
                .shrink_by(0.0)
                .fill(color.alpha(0.16))
                .child(icon(glyph, 10.5).color(color)),
        )
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text(title)
                        .font(if passed { k.ty.ui } else { k.ty.ui_medium })
                        .color(if passed { c.text_muted } else { c.text_strong })
                        .truncate(),
                )
                .children(detail),
        )
        .children(action)
}

fn row_button(
    key: &str,
    label: impl Into<String>,
    k: &Kit,
    press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    small_button(key, label, ButtonVariant::Ghost)
        .on_press(press)
        .build(k)
        .shrink_by(0.0)
}

/// Each reviewer's latest verdict, with what they wrote.
fn verdicts(view: &OpenPullRequestView) -> Vec<(String, String, String)> {
    let mut latest: HashMap<&str, usize> = HashMap::new();
    let mut out: Vec<(String, String, String)> = Vec::new();
    let mut reviews: Vec<_> = view
        .activity
        .iter()
        .flat_map(|a| &a.comments)
        .filter_map(|c| Some((c, folded(c.review_state.as_deref()), c.author.as_ref()?)))
        .filter(|(_, state, _)| {
            matches!(state.as_str(), "approved" | "changes-requested" | "dismissed")
        })
        .collect();
    reviews.sort_by(|(a, ..), (b, ..)| a.created_at.cmp(&b.created_at));
    for (comment, state, who) in reviews {
        let verdict = (who.login.clone(), state, comment.body.trim().to_owned());
        match latest.get(who.login.as_str()) {
            Some(&at) => out[at] = verdict,
            None => {
                latest.insert(who.login.as_str(), out.len());
                out.push(verdict);
            }
        }
    }
    out
}

fn names(list: &[&str]) -> String {
    match list {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [one, two] => format!("{one} and {two}"),
        [first, rest @ ..] => format!("{first} and {} others", rest.len()),
    }
}

#[derive(Clone, Copy)]
enum Blocker {
    Conflicts,
    Checks,
    ChangesRequested,
}

impl Blocker {
    fn button(self, view: &OpenPullRequestView, pr: &PullRequestEntry, k: &Kit) -> El {
        let number = pr.number;
        let (kind, instruction) = match self {
            Self::Conflicts => {
                let base = if pr.base_branch.is_empty() {
                    "the base branch"
                } else {
                    &pr.base_branch
                };
                (
                    "conflicts",
                    format!("Resolve the merge conflicts with {base} on PR #{number}."),
                )
            }
            Self::Checks => {
                let checks = view
                    .detail
                    .iter()
                    .flat_map(|d| &d.checks)
                    .filter(|check| check.outcome().needs_attention())
                    .map(|check| check.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                let names = if checks.is_empty() {
                    String::new()
                } else {
                    format!(" ({checks})")
                };
                (
                    "checks",
                    format!("Investigate and fix the failing checks{names} on PR #{number}."),
                )
            }
            Self::ChangesRequested => (
                "changes-requested",
                format!("Address the changes requested by reviewers on PR #{number}."),
            ),
        };
        let key = view.key.clone();
        let env = view.environment_id.clone();
        row_button(
            &format!("pr-blocker-add/{kind}"),
            "Add to message",
            k,
            move |s, tx| {
                if !s.active_pr_view.as_ref().is_some_and(|v| {
                    v.key == key && s.same_view_env(v.environment_id.as_deref(), env.as_deref())
                }) {
                    return;
                }
                let Some(view) = s.active_pr_view.as_mut() else {
                    return;
                };
                let edit = &mut view.message_input;
                edit.anchor = edit.text.len();
                edit.focus = edit.anchor;
                let separator = if edit.text.is_empty() || edit.text.ends_with('\n') {
                    ""
                } else {
                    "\n"
                };
                edit.insert(&format!("{separator}{instruction}"));
                tx.focus("pr-thread-input", false);
            },
        )
    }
}

/// The drawer has less space than the full status card, but offers the same editable quotes.
pub(crate) fn drawer_blockers(
    view: &OpenPullRequestView,
    pr: &PullRequestEntry,
    k: &Kit,
) -> Option<El> {
    if !pr.state.eq_ignore_ascii_case("open") {
        return None;
    }
    let f = PrFacts::of(pr);
    let changes = f.changes_requested
        || verdicts(view)
            .iter()
            .any(|(_, v, _)| v == "changes-requested");
    let mut card = col()
        .key("pr-view-blockers")
        .w_full()
        .mb(12.0)
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_weak);
    let mut any = false;
    for (show, label, blocker) in [
        (f.conflicting, "Conflicts", Blocker::Conflicts),
        (f.checks_failing, "Checks failing", Blocker::Checks),
        (changes, "Changes requested", Blocker::ChangesRequested),
    ] {
        if show {
            if any {
                card = card.child(h_hairline(k));
            }
            card = card.child(fact_row(
                Tone::Blocked,
                label.to_owned(),
                None,
                Some(blocker.button(view, pr, k)),
                k,
            ));
            any = true;
        }
    }
    any.then_some(card)
}

fn status_card(
    s: &AppState,
    view: &OpenPullRequestView,
    pr: &PullRequestEntry,
    max_h: f32,
    k: &Kit,
) -> El {
    let c = &k.c;
    let env_id = view.environment_id.as_deref();
    let eid = env_id.unwrap_or(&s.environment.environment_id);
    let lane = classify_pr_lane_in_env(s, eid, pr);
    let facts = PrFacts::of(pr);
    let detail = view.detail.as_ref();
    let mut blocked: Vec<El> = Vec::new();
    let mut waiting: Vec<El> = Vec::new();
    let mut passed: Vec<String> = Vec::new();
    let see_checks = |k: &Kit| {
        row_button("pr-page-see-checks", "Show checks", k, |s, _| s.set_pr_page_tab(PrViewTab::Checks))
    };

    if let Some(err) = view.error.as_deref().filter(|_| detail.is_none()) {
        blocked.push(fact_row(
            Tone::Blocked,
            "Couldn't load this pull request".to_owned(),
            Some(text(err.to_owned()).font(k.ty.small).color(c.text_muted).wrap()),
            Some(row_button("pr-page-retry", "Try again", k, |s, _| s.refresh_pr_page())),
            k,
        ));
    }

    if matches!(lane, PrLane::Merged | PrLane::Closed) {
        let look = pr_look(Some(lane.key()), false, k);
        let base = if pr.base_branch.is_empty() { String::new() } else { format!(" into {}", pr.base_branch) };
        blocked.push(
            row()
                .w_full()
                .px(14.0)
                .py(9.0)
                .gap(11.0)
                .center_y()
                .child(
                    row().size(18.0, 18.0).center().child(
                        icon(look.icon, 14.0).color(look.color),
                    ),
                )
                .child(
                    text(if lane == PrLane::Merged {
                        format!("Merged{base}")
                    } else {
                        "Closed without merging".to_owned()
                    })
                    .font(k.ty.ui)
                    .color(c.text_muted),
                ),
        );
    } else {
        // Merge queue / auto-merge status
        let gate = PrGate::of(s, view);
        let busy = view.action_busy.as_deref();
        if let Some(mq) = gate.merge_queue.as_ref() {
            let unmergeable = mq.is_unmergeable();
            let title = if mq.position > 0 {
                format!("In merge queue (#{}, {})", mq.position, mq.state_label())
            } else {
                format!("In merge queue ({})", mq.state_label())
            };
            let subtitle = if unmergeable {
                "Blocked in the merge queue — check failing queue checks or conflicts."
            } else {
                "The host will merge this automatically once queue checks pass."
            };
            let action = gate.can_disable_auto_merge.then(|| {
                row_button(
                    "pr-page-dequeue",
                    if busy == Some("disable-auto-merge") {
                        "Removing…"
                    } else {
                        "Remove from queue"
                    },
                    k,
                    |s, _| s.disable_active_pr_auto_merge(),
                )
            });
            let row_el = fact_row(
                if unmergeable { Tone::Blocked } else { Tone::Queued },
                title,
                Some(text(subtitle).font(k.ty.small).color(c.text_muted).wrap()),
                action,
                k,
            );
            if unmergeable {
                blocked.push(row_el);
            } else {
                waiting.push(row_el);
            }
        } else if gate.auto_merge_enabled == Some(true) {
            let label = gate.queued_or_auto_merge_label();
            let action = gate.can_disable_auto_merge.then(|| {
                row_button(
                    "pr-page-disable-auto-merge",
                    if busy == Some("disable-auto-merge") {
                        "Disabling…"
                    } else {
                        "Disable auto-merge"
                    },
                    k,
                    |s, _| s.disable_active_pr_auto_merge(),
                )
            });
            waiting.push(fact_row(
                Tone::Queued,
                format!("{label} enabled"),
                Some(
                    text("The host will merge this automatically once its requirements are met.")
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .wrap(),
                ),
                action,
                k,
            ));
        } else if let Some(rem) = detail.and_then(|d| d.non_merged_queue_removal()) {
            let detail_text = rem
                .reason
                .as_deref()
                .filter(|r| !r.trim().is_empty())
                .map(|r| text(r.to_owned()).font(k.ty.small).color(c.text_muted).wrap());
            blocked.push(fact_row(
                Tone::Blocked,
                "Removed from merge queue".to_owned(),
                detail_text,
                None,
                k,
            ));
        }

        // Checks
        let checks = detail.map(|d| d.checks.as_slice()).unwrap_or_default();
        let count = |outcome| checks.iter().filter(|x| x.outcome() == outcome).count();
        let failed: Vec<_> = checks.iter().filter(|x| x.outcome().needs_attention()).collect();
        let running = count(CheckOutcome::Pending);
        let succeeded = count(CheckOutcome::Passed);
        if let [first, rest @ ..] = failed.as_slice() {
            let title = match first.outcome() {
                CheckOutcome::ActionRequired if rest.is_empty() => {
                    format!("{} needs action", first.name)
                }
                CheckOutcome::Cancelled if rest.is_empty() => {
                    format!("{} was cancelled", first.name)
                }
                _ if rest.is_empty() => format!("{} failed", first.name),
                _ if failed.iter().any(|x| x.outcome() == CheckOutcome::ActionRequired) => {
                    format!("{} checks need attention", failed.len())
                }
                _ => format!("{} checks failed", failed.len()),
            };
            let what = if rest.is_empty() {
                first.description.clone().filter(|d| !d.trim().is_empty())
            } else {
                Some(failed.iter().map(|x| x.name.as_str()).collect::<Vec<_>>().join(", "))
            };
            let log = first.url.clone().filter(|u| rest.is_empty() && !u.is_empty());
            blocked.push(fact_row(
                Tone::Blocked,
                title,
                what.map(|d| text(d).font(k.ty.small).color(c.text_muted).truncate()),
                Some(row().center_y().gap(4.0)
                    .child(match log {
                        Some(url) => row_button("pr-page-open-log", "Open log ↗", k, move |_, _| open_external_url(&url)),
                        None => see_checks(k),
                    })
                    .child(Blocker::Checks.button(view, pr, k))),
                k,
            ));
        } else if checks.is_empty() && facts.checks_failing {
            blocked.push(fact_row(Tone::Blocked, "Checks failed".to_owned(), None, Some(Blocker::Checks.button(view, pr, k)), k));
        }
        if running > 0 {
            let mut line = format!("{} running", count_label(running, "check", "checks"));
            if succeeded > 0 {
                line.push_str(&format!(", {succeeded} passed"));
            }
            waiting.push(fact_row(Tone::Waiting, line, None, Some(see_checks(k)), k));
        } else if checks.is_empty() && facts.checks_pending {
            waiting.push(fact_row(Tone::Waiting, "Checks running".to_owned(), None, None, k));
        } else if succeeded > 0 {
            passed.push(match (succeeded, failed.is_empty()) {
                (1, true) => "1 check passed".to_owned(),
                (n, true) => format!("all {n} checks passed"),
                (1, false) => "1 other check passed".to_owned(),
                (n, false) => format!("{n} other checks passed"),
            });
        } else if checks.is_empty() && facts.checks_passing {
            passed.push("checks passed".to_owned());
        }

        // Reviews
        let open_comments = view
            .activity
            .iter()
            .flat_map(|a| &a.review_threads)
            .filter(|t| !t.is_resolved)
            .count();
        let comments_button = (open_comments > 0).then(|| {
            let label = if open_comments == 1 {
                "Show comment".to_owned()
            } else {
                format!("Show {open_comments} comments")
            };
            row_button("pr-page-show-comments", label, k, |s, tx| s.show_pr_comments(tx))
        });
        let verdicts = verdicts(view);
        let objecting: Vec<_> =
            verdicts.iter().filter(|(_, state, _)| state == "changes-requested").collect();
        let approving: Vec<&str> = verdicts
            .iter()
            .filter(|(_, state, _)| state == "approved")
            .map(|(who, ..)| who.as_str())
            .collect();
        if !objecting.is_empty() || facts.changes_requested {
            let who: Vec<&str> = objecting.iter().map(|(who, ..)| who.as_str()).collect();
            let said = objecting.iter().map(|(_, _, body)| body).find(|b| !b.is_empty());
            blocked.push(fact_row(
                Tone::Blocked,
                if who.is_empty() {
                    "Changes requested".to_owned()
                } else {
                    format!("{} requested changes", names(&who))
                },
                said.map(|b| {
                    text(b.clone()).font(k.ty.ui).color(c.text_muted).wrap().max_lines(3)
                }),
                Some(row().center_y().gap(4.0)
                    .children(comments_button)
                    .child(Blocker::ChangesRequested.button(view, pr, k))),
                k,
            ));
        } else {
            if open_comments > 0 {
                waiting.push(fact_row(
                    Tone::Waiting,
                    format!("{} on the code", count_label(open_comments, "open comment", "open comments")),
                    None,
                    comments_button,
                    k,
                ));
            }
            if !approving.is_empty() {
                passed.push(format!("approved by {}", names(&approving)));
            } else if facts.approved {
                passed.push("approved".to_owned());
            } else if pr.viewer_review_requested {
                waiting.push(fact_row(
                    Tone::Waiting,
                    "Waiting for your review".to_owned(),
                    None,
                    None,
                    k,
                ));
            } else if facts.review_required {
                waiting.push(fact_row(Tone::Waiting, "No review yet".to_owned(), None, None, k));
            }
        }

        // Branch
        let base = if pr.base_branch.is_empty() { "the base branch" } else { &pr.base_branch };
        let mergeability = detail.map(|d| folded(Some(&d.mergeability)));
        if facts.conflicting
            || mergeability.as_deref().is_some_and(|m| matches!(m, "conflicting" | "dirty"))
        {
            blocked.push(fact_row(Tone::Blocked, format!("Conflicts with {base}"), None, Some(Blocker::Conflicts.button(view, pr, k)), k));
        } else if facts.behind {
            blocked.push(fact_row(Tone::Blocked, format!("Behind {base}"), None, None, k));
        } else if mergeability.as_deref() == Some("mergeable") {
            passed.push(format!("no conflicts with {base}"));
        }
        if pr.is_draft {
            waiting.push(fact_row(Tone::Waiting, "Still a draft".to_owned(), None, None, k));
        }
    }

    let mut fact_rows = blocked;
    fact_rows.append(&mut waiting);
    if !passed.is_empty() {
        let line = passed.join(", ");
        let mut letters = line.chars();
        let line = letters
            .next()
            .map(|first| first.to_uppercase().collect::<String>() + letters.as_str())
            .unwrap_or_default();
        fact_rows.push(fact_row(Tone::Passed, line, None, None, k));
    }

    let now_secs = s.clock_now_secs();
    let linked = s.threads_linked_to_pr_in_env(env_id, pr);
    let mut active_threads = Vec::new();
    let mut idle_threads = Vec::new();
    for t in linked.iter().filter(|_| linked.len() > 1).take(3) {
        let state = agent_state(t, now_secs, k);
        let active = state.is_some();
        let title = if t.title.trim().is_empty() {
            "Linked thread".to_owned()
        } else {
            crate::protocol::single_line_title(&t.title)
        };
        let env_row = view.environment_id.clone();
        let env_btn = env_row.clone();
        let tid_row = t.id.clone();
        let tid_btn = t.id.clone();
        let trailing = row()
            .key(format!("pr-page-open-thread/{}", t.id))
            .role("button")
            .label(format!("Open thread: {title}"))
            .size(24.0, 24.0)
            .radius(k.radius.sm)
            .center()
            .shrink_by(0.0)
            .cursor(Cursor::Pointer)
            .hover_fill(c.hover)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                open_thread(s, tx, env_btn.as_deref(), tid_btn.clone());
            })
            .child(icon(&ICON_CHEVRON_RIGHT, 12.0).color(c.icon_muted));
        let thread = pressable(
            row()
                .key(format!("pr-page-thread/{}", t.id))
                .role("button")
                .label(format!("Open thread: {title}"))
                .w_full()
                .px(14.0)
                .py(8.0)
                .gap(11.0)
                .center_y(),
            false,
            k,
        )
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            open_thread(s, tx, env_row.as_deref(), tid_row.clone());
        })
        .child(row().size(18.0, 18.0).center().shrink_by(0.0).child(provider_mark(t, 15.0, k)))
        .child(
            text(title)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .font(if active { k.ty.ui_medium } else { k.ty.ui })
                .color(if active { c.text_strong } else { c.text_muted })
                .truncate(),
        )
        .children(state)
        .child(trailing);
        if active {
            active_threads.push(thread);
        } else {
            idle_threads.push(thread);
        }
    }
    let mut rows = active_threads;
    rows.append(&mut fact_rows);
    rows.append(&mut idle_threads);
    if rows.is_empty() && view.loading {
        rows.push(
            row()
                .w_full()
                .px(14.0)
                .py(9.0)
                .gap(8.0)
                .center_y()
                .child(loading_spinner(13.0, c.text_muted))
                .child(text("Loading checks and reviews…").font(k.ty.ui).color(c.text_muted)),
        );
    }
    if rows.is_empty() {
        return el();
    }

    let mut card = col()
        .key(format!("pr-status-card/{}", view.key))
        .w_full()
        .max_h(max_h)
        .scroll(ScrollSpec::default())
        .radius(k.radius.lg)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .clip_rounded(k.radius.lg);
    for (i, r) in rows.into_iter().enumerate() {
        if i > 0 {
            card = card.child(h_hairline(k));
        }
        card = card.child(r);
    }
    card
}

fn merge_buttons(s: &AppState, view: &OpenPullRequestView, gate: &PrGate, k: &Kit) -> El {
    let busy = view.action_busy.is_some();
    let confirming = !busy && s.is_confirming_pr_merge(view, gate);
    let auto_merge = gate.prefer_auto_merge;
    let method_label = crate::ui::pr_detail_view::merge_label(gate.merge_method.as_deref());
    let (label, tip) = merge_action_copy(view, gate, confirming, false);
    let enabled = gate.merge_button_enabled();
    let mut out = row().gap(4.0).center_y();
    if confirming {
        out = out.child(merge_cancel_button("pr-page-merge-cancel", false, busy, k));
    } else if gate.merge_methods.len() > 1 {
        out = out.child(icon_tooltip(
            IconButton::new(&ICON_CHEVRON_DOWN)
                .variant(IconButtonVariant::GhostMuted)
                .label(format!("Merge method: {method_label}"))
                .disabled(busy || !enabled)
                .on_press(|s: &mut AppState| s.toggle_pr_merge_menu())
                .build(k)
                .expanded(s.is_pr_merge_menu_open()),
            "pr-page/merge-method",
            "Choose how to merge",
            None,
            Placement::Bottom,
        ));
    }
    out.child(icon_tooltip(
        Button::new(label)
            .icon(&ICON_PR_MERGED)
            .variant(match (confirming, enabled) {
                (true, _) => ButtonVariant::Submit,
                (false, true) => ButtonVariant::Contrast,
                (false, false) => ButtonVariant::Outline,
            })
            .disabled(busy || !enabled)
            .on_press(move |s: &mut AppState| {
                if auto_merge {
                    s.confirm_or_enable_auto_merge_active_pr();
                } else {
                    s.confirm_or_merge_active_pr();
                }
            })
            .build(k),
        "pr-page-merge",
        tip,
        None,
        Placement::Bottom,
    ))
}

/// Whether the merge-method menu can be shown for `view` (shared with `AppState::is_pr_merge_menu_open`).
pub(crate) fn can_show_pr_merge_menu(s: &AppState, view: &OpenPullRequestView) -> bool {
    let gate = PrGate::of(s, view);
    gate.merge_methods.len() >= 2
        && gate.merge_button_enabled()
        && !gate.is_draft
        && !gate.is_auto_merge_armed()
        && crate::ui::pr_detail_view::view_state(view).eq_ignore_ascii_case("open")
}

/// Every way the open pull request may be merged, under the button that lists them.
pub fn mount_merge_menu(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(view) = page_view(s).filter(|_| s.is_pr_merge_menu_open()) else {
        return;
    };
    let gate = PrGate::of(s, view);
    let c = &k.c;
    let rows = gate.merge_methods.iter().map(|method| {
        let on = gate.merge_method.as_deref() == Some(method.as_str());
        let label = crate::ui::pr_detail_view::merge_label(Some(method));
        let picked = method.clone();
        pressable(row(), false, k)
            .key(format!("pr-page-merge-method/{method}"))
            .role("menuitemradio")
            .label(label)
            .checked(on)
            .tab_stop(k)
            .w_full()
            .h(32.0)
            .px(9.0)
            .gap(10.0)
            .radius(7.0)
            .center_y()
            .on_press(move |s: &mut AppState| s.set_active_pr_merge_method(&picked))
            .child(text(label).grow(1.0).font(k.ty.ui).color(c.text_base))
            .children(on.then(|| icon(&ICON_CHECK, 13.0).color(c.icon_base).shrink_by(0.0)))
    });
    Popover::new("pr-page-merge-methods")
        .anchor_key("pr-page/merge-method")
        .placement(Placement::BottomEnd)
        .gutter(6.0)
        .padding(5.0)
        .width(212.0)
        .label("How to merge")
        .open(true)
        .close_on_escape(true)
        .on_close(|s: &mut AppState| s.close_pr_merge_menu())
        .child(col().w_full().gap(1.0).children(rows))
        .build_overlay(k, layer);
}

/// Navigation and Send must agree on the thread named above the editor.
pub(super) fn message_thread<'a>(
    s: &'a AppState,
    view: &OpenPullRequestView,
    pr: &PullRequestEntry,
) -> Option<&'a ThreadShell> {
    let env = view.environment_id.as_deref();
    let eid = env.unwrap_or(&s.environment.environment_id);
    let available = |t: &&ThreadShell| t.is_listed() && !t.is_archived() && !t.is_side_chat();
    s.remembered_thread_for_pr_in_env(env, pr)
        .or_else(|| {
            view.thread_id
                .as_deref()
                .and_then(|tid| s.thread_in_env(eid, tid))
                .filter(available)
        })
        .or_else(|| {
            s.threads_linked_to_pr_in_env(env, pr)
                .into_iter()
                .find(available)
        })
}

pub(super) fn open_thread(s: &mut AppState, tx: &mut Tx, env: Option<&str>, tid: String) {
    if s.is_master_page_active() {
        let eid = env.unwrap_or(&s.environment.environment_id);
        s.push_master_sheet_thread(crate::app::master_feed::norm_env_id(eid), tid);
        s.focus_active_master_composer_in_window(tx);
    } else if s.is_focused_env(env) || s.ensure_pr_env_focused_for_thread_action(env, None, false) {
        s.open_thread_with_prefill(tid, None, tx);
    }
}

pub(super) fn open_thread_button(
    key: &'static str,
    view: &OpenPullRequestView,
    thread: &ThreadShell,
    k: &Kit,
) -> El {
    let tid = thread.id.clone();
    let env = view.environment_id.clone();
    row_button(key, "Open thread", k, move |s, tx| {
        open_thread(s, tx, env.as_deref(), tid.clone());
    })
}

fn set_message_new_thread(
    s: &mut AppState,
    key: &str,
    env: Option<&str>,
    new_thread: bool,
    tx: &mut Tx,
) {
    if !s
        .active_pr_view
        .as_ref()
        .is_some_and(|v| v.key == key && s.same_view_env(v.environment_id.as_deref(), env))
    {
        return;
    }
    if let Some(view) = s.active_pr_view.as_mut() {
        view.message_new_thread = new_thread;
    }
    tx.focus("pr-thread-input", false);
}

fn send_message(s: &mut AppState, key: &str, env: Option<&str>, target: Option<&str>) {
    let Some(view) = s
        .active_pr_view
        .as_ref()
        .filter(|v| v.key == key && s.same_view_env(v.environment_id.as_deref(), env))
    else {
        return;
    };
    let message = crate::composer_md::to_markdown(&view.message_input);
    if message.trim().is_empty() || !s.env_can(env, "orchestration:operate") {
        return;
    }
    let pr = view_entry(s, view);
    let live_target = if view.message_new_thread {
        None
    } else {
        message_thread(s, view, &pr).map(|t| t.id.as_str())
    };
    if live_target != target {
        s.set_notice_banner("The linked thread changed. Check the destination and send again.");
        return;
    }
    let mut link = make_resolved_pr_link(&pr);
    if target.is_none() {
        let eid = env.unwrap_or(&s.environment.environment_id);
        let (project, _, tracked) = s.resolved_pr_project_in_env(eid, &pr);
        if tracked {
            link.project_id = project;
        } else {
            link.project_id.clear();
        }
    }
    if !s.ensure_pr_env_focused_for_thread_action(env, None, true) {
        s.set_error_banner("That server is unavailable right now. Reconnect and try sending again.");
        return;
    }
    if s.send_pr_message(target.map(str::to_owned), link, message)
        && s.active_pr_view
            .as_ref()
            .is_some_and(|v| v.key == key && s.same_view_env(v.environment_id.as_deref(), env))
        && let Some(view) = s.active_pr_view.as_mut()
    {
        view.message_input = crate::composer_md::new_edit("");
        view.message_new_thread = false;
    }
}

pub(crate) fn thread_bar(
    s: &AppState,
    view: &OpenPullRequestView,
    pr: &PullRequestEntry,
    thread: Option<&ThreadShell>,
    pad: f32,
    k: &Kit,
) -> El {
    let c = &k.c;
    let key = view.key.clone();
    let env = view.environment_id.clone();
    let can_operate = s.env_can(env.as_deref(), "orchestration:operate");
    let creating_new = thread.is_none() || view.message_new_thread;
    let mut header = row().w_full().center_y().gap(7.0);
    if let Some(t) = thread {
        let title = if t.title.trim().is_empty() {
            "Linked thread".to_owned()
        } else {
            crate::protocol::single_line_title(&t.title)
        };
        let toggle_key = key.clone();
        let toggle_env = env.clone();
        if view.message_new_thread {
            let branch_note = if pr.head_branch.trim().is_empty() {
                text("Waiting for the head branch.")
                    .font(k.ty.small)
                    .color(c.text_muted)
                    .truncate()
                    .min_w(0.0)
                    .shrink()
            } else {
                text(format!("on {}", pr.head_branch))
                    .font(k.ty.small.mono())
                    .color(c.text_muted)
                    .truncate()
                    .min_w(0.0)
                    .shrink()
            };
            header = header
                .child(icon(&ICON_BRANCH, 13.0).color(c.text_accent).shrink_by(0.0))
                .child(
                    text("New thread")
                        .font(k.ty.small_medium)
                        .color(c.text_strong)
                        .shrink_by(0.0),
                )
                .child(branch_note)
                .child(el().grow(1.0))
                .child(icon_tooltip(
                    small_button("", "Use existing", ButtonVariant::Ghost)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            set_message_new_thread(
                                s,
                                &toggle_key,
                                toggle_env.as_deref(),
                                false,
                                tx,
                            );
                        })
                        .build(k)
                        .shrink_by(0.0),
                    "pr-thread-existing",
                    format!("Message existing thread: {title}"),
                    None,
                    Placement::Top,
                ))
                .child(open_thread_button("pr-thread-open", view, t, k));
        } else {
            let new_tip = if pr.head_branch.trim().is_empty() {
                "Start a new thread for this pull request".to_owned()
            } else {
                format!("Start a new thread on {}", pr.head_branch)
            };
            header = header
                .child(provider_mark(t, 14.0, k))
                .child(
                    text(title)
                        .font(k.ty.small_medium)
                        .color(c.text_base)
                        .truncate()
                        .min_w(0.0)
                        .shrink(),
                )
                .child(agent_state(t, s.clock_now_secs(), k).unwrap_or_else(|| {
                    text(if t.is_settled() { "Settled" } else { "Idle" })
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .shrink_by(0.0)
                }))
                .child(el().grow(1.0))
                .child(icon_tooltip(
                    small_button("", "New thread", ButtonVariant::Ghost)
                        .icon(&ICON_PLUS)
                        .disabled(!can_operate)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            set_message_new_thread(
                                s,
                                &toggle_key,
                                toggle_env.as_deref(),
                                true,
                                tx,
                            );
                        })
                        .build(k)
                        .shrink_by(0.0),
                    "pr-thread-new",
                    new_tip,
                    None,
                    Placement::Top,
                ))
                .child(open_thread_button("pr-thread-open", view, t, k));
        }
    } else {
        let line = if pr.head_branch.trim().is_empty() {
            "No thread yet. Waiting for the head branch.".to_owned()
        } else {
            format!(
                "No thread yet. Your message starts one on {}.",
                pr.head_branch
            )
        };
        header = header.child(
            text(line)
                .font(k.ty.small)
                .color(c.text_muted)
                .truncate()
                .min_w(0.0)
                .shrink(),
        );
    }
    let target = (!creating_new).then(|| thread.map(|t| t.id.clone())).flatten();
    let disabled = view.message_input.text.trim().is_empty()
        || !can_operate
        || (creating_new && pr.head_branch.trim().is_empty());
    let input_key = key.clone();
    let input_env = env.clone();
    col()
        .key("pr-thread-bar")
        .w_full()
        .shrink_by(0.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], c.border_weak)
        .px(pad)
        .py(10.0)
        .gap(6.0)
        .child(header)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.0)
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .shrink()
                        .px(10.0)
                        .py(7.0)
                        .radius(k.radius.md)
                        .fill(c.bg_base)
                        .border(
                            1.0,
                            if view.message_input.focused {
                                c.border_focus
                            } else {
                                c.border_base
                            },
                        )
                        .child(
                            TextArea::new(&view.message_input)
                                .plain()
                                .width(None)
                                .label(if creating_new {
                                    "Start a new PR thread"
                                } else {
                                    "Message the PR thread"
                                })
                                .placeholder(if creating_new {
                                    "Start a new thread…"
                                } else {
                                    "Message the thread…"
                                })
                                .auto_grow(1, 4)
                                .return_inserts_newline(true)
                                .on_edit_opt(move |s: &mut AppState| {
                                    let matches = s.active_pr_view.as_ref().is_some_and(|v| {
                                        v.key == input_key
                                            && s.same_view_env(
                                                v.environment_id.as_deref(),
                                                input_env.as_deref(),
                                            )
                                    });
                                    matches
                                        .then(|| s.active_pr_view.as_mut().map(|v| &mut v.message_input))
                                        .flatten()
                                })
                                .build(k)
                                .grow(1.0)
                                .key("pr-thread-input"),
                        ),
                )
                .child(
                    small_button("pr-thread-send", "Send", ButtonVariant::Contrast)
                        .disabled(disabled)
                        .on_press(move |s: &mut AppState| {
                            send_message(s, &key, env.as_deref(), target.as_deref());
                        })
                        .build(k),
                ),
        )
}

fn pr_key_in_filtered_list(s: &AppState, key: &str) -> bool {
    let in_open = open_env_pr_sections(s)
        .into_iter()
        .flat_map(|(_, prs)| prs)
        .any(|item| item.pr.key() == key);
    if in_open {
        return true;
    }
    let done = done_env_prs(s);
    pr_done_shown(s) && done.iter().any(|item| item.pr.key() == key)
}

/// The active pull request on the page, only when its row is currently visible in the filtered
/// list or its detail pane is actually open on screen.
fn visible_page_pr(s: &AppState) -> Option<(Option<String>, PullRequestEntry)> {
    let view = page_view(s)?;
    if s.pr_page_shows_only_list() && !pr_key_in_filtered_list(s, &view.key) {
        return None;
    }
    Some((view.environment_id.clone(), view_entry(s, view)))
}

/// Return opens the selected detail first in a narrow window. Otherwise it only navigates.
pub(crate) fn open_page_pr(s: &mut AppState, tx: &mut Tx) -> bool {
    if s.pr_page_shows_only_list() {
        if visible_page_pr(s).is_none() {
            return false;
        }
        s.pr_page_detail_open = true;
        return true;
    }
    open_active_pr_thread(s, tx)
}

pub(crate) fn open_active_pr_thread(s: &mut AppState, tx: &mut Tx) -> bool {
    let Some((env_id, pr)) = visible_page_pr(s) else {
        return false;
    };
    let Some(thread) = page_view(s).and_then(|v| message_thread(s, v, &pr)) else {
        return false;
    };
    open_thread(s, tx, env_id.as_deref(), thread.id.clone());
    true
}

fn actions(
    s: &AppState,
    view: &OpenPullRequestView,
    pr: &PullRequestEntry,
    gate: &PrGate,
    k: &Kit,
) -> El {
    let mut out = row()
        .gap(8.0)
        .center_y()
        .shrink_by(0.0)
        .children(review_button(s, view, gate, false, k));
    if pr.state.eq_ignore_ascii_case("open") {
        let busy = view.action_busy.is_some();
        let reviewing = view.environment_id.as_deref().map_or_else(
            || s.is_pr_authored_by_other_user(pr),
            |eid| s.is_pr_authored_by_other_user_in_env(eid, pr),
        );
        if reviewing {
            out = out.child(pr_approve_button(
                view,
                gate,
                ButtonVariant::Outline,
                busy || !gate.can_approve || gate.approved,
                false,
                "pr-page-approve",
                k,
            ));
        }
        out = out.child(if gate.is_draft {
            pr_ready_button(
                view,
                ButtonVariant::Outline,
                busy || !gate.can_mark_ready,
                false,
                "pr-page-ready",
                k,
            )
        } else if gate.is_auto_merge_armed() {
            queued_merge_controls(
                view,
                gate,
                false,
                "pr-page-merge-queued",
                "pr-page-cancel-auto-merge",
                k,
            )
        } else {
            merge_buttons(s, view, gate, k)
        });
    }
    out.children(reopen_button(view, gate, false, k))
        .children(more_button(gate, false, k))
}

fn header(
    s: &AppState,
    view: &OpenPullRequestView,
    pr: &PullRequestEntry,
    thread: Option<&ThreadShell>,
    w: f32,
    k: &Kit,
) -> El {
    let c = &k.c;
    let eid = view
        .environment_id
        .as_deref()
        .unwrap_or(&s.environment.environment_id);
    let (_, project, _) = s.resolved_pr_project_in_env(eid, pr);
    let name = format!("{project} #{}", pr.number);
    let link = make_resolved_pr_link(pr).url;
    let mut meta = row().w_full().gap(8.0).center_y();
    // The branches give way first, then a long repository name.
    let name_text = text(name.clone())
        .font(k.ty.small_medium)
        .color(c.text_base)
        .shrink()
        .min_w(0.0)
        .truncate()
        .help_when_truncated(name.clone());
    meta = meta.child(if link.is_empty() {
        name_text
    } else {
        row()
            .key("pr-page-open-host")
            .role("button")
            .label(format!("Open {name} on {}", host_name(view)))
            .cursor(Cursor::Pointer)
            .tab_stop(k)
            .radius(4.0)
            .gap(4.0)
            .center_y()
            .shrink()
            .min_w(0.0)
            .on_press(move |_: &mut AppState| open_external_url(&link))
            .child(name_text)
            .child(text("↗").font(k.ty.small_medium).color(c.text_muted).shrink_by(0.0))
    });
    let opened = view
        .detail
        .as_ref()
        .map(|d| format_relative_time(&d.created_at))
        .filter(|t| !t.is_empty());
    let byline = match (author(pr), opened.as_deref()) {
        ("", _) => String::new(),
        (who, Some("now")) => format!("{who} opened it just now"),
        (who, Some(age)) => format!("{who} opened it {age} ago"),
        (who, None) => format!("by {who}"),
    };
    if !byline.is_empty() {
        meta = meta.child(
            text(byline).font(k.ty.small).color(c.text_muted).shrink().min_w(0.0).truncate(),
        );
    }
    if let Some((pos, total)) = view.stack_position(pr.stack.as_deref()) {
        meta = meta.child(stack_position_badge(pos, total, k));
    }
    if !pr.head_branch.is_empty() {
        meta = meta.child(icon(&ICON_BRANCH, 11.0).color(c.text_faint).shrink_by(0.0)).child(
            text(format!("{} → {}", pr.head_branch, pr.base_branch))
                .font(k.ty.small.mono())
                .color(c.text_muted)
                .truncate()
                .min_w(0.0)
                .shrink_by(6.0),
        );
    }
    if let Some(t) = thread {
        meta =
            meta.child(el().grow(1.0))
                .child(open_thread_button("pr-page-open-agent", view, t, k));
    }
    let title = text(view_title(view).to_owned())
        .key("pr-page-title")
        .min_w(0.0)
        .font(TextStyle {
            size: 18.0,
            line_height: 25.0,
            ..k.ty.body_medium
        })
        .color(c.text_strong)
        .wrap();
    let gate = PrGate::of(s, view);
    let buttons = actions(s, view, pr, &gate, k).key("pr-page-actions");
    let explanation = merge_explanation(&gate, pr.state.eq_ignore_ascii_case("open"), k);
    if w < STACKED_HEADER_W {
        return col()
            .w_full()
            .gap(8.0)
            .child(title.w_full())
            .child(meta)
            .child(buttons.w_full().flex_wrap())
            .children(explanation);
    }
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
        .children(explanation)
}

/// Goes back to the list, on a page with no room for it beside the pull request.
fn back_button(k: &Kit) -> El {
    row().w_full().child(
        Button::new("← Back to PRs")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.close_page_pr();
                s.apply_pending_layout_effects(tx);
            })
            .build(k)
            .key("pr-page-back"),
    )
}

fn tabs(s: &AppState, view: &OpenPullRequestView, pr: &PullRequestEntry, k: &Kit) -> El {
    let mut out = row().w_full().gap(4.0).center_y().role("tablist");
    for tab in PrViewTab::ALL {
        let key = match tab {
            PrViewTab::Conversation => "pr-page-tab/conversation",
            PrViewTab::Files => "pr-page-tab/files",
            PrViewTab::Checks => "pr-page-tab/checks",
            PrViewTab::Commits => "pr-page-tab/commits",
        };
        out = out.child(
            pr_tab_button(
                key,
                tab.label(),
                tab_count(view, tab).filter(|&n| n > 0),
                s.pr_page_tab == tab,
                false,
                k,
            )
            .on_hover_change(move |s: &mut AppState, over, _| {
                if over && tab == PrViewTab::Files {
                    s.ensure_active_pr_diff_loaded();
                }
            })
            .on_press(move |s: &mut AppState| s.set_pr_page_tab(tab)),
        );
    }
    out = out.child(el().grow(1.0));
    let (added, removed) = match view.detail.as_ref() {
        Some(d) if d.additions + d.deletions > 0 => (d.additions, d.deletions),
        _ => (pr.additions as usize, pr.deletions as usize),
    };
    if added + removed > 0 {
        out = out.child(diff_stat(added, removed, k));
    }
    out
}

fn files_body(s: &AppState, view: &OpenPullRequestView, pad: f32, k: &Kit) -> El {
    let c = &k.c;
    let note = |title: &str, action: Option<El>| {
        row()
            .w_full()
            .px(pad)
            .py(14.0)
            .gap(10.0)
            .center_y()
            .child(
                text(title.to_owned()).shrink().min_w(0.0).font(k.ty.ui).color(c.text_muted).wrap(),
            )
            .children(action)
    };
    if let Some(err) = view.diff_error.as_deref() {
        return centered_status(
            None,
            "Couldn’t load the changed files",
            Some(err),
            Some(row_button(
                "pr-page-diff-retry",
                "Try again",
                k,
                |s, _| s.retry_active_pr_diff(),
            )),
            k,
        )
        .grow(1.0)
        .min_h(0.0);
    }
    let Some(diff) = view.diff.as_ref() else {
        if s.env_is_live(view.environment_id.as_deref()) {
            return centered_status(
                Some(loading_spinner(14.0, c.text_muted)),
                "Loading changed files…",
                None,
                None,
                k,
            )
            .grow(1.0)
            .min_h(0.0);
        }
        return centered_status(
            None,
            "Changed files unavailable",
            Some("Connect to a server to see the changed files."),
            None,
            k,
        )
        .grow(1.0)
        .min_h(0.0);
    };
    if view.diff_state.files().is_empty() {
        return centered_status(None, "No changed files", None, None, k)
            .grow(1.0)
            .min_h(0.0);
    }
    let all_collapsed = view.all_files_collapsed();
    let gate = PrGate::of(s, view);
    let toolbar = pr_files_toolbar(view, "pr-files-toolbar", pad, 8.0, Some(c.bg_base), false, k);

    let kit = crate::ui::custom::base_kit_rc(k);
    let header_kit = Rc::clone(&kit);
    let mut body = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(toolbar)
        .child(h_rule(k));
    if diff.truncated || diff.has_more {
        let url = view.url.clone();
        body = body
            .child(note(
                "This pull request is too big to show in full.",
                Some(row_button("pr-page-diff-rest", "See the rest ↗", k, move |_, _| {
                    open_external_url(&url)
                })),
            ))
            .child(h_rule(k));
    }
    let mut diff_view = DiffView::new(
        |s: &AppState| s.active_pr_view.as_ref().map_or(&s.diff_state, |v| &v.diff_state),
        |s: &mut AppState| match s.active_pr_view.as_mut() {
            Some(view) => &mut view.diff_state,
            None => &mut s.diff_state,
        },
    );
    if gate.can_comment_lines && !s.pr_reviews.is_sending(&view.key) {
        diff_view = diff_view.on_comment(|s: &mut AppState, lines, tx| {
            s.start_line_comment(lines);
            s.apply_pending_layout_effects(tx);
        });
    }
    body.child(
        diff_view
        .key(format!("pr-diff/{}", view.key))
        .header_height(36.0)
        .sticky_headers(!all_collapsed)
        .fold_row(FoldRow::LineInfo)
        .scroll_bar(true)
        .file_header(move |s: &AppState, f, collapsed| {
            let Some(view) = s.active_pr_view.as_ref() else {
                return el();
            };
            if f >= view.diff_state.files().len() {
                return el();
            }
            let c = &header_kit.c;
            let viewed = view.is_file_viewed(f);
            let comment_count = view
                .diff_state
                .annotations()
                .iter()
                .filter(|a| a.file == f)
                .count();
            let row_bg = if collapsed { c.bg_base } else { c.layer_01 };
            let edge_pad = pad.min(18.0);
            col()
                .w_full()
                .h_full()
                .fill(row_bg)
                .child(
                    row()
                        .w_full()
                        .grow(1.0)
                        .min_w(0.0)
                        .center_y()
                        .child(pr_file_toggle_button(
                            view,
                            f,
                            collapsed,
                            comment_count,
                            edge_pad,
                            true,
                            &header_kit,
                        ))
                        .child(pr_file_viewed_button(f, viewed, edge_pad, true, &header_kit)),
                )
                .child(h_rule(&header_kit))
        })
        .annotation(move |s: &AppState, a| {
            let Some(view) = s.active_pr_view.as_ref() else {
                return el();
            };
            let card = if PrReviews::is_unsent(&a.id) {
                s.pr_reviews
                    .comment(&view.key, &a.id)
                    .map(|comment| line_comment_card(s, view, comment, &kit))
            } else {
                view.activity
                    .as_ref()
                    .and_then(|activity| activity.review_threads.iter().find(|t| t.id == a.id))
                    .map(|thread| review_thread_card(s, view, thread, false, 656.0, &kit))
            };
            let Some(card) = card else {
                return el();
            };
            col()
                .w_full()
                .pl(COMMENT_INDENT)
                .pr(pad)
                .py(6.0)
                .child(col().w_full().max_w(680.0).child(card))
        })
        .build(s, &diff_kit(k)),
    )
}

fn page_view(s: &AppState) -> Option<&OpenPullRequestView> {
    s.active_pr_view.as_ref().filter(|v| s.pr_page_key.as_deref() == Some(v.key.as_str()))
}

/// Whether the page has a pull request to show.
pub(crate) fn has_page_pr(s: &AppState) -> bool {
    page_view(s).is_some()
}

pub(crate) fn detail(s: &AppState, w: f32, h: f32, k: &Kit) -> El {
    let pane = col()
        .key("pr-page-detail")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .min_h(0.0);
    let Some(view) = page_view(s) else {
        return if open_env_pr_sections(s).is_empty() {
            if !s.any_pr_env_is_live() {
                pane.child(
                    centered_status(
                        None,
                        "Not connected",
                        Some("Connect to a server to inspect pull requests."),
                        None,
                        k,
                    )
                    .grow(1.0)
                    .min_h(0.0),
                )
            } else {
                pane
            }
        } else {
            pane.child(
                centered_status(
                    None,
                    "Choose a pull request from the list",
                    Some("Select a pull request on the left to inspect its checks, reviews, and files."),
                    None,
                    k,
                )
                .grow(1.0)
                .min_h(0.0),
            )
        };
    };
    let pr = view_entry(s, view);
    let thread = message_thread(s, view, &pr);
    let pad = if w < 700.0 { 18.0 } else { 26.0 };
    let overview_md_w = ((w - 2.0 * pad).min(860.0) - 24.0).max(200.0).floor();
    let body = match s.pr_page_tab {
        PrViewTab::Files => files_body(s, view, pad, k),
        tab => {
            let content = match tab {
                PrViewTab::Checks => render_checks(s, view, k),
                PrViewTab::Commits => render_commits(s, view, k),
                _ => render_overview(s, view, overview_md_w, k),
            };
            col()
                .key(format!("pr-page-scroll/{tab:?}/{}", view.key))
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .px(pad)
                .py(14.0)
                .scroll(ScrollSpec::default())
                .child(col().w_full().max_w(860.0).child(content))
        }
    };
    pane.child(
        col()
            .w_full()
            .px(pad)
            .pt(16.0)
            .pb(0.0)
            .gap(14.0)
            .children(s.pr_page_single_pane.get().then(|| back_button(k)))
            .child(header(s, view, &pr, thread, w, k))
            .child(status_card(s, view, &pr, h * 0.4, k))
            .child(tabs(s, view, &pr, k)),
    )
    .child(h_hairline(k))
    .child(body)
    .child(thread_bar(s, view, &pr, thread, pad, k))
}
