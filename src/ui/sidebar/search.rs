#![forbid(unsafe_code)]


use std::hash::{Hash, Hasher};

use rune::{Cursor, El, Span, Tx, col, el, icon, row, text};
use rune_kit::{ButtonVariant, ControlSize, Kit};

use crate::app::{AppState, SearchCursor};
use crate::protocol::{
    ThreadSearchMatch, ThreadShell,
    format_relative_time_at,
};
use crate::ui::custom::memo;
use crate::ui::theme::{
    Button, ICON_ALERT_TRIANGLE, ICON_CHECK_CIRCLE, ICON_CLOCK_HISTORY, ICON_SEARCH,
    close_icon_btn, is_dark, status_dot,
};


use super::*;
use super::rows::*;

/// Splits a search snippet into a single-line window centered on the first query match, returning
/// `(segment_text, is_highlighted)` runs so matched terms render bold white like Electron.
pub(super) fn build_highlighted_snippet_runs(raw_snippet: &str, query: &str) -> Vec<(String, bool)> {
    let mut clean = String::with_capacity(raw_snippet.len().min(256));
    for word in raw_snippet.split_whitespace() {
        if !clean.is_empty() {
            clean.push(' ');
        }
        clean.push_str(word);
    }
    if clean.is_empty() {
        return Vec::new();
    }
    let terms: Vec<String> = query
        .split_whitespace()
        .map(|t| t.trim().to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    if terms.is_empty() {
        return vec![(clean, false)];
    }

    // Fast path for ASCII snippets (zero Vec<char> allocations).
    if clean.is_ascii() && terms.iter().all(|t| t.is_ascii()) {
        let bytes = clean.as_bytes();
        let n = bytes.len();
        let mut mask = vec![false; n];
        let mut first_hit: Option<usize> = None;
        for term in &terms {
            let tb = term.as_bytes();
            let tl = tb.len();
            if tl == 0 || tl > n {
                continue;
            }
            for i in 0..=(n - tl) {
                if bytes[i..i + tl]
                    .iter()
                    .zip(tb)
                    .all(|(&a, &b)| a.to_ascii_lowercase() == b)
                {
                    if first_hit.is_none_or(|h| i < h) {
                        first_hit = Some(i);
                    }
                    mask[i..i + tl].fill(true);
                }
            }
        }
        let (win_start, win_end, prefix_dots, suffix_dots) = if let Some(hit) = first_hit {
            let start = hit.saturating_sub(18);
            let end = (start + 66).min(n);
            (start, end, start > 0, end < n)
        } else {
            let end = n.min(66);
            (0, end, false, end < n)
        };
        let mut runs: Vec<(String, bool)> = Vec::new();
        if prefix_dots {
            runs.push(("…".to_owned(), false));
        }
        let mut idx = win_start;
        while idx < win_end {
            let hl = mask[idx];
            let mut end = idx + 1;
            while end < win_end && mask[end] == hl {
                end += 1;
            }
            let seg = &clean[idx..end];
            if let Some(last) = runs.last_mut()
                && last.1 == hl
            {
                last.0.push_str(seg);
            } else {
                runs.push((seg.to_owned(), hl));
            }
            idx = end;
        }
        if suffix_dots {
            if let Some(last) = runs.last_mut()
                && !last.1
            {
                last.0.push('…');
            } else {
                runs.push(("…".to_owned(), false));
            }
        }
        return runs;
    }

    let lower_chars: Vec<char> = clean.chars().map(|c| c.to_ascii_lowercase()).collect();
    let orig_chars: Vec<char> = clean.chars().collect();
    let n = orig_chars.len();

    let mut mask = vec![false; n];
    let mut first_hit: Option<usize> = None;
    for term in &terms {
        let t_chars: Vec<char> = term.chars().collect();
        let tl = t_chars.len();
        if tl == 0 || tl > n {
            continue;
        }
        for i in 0..=(n - tl) {
            if lower_chars[i..i + tl] == t_chars[..] {
                if first_hit.is_none() || first_hit.is_some_and(|h| i < h) {
                    first_hit = Some(i);
                }
                for m in &mut mask[i..i + tl] {
                    *m = true;
                }
            }
        }
    }

    // Center a ~62-char window around the first match so bold hits are never pushed off-screen.
    let (win_start, win_end, prefix_dots, suffix_dots) = if let Some(hit) = first_hit {
        let start = hit.saturating_sub(18);
        let end = (start + 66).min(n);
        (start, end, start > 0, end < n)
    } else {
        let end = n.min(66);
        (0, end, false, end < n)
    };

    let mut runs: Vec<(String, bool)> = Vec::new();
    if prefix_dots {
        runs.push(("…".to_owned(), false));
    }
    let mut idx = win_start;
    while idx < win_end {
        let hl = mask[idx];
        let mut end = idx + 1;
        while end < win_end && mask[end] == hl {
            end += 1;
        }
        let seg: String = orig_chars[idx..end].iter().collect();
        if let Some(last) = runs.last_mut()
            && last.1 == hl
        {
            last.0.push_str(&seg);
        } else {
            runs.push((seg, hl));
        }
        idx = end;
    }
    if suffix_dots {
        if let Some(last) = runs.last_mut()
            && !last.1
        {
            last.0.push('…');
        } else {
            runs.push(("…".to_owned(), false));
        }
    }
    runs
}

/// Says that messages weren't searched and why, with a way to try again. Threads found by their
/// titles are listed below it.
pub(super) fn render_search_error(error: &str, k: &Kit) -> El {
    let c = &k.c;
    row()
        .key("search-error")
        .w_full()
        .px(10.0)
        .py(7.0)
        .gap(8.0)
        .radius(8.0)
        .center_y()
        .fill(c.warning.bg.alpha(0.35))
        .child(icon(&ICON_ALERT_TRIANGLE, 13.0).color(c.warning.fg).shrink_by(0.0))
        .child(
            text(error.to_owned())
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .font(k.ty.small)
                .color(c.text_base)
                .wrap(),
        )
        .child(
            Button::new("Retry")
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Neutral)
                .on_press(|s: &mut AppState| {
                    s.retry_sidebar_search();
                })
                .build(k)
                .shrink_by(0.0)
                .key("search-retry"),
        )
}

/// Electron-style compact search result row (`SidebarThreadRow` search variant):
/// Left monogram (dimmed when settled) + Line 1 (Title + subtle PR badge + age) +
/// optional Line 2 (`You:` blue / `Agent:` green + single-line bold-highlighted snippet).
pub(super) fn render_search_result_row(
    s: &AppState,
    thread: &ThreadShell,
    search_match: Option<&ThreadSearchMatch>,
    project_title_hint: Option<&str>,
    highlighted: bool,
    now_secs: i64,
    k: &Kit,
) -> El {
    let selected = highlighted
        || (!s.search.focused
            && s.on_threads_page()
            && s.selected_thread.as_deref() == Some(thread.id.as_str()));
    let hovered = s.sidebar_hovered_thread.as_deref() == Some(thread.id.as_str());
    let settled = thread.is_settled() || thread.is_archived();
    let project_title = project_title_hint
        .or_else(|| s.project_for(&thread.project_id).map(|p| p.title.as_str()))
        .unwrap_or("No project");
    let has_snippet = search_match.is_some_and(|m| !m.snippet.trim().is_empty());
    let current_query = s.search.text.as_str();

    let mut hasher = crate::ui::theme::FastHasher::new();
    is_dark(k).hash(&mut hasher);
    selected.hash(&mut hasher);
    hovered.hash(&mut hasher);
    settled.hash(&mut hasher);
    project_title.hash(&mut hasher);
    if has_snippet {
        current_query.hash(&mut hasher);
    }
    let time_bucket = if is_working_sub_minute(thread, now_secs) {
        now_secs
    } else {
        now_secs / 60
    };
    time_bucket.hash(&mut hasher);
    hash_thread_shell_meta(thread, &mut hasher);
    let pr_badge = s.resolved_thread_pr_badge(None, thread);
    pr_badge
        .as_ref()
        .map(|b| (b.state.as_str(), b.text.as_str(), b.primary.number))
        .hash(&mut hasher);
    if let Some(m) = search_match {
        m.source.hash(&mut hasher);
        m.snippet.hash(&mut hasher);
    }
    let version = hasher.finish();

    memo(format!("search-result/{}", thread.id), version, || {
        let c = &k.c;
        let tid = thread.id.clone();
        let tid_hover = thread.id.clone();
        let age = format_relative_time_at(thread.display_activity_timestamp(), now_secs);

        let regenerating = thread.is_regenerating_title();
        let mut title_el = text(crate::protocol::single_line_title(&thread.title))
            .grow(1.0)
            .shrink()
            .font(if settled { k.ty.ui } else { k.ty.ui_medium })
            .color(if regenerating {
                c.text_muted
            } else if selected {
                c.text_strong
            } else if settled {
                c.text_muted
            } else {
                c.text_strong.alpha(0.95)
            })
            .truncate();
        if regenerating {
            title_el = title_el.shader(crate::ui::timeline::thinking_shimmer_shader(c.text_strong));
        }

        let mut line_one = row()
            .w_full()
            .gap(6.0)
            .center_y()
            .child(title_el);

        if let Some(badge) = pr_badge.as_ref() {
            let look = pr_look(Some(&badge.state), false, k);
            let pr_open = badge.primary.clone();
            let tid_pr = thread.id.clone();
            line_one = line_one.child(
                row()
                    .key(format!("search-pr/{}", thread.id))
                    .role("button")
                    .label(format!("Inspect PR #{}", badge.primary.number))
                    .gap(3.0)
                    .center_y()
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut AppState| {
                        s.open_thread_pr(Some(tid_pr.clone()), pr_open.clone());
                    })
                    .child(icon(look.icon, 11.5).color(look.color))
                    .child(text(badge.text.clone()).font(k.ty.small).color(c.text_faint)),
            );
        }

        if settled {
            line_one = line_one.child(
                row()
                    .key(format!("search-settled-tag/{}", thread.id))
                    .gap(3.0)
                    .center_y()
                    .shrink_by(0.0)
                    .child(icon(&ICON_CHECK_CIRCLE, 11.0).color(c.text_faint))
                    .child(text(age).font(k.ty.small).color(c.text_faint)),
            );
        } else {
            if thread.needs_attention() {
                line_one = line_one.child(status_dot(c.warning.fg));
            } else if thread.is_working_or_waiting() {
                line_one = line_one.child(status_dot(c.text_accent));
            }
            line_one = line_one.child(text(age).font(k.ty.small).color(c.text_faint));
        }

        let mut content_col = col()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .gap(2.0)
            .child(line_one);

        if let Some(m) = search_match
            && !m.snippet.trim().is_empty()
        {
            let (who_label, base_who_color) = if m.source == "user" {
                ("You: ", c.info.fg)
            } else {
                ("Agent: ", c.success.fg)
            };
            let who_color = if settled && !selected {
                base_who_color.alpha(0.7)
            } else {
                base_who_color
            };
            let hit_color = if settled && !selected {
                c.text_base
            } else {
                c.text_strong
            };
            let mut snippet = who_label.to_owned();
            let mut spans = vec![Span::new(0, snippet.len()).color(who_color)];
            for (segment, hit) in build_highlighted_snippet_runs(&m.snippet, current_query) {
                let start = snippet.len();
                snippet.push_str(&segment);
                if hit {
                    spans.push(Span::new(start, snippet.len()).color(hit_color).bold());
                }
            }
            content_col = content_col.child(
                text(snippet)
                    .w_full()
                    .font(k.ty.small)
                    .color(if settled && !selected {
                        c.text_faint
                    } else {
                        c.text_muted
                    })
                    .spans(spans)
                    .truncate(),
            );
        } else {
            let context = if settled {
                format!("{project_title} · Settled")
            } else if let Some(branch) = thread.branch.as_deref().filter(|b| !b.is_empty()) {
                format!("{project_title} · {branch}")
            } else {
                project_title.to_owned()
            };
            content_col = content_col.child(
                text(context)
                    .w_full()
                    .font(k.ty.small)
                    .color(if settled && !selected {
                        c.text_faint
                    } else {
                        c.text_muted
                    })
                    .truncate(),
            );
        }

        let tid_press = tid.clone();
        row()
            .role("button")
            .label(thread.title.clone())
            .tab_stop(k)
            .a11y_selected(selected)
            .w_full()
            .px(8.0)
            .py(7.0)
            .gap(9.0)
            .radius(8.0)
            .center_y()
            .cursor(Cursor::Pointer)
            .fill(crate::ui::theme::sidebar_row_fill(k, selected, hovered))
            .on_hover_change(move |s: &mut AppState, is_hovered, _| {
                s.on_thread_row_hover(&tid_hover, is_hovered);
            })
            .on_pressing_change(move |s: &mut AppState, pressing: bool, _| {
                if pressing {
                    s.prefetch_thread_intent(&tid_press);
                }
            })
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.open_search_result(tid.clone(), tx);
            })
            .child(project_monogram_inner(project_title, 18.0, settled, k))
            .child(content_col)
    })
}

/// Recent search history list shown when clicking the sidebar clock button or focusing an empty search bar.
pub(super) fn render_search_history_view(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let mut panel = col()
        .key("sidebar-search-history")
        .w_full()
        .px(6.0)
        .py(4.0)
        .gap(2.0);

    let mut hdr = row()
        .w_full()
        .px(8.0)
        .py(4.0)
        .center_y()
        .child(icon(&ICON_CLOCK_HISTORY, 12.0).color(c.text_faint))
        .child(
            text("Recent searches")
                .ml(6.0)
                .font(k.ty.small_medium)
                .color(c.text_muted),
        )
        .child(el().grow(1.0));

    if !s.persisted.recent_searches.is_empty() {
        hdr = hdr.child(
            row()
                .key("clear-search-history")
                .role("button")
                .label("Clear search history")
                .px(6.0)
                .py(2.0)
                .radius(5.0)
                .cursor(Cursor::Pointer)
                .hover_fill(c.layer_02)
                .on_press(|s: &mut AppState| s.clear_recent_searches())
                .child(text("Clear").font(k.ty.small).color(c.text_faint)),
        );
    }
    panel = panel.child(hdr);

    if s.persisted.recent_searches.is_empty() {
        panel = panel.child(
            col()
                .w_full()
                .px(10.0)
                .py(14.0)
                .gap(4.0)
                .child(
                    text("No recent searches")
                        .font(k.ty.small_medium)
                        .color(c.text_muted),
                )
                .child(
                    text("Search thread titles and message context to build search history.")
                        .font(k.ty.small)
                        .color(c.text_faint)
                        .wrap(),
                ),
        );
    } else {
        for (idx, q) in s.persisted.recent_searches.iter().enumerate() {
            let q_apply = q.clone();
            let q_remove = q.clone();
            let picked = s.search.focused && s.search_cursor == Some(SearchCursor::Recent(idx));
            panel = panel.child(
                row()
                    .key(format!("recent-search/{idx}"))
                    .role("button")
                    .label(format!("Search {q}"))
                    .tab_stop(k)
                    .w_full()
                    .h(30.0)
                    .px(8.0)
                    .gap(7.0)
                    .radius(7.0)
                    .center_y()
                    .cursor(Cursor::Pointer)
                    .a11y_selected(picked)
                    .fill(crate::ui::theme::sidebar_row_fill(k, picked, false))
                    .hover_fill(c.layer_02)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.apply_recent_search(&q_apply);
                        tx.focus("thread-search", false);
                        tx.scroll_to_y("lab-sidebar-body", 0.0);
                    })
                    .child(icon(&ICON_SEARCH, 12.0).color(c.text_faint))
                    .child(
                        text(q.clone())
                            .grow(1.0)
                            .shrink()
                            .font(k.ty.ui)
                            .color(c.text_base)
                            .truncate(),
                    )
                    .child(
                        close_icon_btn(20.0, format!("Remove {q} from history"), k)
                            .key(format!("recent-search-del/{idx}"))
                            .radius(4.0)
                            .hover_fill(c.layer_03)
                            .on_press(move |s: &mut AppState| s.remove_recent_search(&q_remove)),
                    ),
            );
        }
    }

    panel
}
