#![forbid(unsafe_code)]

//! Stackable Calm Inbox Master Control Center UI (`WorkspaceTab::Master`) and shared HUD layout.
//!
//! Base canvas, from the top:
//! - Ambient Live Bar, room for panels (`hub-band-anchor`), whose rows to show (`hub-from`),
//!   `Needs you` (`hub-needs`, only when something does), the chronological virtualized stream
//!   (oldest at top, newest at bottom) with per-band receipts right in the band header, and the
//!   composer (`master-home-composer-wrap`) anchored at the bottom.
//!
//! Stacked Slide-Over Sheet layer:
//! - Clicking a row, live chip, or `t3-thread://` link opens its sheet. On a wide stage it is
//!   docked beside the stream, which goes on working like a list; on a narrow one it slides in over
//!   a dimmed stream (`← Hub` / `Esc` pops back, `‹`/`›` step, `✓ Settle & Next`).

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use rune::{
    Anim, Color, Cursor, Curve, Easing, El, GrowthSpec, Key, Orientation, Phase, ScrollSpec,
    Spring, Transition, Tx, col, el, icon, row, text,
};
use rune_kit::{ButtonVariant, ControlSize, Kit, Placement, Popover, TextArea};

use crate::app::{
    AppState, AttentionItem, AttentionKind, CUSTOM_EVENT_ROW_ENV, HqCustomEventRow,
    HqDecideReason, HqLiveItem, HqPrFact, HqPrPickerState, HqPrState, HqProjection, HqReceiptItem,
    HqRowLevel, HqThreadRow, HqTurnSpan, HUB_SCROLL_KEY, HubFrom, HubRibbonSummary,
    MASTER_INPUT_KEY, MasterComposerMode, MasterSheetKind, MasterSheetLayer, NeedsYouSlot,
    master_feed::{
        clean_preview_excerpt, extract_assistant_takeaway_from_items,
        extract_plan_takeaway_from_items, extract_running_step_from_items, norm_env_id,
        thread_preview_stamp,
    },
};
use crate::hub_events::{CustomEventLevel, HubRoute, source_label};
use crate::protocol::{
    HIDDEN_CHARS_WARNING, ThreadShell, TimelineItem, approval_has_hidden_chars,
    approval_revision_hash, plain_user_message_text, sanitize_for_security_display,
    single_line_title,
};
use crate::ui::composer::flush_textarea_kit;
use crate::ui::custom;
use crate::ui::master_thread::{
    MasterPopoverLane, attach_master_stage_popovers, master_composer_area,
};
use crate::ui::theme::{
    Button, ICON_ALARM_CLOCK, ICON_ALARM_OFF, ICON_ALERT, ICON_CHECK, ICON_CHECK_CIRCLE,
    ICON_CHEVRON_DOWN, ICON_CHEVRON_RIGHT, ICON_CHEVRON_UP, ICON_CLOSE, ICON_DOCK_CARD, ICON_MAIL,
    ICON_MAIL_OPEN, ICON_PR, ICON_SHIELD, ICON_SPARK, ICON_STOP, SCROLL_FADE, TabStop as _,
    centered_status, elevate_overlay, h_hairline, icon_tile, icon_tooltip, is_dark,
    loading_spinner, pressable, provider_badge_mark, scroll_pane, selection_fill, small_button,
    status_dot, v_hairline,
};
use crate::ui::timeline;

const STREAM_MAX_W: f32 = 840.0;
const ROW_DOT_GUTTER_W: f32 = 6.0;
const ROW_LEAD_GUTTER_W: f32 = 22.0;
const ROW_LEAD_GAP: f32 = 6.0;
const ROW_TEXT_INDENT: f32 = ROW_DOT_GUTTER_W + ROW_LEAD_GAP + ROW_LEAD_GUTTER_W + ROW_LEAD_GAP;
/// Compact one-line Hub read row height (`py(5.0) * 2 + line1(22.0)`).
const ROW_ONE_LINE_H: f32 = 32.0;
/// Unified two-line Hub row height (`py(5.0) * 2 + line1(22.0) + gap(2.0) + line2(22.0)`).
const ROW_TWO_LINE_H: f32 = 56.0;
/// Below this stream content width (e.g. docked 320–440pt pane or narrow window), shed secondary
/// metadata like repo names when crowded, collapse PR pills to a single worst-first pill, and
/// replace Line 2's CTA with the hover action dock when hovered/focused.
const ROW_NARROW_W: f32 = 540.0;
/// Below this stream content width (e.g. docked divider dragged to `HUB_DOCK_MIN_W = 320pt`),
/// tighten hover action labels to compact/icon-only controls so the dock stays inside the card.
const ROW_VERY_NARROW_W: f32 = 340.0;
/// Below this stream content width, custom event rows trim secondary hover buttons so the dock
/// fits inside a docked pane without overflowing.
const CUSTOM_DOCK_COMPACT_W: f32 = 520.0;
/// From this stage width on, a sheet sits beside the stream instead of over it when the left
/// sidebar is hidden (or in the detached HUD popout).
const DOCKED_FROM_W: f32 = 1040.0;
/// When the left sidebar is open, require enough stage width to keep both the docked stream and a
/// Thread Details-capable sheet side by side instead of squeezing three narrow columns.
const DOCKED_WITH_SIDEBAR_FROM_W: f32 = 1240.0;

fn is_master_sheet_docked(stage_w: f32, sidebar_open: bool) -> bool {
    let threshold = if sidebar_open {
        DOCKED_WITH_SIDEBAR_FROM_W
    } else {
        DOCKED_FROM_W
    };
    stage_w >= threshold
}
/// News about a pull request on the row of its thread.
const FOLD_LINE_H: f32 = 22.0;

#[derive(Clone)]
enum MasterVirtualRow {
    RecapBanner {
        headline: String,
    },
    StarterEmpty,
    HiddenReadNotice {
        count: usize,
    },
    MasterTurn {
        span: HqTurnSpan,
        folded: bool,
    },
    BandHeader {
        band_id: String,
        label: &'static str,
        receipts: Vec<HqReceiptItem>,
    },
    ReceiptDrawer {
        band_id: String,
        receipts: Vec<HqReceiptItem>,
    },
    RepoSubheader {
        band_id: String,
        repo: String,
        count: usize,
    },
    BatchGroup {
        key: String,
        band_id: String,
        env_id: String,
        group_id: String,
        group_name: String,
        member_ids: Vec<String>,
        happened_ms: i64,
    },
    ThreadRow {
        row: HqThreadRow,
        hide_repo: bool,
        is_last_in_group: bool,
        /// Its older folded events are shown.
        is_open: bool,
        /// Render as a single compact line (plain read rows when 1-line read mode is enabled).
        compact: bool,
    },
    CustomEventRow {
        row: HqCustomEventRow,
        hide_repo: bool,
        is_last_in_group: bool,
        /// Render as a single compact line (plain read custom events when 1-line read mode is enabled).
        compact: bool,
    },
}

/// Formats sorted PR numbers compactly (e.g. `#249–#253` for 3+ consecutive PRs, or
/// `#249, #251, #255 +2 more` otherwise).
fn format_pr_numbers(nums: &[u64]) -> String {
    let mut sorted: Vec<u64> = nums.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    match sorted.as_slice() {
        [] => String::new(),
        [only] => format!("#{only}"),
        [a, b] => format!("#{a}, #{b}"),
        many => {
            let is_consecutive = many.windows(2).all(|w| w[1] == w[0] + 1);
            if is_consecutive {
                format!("#{}–#{}", many[0], many[many.len() - 1])
            } else if many.len() <= 3 {
                many.iter()
                    .map(|n| format!("#{n}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            } else {
                let head = many[..3]
                    .iter()
                    .map(|n| format!("#{n}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{head} +{} more", many.len() - 3)
            }
        }
    }
}

impl MasterVirtualRow {
    fn key(&self) -> String {
        match self {
            Self::RecapBanner { .. } => "master-recap-banner".to_owned(),
            Self::StarterEmpty => "master-starter-empty".to_owned(),
            Self::HiddenReadNotice { .. } => "master-hidden-read-notice".to_owned(),
            Self::MasterTurn { span, .. } => format!("master-turn/{}", span.id),
            Self::BandHeader { band_id, .. } => format!("master-band/{band_id}"),
            Self::ReceiptDrawer { band_id, .. } => format!("master-receipt-drawer/{band_id}"),
            Self::RepoSubheader { band_id, repo, .. } => format!("master-repo/{band_id}/{repo}"),
            Self::BatchGroup { key, .. } => format!("master-batch/{key}"),
            Self::ThreadRow { row, .. } => format!("master-row/{}/{}", row.env_id, row.thread_id),
            Self::CustomEventRow { row, .. } => format!("master-custom-row/{}", row.id),
        }
    }
}

fn time_section_label(happened_ms: i64, now_sec: i64) -> &'static str {
    let diff = (now_sec - happened_ms / 1000).max(0);
    if diff < 3600 {
        "JUST NOW"
    } else if diff < 86_400 {
        "TODAY"
    } else {
        "EARLIER"
    }
}

/// Extracts a concise live activity description for a currently running thread (preferring
/// current-turn tool calls, commands, file edits, streaming prose, or background task status over
/// the generic `"Working…"` fallback).
fn hq_running_step(s: &AppState, env_id: &str, thread_id: &str, thr: Option<&ThreadShell>) -> String {
    let slice = s.timeline_slice_in_env(env_id, thread_id);
    if let Some(step) = extract_running_step_from_items(slice) {
        return step;
    }
    if let Some(desc) = thr
        .into_iter()
        .flat_map(|t| t.pending_background_tasks.iter())
        .filter_map(|task| task.description.as_deref())
        .map(|d| clean_preview_excerpt(d, 120))
        .find(|d| !d.is_empty())
    {
        return desc;
    }
    if let Some(n) = thr.and_then(|t| t.running_subagent_count).filter(|&n| n > 0) {
        return if n == 1 {
            "Running 1 subagent…".to_owned()
        } else {
            format!("Running {n} subagents…")
        };
    }
    for item in slice.iter().rev() {
        if let TimelineItem::UserMessage { text: body, .. } = item {
            let ex = clean_preview_excerpt(&plain_user_message_text(body), 120);
            if !ex.is_empty() {
                return ex;
            }
        }
    }
    if let Some(ex) = thr
        .and_then(|t| t.latest_visible_message.as_deref())
        .map(|m| clean_preview_excerpt(&m.text, 120))
        .filter(|p| !p.is_empty())
    {
        return ex;
    }
    "Working…".to_owned()
}

/// Extracts a clean single-line takeaway for a consolidated `HqThreadRow`.
fn hq_row_takeaway(s: &AppState, row: &HqThreadRow, thr: Option<&ThreadShell>) -> String {
    if row.decide_reason == Some(HqDecideReason::Failed) {
        if let Some(err) = thr
            .and_then(|t| t.last_error.as_deref())
            .map(|e| clean_preview_excerpt(e, 140))
            .filter(|e| !e.is_empty())
        {
            return err;
        }
        return "The latest run failed.".to_owned();
    }
    let slice = s.timeline_slice_in_env(&row.env_id, &row.thread_id);
    let slice_stale = thr.is_some_and(|t| s.timeline_slice_is_stale_for_thread(&row.env_id, t));
    let cur_stamp = thr.map(thread_preview_stamp);
    let cached = s.master_feed.cached_takeaway(&row.env_id, &row.thread_id);
    let cached_is_fresh = cached.is_some_and(|c| cur_stamp.as_deref() == Some(c.stamp.as_str()));

    if row.is_running && !slice_stale && let Some(step) = extract_running_step_from_items(slice) {
        return step;
    }

    if row.decide_reason == Some(HqDecideReason::PlanReady) {
        if !slice_stale && let Some(ex) = extract_plan_takeaway_from_items(slice) {
            return ex;
        }
        if cached_is_fresh
            && let Some(ex) = cached.and_then(|c| c.plan.as_deref().or(c.assistant.as_deref()))
        {
            return ex.to_owned();
        }
        if let Some(ex) = thr
            .and_then(|t| t.latest_visible_message.as_deref())
            .map(|m| clean_preview_excerpt(&m.text, 140))
            .filter(|p| !p.is_empty())
        {
            return ex;
        }
        if let Some(ex) = cached.and_then(|c| c.plan.as_deref().or(c.assistant.as_deref())) {
            return ex.to_owned();
        }
        if slice_stale && let Some(ex) = extract_plan_takeaway_from_items(slice) {
            return ex;
        }
        return "Proposed plan is ready for your review.".to_owned();
    }
    if !slice_stale && let Some(ex) = extract_assistant_takeaway_from_items(slice) {
        return ex;
    }
    if cached_is_fresh && let Some(ex) = cached.and_then(|c| c.assistant.as_deref()) {
        return ex.to_owned();
    }
    if let Some(ex) = thr
        .and_then(|t| t.latest_visible_message.as_deref())
        .map(|m| clean_preview_excerpt(&m.text, 140))
        .filter(|p| !p.is_empty())
    {
        return ex;
    }
    if let Some(ex) = cached.and_then(|c| c.assistant.as_deref()) {
        return ex.to_owned();
    }
    if slice_stale && let Some(ex) = extract_assistant_takeaway_from_items(slice) {
        return ex;
    }
    if let Some(pr) = row.worst_alert_pr() {
        if let Some(ref title) = pr.title {
            return title.clone();
        }
        return match pr.state {
            HqPrState::ChecksFailed => format!("CI checks failed on PR #{}.", pr.number),
            HqPrState::Conflicting => format!("Merge conflicts on PR #{}.", pr.number),
            HqPrState::ChangesRequested => {
                format!("Reviewer requested changes on PR #{}.", pr.number)
            }
            _ => String::new(),
        };
    }
    if row.is_running {
        return hq_running_step(s, &row.env_id, &row.thread_id, thr);
    }
    String::new()
}

fn is_peeked_thread(s: &AppState, env_id: &str, thread_id: &str) -> bool {
    let Some(top) = s.master_feed.sheet_stack.last() else {
        return false;
    };
    match &top.kind {
        MasterSheetKind::Thread {
            env_id: pe,
            thread_id: pt,
            ..
        } => norm_env_id(pe) == norm_env_id(env_id) && pt == thread_id,
        MasterSheetKind::PullRequest {
            env_id: pe,
            thread_id: Some(pt),
            source_event_id: None,
            ..
        } => norm_env_id(pe) == norm_env_id(env_id) && pt == thread_id,
        _ => false,
    }
}

fn is_peeked_custom_target(
    s: &AppState,
    event_id: &str,
    row_env_id: Option<&str>,
    repo: Option<&str>,
    pr: Option<u64>,
) -> bool {
    let Some(top) = s.master_feed.sheet_stack.last() else {
        return false;
    };
    match &top.kind {
        MasterSheetKind::CustomEvent { event_id: top_id } => top_id == event_id,
        MasterSheetKind::PullRequest {
            env_id,
            thread_id,
            repository,
            number,
            source_event_id,
            ..
        } => {
            if let Some(src_id) = source_event_id {
                return src_id == event_id;
            }
            if thread_id.is_some() {
                return false;
            }
            pr == Some(*number)
                && repo
                    .map(str::trim)
                    .filter(|r| !r.is_empty())
                    .is_some_and(|r| r.eq_ignore_ascii_case(repository.trim()))
                && {
                    let resolved_env = row_env_id
                        .map(norm_env_id)
                        .unwrap_or_else(|| s.home_master_env_id());
                    norm_env_id(env_id) == resolved_env
                }
        }
        MasterSheetKind::Thread { .. } | MasterSheetKind::Recap => false,
    }
}

fn is_peeked_custom_event(s: &AppState, row: &HqCustomEventRow) -> bool {
    is_peeked_custom_target(
        s,
        &row.id,
        row.env_id.as_deref(),
        row.repo.as_deref(),
        row.pr,
    )
}

fn is_peeked_thread_row(s: &AppState, row_data: &HqThreadRow) -> bool {
    if is_peeked_thread(s, &row_data.env_id, &row_data.thread_id) {
        return true;
    }
    if let Some(MasterSheetKind::PullRequest {
        env_id,
        thread_id: None,
        repository,
        number,
        source_event_id: None,
        ..
    }) = s.master_feed.sheet_stack.last().map(|layer| &layer.kind)
        && norm_env_id(env_id) == norm_env_id(&row_data.env_id)
        && row_data
            .prs
            .iter()
            .any(|p| p.number == *number && p.repository.trim().eq_ignore_ascii_case(repository.trim()))
    {
        return true;
    }
    row_data.folded.len() > 1
        && !s
            .master_feed
            .expanded_folds
            .contains(&(row_data.env_id.clone(), row_data.thread_id.clone()))
        && row_data.folded[1..]
            .iter()
            .any(|ev| is_peeked_custom_event(s, ev))
}

fn format_age_bucket(happened_ms: i64, now_sec: i64) -> String {
    let diff = (now_sec - happened_ms / 1000).max(0);
    if diff < 60 {
        "now".to_owned()
    } else if diff < 3600 {
        format!("{}m", diff / 60)
    } else if diff < 86_400 {
        format!("{}h", diff / 3600)
    } else {
        format!("{}d", diff / 86_400)
    }
}

pub(crate) fn chip_pill(label: impl Into<String>, fg: Color, bg: Color, k: &Kit) -> El {
    row()
        .h(18.0)
        .px(6.0)
        .radius(4.5)
        .center()
        .shrink_by(0.0)
        .fill(bg)
        .child(
            text(label.into())
                .max_w(140.0)
                .font(k.ty.small_medium)
                .color(fg)
                .truncate(),
        )
}

/// Fixed-width unread indicator gutter before [`row_glyph`], keeping every row's 22×22 glyph
/// vertically aligned across Decide, Unread, and Read rows.
fn row_unread_dot(key: String, color: Option<Color>) -> El {
    row()
        .key(key)
        .size(ROW_DOT_GUTTER_W, ROW_LEAD_GUTTER_W)
        .center()
        .shrink_by(0.0)
        .children(color.map(|col| el().size(6.0, 6.0).radius(3.0).fill(col)))
}

/// The mark in front of a row. A round one is one of the user's agents, a square one is a custom
/// event from outside. It takes a tint only when the row needs the user.
pub(crate) fn row_glyph(key: String, is_agent: bool, is_small: bool, tint: Option<Color>, mark: El, k: &Kit) -> El {
    let size = if is_small { 16.0 } else { ROW_LEAD_GUTTER_W };
    let radius = if is_agent { 11.0_f32 } else { 5.0 };
    row().w(ROW_LEAD_GUTTER_W).h(ROW_LEAD_GUTTER_W).center().shrink_by(0.0).child(
        row()
            .key(key)
            .size(size, size)
            .radius(if is_small { radius * size / ROW_LEAD_GUTTER_W } else { radius })
            .center()
            .shrink_by(0.0)
            .fill(tint.map_or(k.c.layer_02, |color| color.alpha(0.16)))
            .child(mark),
    )
}

/// What stands for the source of a custom event: a known mark, or its first letter.
pub(crate) fn source_mark(source: &str, is_small: bool, color: Color, k: &Kit) -> El {
    let size = if is_small { 9.0 } else { 12.0 };
    let name = source.trim().to_ascii_lowercase();
    match name.as_str() {
        "github" | "gh" | "gitlab" => icon(&ICON_PR, size).color(color),
        "sentry" | "alerts" | "alert" | "monitor" => icon(&ICON_ALERT, size).color(color),
        _ => {
            let mut font = k.ty.small_medium;
            font.size = size;
            let initial = source_label(source).chars().next().unwrap_or('•').to_string();
            text(initial).font(font).color(color).nowrap()
        }
    }
}

/// Fixed height of the ambient Hub status ribbon (`master_header_bar`).
pub const MASTER_HEADER_H: f32 = 44.0;
/// Combined height of the full-width status ribbon plus its bottom 1px hairline.
pub const MASTER_RIBBON_TOTAL_H: f32 = MASTER_HEADER_H + 1.0;

/// Full-width top Hub status ribbon shared across Hub Feed and open Threads in the main window.
pub fn workspace_status_ribbon(s: &AppState, ribbon_w: f32, k: &Kit) -> El {
    let proj = s.project_hq_stream();
    let summary = s.hub_ribbon_summary(&proj);
    // On Hub, the inline pinned Live Ticker shows every running agent; reserve ribbon chips for
    // open Thread views where the Hub deck isn't on screen.
    let show_live_chips = ribbon_w >= 960.0 && !s.is_master_page_active();
    col()
        .key("hub-status-ribbon")
        .motion(Spring::NONE)
        .w_full()
        .shrink_by(0.0)
        .child(master_header_bar(
            s,
            show_live_chips,
            summary,
            &proj.live,
            k,
        ))
        .child(h_hairline(k).key("master-home-header-div"))
}

/// Top Ambient Live Bar shared by the consolidated Hub shell (`WorkspaceTab::Master` + Threads).
/// Always fixed at `h(MASTER_HEADER_H)` so running threads starting or finishing never shift the
/// scroll viewport below.
fn master_header_bar(
    s: &AppState,
    show_live_chips: bool,
    summary: HubRibbonSummary,
    live: &[HqLiveItem],
    k: &Kit,
) -> El {
    let c = &k.c;
    let focused_env = norm_env_id(&s.environment.environment_id);
    let home_env = s.home_master_env_id();
    let home_label = s.env_label_for(&home_env);
    let is_busy = s.is_master_busy();
    let working_count = live.len();
    let now_sec = s.adjusted_epoch_ms().div_euclid(1000);

    let mut live_envs = Vec::new();
    if s.connection.is_live() {
        live_envs.push(focused_env.clone());
    }
    for o in s.other_servers.list() {
        if o.reach == crate::app::Reach::Live {
            let id = norm_env_id(&o.id);
            if !live_envs.contains(&id) {
                live_envs.push(id);
            }
        }
    }
    // The top-right server button already shows the focused machine, so only surface the Hub home
    // pill when Hub is pinned to a different machine.
    let show_home_pill = home_env != focused_env;
    let can_switch_home = live_envs.iter().any(|id| id != &home_env);

    let spark = row()
        .key("master-home-spark")
        .role("button")
        .tab_stop(k)
        .label("Return to Hub feed")
        .size(22.0, 22.0)
        .radius(11.0)
        .center()
        .shrink_by(0.0)
        .cursor(Cursor::Pointer)
        .fill(c.bg_accent.alpha(0.16))
        .hover_fill(c.bg_accent.alpha(0.24))
        .on_press(|s: &mut AppState, tx: &mut Tx| s.open_master_home(tx))
        .child(if is_busy {
            loading_spinner(12.0, c.text_accent)
        } else {
            icon(&ICON_SPARK, 12.0).color(c.text_accent)
        });

    let home_env_pill = show_home_pill.then(|| {
        let mut pill = row()
            .key("master-home-env-pill")
            .label(format!("Hub server: {home_label}"))
            .h(20.0)
            .px(7.0)
            .radius(5.0)
            .center()
            .shrink_by(0.0)
            .fill(c.layer_02)
            .child(
                text(format!("Home: {home_label}"))
                    .font(k.ty.small_medium)
                    .color(c.text_muted)
                    .nowrap(),
            );
        if can_switch_home {
            pill = pill
                .role("button")
                .tab_stop(k)
                .cursor(Cursor::Pointer)
                .hover_fill(c.layer_03)
                .on_press(|s: &mut AppState| {
                    let mut envs = Vec::new();
                    if s.connection.is_live() {
                        envs.push(norm_env_id(&s.environment.environment_id));
                    }
                    for o in s.other_servers.list() {
                        if o.reach == crate::app::Reach::Live {
                            let id = norm_env_id(&o.id);
                            if !envs.contains(&id) {
                                envs.push(id);
                            }
                        }
                    }
                    let cur = s.home_master_env_id();
                    let next = match envs.iter().position(|e| e == &cur) {
                        Some(idx) if envs.len() > 1 => Some(envs[(idx + 1) % envs.len()].clone()),
                        Some(_) => None,
                        None => envs.first().cloned(),
                    };
                    if let Some(next) = next {
                        s.set_home_master_env(next);
                    }
                });
        }
        pill
    });

    let title = row()
        .key("master-home-title")
        .gap(6.0)
        .center_y()
        .shrink_by(0.0)
        .child(spark)
        .children(home_env_pill);

    // Ambient Working pill (toggles live working threads popover)
    let working_pill = row()
        .key("master-ambient-working")
        .role("button")
        .tab_stop(k)
        .label(format!("{working_count} working threads"))
        .h(24.0)
        .px(8.0)
        .gap(5.0)
        .radius(12.0)
        .center_y()
        .shrink_by(0.0)
        .cursor(Cursor::Pointer)
        .fill(if s.master_feed.working_popover_open {
            c.layer_03
        } else {
            c.layer_02
        })
        .border(1.0, c.border_weak)
        .hover_fill(c.layer_03)
        .on_press(|s: &mut AppState| {
            s.master_feed.working_popover_open = !s.master_feed.working_popover_open;
            s.master_feed.bump();
        })
        .child(status_dot(if working_count > 0 {
            c.text_accent
        } else {
            c.text_faint
        }))
        .child(
            text(format!("{working_count} working"))
                .font(k.ty.small_medium)
                .color(c.text_base)
                .nowrap(),
        )
        .child(
            icon(
                if s.master_feed.working_popover_open {
                    &ICON_CHEVRON_UP
                } else {
                    &ICON_CHEVRON_DOWN
                },
                10.0,
            )
            .color(c.text_faint),
        );

    // Honest Ambient Needs Decision pill: reflects runtime asks, custom Decide events, AND unread
    // thread blockers (PR conflicts/CI failures/changes, failed runs, actionable plans). Never
    // claims "All clear" while decisions or merge-ready PRs are waiting.
    let decision_count = summary.decision_count;
    let ready_count = summary.ready_count;
    let decision_fg = if summary.decision_has_danger {
        c.danger.fg
    } else {
        c.warning.fg
    };
    let needs_label = if decision_count == 1 {
        "1 needs decision".to_owned()
    } else if decision_count > 1 {
        format!("{decision_count} need decision")
    } else if ready_count > 0 {
        "No blockers".to_owned()
    } else {
        "All clear".to_owned()
    };
    let mut needs_pill = row()
        .key("master-ambient-needs")
        .h(24.0)
        .px(8.0)
        .gap(5.0)
        .radius(12.0)
        .center_y()
        .shrink_by(0.0)
        .fill(if decision_count > 0 {
            decision_fg.alpha(0.14)
        } else {
            c.layer_02
        })
        .border(
            1.0,
            if decision_count > 0 {
                decision_fg.alpha(0.35)
            } else {
                c.border_weak
            },
        )
        .child(status_dot(if decision_count > 0 {
            decision_fg
        } else {
            c.success.fg
        }))
        .child(
            text(needs_label.clone())
                .font(k.ty.small_medium)
                .color(if decision_count > 0 {
                    decision_fg
                } else {
                    c.text_muted
                })
                .nowrap(),
        );
    if decision_count > 0 {
        needs_pill = needs_pill
            .role("button")
            .tab_stop(k)
            .label(needs_label)
            .cursor(Cursor::Pointer)
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.master_feed.expand_pinned_deck();
                s.close_all_master_sheets();
                if !s.is_master_page_active() {
                    s.open_master_home(tx);
                } else {
                    s.focus_active_master_composer_in_window(tx);
                }
            });
    }

    let ready_pill = (ready_count > 0).then(|| {
        let lbl = format!("{ready_count} ready to merge");
        row()
            .key("master-ambient-ready")
            .role("button")
            .tab_stop(k)
            .label(lbl.clone())
            .h(24.0)
            .px(8.0)
            .gap(5.0)
            .radius(12.0)
            .center_y()
            .shrink_by(0.0)
            .cursor(Cursor::Pointer)
            .fill(c.success.fg.alpha(0.13))
            .border(1.0, c.success.fg.alpha(0.30))
            .hover_fill(c.success.fg.alpha(0.22))
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.master_feed.expand_pinned_deck();
                s.close_all_master_sheets();
                if !s.is_master_page_active() {
                    s.open_master_home(tx);
                } else {
                    s.focus_active_master_composer_in_window(tx);
                }
            })
            .child(status_dot(c.success.fg))
            .child(
                text(lbl)
                    .font(k.ty.small_medium)
                    .color(c.success.fg)
                    .nowrap(),
            )
    });

    let new_work_btn = icon_tooltip(
        small_button("", "+ New work", ButtonVariant::Outline)
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.enter_master_new_work_mode();
                s.focus_active_master_composer_in_window(tx);
            })
            .build(k),
        "master-header-new-work",
        "New work",
        Some("⌘N"),
        Placement::Bottom,
    );

    let mut bar = row()
        .key("master-home-header")
        .w_full()
        .h(MASTER_HEADER_H)
        .px(14.0)
        .gap(8.0)
        .center_y()
        .shrink_by(0.0)
        .fill(c.bg_deep)
        .child(title)
        .child(needs_pill)
        .children(ready_pill)
        .child(working_pill);

    let focused_env = norm_env_id(&s.environment.environment_id);
    if show_live_chips && !live.is_empty() {
        for item in live.iter().take(2) {
            let Some(thr) = s.thread_in_env(&item.env_id, &item.thread_id) else {
                continue;
            };
            let chip_title = single_line_title(&thr.title);
            let elapsed = thr
                .working_started_secs()
                .map(|start| {
                    let secs = (now_sec - start).max(0);
                    if secs < 60 {
                        "<1m".to_owned()
                    } else if secs < 3600 {
                        format!("{}m", secs / 60)
                    } else {
                        format!("{}h", secs / 3600)
                    }
                })
                .unwrap_or_else(|| "live".to_owned());
            let active_chip = is_peeked_thread(s, &item.env_id, &item.thread_id)
                || (s.on_threads_page()
                    && focused_env == item.env_id
                    && s.selected_thread.as_deref() == Some(item.thread_id.as_str()));
            let p_env = item.env_id.clone();
            let p_tid = item.thread_id.clone();
            let dot_col = if item.alert_pr.is_some() {
                c.warning.fg
            } else {
                c.text_accent
            };
            bar = bar.child(
                row()
                    .key(format!("master-live-chip/{}/{}", item.env_id, item.thread_id))
                    .role("button")
                    .tab_stop(k)
                    .label(format!("Open running thread {chip_title}"))
                    .h(22.0)
                    .px(7.0)
                    .gap(5.0)
                    .radius(11.0)
                    .center_y()
                    .max_w(156.0)
                    .cursor(Cursor::Pointer)
                    .fill(if active_chip {
                        c.bg_accent.alpha(0.18)
                    } else {
                        c.layer_02
                    })
                    .border(
                        1.0,
                        if active_chip {
                            c.bg_accent.alpha(0.45)
                        } else {
                            c.border_weak
                        },
                    )
                    .hover_fill(c.layer_03)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        if s.is_master_page_active() {
                            s.master_peek_thread(p_env.clone(), p_tid.clone());
                            s.focus_active_master_composer_in_window(tx);
                        } else {
                            s.open_thread_from_master(&p_env, &p_tid, tx);
                        }
                    })
                    .child(status_dot(dot_col))
                    .child(
                        text(chip_title)
                            .shrink()
                            .min_w(0.0)
                            .font(k.ty.small_medium)
                            .color(c.text_base)
                            .truncate(),
                    )
                    .children(item.alert_pr.map(|(num, _)| {
                        text(format!("#{num}"))
                            .font(k.ty.small.mono())
                            .color(c.warning.fg)
                            .nowrap()
                    }))
                    .child(
                        text(elapsed)
                            .font(k.ty.small.mono())
                            .color(c.text_faint)
                            .nowrap(),
                    ),
            );
        }
    }

    bar.child(el().grow(1.0)).child(new_work_btn)
}

/// Live Working threads popover rendered below the Ambient Working pill.
fn working_popover(s: &AppState, k: &Kit) -> Option<El> {
    if !s.master_feed.working_popover_open {
        return None;
    }
    let c = &k.c;
    let working = s.master_working_threads();
    let now_sec = s.adjusted_epoch_ms().div_euclid(1000);

    let mut card = col()
        .key("master-working-popover")
        .w_full()
        .px(6.0)
        .py(4.0)
        .gap(6.0)
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    text(format!("Running threads ({})", working.len()))
                        .font(k.ty.small_medium)
                        .color(c.text_muted),
                )
                .child(el().grow(1.0))
                .child(
                    row()
                        .key("master-working-popover-close")
                        .role("button")
                        .label("Close running list")
                        .size(20.0, 20.0)
                        .radius(5.0)
                        .center()
                        .cursor(Cursor::Pointer)
                        .hover_fill(c.layer_02)
                        .on_press(|s: &mut AppState| {
                            s.master_feed.working_popover_open = false;
                            s.master_feed.bump();
                        })
                        .child(icon(&ICON_CLOSE, 11.0).color(c.text_faint)),
                ),
        );

    if working.is_empty() {
        card = card.child(
            text("No threads are currently running.")
                .font(k.ty.small)
                .color(c.text_faint),
        );
    } else {
        let count = working.len();
        let mut rows_col = col().w_full().gap(6.0);
        for (env_id, env_label, thr) in working {
            let tid = thr.id.clone();
            let title = single_line_title(&thr.title);
            let title = if title.is_empty() { "Thread".to_owned() } else { title };
            let elapsed = thr
                .working_started_secs()
                .map(|start| {
                    let secs = (now_sec - start).max(0);
                    if secs < 60 {
                        format!("{secs}s")
                    } else if secs < 3600 {
                        format!("{}m {:02}s", secs / 60, secs % 60)
                    } else {
                        format!("{}h {}m", secs / 3600, (secs % 3600) / 60)
                    }
                })
                .unwrap_or_else(|| "working".to_owned());
            let open_env = env_id.clone();
            let open_tid = tid.clone();
            let stop_env = env_id.clone();
            let stop_tid = tid.clone();
            rows_col = rows_col.child(
                row()
                    .key(format!("master-working-row/{env_id}/{tid}"))
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(status_dot(c.text_accent))
                    .child(
                        text(title)
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .font(k.ty.small_medium)
                            .color(c.text_base)
                            .truncate(),
                    )
                    .child(chip_pill(env_label, c.text_muted, c.layer_02, k))
                    .child(text(elapsed).font(k.ty.small.mono()).color(c.text_faint).nowrap())
                    .child(
                        small_button(
                            format!("master-working-open/{env_id}/{tid}"),
                            "Open",
                            ButtonVariant::Ghost,
                        )
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.master_feed.working_popover_open = false;
                            s.open_thread_from_master(&open_env, &open_tid, tx);
                        })
                        .build(k),
                    )
                    .child(
                        small_button(
                            format!("master-working-stop/{env_id}/{tid}"),
                            "Stop",
                            ButtonVariant::Outline,
                        )
                        .on_press(move |s: &mut AppState| {
                            s.stop_thread_from_master(&stop_env, &stop_tid);
                        })
                        .build(k),
                    ),
            );
        }
        if count > 6 {
            rows_col = rows_col.max_h(260.0).scroll(ScrollSpec::default());
        }
        card = card.child(rows_col);
    }
    Some(card)
}

/// Anchored running-threads popover mounted in the root overlay layer so clicking `N working ⌄`
/// works identically from Hub Feed and open Threads.
pub fn mount_working_popover(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if !s.shows_hub_status_ribbon() {
        return;
    }
    let Some(card) = working_popover(s, k) else {
        return;
    };
    Popover::new("master-working-popover-shell")
        .anchor_key("master-ambient-working")
        .placement(Placement::BottomStart)
        .gutter(6.0)
        .padding(6.0)
        .width(460.0)
        .label("Running threads")
        .close_on_escape(true)
        .open(true)
        .on_close(|s: &mut AppState| {
            s.master_feed.working_popover_open = false;
            s.master_feed.bump();
        })
        .child(card)
        .build_overlay(k, layer);
}

/// Converts the unified `HqProjection` into virtualized hairline rows for `master_virtual_stream`.
/// Items promoted into the pinned Action Deck above the chronological Hub stream.
/// Every promoted thread is excluded from the lower stream so each thread still has strictly one
/// canonical row.
struct HubPinnedDeck<'a> {
    /// Custom `Decide` events (oldest first, independent of source filter).
    events: Vec<&'a HqCustomEventRow>,
    /// Unread thread blockers (`HqRowLevel::Decide`, newest first).
    decides: Vec<&'a HqThreadRow>,
    /// Merge-ready threads not already in `decides` (`has_ready_pr()`, newest first).
    ready: Vec<&'a HqThreadRow>,
    /// Pure running threads not already in `decides` or `ready` (`is_running`, newest first).
    pure_running: Vec<&'a HqThreadRow>,
    /// Total running thread count across matching rows (including running threads in `decides`/`ready`).
    total_running: usize,
    /// Normalized `(env_id, thread_id)` keys promoted into this deck (excluded from lower stream).
    promoted_threads: HashSet<(String, String)>,
}

impl HubPinnedDeck<'_> {
    fn is_empty(&self) -> bool {
        self.events.is_empty()
            && self.decides.is_empty()
            && self.ready.is_empty()
            && self.total_running == 0
    }

    fn has_action_cards(&self) -> bool {
        !self.events.is_empty() || !self.decides.is_empty() || !self.ready.is_empty()
    }
}

fn is_clearable_read_thread(row: &HqThreadRow) -> bool {
    row.level == HqRowLevel::Read
        && row.decide_reason.is_none()
        && !row.has_ready_pr()
        && !row.is_running
}

fn is_multi_member_batch(s: &AppState, row: &HqThreadRow) -> bool {
    let Some(ref gid) = row.batch_group_id else {
        return false;
    };
    s.threads_in_env(&row.env_id)
        .iter()
        .filter(|t| {
            t.deleted_at.is_none()
                && !t.is_archived()
                && !t.is_settled()
                && t.group.as_deref().is_some_and(|g| g.id == *gid)
        })
        .take(2)
        .count()
        >= 2
}

fn shows_thread_for(from: &HubFrom, row: &HqThreadRow) -> bool {
    match from {
        HubFrom::Everything | HubFrom::Agents => true,
        HubFrom::Source(source) => row
            .folded
            .iter()
            .any(|ev| ev.source.trim().eq_ignore_ascii_case(source)),
    }
}

fn shows_event_for(from: &HubFrom, ev: &HqCustomEventRow) -> bool {
    ev.level != HqRowLevel::Decide
        && match from {
            HubFrom::Everything => true,
            HubFrom::Agents => false,
            HubFrom::Source(source) => ev.source.trim().eq_ignore_ascii_case(source),
        }
}

fn collect_pinned_deck<'a>(
    s: &AppState,
    proj: &'a HqProjection,
    slots: &[NeedsYouSlot],
) -> HubPinnedDeck<'a> {
    let from = s.hub_from();
    let focused = norm_env_id(&s.environment.environment_id);
    // Threads already represented as live cards in `NeedsYouSlot` (approvals, questions, secrets,
    // Failed, PlanReady) must not render a duplicate row inside `hub-pinned-decides`.
    let slot_threads: HashSet<(String, String)> = slots
        .iter()
        .filter_map(|slot| match slot {
            NeedsYouSlot::Live(item) if item.kind != AttentionKind::Workflow => Some((
                norm_env_id(item.resolved_env_id(&focused)),
                item.thread_id.clone(),
            )),
            _ => None,
        })
        .collect();
    let events = decide_events(proj);
    let mut decides: Vec<&'a HqThreadRow> = Vec::new();
    let mut ready: Vec<&'a HqThreadRow> = Vec::new();
    let mut pure_running: Vec<&'a HqThreadRow> = Vec::new();
    let mut total_running = 0usize;
    let mut promoted_threads: HashSet<(String, String)> = HashSet::new();

    for band in &proj.bands {
        for row in &band.rows {
            if !shows_thread_for(&from, row) || is_multi_member_batch(s, row) {
                continue;
            }
            if row.is_running {
                total_running += 1;
            }
            let key = (norm_env_id(&row.env_id), row.thread_id.clone());
            if row.level == HqRowLevel::Decide && !slot_threads.contains(&key) {
                if promoted_threads.insert(key) {
                    decides.push(row);
                }
            } else if row.has_ready_pr()
                && row.decide_reason.is_none()
                && !slot_threads.contains(&key)
            {
                if promoted_threads.insert(key) {
                    ready.push(row);
                }
            } else if row.is_running
                && row.level != HqRowLevel::Decide
                && !slot_threads.contains(&key)
                && promoted_threads.insert(key)
            {
                pure_running.push(row);
            }
        }
    }

    let newest_first = |a: &&HqThreadRow, b: &&HqThreadRow| {
        b.sort_ms
            .cmp(&a.sort_ms)
            .then_with(|| a.thread_id.cmp(&b.thread_id))
    };
    decides.sort_by(newest_first);
    ready.sort_by(newest_first);
    pure_running.sort_by(newest_first);

    HubPinnedDeck {
        events,
        decides,
        ready,
        pure_running,
        total_running,
        promoted_threads,
    }
}

/// Counts clearable plain read rows across all visible Hub bands and collects their entry IDs for
/// the sticky Hub toolbar's `Clear N read` and `Hide read` controls.
fn collect_clearable_read(
    s: &AppState,
    proj: &HqProjection,
    deck: &HubPinnedDeck<'_>,
) -> (usize, Vec<String>) {
    let from = s.hub_from();
    let mut count = 0usize;
    let mut entry_ids: Vec<String> = Vec::new();
    for band in &proj.bands {
        for row in &band.rows {
            if !shows_thread_for(&from, row) || is_multi_member_batch(s, row) {
                continue;
            }
            let key = (norm_env_id(&row.env_id), row.thread_id.clone());
            if deck.promoted_threads.contains(&key) {
                continue;
            }
            if is_clearable_read_thread(row) {
                count += 1;
                entry_ids.extend(row.entry_ids.iter().cloned());
            }
        }
        for ev in &band.custom_events {
            if !shows_event_for(&from, ev) {
                continue;
            }
            if ev.level == HqRowLevel::Read {
                count += 1;
                entry_ids.push(format!("custom:{}", ev.id));
            }
        }
    }
    (count, entry_ids)
}

fn build_master_virtual_rows_from(
    s: &AppState,
    proj: &HqProjection,
    deck: &HubPinnedDeck<'_>,
    has_slots: bool,
) -> Vec<MasterVirtualRow> {
    let now_sec = s.adjusted_epoch_ms().div_euclid(1000);
    let mut rows = Vec::new();

    if let Some(notice) = s.recaps.notice.as_ref() {
        let kind_lbl = if notice.weekly { "Weekly & daily" } else { "Daily" };
        let headline = if notice.threads > 0 {
            format!(
                "Morning recap ({kind_lbl}) · {} {} since you left",
                notice.threads,
                if notice.threads == 1 { "thread" } else { "threads" }
            )
        } else {
            format!("Morning recap ({kind_lbl}) — view overnight summary")
        };
        rows.push(MasterVirtualRow::RecapBanner { headline });
    }

    let group_by_repo = s.master_feed.group_by_repo;
    let compact_read = s.hub_compact_read_rows();
    let hide_read = s.master_feed.hide_read_rows;
    let mut hidden_read_count = 0usize;

    let from = s.hub_from();
    let is_open = |row: &HqThreadRow| {
        !row.folded.is_empty()
            && s.master_feed
                .expanded_folds
                .contains(&(row.env_id.clone(), row.thread_id.clone()))
    };
    let shows_receipt = |rcpt: &HqReceiptItem| match &from {
        HubFrom::Everything => true,
        HubFrom::Agents => rcpt.custom_event.is_none(),
        HubFrom::Source(source) => rcpt
            .custom_event
            .as_ref()
            .is_some_and(|ev| ev.source.trim().eq_ignore_ascii_case(source)),
    };
    let frozen_rank: HashMap<(&str, &str), usize> = if s.master_feed.stream_hover_frozen {
        s.master_feed
            .frozen_row_order
            .iter()
            .enumerate()
            .map(|(i, (e, t))| ((e.as_str(), t.as_str()), i))
            .collect()
    } else {
        HashMap::new()
    };

    enum BandRowItem<'a> {
        Thread(&'a HqThreadRow),
        Custom(&'a HqCustomEventRow),
        /// Threads that were started together, at the place of the newest of them.
        Batch(&'a HqThreadRow, Box<MasterVirtualRow>),
    }
    impl BandRowItem<'_> {
        fn sort_ms(&self) -> i64 {
            match self {
                Self::Thread(r) | Self::Batch(r, _) => r.sort_ms,
                Self::Custom(c) => c.sort_ms,
            }
        }
        fn freeze_key(&self) -> (&str, &str) {
            match self {
                Self::Thread(r) | Self::Batch(r, _) => (r.env_id.as_str(), r.thread_id.as_str()),
                Self::Custom(c) => (CUSTOM_EVENT_ROW_ENV, c.id.as_str()),
            }
        }
    }

    // Chronological order: oldest at the top, newest at the bottom right above the composer.
    for band in &proj.bands {
        if let Some(ref span) = band.turn
            && from == HubFrom::Everything
        {
            let folded = !span.is_last && !s.master_feed.expanded_turns.contains(&span.id);
            rows.push(MasterVirtualRow::MasterTurn { span: span.clone(), folded });
        }

        let mut items: Vec<BandRowItem<'_>> = Vec::new();
        let mut seen_batches: HashSet<(&str, &str)> = HashSet::new();
        // Walk newest-first only so each parallel batch takes its newest member's timestamp;
        // `items.sort_by(...)` below places everything in chronological (oldest-to-newest) order.
        for row in band.rows.iter().rev().filter(|row| shows_thread_for(&from, row)) {
            if let Some(ref gid) = row.batch_group_id {
                let members: Vec<String> = s
                    .threads_in_env(&row.env_id)
                    .iter()
                    .filter(|t| {
                        t.deleted_at.is_none()
                            && !t.is_archived()
                            && !t.is_settled()
                            && t.group.as_deref().is_some_and(|g| g.id == *gid)
                    })
                    .map(|t| t.id.clone())
                    .collect();
                if members.len() >= 2 {
                    if seen_batches.insert((row.env_id.as_str(), gid.as_str())) {
                        let resolved_name = row
                            .batch_group_name
                            .clone()
                            .filter(|n| !n.trim().is_empty())
                            .or_else(|| {
                                members
                                    .first()
                                    .and_then(|tid| s.thread_in_env(&row.env_id, tid))
                                    .and_then(|t| t.group.as_deref())
                                    .map(|g| g.name.clone())
                                    .filter(|n| !n.trim().is_empty())
                            })
                            .unwrap_or_else(|| "Parallel batch".to_owned());
                        items.push(BandRowItem::Batch(
                            row,
                            Box::new(MasterVirtualRow::BatchGroup {
                                key: format!("{}/{}/{gid}", band.band_id, row.env_id),
                                band_id: band.band_id.clone(),
                                env_id: row.env_id.clone(),
                                group_id: gid.clone(),
                                group_name: resolved_name,
                                member_ids: members,
                                happened_ms: row.sort_ms,
                            }),
                        ));
                    }
                    continue;
                }
            }
            if deck
                .promoted_threads
                .contains(&(norm_env_id(&row.env_id), row.thread_id.clone()))
            {
                continue;
            }
            if hide_read && is_clearable_read_thread(row) {
                hidden_read_count += 1;
                continue;
            }
            items.push(BandRowItem::Thread(row));
        }
        for ev in band.custom_events.iter().filter(|ev| shows_event_for(&from, ev)) {
            if hide_read && ev.level == HqRowLevel::Read {
                hidden_read_count += 1;
                continue;
            }
            items.push(BandRowItem::Custom(ev));
        }
        items.sort_by(|a, b| {
            // While the pointer is on the stream, existing rows keep their relative order so they
            // don't reshuffle under clicks, while newly arrived work still appears immediately at
            // the bottom of the band (newest last) right above the composer.
            let rank = |item: &BandRowItem<'_>| {
                if frozen_rank.is_empty() {
                    0
                } else {
                    frozen_rank.get(&item.freeze_key()).copied().unwrap_or(usize::MAX)
                }
            };
            rank(a)
                .cmp(&rank(b))
                .then_with(|| a.sort_ms().cmp(&b.sort_ms()))
                .then_with(|| a.freeze_key().1.cmp(b.freeze_key().1))
        });

        let band_receipts: Vec<HqReceiptItem> = band
            .receipts
            .iter()
            .filter(|r| shows_receipt(r))
            .cloned()
            .collect();
        if !items.is_empty() || !band_receipts.is_empty() {
            let latest_ms = items
                .iter()
                .map(BandRowItem::sort_ms)
                .max()
                .or_else(|| band_receipts.iter().map(|r| r.happened_ms).max());
            let label = if band.after_turn && band.is_tail {
                "SINCE YOUR LAST MESSAGE"
            } else {
                latest_ms.map_or("JUST NOW", |ms| time_section_label(ms, now_sec))
            };
            rows.push(MasterVirtualRow::BandHeader {
                band_id: band.band_id.clone(),
                label,
                receipts: band_receipts.clone(),
            });
            if !band_receipts.is_empty()
                && s.master_feed.expanded_receipt_bands.contains(&band.band_id)
            {
                rows.push(MasterVirtualRow::ReceiptDrawer {
                    band_id: band.band_id.clone(),
                    receipts: band_receipts,
                });
            }
        }

        let by_repo = group_by_repo && band.distinct_repo_count >= 2;
        let mut plain_items: Vec<BandRowItem<'_>> = Vec::new();
        for item in items {
            match item {
                // A batch has a card of its own in either order, so it doesn't belong to a repo.
                BandRowItem::Batch(_, card) if by_repo => rows.push(*card),
                item => plain_items.push(item),
            }
        }

        if by_repo {
            let mut order: Vec<String> = Vec::new();
            let mut grouped: HashMap<String, Vec<BandRowItem<'_>>> = HashMap::new();
            for item in plain_items {
                let repo = match item {
                    BandRowItem::Thread(row) | BandRowItem::Batch(row, _) => s
                        .thread_in_env(&row.env_id, &row.thread_id)
                        .map(|t| s.project_title_in_env(&row.env_id, &t.project_id))
                        .filter(|p| !p.is_empty())
                        .unwrap_or_else(|| "General".to_owned()),
                    BandRowItem::Custom(ev) => ev
                        .repo
                        .as_deref()
                        .map(str::trim)
                        .filter(|r| !r.is_empty())
                        .map(str::to_owned)
                        .or_else(|| {
                            ev.env_id
                                .as_deref()
                                .zip(ev.thread_id.as_deref())
                                .and_then(|(e, t)| {
                                    s.thread_in_env(e, t)
                                        .map(|thr| s.project_title_in_env(e, &thr.project_id))
                                        .filter(|p| !p.is_empty())
                                })
                        })
                        .unwrap_or_else(|| {
                            if ev.source.is_empty() {
                                "General".to_owned()
                            } else {
                                ev.source.clone()
                            }
                        }),
                };
                if !grouped.contains_key(&repo) {
                    order.push(repo.clone());
                }
                grouped.entry(repo).or_default().push(item);
            }
            for repo in order {
                if let Some(items) = grouped.remove(&repo) {
                    rows.push(MasterVirtualRow::RepoSubheader {
                        band_id: band.band_id.clone(),
                        repo: repo.clone(),
                        count: items.len(),
                    });
                    let len = items.len();
                    for (idx, item) in items.into_iter().enumerate() {
                        let is_last = idx + 1 == len;
                        match item {
                            BandRowItem::Thread(r) => rows.push(MasterVirtualRow::ThreadRow {
                                row: r.clone(),
                                hide_repo: true,
                                is_last_in_group: is_last,
                                is_open: is_open(r),
                                compact: compact_read && is_clearable_read_thread(r),
                            }),
                            BandRowItem::Custom(c) => {
                                rows.push(MasterVirtualRow::CustomEventRow {
                                    row: c.clone(),
                                    hide_repo: true,
                                    is_last_in_group: is_last,
                                    compact: compact_read && c.level == HqRowLevel::Read,
                                })
                            }
                            BandRowItem::Batch(_, card) => rows.push(*card),
                        }
                    }
                }
            }
        } else {
            let len = plain_items.len();
            for (idx, item) in plain_items.into_iter().enumerate() {
                let is_last = idx + 1 == len;
                match item {
                    BandRowItem::Thread(r) => rows.push(MasterVirtualRow::ThreadRow {
                        row: r.clone(),
                        hide_repo: false,
                        is_last_in_group: is_last,
                        is_open: is_open(r),
                        compact: compact_read && is_clearable_read_thread(r),
                    }),
                    BandRowItem::Custom(c) => rows.push(MasterVirtualRow::CustomEventRow {
                        row: c.clone(),
                        hide_repo: false,
                        is_last_in_group: is_last,
                        compact: compact_read && c.level == HqRowLevel::Read,
                    }),
                    BandRowItem::Batch(_, card) => rows.push(*card),
                }
            }
        }
    }

    if rows.is_empty() {
        if hidden_read_count > 0 {
            rows.push(MasterVirtualRow::HiddenReadNotice {
                count: hidden_read_count,
            });
        } else if !has_slots && deck.is_empty() {
            rows.push(MasterVirtualRow::StarterEmpty);
        }
    }
    rows
}

/// Custom events that need the user, the oldest first so that a new one moves nothing.
fn decide_events(proj: &HqProjection) -> Vec<&HqCustomEventRow> {
    let mut events: Vec<&HqCustomEventRow> = proj
        .bands
        .iter()
        .flat_map(|band| &band.custom_events)
        .filter(|ev| ev.level == HqRowLevel::Decide)
        .collect();
    events.sort_by(|a, b| a.sort_ms.cmp(&b.sort_ms).then_with(|| a.id.cmp(&b.id)));
    events
}

/// Returns `(env_id, thread_id, element_key)` in the EXACT top-to-bottom visual order rendered by
/// the pinned Action Deck + `master_virtual_stream`, so `j` / `k` keyboard triage walks visible
/// rows deterministically.
pub(crate) fn visible_master_triage_targets(s: &AppState) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let proj = s.project_hq_stream();
    let slots = s.master_needs_you_slots();
    let has_slots = !slots.is_empty();
    let deck = collect_pinned_deck(s, &proj, &slots);
    let deck_open = !s.master_feed.pinned_deck_collapsed || has_slots;

    if deck_open {
        for ev in &deck.events {
            if seen.insert((CUSTOM_EVENT_ROW_ENV.to_owned(), ev.id.clone())) {
                out.push((
                    CUSTOM_EVENT_ROW_ENV.to_owned(),
                    ev.id.clone(),
                    format!("master-custom-row/{}", ev.id),
                ));
            }
        }
        for row in deck.decides.iter().chain(deck.ready.iter()) {
            if s.thread_in_env(&row.env_id, &row.thread_id).is_none() {
                continue;
            }
            let env = norm_env_id(&row.env_id);
            if seen.insert((env.clone(), row.thread_id.clone())) {
                out.push((
                    env.clone(),
                    row.thread_id.clone(),
                    format!("master-row/{env}/{}", row.thread_id),
                ));
            }
        }
    }
    if s.master_feed.live_ticker_expanded {
        for row in &deck.pure_running {
            if s.thread_in_env(&row.env_id, &row.thread_id).is_none() {
                continue;
            }
            let env = norm_env_id(&row.env_id);
            if seen.insert((env.clone(), row.thread_id.clone())) {
                out.push((
                    env.clone(),
                    row.thread_id.clone(),
                    format!("master-row/{env}/{}", row.thread_id),
                ));
            }
        }
    }
    for row in build_master_virtual_rows_from(s, &proj, &deck, has_slots) {
        match row {
            MasterVirtualRow::ThreadRow { row, .. } => {
                if s.thread_in_env(&row.env_id, &row.thread_id).is_none() {
                    continue;
                }
                let env = norm_env_id(&row.env_id);
                if seen.insert((env.clone(), row.thread_id.clone())) {
                    out.push((
                        env.clone(),
                        row.thread_id.clone(),
                        format!("master-row/{env}/{}", row.thread_id),
                    ));
                }
            }
            MasterVirtualRow::CustomEventRow { row, .. } => {
                let env = CUSTOM_EVENT_ROW_ENV.to_owned();
                if seen.insert((env.clone(), row.id.clone())) {
                    out.push((env, row.id.clone(), format!("master-custom-row/{}", row.id)));
                }
            }
            MasterVirtualRow::BatchGroup {
                band_id,
                env_id,
                member_ids,
                ..
            } => {
                let env = norm_env_id(&env_id);
                for tid in member_ids.into_iter().take(6) {
                    if s.thread_in_env(&env, &tid).is_none() {
                        continue;
                    }
                    if seen.insert((env.clone(), tid.clone())) {
                        out.push((
                            env.clone(),
                            tid.clone(),
                            format!("master-batch-member/{band_id}/{env_id}/{tid}"),
                        ));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn render_batch_card(
    s: &AppState,
    band_id: &str,
    env_id: &str,
    group_id: &str,
    group_name: &str,
    member_ids: &[String],
    happened_ms: i64,
    k: &Kit,
) -> El {
    let c = &k.c;
    let now_sec = s.adjusted_epoch_ms().div_euclid(1000);
    let age = format_age_bucket(happened_ms, now_sec);
    let env_label = s.env_label_for(env_id);
    let is_remote = norm_env_id(&s.environment.environment_id) != norm_env_id(env_id);

    // Compute settleable done count over ALL members (matching `settle_batch_done`), before
    // capping the visible member preview rows at 6.
    let mut done_count = 0usize;
    let mut first_done_tid: Option<String> = None;
    for tid in member_ids {
        if let Some(thr) = s.thread_in_env(env_id, tid)
            && AppState::is_batch_member_settleable(thr)
        {
            done_count += 1;
            if first_done_tid.is_none() {
                first_done_tid = Some(tid.clone());
            }
        }
    }

    let mut member_rows = col().w_full().gap(4.0).pt(4.0);
    for tid in member_ids.iter().take(6) {
        let Some(thr) = s.thread_in_env(env_id, tid) else {
            continue;
        };
        let busy = thr.is_working_or_waiting();
        let failed = thr.needs_attention() && !thr.is_waiting_on_user() && !busy;
        let dot_col = if failed {
            c.danger.fg
        } else if thr.is_waiting_on_user() {
            c.warning.fg
        } else if busy {
            c.text_accent
        } else {
            c.success.fg
        };
        let status_lbl = if failed {
            "Failed"
        } else if thr.is_waiting_on_user() {
            "Waiting"
        } else if busy {
            "Working…"
        } else {
            "Finished"
        };
        let title = single_line_title(&thr.title);
        let peeked = is_peeked_thread(s, env_id, tid);
        let p_env = env_id.to_owned();
        let p_tid = tid.clone();
        let ctx_env = env_id.to_owned();
        let ctx_tid = tid.clone();
        member_rows = member_rows.child(
            row()
                .key(format!("master-batch-member/{band_id}/{env_id}/{tid}"))
                .role("button")
                .a11y_selected(peeked)
                .label(format!("Peek {title}"))
                .w_full()
                .px(6.0)
                .py(4.0)
                .gap(8.0)
                .radius(5.0)
                .center_y()
                .cursor(Cursor::Pointer)
                .fill(if peeked {
                    selection_fill(k)
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(if peeked {
                    selection_fill(k)
                } else {
                    c.layer_02
                })
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.master_peek_thread(p_env.clone(), p_tid.clone());
                    s.focus_active_master_composer_in_window(tx);
                })
                .on_secondary_press(move |s: &mut AppState, p, tx| {
                    crate::ui::native_menus::open_master_thread_context_menu(
                        s,
                        ctx_env.clone(),
                        ctx_tid.clone(),
                        Vec::new(),
                        p,
                        tx,
                    );
                })
                .child(status_dot(dot_col))
                .child(
                    text(title)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small_medium)
                        .color(c.text_strong)
                        .truncate(),
                )
                .child(
                    text(status_lbl)
                        .font(k.ty.small)
                        .color(dot_col)
                        .nowrap(),
                ),
        );
    }

    let ask_env = env_id.to_owned();
    let ask_gid = group_id.to_owned();
    let settle_env = env_id.to_owned();
    let settle_gid = group_id.to_owned();
    let peek_env = env_id.to_owned();
    let peek_tid = first_done_tid.or_else(|| member_ids.first().cloned());

    let mut actions = row().w_full().gap(6.0).pt(4.0).center_y().flex_wrap().child(
        small_button(
            format!("master-batch-ask/{band_id}/{env_id}/{group_id}"),
            "Ask Hub",
            ButtonVariant::Outline,
        )
        .on_press(move |s: &mut AppState| s.ask_master_about_batch(&ask_env, &ask_gid))
        .build(k),
    );
    if let Some(ptid) = peek_tid {
        actions = actions.child(
            small_button(
                format!("master-batch-peek/{band_id}/{env_id}/{group_id}"),
                "Peek diff",
                ButtonVariant::Outline,
            )
            .on_press(move |s: &mut AppState| s.master_peek_diff(peek_env.clone(), ptid.clone()))
            .build(k),
        );
    }
    if done_count > 0 {
        actions = actions.child(
            small_button(
                format!("master-batch-settle/{band_id}/{env_id}/{group_id}"),
                format!("Settle done ({done_count})"),
                ButtonVariant::Ghost,
            )
            .on_press(move |s: &mut AppState| s.settle_batch_done(&settle_env, &settle_gid))
            .build(k),
        );
    }

    col()
        .w_full()
        .px(10.0)
        .py(10.0)
        .gap(4.0)
        .radius(k.radius.md)
        .clip_rounded(k.radius.md)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .clip_x()
                .child(status_dot(if done_count == member_ids.len() {
                    c.success.fg
                } else {
                    c.text_accent
                }))
                .child(
                    text(group_name.to_owned())
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.ui_medium)
                        .color(c.text_strong)
                        .truncate(),
                )
                .child(chip_pill(
                    format!("{done_count} of {} done", member_ids.len()),
                    c.success.fg,
                    c.success.fg.alpha(0.14),
                    k,
                ))
                .children(is_remote.then(|| {
                    chip_pill(env_label, c.text_accent, c.bg_accent.alpha(0.14), k)
                }))
                .child(el().grow(1.0))
                .child(text(age).font(k.ty.small).color(c.text_faint).nowrap()),
        )
        .child(h_hairline(k).key(format!("master-batch-div/{group_id}")))
        .child(member_rows)
        .child(actions)
}

/// Renders the persistent 30px full-width disclosure bar at the top of a collapsible older Hub
/// chat turn (`folded` or manually expanded). Keeping the exact same width, height, and key
/// (`master-turn-fold/{span.id}`) across both states prevents horizontal box-morphing during
/// expand/collapse and gives `Tx::keep_on_screen` a rock-steady anchor under the pointer.
fn render_turn_fold_bar(s: &AppState, span: &HqTurnSpan, folded: bool, k: &Kit) -> El {
    let c = &k.c;
    let slice = s.timeline_slice_in_env(&span.env_id, &span.thread_id);
    let mut user_snip = String::new();
    let mut hq_snip = String::new();
    if span.start < slice.len() {
        let end = span.end.min(slice.len());
        for item in &slice[span.start..end] {
            match item {
                TimelineItem::UserMessage { text: body, .. } if user_snip.is_empty() => {
                    let cleaned = plain_user_message_text(body);
                    user_snip = clean_preview_excerpt(&cleaned, 72);
                }
                TimelineItem::AssistantMessage { text: body, .. } if !body.trim().is_empty() => {
                    let ex = clean_preview_excerpt(body, 96);
                    if !ex.is_empty() {
                        hq_snip = ex;
                    }
                }
                _ => {}
            }
        }
    }
    if user_snip.is_empty() {
        user_snip = "Hub conversation".to_owned();
    }
    let tid = span.id.clone();
    let mut bar = row()
        .key(format!("master-turn-fold/{}", span.id))
        .instant_changes()
        .role("button")
        .tab_stop(k)
        .expanded(!folded)
        .label(if folded {
            format!("Expand Hub turn: {user_snip}")
        } else {
            format!("Collapse Hub turn: {user_snip}")
        })
        .w_full()
        .h(30.0)
        .px(10.0)
        .gap(7.0)
        .radius(k.radius.sm)
        .clip_rounded(k.radius.sm)
        .center_y()
        .cursor(Cursor::Pointer)
        .fill(if folded {
            c.layer_01.alpha(0.55)
        } else {
            c.layer_01.alpha(0.45)
        })
        .hover_fill(c.layer_02.alpha(0.85))
        .border(1.0, c.border_weak)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            tx.keep_on_screen(format!("master-turn-fold/{tid}"));
            s.master_feed.toggle_folded_turn(tid.clone());
        })
        .child(
            icon(
                if folded {
                    &ICON_CHEVRON_RIGHT
                } else {
                    &ICON_CHEVRON_DOWN
                },
                10.0,
            )
            .color(c.text_faint),
        )
        .child(text("You:").font(k.ty.small_medium).color(c.text_faint).nowrap())
        .child(
            text(user_snip)
                .shrink()
                .min_w(0.0)
                .font(k.ty.small)
                .color(c.text_base)
                .truncate(),
        );
    if !folded {
        bar = bar
            .child(el().grow(1.0))
            .child(text("Collapse").font(k.ty.small).color(c.text_faint).nowrap());
    } else if !hq_snip.is_empty() {
        bar = bar
            .child(text("Hub:").font(k.ty.small_medium).color(c.text_accent).nowrap())
            .child(
                text(hq_snip)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .font(k.ty.small)
                    .color(c.text_muted)
                    .truncate(),
            );
    } else {
        bar = bar.child(el().grow(1.0));
    }
    bar
}

/// Renders one calm hairline band header (`JUST NOW`, `TODAY`, `EARLIER`, or `SINCE YOUR LAST
/// MESSAGE`) holding the optional `Feed | By repo` toggle, the single unified receipt summary
/// drawer toggle (`4 merged · 2 settled ▾`), and scoped `Clear N read` + `Undo`.
#[allow(clippy::too_many_arguments)]
fn render_band_header(
    s: &AppState,
    band_id: &str,
    label: &'static str,
    receipts: &[HqReceiptItem],
    k: &Kit,
) -> El {
    let c = &k.c;
    let expanded = s.master_feed.expanded_receipt_bands.contains(band_id);

    let mut header = row()
        .w_full()
        .pt(10.0)
        .pb(4.0)
        .gap(8.0)
        .center_y()
        .clip_x()
        .child(
            text(label)
                .shrink()
                .min_w(0.0)
                .font(k.ty.small_medium)
                .color(c.text_faint)
                .truncate(),
        )
        .child(
            h_hairline(k)
                .key(format!("master-band-div/{band_id}"))
                .grow(1.0)
                .min_w(0.0),
        );

    if !receipts.is_empty() {
        let merged = receipts.iter().filter(|r| r.merged_pr.is_some()).count();
        let custom = receipts.iter().filter(|r| r.custom_event.is_some()).count();
        let settled = receipts.len().saturating_sub(merged + custom);
        let mut parts = Vec::new();
        if merged > 0 {
            parts.push(format!("{merged} merged"));
        }
        if settled > 0 {
            parts.push(format!("{settled} settled"));
        }
        if custom > 0 {
            parts.push(format!(
                "{custom} {}",
                if custom == 1 { "event" } else { "events" }
            ));
        }
        let summary = parts.join(" · ");
        let toggle_id = band_id.to_owned();
        header = header.child(
            row()
                .key(format!("master-receipt-toggle/{band_id}"))
                .role("button")
                .tab_stop(k)
                .expanded(expanded)
                .label(format!("Toggle receipts ({summary})"))
                .h(20.0)
                .px(6.0)
                .gap(4.0)
                .radius(5.0)
                .center_y()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .fill(if expanded { c.layer_02 } else { Color::TRANSPARENT })
                .hover_fill(c.layer_02)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    tx.keep_on_screen(format!("master-receipt-toggle/{toggle_id}"));
                    tx.instant();
                    s.master_feed.toggle_receipt_band(toggle_id.clone());
                })
                .child(icon(&ICON_CHECK, 10.0).color(c.text_faint))
                .child(
                    text(summary)
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .nowrap(),
                )
                .child(
                    icon(
                        if expanded {
                            &ICON_CHEVRON_UP
                        } else {
                            &ICON_CHEVRON_DOWN
                        },
                        9.5,
                    )
                    .color(c.text_faint),
                ),
        );
    }

    header
}

/// Renders the expanded per-band receipt drawer (merged PRs get `Open PR`, never `Undo`;
/// settled threads get `Undo`; clicking the left-hand area peeks the linked thread or falls back
/// to the PR sheet for standalone `pr:...` entries).
fn render_receipt_drawer(
    s: &AppState,
    band_id: &str,
    receipts: &[HqReceiptItem],
    k: &Kit,
) -> El {
    let c = &k.c;
    let now_sec = s.adjusted_epoch_ms().div_euclid(1000);
    let mut drawer = col()
        .w_full()
        .pl(4.0)
        .pr(10.0)
        .py(5.0)
        .gap(2.0)
        .mb(6.0)
        .radius(k.radius.sm)
        .clip_rounded(k.radius.sm)
        .fill(c.layer_01.alpha(0.5))
        .border(1.0, c.border_weak);

    for item in receipts {
        let age = format_age_bucket(item.happened_ms, now_sec);
        if let Some(ref cev) = item.custom_event {
            let mut label = if cev.source.is_empty() {
                cev.title.clone()
            } else {
                format!("{} · {}", source_label(&cev.source), cev.title)
            };
            if let Some(ref sum) = cev.summary
                && !sum.is_empty()
            {
                label.push_str(&format!(" · {sum}"));
            }
            let act_id = cev.id.clone();
            let peeked = is_peeked_custom_target(
                s,
                &cev.id,
                cev.env_id.as_deref(),
                cev.repo.as_deref(),
                cev.pr,
            );
            let mut left_hit = row()
                .key(format!("master-receipt-peek/{band_id}/{}", item.entry_id))
                .a11y_selected(peeked)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .min_h(24.0)
                .px(6.0)
                .py(3.0)
                .gap(8.0)
                .radius(5.0)
                .center_y()
                .fill(if peeked {
                    selection_fill(k)
                } else {
                    Color::TRANSPARENT
                })
                .child(row_glyph(
                    format!("master-receipt-glyph/{band_id}/{}", item.entry_id),
                    false,
                    true,
                    None,
                    source_mark(&cev.source, true, c.text_faint, k),
                    k,
                ))
                .child(
                    text(label)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small)
                        .color(if peeked { c.text_base } else { c.text_muted })
                        .truncate(),
                )
                .child(text(age).font(k.ty.small.mono()).color(c.text_faint).nowrap());
            left_hit = left_hit
                .role("button")
                .tab_stop(k)
                .label(format!("Open {}", cev.title))
                .cursor(Cursor::Pointer)
                .hover_fill(if peeked {
                    selection_fill(k)
                } else {
                    c.layer_02
                })
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.activate_custom_hub_event(&act_id, tx);
                });
            let mut line = row().w_full().gap(4.0).center_y().clip_x().child(left_hit);
            if cev.has_pr_target()
                && let (Some(repo), Some(num)) = (cev.repo.clone(), cev.pr)
            {
                let o_env = cev
                    .env_id
                    .as_deref()
                    .map(norm_env_id)
                    .unwrap_or_else(|| s.home_master_env_id());
                let o_tid = cev.thread_id.clone();
                let o_ev_id = cev.id.clone();
                line = line.child(
                    small_button(
                        format!("master-receipt-open/{band_id}/{}", item.entry_id),
                        "Open PR",
                        ButtonVariant::Ghost,
                    )
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.open_pr_from_master_event(
                            &o_env,
                            &repo,
                            num,
                            o_tid.as_deref(),
                            &o_ev_id,
                            tx,
                        );
                    })
                    .build(k),
                );
            } else if cev.url.is_some() {
                let u_id = cev.id.clone();
                line = line.child(
                    small_button(
                        format!("master-receipt-open/{band_id}/{}", item.entry_id),
                        "Open",
                        ButtonVariant::Ghost,
                    )
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.open_custom_hub_event_url(&u_id, tx);
                    })
                    .build(k),
                );
            }
            if cev.can_reopen {
                let r_id = cev.id.clone();
                line = line.child(
                    small_button(
                        format!("master-receipt-undo/{band_id}/{}", item.entry_id),
                        "Undo",
                        ButtonVariant::Ghost,
                    )
                    .on_press(move |s: &mut AppState| s.reopen_custom_hub_event(&r_id))
                    .build(k),
                );
            }
            drawer = drawer.child(line);
            continue;
        }
        let thr = s.thread_in_env(&item.env_id, &item.thread_id);
        let linked_thread = !item.thread_id.starts_with("pr:") && thr.is_some();
        let is_remote = norm_env_id(&s.environment.environment_id) != norm_env_id(&item.env_id);
        let env_label = s.env_label_for(&item.env_id);
        let title = thr
            .map(|t| single_line_title(&t.title))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| {
                item.merged_pr
                    .as_ref()
                    .map(|(repo, _)| repo.as_str())
                    .unwrap_or("Thread")
                    .to_owned()
            });
        let is_merged = item.merged_pr.is_some();
        let label = if let Some((_, num)) = item.merged_pr {
            if is_remote {
                format!("PR #{num} merged · {title} · {env_label}")
            } else {
                format!("PR #{num} merged · {title}")
            }
        } else if is_remote {
            format!("{title} settled · {env_label}")
        } else {
            format!("{title} settled")
        };

        let peeked = (linked_thread && is_peeked_thread(s, &item.env_id, &item.thread_id))
            || item.merged_pr.as_ref().is_some_and(|(repo, num)| {
                s.master_feed.sheet_stack.last().is_some_and(|layer| {
                    matches!(
                        &layer.kind,
                        MasterSheetKind::PullRequest {
                            source_event_id: None,
                            ..
                        }
                    ) && layer.matches_pr_target(&item.env_id, repo, *num)
                })
            });

        let mut left_hit = row()
            .key(format!("master-receipt-peek/{band_id}/{}", item.entry_id))
            .a11y_selected(peeked)
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .min_h(24.0)
            .px(6.0)
            .py(3.0)
            .gap(8.0)
            .radius(5.0)
            .center_y()
            .fill(if peeked {
                selection_fill(k)
            } else {
                Color::TRANSPARENT
            })
            .child(
                icon(&ICON_CHECK, 10.5).color(if is_merged {
                    c.success.fg
                } else {
                    c.text_faint
                }),
            )
            .child(
                text(label)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .font(k.ty.small)
                    .color(if peeked { c.text_base } else { c.text_muted })
                    .truncate(),
            )
            .child(text(age).font(k.ty.small.mono()).color(c.text_faint).nowrap());

        let hover_bg = if peeked {
            selection_fill(k)
        } else {
            c.layer_02
        };
        if linked_thread {
            let p_env = item.env_id.clone();
            let p_tid = item.thread_id.clone();
            left_hit = left_hit
                .role("button")
                .tab_stop(k)
                .label(format!("Peek {title}"))
                .cursor(Cursor::Pointer)
                .hover_fill(hover_bg)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.master_peek_thread(p_env.clone(), p_tid.clone());
                    s.focus_active_master_composer_in_window(tx);
                });
        } else if let Some((repo, num)) = &item.merged_pr {
            let o_env = item.env_id.clone();
            let o_repo = repo.clone();
            let o_num = *num;
            left_hit = left_hit
                .role("button")
                .tab_stop(k)
                .label(format!("Open PR #{num}"))
                .cursor(Cursor::Pointer)
                .hover_fill(hover_bg)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.open_pr_from_master(&o_env, &o_repo, o_num, None, tx);
                });
        }

        let mut line = row()
            .w_full()
            .gap(4.0)
            .center_y()
            .clip_x()
            .child(left_hit);

        if let Some((repo, num)) = &item.merged_pr {
            let o_env = item.env_id.clone();
            let o_repo = repo.clone();
            let o_num = *num;
            let o_tid = linked_thread.then(|| item.thread_id.clone());
            line = line.child(
                small_button(
                    format!("master-receipt-open/{band_id}/{}", item.entry_id),
                    "Open PR",
                    ButtonVariant::Ghost,
                )
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.open_pr_from_master(&o_env, &o_repo, o_num, o_tid.as_deref(), tx);
                })
                .build(k),
            );
        } else if thr.is_some_and(ThreadShell::is_settled) {
            let u_env = item.env_id.clone();
            let u_tid = item.thread_id.clone();
            line = line.child(
                small_button(
                    format!("master-receipt-undo/{band_id}/{}", item.entry_id),
                    "Undo",
                    ButtonVariant::Ghost,
                )
                .on_press(move |s: &mut AppState| s.unsettle_from_master(&u_env, &u_tid))
                .build(k),
            );
        }

        drawer = drawer.child(line);
    }

    drawer
}

fn render_repo_subheader(band_id: &str, repo: &str, count: usize, k: &Kit) -> El {
    let c = &k.c;
    row()
        .w_full()
        .pt(8.0)
        .pb(2.0)
        .px(4.0)
        .gap(6.0)
        .center_y()
        .clip_x()
        .child(
            text(repo.to_owned())
                .shrink()
                .min_w(0.0)
                .font(k.ty.small_medium)
                .color(c.text_muted)
                .truncate(),
        )
        .child(
            text(count.to_string())
                .font(k.ty.small.mono())
                .color(c.text_faint)
                .nowrap(),
        )
        .child(
            h_hairline(k)
                .key(format!("master-repo-div/{band_id}/{repo}"))
                .grow(1.0)
                .min_w(0.0),
        )
}

/// Renders compact worst-first inline PR fact pills for a single consolidated thread row
/// (e.g., `#263 changes`, `#261, #262, #264 ready ▾`, `#674 +5 ▾`, or `#4041`).
///
/// - Single-PR pills open that PR directly in r3's PR view.
/// - Multi-PR pills open an anchored PR picker popover listing every PR in that pill.
fn render_row_pr_facts(row_data: &HqThreadRow, thread_title: &str, compact: bool, k: &Kit) -> Vec<El> {
    let c = &k.c;
    let mut pills = Vec::new();
    let alerts: Vec<&HqPrFact> = row_data
        .prs
        .iter()
        .filter(|p| {
            matches!(
                p.state,
                HqPrState::ChecksFailed | HqPrState::Conflicting | HqPrState::ChangesRequested
            )
        })
        .collect();
    let blocked: Vec<&HqPrFact> = row_data
        .prs
        .iter()
        .filter(|p| matches!(p.state, HqPrState::Blocked | HqPrState::Behind))
        .collect();
    let ready: Vec<&HqPrFact> = row_data
        .prs
        .iter()
        .filter(|p| p.state == HqPrState::ReadyToMerge)
        .collect();
    let open: Vec<&HqPrFact> = row_data
        .prs
        .iter()
        .filter(|p| p.state == HqPrState::Open)
        .collect();

    let alert_limit = if compact { 1 } else { 2 };
    for pr in alerts.iter().take(alert_limit) {
        let (lbl, fg, bg) = match pr.state {
            HqPrState::ChecksFailed => (
                format!("#{} CI failed", pr.number),
                c.danger.fg,
                c.danger.fg.alpha(0.14),
            ),
            HqPrState::Conflicting => (
                format!("#{} conflicts", pr.number),
                c.danger.fg,
                c.danger.fg.alpha(0.14),
            ),
            _ => (
                format!("#{} changes", pr.number),
                c.warning.fg,
                c.warning.fg.alpha(0.15),
            ),
        };
        let o_env = row_data.env_id.clone();
        let o_repo = pr.repository.clone();
        let o_num = pr.number;
        let o_tid = row_data.thread_id.clone();
        pills.push(
            row()
                .key(format!(
                    "master-row-pr/{}/{}/{}",
                    row_data.env_id, row_data.thread_id, pr.number
                ))
                .role("button")
                .tab_stop(k)
                .label(format!("Open PR #{}", pr.number))
                .h(18.0)
                .px(6.0)
                .radius(4.5)
                .center()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .fill(bg)
                .border(1.0, fg.alpha(0.24))
                .hover_fill(fg.alpha(0.25))
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.open_pr_from_master(&o_env, &o_repo, o_num, Some(&o_tid), tx);
                })
                .child(text(lbl).font(k.ty.small.mono()).color(fg).nowrap()),
        );
    }

    let blocked_limit = if compact {
        usize::from(alerts.is_empty())
    } else if alerts.is_empty() {
        2
    } else {
        1
    };
    for pr in blocked.iter().take(blocked_limit) {
        let lbl = match pr.state {
            HqPrState::Blocked => format!("#{} blocked", pr.number),
            _ => format!("#{} behind", pr.number),
        };
        let fg = c.warning.fg;
        let bg = c.warning.fg.alpha(0.14);
        let o_env = row_data.env_id.clone();
        let o_repo = pr.repository.clone();
        let o_num = pr.number;
        let o_tid = row_data.thread_id.clone();
        pills.push(
            row()
                .key(format!(
                    "master-row-pr/{}/{}/{}",
                    row_data.env_id, row_data.thread_id, pr.number
                ))
                .role("button")
                .tab_stop(k)
                .label(format!("Open PR #{}", pr.number))
                .h(18.0)
                .px(6.0)
                .radius(4.5)
                .center()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .fill(bg)
                .border(1.0, fg.alpha(0.24))
                .hover_fill(fg.alpha(0.24))
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.open_pr_from_master(&o_env, &o_repo, o_num, Some(&o_tid), tx);
                })
                .child(text(lbl).font(k.ty.small.mono()).color(fg).nowrap()),
        );
    }

    if !ready.is_empty() && (!compact || (alerts.is_empty() && blocked.is_empty())) {
        let mut nums: Vec<u64> = ready.iter().map(|p| p.number).collect();
        nums.sort_unstable();
        nums.dedup();
        let is_consecutive = nums.len() >= 3 && nums.windows(2).all(|w| w[1] == w[0] + 1);
        let multi = ready.len() >= 2;
        let base_lbl = if (compact && multi) || (nums.len() > 3 && !is_consecutive) {
            format!("{} PRs ready", nums.len())
        } else {
            format!("{} ready", format_pr_numbers(&nums))
        };
        let lbl = if multi {
            format!("{base_lbl} ▾")
        } else {
            base_lbl
        };
        let pill_key = format!(
            "master-row-pr-ready/{}/{}",
            row_data.env_id, row_data.thread_id
        );
        let first = ready[0];
        let o_env = row_data.env_id.clone();
        let o_repo = first.repository.clone();
        let o_num = first.number;
        let o_tid = row_data.thread_id.clone();
        let picker_prs: Vec<HqPrFact> = ready.iter().map(|p| (*p).clone()).collect();
        let picker_anchor = pill_key.clone();
        let picker_title = thread_title.to_owned();
        pills.push(
            row()
                .key(pill_key)
                .role("button")
                .tab_stop(k)
                .label(if multi {
                    format!("Choose among {} ready pull requests", ready.len())
                } else {
                    format!("Open ready PR #{}", first.number)
                })
                .h(18.0)
                .px(6.0)
                .radius(4.5)
                .center()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .fill(c.success.fg.alpha(0.13))
                .border(1.0, c.success.fg.alpha(0.24))
                .hover_fill(c.success.fg.alpha(0.24))
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if multi {
                        s.master_feed.toggle_pr_picker(HqPrPickerState {
                            anchor_key: picker_anchor.clone(),
                            env_id: o_env.clone(),
                            thread_id: o_tid.clone(),
                            title: picker_title.clone(),
                            prs: picker_prs.clone(),
                        });
                    } else {
                        s.open_pr_from_master(&o_env, &o_repo, o_num, Some(&o_tid), tx);
                    }
                })
                .child(text(lbl).font(k.ty.small.mono()).color(c.success.fg).nowrap()),
        );
    }

    if !open.is_empty() && alerts.is_empty() && blocked.is_empty() && ready.is_empty() {
        let first = open[0];
        let multi = open.len() >= 2;
        let lbl = if multi {
            format!("#{} +{} ▾", first.number, open.len() - 1)
        } else {
            format!("#{}", first.number)
        };
        let pill_key = format!(
            "master-row-pr/{}/{}/{}",
            row_data.env_id, row_data.thread_id, first.number
        );
        let o_env = row_data.env_id.clone();
        let o_repo = first.repository.clone();
        let o_num = first.number;
        let o_tid = row_data.thread_id.clone();
        let picker_prs: Vec<HqPrFact> = open.iter().map(|p| (*p).clone()).collect();
        let picker_anchor = pill_key.clone();
        let picker_title = thread_title.to_owned();
        pills.push(
            row()
                .key(pill_key)
                .role("button")
                .tab_stop(k)
                .label(if multi {
                    format!("Choose among {} open pull requests", open.len())
                } else {
                    format!("Open PR #{}", first.number)
                })
                .h(18.0)
                .px(6.0)
                .radius(4.5)
                .center()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .fill(c.layer_02)
                .border(1.0, c.border_weak)
                .hover_fill(c.layer_03)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if multi {
                        s.master_feed.toggle_pr_picker(HqPrPickerState {
                            anchor_key: picker_anchor.clone(),
                            env_id: o_env.clone(),
                            thread_id: o_tid.clone(),
                            title: picker_title.clone(),
                            prs: picker_prs.clone(),
                        });
                    } else {
                        s.open_pr_from_master(&o_env, &o_repo, o_num, Some(&o_tid), tx);
                    }
                })
                .child(text(lbl).font(k.ty.small.mono()).color(c.text_muted).nowrap()),
        );
    }

    pills
}

/// Renders one unified two-line hairline thread row (`56px` across `Decide`, `Unread`, and
/// `Read`) with identical 13px title typography, 22×22 leading glyphs, and a dedicated second
/// preview subline aligned under the title so marking a thread read never shrinks text or shifts
/// row height.
///
/// Hover or `j`/`k` focus reveals the action dock (`Reply · Snooze · ✓ Settle · ×`) on
/// Line 2 beside the preview and any Decide CTA so Line 1 title, repo, and PR pills NEVER vanish,
/// shift, or become unclickable on hover.
#[allow(clippy::too_many_arguments)]
fn render_thread_row(
    s: &AppState,
    row_data: &HqThreadRow,
    hide_repo: bool,
    is_last_in_group: bool,
    compact: bool,
    accent_stripe: Option<Color>,
    feed_w: f32,
    k: &Kit,
) -> El {
    let c = &k.c;
    let narrow = feed_w < ROW_NARROW_W;
    let very_narrow = feed_w < ROW_VERY_NARROW_W;
    let env_id = &row_data.env_id;
    let thread_id = &row_data.thread_id;
    let thr = s.thread_in_env(env_id, thread_id);
    let now_sec = s.adjusted_epoch_ms().div_euclid(1000);
    let age = format_age_bucket(row_data.sort_ms, now_sec);
    let is_remote = norm_env_id(&s.environment.environment_id) != norm_env_id(env_id);
    let env_label = is_remote.then(|| s.env_label_for(env_id));
    let peeked = is_peeked_thread_row(s, row_data);
    let hovered = s
        .master_feed
        .hovered_row_key
        .as_ref()
        .is_some_and(|(he, ht)| he == env_id && ht == thread_id);
    let focused = s
        .master_feed
        .focused_row_key
        .as_ref()
        .is_some_and(|(fe, ft)| fe == env_id && ft == thread_id);
    let snooze_open = s
        .master_feed
        .snooze_menu_target
        .as_ref()
        .is_some_and(|(se, st)| se == env_id && st == thread_id);
    let context_open = s
        .master_feed
        .context_menu_target
        .as_ref()
        .is_some_and(|(ce, ct)| ce == env_id && ct == thread_id);
    let show_actions = hovered || focused || snooze_open;
    let replace_cta_on_hover = show_actions && narrow;
    let is_read = row_data.level == HqRowLevel::Read;
    let is_decide = row_data.level == HqRowLevel::Decide;

    let title = thr
        .map(|t| single_line_title(&t.title))
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "Thread".to_owned());
    let repo = (!hide_repo)
        .then(|| {
            thr.map(|t| s.project_title_in_env(env_id, &t.project_id))
                .filter(|p| !p.is_empty())
        })
        .flatten();

    let decide_color = match row_data.decide_reason {
        Some(
            HqDecideReason::Failed | HqDecideReason::ChecksFailed | HqDecideReason::Conflicting,
        ) => c.danger.fg,
        Some(HqDecideReason::PlanReady) => c.text_accent,
        Some(HqDecideReason::ChangesRequested) => c.warning.fg,
        None => c.text_muted,
    };

    let dot_color = if is_read {
        None
    } else if is_decide {
        Some(decide_color)
    } else {
        Some(c.text_accent)
    };

    // State-first leading glyph (keeps the exact 22x22 circle geometry while encoding status at a
    // glance instead of repeating identical provider marks on every row).
    let (mark, glyph_tint) = if row_data.is_running {
        (loading_spinner(12.0, c.text_accent), Some(c.text_accent))
    } else if is_decide {
        let icon_el = match row_data.decide_reason {
            Some(
                HqDecideReason::Failed
                | HqDecideReason::ChecksFailed
                | HqDecideReason::Conflicting,
            ) => icon(&ICON_ALERT, 12.0).color(c.danger.fg),
            Some(HqDecideReason::ChangesRequested) => icon(&ICON_PR, 12.0).color(c.warning.fg),
            _ => icon(&ICON_SPARK, 12.0).color(c.text_accent),
        };
        (icon_el, Some(decide_color))
    } else if row_data.has_ready_pr() {
        (
            icon(&ICON_CHECK_CIRCLE, 12.0).color(c.success.fg),
            Some(c.success.fg),
        )
    } else if is_read {
        (icon(&ICON_CHECK, 10.5).color(c.text_faint), None)
    } else {
        let provider = thr
            .and_then(|t| t.model_selection.instance_id.as_deref())
            .filter(|id| !id.is_empty());
        let mark_el = match provider {
            Some(provider) => provider_badge_mark(provider, 14.0, is_dark(k), k),
            None => icon(&ICON_SPARK, 12.0).color(c.text_accent),
        };
        (mark_el, Some(c.text_accent))
    };
    let lead_glyph = row_glyph(
        format!("master-row-glyph/{env_id}/{thread_id}"),
        true,
        false,
        glyph_tint,
        mark,
        k,
    );
    let lead_indicator = if is_read && !peeked && !row_data.is_running {
        lead_glyph.opacity(0.62)
    } else if is_read {
        lead_glyph.opacity(0.86)
    } else {
        lead_glyph
    };

    let row_fill = if peeked {
        selection_fill(k)
    } else if focused || snooze_open || context_open {
        c.layer_02
    } else if hovered {
        c.layer_01
    } else {
        Color::TRANSPARENT
    };

    // Second-line preview takeaway (shown on Decide, Unread, and Read rows) + Decide CTA.
    let takeaway = hq_row_takeaway(s, row_data, thr);
    let loading_preview = takeaway.is_empty()
        && s.master_feed
            .prefetch_in_flight
            .contains(&(norm_env_id(env_id), thread_id.clone()));
    let display_takeaway = if loading_preview {
        "Loading summary…".to_owned()
    } else {
        takeaway
    };
    let cta: Option<El> = if is_read || replace_cta_on_hover {
        None
    } else {
        match row_data.decide_reason {
            Some(HqDecideReason::PlanReady) if thr.is_some_and(ThreadShell::has_actionable_plan) => {
                let i_env = env_id.clone();
                let i_tid = thread_id.clone();
                Some(
                    small_button(
                        format!("master-event-impl/{env_id}/{thread_id}"),
                        "Implement plan",
                        ButtonVariant::Contrast,
                    )
                    .on_press(move |s: &mut AppState| s.implement_plan_from_master(&i_env, &i_tid))
                    .build(k),
                )
            }
            Some(
                HqDecideReason::ChecksFailed
                | HqDecideReason::Conflicting
                | HqDecideReason::ChangesRequested,
            ) => {
                row_data.worst_alert_pr().map(|pr| {
                    let o_env = env_id.clone();
                    let o_repo = pr.repository.clone();
                    let o_num = pr.number;
                    let o_tid = thread_id.clone();
                    small_button(
                        format!("master-row-cta/{env_id}/{thread_id}"),
                        format!("Open #{o_num}"),
                        ButtonVariant::Outline,
                    )
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.open_pr_from_master(&o_env, &o_repo, o_num, Some(&o_tid), tx);
                    })
                    .build(k)
                })
            }
            Some(HqDecideReason::Failed) => {
                let p_env = env_id.clone();
                let p_tid = thread_id.clone();
                Some(
                    small_button(
                        format!("master-row-cta/{env_id}/{thread_id}"),
                        "Inspect",
                        ButtonVariant::Outline,
                    )
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.master_peek_thread(p_env.clone(), p_tid.clone());
                        s.focus_active_master_composer_in_window(tx);
                    })
                    .build(k),
                )
            }
            _ => None,
        }
    };

    // Line 1 left: unread dot gutter + 22×22 glyph + 13px title (unobstructed by preview or dock).
    let line1_left = row()
        .key(format!("master-row-peek/{env_id}/{thread_id}"))
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h(22.0)
        .gap(ROW_LEAD_GAP)
        .center_y()
        .clip_x()
        .child(row_unread_dot(
            format!("master-row-dot/{env_id}/{thread_id}"),
            dot_color,
        ))
        .child(lead_indicator)
        .child(
            text(title.clone())
                .key(format!("master-row-title/{env_id}/{thread_id}"))
                .shrink()
                .min_w(0.0)
                .font(if !is_read || peeked {
                    k.ty.ui_medium
                } else {
                    k.ty.ui
                })
                .color(if peeked || !is_read {
                    c.text_strong
                } else {
                    c.text_muted
                })
                .truncate(),
        )
        .child(el().grow(1.0));

    // Line 1 right metadata (right-anchored on every row so Read <-> Unread and hover never shift
    // repo, remote badge, status pills, PR pills, or age).
    let pr_pills = render_row_pr_facts(row_data, &title, narrow, k);
    let status_chip = if row_data.is_running {
        let elapsed = if very_narrow {
            "Running".to_owned()
        } else {
            thr.and_then(ThreadShell::working_started_secs)
                .map(|start| {
                    let secs = (now_sec - start).max(0);
                    if secs < 60 {
                        "Running".to_owned()
                    } else if secs < 3600 {
                        format!("Running · {}m", secs / 60)
                    } else {
                        format!("Running · {}h", secs / 3600)
                    }
                })
                .unwrap_or_else(|| "Running".to_owned())
        };
        Some(chip_pill(
            elapsed,
            c.text_accent,
            c.bg_accent.alpha(0.14),
            k,
        ))
    } else if let Some(reason) = row_data.decide_reason {
        match reason {
            HqDecideReason::Failed => Some(chip_pill(
                "Failed",
                c.danger.fg,
                c.danger.fg.alpha(0.14),
                k,
            )),
            HqDecideReason::PlanReady => Some(chip_pill(
                "Plan ready",
                c.text_accent,
                c.bg_accent.alpha(0.14),
                k,
            )),
            HqDecideReason::ChecksFailed
            | HqDecideReason::Conflicting
            | HqDecideReason::ChangesRequested => None,
        }
    } else {
        None
    };
    let show_woke = row_data.woke_at_ms.is_some()
        && !(very_narrow && (status_chip.is_some() || !pr_pills.is_empty()));
    let crowded_for_repo = narrow
        && (status_chip.is_some() || !pr_pills.is_empty() || env_label.is_some() || show_woke);
    let repo_max_w = if very_narrow {
        72.0
    } else if narrow {
        104.0
    } else {
        140.0
    };
    let line1_hover_dock = compact && show_actions;
    let mut line1_right = row()
        .key(format!("master-row-meta/{env_id}/{thread_id}"))
        .h(22.0)
        .gap(6.0)
        .center_y()
        .shrink_by(0.0);
    if !crowded_for_repo
        && !line1_hover_dock
        && let Some(repo_name) = repo
    {
        line1_right = line1_right.child(
            text(repo_name)
                .max_w(repo_max_w)
                .font(k.ty.small)
                .color(c.text_faint)
                .truncate(),
        );
    }
    if let Some(elbl) = env_label
        && !line1_hover_dock
    {
        line1_right = line1_right.child(chip_pill(elbl, c.text_accent, c.bg_accent.alpha(0.14), k));
    }
    if let Some(chip) = status_chip {
        line1_right = line1_right.child(chip);
    }
    if show_woke && !line1_hover_dock {
        line1_right = line1_right.child(
            row()
                .key(format!("master-row-woke/{env_id}/{thread_id}"))
                .h(18.0)
                .px(6.0)
                .gap(4.0)
                .radius(4.5)
                .center_y()
                .shrink_by(0.0)
                .fill(c.info.fg.alpha(0.14))
                .child(icon(&ICON_ALARM_CLOCK, 10.0).color(c.info.fg))
                .child(
                    text("Woke")
                        .font(k.ty.small_medium)
                        .color(c.info.fg)
                        .nowrap(),
                ),
        );
    }
    if !line1_hover_dock {
        for pr_pill in pr_pills {
            line1_right = line1_right.child(pr_pill);
        }
    }

    // Hover/focus action dock: sits on Line 2 for two-line rows (never shifting Line 1), or
    // cleanly inside Line 1 right before `age` on compact 1-line read rows (zero height shift).
    let hover_dock = show_actions.then(|| {
        let dock_pill = |key: String, lbl: &'static str, a11y: &'static str, accent: bool| {
            row()
                .key(key)
                .role("button")
                .tab_stop(k)
                .label(a11y)
                .h(20.0)
                .px(6.0)
                .radius(4.5)
                .center()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .fill(if accent { c.layer_02 } else { Color::TRANSPARENT })
                .border(1.0, if accent { c.border_weak } else { Color::TRANSPARENT })
                .hover_fill(c.layer_03)
                .child(
                    text(lbl)
                        .font(k.ty.small_medium)
                        .color(if accent { c.text_base } else { c.text_muted })
                        .nowrap(),
                )
        };
        let r_env = env_id.clone();
        let r_tid = thread_id.clone();
        let s_env = env_id.clone();
        let s_tid = thread_id.clone();
        let z_env = env_id.clone();
        let z_tid = thread_id.clone();
        let can_snooze = thr.is_some_and(|t| s.can_snooze_thread_in_env(env_id, t));
        let snooze_anchor = format!("master-row-snooze/{env_id}/{thread_id}");
        let snooze_pill = can_snooze.then(|| {
            let anchor_press = snooze_anchor.clone();
            let mut btn = row()
                .key(snooze_anchor)
                .role("button")
                .tab_stop(k)
                .label(format!("Snooze {title}"))
                .h(20.0)
                .radius(4.5)
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .fill(if snooze_open {
                    c.bg_accent.alpha(0.20)
                } else {
                    Color::TRANSPARENT
                })
                .border(
                    1.0,
                    if snooze_open {
                        c.bg_accent.alpha(0.45)
                    } else {
                        Color::TRANSPARENT
                    },
                )
                .hover_fill(c.layer_03)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    crate::ui::native_menus::open_master_snooze_menu(
                        s,
                        z_env.clone(),
                        z_tid.clone(),
                        anchor_press.clone(),
                        false,
                        false,
                        tx,
                    );
                })
                .child(
                    icon(&ICON_ALARM_CLOCK, 10.5).color(if snooze_open {
                        c.text_accent
                    } else {
                        c.text_muted
                    }),
                );
            if very_narrow || compact {
                btn = btn.w(20.0).center();
            } else {
                btn = btn.px(6.0).gap(4.0).center_y().child(
                    text("Snooze")
                        .font(k.ty.small_medium)
                        .color(if snooze_open {
                            c.text_accent
                        } else {
                            c.text_muted
                        })
                        .nowrap(),
                );
            }
            btn
        });
        let settle_pill = if very_narrow || compact {
            row()
                .key(format!("master-row-settle/{env_id}/{thread_id}"))
                .role("button")
                .tab_stop(k)
                .label("Settle")
                .size(20.0, 20.0)
                .radius(4.5)
                .center()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .hover_fill(c.layer_03)
                .on_press(move |s: &mut AppState| s.settle_with_folded_events(&s_env, &s_tid))
                .child(icon(&ICON_CHECK, 10.5).color(c.text_muted))
        } else {
            dock_pill(
                format!("master-row-settle/{env_id}/{thread_id}"),
                "✓ Settle",
                "✓ Settle",
                false,
            )
            .on_press(move |s: &mut AppState| s.settle_with_folded_events(&s_env, &s_tid))
        };
        let h_ids = row_data.entry_ids.clone();
        row()
            .key(format!("master-row-dock/{env_id}/{thread_id}"))
            .h(20.0)
            .gap(if very_narrow || compact { 4.0 } else { 5.0 })
            .center_y()
            .shrink_by(0.0)
            .child(
                dock_pill(
                    format!("master-row-reply/{env_id}/{thread_id}"),
                    "Reply",
                    "Reply",
                    true,
                )
                .on_press(move |s: &mut AppState| {
                    s.enter_master_reply_mode(r_env.clone(), r_tid.clone());
                }),
            )
            .children(snooze_pill)
            .child(settle_pill)
            .child(
                row()
                    .key(format!("master-row-hide/{env_id}/{thread_id}"))
                    .role("button")
                    .tab_stop(k)
                    .label(format!("Hide {title} from Hub"))
                    .size(20.0, 20.0)
                    .radius(4.5)
                    .center()
                    .shrink_by(0.0)
                    .cursor(Cursor::Pointer)
                    .hover_fill(c.layer_03)
                    .on_press(move |s: &mut AppState| s.dismiss_master_entries(&h_ids))
                    .child(icon(&ICON_CLOSE, 9.5).color(c.text_faint)),
            )
    });

    let (line1_dock, line2_dock) = if compact {
        (hover_dock, None)
    } else {
        (None, hover_dock)
    };
    line1_right = line1_right.children(line1_dock).child(
        text(age)
            .font(k.ty.small.mono())
            .color(c.text_faint)
            .nowrap(),
    );

    let line1 = row()
        .key(format!("master-row-l1/{env_id}/{thread_id}"))
        .w_full()
        .h(22.0)
        .gap(8.0)
        .center_y()
        .clip_x()
        .child(line1_left)
        .child(line1_right);
    let preview_color = if loading_preview {
        c.text_faint
    } else if row_data.is_running && !is_decide {
        c.text_accent.alpha(0.85)
    } else if is_read {
        if peeked {
            c.text_muted.alpha(0.78)
        } else {
            c.text_faint
        }
    } else {
        c.text_muted
    };
    let line2 = (!compact).then(|| {
        row()
            .key(format!("master-row-l2/{env_id}/{thread_id}"))
            .w_full()
            .h(22.0)
            .pl(ROW_TEXT_INDENT)
            .gap(8.0)
            .center_y()
            .clip_x()
            .child(
                row()
                    .key(format!("master-row-takeaway/{env_id}/{thread_id}"))
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .h(22.0)
                    .center_y()
                    .child(
                        text(display_takeaway)
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .font(k.ty.text_xsmall)
                            .color(preview_color)
                            .truncate(),
                    ),
            )
            .children(line2_dock)
            .children(cta)
    });
    let show_folds = !compact
        || s.master_feed
            .expanded_folds
            .contains(&(row_data.env_id.clone(), row_data.thread_id.clone()))
        || row_data
            .folded
            .iter()
            .any(|ev| ev.level == HqRowLevel::Unread);
    let folds = if show_folds {
        render_folded_events(s, row_data, k)
    } else {
        None
    };

    let p_env_row = env_id.clone();
    let p_tid_row = thread_id.clone();
    let h_env = env_id.clone();
    let h_tid = thread_id.clone();
    let ctx_env = env_id.clone();
    let ctx_tid = thread_id.clone();
    let ctx_entries = row_data.entry_ids.clone();
    let inner = col()
        .key(format!("master-row-hit/{env_id}/{thread_id}"))
        .role("button")
        .a11y_selected(peeked)
        .label(format!("Peek {title}"))
        .w_full()
        .pl(6.0)
        .pr(8.0)
        .py(5.0)
        .gap(if compact { 0.0 } else { 2.0 })
        .radius(if accent_stripe.is_some() { 0.0 } else { k.radius.sm })
        .clip_rounded(if accent_stripe.is_some() { 0.0 } else { k.radius.sm })
        .cursor(Cursor::Pointer)
        .fill(row_fill)
        .hover_fill(if peeked {
            selection_fill(k)
        } else if focused || snooze_open || context_open {
            c.layer_02
        } else {
            c.layer_01
        })
        .on_hover_change(move |s: &mut AppState, over, _| {
            if over {
                s.set_master_hovered_row(Some((h_env.clone(), h_tid.clone())));
            } else if s
                .master_feed
                .hovered_row_key
                .as_ref()
                .is_some_and(|(ce, ct)| ce == &h_env && ct == &h_tid)
            {
                s.set_master_hovered_row(None);
            }
        })
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.master_peek_thread(p_env_row.clone(), p_tid_row.clone());
            s.focus_active_master_composer_in_window(tx);
        })
        .on_secondary_press(move |s: &mut AppState, p, tx| {
            crate::ui::native_menus::open_master_thread_context_menu(
                s,
                ctx_env.clone(),
                ctx_tid.clone(),
                ctx_entries.clone(),
                p,
                tx,
            );
        })
        .child(line1)
        .children(line2)
        .children(folds);

    let body = if let Some(stripe_col) = accent_stripe {
        row()
            .w_full()
            .items_stretch()
            .child(el().w(3.0).shrink_by(0.0).fill(stripe_col))
            .child(inner.grow(1.0).min_w(0.0))
    } else {
        inner
    };

    col()
        .w_full()
        .child(body)
        .children((!is_last_in_group).then(|| {
            h_hairline(k).key(format!("master-row-div/{env_id}/{thread_id}"))
        }))
}

/// How many lines `render_folded_events` puts on a row.
fn fold_line_count(folded: usize, is_open: bool) -> usize {
    match (folded, is_open) {
        (0, _) => 0,
        (n, true) => n,
        _ => 1,
    }
}

/// The news about a thread's pull requests, on its row: the newest, and the ones before it once
/// the user asks for them.
fn render_folded_events(s: &AppState, row_data: &HqThreadRow, k: &Kit) -> Option<El> {
    let c = &k.c;
    let newest = row_data.folded.first()?;
    let now_sec = s.adjusted_epoch_ms().div_euclid(1000);
    let is_open = s
        .master_feed
        .expanded_folds
        .contains(&(row_data.env_id.clone(), row_data.thread_id.clone()));
    let line = |ev: &HqCustomEventRow| {
        let id = ev.id.clone();
        let ctx_id = ev.id.clone();
        let ev_peeked = is_peeked_custom_event(s, ev);
        let is_new = ev.level == HqRowLevel::Unread;
        let color = if is_new || ev_peeked {
            c.text_base
        } else {
            c.text_faint
        };
        let mut words = ev.title.clone();
        if let Some(summary) = ev.summary.as_deref().filter(|w| !w.is_empty()) {
            words = format!("{words} · {summary}");
        }
        row()
            .key(format!("hub-folded/{}", ev.id))
            .role("button")
            .a11y_selected(ev_peeked)
            .label(format!("Open {}", ev.title))
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .h(FOLD_LINE_H)
            .gap(6.0)
            .radius(4.0)
            .center_y()
            .cursor(Cursor::Pointer)
            .fill(if ev_peeked {
                selection_fill(k)
            } else {
                Color::TRANSPARENT
            })
            .hover_fill(if ev_peeked {
                selection_fill(k)
            } else {
                c.layer_02
            })
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.master_peek_custom_event(&id);
                s.focus_active_master_composer_in_window(tx);
            })
            .on_secondary_press(move |s: &mut AppState, p, tx| {
                crate::ui::native_menus::open_master_custom_event_context_menu(
                    s,
                    ctx_id.clone(),
                    p,
                    tx,
                );
            })
            .child(row_glyph(
                format!("hub-folded-glyph/{}", ev.id),
                false,
                true,
                None,
                source_mark(&ev.source, true, color, k),
                k,
            ))
            .child(
                text(words)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .font(k.ty.small)
                    .color(color)
                    .truncate(),
            )
            .child(
                text(format_age_bucket(ev.sort_ms, now_sec))
                    .font(k.ty.small.mono())
                    .color(c.text_faint)
                    .nowrap(),
            )
    };
    let earlier = row_data.folded.len() - 1;
    let disclosure = (earlier > 0).then(|| {
        let (env, tid) = (row_data.env_id.clone(), row_data.thread_id.clone());
        row()
            .key(format!("master-row-fold/{env}/{tid}"))
            .role("button")
            .tab_stop(k)
            .expanded(is_open)
            .label(format!("{earlier} earlier"))
            .h(18.0)
            .px(5.0)
            .gap(3.0)
            .radius(4.0)
            .center_y()
            .shrink_by(0.0)
            .cursor(Cursor::Pointer)
            .hover_fill(c.layer_03)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                tx.keep_on_screen(format!("master-row-fold/{env}/{tid}"));
                s.toggle_hub_fold(&env, &tid);
            })
            .child(
                text(format!("{earlier} earlier"))
                    .font(k.ty.small_medium)
                    .color(c.text_muted)
                    .nowrap(),
            )
            .child(
                icon(if is_open { &ICON_CHEVRON_UP } else { &ICON_CHEVRON_DOWN }, 9.0)
                    .color(c.text_faint),
            )
    });
    let mut lines = col()
        .w_full()
        .pl(ROW_TEXT_INDENT)
        .child(row().w_full().gap(4.0).center_y().clip_x().child(line(newest)).children(disclosure));
    if is_open {
        lines = lines.children(
            row_data
                .folded[1..]
                .iter()
                .map(|ev| row().w_full().center_y().clip_x().child(line(ev))),
        );
    }
    Some(lines)
}

/// Renders one unified two-line hairline custom Hub event row (`56px` across `Decide`, `Unread`,
/// and `Read`), visually aligned with `render_thread_row` and showing a dedicated preview subline
/// plus Line 2 hover/focus actions.
#[allow(clippy::too_many_arguments)]
fn render_custom_event_row(
    s: &AppState,
    row_data: &HqCustomEventRow,
    hide_repo: bool,
    is_last_in_group: bool,
    compact: bool,
    feed_w: f32,
    k: &Kit,
) -> El {
    let c = &k.c;
    let narrow = feed_w < ROW_NARROW_W;
    let very_narrow = feed_w < ROW_VERY_NARROW_W;
    let ev_id = &row_data.id;
    let now_sec = s.adjusted_epoch_ms().div_euclid(1000);
    let age = format_age_bucket(row_data.sort_ms, now_sec);
    let hovered = s
        .master_feed
        .hovered_row_key
        .as_ref()
        .is_some_and(|(he, ht)| he == CUSTOM_EVENT_ROW_ENV && ht == ev_id);
    let focused = s
        .master_feed
        .focused_row_key
        .as_ref()
        .is_some_and(|(fe, ft)| fe == CUSTOM_EVENT_ROW_ENV && ft == ev_id);
    let peeked = is_peeked_custom_event(s, row_data);
    let context_open = s
        .master_feed
        .context_menu_target
        .as_ref()
        .is_some_and(|(ce, ct)| ce == CUSTOM_EVENT_ROW_ENV && ct == ev_id);
    let show_actions = hovered || focused;
    let replace_cta_on_hover = show_actions && narrow;
    let is_read = row_data.level == HqRowLevel::Read || row_data.read;
    let is_decide = row_data.level == HqRowLevel::Decide;
    let is_unread_decide = is_decide && !is_read;

    let badge_danger = row_data.badge.as_deref().is_some_and(|b| {
        let low = b.to_ascii_lowercase();
        low.contains("fail") || low.contains("error") || low.contains("conflict") || low.contains("alert")
    });
    let decide_color = if badge_danger { c.danger.fg } else { c.warning.fg };
    let dot_color = if is_read {
        None
    } else if is_decide {
        Some(decide_color)
    } else {
        Some(c.text_accent)
    };

    let lead_glyph = row_glyph(
        format!("master-custom-glyph/{ev_id}"),
        false,
        false,
        is_unread_decide.then_some(decide_color),
        source_mark(
            &row_data.source,
            false,
            if is_unread_decide { decide_color } else { c.text_muted },
            k,
        ),
        k,
    );
    let lead_indicator = if is_read && !peeked {
        lead_glyph.opacity(0.58)
    } else if is_read {
        lead_glyph.opacity(0.86)
    } else {
        lead_glyph
    };

    let row_fill = if peeked {
        selection_fill(k)
    } else if focused || context_open {
        c.layer_02
    } else if hovered {
        c.layer_01
    } else {
        Color::TRANSPARENT
    };

    let live_source_thread: Option<(String, String, String)> = row_data
        .thread_id
        .as_deref()
        .and_then(|tid| {
            let env = row_data
                .env_id
                .as_deref()
                .map(norm_env_id)
                .unwrap_or_else(|| s.home_master_env_id());
            let thr = s.thread_in_env(&env, tid)?;
            let t = single_line_title(&thr.title);
            let t = if t.is_empty() { "Thread".to_owned() } else { t };
            Some((env, tid.to_owned(), t))
        });
    let is_remote = row_data
        .env_id
        .as_deref()
        .is_some_and(|e| norm_env_id(e) != norm_env_id(&s.environment.environment_id));
    let env_label = is_remote
        .then(|| row_data.env_id.as_deref().map(|e| s.env_label_for(e)))
        .flatten();

    let repo_display = (!hide_repo)
        .then(|| row_data.repo.as_deref().map(str::trim).filter(|r| !r.is_empty()))
        .flatten()
        .map(str::to_owned);

    let detail = match (
        row_data.summary.as_deref().filter(|s| !s.is_empty()),
        live_source_thread.as_ref().map(|(_, _, t)| t.as_str()),
    ) {
        (Some(sum), Some(thr_t)) => format!("{sum} · via {thr_t}"),
        (Some(sum), None) => sum.to_owned(),
        (None, Some(thr_t)) => format!("via {thr_t}"),
        (None, None) => row_data.url.clone().unwrap_or_default(),
    };
    let cta: Option<El> = if !is_read && is_decide && !replace_cta_on_hover {
        if row_data.has_pr_target()
            && let (Some(repo), Some(num)) = (row_data.repo.clone(), row_data.pr)
        {
            let o_env = row_data
                .env_id
                .as_deref()
                .map(norm_env_id)
                .unwrap_or_else(|| s.home_master_env_id());
            let o_tid = row_data.thread_id.clone();
            let read_id = ev_id.clone();
            Some(
                small_button(
                    format!("master-custom-cta/{ev_id}"),
                    format!("Open #{num}"),
                    ButtonVariant::Outline,
                )
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.mark_custom_hub_event_read(&read_id);
                    s.open_pr_from_master_event(
                        &o_env,
                        &repo,
                        num,
                        o_tid.as_deref(),
                        &read_id,
                        tx,
                    );
                })
                .build(k),
            )
        } else if row_data.prompt.is_some() {
            let w_id = ev_id.clone();
            Some(
                small_button(
                    format!("master-custom-cta/{ev_id}"),
                    "Launch work",
                    ButtonVariant::Outline,
                )
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.launch_work_from_custom_hub_event(&w_id, tx);
                })
                .build(k),
            )
        } else if row_data.url.is_some() {
            let u_id = ev_id.clone();
            Some(
                small_button(
                    format!("master-custom-cta/{ev_id}"),
                    "Open",
                    ButtonVariant::Outline,
                )
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.open_custom_hub_event_url(&u_id, tx);
                })
                .build(k),
            )
        } else if let Some((t_env, t_tid, _)) = live_source_thread.clone() {
            let read_id = ev_id.clone();
            Some(
                small_button(
                    format!("master-custom-cta/{ev_id}"),
                    "Peek",
                    ButtonVariant::Outline,
                )
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.mark_custom_hub_event_read(&read_id);
                    s.master_peek_thread(t_env.clone(), t_tid.clone());
                    s.focus_active_master_composer_in_window(tx);
                })
                .build(k),
            )
        } else {
            None
        }
    } else {
        None
    };

    let mut line1_left = row()
        .key(format!("master-custom-peek/{ev_id}"))
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h(22.0)
        .gap(ROW_LEAD_GAP)
        .center_y()
        .clip_x()
        .child(row_unread_dot(format!("master-custom-dot/{ev_id}"), dot_color))
        .child(lead_indicator);

    if !row_data.source.is_empty() && !very_narrow {
        line1_left = line1_left.child(
            text(source_label(&row_data.source))
                .max_w(if narrow { 68.0 } else { 110.0 })
                .font(k.ty.small_medium)
                .color(if is_read && !peeked {
                    c.text_faint
                } else {
                    c.text_muted
                })
                .truncate(),
        );
    }
    line1_left = line1_left
        .child(
            text(row_data.title.clone())
                .key(format!("master-custom-title/{ev_id}"))
                .shrink()
                .min_w(0.0)
                .font(if !is_read || peeked {
                    k.ty.ui_medium
                } else {
                    k.ty.ui
                })
                .color(if peeked || !is_read {
                    c.text_strong
                } else {
                    c.text_muted
                })
                .truncate(),
        )
        .child(el().grow(1.0));

    let has_pr = row_data.has_pr_target();
    let show_badge = row_data.badge.is_some() && !(very_narrow && has_pr);
    let crowded_for_repo = narrow && (show_badge || has_pr || env_label.is_some());
    let repo_max_w = if very_narrow {
        72.0
    } else if narrow {
        104.0
    } else {
        140.0
    };
    let line1_hover_dock = compact && show_actions;
    let mut line1_right = row()
        .key(format!("master-custom-meta/{ev_id}"))
        .h(22.0)
        .gap(6.0)
        .center_y()
        .shrink_by(0.0);
    if !crowded_for_repo
        && !line1_hover_dock
        && let Some(repo_name) = repo_display
    {
        line1_right = line1_right.child(
            text(repo_name)
                .max_w(repo_max_w)
                .font(k.ty.small)
                .color(c.text_faint)
                .truncate(),
        );
    }
    if let Some(elbl) = env_label
        && !line1_hover_dock
    {
        line1_right = line1_right.child(chip_pill(elbl, c.text_accent, c.bg_accent.alpha(0.14), k));
    }
    if show_badge
        && !line1_hover_dock
        && let Some(ref badge) = row_data.badge
    {
        let (fg, bg) = if is_decide {
            (decide_color, decide_color.alpha(0.15))
        } else {
            (c.text_muted, c.layer_02)
        };
        line1_right = line1_right.child(chip_pill(badge.clone(), fg, bg, k));
    }
    if has_pr
        && !line1_hover_dock
        && let (Some(repo), Some(num)) = (row_data.repo.clone(), row_data.pr)
    {
        let o_env = row_data
            .env_id
            .as_deref()
            .map(norm_env_id)
            .unwrap_or_else(|| s.home_master_env_id());
        let o_tid = row_data.thread_id.clone();
        let read_id = ev_id.clone();
        line1_right = line1_right.child(
            row()
                .key(format!("master-custom-pr/{ev_id}"))
                .role("button")
                .tab_stop(k)
                .label(format!("Open PR #{num}"))
                .h(18.0)
                .px(6.0)
                .radius(4.5)
                .center()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .fill(c.layer_02)
                .border(1.0, c.border_weak)
                .hover_fill(c.layer_03)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.mark_custom_hub_event_read(&read_id);
                    s.open_pr_from_master_event(
                        &o_env,
                        &repo,
                        num,
                        o_tid.as_deref(),
                        &read_id,
                        tx,
                    );
                })
                .child(
                    text(format!("#{num}"))
                        .font(k.ty.small.mono())
                        .color(c.text_muted)
                        .nowrap(),
                ),
        );
    }

    let compact_custom_dock = feed_w < CUSTOM_DOCK_COMPACT_W || compact;
    let hover_dock = show_actions.then(|| {
        let dock_pill = |key: String, lbl: &'static str, a11y: &'static str, accent: bool| {
            row()
                .key(key)
                .role("button")
                .tab_stop(k)
                .label(a11y)
                .h(20.0)
                .px(6.0)
                .radius(4.5)
                .center()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .fill(if accent { c.layer_02 } else { Color::TRANSPARENT })
                .border(1.0, if accent { c.border_weak } else { Color::TRANSPARENT })
                .hover_fill(c.layer_03)
                .child(
                    text(lbl)
                        .font(k.ty.small_medium)
                        .color(if accent { c.text_base } else { c.text_muted })
                        .nowrap(),
                )
        };
        let mut dock = row()
            .key(format!("master-custom-dock/{ev_id}"))
            .h(20.0)
            .gap(if very_narrow || compact { 4.0 } else { 5.0 })
            .center_y()
            .shrink_by(0.0);

        if !compact_custom_dock {
            let i_id = ev_id.clone();
            dock = dock.child(
                dock_pill(
                    format!("master-custom-inspect/{ev_id}"),
                    "Inspect",
                    "Inspect",
                    true,
                )
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.master_peek_custom_event(&i_id);
                    s.focus_active_master_composer_in_window(tx);
                }),
            );
        }

        let has_live_thread = live_source_thread.is_some();
        if !very_narrow
            && !compact
            && let Some((t_env, t_tid, _)) = live_source_thread.clone()
        {
            let read_id = ev_id.clone();
            dock = dock.child(
                dock_pill(
                    format!("master-custom-thread/{ev_id}"),
                    "Thread",
                    "Thread",
                    true,
                )
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.mark_custom_hub_event_read(&read_id);
                    s.master_peek_thread(t_env.clone(), t_tid.clone());
                    s.focus_active_master_composer_in_window(tx);
                }),
            );
        }
        if !very_narrow
            && !compact
            && row_data.url.is_some()
            && (!compact_custom_dock || !has_live_thread)
        {
            let u_id = ev_id.clone();
            dock = dock.child(
                dock_pill(format!("master-custom-open/{ev_id}"), "Open", "Open", true).on_press(
                    move |s: &mut AppState, tx: &mut Tx| {
                        s.open_custom_hub_event_url(&u_id, tx);
                    },
                ),
            );
        }
        let w_id = ev_id.clone();
        let a_id = ev_id.clone();
        let res_id = ev_id.clone();
        let dis_id = ev_id.clone();
        let resolve_pill = if very_narrow || compact {
            row()
                .key(format!("master-custom-resolve/{ev_id}"))
                .role("button")
                .tab_stop(k)
                .label("Resolve")
                .size(20.0, 20.0)
                .radius(4.5)
                .center()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .hover_fill(c.layer_03)
                .on_press(move |s: &mut AppState| s.resolve_custom_hub_event(&res_id))
                .child(icon(&ICON_CHECK, 10.5).color(c.text_muted))
        } else {
            dock_pill(
                format!("master-custom-resolve/{ev_id}"),
                "✓ Resolve",
                "✓ Resolve",
                false,
            )
            .on_press(move |s: &mut AppState| s.resolve_custom_hub_event(&res_id))
        };
        dock.child(
            dock_pill(format!("master-custom-work/{ev_id}"), "Work", "Work", true).on_press(
                move |s: &mut AppState, tx: &mut Tx| {
                    s.launch_work_from_custom_hub_event(&w_id, tx);
                },
            ),
        )
        .child(
            dock_pill(
                format!("master-custom-ask/{ev_id}"),
                if very_narrow || compact {
                    "Ask"
                } else {
                    "Ask Hub"
                },
                "Ask Hub",
                true,
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.ask_master_about_custom_hub_event(&a_id, tx);
            }),
        )
        .child(resolve_pill)
        .child(
            row()
                .key(format!("master-custom-hide/{ev_id}"))
                .role("button")
                .tab_stop(k)
                .label(format!("Dismiss {}", row_data.title))
                .size(20.0, 20.0)
                .radius(4.5)
                .center()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .hover_fill(c.layer_03)
                .on_press(move |s: &mut AppState| s.dismiss_custom_hub_event(&dis_id))
                .child(icon(&ICON_CLOSE, 9.5).color(c.text_faint)),
        )
    });

    let (line1_dock, line2_dock) = if compact {
        (hover_dock, None)
    } else {
        (None, hover_dock)
    };
    line1_right = line1_right.children(line1_dock).child(
        text(age)
            .font(k.ty.small.mono())
            .color(c.text_faint)
            .nowrap(),
    );

    let line1 = row()
        .key(format!("master-custom-l1/{ev_id}"))
        .w_full()
        .h(22.0)
        .gap(8.0)
        .center_y()
        .clip_x()
        .child(line1_left)
        .child(line1_right);
    let detail_color = if is_read {
        if peeked {
            c.text_muted.alpha(0.78)
        } else {
            c.text_faint
        }
    } else {
        c.text_muted
    };
    let line2 = (!compact).then(|| {
        row()
            .key(format!("master-custom-l2/{ev_id}"))
            .w_full()
            .h(22.0)
            .pl(ROW_TEXT_INDENT)
            .gap(8.0)
            .center_y()
            .clip_x()
            .child(
                row()
                    .key(format!("master-custom-takeaway/{ev_id}"))
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .h(22.0)
                    .center_y()
                    .child(
                        text(detail)
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .font(k.ty.text_xsmall)
                            .color(detail_color)
                            .truncate(),
                    ),
            )
            .children(line2_dock)
            .children(cta)
    });

    let act_row = ev_id.clone();
    let h_id = ev_id.clone();
    let ctx_id = ev_id.clone();
    let inner = col()
        .key(format!("master-custom-hit/{ev_id}"))
        .role("button")
        .a11y_selected(peeked)
        .label(format!("Open {}", row_data.title))
        .w_full()
        .pl(6.0)
        .pr(8.0)
        .py(5.0)
        .gap(if compact { 0.0 } else { 2.0 })
        .radius(k.radius.sm)
        .clip_rounded(k.radius.sm)
        .cursor(Cursor::Pointer)
        .fill(row_fill)
        .hover_fill(if peeked {
            selection_fill(k)
        } else if focused || context_open {
            c.layer_02
        } else {
            c.layer_01
        })
        .on_hover_change(move |s: &mut AppState, over, _| {
            if over {
                s.set_master_hovered_row(Some((CUSTOM_EVENT_ROW_ENV.to_owned(), h_id.clone())));
            } else if s
                .master_feed
                .hovered_row_key
                .as_ref()
                .is_some_and(|(ce, ct)| ce == CUSTOM_EVENT_ROW_ENV && ct == &h_id)
            {
                s.set_master_hovered_row(None);
            }
        })
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.activate_custom_hub_event(&act_row, tx);
        })
        .on_secondary_press(move |s: &mut AppState, p, tx| {
            crate::ui::native_menus::open_master_custom_event_context_menu(
                s,
                ctx_id.clone(),
                p,
                tx,
            );
        })
        .child(line1)
        .children(line2);

    col()
        .w_full()
        .child(inner)
        .children((!is_last_in_group).then(|| {
            h_hairline(k).key(format!("master-custom-div/{ev_id}"))
        }))
}

fn render_starter_empty(k: &Kit) -> El {
    let c = &k.c;
    let prompts: [(&str, &str, bool); 3] = [
        (
            "Rank active threads by impact",
            "Rank my active threads by impact and highlight anything waiting on me.",
            true,
        ),
        (
            "Launch a work thread for a task",
            "Start a new worktree thread to ",
            false,
        ),
        (
            "Summarize what finished today",
            "Summarize what my active and recently finished threads completed today.",
            true,
        ),
    ];

    let mut box_col = col()
        .w_full()
        .px(16.0)
        .py(16.0)
        .gap(8.0)
        .radius(k.radius.lg)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(icon(&ICON_SPARK, 14.0).color(c.text_accent))
                .child(
                    text("Hub")
                        .font(k.ty.ui_medium)
                        .color(c.text_strong),
                ),
        )
        .child(
            text("Completed work, batches, and PR updates stream here at zero token cost. Drop any task here to have Hub launch and coordinate threads across servers.")
                .font(k.ty.small)
                .color(c.text_muted)
                .wrap(),
        );

    for (idx, (label, prompt, auto)) in prompts.iter().enumerate() {
        let prompt_str = (*prompt).to_owned();
        let auto = *auto;
        let chip = pressable(
            row()
                .key(format!("master-home-starter/{idx}"))
                .role("button")
                .label(*label)
                .w_full()
                .px(10.0)
                .py(8.0)
                .gap(8.0)
                .radius(k.radius.md)
                .center_y()
                .fill(c.bg_base)
                .border(1.0, c.border_weak)
                .child(icon(&ICON_SPARK, 12.0).color(c.text_accent))
                .child(
                    text(*label)
                        .font(k.ty.small_medium)
                        .color(c.text_base)
                        .truncate(),
                ),
            false,
            k,
        )
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            if auto {
                s.submit_master_prompt(&prompt_str, tx);
            } else {
                s.prefill_master_prompt(&prompt_str, false, tx);
            }
            s.apply_pending_layout_effects(tx);
        });
        box_col = box_col.child(chip);
    }
    box_col
}

fn estimate_master_virtual_row_height(row: &MasterVirtualRow) -> f32 {
    match row {
        MasterVirtualRow::RecapBanner { .. } => 44.0,
        MasterVirtualRow::StarterEmpty => 210.0,
        MasterVirtualRow::HiddenReadNotice { .. } => 40.0,
        MasterVirtualRow::MasterTurn { folded: true, .. } => 36.0,
        MasterVirtualRow::MasterTurn { folded: false, .. } => 160.0,
        MasterVirtualRow::BandHeader { .. } => 34.0,
        MasterVirtualRow::ReceiptDrawer { receipts, .. } => 18.0 + receipts.len() as f32 * 26.0,
        MasterVirtualRow::RepoSubheader { .. } => 28.0,
        MasterVirtualRow::BatchGroup { member_ids, .. } => {
            88.0 + member_ids.len().min(6) as f32 * 26.0
        }
        MasterVirtualRow::ThreadRow {
            row,
            is_last_in_group,
            is_open,
            compact,
            ..
        } => {
            let show_folds = !*compact
                || *is_open
                || row.folded.iter().any(|ev| ev.level == HqRowLevel::Unread);
            let folds = if show_folds {
                fold_line_count(row.folded.len(), *is_open)
            } else {
                0
            };
            let base = if *compact {
                ROW_ONE_LINE_H
            } else {
                ROW_TWO_LINE_H
            } + folds as f32 * FOLD_LINE_H
                + if folds == 0 { 0.0 } else { 2.0 };
            if *is_last_in_group { base } else { base + 1.0 }
        }
        MasterVirtualRow::CustomEventRow {
            is_last_in_group,
            compact,
            ..
        } => {
            let base = if *compact {
                ROW_ONE_LINE_H
            } else {
                ROW_TWO_LINE_H
            };
            if *is_last_in_group { base } else { base + 1.0 }
        }
    }
}

/// Virtualized interleaved HQ stream: 1 hairline row per thread, folded older HQ turns, and
/// folded news about pull requests. Uses `Spring::NONE` + `NO_MASK` + exact per-row estimates +
/// stable `virtual_rows_version` so live updates never spring-bounce or jump scroll position.
fn master_virtual_stream(
    s: &AppState,
    rows: Vec<MasterVirtualRow>,
    feed_w: f32,
    scroll_key: String,
    k: &Kit,
) -> El {
    let mut key_h = crate::ui::theme::FastHasher::new();
    let mut est_h = crate::ui::theme::FastHasher::new();
    for r in &rows {
        let rk = r.key();
        rk.hash(&mut key_h);
        rk.hash(&mut est_h);
        estimate_master_virtual_row_height(r).to_bits().hash(&mut est_h);
    }
    let key_ver = key_h.finish();
    let est_ver = est_h.finish();

    let rows = Rc::new(rows);
    let row_count = rows.len();
    let rows_key = Rc::clone(&rows);
    let rows_est = Rc::clone(&rows);
    let rows_build = Rc::clone(&rows);
    let k_rc = Rc::new(k.clone());
    let scroll_for_turn = scroll_key.clone();
    let global_interactive = timeline::timeline_global_interactive_hash(s);

    let list = col()
        .key(format!("master-stream/{scroll_key}"))
        .w_full()
        .max_w(STREAM_MAX_W)
        .min_w(0.0)
        .gap(0.0)
        .on_hover_change(|s: &mut AppState, over, _| s.set_master_stream_hovered(over))
        .growth(GrowthSpec {
            spring: Spring::NONE,
            edge: rune::edge::NO_MASK,
        })
        .virtual_rows_version(key_ver)
        .virtual_row_estimates_version(est_ver)
        .virtual_row_estimates(move |_st: &AppState, i| {
            rows_est
                .get(i)
                .map(estimate_master_virtual_row_height)
                .unwrap_or(ROW_TWO_LINE_H + 1.0)
        })
        .virtual_rows(
            row_count,
            ROW_TWO_LINE_H + 1.0,
            move |_st: &AppState, i| {
                rows_key
                    .get(i)
                    .map(MasterVirtualRow::key)
                    .unwrap_or_else(|| format!("master-row/{i}"))
                    .into()
            },
            move |st: &AppState, i| {
                let Some(entry) = rows_build.get(i) else {
                    return el();
                };
                let row_key = entry.key();
                let built = match entry {
                    MasterVirtualRow::RecapBanner { headline } => {
                        let c = &k_rc.c;
                        col().w_full().py(4.0).child(
                            row()
                                .w_full()
                                .px(10.0)
                                .py(7.0)
                                .gap(8.0)
                                .radius(k_rc.radius.md)
                                .clip_rounded(k_rc.radius.md)
                                .center_y()
                                .fill(c.layer_01)
                                .border(1.0, c.border_weak)
                                .child(icon(&ICON_SPARK, 12.0).color(c.text_accent))
                                .child(
                                    text(headline.clone())
                                        .grow(1.0)
                                        .shrink()
                                        .min_w(0.0)
                                        .font(k_rc.ty.small_medium)
                                        .color(c.text_base)
                                        .truncate(),
                                )
                                .child(
                                    small_button(
                                        "master-recap-view",
                                        "View →",
                                        ButtonVariant::Ghost,
                                    )
                                    .on_press(|s: &mut AppState| s.master_peek_recap())
                                    .build(&k_rc),
                                ),
                        )
                    }
                    MasterVirtualRow::StarterEmpty => {
                        col().w_full().py(4.0).child(render_starter_empty(&k_rc))
                    }
                    MasterVirtualRow::HiddenReadNotice { count } => {
                        let c = &k_rc.c;
                        let lbl = if *count == 1 {
                            "1 read thread hidden".to_owned()
                        } else {
                            format!("{count} read threads hidden")
                        };
                        col().w_full().py(6.0).child(
                            row()
                                .w_full()
                                .h(28.0)
                                .px(10.0)
                                .gap(8.0)
                                .radius(k_rc.radius.sm)
                                .center_y()
                                .fill(c.layer_01)
                                .border(1.0, c.border_weak)
                                .child(
                                    text(lbl)
                                        .grow(1.0)
                                        .shrink()
                                        .min_w(0.0)
                                        .font(k_rc.ty.small)
                                        .color(c.text_muted)
                                        .truncate(),
                                )
                                .child(
                                    small_button(
                                        "hub-hidden-read-show",
                                        "Show read",
                                        ButtonVariant::Ghost,
                                    )
                                    .on_press(|s: &mut AppState| {
                                        s.master_feed.toggle_hide_read_rows();
                                    })
                                    .build(&k_rc),
                                ),
                        )
                    }
                    MasterVirtualRow::MasterTurn { span, folded } => {
                        let can_fold = !span.is_last;
                        if can_fold {
                            let mut turn_row = col()
                                .w_full()
                                .py(3.0)
                                .fold_glide(Spring::new(0.22, 0.0))
                                .fold_feather(14.0)
                                .child_exit_opacity_motion(rune::Curve::tween(
                                    0.16,
                                    rune::Easing::EASE_OUT,
                                ))
                                .child(render_turn_fold_bar(st, span, *folded, &k_rc));
                            if !*folded {
                                let slice =
                                    st.timeline_slice_in_env(&span.env_id, &span.thread_id);
                                if span.start < slice.len() {
                                    let clamped_end = span.end.min(slice.len());
                                    let is_active = span.is_last && st.is_master_busy();
                                    let turn_el = timeline::render_master_turn_slice(
                                        st,
                                        &span.env_id,
                                        &span.thread_id,
                                        &slice[span.start..clamped_end],
                                        span.start,
                                        is_active,
                                        &scroll_for_turn,
                                        feed_w,
                                        global_interactive,
                                        &k_rc,
                                    );
                                    turn_row = turn_row.child(
                                        col()
                                            .key(format!("master-turn-body/{}", span.id))
                                            .w_full()
                                            .pt(6.0)
                                            .pb(3.0)
                                            .child(turn_el),
                                    );
                                }
                            }
                            turn_row
                        } else {
                            let slice = st.timeline_slice_in_env(&span.env_id, &span.thread_id);
                            if span.start >= slice.len() {
                                return el();
                            }
                            let clamped_end = span.end.min(slice.len());
                            let is_active = span.is_last && st.is_master_busy();
                            let turn_el = timeline::render_master_turn_slice(
                                st,
                                &span.env_id,
                                &span.thread_id,
                                &slice[span.start..clamped_end],
                                span.start,
                                is_active,
                                &scroll_for_turn,
                                feed_w,
                                global_interactive,
                                &k_rc,
                            );
                            col().w_full().py(6.0).child(turn_el)
                        }
                    }
                    MasterVirtualRow::BandHeader {
                        band_id,
                        label,
                        receipts,
                    } => render_band_header(st, band_id, label, receipts, &k_rc),
                    MasterVirtualRow::ReceiptDrawer { band_id, receipts } => {
                        render_receipt_drawer(st, band_id, receipts, &k_rc)
                    }
                    MasterVirtualRow::RepoSubheader {
                        band_id,
                        repo,
                        count,
                    } => render_repo_subheader(band_id, repo, *count, &k_rc),
                    MasterVirtualRow::BatchGroup {
                        band_id,
                        env_id,
                        group_id,
                        group_name,
                        member_ids,
                        happened_ms,
                        ..
                    } => col().w_full().py(5.0).child(render_batch_card(
                        st,
                        band_id,
                        env_id,
                        group_id,
                        group_name,
                        member_ids,
                        *happened_ms,
                        &k_rc,
                    )),
                    MasterVirtualRow::ThreadRow {
                        row: row_data,
                        hide_repo,
                        is_last_in_group,
                        compact,
                        ..
                    } => render_thread_row(
                        st,
                        row_data,
                        *hide_repo,
                        *is_last_in_group,
                        *compact,
                        None,
                        feed_w,
                        &k_rc,
                    ),
                    MasterVirtualRow::CustomEventRow {
                        row: row_data,
                        hide_repo,
                        is_last_in_group,
                        compact,
                    } => render_custom_event_row(
                        st,
                        row_data,
                        *hide_repo,
                        *is_last_in_group,
                        *compact,
                        feed_w,
                        &k_rc,
                    ),
                };
                custom::list_row("master-stream/", &row_key, built)
            },
        );

    let scroll_key_jump = scroll_key.clone();
    let scroll = scroll_pane(
        format!("master-home-scroll-area/{scroll_key}"),
        scroll_key.clone(),
        col()
            .key(&scroll_key)
            .w_full()
            .px(16.0)
            .py(10.0)
            .items_center()
            .scroll(ScrollSpec { stick_bottom: true })
            .scroll_anchor()
            .on_at_bottom_if(|s: &mut AppState, at_bottom: bool| {
                let away = !at_bottom;
                let changed = s.master.away_from_newest != away;
                s.master.away_from_newest = away;
                changed
            })
            .child(list),
        k,
    );

    let jump = s.master.away_from_newest.then(|| {
        col().pin(None, None, Some(12.0), Some(10.0)).child(icon_tooltip(
            icon_tile(
                28.0,
                14.0,
                "Scroll to the newest",
                &ICON_CHEVRON_DOWN,
                13.0,
                k.c.text_base,
                k,
            )
            .fill(k.c.layer_01)
            .border(1.0, k.c.border_base)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.master.away_from_newest = false;
                tx.scroll_to_bottom(scroll_key_jump.clone());
            }),
            "hub-scroll-newest",
            "Scroll to the newest",
            None,
            Placement::Left,
        ))
    });
    col().w_full().grow(1.0).min_h(0.0).child(scroll).children(jump)
}

/// Decides on an approval request the way it was drawn. `reviewed` is its prompt, and `revision` the
/// [`approval_revision_hash`] of all of it, so the reason, the kind, and what the choices say and
/// grant can't have changed in between either.
fn decide_as_reviewed(
    s: &mut AppState,
    env_id: &str,
    key: crate::client::RuntimeKey,
    decision: &str,
    reviewed: &str,
    revision: u64,
) {
    s.decide_inline_approval(env_id, key, decision, reviewed, revision);
}

/// Renders one full-width wrapping option button for a single-select inline question inside a
/// `Needs you` card so long option labels never clip or hide sibling choices behind horizontal scroll.
#[allow(clippy::too_many_arguments)]
fn render_inline_question_option(
    key: String,
    env_id: String,
    runtime_key: crate::client::RuntimeKey,
    question_id: String,
    opt: &crate::protocol::UserInputOption,
    can_respond: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let dark = is_dark(k);
    let rest_fill = if can_respond {
        if dark {
            c.layer_02.alpha(0.72)
        } else {
            c.layer_02.alpha(0.45)
        }
    } else if dark {
        c.layer_02.alpha(0.35)
    } else {
        c.layer_02.alpha(0.25)
    };
    let hover_fill = if dark { c.layer_03 } else { c.layer_02 };
    let border_col = if can_respond {
        c.border_base
    } else {
        c.border_weak
    };

    let mut label_col = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(opt.label.clone())
                .w_full()
                .min_w(0.0)
                .font(k.ty.small_medium)
                .color(if can_respond {
                    c.text_strong
                } else {
                    c.text_faint
                })
                .wrap_anywhere(),
        );
    if let Some(desc) = opt
        .description
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty() && !d.eq_ignore_ascii_case(opt.label.trim()))
    {
        label_col = label_col.child(
            text(desc.to_owned())
                .w_full()
                .min_w(0.0)
                .font(k.ty.small)
                .color(if can_respond {
                    c.text_muted
                } else {
                    c.text_faint
                })
                .wrap_anywhere(),
        );
    }

    let mut opt_row = row()
        .key(key)
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(6.5)
        .gap(8.0)
        .center_y()
        .radius(k.radius.sm)
        .fill(rest_fill)
        .border(1.0, border_col)
        .role("button")
        .label(opt.label.clone())
        .child(label_col)
        .child(
            icon(&ICON_CHEVRON_RIGHT, 10.5)
                .shrink_by(0.0)
                .color(if can_respond {
                    c.text_faint
                } else {
                    c.text_faint.alpha(0.5)
                })
                .a11y_hidden(),
        );

    if can_respond {
        let val = opt.value.clone().unwrap_or_else(|| opt.label.clone());
        opt_row = opt_row
            .tab_stop(k)
            .tab_always(true)
            .cursor(Cursor::Pointer)
            .hover_fill(hover_fill)
            .press_fill(c.layer_03)
            .on_press(move |s: &mut AppState| {
                s.answer_single_inline_question(
                    &env_id,
                    runtime_key.clone(),
                    question_id.clone(),
                    val.clone(),
                );
            });
    } else {
        opt_row = opt_row.aria_disabled(true);
    }

    opt_row
}

/// Renders one live inline-actionable card (`Needs you` inline section OR inside a stacked sheet).
fn render_needs_you_card(
    s: &AppState,
    item: &AttentionItem,
    is_first_approval: bool,
    in_sheet: bool,
    k: &Kit,
) -> El {
    let pfx = if in_sheet { "master-ask-sheet" } else { "master-ask" };
    let c = &k.c;
    let focused_env = norm_env_id(&s.environment.environment_id);
    let env_id = norm_env_id(item.resolved_env_id(&focused_env));
    let stable_key = item.stable_key(&focused_env);
    let (raw_source, raw_title) = s.attention_source(item);
    let source = sanitize_for_security_display(&raw_source).0;
    let title = sanitize_for_security_display(&raw_title).0;
    let is_remote = env_id != focused_env;
    let env_label = sanitize_for_security_display(&s.env_label_for(&env_id)).0;
    let runtime_key = item.runtime_key();
    let can_respond = s.can_respond_in_env(&env_id);

    let dot_col = match item.kind {
        AttentionKind::Failed => c.danger.fg,
        AttentionKind::PlanReady => c.text_accent,
        _ => c.warning.fg,
    };

    let mut header = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(status_dot(dot_col))
        .child(
            text(format!("{} · {title}", item.what))
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .font(k.ty.small_medium)
                .color(c.text_strong)
                .truncate(),
        );
    if is_remote {
        header = header.child(chip_pill(env_label, c.text_accent, c.bg_accent.alpha(0.14), k));
    } else if !source.is_empty() {
        header = header.child(chip_pill(source, c.text_muted, c.layer_02, k));
    }

    let mut card = col()
        .key(match item.kind {
            AttentionKind::Approval => format!("{pfx}-approval/{stable_key}"),
            AttentionKind::Question => format!("{pfx}-question/{stable_key}"),
            AttentionKind::PlanReady => format!("{pfx}-plan/{stable_key}"),
            _ => format!("{pfx}-item/{stable_key}"),
        })
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(10.0)
        .gap(6.0)
        .radius(k.radius.md)
        .fill(c.bg_base)
        .border(1.0, c.border_weak)
        .child(header);

    match item.kind {
        AttentionKind::Approval => {
            let req_item = s.pending_request_in_env(&env_id, &runtime_key);
            // Keep an approval that was already auto-expanded before hover open so hovering does
            // not collapse the card under the pointer and bounce the layout up and down, while
            // still preventing newly promoted or newly arriving approvals from auto-expanding.
            let allow_auto = if in_sheet || !s.master_feed.needs_you_hover_frozen {
                is_first_approval
            } else {
                s.master_feed.frozen_auto_expanded_approval.as_deref() == Some(stable_key.as_str())
            };
            let expanded = s.master_feed.is_approval_expanded(&stable_key, allow_auto);
            if let Some(full_item @ TimelineItem::ApprovalRequest(req)) = req_item {
                // Shown with hidden characters written out. The decision is about the request itself.
                let prompt = sanitize_for_security_display(&req.prompt).0;
                if approval_has_hidden_chars(req) {
                    card = card.child(
                        text(HIDDEN_CHARS_WARNING)
                            .w_full()
                            .font(k.ty.small)
                            .color(c.warning.fg)
                            .wrap(),
                    );
                }
                if expanded {
                    card = card.child(
                        col()
                            .w_full()
                            .min_w(0.0)
                            .px(8.0)
                            .py(6.0)
                            .radius(k.radius.sm)
                            .fill(c.bg_deep)
                            .border(1.0, c.border_weak)
                            .child(
                                text(prompt)
                                    .w_full()
                                    .min_w(0.0)
                                    .font(if req.request_kind == "command" {
                                        k.ty.small.mono()
                                    } else {
                                        k.ty.small
                                    })
                                    .color(c.text_base)
                                    .wrap_anywhere()
                                    .selectable(true),
                            ),
                    );
                    if let Some(reason) = req.reason.as_deref().filter(|r| !r.trim().is_empty()) {
                        card = card.child(
                            text(sanitize_for_security_display(reason).0)
                                .w_full()
                                .font(k.ty.small)
                                .color(c.text_muted)
                                .wrap_anywhere(),
                        );
                    }
                    let missing = full_item.missing_command();
                    if missing {
                        card = card.child(
                            text("The agent did not provide the command. Ask it to include the command before approving.")
                                .w_full()
                                .font(k.ty.small)
                                .color(c.warning.fg)
                                .wrap(),
                        );
                    }
                    // Include an opaque content revision hash of the entire reviewed request in
                    // every decision button key so a rerender mid-click can NEVER bind pointer-up
                    // to a replacement prompt or widened grant.
                    let review_rev = approval_revision_hash(req);

                    if item.sending {
                        card = card.child(
                            row()
                                .w_full()
                                .gap(6.0)
                                .center_y()
                                .child(loading_spinner(11.0, c.text_muted))
                                .child(text("Sending…").font(k.ty.small).color(c.text_faint)),
                        );
                    } else if let Some(ref options) = req.options {
                        // Keep provider labels and warnings together, matching `dialogs/mod.rs`.
                        let mut choices_col = col().w_full().gap(5.0);
                        for (fallback, decision) in [
                            ("Approve once", "accept"),
                            ("Allow for session", "acceptForSession"),
                            ("Always allow", "acceptAlways"),
                            ("Decline", "decline"),
                            ("Cancel", "cancel"),
                        ] {
                            if !s.can_offer_approval_in_env(&env_id, full_item, decision) {
                                continue;
                            }
                            let option = options.iter().find(|o| o.decision == decision);
                            let label = option
                                .map(|o| o.label.as_str())
                                .filter(|l| !l.trim().is_empty())
                                .unwrap_or(fallback);
                            let reviewed = req.prompt.clone();
                            let d_env = env_id.clone();
                            let d_key = runtime_key.clone();
                            let btn = Button::new(sanitize_for_security_display(label).0)
                                .control_size(ControlSize::Small)
                                .variant(if decision == "accept" {
                                    ButtonVariant::Contrast
                                } else {
                                    ButtonVariant::Outline
                                })
                                .disabled(!can_respond || (missing && decision.starts_with("accept")))
                                .on_press(move |s: &mut AppState| {
                                    decide_as_reviewed(
                                        s,
                                        &d_env,
                                        d_key.clone(),
                                        decision,
                                        &reviewed,
                                        review_rev,
                                    );
                                })
                                .build(k)
                                .key(format!(
                                    "{pfx}-decide/{stable_key}/{decision}/{review_rev:x}"
                                ));
                            let mut choice_row =
                                row().w_full().gap(6.0).center_y().flex_wrap().child(btn);
                            if let Some(warning) = option.and_then(|o| o.warning.as_deref()) {
                                choice_row = choice_row.child(
                                    text(sanitize_for_security_display(warning).0)
                                        .font(k.ty.small)
                                        .color(c.warning.fg)
                                        .grow(1.0)
                                        .shrink()
                                        .min_w(0.0)
                                        .wrap_anywhere(),
                                );
                            }
                            choices_col = choices_col.child(choice_row);
                        }
                        card = card.child(choices_col);
                    } else {
                        let mut btns = row().w_full().gap(5.0).center_y().flex_wrap();
                        for (label, decision) in [
                            ("Allow once", "accept"),
                            ("Session", "acceptForSession"),
                            ("Deny", "decline"),
                        ] {
                            if !s.can_offer_approval_in_env(&env_id, full_item, decision) {
                                continue;
                            }
                            let reviewed = req.prompt.clone();
                            let d_env = env_id.clone();
                            let d_key = runtime_key.clone();
                            btns = btns.child(
                                Button::new(label)
                                    .control_size(ControlSize::Small)
                                    .variant(if decision == "accept" {
                                        ButtonVariant::Contrast
                                    } else {
                                        ButtonVariant::Outline
                                    })
                                    .disabled(!can_respond || (missing && decision.starts_with("accept")))
                                    .on_press(move |s: &mut AppState| {
                                        decide_as_reviewed(
                                            s,
                                            &d_env,
                                            d_key.clone(),
                                            decision,
                                            &reviewed,
                                            review_rev,
                                        );
                                    })
                                    .build(k)
                                    .key(format!(
                                        "{pfx}-decide/{stable_key}/{decision}/{review_rev:x}"
                                    )),
                            );
                        }
                        card = card.child(btns);
                    }
                    let toggle_key = stable_key.clone();
                    let p_env = env_id.clone();
                    let p_tid = item.thread_id.clone();
                    card = card.child(
                        row()
                            .w_full()
                            .gap(6.0)
                            .center_y()
                            .child(el().grow(1.0))
                            .children((!in_sheet).then(|| {
                                small_button(
                                    format!("{pfx}-peek/{stable_key}"),
                                    "View thread",
                                    ButtonVariant::Ghost,
                                )
                                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                    s.master_peek_thread(p_env.clone(), p_tid.clone());
                                    s.focus_active_master_composer_in_window(tx);
                                })
                                .build(k)
                            }))
                            .child(
                                small_button(
                                    format!("{pfx}-collapse/{stable_key}"),
                                    "Hide",
                                    ButtonVariant::Ghost,
                                )
                                .on_press(move |s: &mut AppState| {
                                    s.master_feed
                                        .toggle_approval_expanded(toggle_key.clone(), true);
                                })
                                .build(k),
                            ),
                    );
                } else {
                    let toggle_key = stable_key.clone();
                    let p_env = env_id.clone();
                    let p_tid = item.thread_id.clone();
                    card = card
                        .child(
                            text(single_line_title(&prompt))
                                .w_full()
                                .font(k.ty.small.mono())
                                .color(c.text_muted)
                                .truncate(),
                        )
                        .child(
                            row()
                                .w_full()
                                .gap(6.0)
                                .center_y()
                                .child(
                                    small_button(
                                        format!("{pfx}-expand/{stable_key}"),
                                        "Inspect command ▾",
                                        ButtonVariant::Contrast,
                                    )
                                    .on_press(move |s: &mut AppState| {
                                        s.master_feed
                                            .toggle_approval_expanded(toggle_key.clone(), false);
                                    })
                                    .build(k),
                                )
                                .children((!in_sheet).then(|| {
                                    small_button(
                                        format!("{pfx}-peek/{stable_key}"),
                                        "View thread",
                                        ButtonVariant::Ghost,
                                    )
                                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                        s.master_peek_thread(p_env.clone(), p_tid.clone());
                                        s.focus_active_master_composer_in_window(tx);
                                    })
                                    .build(k)
                                })),
                        );
                }
            } else {
                let jump = item.clone();
                card = card
                    .child(
                        text(sanitize_for_security_display(&item.summary).0)
                            .font(k.ty.small)
                            .color(c.text_muted)
                            .wrap_anywhere(),
                    )
                    .child(
                        small_button(
                            format!("{pfx}-open/{stable_key}"),
                            "Open thread",
                            ButtonVariant::Outline,
                        )
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.open_attention_item(&jump, tx);
                        })
                        .build(k),
                    );
            }
        }
        AttentionKind::Question => {
            let slide_open_question =
                !in_sheet && !is_remote && s.thread_by_id(&item.thread_id).is_some();
            if let Some(TimelineItem::UserInputRequest { questions, .. }) =
                s.pending_request_in_env(&env_id, &runtime_key)
                && let Some(q) = questions.first()
            {
                let inline_supported = questions.len() == 1
                    && !q.multi_select
                    && !q.options.is_empty()
                    && q.options.len() <= 4;
                card = card.child(
                    text(q.question.clone())
                        .w_full()
                        .min_w(0.0)
                        .font(k.ty.small)
                        .color(c.text_base)
                        .wrap_anywhere(),
                );
                if item.sending {
                    card = card.child(
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(loading_spinner(11.0, c.text_muted))
                            .child(text("Sending answer…").font(k.ty.small).color(c.text_faint)),
                    );
                } else if inline_supported {
                    let mut opts = col().w_full().min_w(0.0).gap(5.0);
                    for (idx, opt) in q.options.iter().enumerate() {
                        opts = opts.child(render_inline_question_option(
                            format!("{pfx}-qopt/{stable_key}/{idx}"),
                            env_id.clone(),
                            runtime_key.clone(),
                            q.id.clone(),
                            opt,
                            can_respond,
                            k,
                        ));
                    }
                    card = card.child(opts);

                    let jump = item.clone();
                    let p_env = env_id.clone();
                    let p_tid = item.thread_id.clone();
                    card = card.child(
                        row()
                            .w_full()
                            .gap(6.0)
                            .center_y()
                            .flex_wrap()
                            .children((!in_sheet).then(|| {
                                small_button(
                                    format!("{pfx}-peek/{stable_key}"),
                                    "View thread",
                                    ButtonVariant::Ghost,
                                )
                                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                    s.master_peek_thread(p_env.clone(), p_tid.clone());
                                    s.focus_active_master_composer_in_window(tx);
                                })
                                .build(k)
                            }))
                            .child(
                                small_button(
                                    format!("{pfx}-open/{stable_key}"),
                                    "Open",
                                    ButtonVariant::Ghost,
                                )
                                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                    s.open_attention_item(&jump, tx);
                                })
                                .build(k),
                            ),
                    );
                } else {
                    // Multi-question, multi-select, >4 options, or custom-text forms route to the
                    // full form inside the owning thread so hidden required questions are never skipped.
                    let jump = item.clone();
                    let p_env = env_id.clone();
                    let p_tid = item.thread_id.clone();
                    let primary_env = p_env.clone();
                    let primary_tid = p_tid.clone();
                    let primary_key = runtime_key.clone();
                    let note = if questions.len() > 1 {
                        format!("{} questions — open thread to complete.", questions.len())
                    } else {
                        "Open thread to complete this question.".to_owned()
                    };
                    card = card
                        .child(text(note).font(k.ty.small).color(c.text_muted).wrap())
                        .child(
                            row()
                                .w_full()
                                .gap(6.0)
                                .center_y()
                                .child(
                                    small_button(
                                        format!("{pfx}-open/{stable_key}"),
                                        "Open to answer",
                                        ButtonVariant::Contrast,
                                    )
                                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                        if slide_open_question {
                                            s.runtime_requests
                                                .collapsed_questions
                                                .remove(&primary_key);
                                            s.master_peek_thread(
                                                primary_env.clone(),
                                                primary_tid.clone(),
                                            );
                                            s.focus_active_master_composer_in_window(tx);
                                        } else {
                                            if !is_remote {
                                                s.runtime_requests
                                                    .collapsed_questions
                                                    .remove(&primary_key);
                                            }
                                            s.open_attention_item(&jump, tx);
                                        }
                                    })
                                    .build(k),
                                )
                                .children((!in_sheet && !slide_open_question).then(|| {
                                    small_button(
                                        format!("{pfx}-peek/{stable_key}"),
                                        "View thread",
                                        ButtonVariant::Ghost,
                                    )
                                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                        s.master_peek_thread(p_env.clone(), p_tid.clone());
                                        s.focus_active_master_composer_in_window(tx);
                                    })
                                    .build(k)
                                })),
                        );
                }
            } else {
                let jump = item.clone();
                let primary_env = env_id.clone();
                let primary_tid = item.thread_id.clone();
                let primary_key = runtime_key.clone();
                card = card
                    .child(
                        text(item.summary.clone())
                            .font(k.ty.small)
                            .color(c.text_muted)
                            .wrap_anywhere(),
                    )
                    .child(
                        small_button(
                            format!("{pfx}-open/{stable_key}"),
                            "Open to answer",
                            ButtonVariant::Outline,
                        )
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            if slide_open_question {
                                s.runtime_requests
                                    .collapsed_questions
                                    .remove(&primary_key);
                                s.master_peek_thread(primary_env.clone(), primary_tid.clone());
                                s.focus_active_master_composer_in_window(tx);
                            } else {
                                if !is_remote {
                                    s.runtime_requests
                                        .collapsed_questions
                                        .remove(&primary_key);
                                }
                                s.open_attention_item(&jump, tx);
                            }
                        })
                        .build(k),
                    );
            }
        }
        AttentionKind::PlanReady => {
            let impl_env = env_id.clone();
            let impl_tid = item.thread_id.clone();
            let p_env = env_id.clone();
            let p_tid = item.thread_id.clone();
            let jump = item.clone();
            card = card
                .child(
                    text(item.summary.clone())
                        .w_full()
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .wrap_anywhere(),
                )
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .center_y()
                        .child(
                            small_button(
                                format!("{pfx}-impl/{stable_key}"),
                                "Implement plan",
                                ButtonVariant::Contrast,
                            )
                            .on_press(move |s: &mut AppState| {
                                s.implement_plan_from_master(&impl_env, &impl_tid);
                            })
                            .build(k),
                        )
                        .children((!in_sheet).then(|| {
                            small_button(
                                format!("{pfx}-peek/{stable_key}"),
                                "View thread",
                                ButtonVariant::Outline,
                            )
                            .on_press(move |s: &mut AppState| {
                                s.master_peek_thread(p_env.clone(), p_tid.clone());
                            })
                            .build(k)
                        }))
                        .child(
                            small_button(
                                format!("{pfx}-open/{stable_key}"),
                                "Open",
                                ButtonVariant::Ghost,
                            )
                            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                s.open_attention_item(&jump, tx);
                            })
                            .build(k),
                        ),
                );
        }
        _ => {
            let prefetching = s
                .master_feed
                .prefetch_in_flight
                .contains(&(env_id.clone(), item.thread_id.clone()));
            let jump = item.clone();
            let p_env = env_id.clone();
            let p_tid = item.thread_id.clone();
            let slide_open_secret = item.kind == AttentionKind::Secret && !in_sheet && !is_remote;
            let open_label = match item.kind {
                AttentionKind::Secret => "Provide secret…",
                AttentionKind::Workflow => "Open automations",
                _ => "Open thread",
            };
            let primary_env = p_env.clone();
            let primary_tid = p_tid.clone();
            let primary_jump = jump.clone();
            let secondary_jump = jump.clone();
            card = card
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .center_y()
                        .children(prefetching.then(|| loading_spinner(11.0, c.text_muted)))
                        .child(
                            text(if prefetching {
                                "Loading request details…".to_owned()
                            } else {
                                item.summary.clone()
                            })
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .font(k.ty.small)
                            .color(c.text_muted)
                            .wrap_anywhere(),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .center_y()
                        .child(
                            small_button(
                                format!("{pfx}-open/{stable_key}"),
                                open_label,
                                ButtonVariant::Outline,
                            )
                            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                if slide_open_secret {
                                    s.master_peek_thread(primary_env.clone(), primary_tid.clone());
                                    s.focus_active_master_composer_in_window(tx);
                                } else {
                                    s.open_attention_item(&primary_jump, tx);
                                }
                            })
                            .build(k),
                        )
                        .children((!in_sheet && item.kind != AttentionKind::Workflow).then(|| {
                            small_button(
                                format!("{pfx}-peek/{stable_key}"),
                                if slide_open_secret {
                                    "Open ↗"
                                } else {
                                    "View thread"
                                },
                                ButtonVariant::Ghost,
                            )
                            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                if slide_open_secret {
                                    s.open_attention_item(&secondary_jump, tx);
                                } else {
                                    s.master_peek_thread(p_env.clone(), p_tid.clone());
                                    s.focus_active_master_composer_in_window(tx);
                                }
                            })
                            .build(k)
                        })),
                );
        }
    }

    card
}

/// Ultra-compact 1-line green row inside the pinned Action Deck's Ready to Merge strip.
fn render_ready_strip_row(
    s: &AppState,
    row_data: &HqThreadRow,
    is_last: bool,
    feed_w: f32,
    k: &Kit,
) -> El {
    let c = &k.c;
    let narrow = feed_w < ROW_NARROW_W;
    let very_narrow = feed_w < ROW_VERY_NARROW_W;
    let env_id = &row_data.env_id;
    let thread_id = &row_data.thread_id;
    let thr = s.thread_in_env(env_id, thread_id);
    let now_sec = s.adjusted_epoch_ms().div_euclid(1000);
    let is_read = row_data.level == HqRowLevel::Read;
    let peeked = is_peeked_thread_row(s, row_data);
    let hovered = s
        .master_feed
        .hovered_row_key
        .as_ref()
        .is_some_and(|(he, ht)| he == env_id && ht == thread_id);
    let focused = s
        .master_feed
        .focused_row_key
        .as_ref()
        .is_some_and(|(fe, ft)| fe == env_id && ft == thread_id);
    let context_open = s
        .master_feed
        .context_menu_target
        .as_ref()
        .is_some_and(|(ce, ct)| ce == env_id && ct == thread_id);

    let title = thr
        .map(|t| single_line_title(&t.title))
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "Thread".to_owned());
    let repo = (!narrow)
        .then(|| {
            thr.map(|t| s.project_title_in_env(env_id, &t.project_id))
                .filter(|p| !p.is_empty())
        })
        .flatten();
    let dot_color = (!is_read).then_some(c.text_accent);
    let lead_glyph = row_glyph(
        format!("master-row-glyph/{env_id}/{thread_id}"),
        true,
        false,
        Some(c.success.fg),
        icon(&ICON_CHECK_CIRCLE, 12.0).color(c.success.fg),
        k,
    );

    let ready_prs: Vec<HqPrFact> = row_data
        .prs
        .iter()
        .filter(|p| p.state == HqPrState::ReadyToMerge)
        .cloned()
        .collect();
    let pr_pills = render_row_pr_facts(row_data, &title, narrow, k);

    let running_chip = row_data.is_running.then(|| {
        let elapsed = if very_narrow {
            "Running".to_owned()
        } else {
            thr.and_then(ThreadShell::working_started_secs)
                .map(|start| {
                    let secs = (now_sec - start).max(0);
                    if secs < 60 {
                        "Running".to_owned()
                    } else if secs < 3600 {
                        format!("Running · {}m", secs / 60)
                    } else {
                        format!("Running · {}h", secs / 3600)
                    }
                })
                .unwrap_or_else(|| "Running".to_owned())
        };
        chip_pill(elapsed, c.text_accent, c.bg_accent.alpha(0.14), k)
    });

    let merge_cta = ready_prs.first().map(|first| {
        let multi = ready_prs.len() >= 2;
        let lbl = if very_narrow {
            "Merge".to_owned()
        } else if multi {
            "Merge PRs".to_owned()
        } else {
            format!("Merge #{}", first.number)
        };
        let btn_key = format!("master-row-merge/{env_id}/{thread_id}");
        let o_env = env_id.clone();
        let o_tid = thread_id.clone();
        let o_repo = first.repository.clone();
        let o_num = first.number;
        let picker_anchor = btn_key.clone();
        let picker_title = title.clone();
        let picker_prs = ready_prs.clone();
        row()
            .key(btn_key)
            .role("button")
            .tab_stop(k)
            .label(if multi {
                format!("Review and merge {} ready pull requests", ready_prs.len())
            } else {
                format!("Review and merge PR #{}", first.number)
            })
            .h(20.0)
            .px(7.0)
            .radius(4.5)
            .center()
            .shrink_by(0.0)
            .cursor(Cursor::Pointer)
            .fill(c.success.fg.alpha(0.16))
            .border(1.0, c.success.fg.alpha(0.35))
            .hover_fill(c.success.fg.alpha(0.26))
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if multi {
                    s.master_feed.toggle_pr_picker(HqPrPickerState {
                        anchor_key: picker_anchor.clone(),
                        env_id: o_env.clone(),
                        thread_id: o_tid.clone(),
                        title: picker_title.clone(),
                        prs: picker_prs.clone(),
                    });
                } else {
                    s.open_pr_from_master(&o_env, &o_repo, o_num, Some(&o_tid), tx);
                }
            })
            .child(
                text(lbl)
                    .font(k.ty.small_medium)
                    .color(c.success.fg)
                    .nowrap(),
            )
    });

    let settle_quick = ((hovered || focused) && !narrow).then(|| {
        let s_env = env_id.clone();
        let s_tid = thread_id.clone();
        row()
            .key(format!("master-row-settle/{env_id}/{thread_id}"))
            .role("button")
            .tab_stop(k)
            .label(format!("Settle {title}"))
            .size(20.0, 20.0)
            .radius(4.5)
            .center()
            .shrink_by(0.0)
            .cursor(Cursor::Pointer)
            .hover_fill(c.layer_03)
            .on_press(move |s: &mut AppState| s.settle_with_folded_events(&s_env, &s_tid))
            .child(icon(&ICON_CHECK, 10.5).color(c.text_muted))
    });

    let mut meta = row()
        .key(format!("master-row-meta/{env_id}/{thread_id}"))
        .h(22.0)
        .gap(6.0)
        .center_y()
        .shrink_by(0.0);
    if let Some(repo_name) = repo {
        meta = meta.child(
            text(repo_name)
                .max_w(120.0)
                .font(k.ty.small)
                .color(c.text_faint)
                .truncate(),
        );
    }
    if let Some(rc) = running_chip {
        meta = meta.child(rc);
    }
    if !very_narrow {
        for pill in pr_pills {
            meta = meta.child(pill);
        }
    }
    meta = meta.children(settle_quick).children(merge_cta);

    let row_fill = if peeked {
        selection_fill(k)
    } else if focused || context_open {
        c.layer_02
    } else if hovered {
        c.success.fg.alpha(0.08)
    } else {
        Color::TRANSPARENT
    };
    let p_env = env_id.clone();
    let p_tid = thread_id.clone();
    let h_env = env_id.clone();
    let h_tid = thread_id.clone();
    let ctx_env = env_id.clone();
    let ctx_tid = thread_id.clone();
    let ctx_entries = row_data.entry_ids.clone();

    let inner = row()
        .key(format!("master-row-hit/{env_id}/{thread_id}"))
        .role("button")
        .a11y_selected(peeked)
        .label(format!("Peek {title}"))
        .w_full()
        .h(34.0)
        .pl(6.0)
        .pr(8.0)
        .gap(8.0)
        .center_y()
        .clip_x()
        .cursor(Cursor::Pointer)
        .fill(row_fill)
        .hover_fill(if peeked {
            selection_fill(k)
        } else {
            c.success.fg.alpha(0.09)
        })
        .on_hover_change(move |s: &mut AppState, over, _| {
            if over {
                s.set_master_hovered_row(Some((h_env.clone(), h_tid.clone())));
            } else if s
                .master_feed
                .hovered_row_key
                .as_ref()
                .is_some_and(|(ce, ct)| ce == &h_env && ct == &h_tid)
            {
                s.set_master_hovered_row(None);
            }
        })
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.master_peek_thread(p_env.clone(), p_tid.clone());
            s.focus_active_master_composer_in_window(tx);
        })
        .on_secondary_press(move |s: &mut AppState, p, tx| {
            crate::ui::native_menus::open_master_thread_context_menu(
                s,
                ctx_env.clone(),
                ctx_tid.clone(),
                ctx_entries.clone(),
                p,
                tx,
            );
        })
        .child(
            row()
                .key(format!("master-row-peek/{env_id}/{thread_id}"))
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .h(22.0)
                .gap(ROW_LEAD_GAP)
                .center_y()
                .clip_x()
                .child(row_unread_dot(
                    format!("master-row-dot/{env_id}/{thread_id}"),
                    dot_color,
                ))
                .child(lead_glyph)
                .child(
                    text(title)
                        .key(format!("master-row-title/{env_id}/{thread_id}"))
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.ui_medium)
                        .color(c.text_strong)
                        .truncate(),
                )
                .child(el().grow(1.0)),
        )
        .child(meta);

    col()
        .w_full()
        .child(inner)
        .children((!is_last).then(|| {
            h_hairline(k).key(format!("master-row-div/{env_id}/{thread_id}"))
        }))
}

fn format_running_elapsed(thr: Option<&ThreadShell>, now_sec: i64) -> String {
    thr.and_then(ThreadShell::working_started_secs)
        .map(|start| {
            let secs = (now_sec - start).max(0);
            if secs < 60 {
                "<1m".to_owned()
            } else if secs < 3600 {
                format!("{}m", secs / 60)
            } else {
                format!("{}h", secs / 3600)
            }
        })
        .unwrap_or_else(|| "live".to_owned())
}

/// One live step row inside the expanded Active Agents ticker.
fn render_live_ticker_row(
    s: &AppState,
    row_data: &HqThreadRow,
    is_last: bool,
    feed_w: f32,
    k: &Kit,
) -> El {
    let c = &k.c;
    let narrow = feed_w < ROW_NARROW_W;
    let env_id = &row_data.env_id;
    let thread_id = &row_data.thread_id;
    let thr = s.thread_in_env(env_id, thread_id);
    let now_sec = s.adjusted_epoch_ms().div_euclid(1000);
    let elapsed = format_running_elapsed(thr, now_sec);
    let peeked = is_peeked_thread_row(s, row_data);
    let hovered = s
        .master_feed
        .hovered_row_key
        .as_ref()
        .is_some_and(|(he, ht)| he == env_id && ht == thread_id);
    let focused = s
        .master_feed
        .focused_row_key
        .as_ref()
        .is_some_and(|(fe, ft)| fe == env_id && ft == thread_id);

    let title = thr
        .map(|t| single_line_title(&t.title))
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "Thread".to_owned());
    let step = hq_running_step(s, env_id, thread_id, thr);
    let repo = (!narrow)
        .then(|| {
            thr.map(|t| s.project_title_in_env(env_id, &t.project_id))
                .filter(|p| !p.is_empty())
        })
        .flatten();
    let pr_pills = render_row_pr_facts(row_data, &title, true, k);

    let settle_btn = (hovered || focused).then(|| {
        let s_env = env_id.clone();
        let s_tid = thread_id.clone();
        row()
            .key(format!("master-row-settle/{env_id}/{thread_id}"))
            .role("button")
            .tab_stop(k)
            .label(format!("Settle {title}"))
            .size(18.0, 18.0)
            .radius(4.0)
            .center()
            .shrink_by(0.0)
            .cursor(Cursor::Pointer)
            .hover_fill(c.layer_03)
            .on_press(move |s: &mut AppState| s.settle_with_folded_events(&s_env, &s_tid))
            .child(icon(&ICON_CHECK, 9.5).color(c.text_muted))
    });
    let stop_btn = (hovered || focused).then(|| {
        let stop_env = env_id.clone();
        let stop_tid = thread_id.clone();
        row()
            .key(format!("hub-live-stop/{env_id}/{thread_id}"))
            .role("button")
            .tab_stop(k)
            .label(format!("Stop {title}"))
            .size(18.0, 18.0)
            .radius(4.0)
            .center()
            .shrink_by(0.0)
            .cursor(Cursor::Pointer)
            .hover_fill(c.danger.fg.alpha(0.18))
            .on_press(move |s: &mut AppState| s.stop_thread_from_master(&stop_env, &stop_tid))
            .child(icon(&ICON_STOP, 9.0).color(c.text_muted))
    });
    let hide_btn = (hovered || focused).then(|| {
        let h_ids = row_data.entry_ids.clone();
        row()
            .key(format!("master-row-hide/{env_id}/{thread_id}"))
            .role("button")
            .tab_stop(k)
            .label(format!("Hide {title} from Hub"))
            .size(18.0, 18.0)
            .radius(4.0)
            .center()
            .shrink_by(0.0)
            .cursor(Cursor::Pointer)
            .hover_fill(c.layer_03)
            .on_press(move |s: &mut AppState| s.dismiss_master_entries(&h_ids))
            .child(icon(&ICON_CLOSE, 9.0).color(c.text_faint))
    });

    let p_env = env_id.clone();
    let p_tid = thread_id.clone();
    let h_env = env_id.clone();
    let h_tid = thread_id.clone();
    let ctx_env = env_id.clone();
    let ctx_tid = thread_id.clone();
    let ctx_entries = row_data.entry_ids.clone();

    let row_fill = if peeked {
        selection_fill(k)
    } else if focused {
        c.layer_02
    } else if hovered {
        c.layer_01
    } else {
        Color::TRANSPARENT
    };

    let mut right = row()
        .h(20.0)
        .gap(6.0)
        .center_y()
        .shrink_by(0.0);
    if !hovered && !focused {
        if let Some(repo_name) = repo {
            right = right.child(
                text(repo_name)
                    .max_w(110.0)
                    .font(k.ty.small)
                    .color(c.text_faint)
                    .truncate(),
            );
        }
        for pill in pr_pills.into_iter().take(1) {
            right = right.child(pill);
        }
    }
    right = right
        .children(stop_btn)
        .children(settle_btn)
        .children(hide_btn)
        .child(
            text(elapsed)
                .font(k.ty.small.mono())
                .color(c.text_accent)
                .nowrap(),
        );

    let inner = row()
        .key(format!("master-row-hit/{env_id}/{thread_id}"))
        .role("button")
        .a11y_selected(peeked)
        .label(format!("Peek running thread {title}"))
        .w_full()
        .h(28.0)
        .px(10.0)
        .gap(7.0)
        .center_y()
        .clip_x()
        .cursor(Cursor::Pointer)
        .fill(row_fill)
        .hover_fill(if peeked { selection_fill(k) } else { c.layer_01 })
        .on_hover_change(move |s: &mut AppState, over, _| {
            if over {
                s.set_master_hovered_row(Some((h_env.clone(), h_tid.clone())));
            } else if s
                .master_feed
                .hovered_row_key
                .as_ref()
                .is_some_and(|(ce, ct)| ce == &h_env && ct == &h_tid)
            {
                s.set_master_hovered_row(None);
            }
        })
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.master_peek_thread(p_env.clone(), p_tid.clone());
            s.focus_active_master_composer_in_window(tx);
        })
        .on_secondary_press(move |s: &mut AppState, p, tx| {
            crate::ui::native_menus::open_master_thread_context_menu(
                s,
                ctx_env.clone(),
                ctx_tid.clone(),
                ctx_entries.clone(),
                p,
                tx,
            );
        })
        .child(
            row()
                .key(format!("master-row-peek/{env_id}/{thread_id}"))
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .h(22.0)
                .gap(7.0)
                .center_y()
                .clip_x()
                .child(status_dot(c.text_accent))
                .child(
                    text(title)
                        .key(format!("master-row-title/{env_id}/{thread_id}"))
                        .max_w(if narrow { 140.0 } else { 220.0 })
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small_medium)
                        .color(c.text_strong)
                        .truncate(),
                )
                .child(text("·").font(k.ty.small).color(c.text_faint).nowrap())
                .child(
                    text(step)
                        .key(format!("master-row-takeaway/{env_id}/{thread_id}"))
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .truncate(),
                ),
        )
        .child(right);

    col()
        .w_full()
        .shrink_by(0.0)
        .child(inner)
        .children((!is_last).then(|| {
            h_hairline(k).key(format!("master-row-div/{env_id}/{thread_id}"))
        }))
}

/// Compact 1-line expandable Active Agents ticker embedded at the bottom of the pinned deck.
fn render_live_ticker(s: &AppState, deck: &HubPinnedDeck<'_>, inner_w: f32, k: &Kit) -> Option<El> {
    if deck.total_running == 0 {
        return None;
    }
    let c = &k.c;
    let expanded = s.master_feed.live_ticker_expanded;
    let now_sec = s.adjusted_epoch_ms().div_euclid(1000);
    let summary_items: Vec<String> = deck
        .pure_running
        .iter()
        .chain(deck.decides.iter().filter(|r| r.is_running))
        .chain(deck.ready.iter().filter(|r| r.is_running))
        .take(5)
        .map(|row_data| {
            let thr = s.thread_in_env(&row_data.env_id, &row_data.thread_id);
            let t = thr
                .map(|t| single_line_title(&t.title))
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "Thread".to_owned());
            let elapsed = format_running_elapsed(thr, now_sec);
            format!("{t} ({elapsed})")
        })
        .collect();
    let summary_text = summary_items.join(" · ");

    let mut ticker = col()
        .key("hub-live-ticker")
        .w_full()
        .shrink_by(0.0)
        .radius(k.radius.md)
        .clip_rounded(k.radius.md)
        .fill(c.bg_accent.alpha(0.06))
        .border(1.0, c.text_accent.alpha(0.24))
        .child(
            row()
                .key("hub-live-ticker-toggle")
                .role("button")
                .tab_stop(k)
                .expanded(expanded)
                .label(format!("{} active agents", deck.total_running))
                .w_full()
                .h(28.0)
                .shrink_by(0.0)
                .px(10.0)
                .gap(7.0)
                .center_y()
                .clip_x()
                .cursor(Cursor::Pointer)
                .hover_fill(c.bg_accent.alpha(0.11))
                .on_press(|s: &mut AppState| s.master_feed.toggle_live_ticker())
                .child(loading_spinner(11.0, c.text_accent))
                .child(
                    text(format!("{} active", deck.total_running))
                        .font(k.ty.small_medium)
                        .color(c.text_accent)
                        .nowrap(),
                )
                .child(
                    text(summary_text)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .truncate(),
                )
                .child(
                    row()
                        .gap(4.0)
                        .center_y()
                        .shrink_by(0.0)
                        .child(
                            text(if expanded { "Hide steps" } else { "Live steps" })
                                .font(k.ty.small_medium)
                                .color(c.text_muted)
                                .nowrap(),
                        )
                        .child(
                            icon(
                                if expanded {
                                    &ICON_CHEVRON_UP
                                } else {
                                    &ICON_CHEVRON_DOWN
                                },
                                9.5,
                            )
                            .color(c.text_faint),
                        ),
                ),
        );

    if expanded {
        ticker = ticker.child(h_hairline(k).key("hub-live-ticker-div"));
        if deck.pure_running.is_empty() {
            ticker = ticker.child(
                row()
                    .w_full()
                    .h(26.0)
                    .px(10.0)
                    .center_y()
                    .child(
                        text("Active agents are shown in Needs you / Ready above.")
                            .font(k.ty.small)
                            .color(c.text_faint)
                            .truncate(),
                    ),
            );
        } else {
            let last = deck.pure_running.len() - 1;
            let mut list = col().w_full().children(deck.pure_running.iter().enumerate().map(
                |(i, row_data)| {
                    let row_key = format!("master-row/{}/{}", row_data.env_id, row_data.thread_id);
                    custom::list_row(
                        "hub-needs/",
                        &row_key,
                        render_live_ticker_row(s, row_data, i == last, inner_w, k),
                    )
                    .key(row_key)
                },
            ));
            if deck.pure_running.len() > 3 {
                list = list.max_h(88.0).scroll(ScrollSpec::default());
            }
            ticker = ticker.child(list);
        }
    }

    Some(ticker)
}

/// Pinned hybrid Action Deck rendered above the chronological Hub stream ONLY when at least one
/// approval/question, custom Decide event, unread thread blocker, merge-ready PR, or running agent
/// is active. Completely absent when quiet so zero canvas space is wasted.
fn master_inline_needs_you_section(
    s: &AppState,
    slots: &[NeedsYouSlot],
    deck: &HubPinnedDeck<'_>,
    content_w: f32,
    k: &Kit,
) -> Option<El> {
    if slots.is_empty() && deck.is_empty() {
        return None;
    }
    let solid = crate::ui::custom::kit::solid(k);
    let k = &solid;
    let c = &k.c;

    let live_slots_count = slots
        .iter()
        .filter(|sl| matches!(sl, NeedsYouSlot::Live(_)))
        .count();
    let needs_action_count = live_slots_count + deck.events.len() + deck.decides.len();
    let ready_count = deck.ready.len();
    let has_action_cards = !slots.is_empty() || deck.has_action_cards();
    let has_danger = deck.decides.iter().any(|r| {
        matches!(
            r.decide_reason,
            Some(
                HqDecideReason::Failed | HqDecideReason::ChecksFailed | HqDecideReason::Conflicting
            )
        )
    });
    let inner_w = (content_w - 24.0).max(200.0);

    let mut inner = col()
        .key("master-needs-you-section")
        .motion(Spring::NONE)
        .w_full()
        .min_w(0.0)
        .max_w(STREAM_MAX_W)
        .px(12.0)
        .py(9.0)
        .gap(8.0)
        .radius(k.radius.lg)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .on_hover_change(|s: &mut AppState, over, _| s.set_master_needs_you_hovered(over));

    if has_action_cards {
        let header_color = if has_danger {
            c.danger.fg
        } else if needs_action_count > 0 {
            c.warning.fg
        } else {
            c.success.fg
        };
        let header_title = match (needs_action_count, ready_count) {
            (n, r) if n > 0 && r > 0 => format!("Needs you & Ready ({})", n + r),
            (n, 0) if n > 0 => format!("Needs you ({n})"),
            (0, r) => format!("Ready to merge ({r})"),
            _ => "Needs you".to_owned(),
        };
        let can_fold = slots.is_empty();
        let is_folded = can_fold && s.master_feed.pinned_deck_collapsed;

        inner = inner.child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(status_dot(header_color))
                .child(
                    text(header_title)
                        .font(k.ty.small_medium)
                        .color(header_color)
                        .nowrap(),
                )
                .child(
                    h_hairline(k)
                        .key("hub-needs-header-div")
                        .grow(1.0)
                        .min_w(0.0),
                )
                .children(s.master_feed.needs_you_hover_frozen.then(|| {
                    row()
                        .gap(4.0)
                        .center_y()
                        .shrink_by(0.0)
                        .child(icon(&ICON_SHIELD, 10.5).color(c.warning.fg))
                        .child(
                            text("Locked")
                                .font(k.ty.small)
                                .color(c.text_faint)
                                .nowrap(),
                        )
                }))
                .children(can_fold.then(|| {
                    small_button(
                        "hub-pinned-fold",
                        if is_folded { "Show" } else { "Fold" },
                        ButtonVariant::Ghost,
                    )
                    .on_press(|s: &mut AppState| s.master_feed.toggle_pinned_deck_collapsed())
                    .build(k)
                })),
        );

        if !is_folded {
            let mut cards_col = col().motion(Spring::NONE).w_full().min_w(0.0).gap(7.0);
            let mut seen_first_approval = false;

            // Keep compact rows (custom Decide events, promoted PR blockers, 1-line Ready strips)
            // above tall runtime approval/question cards so none of them sit below a scroll fold.
            if !deck.events.is_empty() {
                let last = deck.events.len() - 1;
                cards_col = cards_col.child(col().w_full().shrink_by(0.0).children(
                    deck.events.iter().enumerate().map(|(i, ev)| {
                        custom::list_row(
                            "hub-needs/",
                            &format!("master-custom-row/{}", ev.id),
                            render_custom_event_row(s, ev, false, i == last, false, inner_w, k),
                        )
                        .key(format!("master-custom-row/{}", ev.id))
                        .shrink_by(0.0)
                    }),
                ));
            }

            if !deck.decides.is_empty() {
                let last = deck.decides.len() - 1;
                let border_col = if has_danger {
                    c.danger.fg.alpha(0.28)
                } else {
                    c.warning.fg.alpha(0.28)
                };
                cards_col = cards_col.child(
                    col()
                        .key("hub-pinned-decides")
                        .motion(Spring::NONE)
                        .w_full()
                        .shrink_by(0.0)
                        .radius(k.radius.md)
                        .clip_rounded(k.radius.md)
                        .fill(c.bg_base)
                        .border(1.0, border_col)
                        .children(deck.decides.iter().enumerate().map(|(i, row_data)| {
                            let stripe = match row_data.decide_reason {
                                Some(
                                    HqDecideReason::Failed
                                    | HqDecideReason::ChecksFailed
                                    | HqDecideReason::Conflicting,
                                ) => c.danger.fg,
                                Some(HqDecideReason::PlanReady) => c.text_accent,
                                _ => c.warning.fg,
                            };
                            let row_key =
                                format!("master-row/{}/{}", row_data.env_id, row_data.thread_id);
                            custom::list_row(
                                "hub-needs/",
                                &row_key,
                                render_thread_row(
                                    s,
                                    row_data,
                                    false,
                                    i == last,
                                    false,
                                    Some(stripe),
                                    (inner_w - 5.0).max(195.0),
                                    k,
                                ),
                            )
                            .key(row_key)
                            .shrink_by(0.0)
                        })),
                );
            }

            if !deck.ready.is_empty() {
                let last = deck.ready.len() - 1;
                cards_col = cards_col.child(
                    col()
                        .key("hub-pinned-ready")
                        .motion(Spring::NONE)
                        .w_full()
                        .shrink_by(0.0)
                        .radius(k.radius.md)
                        .clip_rounded(k.radius.md)
                        .fill(c.success.fg.alpha(0.04))
                        .border(1.0, c.success.fg.alpha(0.26))
                        .children(deck.ready.iter().enumerate().map(|(i, row_data)| {
                            let row_key =
                                format!("master-row/{}/{}", row_data.env_id, row_data.thread_id);
                            custom::list_row(
                                "hub-needs/",
                                &row_key,
                                render_ready_strip_row(
                                    s,
                                    row_data,
                                    i == last,
                                    (inner_w - 2.0).max(198.0),
                                    k,
                                ),
                            )
                            .key(row_key)
                            .shrink_by(0.0)
                        })),
                );
            }

            for slot in slots {
                match slot {
                    NeedsYouSlot::Live(item) => {
                        let is_first_approval =
                            if item.kind == AttentionKind::Approval && !seen_first_approval {
                                seen_first_approval = true;
                                true
                            } else {
                                false
                            };
                        cards_col = cards_col.child(
                            render_needs_you_card(s, item, is_first_approval, false, k)
                                .shrink_by(0.0),
                        );
                    }
                    NeedsYouSlot::ResolvedPlaceholder { stable_key } => {
                        cards_col = cards_col.child(
                            row()
                                .key(format!("master-ask-resolved/{stable_key}"))
                                .w_full()
                                .h(44.0)
                                .shrink_by(0.0)
                                .px(10.0)
                                .gap(6.0)
                                .radius(k.radius.md)
                                .center_y()
                                .fill(c.layer_01.alpha(0.5))
                                .border(1.0, c.border_weak)
                                .child(icon(&ICON_CHECK, 12.0).color(c.success.fg))
                                .child(
                                    text("Handled")
                                        .font(k.ty.small)
                                        .color(c.text_faint)
                                        .nowrap(),
                                ),
                        );
                    }
                }
            }

            let weight = slots.len() * 2
                + deck.events.len()
                + deck.decides.len()
                + deck.ready.len().div_ceil(2);
            if slots.len() > 2 || weight > 5 {
                cards_col = cards_col.max_h(260.0).scroll(ScrollSpec::default());
            }
            inner = inner.child(cards_col);
        }
    }

    if let Some(ticker) = render_live_ticker(s, deck, inner_w, k) {
        inner = inner.child(ticker);
    }

    Some(
        col()
            .key("hub-needs")
            .motion(Spring::NONE)
            .w_full()
            .px(16.0)
            .pt(8.0)
            .items_center()
            .shrink_by(0.0)
            .child(inner),
    )
}

/// The edge between the docked Hub stream and its sheet, which is dragged to resize them.
/// Double-clicking resets back to the default width.
fn hub_dock_resize_handle(s: &AppState, stage_w: f32, hub_w: f32, k: &Kit) -> El {
    const HANDLE_W: f32 = 7.0;
    let c = &k.c;
    let resizing = s.master_feed.hub_dock_resizing;
    let left = (hub_w - 3.0).max(0.0);

    let hairline = v_hairline(k)
        .pin(Some(3.0), Some(0.0), None, Some(0.0))
        .transition(Transition::none())
        .a11y_hidden();

    let highlight = el()
        .pin(Some(2.0), Some(0.0), None, Some(0.0))
        .w(3.0)
        .fill(if resizing {
            c.border_focus
        } else {
            Color::TRANSPARENT
        })
        .group_fill(if resizing {
            c.border_focus
        } else {
            c.border_focus.alpha(0.55)
        })
        .transition(Transition::none())
        .a11y_hidden();

    el()
        .key("hub-dock-div")
        .role("separator")
        .orientation(Orientation::Vertical)
        .label("Resize Hub split (double-click to reset)")
        .w(HANDLE_W)
        .pin(Some(left), Some(0.0), None, Some(0.0))
        .fill(Color::TRANSPARENT)
        .cursor(Cursor::ResizeColumn)
        .hover_group()
        .transition(Transition::none())
        .on_drag(move |s: &mut AppState, drag, tx: &mut Tx| match drag.phase {
            Phase::Down => {
                if drag.clicks == 2 {
                    s.reset_hub_dock_width();
                    tx.instant();
                } else {
                    s.master_feed.hub_dock_resizing = true;
                    s.master_feed.hub_dock_drag_prev = s.persisted.hub_dock_width;
                    // Start from the visible edge, not a wider saved width clamped by the window.
                    drag.data = s.docked_hub_width_for(stage_w);
                }
            }
            Phase::Move => {
                if s.master_feed.hub_dock_resizing {
                    if s.resize_hub_dock(drag.data + drag.dx, stage_w) {
                        tx.instant();
                    } else {
                        tx.live_only();
                    }
                }
            }
            Phase::Up => {
                if s.master_feed.hub_dock_resizing {
                    s.master_feed.hub_dock_resizing = false;
                    let prev = s.master_feed.hub_dock_drag_prev.take();
                    if drag.cancelled() {
                        s.persisted.hub_dock_width = prev;
                        tx.instant();
                    } else if s.persisted.hub_dock_width != prev {
                        s.save_persisted();
                    }
                }
            }
        })
        .child(hairline)
        .child(highlight)
}

/// Critically-damped slide-in spring for newly pushed Hub Slide-Over Sheets (zero bounce).
const SHEET_ENTER_SPRING: Spring = Spring::new(0.30, 0.0);
/// Slightly crisper exit spring so popping or dismissing a sheet feels immediate and light.
const SHEET_EXIT_SPRING: Spring = Spring::new(0.22, 0.0);
/// Shared deck spring for underlying sheets gliding left/right and scaling in lockstep.
const SHEET_STACK_SPRING: Spring = Spring::new(0.30, 0.0);
/// Subtle scale tuck per layer below the active top sheet (kept >= 0.90 per Rune Kit rules).
const SHEET_DEPTH_SCALE_STEP: f32 = 0.026;
/// Exposed peeking left-edge strip width per underlying sheet on wide desktop stages.
const SHEET_PEEK_STEP_MAX: f32 = 24.0;

/// Renders the elevated stackable Slide-Over Sheet overlay pulled in from the right on top of
/// Master (Direction 1). Clicking the dimmed left Master strip, an underlying stacked sheet edge,
/// `← Back`, or pressing `Esc` pops back cleanly.
///
/// Emits the backdrop, clickable scrim, and each per-layer card directly into the persistent
/// clipped Hub stage (`master-home-stage-root`) so every layer owns its own independent Rune
/// slide/fade/recede physics:
/// - Opening / pushing slides the new top sheet cleanly in from the right edge at full opacity
///   while existing layers stay mounted, glide left, tuck slightly (`origin(0, 0.5)` + `scale`),
///   and smoothly fade under a calm receding veil.
/// - Popping / closing slides the removed sheet(s) cleanly off past the right edge (`fade_last`)
///   while the revealed underlying sheet glides smoothly back to `(0, 0)` and `scale(1.0)` with
///   its real live content mounted whole beneath the dissolving veil.
/// - Lateral in-place swaps (`‹`/`›`, `j`/`k`, `Settle & Next`, sibling PR switch, `Chat ↔ Diff`)
///   keep the anchored sheet shell still and cut cleanly with zero overlapping ghost cross-fades.
pub(crate) fn master_sheet_width(s: &AppState, stage_w: f32, sidebar_open: bool) -> f32 {
    if is_master_sheet_docked(stage_w, sidebar_open) {
        stage_w - s.docked_hub_width_for(stage_w) - 1.0
    } else if stage_w >= 860.0 {
        (stage_w * 0.84).clamp(560.0, 1140.0).round()
    } else {
        (stage_w * 0.92).clamp(280.0, stage_w.max(280.0)).round()
    }
}

fn render_master_sheet_overlay(
    s: &AppState,
    slots: &[NeedsYouSlot],
    stage_w: f32,
    k: &Kit,
) -> Vec<El> {
    let stack = &s.master_feed.sheet_stack;
    if stack.is_empty() {
        return Vec::new();
    }
    let solid = crate::ui::custom::kit::solid(k);
    let k = &solid;
    let c = &k.c;
    let depth = stack.len();
    let dark = is_dark(k);

    let sidebar_open = s.is_thread_list_visible();
    let sheet_w = master_sheet_width(s, stage_w, sidebar_open);
    let docked = is_master_sheet_docked(stage_w, sidebar_open);
    let margin = if docked {
        0.0
    } else if stage_w >= 760.0 {
        10.0
    } else {
        6.0
    };
    let avail_left = (stage_w - sheet_w - margin - 12.0).max(0.0);
    let peek_step = if docked {
        0.0
    } else if depth > 1 {
        (avail_left / (depth - 1) as f32).clamp(12.0, SHEET_PEEK_STEP_MAX)
    } else {
        SHEET_PEEK_STEP_MAX
    };
    let max_sheet_w = sheet_w + (depth.saturating_sub(1) as f32) * peek_step;
    // Start entrances flush at the stage's right edge for zero frame-1 dead latency, and exit
    // slightly further right so drop shadows and recessed layers clear the stage cleanly.
    let enter_dx = sheet_w + margin;
    let exit_dx = sheet_w + margin + 80.0;
    let sheet_transition = Transition::asymmetric(
        Transition::offset(enter_dx, 0.0),
        Transition::offset(exit_dx, 0.0).fade_last(0.01),
    );

    let mut out = Vec::with_capacity(depth + 3);

    // Lightweight presence marker kept for selectors/tests without wrapping the animated layers
    // in a parent whose removal would override their independent slide/fade exit transitions.
    out.push(
        el().key("master-sheet-stack")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .transition(Transition::none())
            .inert()
            .a11y_hidden(),
    );

    // Pure visual dim across the entire stage (including top/bottom/right margins around the sheet)
    // plus a clickable left scrim strictly outside the leftmost sheet edge so clicks on empty sheet
    // areas or disabled header buttons can never fall through and dismiss the sheet.
    let dim_layer = el()
        .key("master-sheet-dim")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::BLACK.alpha(if dark { 0.48 } else { 0.22 }))
        .transition(Transition::opacity())
        .transition_motion(
            Curve::tween(0.22, Easing::EASE_OUT),
            Curve::tween(0.18, Easing::EASE_IN),
        )
        .inert()
        .a11y_hidden();
    // Beside the stream nothing is covered, so there is nothing to dim or to press.
    if !docked {
        out.push(dim_layer);
    }

    let mut scrim = row()
        .key("master-sheet-scrim")
        .role("button")
        .label("Return to Hub")
        .pin(Some(0.0), Some(0.0), Some(max_sheet_w + margin), Some(0.0))
        .frame_motion(SHEET_STACK_SPRING)
        .transition(Transition::opacity())
        .transition_motion(
            Curve::tween(0.18, Easing::EASE_OUT),
            Curve::tween(0.14, Easing::EASE_IN),
        )
        .cursor(Cursor::Pointer)
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            s.close_all_master_sheets();
            s.focus_active_master_composer_in_window(tx);
        });
    if stage_w - max_sheet_w >= 110.0 {
        scrim = scrim.child(
            col()
                .pt(14.0)
                .pl(12.0)
                .child(
                    row()
                        .h(26.0)
                        .px(9.0)
                        .gap(5.0)
                        .radius(13.0)
                        .center_y()
                        .fill(c.layer_01.alpha(0.92))
                        .border(1.0, c.border_muted)
                        .child(
                            text("← Hub")
                                .font(k.ty.small_medium)
                                .color(c.text_base)
                                .nowrap(),
                        ),
                ),
        );
    }
    if !docked {
        out.push(scrim);
    }

    let back_label = if depth <= 1 {
        "← Hub".to_owned()
    } else {
        let prev = &stack[depth - 2];
        let prev_name = match &prev.kind {
            MasterSheetKind::Thread {
                env_id, thread_id, ..
            } => s
                .thread_in_env(env_id, thread_id)
                .map(|t| single_line_title(&t.title))
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "Back".to_owned()),
            MasterSheetKind::PullRequest { number, .. } => format!("PR #{number}"),
            MasterSheetKind::Recap => "Recap".to_owned(),
            MasterSheetKind::CustomEvent { .. } => "Event".to_owned(),
        };
        let short: String = prev_name.chars().take(18).collect();
        if prev_name.chars().count() > 18 {
            format!("← {short}…")
        } else {
            format!("← {prev_name}")
        }
    };

    for (idx, layer) in stack.iter().enumerate() {
        let levels_below = depth - 1 - idx;
        let is_top = levels_below == 0;
        let offset_x = -(levels_below as f32) * peek_step;
        let scale = if docked {
            1.0
        } else {
            (1.0 - (levels_below as f32) * SHEET_DEPTH_SCALE_STEP).max(0.90)
        };
        let radius = if docked { 0.0 } else { 12.0 };

        let mut card = col()
            .key(format!("master-sheet-layer/{}", layer.id))
            .pin(None, Some(margin), Some(margin), Some(margin))
            .w(sheet_w)
            .origin(0.0, 0.5)
            .offset(offset_x, 0.0)
            .offset_motion(SHEET_STACK_SPRING)
            .scale(scale)
            .scale_motion(SHEET_STACK_SPRING)
            .transition(sheet_transition)
            .transition_motion(SHEET_ENTER_SPRING, SHEET_EXIT_SPRING)
            .radius(radius)
            .clip_rounded(radius)
            .fill(c.bg_base)
            .hit();
        if !docked {
            card = card.border(1.0, if is_top { c.border_weak } else { c.border_muted });
        }

        if is_top {
            let sheet_inner = render_top_sheet_contents(
                s,
                layer,
                slots,
                depth,
                back_label.clone(),
                sheet_w,
                k,
            );
            // Hold the live body fully opaque for the first ~210ms if another sheet pushes over
            // this layer so the receding card keeps its real content intact while the veil fades
            // over it and the new top sheet glides across from the right.
            let top_body = col()
                .key("master-sheet-top")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .paint_order(0)
                .mount_whole()
                .transition(Transition::opacity().fade_last(0.25))
                .transition_motion(Anim::INSTANT, Curve::tween(0.28, Easing::LINEAR))
                .child(sheet_inner);
            card = card.child(top_body);
        }

        // Persistent receding cover painted strictly above `master-sheet-top` (paint_order 1):
        // transparent on the foreground sheet, smoothly veiling the card as it glides left into
        // the stack and dissolving quickly as it glides back forward on pop.
        let veil_fill = if dark {
            if levels_below <= 1 {
                c.bg_deep
            } else {
                c.bg_base
            }
        } else if levels_below <= 1 {
            c.layer_02
        } else {
            c.layer_03
        };
        let veil = el()
            .key(format!("master-sheet-veil/{}", layer.id))
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .paint_order(1)
            .fill(veil_fill)
            .opacity(if is_top { 0.0 } else { 1.0 })
            .opacity_motion(if is_top {
                Curve::tween(0.15, Easing::EASE_OUT)
            } else {
                Curve::tween(0.18, Easing::EASE_OUT)
            })
            .transition(Transition::none())
            .inert()
            .a11y_hidden();
        card = card.child(veil);

        if !is_top && !docked {
            let under_title = match &layer.kind {
                MasterSheetKind::Thread {
                    env_id, thread_id, ..
                } => s
                    .thread_in_env(env_id, thread_id)
                    .map(|t| single_line_title(&t.title))
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| "Thread".to_owned()),
                MasterSheetKind::PullRequest { number, .. } => format!("PR #{number}"),
                MasterSheetKind::Recap => "Morning recap".to_owned(),
                MasterSheetKind::CustomEvent { event_id } => s
                    .custom_hub_event(event_id)
                    .map_or_else(|| "Event".to_owned(), |ev| ev.title.clone()),
            };
            let keep_len = idx + 1;
            // Strictly sized to the exposed peeking left strip so empty clicks inside higher
            // sheets can never fall through to pop the stack, while keeping the strip's center
            // completely unoccluded for both pointer clicks and automated tests.
            let strip_w = (peek_step / scale).ceil() + 2.0;
            let peek_strip = el()
                .key(format!("master-sheet-under/{idx}"))
                .role("button")
                .label(format!("Return to {under_title}"))
                .pin(Some(0.0), Some(0.0), None, Some(0.0))
                .w(strip_w)
                .paint_order(2)
                .hover_fill(if dark {
                    Color::WHITE.alpha(0.06)
                } else {
                    Color::BLACK.alpha(0.05)
                })
                .transition(Transition::none())
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.pop_master_sheet_to(keep_len);
                    s.focus_active_master_composer_in_window(tx);
                });
            card = card.child(peek_strip);
        }

        out.push(if docked { card } else { elevate_overlay(card, k) });
    }

    out
}

#[allow(clippy::too_many_arguments)]
fn render_top_sheet_contents(
    s: &AppState,
    top: &MasterSheetLayer,
    slots: &[NeedsYouSlot],
    depth: usize,
    back_label: String,
    sheet_w: f32,
    k: &Kit,
) -> El {
    let c = &k.c;
    match &top.kind {
        MasterSheetKind::CustomEvent { event_id } => {
            custom_event_sheet(s, event_id, back_label, k)
        }
        MasterSheetKind::Recap => {
            let notice = s.recaps.notice.as_ref();
            let headline = if notice.is_some_and(|n| n.weekly) {
                "Weekly & daily recap".to_owned()
            } else {
                "Daily recap".to_owned()
            };
            let kind = if notice.is_some_and(|n| n.weekly) {
                crate::app::RecapKind::Weekly
            } else {
                crate::app::RecapKind::Daily
            };
            let header = row()
                .w_full()
                .h(44.0)
                .px(12.0)
                .gap(8.0)
                .center_y()
                .shrink_by(0.0)
                .fill(c.layer_01)
                .child(
                    small_button("master-sheet-back", back_label, ButtonVariant::Ghost)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            s.pop_master_sheet();
                            s.focus_active_master_composer_in_window(tx);
                        })
                        .build(k),
                )
                .child(icon(&ICON_SPARK, 13.0).color(c.text_accent))
                .child(
                    text(headline.clone())
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.ui_medium)
                        .color(c.text_strong)
                        .truncate(),
                )
                .child(icon_tooltip(
                    small_button("", "✕", ButtonVariant::Ghost)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            s.pop_master_sheet();
                            s.focus_active_master_composer_in_window(tx);
                        })
                        .build(k),
                    "master-sheet-close",
                    "Close sheet",
                    Some("Esc"),
                    Placement::Bottom,
                ));
            col()
                .key("master-sheet-recap")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .transition(Transition::none())
                .mount_whole()
                .child(header)
                .child(h_hairline(k).key("master-sheet-header-div"))
                .child(
                    col()
                        .w_full()
                        .grow(1.0)
                        .px(18.0)
                        .py(18.0)
                        .gap(12.0)
                        .child(text(headline).font(k.ty.ui_medium).color(c.text_strong))
                        .child(
                            text("Review yesterday's completed work, active pull requests, and time split without leaving Hub.")
                                .font(k.ty.small)
                                .color(c.text_muted)
                                .wrap(),
                        )
                        .child(
                            small_button(
                                "master-sheet-recap-open",
                                "Open full recap",
                                ButtonVariant::Contrast,
                            )
                            .on_press(move |s: &mut AppState| {
                                s.open_modal(crate::app::ActiveModal::Recap(kind));
                            })
                            .build(k),
                        ),
                )
        }
        MasterSheetKind::PullRequest {
            env_id,
            thread_id,
            pr_key,
            repository,
            number,
            ..
        } => {
            let cur_env = norm_env_id(env_id);
            let owner_thread = thread_id
                .as_deref()
                .and_then(|tid| s.thread_in_env(&cur_env, tid));
            let resolved_pr = top.pr.as_deref().cloned().unwrap_or_else(|| {
                crate::protocol::ResolvedThreadPr {
                    project_id: owner_thread
                        .map(|t| t.project_id.clone())
                        .unwrap_or_default(),
                    host: Some("github.com".to_owned()),
                    repository: repository.clone(),
                    number: *number,
                    url: format!("https://github.com/{repository}/pull/{number}"),
                    state: None,
                    is_draft: false,
                    title: None,
                    head_branch: None,
                    base_branch: None,
                    checks_state: None,
                    review_decision: None,
                    mergeability: None,
                    rebase_required: None,
                    additions: None,
                    deletions: None,
                }
            });
            let (pr_icon, pr_color, _) =
                crate::ui::timeline::pr_health_visual(s, owner_thread, &resolved_pr, k);
            let active_title = s
                .active_pr_view
                .as_ref()
                .filter(|v| v.key.eq_ignore_ascii_case(pr_key))
                .map(crate::ui::pr_detail_view::view_title)
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    resolved_pr
                        .title
                        .as_deref()
                        .map(str::trim)
                        .filter(|t| !t.is_empty())
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| repository.clone());
            let open_env = cur_env.clone();
            let open_pr = resolved_pr.clone();
            let header = row()
                .w_full()
                .h(44.0)
                .px(12.0)
                .gap(8.0)
                .center_y()
                .shrink_by(0.0)
                .fill(c.layer_01)
                .child(
                    small_button("master-sheet-back", back_label, ButtonVariant::Ghost)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            s.pop_master_sheet();
                            s.focus_active_master_composer_in_window(tx);
                        })
                        .build(k),
                )
                .child(icon(pr_icon, 13.5).color(pr_color).shrink_by(0.0))
                .child(
                    text(format!("#{number}"))
                        .font(k.ty.small_medium.mono())
                        .color(pr_color)
                        .nowrap(),
                )
                .child(
                    text(active_title)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.ui_medium)
                        .color(c.text_strong)
                        .truncate(),
                )
                .child(icon_tooltip(
                    small_button("", "↗", ButtonVariant::Ghost)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.open_full_pr_from_master(&open_env, open_pr.clone(), tx);
                        })
                        .build(k),
                    "master-sheet-open",
                    "Open full pull request",
                    None,
                    Placement::Bottom,
                ))
                .child(icon_tooltip(
                    small_button("", "✕", ButtonVariant::Ghost)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            s.pop_master_sheet();
                            s.focus_active_master_composer_in_window(tx);
                        })
                        .build(k),
                    "master-sheet-close",
                    "Close sheet",
                    Some("Esc"),
                    Placement::Bottom,
                ));
            let body = s
                .active_pr_view
                .as_ref()
                .map(|view| {
                    crate::ui::pr_detail_view::pr_detail_view(
                        s,
                        view,
                        crate::ui::pr_detail_view::PrDetailHost::Sheet,
                        sheet_w,
                        k,
                    )
                })
                .unwrap_or_else(|| {
                    centered_status(
                        Some(loading_spinner(13.0, c.text_muted)),
                        "Loading pull request…",
                        None,
                        None,
                        k,
                    )
                });
            col()
                .key(format!("master-sheet-pr/{env_id}/{pr_key}"))
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .transition(Transition::none())
                .mount_whole()
                .child(header)
                .child(h_hairline(k).key("master-sheet-header-div"))
                .child(col().w_full().grow(1.0).min_h(0.0).child(body))
        }
        MasterSheetKind::Thread {
            env_id,
            thread_id,
            show_diff,
        } => {
            let is_diff = *show_diff;
            let thr = s.thread_in_env(env_id, thread_id);
            let title = thr
                .map(|t| single_line_title(&t.title))
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "Thread".to_owned());
            let proj = thr
                .map(|t| s.project_title_in_env(env_id, &t.project_id))
                .filter(|p| !p.is_empty());
            let env_label = s.env_label_for(env_id);
            let is_remote = norm_env_id(&s.environment.environment_id) != norm_env_id(env_id);
            let active_run = thr
                .and_then(|t| t.active_run_id.as_deref())
                .filter(|id| !id.is_empty())
                .is_some();
            let busy = thr.is_some_and(ThreadShell::is_working_or_waiting);
            let waiting = thr.is_some_and(ThreadShell::is_waiting_on_user);
            let dot_col = if waiting {
                c.warning.fg
            } else if busy {
                c.text_accent
            } else {
                c.success.fg
            };

            let targets = s.master_triage_targets();
            let cur_env = norm_env_id(env_id);
            let cur_idx = targets
                .iter()
                .position(|(e, t, _)| e == &cur_env && t == thread_id);
            let show_steppers = depth == 1 && targets.len() >= 2 && cur_idx.is_some();
            let has_prev = cur_idx.is_some_and(|i| i > 0);
            let has_next = cur_idx.is_some_and(|i| i + 1 < targets.len());

            let t_env = env_id.clone();
            let t_tid = thread_id.clone();
            let d_env = env_id.clone();
            let d_tid = thread_id.clone();
            let a_env = env_id.clone();
            let a_tid = thread_id.clone();
            let a_title = title.clone();
            let o_env = env_id.clone();
            let o_tid = thread_id.clone();

            let mut header = row()
                .w_full()
                .h(44.0)
                .px(12.0)
                .gap(6.0)
                .center_y()
                .shrink_by(0.0)
                .fill(c.layer_01)
                .child(
                    small_button("master-sheet-back", back_label, ButtonVariant::Ghost)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            s.pop_master_sheet();
                            s.focus_active_master_composer_in_window(tx);
                        })
                        .build(k),
                )
                .child(status_dot(dot_col))
                .child(
                    text(title.clone())
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.ui_medium)
                        .color(c.text_strong)
                        .truncate(),
                );

            if let Some(p) = proj {
                header = header.child(chip_pill(p, c.text_muted, c.layer_02, k));
            }
            if is_remote {
                header = header.child(chip_pill(
                    env_label,
                    c.text_accent,
                    c.bg_accent.alpha(0.14),
                    k,
                ));
            }
            if depth >= 2 {
                header = header.child(chip_pill(
                    format!("Layer {depth}"),
                    c.text_accent,
                    c.bg_accent.alpha(0.14),
                    k,
                ));
            }

            let diff_stats = (!is_remote)
                .then(|| s.thread_diff_stats_in_env(env_id, thread_id))
                .flatten();
            if !is_remote && (is_diff || diff_stats.is_some()) {
                let mut diff_btn = row()
                    .key("master-sheet-diff-toggle")
                    .role("button")
                    .tab_stop(k)
                    .label(if is_diff {
                        "Return to thread chat"
                    } else {
                        "View thread diff"
                    })
                    .h(24.0)
                    .px(8.0)
                    .gap(4.0)
                    .radius(6.0)
                    .center_y()
                    .shrink_by(0.0)
                    .cursor(Cursor::Pointer)
                    .fill(if is_diff {
                        c.bg_accent.alpha(0.16)
                    } else {
                        c.layer_02
                    })
                    .border(
                        1.0,
                        if is_diff {
                            c.bg_accent.alpha(0.45)
                        } else {
                            c.border_weak
                        },
                    )
                    .hover_fill(if is_diff {
                        c.bg_accent.alpha(0.22)
                    } else {
                        c.layer_03
                    })
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        if is_diff {
                            s.master_peek_thread(t_env.clone(), t_tid.clone());
                        } else {
                            s.master_peek_diff(d_env.clone(), d_tid.clone());
                        }
                        s.focus_active_master_composer_in_window(tx);
                    });
                if is_diff {
                    diff_btn = diff_btn.child(
                        text("← Chat")
                            .font(k.ty.small_medium)
                            .color(c.text_accent)
                            .nowrap(),
                    );
                } else if let Some((adds, dels)) = diff_stats {
                    if adds > 0 {
                        diff_btn = diff_btn.child(
                            text(format!("+{adds}"))
                                .font(k.ty.small_medium)
                                .color(c.success.fg)
                                .nowrap(),
                        );
                    }
                    if dels > 0 {
                        diff_btn = diff_btn.child(
                            text(format!("-{dels}"))
                                .font(k.ty.small_medium)
                                .color(c.danger.fg)
                                .nowrap(),
                        );
                    }
                }
                header = header.child(diff_btn);
            }

            if !is_remote && !is_diff {
                let details_shown = s.thread_card_shown();
                header = header.child(icon_tooltip(
                    row()
                        .role("button")
                        .tab_stop(k)
                        .label("Toggle thread details")
                        .size(26.0, 24.0)
                        .center()
                        .radius(6.0)
                        .shrink_by(0.0)
                        .cursor(Cursor::Pointer)
                        .fill(if details_shown {
                            c.bg_accent.alpha(0.16)
                        } else {
                            c.layer_02
                        })
                        .border(
                            1.0,
                            if details_shown {
                                c.bg_accent.alpha(0.45)
                            } else {
                                c.border_weak
                            },
                        )
                        .hover_fill(if details_shown {
                            c.bg_accent.alpha(0.22)
                        } else {
                            c.layer_03
                        })
                        .on_press(|s: &mut AppState| {
                            s.toggle_thread_workspace_card();
                        })
                        .child(icon(&ICON_DOCK_CARD, 13.0).color(if details_shown {
                            c.text_accent
                        } else {
                            c.icon_muted
                        })),
                    "master-sheet-details-toggle",
                    "Toggle thread details",
                    Some("⇧⌘B"),
                    Placement::Bottom,
                ));
            }

            if show_steppers {
                let prev_btn = Button::new("‹")
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Outline)
                    .disabled(!has_prev)
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        if s.step_master_peek(-1).is_some() {
                            s.focus_active_master_composer_in_window(tx);
                        }
                    });
                let next_btn = Button::new("›")
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Outline)
                    .disabled(!has_next)
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        if s.step_master_peek(1).is_some() {
                            s.focus_active_master_composer_in_window(tx);
                        }
                    });
                header = header
                    .child(icon_tooltip(
                        prev_btn.build(k),
                        "master-sheet-prev",
                        "Previous card",
                        Some("K"),
                        Placement::Bottom,
                    ))
                    .child(icon_tooltip(
                        next_btn.build(k),
                        "master-sheet-next",
                        "Next card",
                        Some("J"),
                        Placement::Bottom,
                    ));
            }

            let is_settled = thr.is_some_and(ThreadShell::is_settled);
            let is_snoozed = thr.is_some_and(ThreadShell::is_snoozed);
            let can_snooze = thr.is_some_and(|t| s.can_snooze_thread_in_env(env_id, t));
            let is_unread = thr.is_some_and(|t| s.is_hub_thread_unread(env_id, t));
            let can_toggle_unread = thr.is_some_and(|t| s.can_toggle_hub_thread_unread(env_id, t));
            if can_toggle_unread {
                let u_env = env_id.clone();
                let u_tid = thread_id.clone();
                let compact_unread = sheet_w < 680.0;
                let unread_tip = if is_unread {
                    "Mark thread read"
                } else {
                    "Mark thread unread"
                };
                let unread_icon = if is_unread {
                    &ICON_MAIL_OPEN
                } else {
                    &ICON_MAIL
                };
                let mut unread_btn = row()
                    .role("button")
                    .tab_stop(k)
                    .label(unread_tip)
                    .h(24.0)
                    .radius(6.0)
                    .shrink_by(0.0)
                    .cursor(Cursor::Pointer)
                    .fill(if is_unread {
                        c.bg_accent.alpha(0.16)
                    } else {
                        c.layer_02
                    })
                    .border(
                        1.0,
                        if is_unread {
                            c.bg_accent.alpha(0.45)
                        } else {
                            c.border_weak
                        },
                    )
                    .hover_fill(if is_unread {
                        c.bg_accent.alpha(0.22)
                    } else {
                        c.layer_03
                    })
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        let _ = s.toggle_hub_thread_unread(&u_env, &u_tid);
                        s.focus_active_master_composer_in_window(tx);
                    });
                if compact_unread {
                    unread_btn = unread_btn
                        .w(26.0)
                        .center()
                        .child(icon(unread_icon, 12.5).color(if is_unread {
                            c.text_accent
                        } else {
                            c.text_muted
                        }));
                } else {
                    unread_btn = unread_btn
                        .px(8.0)
                        .gap(5.0)
                        .center_y()
                        .child(icon(unread_icon, 11.5).color(if is_unread {
                            c.text_accent
                        } else {
                            c.text_muted
                        }))
                        .child(
                            text(if is_unread { "Mark read" } else { "Mark unread" })
                                .font(k.ty.small_medium)
                                .color(if is_unread {
                                    c.text_accent
                                } else {
                                    c.text_base
                                })
                                .nowrap(),
                        );
                }
                header = header.child(icon_tooltip(
                    unread_btn,
                    "master-sheet-unread",
                    unread_tip,
                    Some("⇧⌘U"),
                    Placement::Bottom,
                ));
            }
            let sheet_snooze_open = s
                .master_feed
                .snooze_menu_target
                .as_ref()
                .is_some_and(|(se, st)| se == &cur_env && st == thread_id);
            if is_snoozed {
                let w_env = env_id.clone();
                let w_tid = thread_id.clone();
                let wake_btn = row()
                    .role("button")
                    .tab_stop(k)
                    .label("Wake thread")
                    .h(24.0)
                    .px(8.0)
                    .gap(5.0)
                    .radius(6.0)
                    .center_y()
                    .shrink_by(0.0)
                    .cursor(Cursor::Pointer)
                    .fill(c.layer_02)
                    .border(1.0, c.border_weak)
                    .hover_fill(c.layer_03)
                    .on_press(move |s: &mut AppState| s.unsnooze_from_master(&w_env, &w_tid))
                    .child(icon(&ICON_ALARM_OFF, 11.5).color(c.text_base))
                    .child(
                        text("Wake")
                            .font(k.ty.small_medium)
                            .color(c.text_base)
                            .nowrap(),
                    );
                header = header.child(icon_tooltip(
                    wake_btn,
                    "master-sheet-wake",
                    "Wake thread",
                    None,
                    Placement::Bottom,
                ));
            } else if can_snooze {
                let z_env = env_id.clone();
                let z_tid = thread_id.clone();
                let snooze_btn = row()
                    .role("button")
                    .tab_stop(k)
                    .label("Snooze thread")
                    .h(24.0)
                    .px(8.0)
                    .gap(5.0)
                    .radius(6.0)
                    .center_y()
                    .shrink_by(0.0)
                    .cursor(Cursor::Pointer)
                    .fill(if sheet_snooze_open {
                        c.bg_accent.alpha(0.16)
                    } else {
                        c.layer_02
                    })
                    .border(
                        1.0,
                        if sheet_snooze_open {
                            c.bg_accent.alpha(0.45)
                        } else {
                            c.border_weak
                        },
                    )
                    .hover_fill(if sheet_snooze_open {
                        c.bg_accent.alpha(0.22)
                    } else {
                        c.layer_03
                    })
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        crate::ui::native_menus::open_master_snooze_menu(
                            s,
                            z_env.clone(),
                            z_tid.clone(),
                            "master-sheet-snooze".to_owned(),
                            true,
                            true,
                            tx,
                        );
                    })
                    .child(icon(&ICON_ALARM_CLOCK, 11.5).color(if sheet_snooze_open {
                        c.text_accent
                    } else {
                        c.text_muted
                    }))
                    .child(
                        text("Snooze")
                            .font(k.ty.small_medium)
                            .color(if sheet_snooze_open {
                                c.text_accent
                            } else {
                                c.text_base
                            })
                            .nowrap(),
                    );
                header = header.child(icon_tooltip(
                    snooze_btn,
                    "master-sheet-snooze",
                    "Snooze thread",
                    Some("S"),
                    Placement::Bottom,
                ));
            }
            let settle_label = if depth == 1 && has_next {
                "✓ Settle & Next"
            } else {
                "✓ Settle"
            };
            let settle_tip = if depth == 1 && has_next {
                "Settle and open next card"
            } else {
                "Settle thread"
            };
            if !is_settled {
                let settle_btn = small_button("", settle_label, ButtonVariant::Outline)
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        s.settle_and_advance_master_sheet();
                        s.focus_active_master_composer_in_window(tx);
                    });
                header = header.child(icon_tooltip(
                    settle_btn.build(k),
                    "master-sheet-settle-next",
                    settle_tip,
                    Some("E"),
                    Placement::Bottom,
                ));
            }

            let open_btn = small_button("", "↗", ButtonVariant::Ghost)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.open_thread_from_master(&o_env, &o_tid, tx);
                });
            header = header
                .child(
                    small_button("master-sheet-ask", "Ask Hub", ButtonVariant::Outline)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.ask_master_about_thread(&a_env, &a_tid, a_title.clone());
                            s.close_all_master_sheets();
                            s.focus_active_master_composer_in_window(tx);
                        })
                        .build(k),
                )
                .child(icon_tooltip(
                    open_btn.build(k),
                    "master-sheet-open",
                    "Open full thread",
                    Some("↵"),
                    Placement::Bottom,
                ))
                .child(icon_tooltip(
                    small_button("", "✕", ButtonVariant::Ghost)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            s.pop_master_sheet();
                            s.focus_active_master_composer_in_window(tx);
                        })
                        .build(k),
                    "master-sheet-close",
                    "Close sheet",
                    Some("Esc"),
                    Placement::Bottom,
                ));

            let focused_env = norm_env_id(&s.environment.environment_id);
            let use_native_thread = focused_env == cur_env
                && s.selected_thread.as_deref() == Some(thread_id.as_str());

            // Focused-server threads render the 100% REAL native r3 `timeline::chat_workspace`
            // (full Markdown, syntax highlighting, tool calls, reasoning, inline approvals, and
            // full native composer) or `diff_view::diff_workspace` — zero custom thread view!
            if use_native_thread {
                let native_body = if is_diff {
                    crate::ui::diff_view::diff_workspace(s, k)
                } else {
                    timeline::chat_workspace(s, sheet_w, false, k)
                };
                let mode_body = col()
                    .key(if is_diff {
                        "master-sheet-mode/diff"
                    } else {
                        "master-sheet-mode/chat"
                    })
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .transition(Transition::none())
                    .mount_whole()
                    .child(native_body);
                return col()
                    .key(format!("master-sheet/{env_id}/{thread_id}"))
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .transition(Transition::none())
                    .mount_whole()
                    .child(header)
                    .child(h_hairline(k).key("master-sheet-header-div"))
                    .child(mode_body);
            }

            // Remote-server (or HUD popout) threads still use native r3 timeline Markdown/tool
            // rendering via `append_timeline_items_plain` + direct reply composer (never raw text).
            let sheet_attention: Vec<&AttentionItem> = slots
                .iter()
                .filter_map(|sl| match sl {
                    NeedsYouSlot::Live(item)
                        if norm_env_id(item.resolved_env_id(&focused_env)) == cur_env
                            && item.thread_id == *thread_id =>
                    {
                        Some(item)
                    }
                    _ => None,
                })
                .collect();

            let body_w = (sheet_w - 32.0).max(240.0);
            let content = if is_diff {
                let diff_raw = (focused_env == cur_env)
                    .then(|| s.thread_diffs.get(thread_id))
                    .flatten();
                let mut dcol = col()
                    .key("master-sheet-diff-scroll")
                    .w_full()
                    .px(14.0)
                    .py(12.0)
                    .gap(8.0);
                if let Some(patch) = diff_raw {
                    let preview: String = patch.lines().take(200).collect::<Vec<_>>().join("\n");
                    dcol = dcol.child(
                        col()
                            .w_full()
                            .min_w(0.0)
                            .px(10.0)
                            .py(10.0)
                            .radius(k.radius.sm)
                            .fill(c.bg_deep)
                            .border(1.0, c.border_weak)
                            .child(
                                text(if preview.trim().is_empty() {
                                    "No file changes yet.".to_owned()
                                } else {
                                    preview
                                })
                                .w_full()
                                .min_w(0.0)
                                .font(k.ty.small.mono())
                                .color(c.text_base)
                                .wrap_anywhere()
                                .selectable(true),
                            ),
                    );
                } else {
                    dcol = dcol.child(
                        text("Diff view is available after opening this remote thread.")
                            .font(k.ty.small)
                            .color(c.text_muted)
                            .wrap(),
                    );
                }
                scroll_pane(
                    "master-sheet-diff-area",
                    "master-sheet-diff-scroll",
                    dcol.scroll(ScrollSpec { stick_bottom: false }),
                    k,
                )
            } else {
                let items = s.timeline_slice_in_env(env_id, thread_id);
                let body = if items.is_empty() {
                    let loading = s
                        .master_feed
                        .prefetch_in_flight
                        .contains(&(cur_env.clone(), thread_id.clone()));
                    centered_status(
                        loading.then(|| loading_spinner(13.0, c.text_muted)),
                        if loading {
                            "Loading thread…"
                        } else {
                            "No messages loaded yet"
                        },
                        None,
                        None,
                        k,
                    )
                } else {
                    let chat_k = timeline::chat_kit(s, k);
                    let feed = col()
                        .w_full()
                        .min_w(0.0)
                        .gap(timeline::message_gap(s).min(10.0));
                    timeline::append_timeline_items_plain(
                        feed,
                        s,
                        items,
                        thr,
                        Some(env_id),
                        body_w,
                        true,
                        &chat_k,
                    )
                };
                let mut scroll_col = col()
                    .key("master-sheet-scroll")
                    .w_full()
                    .px(16.0)
                    .py(14.0)
                    .gap(10.0)
                    .scroll(ScrollSpec { stick_bottom: true })
                    .scroll_anchor();
                for att in sheet_attention {
                    scroll_col = scroll_col.child(render_needs_you_card(s, att, true, true, k));
                }
                scroll_col = scroll_col.child(body);
                scroll_pane("master-sheet-scroll-area", "master-sheet-scroll", scroll_col, k)
            };

            let input_k = flush_textarea_kit(k);
            let reply_area = TextArea::new(&top.reply_input)
                .plain()
                .width(None)
                .placeholder(format!("Reply directly to {title}…"))
                .auto_grow(1, 5)
                .max_height(120.0)
                .scroll_bar(true)
                .on_edit(|s: &mut AppState| s.master_feed.top_sheet_reply_edit_mut())
                .on_key_preview(move |s: &mut AppState, ev, tx| {
                    if ev.is_command('[') && !ev.mods.shift && !ev.mods.alt {
                        s.navigate_back_in_window(tx);
                        return true;
                    }
                    if ev.is_command(']') && !ev.mods.shift && !ev.mods.alt {
                        s.navigate_forward_in_window(tx);
                        return true;
                    }
                    if ev.key == Key::Escape
                        && s.master_feed
                            .sheet_stack
                            .last()
                            .is_none_or(|layer| layer.reply_input.preedit().is_none())
                    {
                        return crate::app::handle_key(s, ev, tx);
                    }
                    false
                })
                .on_submit(|s: &mut AppState, _| {
                    s.submit_master_sheet_reply();
                })
                .build(&input_k)
                .grow(1.0)
                .min_w(0.0)
                .key("master-sheet-reply-input");

            let can_send = !top.reply_input.text.trim().is_empty() && s.can_operate_in_env(env_id);
            let reply_focused = top.reply_input.focused;

            let reply_field = row()
                .grow(1.0)
                .min_w(0.0)
                .px(10.0)
                .py(4.0)
                .gap(8.0)
                .items_start()
                .radius(k.radius.md)
                .fill(c.bg_deep)
                .border(
                    1.0,
                    if reply_focused {
                        c.border_strong
                    } else {
                        c.border_weak
                    },
                )
                .child(reply_area);

            let composer_row = row()
                .key("master-sheet-reply-composer")
                .w_full()
                .px(12.0)
                .py(9.0)
                .gap(8.0)
                .center_y()
                .shrink_by(0.0)
                .fill(c.layer_01)
                .child(reply_field)
                .children(active_run.then(|| {
                    small_button(
                        "master-sheet-reply-steer",
                        if top.steer { "Steer" } else { "Queue" },
                        ButtonVariant::Outline,
                    )
                    .on_press(|s: &mut AppState| {
                        if let Some(layer) = s.master_feed.sheet_stack.last_mut() {
                            layer.steer = !layer.steer;
                            s.master_feed.bump();
                        }
                    })
                    .build(k)
                }))
                .child(
                    Button::new("Send")
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Contrast)
                        .disabled(!can_send)
                        .on_press(|s: &mut AppState| {
                            s.submit_master_sheet_reply();
                        })
                        .build(k)
                        .key("master-sheet-reply-send"),
                );

            let mode_content = col()
                .key(if is_diff {
                    "master-sheet-mode/diff"
                } else {
                    "master-sheet-mode/chat"
                })
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .transition(Transition::none())
                .mount_whole()
                .child(content);

            col()
                .key(format!("master-sheet/{env_id}/{thread_id}"))
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .transition(Transition::none())
                .mount_whole()
                .child(header)
                .child(h_hairline(k).key("master-sheet-header-div"))
                .child(mode_content)
                .child(h_hairline(k).key("master-sheet-composer-div"))
                .child(composer_row)
        }
    }
}

/// On-demand composer banner mounted above Master's composer ONLY when `↪ Reply` is active.
/// In `Master` and `NewWork` modes (where New Work opens its dedicated Draft-Hero-style popup)
/// this returns `None` so Hub's composer stays zero-chrome.
fn master_composer_banner(s: &AppState, k: &Kit) -> Option<El> {
    let c = &k.c;
    match &s.master_feed.composer_mode {
        MasterComposerMode::Master | MasterComposerMode::NewWork(_) => None,
        MasterComposerMode::ReplyThread(target) => {
            let env_label = s.env_label_for(&target.env_id);
            let can_steer = target.active_run_id.is_some();
            Some(
                row()
                    .key("master-reply-banner")
                    .w_full()
                    .px(9.0)
                    .py(5.0)
                    .gap(8.0)
                    .radius(7.0)
                    .center_y()
                    .fill(c.success.fg.alpha(0.11))
                    .border(1.0, c.success.fg.alpha(0.32))
                    .child(
                        text(format!("Replying directly to {} · {env_label}", target.title))
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .font(k.ty.small_medium)
                            .color(c.text_strong)
                            .truncate(),
                    )
                    .children(can_steer.then(|| {
                        small_button(
                            "master-reply-steer-toggle",
                            if target.steer {
                                "Steer active run"
                            } else {
                                "Queue after run"
                            },
                            ButtonVariant::Outline,
                        )
                        .on_press(|s: &mut AppState| {
                            if let MasterComposerMode::ReplyThread(ref mut t) =
                                s.master_feed.composer_mode
                            {
                                t.steer = !t.steer;
                            }
                            s.master_feed.bump();
                        })
                        .build(k)
                    }))
                    .child(
                        small_button("master-reply-cancel", "✕", ButtonVariant::Ghost)
                            .on_press(|s: &mut AppState| s.reset_master_composer_mode())
                            .build(k),
                    ),
            )
        }
    }
}

/// Whose rows the stream shows: everyone's, the agents', or those of one source of events.
/// Sticky Hub toolbar sitting above the pinned Action Deck and scrollable stream: source filter
/// chips (`Everything`, `Agents`, custom sources) on the left, and always-reachable density /
/// visibility / repo-grouping controls (`1-line read`, `Hide read`, `Clear read`, `Feed | By repo`)
/// on the right so they never scroll off the top of the viewport.
fn hub_from_bar(
    s: &AppState,
    clearable_read_count: usize,
    clearable_read_ids: Vec<String>,
    has_any_repo_choice: bool,
    content_w: f32,
    k: &Kit,
) -> El {
    let c = &k.c;
    let narrow = content_w < ROW_NARROW_W;
    let current = s.hub_from();
    let mut choices = vec![
        ("everything".to_owned(), "Everything".to_owned(), HubFrom::Everything),
        ("agents".to_owned(), "Agents".to_owned(), HubFrom::Agents),
    ];
    choices.extend(s.hub_sources().into_iter().map(|(source, _)| {
        (format!("source/{source}"), source_label(&source), HubFrom::Source(source))
    }));
    let chips = choices.into_iter().map(|(name, label, from)| {
        let is_on = from == current;
        row()
            .key(format!("hub-from-item/{name}"))
            .role("radio")
            .checked(is_on)
            .tab_stop(k)
            .label(format!("Show {label}"))
            .h(22.0)
            .px(8.0)
            .radius(11.0)
            .center()
            .shrink_by(0.0)
            .cursor(Cursor::Pointer)
            .fill(if is_on { c.layer_03 } else { Color::TRANSPARENT })
            .hover_fill(if is_on { c.layer_03 } else { c.layer_02 })
            .on_press(move |s: &mut AppState| s.set_hub_from(from.clone()))
            .child(
                text(label)
                    .font(k.ty.small_medium)
                    .color(if is_on { c.text_strong } else { c.text_muted })
                    .nowrap(),
            )
    });

    let compact_read = s.hub_compact_read_rows();
    let hide_read = s.master_feed.hide_read_rows;
    let by_repo = s.master_feed.group_by_repo;
    let show_undo_clear = !s.master_feed.last_cleared_read_ids.is_empty();

    let mut controls = row()
        .key("hub-filter-controls")
        .gap(5.0)
        .center_y()
        .flex_wrap()
        .shrink_by(0.0);

    controls = controls.child(
        row()
            .key("hub-read-compact")
            .role("button")
            .tab_stop(k)
            .label(if compact_read {
                "1-line read rows enabled"
            } else {
                "1-line read rows disabled"
            })
            .h(20.0)
            .px(7.0)
            .radius(5.0)
            .center()
            .shrink_by(0.0)
            .cursor(Cursor::Pointer)
            .fill(if compact_read {
                c.bg_accent.alpha(0.14)
            } else {
                Color::TRANSPARENT
            })
            .border(
                1.0,
                if compact_read {
                    c.bg_accent.alpha(0.32)
                } else {
                    Color::TRANSPARENT
                },
            )
            .hover_fill(if compact_read {
                c.bg_accent.alpha(0.22)
            } else {
                c.layer_02
            })
            .on_press(|s: &mut AppState| s.toggle_hub_compact_read_rows())
            .child(
                text(if narrow {
                    "1-line"
                } else if compact_read {
                    "1-line read: On"
                } else {
                    "1-line read: Off"
                })
                .font(k.ty.small_medium)
                .color(if compact_read {
                    c.text_accent
                } else {
                    c.text_muted
                })
                .nowrap(),
            ),
    );

    if clearable_read_count > 0 || hide_read {
        let hide_lbl = if hide_read {
            if narrow {
                format!("Show ({clearable_read_count})")
            } else {
                format!("Show read ({clearable_read_count})")
            }
        } else if narrow {
            format!("Hide ({clearable_read_count})")
        } else {
            format!("Hide read ({clearable_read_count})")
        };
        controls = controls.child(
            row()
                .key("hub-read-hide")
                .role("button")
                .tab_stop(k)
                .label(hide_lbl.clone())
                .h(20.0)
                .px(7.0)
                .radius(5.0)
                .center()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .fill(if hide_read {
                    c.bg_accent.alpha(0.14)
                } else {
                    Color::TRANSPARENT
                })
                .border(
                    1.0,
                    if hide_read {
                        c.bg_accent.alpha(0.32)
                    } else {
                        Color::TRANSPARENT
                    },
                )
                .hover_fill(if hide_read {
                    c.bg_accent.alpha(0.22)
                } else {
                    c.layer_02
                })
                .on_press(|s: &mut AppState| s.master_feed.toggle_hide_read_rows())
                .child(
                    text(hide_lbl)
                        .font(k.ty.small_medium)
                        .color(if hide_read {
                            c.text_accent
                        } else {
                            c.text_muted
                        })
                        .nowrap(),
                ),
        );
    }

    if clearable_read_count > 0 && !clearable_read_ids.is_empty() {
        let clear_lbl = if narrow {
            format!("Clear ({clearable_read_count})")
        } else {
            format!("Clear {clearable_read_count} read")
        };
        controls = controls.child(
            row()
                .key("hub-clear-read")
                .role("button")
                .tab_stop(k)
                .label(format!("Clear {clearable_read_count} read"))
                .h(20.0)
                .px(7.0)
                .radius(5.0)
                .center()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .hover_fill(c.layer_02)
                .on_press(move |s: &mut AppState| {
                    s.clear_read_master_entries(&clearable_read_ids);
                })
                .child(
                    text(clear_lbl)
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .nowrap(),
                ),
        );
    }

    if show_undo_clear {
        controls = controls.child(
            row()
                .key("master-undo-clear-read")
                .role("button")
                .tab_stop(k)
                .label("Undo clear read")
                .h(20.0)
                .px(7.0)
                .radius(5.0)
                .center()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .fill(c.bg_accent.alpha(0.12))
                .hover_fill(c.bg_accent.alpha(0.20))
                .on_press(|s: &mut AppState| {
                    let _ = s.undo_clear_read_master_entries();
                })
                .child(
                    text("Undo clear")
                        .font(k.ty.small_medium)
                        .color(c.text_accent)
                        .nowrap(),
                ),
        );
    }

    if has_any_repo_choice {
        let mode_btn = |key: &'static str, lbl: &'static str, active: bool, target: bool| {
            row()
                .key(key)
                .role("button")
                .tab_stop(k)
                .label(format!("View {lbl}"))
                .h(18.0)
                .px(6.0)
                .radius(4.0)
                .center()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .fill(if active { c.layer_03 } else { Color::TRANSPARENT })
                .hover_fill(if active { c.layer_03 } else { c.layer_02 })
                .on_press(move |s: &mut AppState| s.master_feed.set_group_by_repo(target))
                .child(
                    text(lbl)
                        .font(k.ty.small_medium)
                        .color(if active { c.text_strong } else { c.text_faint })
                        .nowrap(),
                )
        };
        controls = controls.child(
            row()
                .px(2.0)
                .py(1.0)
                .gap(1.0)
                .radius(5.0)
                .center_y()
                .shrink_by(0.0)
                .fill(c.layer_01)
                .border(1.0, c.border_weak)
                .child(mode_btn("master-band-mode-feed", "Feed", !by_repo, false))
                .child(mode_btn("master-band-mode-repo", "By repo", by_repo, true)),
        );
    }

    col()
        .motion(Spring::NONE)
        .w_full()
        .px(16.0)
        .pt(8.0)
        .pb(4.0)
        .items_center()
        .shrink_by(0.0)
        .child(
        row()
            .key("hub-filter-bar")
            .w_full()
            .max_w(STREAM_MAX_W)
            .gap(6.0)
            .center_y()
            .flex_wrap()
            .child(
                row()
                    .key("hub-from")
                    .role("radiogroup")
                    .label("Show in Hub")
                    .gap(2.0)
                    .center_y()
                    .flex_wrap()
                    .children(chips),
            )
            .child(el().grow(1.0).min_w(4.0))
            .child(controls),
    )
}

/// The line that stays when the setup of GitHub was skipped, until it is closed too.
fn github_setup_banner(s: &AppState, k: &Kit) -> Option<El> {
    let c = &k.c;
    s.shows_github_setup_banner().then(|| {
        col().w_full().px(16.0).pt(8.0).items_center().shrink_by(0.0).child(
            row()
                .key("hub-github-banner")
                .w_full()
                .max_w(STREAM_MAX_W)
                .h(30.0)
                .pl(10.0)
                .pr(4.0)
                .gap(8.0)
                .radius(k.radius.sm)
                .center_y()
                .fill(c.layer_01)
                .child(icon(&ICON_PR, 12.0).color(c.text_muted))
                .child(
                    text("GitHub automations aren’t set up yet.")
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .truncate(),
                )
                .child(
                    small_button("hub-github-banner-setup", "Set up", ButtonVariant::Ghost)
                        .on_press(|s: &mut AppState| {
                            s.open_modal(crate::app::ActiveModal::GitHubOnboarding);
                        })
                        .build(k),
                )
                .child(
                    row()
                        .key("hub-github-banner-close")
                        .role("button")
                        .tab_stop(k)
                        .label("Hide this line")
                        .size(22.0, 22.0)
                        .radius(5.0)
                        .center()
                        .shrink_by(0.0)
                        .cursor(Cursor::Pointer)
                        .hover_fill(c.layer_02)
                        .on_press(|s: &mut AppState| s.hide_github_setup_banner())
                        .child(icon(&ICON_CLOSE, 10.0).color(c.text_faint)),
                ),
        )
    })
}

/// The levels as one line of choices. `None` is no rule: each event says it itself.
pub(crate) fn hub_route_choice(
    key: &str,
    picked: Option<HubRoute>,
    routes: &[Option<HubRoute>],
    on_pick: impl Fn(&mut AppState, Option<HubRoute>) + Clone + 'static,
    k: &Kit,
) -> El {
    let c = &k.c;
    row()
        .key(key.to_owned())
        .role("radiogroup")
        .px(2.0)
        .py(2.0)
        .gap(1.0)
        .radius(7.0)
        .center_y()
        .shrink_by(0.0)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .children(routes.iter().map(|&route| {
            let is_on = picked == route;
            let (label, name) = route.map_or(("As sent", "as-sent"), |r| (r.label(), r.name()));
            // Amber is for what needs the user, and nothing else.
            let (fg, fill) = match (is_on, route) {
                (true, Some(HubRoute::Decide)) => (c.warning.fg, c.warning.fg.alpha(0.16)),
                (true, _) => (c.text_strong, c.layer_03),
                (false, _) => (c.text_muted, Color::TRANSPARENT),
            };
            let on_pick = on_pick.clone();
            row()
                .key(format!("{key}/{name}"))
                .role("radio")
                .checked(is_on)
                .tab_stop(k)
                .label(label)
                .h(22.0)
                .px(8.0)
                .radius(5.0)
                .center()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .fill(fill)
                .hover_fill(if is_on { fill } else { c.layer_02 })
                .on_press(move |s: &mut AppState| on_pick(s, route))
                .child(text(label).font(k.ty.small_medium).color(fg).nowrap())
        }))
}

/// All that a custom event says, where events like it land from now on, and what to do with it.
fn custom_event_sheet(
    s: &AppState,
    event_id: &str,
    back_label: String,
    k: &Kit,
) -> El {
    let c = &k.c;
    let leave = |s: &mut AppState, tx: &mut Tx| {
        s.pop_master_sheet();
        s.focus_active_master_composer_in_window(tx);
    };
    let header = |title: String| {
        row()
            .w_full()
            .h(44.0)
            .px(12.0)
            .gap(8.0)
            .center_y()
            .shrink_by(0.0)
            .fill(c.layer_01)
            .child(
                small_button("master-sheet-back", back_label.clone(), ButtonVariant::Ghost)
                    .on_press(leave)
                    .build(k),
            )
            .child(
                text(title)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .font(k.ty.ui_medium)
                    .color(c.text_strong)
                    .truncate(),
            )
            .child(icon_tooltip(
                small_button("", "✕", ButtonVariant::Ghost).on_press(leave).build(k),
                "master-sheet-close",
                "Close sheet",
                Some("Esc"),
                Placement::Bottom,
            ))
    };
    let sheet = |title: String, body: El| {
        col()
            .key("hub-event-sheet")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .transition(Transition::none())
            .mount_whole()
            .child(header(title))
            .child(h_hairline(k).key("master-sheet-header-div"))
            .child(body)
    };
    let Some(ev) = s.custom_hub_event(event_id).filter(|ev| ev.is_active()) else {
        return sheet(
            "Event".to_owned(),
            centered_status(None, "This event isn’t in Hub anymore", None, None, k),
        );
    };
    let source = source_label(&ev.source);
    let level = if ev.is_receipt() { CustomEventLevel::Receipt } else { ev.level };
    let level_words = match level {
        CustomEventLevel::Decide => "Needs you (decide)",
        CustomEventLevel::Unread => "Stream (unread)",
        CustomEventLevel::Receipt => "Quiet (receipt)",
    };
    let now_sec = s.adjusted_epoch_ms().div_euclid(1000);
    let fact = |name: &'static str, value: String, is_code: bool| {
        row()
            .w_full()
            .gap(12.0)
            .items_start()
            .child(row().w(84.0).shrink_by(0.0).child(text(name).font(k.ty.small).color(c.text_faint)))
            .child(
                text(value)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .font(if is_code { k.ty.small.mono() } else { k.ty.small })
                    .color(c.text_base)
                    .selectable(true)
                    .wrap(),
            )
    };
    let mut facts = col().key("hub-event-facts").w_full().gap(6.0);
    facts = facts.child(fact("Source", source.clone(), false));
    facts = facts.child(fact("Level", level_words.to_owned(), false));
    if let Some(key) = &ev.key {
        facts = facts.child(fact("Key", key.clone(), true));
    }
    if let Some(repo) = &ev.repo {
        let subject = ev.pr.map_or_else(|| repo.clone(), |pr| format!("{repo}#{pr}"));
        facts = facts.child(fact("About", subject, false));
    }
    if let Some(url) = &ev.url {
        facts = facts.child(fact("Link", url.clone(), false));
    }

    let action = |key: &str, label: &'static str, variant: ButtonVariant| small_button(key, label, variant);
    let mut actions = row().key("hub-event-actions").w_full().gap(6.0).center_y().flex_wrap();
    let id = ev.id.clone();
    actions = actions.child(
        action("hub-event-start", "Start a thread", ButtonVariant::Contrast)
            .on_press(move |s: &mut AppState, tx: &mut Tx| s.launch_work_from_custom_hub_event(&id, tx))
            .build(k),
    );
    if ev.resolved && ev.level != CustomEventLevel::Receipt {
        let id = ev.id.clone();
        actions = actions.child(
            action("hub-event-reopen", "Reopen", ButtonVariant::Outline)
                .on_press(move |s: &mut AppState| s.reopen_custom_hub_event(&id))
                .build(k),
        );
    } else if !ev.is_receipt() {
        let unread_id = ev.id.clone();
        actions = actions.child(
            action(
                "hub-event-unread",
                if ev.read { "Mark unread" } else { "Mark read" },
                ButtonVariant::Outline,
            )
            .on_press(move |s: &mut AppState| {
                let _ = s.toggle_custom_hub_event_unread(&unread_id);
            })
            .build(k),
        );
        let id = ev.id.clone();
        actions = actions.child(
            action("hub-event-resolve", "✓ Resolve", ButtonVariant::Outline)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.resolve_custom_hub_event(&id);
                    s.leave_custom_event_sheet(&id);
                    s.focus_active_master_composer_in_window(tx);
                })
                .build(k),
        );
    }
    let id = ev.id.clone();
    actions = actions.child(
        action("hub-event-dismiss", "Dismiss", ButtonVariant::Outline)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.dismiss_custom_hub_event(&id);
                s.leave_custom_event_sheet(&id);
                s.focus_active_master_composer_in_window(tx);
            })
            .build(k),
    );
    let env = ev.env_id.as_deref().map(norm_env_id).unwrap_or_else(|| s.home_master_env_id());
    if ev.has_pr_target()
        && let (Some(repo), Some(pr)) = (ev.repo.clone(), ev.pr)
    {
        let (env, tid, ev_id) = (env.clone(), ev.thread_id.clone(), ev.id.clone());
        actions = actions.child(
            small_button("hub-event-pr", format!("Open #{pr}"), ButtonVariant::Ghost)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.open_pr_from_master_event(&env, &repo, pr, tid.as_deref(), &ev_id, tx);
                })
                .build(k),
        );
    } else if ev.url.is_some() {
        let id = ev.id.clone();
        actions = actions.child(
            action("hub-event-open", "Open link", ButtonVariant::Ghost)
                .on_press(move |s: &mut AppState, tx: &mut Tx| s.open_custom_hub_event_url(&id, tx))
                .build(k),
        );
    }
    if let Some(tid) = ev.thread_id.clone()
        && s.thread_in_env(&env, &tid).is_some()
    {
        actions = actions.child(
            action("hub-event-thread", "Open its thread", ButtonVariant::Ghost)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.master_peek_thread(env.clone(), tid.clone());
                    s.focus_active_master_composer_in_window(tx);
                })
                .build(k),
        );
    }

    let id = ev.id.clone();
    let route = s.hub_source_route(&ev.source);
    let rule = col()
        .key("hub-event-route")
        .w_full()
        .gap(6.0)
        .child(
            text(format!("From now on, {source} events land in"))
                .font(k.ty.small_medium)
                .color(c.text_base)
                .wrap(),
        )
        .child(row().w_full().child(hub_route_choice(
            "hub-event-route-choice",
            route,
            &[Some(HubRoute::Decide), Some(HubRoute::Unread), Some(HubRoute::Receipt)],
            move |s: &mut AppState, route| {
                if let Some(route) = route {
                    s.route_custom_hub_event(&id, route);
                }
            },
            k,
        )))
        .child(match route {
            Some(_) => {
                let source_name = ev.source.clone();
                small_button("hub-event-route-clear", "Let each event decide", ButtonVariant::Ghost)
                    .on_press(move |s: &mut AppState| s.set_hub_source_route(&source_name, None))
                    .build(k)
            }
            None => text("No rule yet: each event says it itself.")
                .font(k.ty.small)
                .color(c.text_faint)
                .wrap(),
        });

    let payload = serde_json::to_string_pretty(ev).unwrap_or_default();
    let raw = col()
        .key("hub-event-json")
        .w_full()
        .gap(6.0)
        .child(text("Raw event").font(k.ty.small_medium).color(c.text_faint))
        .child(
            text(payload)
                .w_full()
                .px(10.0)
                .py(10.0)
                .radius(k.radius.sm)
                .fill(c.layer_01)
                .font(k.ty.small.mono())
                .color(c.text_muted)
                .selectable(true)
                .wrap_anywhere(),
        );

    let headline = row()
        .w_full()
        .gap(10.0)
        .items_start()
        .child(row_glyph(
            "hub-event-glyph".to_owned(),
            false,
            false,
            (level == CustomEventLevel::Decide).then_some(c.warning.fg),
            source_mark(
                &ev.source,
                false,
                if level == CustomEventLevel::Decide { c.warning.fg } else { c.text_muted },
                k,
            ),
            k,
        ))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text(ev.title.clone())
                        .key("hub-event-title")
                        .w_full()
                        .font(k.ty.body_medium)
                        .color(c.text_strong)
                        .selectable(true)
                        .wrap(),
                )
                .children(ev.summary.clone().map(|words| {
                    text(words)
                        .key("hub-event-summary")
                        .w_full()
                        .font(k.ty.ui)
                        .color(c.text_base)
                        .selectable(true)
                        .wrap()
                }))
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .children(ev.badge.clone().map(|badge| {
                            chip_pill(badge, c.text_muted, c.layer_02, k)
                        }))
                        .child(
                            text(format_age_bucket(ev.happened_ms, now_sec))
                                .font(k.ty.small.mono())
                                .color(c.text_faint)
                                .nowrap(),
                        ),
                ),
        );
    sheet(
        source,
        col()
            .key("hub-event-scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .items_center()
            .scroll(ScrollSpec { stick_bottom: false })
            .child(
                col()
                    .w_full()
                    .max_w(720.0)
                    .px(20.0)
                    .py(18.0)
                    .gap(18.0)
                    .child(headline)
                    .child(actions)
                    .child(h_hairline(k).key("hub-event-facts-div"))
                    .child(facts)
                    .child(h_hairline(k).key("hub-event-route-div"))
                    .child(rule)
                    .child(h_hairline(k).key("hub-event-json-div"))
                    .child(raw),
            ),
    )
}

/// Full-width Calm Inbox Master Control Center (`WorkspaceTab::Master`) with Stackable Slide-Over
/// Sheets pulled in from the right on top of Master.
pub fn master_home_workspace(s: &AppState, stage_w: f32, k: &Kit) -> El {
    let c = &k.c;
    let has_sheet = !s.master_feed.sheet_stack.is_empty();
    let sidebar_open = s.is_thread_list_visible();
    let docked = has_sheet && is_master_sheet_docked(stage_w, sidebar_open);
    let hub_w = if docked {
        s.docked_hub_width_for(stage_w)
    } else {
        stage_w
    };
    let content_w = (hub_w - 32.0).clamp(240.0, STREAM_MAX_W);

    let slots = s.master_needs_you_slots();
    let proj = s.project_hq_stream();
    let deck = collect_pinned_deck(s, &proj, &slots);
    let (clearable_read_count, clearable_read_ids) = collect_clearable_read(s, &proj, &deck);
    let has_any_repo_choice = proj.bands.iter().any(|b| b.distinct_repo_count >= 2);
    let stream_rows = build_master_virtual_rows_from(s, &proj, &deck, !slots.is_empty());

    let composer_block = col()
        .key("master-home-composer-wrap")
        .w_full()
        .px(16.0)
        .pt(8.0)
        .pb(10.0)
        .items_center()
        .shrink_by(0.0)
        .fill(c.bg_base)
        .child(
            col()
                .w_full()
                .max_w(STREAM_MAX_W)
                .gap(6.0)
                .children(master_composer_banner(s, k))
                .child(master_composer_area(s, MASTER_INPUT_KEY, content_w, true, k)),
        );

    // Panels that belong to Hub (and the protected /ui preview bar) sit at the top of Hub.
    let ui_preview = custom::card::hub_ui_preview_bar(s, k);
    let hub_band = custom::place::hub_band(s, k);
    let band_anchor = col()
        .key("hub-band-anchor")
        .w_full()
        .items_center()
        .shrink_by(0.0)
        .children(
            (ui_preview.is_some() || hub_band.is_some()).then(|| {
                col()
                    .w_full()
                    .max_w(STREAM_MAX_W)
                    .px(16.0)
                    .pt(8.0)
                    .gap(6.0)
                    .children(ui_preview)
                    .children(hub_band)
            }),
        );

    let above = col()
        .key("master-home-stage")
        .motion(Spring::NONE)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(band_anchor)
        .children(github_setup_banner(s, k))
        .child(hub_from_bar(
            s,
            clearable_read_count,
            clearable_read_ids,
            has_any_repo_choice,
            content_w,
            k,
        ))
        .children(master_inline_needs_you_section(
            s,
            &slots,
            &deck,
            content_w,
            k,
        ))
        .child(master_virtual_stream(
            s,
            stream_rows,
            content_w,
            HUB_SCROLL_KEY.to_owned(),
            k,
        ));

    let popover_lane = MasterPopoverLane {
        inset_x: 16.0,
        max_w: Some(STREAM_MAX_W),
        composer_w: content_w,
        mention_max_h: 280.0,
    };
    let mut base_col = col()
        .key("master-home-stream-col")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .child(attach_master_stage_popovers(
            above,
            s,
            None,
            true,
            popover_lane,
            k,
        ))
        .child(h_hairline(k).key("master-home-composer-div"))
        .child(composer_block);
    base_col = if docked {
        // The stream goes on working beside the sheet, as the list of what else there is.
        base_col.w(hub_w)
    } else if has_sheet {
        base_col.w_full().inert()
    } else {
        base_col.w_full()
    };

    let stage = col()
        .key("master-home-stage-root")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .items_start()
        .clip_soft(0.0)
        .child(base_col)
        .children(render_master_sheet_overlay(s, &slots, stage_w, k))
        .children(docked.then(|| hub_dock_resize_handle(s, stage_w, hub_w, k)));

    col()
        .key("master-home-workspace")
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(c.bg_base)
        .child(stage)
}

/// Anchored multi-PR picker popover mounted in the root overlay layer when the user clicks a
/// grouped multi-PR pill (e.g., `#263, #266 ready ▾`, `13 PRs ready ▾`, `#674 +5 ▾`) on an HQ row.
pub fn mount_master_pr_picker_popover(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if !s.is_master_page_active() {
        return;
    }
    crate::ui::master_thread::mount_hub_to_menu(s, k, layer);
    let Some(picker) = s.master_feed.pr_picker.as_ref() else {
        return;
    };
    let c = &k.c;
    let count = picker.prs.len();
    let header = row()
        .w_full()
        .px(6.0)
        .py(4.0)
        .gap(8.0)
        .center_y()
        .child(
            text(format!(
                "{count} {}",
                if count == 1 {
                    "pull request"
                } else {
                    "pull requests"
                }
            ))
            .font(k.ty.small_medium)
            .color(c.text_strong)
            .nowrap(),
        )
        .child(
            text(picker.title.clone())
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .font(k.ty.small)
                .color(c.text_faint)
                .truncate(),
        );

    let mut items = col().w_full().gap(2.0);
    for pr in &picker.prs {
        let live = s.live_pr_entry(&picker.env_id, &pr.repository, pr.number);
        let pr_title = live
            .map(|p| single_line_title(&p.title))
            .filter(|t| !t.is_empty())
            .or_else(|| pr.title.clone())
            .unwrap_or_else(|| pr.repository.clone());
        let (status_lbl, status_fg, status_bg) = match pr.state {
            HqPrState::ChecksFailed => ("CI failed", c.danger.fg, c.danger.fg.alpha(0.14)),
            HqPrState::Conflicting => ("Conflicts", c.danger.fg, c.danger.fg.alpha(0.14)),
            HqPrState::ChangesRequested => ("Changes", c.warning.fg, c.warning.fg.alpha(0.15)),
            HqPrState::Blocked => ("Blocked", c.warning.fg, c.warning.fg.alpha(0.14)),
            HqPrState::Behind => ("Behind", c.warning.fg, c.warning.fg.alpha(0.14)),
            HqPrState::ReadyToMerge => ("Ready", c.success.fg, c.success.fg.alpha(0.14)),
            HqPrState::Open => ("Open", c.text_muted, c.layer_02),
        };
        let o_env = picker.env_id.clone();
        let o_repo = pr.repository.clone();
        let o_num = pr.number;
        let o_tid = picker.thread_id.clone();
        items = items.child(
            row()
                .key(format!("master-pr-picker-item/{o_num}"))
                .role("button")
                .tab_stop(k)
                .label(format!("Open PR #{o_num}: {pr_title}"))
                .w_full()
                .px(8.0)
                .py(6.0)
                .gap(7.0)
                .radius(k.radius.sm)
                .center_y()
                .cursor(Cursor::Pointer)
                .hover_fill(c.layer_02)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.master_feed.close_pr_picker();
                    s.open_pr_from_master(&o_env, &o_repo, o_num, Some(&o_tid), tx);
                })
                .child(status_dot(status_fg))
                .child(
                    text(format!("#{o_num}"))
                        .font(k.ty.small.mono())
                        .color(status_fg)
                        .nowrap(),
                )
                .child(
                    text(pr_title)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small)
                        .color(c.text_base)
                        .truncate(),
                )
                .child(chip_pill(status_lbl, status_fg, status_bg, k)),
        );
    }

    let est_h = (count as f32) * 32.0;
    let mut scroll_list = col()
        .w_full()
        .max_h(260.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(SCROLL_FADE)
        .child(items);
    if est_h > 260.0 {
        scroll_list = scroll_list.h(260.0);
    }

    let body = col()
        .key("master-pr-picker-popover")
        .w_full()
        .gap(4.0)
        .child(header)
        .child(h_hairline(k).key("master-pr-picker-div"))
        .child(scroll_list);

    Popover::new("master-pr-picker")
        .anchor_key(picker.anchor_key.clone())
        .placement(Placement::BottomEnd)
        .gutter(6.0)
        .padding(6.0)
        .width(360.0)
        .label("Pull requests")
        .open(true)
        .on_close(|s: &mut AppState| s.master_feed.close_pr_picker())
        .child(body)
        .build_overlay(k, layer);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{ConnectionState, WorkspaceTab};
    use rune::{Cx, Env, Runtime};

    #[test]
    fn approvals_show_hidden_characters_and_are_decided_as_drawn() {
        let mut state = AppState::new_with_fixtures();
        state.environment.environment_id = "env-home".to_owned();
        state.switch_tab(WorkspaceTab::Master);
        let key = crate::client::RuntimeKey {
            thread_id: "thr-ws-backpressure".to_owned(),
            request_id: "req-42".to_owned(),
        };
        fn change(s: &mut AppState, to: impl FnOnce(&mut crate::protocol::ApprovalRequestItem)) {
            let items = s.timelines.get_mut("thr-ws-backpressure").unwrap();
            let req = items.iter_mut().find_map(|item| match item {
                TimelineItem::ApprovalRequest(req) => Some(req),
                _ => None,
            });
            to(req.unwrap());
        }
        let revision = |s: &AppState| match s.pending_request_in_env("env-home", &key) {
            Some(TimelineItem::ApprovalRequest(req)) => approval_revision_hash(req),
            _ => panic!("no approval"),
        };
        let texts = |rt: &Runtime<AppState>| -> Vec<String> {
            rt.elements().into_iter().filter_map(|e| e.text).collect()
        };
        let stable = "env-home/thr-ws-backpressure/req-42";
        for expanded in [false, true] {
            state.master_feed.expanded_approvals.clear();
            state.master_feed.collapsed_approvals.clear();
            state.master_feed.toggle_approval_expanded(stable.to_owned(), !expanded);
            change(&mut state, |req| req.prompt = "echo ok".to_owned());
            let mut rt =
                Runtime::new(state, crate::ui::view, (1280.0, 800.0), Env::new(true, 1.0));
            rt.frame(0.0);
            assert!(texts(&rt).iter().any(|t| t == "echo ok"), "expanded: {expanded}");
            assert!(!texts(&rt).iter().any(|t| t == HIDDEN_CHARS_WARNING));

            rt.update(|s, _| change(s, |req| req.prompt = "echo \u{202E}ko".to_owned()));
            rt.frame(1.0 / 60.0);
            assert!(texts(&rt).iter().any(|t| t == "echo ⟨U+202E⟩ko"), "expanded: {expanded}");
            assert!(texts(&rt).iter().any(|t| t == HIDDEN_CHARS_WARNING));
            state = rt.state;
        }

        let prompt = "echo \u{202E}ko";
        let seen = revision(&state);
        change(&mut state, |req| req.reason = Some("Something else".to_owned()));
        decide_as_reviewed(&mut state, "env-home", key.clone(), "accept", prompt, seen);
        assert_eq!(state.error_banner.as_deref(), Some("The request changed. Review it again."));
        assert!(state.pending_request_in_env("env-home", &key).is_some());

        state.error_banner = None;
        let seen = revision(&state);
        decide_as_reviewed(&mut state, "env-home", key.clone(), "accept", prompt, seen);
        assert_eq!(state.error_banner, None);
        assert!(state.pending_request_in_env("env-home", &key).is_none(), "it was answered");
    }

    #[test]
    fn hub_expanded_approval_and_diff_sheet_wrap_long_lines() {
        let mut state = AppState::new_with_fixtures();
        state.environment.environment_id = "env-home".to_owned();
        state.switch_tab(WorkspaceTab::Master);
        let stable = "env-home/thr-ws-backpressure/req-42";
        state.master_feed.expanded_approvals.clear();
        state.master_feed.collapsed_approvals.clear();
        state.master_feed.toggle_approval_expanded(stable.to_owned(), false);

        let long_cmd = format!(
            "/bin/zsh -lc 'cat \"${{XDG_CACHE_HOME:-$HOME/.cache}}/{}/send.jsonl\"'",
            "z".repeat(160)
        );
        let items = state.timelines.get_mut("thr-ws-backpressure").unwrap();
        let req = items
            .iter_mut()
            .find_map(|item| match item {
                TimelineItem::ApprovalRequest(req) => Some(req),
                _ => None,
            })
            .expect("fixture approval");
        req.prompt = long_cmd.clone();

        let mut rt = Runtime::new(state, crate::ui::view, (1280.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let elements = rt.elements();
        let card = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("master-ask-approval/env-home/thr-ws-backpressure/req-42"))
            .expect("hub approval card should render");
        let cmd_el = elements
            .iter()
            .find(|e| e.text.as_deref() == Some(long_cmd.as_str()))
            .expect("hub approval command should render");
        assert!(
            cmd_el.rect[0] + cmd_el.rect[2] <= card.rect[0] + card.rect[2] - 18.0 + 0.5,
            "hub approval command {:?} overflows card {:?}",
            cmd_el.rect,
            card.rect
        );
        assert!(cmd_el.rect[3] > 24.0, "hub approval command should wrap, got {:?}", cmd_el.rect);

        // Also verify the Hub sheet diff preview wraps long lines inside `master-sheet-diff-scroll`.
        let long_diff = format!("+const VALUE: &str = \"{}\";", "d".repeat(220));
        rt.update(|s, _| {
            s.selected_thread = Some("thr-other".to_owned());
            s.thread_diffs.insert("thr-ws-backpressure".to_owned(), long_diff.clone());
            s.master_feed.sheet_stack.clear();
            s.master_feed.sheet_stack.push(crate::app::MasterSheetLayer::thread(
                1,
                "env-home".to_owned(),
                "thr-ws-backpressure".to_owned(),
                true,
            ));
            s.master_feed.bump();
        });
        for _ in 0..20 {
            rt.frame(1.0 / 60.0);
        }
        let elements = rt.elements();
        let diff_scroll = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("master-sheet-diff-scroll"))
            .expect("hub diff sheet should render");
        let diff_el = elements
            .iter()
            .find(|e| e.text.as_deref() == Some(long_diff.as_str()))
            .expect("hub diff preview text should render");
        assert!(
            diff_el.rect[0] + diff_el.rect[2] <= diff_scroll.rect[0] + diff_scroll.rect[2] - 24.0 + 0.5,
            "hub diff preview {:?} overflows sheet {:?}",
            diff_el.rect,
            diff_scroll.rect
        );
        assert!(diff_el.rect[3] > 24.0, "hub diff preview should wrap, got {:?}", diff_el.rect);
    }

    #[test]
    fn standalone_pr_receipt_left_row_falls_back_to_pr_sheet() {
        let mut state = AppState::new(false);
        state.connection = ConnectionState::Connected {
            base_url: "http://127.0.0.1:3773".to_owned(),
            ws_live: true,
        };
        state.environment.environment_id = "env-home".to_owned();
        state.persisted.primary_master_env_id = Some("env-home".to_owned());
        state.switch_tab(WorkspaceTab::Master);

        fn view(s: &AppState, _cx: &mut Cx<AppState>) -> El {
            let k = crate::ui::theme::t3_kit(true);
            let receipts = [HqReceiptItem {
                entry_id: "ev-standalone-4072".to_owned(),
                env_id: "env-home".to_owned(),
                thread_id: "pr:acme/market-svc:4072".to_owned(),
                happened_ms: 1_798_607_500_000,
                merged_pr: Some(("acme/market-svc".to_owned(), 4072)),
                custom_event: None,
            }];
            col()
                .w_full()
                .h_full()
                .child(render_receipt_drawer(s, "tail", &receipts, &k))
        }

        let mut rt = Runtime::new(state, view, (900.0, 200.0), Env::new(true, 1.0));
        rt.frame(0.0);

        let peek_rect = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("master-receipt-peek/tail/ev-standalone-4072"))
            .expect("standalone PR receipt left hit area should render")
            .rect;
        let open_rect = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("master-receipt-open/tail/ev-standalone-4072"))
            .expect("standalone PR receipt Open PR button should render")
            .rect;
        assert!(
            peek_rect[0] + peek_rect[2] <= open_rect[0] + 0.5,
            "left hit area {peek_rect:?} must not overlap Open PR button {open_rect:?}"
        );

        rt.click("master-receipt-peek/tail/ev-standalone-4072");
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.active_tab, WorkspaceTab::Master);
        assert_eq!(
            rt.state.master_top_sheet_pr(),
            Some(("env-home", "acme/market-svc#4072")),
            "clicking left area on a standalone pr:... receipt must fall back to opening the PR Slide-Over Sheet"
        );
        assert!(
            matches!(
                rt.state.master_feed.sheet_stack.last().map(|l| &l.kind),
                Some(MasterSheetKind::PullRequest { thread_id: None, .. })
            ),
            "standalone pr:... receipt fallback must not attach a synthetic pr:... thread_id"
        );

        rt.state.close_all_master_sheets();
        rt.frame(1.0 / 60.0);

        rt.click("master-receipt-open/tail/ev-standalone-4072");
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.master_top_sheet_pr(),
            Some(("env-home", "acme/market-svc#4072")),
            "Open PR on a standalone pr:... receipt must open the PR Slide-Over Sheet"
        );
    }
}
