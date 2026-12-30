#![forbid(unsafe_code)]

//! Stackable Calm Inbox Master Control Center UI (`WorkspaceTab::Master`) and shared HUD layout.
//!
//! Base canvas (full width, no permanent right panel):
//! - Ambient Live Bar + Compact Live Working Strip + Inline `Needs you` section (only rendered
//!   when > 0 approvals/questions/plans need you, with hover-freeze protection) + centered
//!   virtualized Calm Inbox stream + zero-chrome Master Composer (with on-demand `+ New work` bar).
//!
//! Stacked Slide-Over Sheet layer (pulled in from the right on top of Master):
//! - Clicking any card, live chip, or `t3-thread://` link slides the thread in as an elevated
//!   sheet over a dimmed clickable Master left strip (`← Master` / `Esc` pops back, supports
//!   multi-layer stacking, `‹`/`›` stepping, `✓ Settle & Next`, and a dedicated direct composer).

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use rune::{Color, Cursor, El, GrowthSpec, Key, ScrollSpec, Tx, col, el, icon, row, text};
use rune_kit::{ButtonVariant, ControlSize, Kit, TextArea};

use crate::app::{
    AppState, AttentionItem, AttentionKind, MASTER_INPUT_KEY, MASTER_POPOUT_INPUT_KEY,
    MASTER_POPOUT_SCROLL_KEY, MASTER_SCROLL_KEY, MasterComposerMode, MasterFeedEntry,
    MasterFeedKind, MasterSheetKind, MasterSheetLayer, MasterStreamFilter, NeedsYouSlot,
    master_feed::norm_env_id,
};
use crate::protocol::{ThreadShell, TimelineItem, single_line_title};
use crate::ui::composer::flush_textarea_kit;
use crate::ui::custom;
use crate::ui::master_thread::{attach_master_stage_popovers, master_composer_area};
use crate::ui::theme::{
    Button, ICON_CHECK, ICON_CHEVRON_DOWN, ICON_CHEVRON_UP, ICON_CLOSE, ICON_SHIELD, ICON_SPARK,
    SCROLL_FADE, TabStop as _, centered_status, elevate_overlay, h_hairline, is_dark,
    loading_spinner, pressable, scroll_pane, small_button, status_dot,
};
use crate::ui::timeline;

const COMPACT_HEADER_W: f32 = 760.0;
const STREAM_MAX_W: f32 = 840.0;

#[derive(Clone)]
enum MasterVirtualRow {
    RecapBanner {
        headline: String,
    },
    StarterEmpty,
    MasterTurn {
        env_id: String,
        thread_id: String,
        start: usize,
        end: usize,
        id: String,
        is_last: bool,
    },
    SinceThenDivider {
        id: String,
    },
    TimeSection {
        id: String,
        label: &'static str,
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
    EventCard {
        entry: MasterFeedEntry,
        grouped_prs: Vec<(String, String, u64)>,
        dismiss_ids: Vec<String>,
    },
    QuietBundle {
        id: String,
        entries: Vec<MasterFeedEntry>,
        dismiss_ids: Vec<String>,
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
            Self::MasterTurn { id, .. } => format!("master-turn/{id}"),
            Self::SinceThenDivider { id } => format!("master-since-div/{id}"),
            Self::TimeSection { id, .. } => format!("master-time-div/{id}"),
            Self::BatchGroup { key, .. } => format!("master-batch/{key}"),
            Self::EventCard { entry, .. } => format!("master-event/{}", entry.id),
            Self::QuietBundle { id, .. } => format!("master-quiet/{id}"),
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

/// Strips markdown syntax and collapses whitespace into clean, human-readable 2-line preview prose.
fn clean_preview_excerpt(raw: &str, max_chars: usize) -> String {
    let mut parts: Vec<String> = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("```") {
            continue;
        }
        let stripped = trimmed
            .trim_start_matches('#')
            .trim_start_matches(['-', '*', '>', '•'])
            .trim();
        if stripped.is_empty() {
            continue;
        }
        // Replace markdown links `[label](url)` with `label` and strip inline formatting chars.
        let mut cleaned = String::with_capacity(stripped.len());
        let chars: Vec<char> = stripped.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if chars[i] == '['
                && let Some(close_br) = chars[i + 1..].iter().position(|&ch| ch == ']')
            {
                let br_idx = i + 1 + close_br;
                if br_idx + 1 < chars.len()
                    && chars[br_idx + 1] == '('
                    && let Some(close_p) = chars[br_idx + 2..].iter().position(|&ch| ch == ')')
                {
                    for &c in &chars[i + 1..br_idx] {
                        if c != '*' && c != '`' {
                            cleaned.push(c);
                        }
                    }
                    i = br_idx + 2 + close_p + 1;
                    continue;
                }
            }
            let c = chars[i];
            if c != '*' && c != '`' {
                cleaned.push(c);
            }
            i += 1;
        }
        let collapsed: String = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
        if !collapsed.is_empty() {
            parts.push(collapsed);
        }
        if parts.iter().map(|p| p.len()).sum::<usize>() > max_chars + 40 {
            break;
        }
    }
    let joined = parts.join(" · ");
    let trimmed = joined.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let mut out = String::new();
    for ch in trimmed.chars().take(max_chars) {
        out.push(ch);
    }
    if let Some(last_space) = out.rfind(' ')
        && last_space > max_chars / 2
    {
        out.truncate(last_space);
    }
    format!("{}…", out.trim_end_matches([' ', '.', ',', ';', ':', '·']))
}

/// Extracts the best 2-line human summary preview for a Master stream card from live/cached
/// timelines first, falling back to `ThreadShell::latest_visible_message`.
fn master_card_preview(s: &AppState, entry: &MasterFeedEntry, thr: Option<&ThreadShell>) -> String {
    match &entry.kind {
        MasterFeedKind::Failed { .. } => {
            if let Some(err) = thr
                .and_then(|t| t.last_error.as_deref())
                .map(|e| clean_preview_excerpt(e, 190))
                .filter(|s| !s.is_empty())
            {
                return err;
            }
            "The latest run failed.".to_owned()
        }
        MasterFeedKind::PrChanged { change, .. } => match change {
            crate::app::PrFlipKind::ChecksFailed => {
                "CI checks failed on this pull request — inspect or ask an agent to fix.".to_owned()
            }
            crate::app::PrFlipKind::ChangesRequested => {
                "Reviewer requested changes on this pull request.".to_owned()
            }
            crate::app::PrFlipKind::ReadyToMerge => {
                "Approved with checks passing — ready to merge.".to_owned()
            }
            crate::app::PrFlipKind::Merged => "Pull request merged.".to_owned(),
        },
        MasterFeedKind::PlanReady { .. } => {
            let slice = s.timeline_slice_in_env(&entry.env_id, &entry.thread_id);
            for item in slice.iter().rev() {
                match item {
                    TimelineItem::ProposedPlan { markdown, .. } if !markdown.trim().is_empty() => {
                        let ex = clean_preview_excerpt(markdown, 190);
                        if !ex.is_empty() {
                            return ex;
                        }
                    }
                    TimelineItem::AssistantMessage { text: body, .. }
                        if !body.trim().is_empty() =>
                    {
                        let ex = clean_preview_excerpt(body, 190);
                        if !ex.is_empty() {
                            return ex;
                        }
                    }
                    _ => {}
                }
            }
            thr.and_then(|t| t.latest_visible_message.as_deref())
                .map(|m| clean_preview_excerpt(&m.text, 190))
                .filter(|p| !p.is_empty())
                .unwrap_or_else(|| "Proposed plan is ready for your review.".to_owned())
        }
        MasterFeedKind::Finished { .. } | MasterFeedKind::Launched { .. } => {
            let slice = s.timeline_slice_in_env(&entry.env_id, &entry.thread_id);
            for item in slice.iter().rev() {
                if let TimelineItem::AssistantMessage { text: body, .. } = item
                    && !body.trim().is_empty()
                {
                    let ex = clean_preview_excerpt(body, 190);
                    if !ex.is_empty() {
                        return ex;
                    }
                }
            }
            thr.and_then(|t| t.latest_visible_message.as_deref())
                .map(|m| clean_preview_excerpt(&m.text, 190))
                .filter(|p| !p.is_empty())
                .unwrap_or_default()
        }
    }
}

fn is_peeked_thread(s: &AppState, env_id: &str, thread_id: &str) -> bool {
    s.master_top_sheet_thread()
        .is_some_and(|(pe, pt)| norm_env_id(pe) == norm_env_id(env_id) && pt == thread_id)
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

fn chip_pill(label: impl Into<String>, fg: Color, bg: Color, k: &Kit) -> El {
    row()
        .h(18.0)
        .px(6.0)
        .radius(4.5)
        .center()
        .shrink_by(0.0)
        .fill(bg)
        .child(text(label.into()).font(k.ty.small_medium).color(fg).nowrap())
}

/// Top Ambient Live Bar shared by `WorkspaceTab::Master` and the upgraded detached HUD.
fn master_header_bar(
    s: &AppState,
    in_popout: bool,
    compact: bool,
    needs_count: usize,
    has_clearable_stream: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let home_env = s.home_master_env_id();
    let home_label = s.env_label_for(&home_env);
    let working = s.master_working_threads();
    let working_count = working.len();
    let filter = s.master_feed.filter;
    let is_busy = s.is_master_busy();

    let title = row()
        .key("master-home-title")
        .gap(6.0)
        .center_y()
        .shrink_by(0.0)
        .child(
            row()
                .size(22.0, 22.0)
                .radius(11.0)
                .center()
                .shrink_by(0.0)
                .fill(c.bg_accent.alpha(0.16))
                .child(if is_busy {
                    loading_spinner(12.0, c.text_accent)
                } else {
                    icon(&ICON_SPARK, 12.0).color(c.text_accent)
                }),
        )
        .children(in_popout.then(|| {
            text("HQ")
                .font(k.ty.ui_medium)
                .color(c.text_strong)
                .nowrap()
        }))
        .child(
            row()
                .key("master-home-env-pill")
                .role("button")
                .tab_stop(k)
                .label(format!("HQ server: {home_label}"))
                .h(20.0)
                .px(7.0)
                .radius(5.0)
                .center()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .fill(c.layer_02)
                .hover_fill(c.layer_03)
                .on_press(|s: &mut AppState| {
                    let mut envs = vec![norm_env_id(&s.environment.environment_id)];
                    for o in s.other_servers.list() {
                        if o.reach == crate::app::Reach::Live {
                            let id = norm_env_id(&o.id);
                            if !envs.contains(&id) {
                                envs.push(id);
                            }
                        }
                    }
                    if envs.len() > 1 {
                        let cur = s.home_master_env_id();
                        let idx = envs.iter().position(|e| e == &cur).unwrap_or(0);
                        let next = envs[(idx + 1) % envs.len()].clone();
                        s.set_home_master_env(next);
                    }
                })
                .child(
                    text(format!("Home: {home_label}"))
                        .font(k.ty.small_medium)
                        .color(c.text_muted)
                        .nowrap(),
                ),
        );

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

    // Ambient Needs You pill
    let needs_pill = row()
        .key("master-ambient-needs")
        .role("button")
        .tab_stop(k)
        .label(format!("{needs_count} need you"))
        .h(24.0)
        .px(8.0)
        .gap(5.0)
        .radius(12.0)
        .center_y()
        .shrink_by(0.0)
        .cursor(Cursor::Pointer)
        .fill(if needs_count > 0 {
            c.warning.fg.alpha(0.14)
        } else {
            c.layer_02
        })
        .border(
            1.0,
            if needs_count > 0 {
                c.warning.fg.alpha(0.35)
            } else {
                c.border_weak
            },
        )
        .on_press(|s: &mut AppState| {
            s.close_all_master_sheets();
            s.master_set_filter(if s.master_feed.filter == MasterStreamFilter::Actionable {
                MasterStreamFilter::All
            } else {
                MasterStreamFilter::Actionable
            });
        })
        .child(status_dot(if needs_count > 0 {
            c.warning.fg
        } else {
            c.success.fg
        }))
        .child(
            text(if needs_count == 0 {
                "All clear".to_owned()
            } else {
                format!("{needs_count} need you")
            })
            .font(k.ty.small_medium)
            .color(if needs_count > 0 {
                c.warning.fg
            } else {
                c.text_muted
            })
            .nowrap(),
        );

    let filter_btn = |key: &'static str, lbl: &'static str, f: MasterStreamFilter| {
        let active = filter == f;
        row()
            .key(key)
            .role("button")
            .tab_stop(k)
            .label(lbl)
            .h(22.0)
            .px(7.0)
            .radius(5.0)
            .center()
            .shrink_by(0.0)
            .cursor(Cursor::Pointer)
            .fill(if active { c.layer_03 } else { Color::TRANSPARENT })
            .hover_fill(if active { c.layer_03 } else { c.layer_02 })
            .on_press(move |s: &mut AppState| s.master_set_filter(f))
            .child(
                text(lbl)
                    .font(k.ty.small_medium)
                    .color(if active { c.text_strong } else { c.text_muted })
                    .nowrap(),
            )
    };

    let filters = row()
        .key("master-filter-group")
        .px(2.0)
        .py(2.0)
        .gap(2.0)
        .radius(7.0)
        .center_y()
        .shrink_by(0.0)
        .fill(c.bg_base)
        .border(1.0, c.border_weak)
        .child(filter_btn("master-filter-all", "All", MasterStreamFilter::All))
        .child(filter_btn(
            "master-filter-actionable",
            "Actionable",
            MasterStreamFilter::Actionable,
        ))
        .child(filter_btn("master-filter-chat", "Chat", MasterStreamFilter::Chat));

    let new_work_btn =
        small_button("master-header-new-work", "+ New work", ButtonVariant::Outline)
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.enter_master_new_work_mode();
                if !crate::app::in_popout_window(tx) {
                    s.apply_pending_layout_effects(tx);
                }
            })
            .build(k);

    let mut bar = row()
        .key("master-home-header")
        .w_full()
        .h(44.0)
        .px(14.0)
        .gap(8.0)
        .center_y()
        .shrink_by(0.0)
        .fill(c.bg_deep)
        .child(title)
        .child(working_pill)
        .child(needs_pill)
        .child(el().grow(1.0));

    if !compact {
        bar = bar.child(filters);
    }
    if has_clearable_stream {
        bar = bar.child(
            small_button("master-header-clear", "Clear", ButtonVariant::Outline)
                .on_press(|s: &mut AppState| s.clear_master_stream())
                .build(k),
        );
    }
    bar = bar.child(new_work_btn);
    if !in_popout {
        bar = bar.child(
            small_button("master-home-popout", "Float", ButtonVariant::Ghost)
                .on_press(|s: &mut AppState, tx: &mut Tx| s.pop_out_master_thread(tx))
                .build(k),
        );
    }
    bar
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
        .px(12.0)
        .py(8.0)
        .gap(6.0)
        .fill(c.layer_01)
        .border(1.0, c.border_muted)
        .radius(8.0)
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
        for (env_id, env_label, thr) in working.into_iter().take(10) {
            let tid = thr.id.clone();
            let title = single_line_title(&thr.title);
            let title = if title.is_empty() { "Thread".to_owned() } else { title };
            let elapsed = thr
                .working_started_secs()
                .map(|start| {
                    let secs = (now_sec - start).max(0);
                    if secs < 60 {
                        format!("{secs}s")
                    } else {
                        format!("{}m {:02}s", secs / 60, secs % 60)
                    }
                })
                .unwrap_or_else(|| "working".to_owned());
            let open_env = env_id.clone();
            let open_tid = tid.clone();
            let stop_env = env_id.clone();
            let stop_tid = tid.clone();
            card = card.child(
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
    }
    Some(card)
}

/// Always-visible compact Live Working Strip mounted cleanly at the top of the Calm Inbox stream
/// whenever threads are running (hidden when the expanded Working popover is open).
fn master_live_working_strip(s: &AppState, k: &Kit) -> Option<El> {
    if s.master_feed.working_popover_open {
        return None;
    }
    let working = s.master_working_threads();
    if working.is_empty() {
        return None;
    }
    let c = &k.c;
    let now_sec = s.adjusted_epoch_ms().div_euclid(1000);
    let shown = working.len().min(3);
    let overflow = working.len().saturating_sub(shown);

    let mut strip = row()
        .key("master-live-working-strip")
        .w_full()
        .max_w(STREAM_MAX_W)
        .px(10.0)
        .py(6.0)
        .gap(6.0)
        .radius(8.0)
        .center_y()
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .child(
            text("LIVE")
                .font(k.ty.small_medium)
                .color(c.text_accent)
                .nowrap(),
        );

    for (env_id, _env_label, thr) in working.iter().take(shown) {
        let title = single_line_title(&thr.title);
        let elapsed = crate::protocol::parse_iso8601_utc_ms(&thr.updated_at)
            .map(|ms| format_age_bucket(ms, now_sec))
            .unwrap_or_else(|| "now".to_owned());
        let peeked = is_peeked_thread(s, env_id, &thr.id);
        let p_env = env_id.clone();
        let p_tid = thr.id.clone();
        strip = strip.child(
            row()
                .key(format!("master-live-chip/{env_id}/{}", thr.id))
                .role("button")
                .tab_stop(k)
                .label(format!("Peek running thread {title}"))
                .h(22.0)
                .px(8.0)
                .gap(5.0)
                .radius(11.0)
                .center_y()
                .max_w(210.0)
                .cursor(Cursor::Pointer)
                .fill(if peeked {
                    c.bg_accent.alpha(0.18)
                } else {
                    c.layer_02
                })
                .border(
                    1.0,
                    if peeked {
                        c.bg_accent.alpha(0.45)
                    } else {
                        Color::TRANSPARENT
                    },
                )
                .hover_fill(c.layer_03)
                .on_press(move |s: &mut AppState| {
                    s.master_peek_thread(p_env.clone(), p_tid.clone());
                })
                .child(status_dot(c.text_accent))
                .child(
                    text(title)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small_medium)
                        .color(c.text_base)
                        .truncate(),
                )
                .child(text(elapsed).font(k.ty.small).color(c.text_faint).nowrap()),
        );
    }

    strip = strip.child(el().grow(1.0));
    if overflow > 0 {
        strip = strip.child(
            small_button(
                "master-live-strip-more",
                format!("+{overflow} more"),
                ButtonVariant::Ghost,
            )
            .on_press(|s: &mut AppState| {
                s.master_feed.working_popover_open = true;
                s.master_feed.bump();
            })
            .build(k),
        );
    }
    Some(strip)
}

/// Tolerance for multi-server clock skew when validating an explicit `after_master_msg_id` anchor.
const ANCHOR_CLOCK_SKEW_MS: i64 = 120_000;

struct TurnSpanInfo {
    start: usize,
    end: usize,
    id: String,
    sort_ms: i64,
    has_timestamp: bool,
}

fn turn_span_timestamp(slice: &[TimelineItem]) -> (Option<i64>, bool) {
    if let Some(TimelineItem::UserMessage { id, timestamp, .. }) = slice.first() {
        if let Some(ms) = crate::protocol::parse_iso8601_utc_ms(timestamp) {
            return (Some(ms), true);
        }
        // Optimistic local user message (`timestamp == "now"` / `local-...`) was just submitted:
        // keep it strictly after all already-recorded historical stream cards until the server
        // assigns its authoritative ISO-8601 timestamp.
        if id.starts_with("local-") || timestamp.eq_ignore_ascii_case("now") {
            return (Some(i64::MAX), true);
        }
    }
    for item in slice {
        match item {
            TimelineItem::UserMessage { timestamp, .. }
            | TimelineItem::AssistantMessage { timestamp, .. } => {
                if let Some(ms) = crate::protocol::parse_iso8601_utc_ms(timestamp) {
                    return (Some(ms), true);
                }
            }
            other => {
                let (started, updated) = other.work_timestamps();
                if let Some(ms) = started
                    .and_then(crate::protocol::parse_iso8601_utc_ms)
                    .or_else(|| updated.and_then(crate::protocol::parse_iso8601_utc_ms))
                {
                    return (Some(ms), true);
                }
            }
        }
    }
    (None, false)
}

/// Builds the merged virtual rows for the HQ stream in chronological order (oldest at top, newest
/// chat turns and newly completed work at the bottom above the composer).
fn build_master_virtual_rows(s: &AppState) -> Vec<MasterVirtualRow> {
    let filter = s.master_feed.filter;
    let show_chat = matches!(filter, MasterStreamFilter::All | MasterStreamFilter::Chat);
    let show_events = matches!(filter, MasterStreamFilter::All | MasterStreamFilter::Actionable);
    let now_ms = s.adjusted_epoch_ms();
    let now_sec = now_ms.div_euclid(1000);

    let mut rows = Vec::new();
    if show_events && let Some(notice) = s.recaps.notice.as_ref() {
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

    let home_env = s.home_master_env_id();
    let home_tid = s.home_master_thread_id().map(str::to_owned);
    let master_items = s.home_master_timeline_slice();

    // Collect server LaunchNotice `(env_id, thread_id)` pairs so we deduplicate local finished
    // cards that already have an authoritative HQ LaunchNotice follow-up in the transcript.
    let mut launch_notice_threads: HashSet<(String, String)> = HashSet::new();
    for item in master_items {
        if let TimelineItem::Notice {
            source_thread_id: Some(tid),
            source_environment_id,
            ..
        } = item
        {
            let env = source_environment_id
                .as_deref()
                .map(norm_env_id)
                .unwrap_or_else(|| home_env.clone());
            launch_notice_threads.insert((env, tid.clone()));
        }
    }

    // Partition HQ turns by `UserMessage` boundaries and resolve monotonic timestamps so older
    // unanchored/seeded work cards appear ABOVE newer chat turns rather than below them.
    let mut raw_spans: Vec<(usize, usize, String, Option<i64>, bool)> = Vec::new();
    if show_chat && home_tid.is_some() && !master_items.is_empty() {
        let mut start = 0usize;
        let mut current_id = master_items[0].id().to_owned();
        for (idx, item) in master_items.iter().enumerate() {
            if idx > 0 && matches!(item, TimelineItem::UserMessage { .. }) {
                let (raw_ms, has_ts) = turn_span_timestamp(&master_items[start..idx]);
                raw_spans.push((start, idx, current_id, raw_ms, has_ts));
                start = idx;
                current_id = item.id().to_owned();
            }
        }
        let (raw_ms, has_ts) = turn_span_timestamp(&master_items[start..]);
        raw_spans.push((start, master_items.len(), current_id, raw_ms, has_ts));
    }

    let mut prev_ms = i64::MIN;
    let mut turn_spans: Vec<TurnSpanInfo> = Vec::with_capacity(raw_spans.len());
    for idx in 0..raw_spans.len() {
        let (start, end, ref id, raw_ms, has_timestamp) = raw_spans[idx];
        let resolved = match raw_ms {
            Some(ms) => ms,
            None => raw_spans[idx + 1..]
                .iter()
                .find_map(|(_, _, _, ms, _)| ms.filter(|&m| m < i64::MAX))
                .unwrap_or(if prev_ms > i64::MIN { prev_ms } else { now_ms }),
        };
        let sort_ms = resolved.max(prev_ms);
        prev_ms = sort_ms;
        turn_spans.push(TurnSpanInfo {
            start,
            end,
            id: id.clone(),
            sort_ms,
            has_timestamp,
        });
    }

    let visible_entries: Vec<&MasterFeedEntry> = if show_events {
        s.master_feed
            .entries
            .iter()
            .filter(|e| {
                if !e.is_active() {
                    return false;
                }
                if matches!(e.kind, MasterFeedKind::PrChanged { .. }) {
                    // Never show unlinked org PRs or stale non-merged PR cards in HQ.
                    if e.is_unlinked_pr()
                        || s.thread_in_env(&e.env_id, &e.thread_id).is_none()
                        || s.is_pr_entry_stale(e)
                    {
                        return false;
                    }
                }
                if show_chat
                    && matches!(e.kind, MasterFeedKind::Finished { .. })
                    && launch_notice_threads.contains(&(norm_env_id(&e.env_id), e.thread_id.clone()))
                {
                    return false;
                }
                if filter == MasterStreamFilter::Actionable && s.is_master_entry_handled(e) {
                    return false;
                }
                true
            })
            .collect()
    } else {
        Vec::new()
    };

    let is_quiet_entry = |entry: &MasterFeedEntry| -> bool {
        if matches!(
            entry.kind,
            MasterFeedKind::PrChanged {
                change: crate::app::PrFlipKind::Merged | crate::app::PrFlipKind::ReadyToMerge,
                ..
            }
        ) {
            return true;
        }
        let thr = s.thread_in_env(&entry.env_id, &entry.thread_id);
        s.is_master_entry_handled(entry)
            && thr.is_some_and(|t| t.is_settled() || t.is_archived())
    };

    let push_entries_band = |rows: &mut Vec<MasterVirtualRow>,
                             band_id: &str,
                             entries: Vec<&MasterFeedEntry>,
                             add_divider: bool,
                             add_time_sections: bool| {
        if entries.is_empty() {
            return;
        }
        if add_divider {
            rows.push(MasterVirtualRow::SinceThenDivider {
                id: band_id.to_owned(),
            });
        }

        let mut seen_groups: HashSet<(String, String)> = HashSet::new();
        let mut pending_quiet: Vec<MasterFeedEntry> = Vec::new();
        let mut quiet_seq = 0usize;
        let mut last_time_bucket: Option<&'static str> = None;

        let flush_quiet = |rows: &mut Vec<MasterVirtualRow>,
                           pending: &mut Vec<MasterFeedEntry>,
                           seq: &mut usize| {
            if pending.is_empty() {
                return;
            }
            // Deduplicate settled threads by `(env_id, thread_id)` and merged PRs globally by
            // `(repo, number)` (preferring entries linked to a real thread, then latest timestamp)
            // so the same settled thread or GitHub PR merge across servers NEVER appears twice.
            let mut deduped: Vec<MasterFeedEntry> = Vec::new();
            let mut dismiss_ids: Vec<String> = Vec::new();
            let mut seen_keys: HashMap<String, usize> = HashMap::new();
            for item in pending.drain(..) {
                dismiss_ids.push(item.id.clone());
                let dkey = match &item.kind {
                    MasterFeedKind::PrChanged {
                        repository, number, ..
                    } => format!("pr/{}/{number}", repository.to_ascii_lowercase()),
                    _ => format!("thr/{}/{}", norm_env_id(&item.env_id), item.thread_id),
                };
                if let Some(&idx) = seen_keys.get(&dkey) {
                    let prev_merged = matches!(
                        deduped[idx].kind,
                        MasterFeedKind::PrChanged {
                            change: crate::app::PrFlipKind::Merged,
                            ..
                        }
                    );
                    let next_merged = matches!(
                        item.kind,
                        MasterFeedKind::PrChanged {
                            change: crate::app::PrFlipKind::Merged,
                            ..
                        }
                    );
                    let prev_has_thr = s
                        .thread_in_env(&deduped[idx].env_id, &deduped[idx].thread_id)
                        .is_some();
                    let next_has_thr = s.thread_in_env(&item.env_id, &item.thread_id).is_some();
                    let replace = (next_merged && !prev_merged)
                        || (next_merged == prev_merged
                            && ((next_has_thr && !prev_has_thr)
                                || (next_has_thr == prev_has_thr
                                    && item.happened_ms >= deduped[idx].happened_ms)));
                    if replace {
                        deduped[idx] = item;
                    }
                } else {
                    seen_keys.insert(dkey, deduped.len());
                    deduped.push(item);
                }
            }
            if !deduped.is_empty() {
                let id = format!("{band_id}/q{}", *seq);
                *seq += 1;
                rows.push(MasterVirtualRow::QuietBundle {
                    id,
                    entries: deduped,
                    dismiss_ids,
                });
            }
        };

        // Coalesce active PR alert cards (`CI failed`, `Changes requested`) to at most 1 card per
        // `(env_id, thread_id, change)` in this band, deduplicating globally by `(repo, number)`.
        #[derive(Clone)]
        struct PrAlertGroupAcc {
            primary: MasterFeedEntry,
            prs: Vec<(String, String, u64)>,
            dismiss_ids: Vec<String>,
        }
        let mut pr_alert_groups: HashMap<(String, String, crate::app::PrFlipKind), PrAlertGroupAcc> =
            HashMap::new();
        let mut pr_alert_last_idx: HashMap<(String, String, crate::app::PrFlipKind), usize> =
            HashMap::new();
        let mut seen_pr_global: HashSet<(String, u64)> = HashSet::new();
        for (idx, entry) in entries.iter().enumerate() {
            if is_quiet_entry(entry) {
                continue;
            }
            if let MasterFeedKind::PrChanged {
                repository,
                number,
                change,
            } = &entry.kind
            {
                let gkey = (
                    norm_env_id(&entry.env_id),
                    entry.thread_id.clone(),
                    *change,
                );
                let pr_key = (repository.to_ascii_lowercase(), *number);
                let acc = pr_alert_groups
                    .entry(gkey.clone())
                    .or_insert_with(|| PrAlertGroupAcc {
                        primary: (*entry).clone(),
                        prs: Vec::new(),
                        dismiss_ids: Vec::new(),
                    });
                acc.dismiss_ids.push(entry.id.clone());
                if entry.happened_ms >= acc.primary.happened_ms {
                    acc.primary = (*entry).clone();
                }
                if seen_pr_global.insert(pr_key) {
                    acc.prs
                        .push((entry.id.clone(), repository.clone(), *number));
                }
                pr_alert_last_idx.insert(gkey, idx);
            }
        }
        for acc in pr_alert_groups.values_mut() {
            acc.prs.sort_by_key(|(_, _, n)| *n);
        }

        for (idx, entry) in entries.into_iter().enumerate() {
            if is_quiet_entry(entry) {
                pending_quiet.push(entry.clone());
                continue;
            }
            if let MasterFeedKind::PrChanged { change, .. } = &entry.kind {
                let gkey = (
                    norm_env_id(&entry.env_id),
                    entry.thread_id.clone(),
                    *change,
                );
                if pr_alert_last_idx.get(&gkey).copied() != Some(idx) {
                    continue;
                }
                let Some(acc) = pr_alert_groups.remove(&gkey) else {
                    continue;
                };
                if acc.prs.is_empty() {
                    continue;
                }
                flush_quiet(rows, &mut pending_quiet, &mut quiet_seq);
                if add_time_sections {
                    let bucket = time_section_label(acc.primary.happened_ms, now_sec);
                    if last_time_bucket != Some(bucket) {
                        last_time_bucket = Some(bucket);
                        rows.push(MasterVirtualRow::TimeSection {
                            id: format!("{band_id}/{bucket}"),
                            label: bucket,
                        });
                    }
                }
                rows.push(MasterVirtualRow::EventCard {
                    entry: acc.primary,
                    grouped_prs: acc.prs,
                    dismiss_ids: acc.dismiss_ids,
                });
                continue;
            }
            flush_quiet(rows, &mut pending_quiet, &mut quiet_seq);

            if add_time_sections {
                let bucket = time_section_label(entry.happened_ms, now_sec);
                if last_time_bucket != Some(bucket) {
                    last_time_bucket = Some(bucket);
                    rows.push(MasterVirtualRow::TimeSection {
                        id: format!("{band_id}/{bucket}"),
                        label: bucket,
                    });
                }
            }

            // ONLY explicit parallel fan-out batches (`Launched { batch_id: Some(_), .. }`) render
            // as a Batch card. Regular sidebar folders (`ThreadShell.group`) NEVER collapse
            // unrelated threads into a confusing "2 of 19 done" dump.
            if let MasterFeedKind::Launched {
                batch_id: Some(_),
                group_id: Some(gid),
                group_name,
            } = &entry.kind
            {
                let gkey = (norm_env_id(&entry.env_id), gid.clone());
                let members: Vec<String> = s
                    .threads_in_env(&entry.env_id)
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
                    if seen_groups.insert(gkey) {
                        let resolved_name = group_name
                            .clone()
                            .filter(|n| !n.trim().is_empty())
                            .or_else(|| {
                                members
                                    .first()
                                    .and_then(|tid| s.thread_in_env(&entry.env_id, tid))
                                    .and_then(|t| t.group.as_deref())
                                    .map(|g| g.name.clone())
                                    .filter(|n| !n.trim().is_empty())
                            })
                            .unwrap_or_else(|| "Parallel batch".to_owned());
                        rows.push(MasterVirtualRow::BatchGroup {
                            key: format!("{band_id}/{}/{gid}", entry.env_id),
                            band_id: band_id.to_owned(),
                            env_id: entry.env_id.clone(),
                            group_id: gid.clone(),
                            group_name: resolved_name,
                            member_ids: members,
                            happened_ms: entry.happened_ms,
                        });
                    }
                    continue;
                }
            }
            rows.push(MasterVirtualRow::EventCard {
                dismiss_ids: vec![entry.id.clone()],
                entry: entry.clone(),
                grouped_prs: Vec::new(),
            });
        }
        flush_quiet(rows, &mut pending_quiet, &mut quiet_seq);
    };

    if let Some(ref mtid) = home_tid
        && !turn_spans.is_empty()
    {
        let mut item_to_turn_idx: HashMap<&str, usize> = HashMap::new();
        for (t_idx, span) in turn_spans.iter().enumerate() {
            for item in &master_items[span.start..span.end] {
                if matches!(
                    item,
                    TimelineItem::UserMessage { .. } | TimelineItem::AssistantMessage { .. }
                ) {
                    item_to_turn_idx.insert(item.id(), t_idx);
                }
            }
        }

        let mut pre_entries: Vec<&MasterFeedEntry> = Vec::new();
        let mut post_turn: Vec<Vec<&MasterFeedEntry>> = vec![Vec::new(); turn_spans.len()];
        for entry in visible_entries {
            // Historical `seed/` cards always position purely by `happened_ms`. Live events honor
            // their explicit turn anchor unless their timestamp predates that turn beyond clock skew.
            let anchored_idx = if entry.id.starts_with("seed/") {
                None
            } else {
                entry
                    .after_master_msg_id
                    .as_deref()
                    .and_then(|id| item_to_turn_idx.get(id).copied())
                    .filter(|&t_idx| {
                        let span = &turn_spans[t_idx];
                        !(span.has_timestamp
                            && span.sort_ms < i64::MAX
                            && entry.happened_ms.saturating_add(ANCHOR_CLOCK_SKEW_MS)
                                < span.sort_ms)
                    })
            };

            if let Some(t_idx) = anchored_idx {
                post_turn[t_idx].push(entry);
            } else {
                let slot = turn_spans.partition_point(|span| span.sort_ms <= entry.happened_ms);
                if slot == 0 {
                    pre_entries.push(entry);
                } else {
                    post_turn[slot - 1].push(entry);
                }
            }
        }

        pre_entries.sort_by(|a, b| {
            a.happened_ms
                .cmp(&b.happened_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        push_entries_band(&mut rows, "pre", pre_entries, false, true);

        let total_turns = turn_spans.len();
        for (idx, (span, mut band)) in turn_spans.into_iter().zip(post_turn).enumerate() {
            let is_last = idx + 1 == total_turns;
            rows.push(MasterVirtualRow::MasterTurn {
                env_id: home_env.clone(),
                thread_id: mtid.clone(),
                start: span.start,
                end: span.end,
                id: span.id.clone(),
                is_last,
            });
            band.sort_by(|a, b| {
                a.happened_ms
                    .cmp(&b.happened_ms)
                    .then_with(|| a.id.cmp(&b.id))
            });
            let band_id = if is_last { "tail" } else { span.id.as_str() };
            push_entries_band(&mut rows, band_id, band, true, is_last);
        }
    } else {
        let mut tail = visible_entries;
        tail.sort_by(|a, b| {
            a.happened_ms
                .cmp(&b.happened_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        push_entries_band(&mut rows, "tail", tail, false, true);
    }

    if rows.is_empty() {
        rows.push(MasterVirtualRow::StarterEmpty);
    }
    rows
}

/// Returns `(env_id, thread_id, element_key)` in the EXACT top-to-bottom visual order rendered by
/// `master_virtual_stream`, so `j` / `k` keyboard triage walks cards deterministically.
pub(crate) fn visible_master_triage_targets(s: &AppState) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    for row in build_master_virtual_rows(s) {
        match row {
            MasterVirtualRow::EventCard { entry, .. } => {
                if s.thread_in_env(&entry.env_id, &entry.thread_id).is_none() {
                    continue;
                }
                let env = norm_env_id(&entry.env_id);
                if seen.insert((env.clone(), entry.thread_id.clone())) {
                    out.push((
                        env,
                        entry.thread_id,
                        format!("master-event-peek/{}", entry.id),
                    ));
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
        member_rows = member_rows.child(
            row()
                .key(format!("master-batch-member/{band_id}/{env_id}/{tid}"))
                .role("button")
                .label(format!("Peek {title}"))
                .w_full()
                .px(6.0)
                .py(4.0)
                .gap(8.0)
                .radius(5.0)
                .center_y()
                .cursor(Cursor::Pointer)
                .fill(if peeked {
                    c.bg_accent.alpha(0.12)
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(c.layer_02)
                .on_press(move |s: &mut AppState| {
                    s.master_peek_thread(p_env.clone(), p_tid.clone());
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

    let mut actions = row().gap(6.0).pt(4.0).center_y().child(
        small_button(
            format!("master-batch-ask/{band_id}/{env_id}/{group_id}"),
            "Ask HQ",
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
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(status_dot(if done_count == member_ids.len() {
                    c.success.fg
                } else {
                    c.text_accent
                }))
                .child(
                    text(group_name.to_owned())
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

/// Renders a folded quiet receipt bundle (deduplicated ready-to-merge PRs, merged PRs, and
/// settled threads) as one calm expandable line so routine updates never flood HQ with full cards.
fn render_quiet_bundle(
    s: &AppState,
    bundle_id: &str,
    entries: &[MasterFeedEntry],
    dismiss_ids: &[String],
    k: &Kit,
) -> El {
    let c = &k.c;
    let now_sec = s.adjusted_epoch_ms().div_euclid(1000);
    let expanded = s.master_feed.expanded_quiet_bundles.contains(bundle_id);

    let mut ready_nums: Vec<u64> = Vec::new();
    let mut ready_threads: HashSet<(String, String)> = HashSet::new();
    let mut merged_nums: Vec<u64> = Vec::new();
    let mut settled_titles: Vec<String> = Vec::new();

    for entry in entries {
        match &entry.kind {
            MasterFeedKind::PrChanged {
                number,
                change: crate::app::PrFlipKind::ReadyToMerge,
                ..
            } => {
                ready_nums.push(*number);
                ready_threads.insert((norm_env_id(&entry.env_id), entry.thread_id.clone()));
            }
            MasterFeedKind::PrChanged {
                number,
                change: crate::app::PrFlipKind::Merged,
                ..
            } => {
                merged_nums.push(*number);
            }
            _ => {
                let t = s
                    .thread_in_env(&entry.env_id, &entry.thread_id)
                    .map(|t| single_line_title(&t.title))
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| "Thread".to_owned());
                settled_titles.push(t);
            }
        }
    }

    let (count_lbl, summary_tail) =
        if !ready_nums.is_empty() && merged_nums.is_empty() && settled_titles.is_empty() {
            let n = ready_nums.len();
            let count = if n == 1 {
                "1 PR ready to merge".to_owned()
            } else {
                format!("{n} PRs ready to merge")
            };
            let range = format_pr_numbers(&ready_nums);
            let tail = if ready_threads.len() == 1
                && let Some((env, tid)) = ready_threads.iter().next()
                && let Some(title) = s
                    .thread_in_env(env, tid)
                    .map(|t| single_line_title(&t.title))
                    .filter(|t| !t.is_empty())
            {
                format!("{range} · {title}")
            } else {
                range
            };
            (count, tail)
        } else if ready_nums.is_empty() && !merged_nums.is_empty() && settled_titles.is_empty() {
            let n = merged_nums.len();
            let count = if n == 1 {
                "1 PR merged".to_owned()
            } else {
                format!("{n} PRs merged")
            };
            (count, format_pr_numbers(&merged_nums))
        } else {
            let count = if entries.len() == 1 {
                "1 quiet update".to_owned()
            } else {
                format!("{} quiet updates", entries.len())
            };
            let mut parts: Vec<String> = Vec::new();
            if !ready_nums.is_empty() {
                let n = ready_nums.len();
                let lbl = if n == 1 { "PR ready" } else { "PRs ready" };
                parts.push(format!("{n} {lbl} ({})", format_pr_numbers(&ready_nums)));
            }
            if !merged_nums.is_empty() {
                let n = merged_nums.len();
                let lbl = if n == 1 { "PR merged" } else { "PRs merged" };
                parts.push(format!("{n} {lbl} ({})", format_pr_numbers(&merged_nums)));
            }
            for title in settled_titles.iter().take(2) {
                parts.push(format!("{title} settled"));
            }
            if settled_titles.len() > 2 {
                parts.push(format!("+{} more", settled_titles.len() - 2));
            }
            (count, parts.join(", "))
        };

    let toggle_id = bundle_id.to_owned();
    let d_ids = dismiss_ids.to_vec();
    let header = row()
        .w_full()
        .radius(k.radius.sm)
        .center_y()
        .fill(c.layer_01.alpha(0.55))
        .border(1.0, c.border_weak)
        .child(
            row()
                .key(format!("master-quiet-toggle/{bundle_id}"))
                .role("button")
                .tab_stop(k)
                .label(format!("Toggle {count_lbl}"))
                .grow(1.0)
                .min_w(0.0)
                .px(10.0)
                .py(7.0)
                .gap(7.0)
                .radius(k.radius.sm)
                .center_y()
                .cursor(Cursor::Pointer)
                .hover_fill(c.layer_02.alpha(0.7))
                .on_press(move |s: &mut AppState| {
                    s.master_feed.toggle_quiet_bundle(toggle_id.clone());
                })
                .child(icon(&ICON_CHECK, 11.0).color(c.success.fg))
                .child(
                    text(count_lbl)
                        .font(k.ty.small_medium)
                        .color(c.text_base)
                        .nowrap(),
                )
                .child(
                    text(format!("· {summary_tail}"))
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .truncate(),
                )
                .child(
                    text(if expanded { "Hide" } else { "Show" })
                        .font(k.ty.small)
                        .color(c.text_faint)
                        .nowrap(),
                )
                .child(
                    icon(
                        if expanded {
                            &ICON_CHEVRON_UP
                        } else {
                            &ICON_CHEVRON_DOWN
                        },
                        10.0,
                    )
                    .color(c.text_faint),
                ),
        )
        .child(
            row()
                .key(format!("master-quiet-dismiss/{bundle_id}"))
                .role("button")
                .tab_stop(k)
                .label("Dismiss quiet updates")
                .size(24.0, 24.0)
                .mr(4.0)
                .radius(5.0)
                .center()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .hover_fill(c.layer_02)
                .on_press(move |s: &mut AppState| {
                    s.dismiss_master_entries(&d_ids);
                })
                .child(icon(&ICON_CLOSE, 10.0).color(c.text_faint)),
        );

    let mut wrap = col().w_full().gap(4.0).child(header);
    if expanded {
        let mut details = col()
            .w_full()
            .px(10.0)
            .py(6.0)
            .gap(4.0)
            .radius(k.radius.sm)
            .fill(c.layer_01.alpha(0.4))
            .border(1.0, c.border_weak);
        for entry in entries {
            let age = format_age_bucket(entry.happened_ms, now_sec);
            let thr = s.thread_in_env(&entry.env_id, &entry.thread_id);
            let env_label = s.env_label_for(&entry.env_id);
            let is_remote = norm_env_id(&s.environment.environment_id) != norm_env_id(&entry.env_id);
            let is_ready_pr = matches!(
                entry.kind,
                MasterFeedKind::PrChanged {
                    change: crate::app::PrFlipKind::ReadyToMerge,
                    ..
                }
            );
            let row_text = match &entry.kind {
                MasterFeedKind::PrChanged {
                    repository,
                    number,
                    change: crate::app::PrFlipKind::ReadyToMerge,
                } => {
                    let pr_title = s
                        .live_pr_entry(&entry.env_id, repository, *number)
                        .map(|p| single_line_title(&p.title))
                        .filter(|t| !t.is_empty())
                        .or_else(|| {
                            thr.map(|t| single_line_title(&t.title))
                                .filter(|t| !t.is_empty())
                        });
                    match (pr_title, is_remote) {
                        (Some(t), true) => format!("PR #{number} · {t} · {env_label}"),
                        (Some(t), false) => format!("PR #{number} · {t}"),
                        (None, true) => format!("PR #{number} ready · {repository} · {env_label}"),
                        (None, false) => format!("PR #{number} ready · {repository}"),
                    }
                }
                MasterFeedKind::PrChanged {
                    repository, number, ..
                } => {
                    if is_remote {
                        format!("PR #{number} merged · {repository} · {env_label}")
                    } else {
                        format!("PR #{number} merged · {repository}")
                    }
                }
                _ => {
                    let title = thr
                        .map(|t| single_line_title(&t.title))
                        .filter(|t| !t.is_empty())
                        .unwrap_or_else(|| "Thread".to_owned());
                    if is_remote {
                        format!("Settled · {title} · {env_label}")
                    } else {
                        format!("Settled · {title}")
                    }
                }
            };
            let is_settled = !matches!(entry.kind, MasterFeedKind::PrChanged { .. })
                && thr.is_some_and(ThreadShell::is_settled);
            let lead_icon = if is_ready_pr {
                status_dot(c.success.fg)
            } else {
                icon(&ICON_CHECK, 10.5).color(c.text_faint)
            };
            let mut item_row = row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(lead_icon)
                .child(
                    text(row_text)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small)
                        .color(if is_ready_pr { c.text_base } else { c.text_muted })
                        .truncate(),
                )
                .child(text(age).font(k.ty.small).color(c.text_faint).nowrap());
            if let MasterFeedKind::PrChanged {
                repository,
                number,
                change: crate::app::PrFlipKind::ReadyToMerge,
            } = &entry.kind
            {
                let o_env = entry.env_id.clone();
                let o_repo = repository.clone();
                let o_num = *number;
                let o_tid = entry.thread_id.clone();
                item_row = item_row.child(
                    small_button(
                        format!("master-quiet-open-pr/{bundle_id}/{}", entry.id),
                        "Open PR",
                        ButtonVariant::Ghost,
                    )
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.open_pr_from_master(&o_env, &o_repo, o_num, Some(&o_tid), tx);
                    })
                    .build(k),
                );
            } else if is_settled {
                let u_env = entry.env_id.clone();
                let u_tid = entry.thread_id.clone();
                item_row = item_row.child(
                    small_button(
                        format!("master-quiet-undo/{bundle_id}/{}", entry.id),
                        "Undo",
                        ButtonVariant::Ghost,
                    )
                    .on_press(move |s: &mut AppState| s.unsettle_from_master(&u_env, &u_tid))
                    .build(k),
                );
            } else if thr.is_some() {
                let o_env = entry.env_id.clone();
                let o_tid = entry.thread_id.clone();
                item_row = item_row.child(
                    small_button(
                        format!("master-quiet-open/{bundle_id}/{}", entry.id),
                        "Open",
                        ButtonVariant::Ghost,
                    )
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.open_thread_from_master(&o_env, &o_tid, tx);
                    })
                    .build(k),
                );
            }
            details = details.child(item_row);
        }
        wrap = wrap.child(details);
    }
    wrap
}

fn render_event_card(
    s: &AppState,
    entry: &MasterFeedEntry,
    grouped_prs: &[(String, String, u64)],
    dismiss_ids: &[String],
    k: &Kit,
) -> El {
    let c = &k.c;
    let now_sec = s.adjusted_epoch_ms().div_euclid(1000);
    let age = format_age_bucket(entry.happened_ms, now_sec);
    let thr = s.thread_in_env(&entry.env_id, &entry.thread_id);
    let env_label = s.env_label_for(&entry.env_id);
    let is_remote = norm_env_id(&s.environment.environment_id) != norm_env_id(&entry.env_id);
    let has_real_thread = thr.is_some();
    let peeked = has_real_thread && is_peeked_thread(s, &entry.env_id, &entry.thread_id);
    let is_pr_alert = matches!(
        entry.kind,
        MasterFeedKind::PrChanged {
            change: crate::app::PrFlipKind::ChecksFailed | crate::app::PrFlipKind::ChangesRequested,
            ..
        }
    );

    let title = thr
        .map(|t| single_line_title(&t.title))
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| match &entry.kind {
            MasterFeedKind::PrChanged {
                repository, number, ..
            } => format!("{repository} #{number}"),
            _ => "Thread".to_owned(),
        });
    let proj = thr
        .map(|t| s.project_title_in_env(&entry.env_id, &t.project_id))
        .filter(|p| !p.is_empty());

    let (dot_col, badge_text, badge_fg, badge_bg) = match &entry.kind {
        MasterFeedKind::Finished { .. } => (
            c.success.fg,
            "Finished".to_owned(),
            c.success.fg,
            c.success.fg.alpha(0.14),
        ),
        MasterFeedKind::Failed { .. } => (
            c.danger.fg,
            "Failed".to_owned(),
            c.danger.fg,
            c.danger.fg.alpha(0.14),
        ),
        MasterFeedKind::PlanReady { .. } => (
            c.text_accent,
            "Plan ready".to_owned(),
            c.text_accent,
            c.bg_accent.alpha(0.14),
        ),
        MasterFeedKind::Launched { .. } => {
            let busy = thr.is_some_and(ThreadShell::is_working_or_waiting);
            if busy {
                (
                    c.text_accent,
                    "Working".to_owned(),
                    c.text_accent,
                    c.bg_accent.alpha(0.14),
                )
            } else {
                (
                    c.success.fg,
                    "Launched".to_owned(),
                    c.text_muted,
                    c.layer_02,
                )
            }
        }
        MasterFeedKind::PrChanged { number, change, .. } => {
            let badge = if grouped_prs.len() > 1 {
                format!("{} · {} PRs", change.label(), grouped_prs.len())
            } else {
                format!("PR #{number} · {}", change.label())
            };
            (
                match change {
                    crate::app::PrFlipKind::ChecksFailed
                    | crate::app::PrFlipKind::ChangesRequested => c.warning.fg,
                    _ => c.success.fg,
                },
                badge,
                match change {
                    crate::app::PrFlipKind::ChecksFailed
                    | crate::app::PrFlipKind::ChangesRequested => c.warning.fg,
                    _ => c.success.fg,
                },
                match change {
                    crate::app::PrFlipKind::ChecksFailed
                    | crate::app::PrFlipKind::ChangesRequested => c.warning.fg.alpha(0.14),
                    _ => c.success.fg.alpha(0.14),
                },
            )
        }
    };

    let excerpt = if is_pr_alert && !grouped_prs.is_empty() {
        String::new()
    } else {
        master_card_preview(s, entry, thr)
    };
    let diff_stats = has_real_thread
        .then(|| s.thread_diff_stats_in_env(&entry.env_id, &entry.thread_id))
        .flatten();

    // Calm Row 1 left (clickable to peek): dot + bold title + status badge + optional diff stat.
    let mut title_row = row()
        .w_full()
        .gap(7.0)
        .center_y()
        .child(status_dot(dot_col))
        .child(
            text(title.clone())
                .shrink()
                .min_w(0.0)
                .font(k.ty.ui_medium)
                .color(c.text_strong)
                .truncate(),
        )
        .child(chip_pill(badge_text, badge_fg, badge_bg, k))
        .child(el().grow(1.0));

    if let Some((adds, dels)) = diff_stats {
        title_row = title_row.child(
            row()
                .h(18.0)
                .px(6.0)
                .gap(4.0)
                .radius(4.5)
                .center()
                .shrink_by(0.0)
                .fill(c.layer_02)
                .child(
                    text(format!("+{adds}"))
                        .font(k.ty.small.mono())
                        .color(c.success.fg)
                        .nowrap(),
                )
                .child(
                    text(format!("-{dels}"))
                        .font(k.ty.small.mono())
                        .color(c.danger.fg)
                        .nowrap(),
                ),
        );
    }

    // Clickable upper card body (title + 2-line preview) opens Peek without interfering with the
    // top-right dismiss button, clickable PR chips, or footer actions.
    let mut clickable_top = col().grow(1.0).min_w(0.0).gap(5.0).child(title_row);
    if !excerpt.is_empty() {
        clickable_top = clickable_top.child(
            text(excerpt)
                .w_full()
                .font(k.ty.small)
                .color(c.text_muted)
                .wrap(),
        );
    }
    if has_real_thread {
        let p_env = entry.env_id.clone();
        let p_tid = entry.thread_id.clone();
        clickable_top = clickable_top
            .key(format!("master-event-peek/{}", entry.id))
            .role("button")
            .label(format!("Peek {title}"))
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut AppState| {
                s.master_peek_thread(p_env.clone(), p_tid.clone());
            });
    }

    let d_ids = if dismiss_ids.is_empty() {
        vec![entry.id.clone()]
    } else {
        dismiss_ids.to_vec()
    };
    let top_right = row()
        .gap(4.0)
        .center_y()
        .shrink_by(0.0)
        .child(text(age).font(k.ty.small).color(c.text_faint).nowrap())
        .child(
            row()
                .key(format!("master-event-dismiss/{}", entry.id))
                .role("button")
                .tab_stop(k)
                .label(format!("Dismiss {title} from HQ"))
                .size(20.0, 20.0)
                .radius(5.0)
                .center()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .hover_fill(c.layer_02)
                .on_press(move |s: &mut AppState| s.dismiss_master_entries(&d_ids))
                .child(icon(&ICON_CLOSE, 10.0).color(c.text_faint)),
        );

    let top_cluster = row()
        .w_full()
        .gap(6.0)
        .items_start()
        .child(clickable_top)
        .child(top_right);

    // Compact clickable PR chips for coalesced or single PR alerts (`CI failed` / `Changes requested`).
    let pr_chips_row = if is_pr_alert && !grouped_prs.is_empty() {
        let mut chips = row().w_full().gap(6.0).flex_wrap();
        for (_eid, repo, num) in grouped_prs.iter().take(6) {
            let live_title = s
                .live_pr_entry(&entry.env_id, repo, *num)
                .map(|p| single_line_title(&p.title))
                .filter(|t| !t.is_empty());
            let chip_lbl = if grouped_prs.len() == 1
                && let Some(t) = live_title
            {
                format!("PR #{num} · {t}")
            } else {
                format!("PR #{num}")
            };
            let o_env = entry.env_id.clone();
            let o_repo = repo.clone();
            let o_num = *num;
            let o_tid = entry.thread_id.clone();
            chips = chips.child(
                row()
                    .key(format!("master-event-pr/{}/{num}", entry.id))
                    .role("button")
                    .tab_stop(k)
                    .label(format!("Open PR #{num}"))
                    .h(22.0)
                    .px(7.0)
                    .radius(4.5)
                    .center_y()
                    .cursor(Cursor::Pointer)
                    .fill(c.bg_base)
                    .hover_fill(c.layer_02)
                    .border(1.0, c.warning.fg.alpha(0.38))
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.open_pr_from_master(&o_env, &o_repo, o_num, Some(&o_tid), tx);
                    })
                    .child(
                        text(chip_lbl)
                            .font(k.ty.small.mono())
                            .color(c.warning.fg)
                            .truncate(),
                    ),
            );
        }
        if grouped_prs.len() > 6 {
            chips = chips.child(
                text(format!("+{} more", grouped_prs.len() - 6))
                    .font(k.ty.small)
                    .color(c.text_faint)
                    .nowrap(),
            );
        }
        Some(chips)
    } else {
        None
    };

    // Quiet metadata line on the left of the footer (repo · PR #N · remote server), avoiding
    // conflicting PR badges on `PrChanged` events.
    let mut meta_parts: Vec<String> = Vec::new();
    if let Some(p) = proj {
        meta_parts.push(p);
    }
    if !matches!(entry.kind, MasterFeedKind::PrChanged { .. })
        && let Some(pr) = thr.and_then(|t| t.active_pull_requests().into_iter().next())
    {
        meta_parts.push(format!("PR #{}", pr.number));
    }
    if is_remote {
        meta_parts.push(env_label);
    }
    let meta_line = meta_parts.join(" · ");

    let mut footer = row().w_full().gap(6.0).pt(2.0).center_y();
    if !meta_line.is_empty() {
        footer = footer.child(
            text(meta_line)
                .shrink()
                .min_w(0.0)
                .font(k.ty.small)
                .color(c.text_faint)
                .truncate(),
        );
    }
    footer = footer.child(el().grow(1.0));

    if has_real_thread {
        let r_env = entry.env_id.clone();
        let r_tid = entry.thread_id.clone();
        let a_env = entry.env_id.clone();
        let a_tid = entry.thread_id.clone();
        let a_title = title.clone();
        let s_env = entry.env_id.clone();
        let s_tid = entry.thread_id.clone();
        let o_env = entry.env_id.clone();
        let o_tid = entry.thread_id.clone();

        if matches!(entry.kind, MasterFeedKind::PlanReady { .. })
            && thr.is_some_and(ThreadShell::has_actionable_plan)
        {
            let i_env = entry.env_id.clone();
            let i_tid = entry.thread_id.clone();
            footer = footer.child(
                small_button(
                    format!("master-event-impl/{}", entry.id),
                    "Implement plan",
                    ButtonVariant::Contrast,
                )
                .on_press(move |s: &mut AppState| s.implement_plan_from_master(&i_env, &i_tid))
                .build(k),
            );
        }

        footer = footer
            .child(
                small_button(
                    format!("master-event-reply/{}", entry.id),
                    "Reply",
                    ButtonVariant::Outline,
                )
                .on_press(move |s: &mut AppState| {
                    s.enter_master_reply_mode(r_env.clone(), r_tid.clone());
                })
                .build(k),
            )
            .child(
                small_button(
                    format!("master-event-ask/{}", entry.id),
                    "Ask HQ",
                    ButtonVariant::Outline,
                )
                .on_press(move |s: &mut AppState| {
                    s.ask_master_about_thread(&a_env, &a_tid, a_title.clone());
                })
                .build(k),
            )
            .child(
                small_button(
                    format!("master-event-settle/{}", entry.id),
                    "✓ Settle",
                    ButtonVariant::Ghost,
                )
                .on_press(move |s: &mut AppState| s.settle_from_master(&s_env, &s_tid))
                .build(k),
            )
            .child(
                small_button(
                    format!("master-event-open/{}", entry.id),
                    "↗",
                    ButtonVariant::Ghost,
                )
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.open_thread_from_master(&o_env, &o_tid, tx);
                })
                .build(k),
            );
    }

    let inner = col()
        .key(format!("master-event-body/{}", entry.id))
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .px(12.0)
        .py(10.0)
        .gap(5.0)
        .child(top_cluster)
        .children(pr_chips_row)
        .child(footer);

    let left_accent = if peeked {
        Some((3.0, c.bg_accent))
    } else if is_pr_alert {
        Some((2.5, c.warning.fg.alpha(0.85)))
    } else {
        None
    };

    row()
        .w_full()
        .radius(k.radius.md)
        .clip_rounded(k.radius.md)
        .items_stretch()
        .fill(if peeked {
            c.bg_accent.alpha(0.08)
        } else {
            c.layer_01
        })
        .hover_fill(if peeked {
            c.bg_accent.alpha(0.11)
        } else {
            c.layer_02.alpha(0.75)
        })
        .border(
            1.0,
            if peeked {
                c.bg_accent.alpha(0.52)
            } else {
                c.border_weak
            },
        )
        .children(left_accent.map(|(w, fill_col)| {
            el().key(format!("master-event-accent/{}", entry.id))
                .w(w)
                .shrink_by(0.0)
                .fill(fill_col)
        }))
        .child(inner)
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
                    text("HQ")
                        .font(k.ty.ui_medium)
                        .color(c.text_strong),
                ),
        )
        .child(
            text("Completed work, batches, and PR updates stream here at zero token cost. Drop any task here to have HQ launch and coordinate threads across servers.")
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
            if !crate::app::in_popout_window(tx) {
                s.apply_pending_layout_effects(tx);
            }
        });
        box_col = box_col.child(chip);
    }
    box_col
}

/// Virtualized interleaved Master stream (Left column of Option D).
fn master_virtual_stream(
    s: &AppState,
    rows: Vec<MasterVirtualRow>,
    feed_w: f32,
    scroll_key: String,
    k: &Kit,
) -> El {
    let rows = Rc::new(rows);
    let row_count = rows.len();
    let rows_key = Rc::clone(&rows);
    let rows_build = Rc::clone(&rows);
    let k_rc = Rc::new(k.clone());
    let scroll_for_turn = scroll_key.clone();
    let global_interactive = timeline::timeline_global_interactive_hash(s);

    let list = col()
        .key(format!("master-stream/{scroll_key}"))
        .w_full()
        .max_w(STREAM_MAX_W)
        .min_w(0.0)
        .gap(10.0)
        .growth(GrowthSpec::default())
        .virtual_rows(
            row_count,
            96.0,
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
                        row()
                            .w_full()
                            .px(10.0)
                            .py(7.0)
                            .gap(8.0)
                            .radius(k_rc.radius.md)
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
                                small_button("master-recap-view", "View →", ButtonVariant::Ghost)
                                    .on_press(|s: &mut AppState| s.master_peek_recap())
                                    .build(&k_rc),
                            )
                    }
                    MasterVirtualRow::StarterEmpty => render_starter_empty(&k_rc),
                    MasterVirtualRow::MasterTurn {
                        env_id,
                        thread_id,
                        start,
                        end,
                        is_last,
                        ..
                    } => {
                        let slice = st.timeline_slice_in_env(env_id, thread_id);
                        if *start >= slice.len() {
                            return el();
                        }
                        let clamped_end = (*end).min(slice.len());
                        let is_active = *is_last && st.is_master_busy();
                        timeline::render_master_turn_slice(
                            st,
                            env_id,
                            thread_id,
                            &slice[*start..clamped_end],
                            *start,
                            is_active,
                            &scroll_for_turn,
                            feed_w,
                            global_interactive,
                            &k_rc,
                        )
                    }
                    MasterVirtualRow::SinceThenDivider { id } => {
                        let c = &k_rc.c;
                        row()
                            .w_full()
                            .gap(8.0)
                            .center_y()
                            .child(h_hairline(&k_rc).key(format!("master-since-l-div/{id}")).grow(1.0))
                            .child(
                                text("SINCE THEN")
                                    .font(k_rc.ty.small_medium)
                                    .color(c.text_faint)
                                    .nowrap(),
                            )
                            .child(h_hairline(&k_rc).key(format!("master-since-r-div/{id}")).grow(1.0))
                    }
                    MasterVirtualRow::TimeSection { id, label } => {
                        let c = &k_rc.c;
                        row()
                            .w_full()
                            .pt(2.0)
                            .gap(8.0)
                            .center_y()
                            .child(
                                text(*label)
                                    .font(k_rc.ty.small_medium)
                                    .color(c.text_faint)
                                    .nowrap(),
                            )
                            .child(h_hairline(&k_rc).key(format!("master-time-line-div/{id}")).grow(1.0))
                    }
                    MasterVirtualRow::BatchGroup {
                        band_id,
                        env_id,
                        group_id,
                        group_name,
                        member_ids,
                        happened_ms,
                        ..
                    } => render_batch_card(
                        st,
                        band_id,
                        env_id,
                        group_id,
                        group_name,
                        member_ids,
                        *happened_ms,
                        &k_rc,
                    ),
                    MasterVirtualRow::EventCard {
                        entry,
                        grouped_prs,
                        dismiss_ids,
                    } => render_event_card(st, entry, grouped_prs, dismiss_ids, &k_rc),
                    MasterVirtualRow::QuietBundle {
                        id,
                        entries,
                        dismiss_ids,
                    } => render_quiet_bundle(st, id, entries, dismiss_ids, &k_rc),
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
            .py(12.0)
            .items_center()
            .scroll(ScrollSpec { stick_bottom: true })
            .scroll_anchor()
            .on_at_bottom_if(|s: &mut AppState, at_bottom: bool| {
                let next = !at_bottom;
                let changed = s.master.away_from_bottom != next;
                s.master.away_from_bottom = next;
                changed
            })
            .child(list),
        k,
    );

    let stage = col()
        .key("master-home-stage")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .children(working_popover(s, k).map(|pop| {
            col()
                .w_full()
                .px(16.0)
                .pt(8.0)
                .items_center()
                .child(col().w_full().max_w(STREAM_MAX_W).child(pop))
        }))
        .children(master_live_working_strip(s, k).map(|strip| {
            col()
                .w_full()
                .px(16.0)
                .pt(8.0)
                .items_center()
                .child(strip)
        }))
        .child(scroll);
    attach_master_stage_popovers(stage, s, scroll_key_jump, true, k)
}

/// Renders one live inline-actionable card (`Needs you` inline section OR inside a stacked sheet).
fn render_needs_you_card(
    s: &AppState,
    item: &AttentionItem,
    is_first_approval: bool,
    in_sheet: bool,
    in_popout: bool,
    k: &Kit,
) -> El {
    let pfx = if in_sheet { "master-ask-sheet" } else { "master-ask" };
    let c = &k.c;
    let focused_env = norm_env_id(&s.environment.environment_id);
    let env_id = norm_env_id(item.resolved_env_id(&focused_env));
    let stable_key = item.stable_key(&focused_env);
    let (source, title) = s.attention_source(item);
    let is_remote = env_id != focused_env;
    let env_label = s.env_label_for(&env_id);
    let runtime_key = item.runtime_key();
    let can_respond = s.can_respond_in_env(&env_id);

    let border_col = match item.kind {
        AttentionKind::Failed => c.danger.fg.alpha(0.45),
        AttentionKind::PlanReady => c.bg_accent.alpha(0.45),
        _ => c.warning.fg.alpha(0.45),
    };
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
        .px(10.0)
        .py(10.0)
        .gap(6.0)
        .radius(k.radius.md)
        .fill(c.layer_01)
        .border(1.0, border_col)
        .child(header);

    match item.kind {
        AttentionKind::Approval => {
            let req_item = s.pending_request_in_env(&env_id, &runtime_key);
            // Never auto-expand a newly promoted approval while the pointer hovers over the rail.
            let allow_auto = is_first_approval && !s.master_feed.needs_you_hover_frozen;
            let expanded = s.master_feed.is_approval_expanded(&stable_key, allow_auto);
            if let Some(full_item @ TimelineItem::ApprovalRequest(req)) = req_item {
                if expanded {
                    card = card.child(
                        el().w_full()
                            .px(8.0)
                            .py(6.0)
                            .radius(k.radius.sm)
                            .fill(c.bg_deep)
                            .border(1.0, c.border_weak)
                            .child(
                                text(req.prompt.clone())
                                    .w_full()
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
                            text(reason.to_owned())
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
                    let mut rev_h = crate::ui::theme::FastHasher::new();
                    req.request_id.hash(&mut rev_h);
                    req.request_kind.hash(&mut rev_h);
                    req.prompt.hash(&mut rev_h);
                    req.reason.hash(&mut rev_h);
                    req.options.hash(&mut rev_h);
                    let review_rev = rev_h.finish();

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
                            let btn = Button::new(label.to_owned())
                                .control_size(ControlSize::Small)
                                .variant(if decision == "accept" {
                                    ButtonVariant::Contrast
                                } else {
                                    ButtonVariant::Outline
                                })
                                .disabled(!can_respond || (missing && decision.starts_with("accept")))
                                .on_press(move |s: &mut AppState| {
                                    s.decide_inline_approval(
                                        &d_env,
                                        d_key.clone(),
                                        decision,
                                        &reviewed,
                                    );
                                })
                                .build(k)
                                .key(format!(
                                    "{pfx}-decide/{stable_key}/{decision}/{review_rev:x}"
                                ));
                            let mut choice_row = row().w_full().gap(6.0).center_y().child(btn);
                            if let Some(warning) = option.and_then(|o| o.warning.as_deref()) {
                                choice_row = choice_row.child(
                                    text(warning.to_owned())
                                        .font(k.ty.small)
                                        .color(c.warning.fg)
                                        .grow(1.0)
                                        .shrink()
                                        .min_w(0.0)
                                        .wrap(),
                                );
                            }
                            choices_col = choices_col.child(choice_row);
                        }
                        card = card.child(choices_col);
                    } else {
                        let mut btns = row().w_full().gap(5.0).center_y();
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
                                        s.decide_inline_approval(
                                            &d_env,
                                            d_key.clone(),
                                            decision,
                                            &reviewed,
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
                                .on_press(move |s: &mut AppState| {
                                    s.master_peek_thread(p_env.clone(), p_tid.clone());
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
                            text(single_line_title(&req.prompt))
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
                                    .on_press(move |s: &mut AppState| {
                                        s.master_peek_thread(p_env.clone(), p_tid.clone());
                                    })
                                    .build(k)
                                })),
                        );
                }
            } else {
                let jump = item.clone();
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
                    let mut opts = row().w_full().gap(5.0).scroll_x().scroll_x_wheel(true);
                    for (idx, opt) in q.options.iter().enumerate() {
                        let val = opt.value.clone().unwrap_or_else(|| opt.label.clone());
                        let qid = q.id.clone();
                        let o_env = env_id.clone();
                        let o_key = runtime_key.clone();
                        opts = opts.child(
                            Button::new(opt.label.clone())
                                .control_size(ControlSize::Small)
                                .variant(if idx == 0 {
                                    ButtonVariant::Contrast
                                } else {
                                    ButtonVariant::Outline
                                })
                                .disabled(!can_respond)
                                .on_press(move |s: &mut AppState| {
                                    s.answer_single_inline_question(
                                        &o_env,
                                        o_key.clone(),
                                        qid.clone(),
                                        val.clone(),
                                    );
                                })
                                .build(k)
                                .key(format!("{pfx}-qopt/{stable_key}/{idx}")),
                        );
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
                            .children((!in_sheet).then(|| {
                                small_button(
                                    format!("{pfx}-peek/{stable_key}"),
                                    "View thread",
                                    ButtonVariant::Ghost,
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
                } else {
                    // Multi-question, multi-select, >4 options, or custom-text forms route to the
                    // full form inside the owning thread so hidden required questions are never skipped.
                    let jump = item.clone();
                    let p_env = env_id.clone();
                    let p_tid = item.thread_id.clone();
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
                                        s.open_attention_item(&jump, tx);
                                    })
                                    .build(k),
                                )
                                .children((!in_sheet).then(|| {
                                    small_button(
                                        format!("{pfx}-peek/{stable_key}"),
                                        "View thread",
                                        ButtonVariant::Ghost,
                                    )
                                    .on_press(move |s: &mut AppState| {
                                        s.master_peek_thread(p_env.clone(), p_tid.clone());
                                    })
                                    .build(k)
                                })),
                        );
                }
            } else {
                let jump = item.clone();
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
                            s.open_attention_item(&jump, tx);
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
            let slide_open_secret =
                item.kind == AttentionKind::Secret && !in_sheet && !in_popout && !is_remote;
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
                                }
                            })
                            .build(k)
                        })),
                );
        }
    }

    card
}

/// Inline hover-frozen `Needs you (N)` section rendered at the top of Master's full-width canvas
/// ONLY when >= 1 approval, question, plan, or failure needs user attention. Completely absent
/// when `All clear` so zero canvas space is wasted.
fn master_inline_needs_you_section(
    s: &AppState,
    slots: &[NeedsYouSlot],
    live_count: usize,
    in_popout: bool,
    k: &Kit,
) -> Option<El> {
    if slots.is_empty() {
        return None;
    }
    let solid = crate::ui::custom::kit::solid(k);
    let k = &solid;
    let c = &k.c;

    let mut inner = col()
        .key("master-needs-you-section")
        .w_full()
        .max_w(STREAM_MAX_W)
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .radius(k.radius.lg)
        .fill(c.warning.fg.alpha(0.05))
        .border(1.0, c.warning.fg.alpha(0.28))
        .on_hover_change(|s: &mut AppState, over, _| s.set_master_needs_you_hovered(over))
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(status_dot(c.warning.fg))
                .child(
                    text(format!("Needs you ({live_count})"))
                        .font(k.ty.small_medium)
                        .color(c.warning.fg)
                        .nowrap(),
                )
                .child(el().grow(1.0))
                .children(s.master_feed.needs_you_hover_frozen.then(|| {
                    row()
                        .gap(4.0)
                        .center_y()
                        .child(icon(&ICON_SHIELD, 10.5).color(c.warning.fg))
                        .child(
                            text("Locked")
                                .font(k.ty.small)
                                .color(c.text_faint)
                                .nowrap(),
                        )
                })),
        );

    let mut seen_first_approval = false;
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
                inner = inner.child(render_needs_you_card(
                    s,
                    item,
                    is_first_approval,
                    false,
                    in_popout,
                    k,
                ));
            }
            NeedsYouSlot::ResolvedPlaceholder { stable_key } => {
                inner = inner.child(
                    row()
                        .key(format!("master-ask-resolved/{stable_key}"))
                        .w_full()
                        .h(44.0)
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

    Some(
        col()
            .w_full()
            .px(16.0)
            .pt(8.0)
            .items_center()
            .shrink_by(0.0)
            .child(inner),
    )
}

/// Renders the elevated stackable Slide-Over Sheet overlay pulled in from the right on top of
/// Master (Direction 1). Clicking the dimmed left Master strip, an underlying stacked sheet edge,
/// `← Back`, or pressing `Esc` pops back cleanly.
fn render_master_sheet_overlay(
    s: &AppState,
    slots: &[NeedsYouSlot],
    stage_w: f32,
    in_popout: bool,
    k: &Kit,
) -> Option<El> {
    let stack = &s.master_feed.sheet_stack;
    let top = stack.last()?;
    let solid = crate::ui::custom::kit::solid(k);
    let k = &solid;
    let c = &k.c;
    let depth = stack.len();
    let dark = is_dark(k);

    let sheet_w = if stage_w >= 860.0 {
        (stage_w * 0.78).clamp(560.0, 1040.0).round()
    } else {
        (stage_w * 0.92).clamp(280.0, stage_w.max(280.0)).round()
    };
    let margin = if stage_w >= 760.0 { 10.0 } else { 6.0 };

    // Dimmed Master peek backdrop on the left — click anywhere on it to return straight to Master.
    let mut scrim = row()
        .key("master-sheet-scrim")
        .role("button")
        .label("Return to HQ")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::BLACK.alpha(if dark { 0.50 } else { 0.24 }))
        .cursor(Cursor::Pointer)
        .on_press(|s: &mut AppState| s.close_all_master_sheets());
    if stage_w - sheet_w >= 110.0 {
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
                            text("← HQ")
                                .font(k.ty.small_medium)
                                .color(c.text_base)
                                .nowrap(),
                        ),
                ),
        );
    }

    let mut overlay = el()
        .key("master-sheet-stack")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .child(scrim);

    // Visible peeking edges for any underlying stacked sheets (when depth >= 2).
    for (idx, under) in stack[..depth - 1].iter().enumerate() {
        let levels_below = (depth - 1 - idx) as f32;
        let under_w = (sheet_w + levels_below * 22.0).min((stage_w - 28.0).max(sheet_w));
        let inset_y = margin + levels_below * 6.0;
        let under_title = match &under.kind {
            MasterSheetKind::Thread {
                env_id, thread_id, ..
            } => s
                .thread_in_env(env_id, thread_id)
                .map(|t| single_line_title(&t.title))
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "Thread".to_owned()),
            MasterSheetKind::Recap => "Morning recap".to_owned(),
        };
        let keep_len = idx + 1;
        overlay = overlay.child(
            el()
                .key(format!("master-sheet-under/{idx}"))
                .role("button")
                .label(format!("Return to {under_title}"))
                .pin(None, Some(inset_y), Some(margin), Some(inset_y))
                .w(under_w)
                .radius(12.0)
                .fill(c.bg_deep)
                .border(1.0, c.border_weak)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut AppState| s.pop_master_sheet_to(keep_len)),
        );
    }

    let back_label = if depth <= 1 {
        "← HQ".to_owned()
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
            MasterSheetKind::Recap => "Recap".to_owned(),
        };
        let short: String = prev_name.chars().take(18).collect();
        if prev_name.chars().count() > 18 {
            format!("← {short}…")
        } else {
            format!("← {prev_name}")
        }
    };

    let sheet_inner =
        render_top_sheet_contents(s, top, slots, depth, back_label, sheet_w, in_popout, k);
    let top_sheet = elevate_overlay(
        col()
            .key("master-sheet-top")
            .pin(None, Some(margin), Some(margin), Some(margin))
            .w(sheet_w)
            .radius(12.0)
            .clip_rounded(12.0)
            .fill(c.bg_base)
            .border(1.0, c.border_muted)
            .child(sheet_inner),
        k,
    );

    Some(overlay.child(top_sheet))
}

#[allow(clippy::too_many_arguments)]
fn render_top_sheet_contents(
    s: &AppState,
    top: &MasterSheetLayer,
    slots: &[NeedsYouSlot],
    depth: usize,
    back_label: String,
    sheet_w: f32,
    in_popout: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    match &top.kind {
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
                        .on_press(|s: &mut AppState| {
                            s.pop_master_sheet();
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
                .child(
                    small_button("master-sheet-close", "Esc ✕", ButtonVariant::Ghost)
                        .on_press(|s: &mut AppState| {
                            s.pop_master_sheet();
                        })
                        .build(k),
                );
            col()
                .key("master-sheet-recap")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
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
                            text("Review yesterday's completed work, active pull requests, and time split without leaving HQ.")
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
                        .on_press(|s: &mut AppState| {
                            s.pop_master_sheet();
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
                    .on_press(move |s: &mut AppState| {
                        if is_diff {
                            if let Some(layer) = s.master_feed.sheet_stack.last_mut()
                                && let MasterSheetKind::Thread {
                                    ref mut show_diff, ..
                                } = layer.kind
                            {
                                *show_diff = false;
                                s.master_feed.bump();
                            } else {
                                s.master_peek_thread(t_env.clone(), t_tid.clone());
                            }
                        } else {
                            if let Some(layer) = s.master_feed.sheet_stack.last_mut()
                                && let MasterSheetKind::Thread {
                                    ref mut show_diff, ..
                                } = layer.kind
                            {
                                *show_diff = true;
                            }
                            s.master_peek_diff(d_env.clone(), d_tid.clone());
                        }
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

            if show_steppers {
                header = header
                    .child(
                        Button::new("‹")
                            .control_size(ControlSize::Small)
                            .variant(ButtonVariant::Outline)
                            .disabled(!has_prev)
                            .on_press(|s: &mut AppState| {
                                let _ = s.step_master_peek(-1);
                            })
                            .build(k)
                            .key("master-sheet-prev"),
                    )
                    .child(
                        Button::new("›")
                            .control_size(ControlSize::Small)
                            .variant(ButtonVariant::Outline)
                            .disabled(!has_next)
                            .on_press(|s: &mut AppState| {
                                let _ = s.step_master_peek(1);
                            })
                            .build(k)
                            .key("master-sheet-next"),
                    );
            }

            let is_settled = thr.is_some_and(ThreadShell::is_settled);
            let settle_label = if depth == 1 && has_next {
                "✓ Settle & Next"
            } else {
                "✓ Settle"
            };
            if !is_settled {
                header = header.child(
                    small_button(
                        "master-sheet-settle-next",
                        settle_label,
                        ButtonVariant::Outline,
                    )
                    .on_press(|s: &mut AppState| s.settle_and_advance_master_sheet())
                    .build(k),
                );
            }

            header = header
                .child(
                    small_button("master-sheet-ask", "Ask HQ", ButtonVariant::Outline)
                        .on_press(move |s: &mut AppState| {
                            s.ask_master_about_thread(&a_env, &a_tid, a_title.clone());
                            s.close_all_master_sheets();
                        })
                        .build(k),
                )
                .child(
                    small_button("master-sheet-open", "↗", ButtonVariant::Ghost)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.open_thread_from_master(&o_env, &o_tid, tx);
                        })
                        .build(k),
                )
                .child(
                    small_button("master-sheet-close", "Esc ✕", ButtonVariant::Ghost)
                        .on_press(|s: &mut AppState| {
                            s.pop_master_sheet();
                        })
                        .build(k),
                );

            let focused_env = norm_env_id(&s.environment.environment_id);
            let use_native_thread = !in_popout
                && focused_env == cur_env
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
                return col()
                    .key(format!("master-sheet/{env_id}/{thread_id}"))
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .child(header)
                    .child(h_hairline(k).key("master-sheet-header-div"))
                    .child(native_body);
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
                        el().w_full()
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
                    scroll_col = scroll_col.child(render_needs_you_card(
                        s,
                        att,
                        true,
                        true,
                        in_popout,
                        k,
                    ));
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
                .on_key_preview(|s: &mut AppState, ev, _| {
                    if ev.key == Key::Escape {
                        return s.pop_master_sheet();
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

            let composer_row = row()
                .key("master-sheet-reply-composer")
                .w_full()
                .px(12.0)
                .py(9.0)
                .gap(8.0)
                .center_y()
                .shrink_by(0.0)
                .fill(c.layer_01)
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .px(10.0)
                        .py(4.0)
                        .radius(k.radius.md)
                        .fill(c.bg_deep)
                        .border(1.0, c.border_weak)
                        .child(reply_area),
                )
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

            col()
                .key(format!("master-sheet/{env_id}/{thread_id}"))
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(header)
                .child(h_hairline(k).key("master-sheet-header-div"))
                .child(content)
                .child(h_hairline(k).key("master-sheet-composer-div"))
                .child(composer_row)
        }
    }
}

/// On-demand composer banner mounted above Master's composer ONLY when `+ New work` or `↪ Reply`
/// is active. In default `Master` mode this returns `None` so the composer stays zero-chrome.
fn master_composer_banner(s: &AppState, k: &Kit) -> Option<El> {
    let c = &k.c;
    match &s.master_feed.composer_mode {
        MasterComposerMode::Master => None,
        MasterComposerMode::NewWork(draft) => {
            let target_env = draft
                .env_id
                .as_deref()
                .map(norm_env_id)
                .unwrap_or_else(|| s.home_master_env_id());
            let env_label = s.env_label_for(&target_env);
            let projects = s.projects_in_env(&target_env);
            let resolved_proj = draft
                .project_id
                .as_deref()
                .and_then(|pid| projects.iter().find(|p| p.id == pid && p.archived_at.is_none()))
                .or_else(|| {
                    projects
                        .iter()
                        .find(|p| p.archived_at.is_none() && !s.is_project_scratch(p))
                });
            let proj_name = resolved_proj
                .map(|p| single_line_title(&p.title))
                .unwrap_or_else(|| "No project".to_owned());
            let is_focused_env = norm_env_id(&s.environment.environment_id) == target_env;
            let base_label = if draft.use_worktree {
                let br = draft
                    .base_ref
                    .as_deref()
                    .filter(|b| !b.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        if is_focused_env && let Some(p) = resolved_proj {
                            s.resolve_worktree_base_ref(&p.id, None, None)
                        } else {
                            "HEAD".to_owned()
                        }
                    });
                format!("Worktree · {br}")
            } else {
                "Shared checkout".to_owned()
            };
            let perm_label = match draft.runtime_mode.as_deref().unwrap_or("full-access") {
                "full-access" => "Full access",
                "auto-accept-edits" | "auto" => "Auto-accept",
                _ => "Supervised",
            };

            let pills_scroll = row()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .scroll_x()
                .scroll_x_wheel(true)
                .scroll_edge_fade(SCROLL_FADE)
                .child(
                    text("New work")
                        .font(k.ty.small_medium)
                        .color(c.text_accent)
                        .nowrap(),
                )
                .child(
                    small_button(
                        "master-launch-env",
                        format!("Env: {env_label}"),
                        ButtonVariant::Outline,
                    )
                    .on_press(|s: &mut AppState| {
                        let mut envs = vec![norm_env_id(&s.environment.environment_id)];
                        for o in s.other_servers.list() {
                            if o.reach == crate::app::Reach::Live {
                                let id = norm_env_id(&o.id);
                                if !envs.contains(&id) {
                                    envs.push(id);
                                }
                            }
                        }
                        if let MasterComposerMode::NewWork(ref mut d) =
                            s.master_feed.composer_mode
                        {
                            let cur = d
                                .env_id
                                .as_deref()
                                .map(norm_env_id)
                                .unwrap_or_else(|| envs[0].clone());
                            let idx = envs.iter().position(|e| e == &cur).unwrap_or(0);
                            let next = envs[(idx + 1) % envs.len()].clone();
                            d.env_id = Some(next);
                            d.project_id = None;
                            d.base_ref = None;
                        }
                        s.master_feed.bump();
                    })
                    .build(k),
                )
                .child(
                    small_button(
                        "master-launch-project",
                        format!("Repo: {proj_name}"),
                        ButtonVariant::Outline,
                    )
                    .on_press(|s: &mut AppState| {
                        let env = match &s.master_feed.composer_mode {
                            MasterComposerMode::NewWork(d) => d
                                .env_id
                                .as_deref()
                                .map(norm_env_id)
                                .unwrap_or_else(|| s.home_master_env_id()),
                            _ => return,
                        };
                        let projs: Vec<String> = s
                            .projects_in_env(&env)
                            .into_iter()
                            .filter(|p| p.archived_at.is_none() && !s.is_project_scratch(p))
                            .map(|p| p.id)
                            .collect();
                        if projs.is_empty() {
                            return;
                        }
                        if let MasterComposerMode::NewWork(ref mut d) =
                            s.master_feed.composer_mode
                        {
                            let idx = d
                                .project_id
                                .as_deref()
                                .and_then(|cur| projs.iter().position(|id| id == cur))
                                .unwrap_or(0);
                            d.project_id = Some(projs[(idx + 1) % projs.len()].clone());
                            d.base_ref = None;
                        }
                        s.master_feed.bump();
                    })
                    .build(k),
                )
                .child(
                    small_button("master-launch-worktree", base_label, ButtonVariant::Outline)
                        .on_press(|s: &mut AppState| {
                            if let MasterComposerMode::NewWork(ref mut d) =
                                s.master_feed.composer_mode
                            {
                                d.use_worktree = !d.use_worktree;
                            }
                            s.master_feed.bump();
                        })
                        .build(k),
                )
                .child(
                    small_button("master-launch-perm", perm_label, ButtonVariant::Outline)
                        .on_press(|s: &mut AppState| {
                            if let MasterComposerMode::NewWork(ref mut d) =
                                s.master_feed.composer_mode
                            {
                                let next = if d.runtime_mode.as_deref() == Some("full-access") {
                                    "approval-required"
                                } else {
                                    "full-access"
                                };
                                d.runtime_mode = Some(next.to_owned());
                            }
                            s.master_feed.bump();
                        })
                        .build(k),
                );

            Some(
                row()
                    .key("master-launch-bar")
                    .w_full()
                    .px(8.0)
                    .py(5.0)
                    .gap(6.0)
                    .radius(7.0)
                    .center_y()
                    .fill(c.bg_accent.alpha(0.09))
                    .border(1.0, c.bg_accent.alpha(0.35))
                    .child(pills_scroll)
                    .child(
                        small_button("master-launch-cancel", "Esc ✕", ButtonVariant::Ghost)
                            .on_press(|s: &mut AppState| s.reset_master_composer_mode())
                            .build(k),
                    ),
            )
        }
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
                        small_button("master-reply-cancel", "Esc ✕", ButtonVariant::Ghost)
                            .on_press(|s: &mut AppState| s.reset_master_composer_mode())
                            .build(k),
                    ),
            )
        }
    }
}

/// Full-width Calm Inbox Master Control Center (`WorkspaceTab::Master`) with Stackable Slide-Over
/// Sheets pulled in from the right on top of Master (also shared by the detached Master HUD).
pub fn master_home_workspace(
    s: &AppState,
    stage_w: f32,
    in_popout: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let compact_header = stage_w < COMPACT_HEADER_W;
    let content_w = (stage_w - 32.0).clamp(240.0, STREAM_MAX_W);
    let scroll_key = if in_popout {
        MASTER_POPOUT_SCROLL_KEY.to_owned()
    } else {
        MASTER_SCROLL_KEY.to_owned()
    };
    let input_key = if in_popout {
        MASTER_POPOUT_INPUT_KEY
    } else {
        MASTER_INPUT_KEY
    };

    let slots = s.master_needs_you_slots();
    let needs_count = slots
        .iter()
        .filter(|sl| matches!(sl, NeedsYouSlot::Live(_)))
        .count();
    let stream_rows = build_master_virtual_rows(s);
    let has_clearable_stream = stream_rows.iter().any(|r| {
        matches!(
            r,
            MasterVirtualRow::EventCard { .. }
                | MasterVirtualRow::QuietBundle { .. }
                | MasterVirtualRow::BatchGroup { .. }
        )
    });

    let composer_inner = col()
        .w_full()
        .max_w(STREAM_MAX_W)
        .gap(6.0)
        .children(master_composer_banner(s, k))
        .child(master_composer_area(s, input_key, content_w, k));

    let composer_block = col()
        .key("master-home-composer-wrap")
        .w_full()
        .px(16.0)
        .pt(8.0)
        .pb(10.0)
        .items_center()
        .shrink_by(0.0)
        .fill(c.bg_base)
        .child(composer_inner);

    let base_col = col()
        .key("master-home-stream-col")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .children(master_inline_needs_you_section(
            s,
            &slots,
            needs_count,
            in_popout,
            k,
        ))
        .child(master_virtual_stream(s, stream_rows, content_w, scroll_key, k))
        .child(h_hairline(k).key("master-home-composer-div"))
        .child(composer_block);

    let stage = col()
        .key("master-home-stage-root")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(base_col)
        .children(render_master_sheet_overlay(s, &slots, stage_w, in_popout, k));

    col()
        .key(if in_popout {
            "master-hud-workspace"
        } else {
            "master-home-workspace"
        })
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(c.bg_base)
        .child(master_header_bar(
            s,
            in_popout,
            compact_header,
            needs_count,
            has_clearable_stream,
            k,
        ))
        .child(h_hairline(k).key("master-home-header-div"))
        .child(stage)
}

/// Pinned top-of-sidebar Master Home entry (`sidebar-master-home`), replacing the old bottom
/// `sidebar_master_dock`. Shows active selection on `WorkspaceTab::Master` and live waiting count.
pub fn sidebar_master_home(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let active = s.is_master_page_active();
    let busy = s.is_master_busy();
    let waiting = s.threads_waiting_on_user();
    let dark = is_dark(k);

    let fill = if active {
        c.bg_accent.alpha(if dark { 0.16 } else { 0.11 })
    } else {
        if dark { c.layer_01.alpha(0.75) } else { c.layer_01 }
    };
    let border = if active {
        c.bg_accent.alpha(0.45)
    } else {
        c.border_weak
    };

    let mut row_btn = row()
        .key("sidebar-master-home")
        .role("button")
        .tab_stop(k)
        .label("Open HQ")
        .w_full()
        .h(34.0)
        .px(8.0)
        .gap(7.0)
        .radius(k.radius.md)
        .center_y()
        .cursor(Cursor::Pointer)
        .fill(fill)
        .border(1.0, border)
        .hover_fill(c.layer_02)
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            s.open_master_home(tx);
        })
        .child(
            row()
                .size(20.0, 20.0)
                .radius(10.0)
                .center()
                .shrink_by(0.0)
                .fill(c.bg_accent.alpha(0.16))
                .child(if busy {
                    loading_spinner(11.0, c.text_accent)
                } else {
                    icon(&ICON_SPARK, 11.5).color(c.text_accent)
                }),
        )
        .child(
            text("HQ")
                .font(k.ty.ui_medium)
                .color(c.text_strong)
                .nowrap(),
        )
        .child(el().grow(1.0));

    if waiting > 0 {
        row_btn = row_btn.child(chip_pill(
            waiting.to_string(),
            c.warning.fg,
            c.warning.fg.alpha(0.16),
            k,
        ));
    } else {
        row_btn = row_btn.child(text("⌘0").font(k.ty.small).color(c.text_faint));
    }

    col()
        .w_full()
        .px(8.0)
        .pt(6.0)
        .pb(4.0)
        .shrink_by(0.0)
        .child(row_btn)
}
