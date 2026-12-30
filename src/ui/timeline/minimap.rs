#![forbid(unsafe_code)]


use std::hash::{Hash, Hasher};
use std::rc::Rc;

use rune::{
    Color, Cursor, Drag, El, Phase, PointerEvent, Tx, col, el,
    row, text,
};
use rune_kit::{
    HoverCard, Kit, Placement,
};

use crate::ui::custom::memo;
use crate::app::{
    AppState, WorkspaceTab,
};
use crate::protocol::{
    TimelineItem, plain_user_message_text,
};
use crate::ui::theme::{
    ICON_CHEVRON_DOWN, ICON_CHEVRON_UP, icon_tile, is_dark,
};

use super::*;

pub(super) const TIMELINE_MINIMAP_MIN_ITEMS: usize = 2;
pub(super) const TIMELINE_MINIMAP_MAX_MARKS: usize = 56;

#[derive(Clone, Debug)]
pub(super) struct MinimapTurn {
    user_preview: String,
    assistant_preview: Option<String>,
}

pub(super) fn compact_snippet(raw: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(max_chars.saturating_add(4));
    let mut chars_written = 0usize;
    let mut pending_space = false;

    for line in raw.lines() {
        let bytes = line.as_bytes();
        let mut i = 0usize;
        let mut at_line_start = true;
        if chars_written > 0 {
            pending_space = true;
        }
        while i < bytes.len() {
            if bytes[i..].starts_with(b"```") {
                i += 3;
                if !at_line_start && chars_written > 0 {
                    pending_space = true;
                }
                continue;
            }
            if (bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'*'))
                || (bytes[i] == b'_' && bytes.get(i + 1) == Some(&b'_'))
            {
                i += 2;
                continue;
            }
            if bytes[i] == b'`' {
                i += 1;
                continue;
            }
            let ch = line[i..].chars().next().unwrap();
            i += ch.len_utf8();
            if at_line_start {
                if matches!(ch, '#' | '>' | '-' | '*') || ch.is_whitespace() {
                    continue;
                }
                at_line_start = false;
            } else if ch.is_whitespace() {
                if chars_written > 0 {
                    pending_space = true;
                }
                continue;
            }
            if pending_space {
                if chars_written == max_chars {
                    out.push('…');
                    return out;
                }
                out.push(' ');
                chars_written += 1;
                pending_space = false;
            }
            if chars_written == max_chars {
                out.push('…');
                return out;
            }
            out.push(ch);
            chars_written += 1;
        }
    }
    out
}

pub(super) fn minimap_mark_index(turn_idx: usize, turn_count: usize, mark_count: usize) -> usize {
    if turn_count <= 1 || mark_count <= 1 {
        0
    } else if mark_count >= turn_count {
        turn_idx.min(mark_count - 1)
    } else {
        ((turn_idx.min(turn_count - 1) * (mark_count - 1) + (turn_count - 1) / 2)
            / (turn_count - 1))
            .min(mark_count - 1)
    }
}

pub(super) fn minimap_mark_buckets(turn_count: usize) -> Vec<Vec<usize>> {
    let mark_count = turn_count.min(TIMELINE_MINIMAP_MAX_MARKS);
    let mut marks: Vec<Vec<usize>> = vec![Vec::new(); mark_count];
    for i in 0..turn_count {
        let bucket = minimap_mark_index(i, turn_count, mark_count);
        marks[bucket].push(i);
    }
    marks
}

pub(super) fn resolve_minimap_turn_from_y(y: f32, rail_h: f32, turn_count: usize) -> usize {
    if turn_count <= 1 || rail_h <= 0.0 || !y.is_finite() {
        return 0;
    }
    let mark_count = turn_count.clamp(1, TIMELINE_MINIMAP_MAX_MARKS);
    let half_pitch = (rail_h / mark_count as f32) * 0.5;
    let usable = (rail_h - half_pitch * 2.0).max(1.0);
    let progress = ((y - half_pitch) / usable).clamp(0.0, 1.0);
    (progress * (turn_count - 1) as f32).round() as usize
}

/// Floating Electron-style preview popover anchored directly next to the hovered or scrubbed
/// timeline minimap tick (`Placement::Right`), showing the user prompt and assistant reply excerpt.
pub fn mount_minimap_hover_card(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if s.active_tab != WorkspaceTab::Chat || s.is_right_panel_maximized() {
        return;
    }
    let Some(hovered_turn) = s.minimap_hovered_turn else {
        return;
    };
    let items = s.active_timeline();
    let Some((turn_idx, turn_count, turn)) = minimap_turn_preview(s, items, hovered_turn) else {
        return;
    };
    let mark_count = turn_count.min(TIMELINE_MINIMAP_MAX_MARKS);
    let anchor_mark = minimap_mark_index(turn_idx, turn_count, mark_count);

    let c = &k.c;
    let mut preview = col()
        .key("timeline-minimap-preview")
        .w_full()
        .px(4.0)
        .py(2.0)
        .gap(5.0)
        .wheel_passes_below()
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    text(turn.user_preview)
                        .font(k.ty.ui_medium)
                        .color(c.text_strong)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    text(format!("{}/{}", turn_idx + 1, turn_count))
                        .font(k.ty.small.mono())
                        .color(c.text_faint),
                ),
        );
    if let Some(reply) = turn.assistant_preview {
        preview = preview.child(
            text(reply)
                .font(k.ty.ui)
                .color(c.text_muted)
                .wrap(),
        );
    }

    HoverCard::new("timeline-minimap-hover")
        .anchor_key(format!("minimap-tick/{anchor_mark}"))
        .placement(Placement::Right)
        .gutter(10.0)
        .width(320.0)
        .label("Turn preview")
        .open(true)
        .child(preview)
        .build_overlay(k, layer);
}

/// Computes the user/assistant preview snippets only for the single hovered minimap turn.
pub(super) fn minimap_turn_preview(
    s: &AppState,
    items: &[TimelineItem],
    hovered_turn: usize,
) -> Option<(usize, usize, MinimapTurn)> {
    let mut user_item_indices: Vec<usize> = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        if matches!(item, TimelineItem::UserMessage { .. }) {
            user_item_indices.push(idx);
        }
    }
    let turn_count = user_item_indices.len();
    if turn_count < TIMELINE_MINIMAP_MIN_ITEMS {
        return None;
    }
    let turn_idx = hovered_turn.min(turn_count - 1);
    let idx = user_item_indices[turn_idx];
    let TimelineItem::UserMessage {
        text,
        attachments,
        automation,
        ..
    } = &items[idx]
    else {
        return None;
    };
    let mut assistant_text: Option<&str> = None;
    for next in &items[idx + 1..] {
        match next {
            TimelineItem::UserMessage { .. } => break,
            TimelineItem::AssistantMessage { text: reply, .. } if !reply.trim().is_empty() => {
                assistant_text = Some(reply.as_str());
            }
            _ => {}
        }
    }
    let cleaned = plain_user_message_text(text);
    let user_preview = if let Some(auto) = automation.as_deref() {
        let summary = super::items::automation_summary_text(s, auto, &cleaned);
        if summary.is_empty() {
            "Automation".to_owned()
        } else {
            compact_snippet(&format!("Automation · {summary}"), 72)
        }
    } else if !cleaned.trim().is_empty() {
        compact_snippet(&cleaned, 72)
    } else if !attachments.is_empty() {
        format!("Attached {}", attachments[0].name)
    } else {
        "User message".to_owned()
    };
    let assistant_preview = assistant_text.map(|reply| compact_snippet(reply, 160));
    Some((
        turn_idx,
        turn_count,
        MinimapTurn {
            user_preview,
            assistant_preview,
        },
    ))
}

fn minimap_step_btn(
    key: &'static str,
    label: &'static str,
    glyph: &'static rune::Icon,
    enabled: bool,
    forward: bool,
    nav_opacity: f32,
    k: &Kit,
) -> El {
    let c = &k.c;
    let color = if enabled {
        c.text_muted.alpha(nav_opacity)
    } else {
        c.text_faint.alpha(nav_opacity * 0.35)
    };
    let mut btn = icon_tile(20.0, 5.0, label, glyph, 11.0, color, k)
        .key(key)
        .hover_fill(Color::TRANSPARENT)
        .cursor(if enabled { Cursor::Pointer } else { Cursor::Default })
        .wheel_passes_below()
        .on_hover_change(move |s: &mut AppState, hovered, _| {
            if hovered {
                s.minimap_rail_hovered = true;
                s.minimap_hovered_turn = None;
                s.show_tooltip(key, label, None, Placement::Right);
            } else {
                s.hide_tooltip(key);
            }
        });
    if enabled {
        btn = btn.on_press(move |s: &mut AppState, tx: &mut Tx| s.step_minimap_turn(tx, forward));
    }
    btn
}

/// Left-edge vertical tick rail matching T3 Code's `TimelineMinimap.tsx` with continuous pointer
/// tracking and press-and-drag scrubbing across all turns.
pub(super) fn render_timeline_minimap(s: &AppState, items: &[TimelineItem], k: &Kit) -> Option<El> {
    let dark = is_dark(k);
    let items_rev = s
        .selected_thread
        .as_deref()
        .and_then(|id| s.timelines.get(id))
        .map(crate::tracked::TrackedVec::rev);
    let (user_turn_count, turns_hash) = {
        thread_local! {
            static MINIMAP_TURNS_CACHE: std::cell::RefCell<Option<(u64, usize, u64)>> =
                const { std::cell::RefCell::new(None) };
        }
        if let Some(rev) = items_rev
            && let Some((cached_rev, count, hash)) = MINIMAP_TURNS_CACHE.with(|c| *c.borrow())
            && cached_rev == rev
        {
            (count, hash)
        } else {
            let mut th = crate::ui::theme::FastHasher::new();
            let mut count = 0usize;
            for it in items {
                if let TimelineItem::UserMessage { id, text, .. } = it {
                    count += 1;
                    id.hash(&mut th);
                    text.len().hash(&mut th);
                    fnv1a_str(text).hash(&mut th);
                }
            }
            let hash = th.finish();
            if let Some(rev) = items_rev {
                MINIMAP_TURNS_CACHE.with(|c| *c.borrow_mut() = Some((rev, count, hash)));
            }
            (count, hash)
        }
    };
    if user_turn_count < TIMELINE_MINIMAP_MIN_ITEMS {
        return None;
    }

    let mut mh = crate::ui::theme::FastHasher::new();
    turns_hash.hash(&mut mh);
    dark.hash(&mut mh);
    s.selected_thread.hash(&mut mh);
    user_turn_count.hash(&mut mh);
    s.minimap_rail_hovered.hash(&mut mh);
    s.minimap_scrubbing.hash(&mut mh);
    s.minimap_hovered_turn.hash(&mut mh);
    let position = s.minimap_position();
    position.hash(&mut mh);
    hash_str_set_xor(&s.minimap_visible_turns, &mut mh);
    let minimap_ver = mh.finish();

    Some(memo("timeline-minimap", minimap_ver, || {
        let turn_ids: Vec<String> = items
            .iter()
            .filter_map(|it| match it {
                TimelineItem::UserMessage { id, .. } => Some(id.clone()),
                _ => None,
            })
            .collect();
        let turn_count = turn_ids.len();
        let c = &k.c;

        // Group neighboring turns into at most TIMELINE_MINIMAP_MAX_MARKS visual ticks on huge
        // threads, while pointer hover & drag continuously resolve every individual turn.
        let marks = minimap_mark_buckets(turn_count);
        let mark_count = marks.len();
        let tick_pitch = if mark_count <= 40 { 8.0 } else { 6.5 };

        let has_visible = turn_ids
            .iter()
            .any(|id| s.minimap_visible_turns.contains(id));

        let hovered_mark = s
            .minimap_hovered_turn
            .map(|ti| minimap_mark_index(ti, turn_count, mark_count));

        let nav_visible = s.minimap_rail_hovered || s.minimap_hovered_turn.is_some() || s.minimap_scrubbing;
        let nav_opacity = if nav_visible { 0.78 } else { 0.0 };

        let mut rail_wrapper = col()
            .key("timeline-minimap-ticks")
            .gap(4.0)
            .items_start()
            .wheel_passes_below()
            .on_hover_change(|s: &mut AppState, hovered, _| {
                if !hovered && !s.minimap_scrubbing {
                    s.minimap_rail_hovered = false;
                    s.minimap_hovered_turn = None;
                } else if hovered {
                    s.minimap_rail_hovered = true;
                }
            });

        rail_wrapper = rail_wrapper.child(minimap_step_btn(
            "minimap-prev",
            "Previous turn",
            &ICON_CHEVRON_UP,
            position.has_previous,
            false,
            nav_opacity,
            k,
        ));

        let turn_ids_rc: Rc<Vec<String>> = Rc::new(turn_ids);
        let turn_ids_drag = Rc::clone(&turn_ids_rc);
        let mut hit_strip = col()
            .key("timeline-minimap-rail")
            .w(36.0)
            .gap(0.0)
            .items_start()
            .cursor(Cursor::Pointer)
            .wheel_passes_below()
            .on_pointer_move_local(move |s: &mut AppState, ev: PointerEvent, tx: &mut Tx| {
                if s.minimap_scrubbing {
                    tx.live_only();
                    return;
                }
                let turn_idx = resolve_minimap_turn_from_y(ev.y, ev.h, turn_count);
                if s.minimap_rail_hovered && s.minimap_hovered_turn == Some(turn_idx) {
                    tx.live_only();
                    return;
                }
                s.minimap_rail_hovered = true;
                s.minimap_hovered_turn = Some(turn_idx);
            })
            .on_drag(move |s: &mut AppState, d: &mut Drag, tx: &mut Tx| match d.phase {
                Phase::Down => {
                    s.minimap_scrubbing = true;
                    s.minimap_rail_hovered = true;
                    let turn_idx = resolve_minimap_turn_from_y(d.y, d.h, turn_count);
                    s.minimap_hovered_turn = Some(turn_idx);
                    if let Some(target_id) = turn_ids_drag.get(turn_idx) {
                        s.jump_to_minimap_turn(
                            tx,
                            target_id.clone(),
                            turn_idx + 1 == turn_count,
                        );
                    }
                }
                Phase::Move => {
                    let turn_idx = resolve_minimap_turn_from_y(d.y, d.h, turn_count);
                    if s.minimap_hovered_turn == Some(turn_idx) {
                        tx.live_only();
                        return;
                    }
                    s.minimap_hovered_turn = Some(turn_idx);
                    if let Some(target_id) = turn_ids_drag.get(turn_idx) {
                        s.jump_to_minimap_turn(
                            tx,
                            target_id.clone(),
                            turn_idx + 1 == turn_count,
                        );
                    }
                }
                Phase::Up => {
                    s.minimap_scrubbing = false;
                    let outside = d.x < 0.0 || d.x > d.w || d.y < 0.0 || d.y > d.h;
                    if outside || d.escaped {
                        s.minimap_hovered_turn = None;
                        s.minimap_rail_hovered = false;
                    }
                }
            });

        for (mark_idx, bucket) in marks.iter().enumerate() {
            if bucket.is_empty() {
                continue;
            }
            let any_in_view = if has_visible {
                bucket
                    .iter()
                    .any(|&ti| s.minimap_visible_turns.contains(&turn_ids_rc[ti]))
            } else {
                bucket.contains(&position.current)
            };
            let hover_dist = hovered_mark.map(|h| h.abs_diff(mark_idx));
            let bar_width = match hover_dist {
                Some(0) => 24.0,
                Some(1) => 16.0,
                Some(2) => 10.0,
                _ => 8.0,
            };
            let bar_color = if hover_dist == Some(0) {
                c.text_strong.alpha(0.95)
            } else if any_in_view {
                c.text_strong.alpha(0.75)
            } else {
                c.text_faint.alpha(0.36)
            };

            let tick = row()
                .key(format!("minimap-tick/{mark_idx}"))
                .w_full()
                .h(tick_pitch)
                .pl(4.0)
                .center_y()
                .child(el().w(bar_width).h(2.0).radius(1.0).fill(bar_color));
            hit_strip = hit_strip.child(tick);
        }

        rail_wrapper = rail_wrapper.child(hit_strip);

        rail_wrapper = rail_wrapper.child(minimap_step_btn(
            "minimap-next",
            "Next turn",
            &ICON_CHEVRON_DOWN,
            position.has_next,
            true,
            nav_opacity,
            k,
        ));

        row()
            .absolute(12.0, 0.0)
            .h_full()
            .center_y()
            .child(rail_wrapper)
    }))
}

