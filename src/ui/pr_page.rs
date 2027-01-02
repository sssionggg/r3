#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use rune::{Color, Cursor, El, Tx, col, el, icon, row, text};
use rune_kit::{ButtonVariant, Kit};

use crate::app::{AppState, EnvPr, OpenPullRequestView};
use crate::protocol::{PullRequestEntry, ThreadShell, format_relative_time};
use crate::ui::pr_detail_view::{
    PrDetailHost, agent_state, message_thread, needs_the_user, open_thread, pr_detail_view,
    provider_mark, view_entry,
};
use crate::ui::prs_issues_view::{
    PrFacts, PrGroup, PrLane, PrSectionKind, classify_pr_lane_in_env, done_env_prs,
    open_env_pr_sections, page_head, pr_done_shown, pr_row_key, remembered_scroll, titled_lines,
};
use crate::ui::sidebar::{format_elapsed_since, project_monogram_badge};
use crate::ui::theme::{
    ICON_CHEVRON_DOWN, ICON_CHEVRON_RIGHT, centered_status, is_dark, loading_spinner, meta_font,
    meta_medium_font, num, pressable, small_button, status_dot,
};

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
            .child(titled_lines(&pr.title, &rel, selected, sub, k))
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

type CachedPrThreadLookup = ((u64, u64, u64), Rc<PrThreadLookup>);

thread_local! {
    static PR_THREAD_LOOKUP_CACHE: RefCell<Option<CachedPrThreadLookup>> =
        const { RefCell::new(None) };
}

impl PrThreadLookup {
    fn automation_fingerprint(s: &AppState) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        s.environment.environment_id.hash(&mut h);
        s.scheduled_tasks.len().hash(&mut h);
        for task in &s.scheduled_tasks {
            (
                &task.id,
                task.bound_thread_id(),
                &task.project_id,
                &task.title,
                task.suppresses_hub_thread_row(),
            )
                .hash(&mut h);
        }
        s.master_feed
            .suppressed_runs_fingerprint(&s.environment.environment_id)
            .hash(&mut h);
        h.finish()
    }

    fn cached(s: &AppState) -> Rc<Self> {
        let revs = (
            s.threads.rev(),
            s.archived_threads.rev(),
            Self::automation_fingerprint(s),
        );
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
        let focused_eid = s.environment.environment_id.as_str();

        let better = |cand: &ThreadShell, cur: &ThreadShell| {
            (
                !s.is_scheduled_automation_thread(focused_eid, cand),
                cand.is_working_or_waiting(),
                cand.updated_at.as_str(),
                std::cmp::Reverse(cand.id.as_str()),
            ) > (
                !s.is_scheduled_automation_thread(focused_eid, cur),
                cur.is_working_or_waiting(),
                cur.updated_at.as_str(),
                std::cmp::Reverse(cur.id.as_str()),
            )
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
            if !t.is_listed() || s.is_pr_excluded_automation_thread(focused_eid, t) {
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
                .pr_action_thread_for_pr_in_env(Some(env_id), pr)
                .or_else(|| s.threads_linked_to_pr_in_env(Some(env_id), pr).into_iter().next())
                .or_else(|| {
                    s.threads_linked_to_pr_across_envs(Some(env_id), pr)
                        .into_iter()
                        .next()
                        .map(|e| e.thread)
                });
        }
        let focused_eid = s.environment.environment_id.as_str();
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
                    (
                        !s.is_scheduled_automation_thread(focused_eid, t),
                        t.is_working_or_waiting(),
                        t.updated_at.as_str(),
                        std::cmp::Reverse(t.id.as_str()),
                    ) > (
                        !s.is_scheduled_automation_thread(focused_eid, cur),
                        cur.is_working_or_waiting(),
                        cur.updated_at.as_str(),
                        std::cmp::Reverse(cur.id.as_str()),
                    )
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
            let repo_pid = s.project_id_for_repo_in_env(focused_eid, &pr.repository);
            if let Some(rpid) = repo_pid.as_deref() {
                consider(
                    self.by_proj_branch
                        .get(rpid)
                        .and_then(|m| m.get(pr.head_branch.as_str()))
                        .copied(),
                );
            }
            if pr.project_id.is_empty() {
                if repo_pid.is_none() {
                    consider(self.by_branch.get(pr.head_branch.as_str()).copied());
                }
            } else if !s.is_pr_catch_all_project_id_in_env(focused_eid, &pr.project_id) {
                consider(
                    self.by_proj_branch
                        .get(pr.project_id.as_str())
                        .and_then(|m| m.get(pr.head_branch.as_str()))
                        .copied(),
                );
            }
        }
        best.or_else(|| {
            s.threads_linked_to_pr_across_envs(Some(env_id), pr)
                .into_iter()
                .next()
                .map(|e| e.thread)
        })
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
    let Some((_, pr)) = visible_page_pr(s) else {
        return false;
    };
    let Some(target) = page_view(s).and_then(|v| message_thread(s, v, &pr)) else {
        return false;
    };
    open_thread(s, tx, target.env_id.as_deref(), target.thread.id.clone());
    true
}

fn page_view(s: &AppState) -> Option<&OpenPullRequestView> {
    s.active_pr_view.as_ref().filter(|v| s.pr_page_key.as_deref() == Some(v.key.as_str()))
}

/// Whether the page has a pull request to show.
pub(crate) fn has_page_pr(s: &AppState) -> bool {
    page_view(s).is_some()
}

pub(crate) fn detail(s: &AppState, w: f32, _h: f32, k: &Kit) -> El {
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
    pane.child(pr_detail_view(s, view, PrDetailHost::Page, w, k))
}
