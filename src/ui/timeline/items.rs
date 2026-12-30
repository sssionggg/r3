#![forbid(unsafe_code)]


use std::hash::{Hash, Hasher};
use std::sync::OnceLock;

use rune::{
    Color, Cursor, El, ElementShader, Icon, ScrollSpec, ShaderSpec, Span, SurfaceFit, TextEdit,
    TextHighlight, TextStyle, Tx, col, el, icon, row, text,
};
use rune_kit::{
    ButtonVariant, Callout, CalloutVariant, ControlSize, Kit, TextInput, over,
};

use crate::ui::custom::memo;
use crate::app::{AppState, DetailStatus, RollbackTarget, open_external_url};
use crate::client::RuntimeKey;
use crate::protocol::{
    AssistantCitation, AutomationPrompt, LineNote, ThreadShell, TimelineItem, ToolActivityKind,
    UserMessageSegment, UserProjectRef, UserThreadRef, assistant_citation_label,
    assistant_citations_to_plain_text, clean_user_message_text, collapse_single_line,
    collapse_whitespace, create_assistant_citation, extract_user_project_refs,
    extract_user_thread_refs, format_subagent_elapsed, format_work_duration,
    is_runtime_request_pending, is_subagent_status_active, is_subagent_status_settled,
    parse_iso8601_utc_secs, plain_user_message_text, split_line_notes,
    split_message_with_citations,
};
use crate::ui::theme::{
    ICON_ALARM_CLOCK, ICON_ALERT, ICON_ARROW_RIGHT, ICON_BRAIN, ICON_CHECK, ICON_CHECKPOINT,
    ICON_CHEVRON_DOWN, ICON_CHEVRON_RIGHT, ICON_CHEVRON_UP, ICON_CIRCLE_STOP, ICON_CLOSE,
    ICON_COMPOSE, ICON_COPY, ICON_DIFF, ICON_EYE, ICON_EYE_OFF, ICON_FOLDER_GIT, ICON_HAMMER,
    ICON_KEY, ICON_LIST_TODO, ICON_MINIMIZE, ICON_QUOTE, ICON_SEND, ICON_SERVER, ICON_SHIELD,
    ICON_SPARK, ICON_TERMINAL, SCROLL_FADE, TabStop as _, count_label, diff_stat, flush_end,
    group_digits, h_hairline, is_dark, loading_spinner, meta_font, meta_medium_font, mono_small,
    num, provider_badge_mark, sentence_case, small_button, small_prose, status_label, v_rule,
};

use super::*;
use super::command_output::{command_output, detail_failed, holds_current_match};
use super::markdown::*;

/// How far in the words of a reply start, and with them every row between replies.
const TEXT_INSET: f32 = 4.0;
/// Width of the icon a row starts with, and the space after it, so that the words line up.
const LEAD_W: f32 = 16.0;
const LEAD_GAP: f32 = 8.0;

fn lead(glyph: El) -> El {
    row().w(LEAD_W).center().shrink_by(0.0).child(glyph)
}

/// The card that a command's output or a changed file opens into: bars on the card's own fill
/// above and below, and between them a sunken [`disclosure_well`] with the lines themselves.
pub(super) fn disclosure_card(k: &Kit) -> El {
    col()
        .w_full()
        .radius(k.radius.lg)
        .clip_rounded(k.radius.lg)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_weak)
}

/// The line above or below the lines of a [`disclosure_card`]. A borderless button at its end
/// brings its own padding.
pub(super) fn disclosure_bar(min_h: f32) -> El {
    row().w_full().min_h(min_h).pl(12.0).pr(4.0).gap(8.0).center_y()
}

pub(super) fn disclosure_well(k: &Kit) -> El {
    col().w_full().py(8.0).fill(if is_dark(k) { k.c.bg_base } else { k.c.bg_deep })
}

/// What a [`disclosure_card`] says where there are no lines to show.
pub(super) fn disclosure_note(words: &str, k: &Kit) -> El {
    text(words.to_owned()).px(12.0).py(9.0).font(meta_font(k)).color(k.c.text_faint).wrap()
}

fn track_timeline_hover(el: El, id: &str) -> El {
    let hover_id = id.to_owned();
    el.on_hover_change(move |s: &mut AppState, over, _| {
        if over {
            s.hovered_timeline_item = Some(hover_id.clone());
        } else if s.hovered_timeline_item.as_deref() == Some(hover_id.as_str()) {
            s.hovered_timeline_item = None;
        }
    })
}

fn tool_activity_icon(kind: &ToolActivityKind) -> &'static Icon {
    match kind {
        ToolActivityKind::Read => &ICON_EYE,
        ToolActivityKind::Edit => &ICON_DIFF,
        ToolActivityKind::Command => &ICON_TERMINAL,
        ToolActivityKind::Search | ToolActivityKind::Other => &ICON_HAMMER,
    }
}

pub(super) fn image_loading_placeholder(
    key: String,
    title: String,
    w: f32,
    h: f32,
    k: &Kit,
) -> El {
    let c = &k.c;
    col()
        .key(key)
        .size(w, h)
        .px(12.0)
        .py(10.0)
        .gap(6.0)
        .radius(10.0)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .clip_rounded(10.0)
        .center()
        .child(loading_spinner(14.0, c.text_muted))
        .child(
            text(title)
                .max_w((w - 24.0).max(40.0))
                .font(meta_font(k))
                .color(c.text_faint)
                .truncate(),
        )
}

/// Reserved height for a lazy `FileChange` preview well before `TurnItemLoaded` arrives (or while
/// re-fetching after LRU eviction), matching the 24-line preview cap + optional footer bar so
/// async diff arrival does not jolt rows below it mid-scroll.
fn reserved_file_change_shape(
    s: &AppState,
    id: &str,
    additions: usize,
    deletions: usize,
) -> Option<(usize, bool)> {
    if let Some(cached) = s.item_details.diff_preview_shape(id) {
        return (cached.0 > 0).then_some(cached);
    }
    let changed = additions.saturating_add(deletions);
    if changed == 0 {
        return None;
    }
    let shown = changed.min(DIFF_PREVIEW_SHOWN_LINES);
    Some((shown, changed > DIFF_PREVIEW_SHOWN_LINES))
}

pub(super) fn lightbox_image_tile(
    key: String,
    open_key: String,
    open_name: String,
    img: &rune::Image,
    w: f32,
    h: f32,
    k: &Kit,
) -> El {
    let c = &k.c;
    let ctx_key = open_key.clone();
    let ctx_name = open_name.clone();
    col()
        .key(key)
        .role("button")
        .label(format!("Expand image {open_name}"))
        .size(w, h)
        .radius(10.0)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .clip_rounded(10.0)
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut AppState| {
            s.open_image_lightbox(&open_key, &open_name);
        })
        .on_secondary_press(move |s: &mut AppState, at, tx| {
            crate::ui::native_menus::open_image_context_menu(
                s,
                ctx_key.clone(),
                ctx_name.clone(),
                false,
                at,
                tx,
            );
        })
        .child(
            el().size(w, h)
                .radius(9.0)
                .pixels_fit(img.pixels(), SurfaceFit::Fit),
        )
}

/// Calm, clickable thread reference pill rendered detached above a sent user message bubble.
fn render_user_project_ref_chip(item_id: &str, idx: usize, pref: &UserProjectRef, k: &Kit) -> El {
    let c = &k.c;
    row()
        .key(format!("user-project-ref/{item_id}/{idx}"))
        .h(26.0)
        .px(9.0)
        .gap(5.0)
        .radius(8.0)
        .center_y()
        .shrink_by(0.0)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .child(icon(&ICON_FOLDER_GIT, 12.0).color(c.text_muted))
        .child(
            text(pref.label.clone())
                .max_w(260.0)
                .font(k.ty.small_medium)
                .color(c.text_base)
                .truncate(),
        )
}

fn render_user_thread_ref_chip(item_id: &str, idx: usize, tref: &UserThreadRef, k: &Kit) -> El {
    let c = &k.c;
    let env = tref.environment_id.clone();
    let tid = tref.thread_id.clone();
    let lbl = tref.label.clone();
    row()
        .key(format!("user-thread-ref/{item_id}/{idx}"))
        .role("button")
        .tab_stop(k)
        .label(format!("Open referenced thread {}", tref.label))
        .h(26.0)
        .px(9.0)
        .gap(5.0)
        .radius(8.0)
        .center_y()
        .shrink_by(0.0)
        .cursor(Cursor::Pointer)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .hover_fill(c.layer_02)
        .on_press(move |s: &mut AppState| {
            s.open_user_thread_ref(env.clone(), tid.clone(), &lbl, false);
        })
        .child(icon(&ICON_COMPOSE, 12.0).color(c.bg_accent))
        .child(
            text(tref.label.clone())
                .max_w(260.0)
                .font(k.ty.small_medium)
                .color(c.text_base)
                .truncate(),
        )
}

#[allow(clippy::too_many_arguments)]
fn user_text_or_markdown(
    s: &AppState,
    owner: Option<&str>,
    md_id: MarkdownId<'_>,
    plain_key: Option<String>,
    body: &str,
    find: Option<&FindTerm<'_>>,
    text_w: f32,
    k: &Kit,
) -> El {
    if has_markdown_formatting(body) {
        render_message_markdown(s, owner, md_id, None, body, MessageAuthor::User, text_w, k)
            .min_w(0.0)
            .shrink()
    } else {
        let mut t = text(body.to_owned())
            .min_w(0.0)
            .shrink()
            .font(k.ty.body)
            .color(k.c.text_base)
            .wrap_anywhere()
            .selectable(true)
            .text_highlights(
                find.map(|f| f.in_text(body, f.current, k))
                    .unwrap_or_default(),
            );
        if let Some(key) = plain_key {
            t = t.key(key);
        }
        t
    }
}

fn cite_assistant_reply(
    s: &mut AppState,
    owner: Option<&str>,
    msg_id: &str,
    body: &str,
    tx: &mut Tx,
) {
    let excerpt = body.trim();
    let use_citation_popover = owner.is_some() && !crate::app::in_popout_window(tx);
    if use_citation_popover {
        let tid = owner.unwrap_or_default();
        if let Some(cit) = create_assistant_citation(
            &s.environment.environment_id,
            tid,
            msg_id,
            body,
            excerpt,
        ) {
            s.open_citation_editor_for_passage(
                crate::app::SelectedAssistantPassage {
                    message_id: cit.message_id,
                    thread_id: cit.thread_id,
                    text: cit.text,
                    prefix: cit.prefix,
                    suffix: cit.suffix,
                    start: cit.start,
                    end: cit.end,
                    marks: Vec::new(),
                },
                [0.0; 4],
                tx,
            );
        }
    } else if let Some(thread_id) = owner {
        s.quote_text_into_thread(thread_id, excerpt, tx);
    }
}

fn lookup_timeline_message_text<'a>(
    s: &'a AppState,
    owner: Option<&str>,
    item_id: &str,
) -> Option<&'a str> {
    let items = owner
        .and_then(|tid| s.timelines.get(tid).map(|v| v.as_slice()))
        .unwrap_or_else(|| s.active_timeline());
    items.iter().rev().find_map(|item| match item {
        TimelineItem::AssistantMessage { id, text, .. }
        | TimelineItem::UserMessage { id, text, .. }
            if id == item_id =>
        {
            Some(text.as_str())
        }
        _ => None,
    })
}

#[allow(clippy::too_many_arguments)]
fn assistant_message_meta(
    id: &str,
    effective_msg_id: String,
    clock_time: String,
    owner: Option<String>,
    can_side_chat: bool,
    is_hovered: bool,
    copied: bool,
    full_footer: bool,
    is_reply: bool,
    show_labels: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let action_btn = |key: String, aria: &'static str, pad_x: f32, gap: f32| {
        let base = row()
            .key(key)
            .role("button")
            .label(aria)
            .cursor(Cursor::Pointer)
            .hover_fill(c.layer_02);
        if full_footer && show_labels {
            base.h(20.0).px(pad_x).gap(gap).radius(5.0).center_y()
        } else if full_footer {
            base.size(20.0, 20.0).radius(5.0).center()
        } else {
            base.size(18.0, 18.0).radius(4.0).center()
        }
    };
    let copy_id = id.to_owned();
    let copy_owner = owner.clone();
    let quote_id = id.to_owned();
    let quote_owner = owner.clone();
    let side_id = id.to_owned();
    let side_owner = owner;

    let mut bar = row()
        .key(format!("asst-meta/{id}"))
        .min_w(0.0)
        .h(if full_footer { 22.0 } else { 18.0 })
        .gap(if show_labels { 10.0 } else { 8.0 })
        .center_y()
        .opacity(if is_hovered || copied { 1.0 } else { 0.0 });
    if !clock_time.is_empty() {
        bar = bar.child(text(clock_time).font(k.ty.small).color(c.text_faint));
    }
    bar = bar
        .child(
            action_btn(
                format!("asst-copy/{id}"),
                if is_reply { "Copy reply" } else { "Copy commentary" },
                4.0,
                4.0,
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if let Some(body) = lookup_timeline_message_text(s, copy_owner.as_deref(), &copy_id)
                {
                    tx.copy(body.to_owned());
                    s.mark_message_copied(copy_id.clone());
                }
            })
            .child(
                icon(
                    if copied { &ICON_CHECK } else { &ICON_COPY },
                    if full_footer { 11.5 } else { 11.0 },
                )
                .color(if copied { c.success.fg } else { c.text_faint }),
            ),
        )
        .child(
            action_btn(format!("asst-quote/{id}"), "Cite in reply", 5.0, 4.5)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if let Some(body) =
                        lookup_timeline_message_text(s, quote_owner.as_deref(), &quote_id)
                            .map(str::to_owned)
                    {
                        cite_assistant_reply(s, quote_owner.as_deref(), &effective_msg_id, &body, tx);
                    }
                })
                .child(
                    icon(&ICON_QUOTE, if full_footer { 11.0 } else { 10.5 }).color(c.text_faint),
                )
                .children(show_labels.then(|| text("Cite").font(k.ty.small).color(c.text_faint))),
        )
        .children(can_side_chat.then(|| {
            action_btn(format!("asst-side/{id}"), "Ask in side chat", 5.0, 4.5)
                .on_press(move |s: &mut AppState| {
                    if let Some(body) =
                        lookup_timeline_message_text(s, side_owner.as_deref(), &side_id)
                            .map(str::to_owned)
                    {
                        s.ask_quote_in_side_chat(&body);
                    }
                })
                .child(
                    icon(&ICON_COMPOSE, if full_footer { 11.0 } else { 10.5 }).color(c.text_faint),
                )
                .children(
                    show_labels.then(|| text("Side chat").font(k.ty.small).color(c.text_faint)),
                )
        }));
    bar
}

fn live_activity_row(
    key: impl Into<String>,
    glyph: &'static Icon,
    label: String,
    shimmer: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let mut r = row()
        .key(key.into())
        .w_full()
        .px(TEXT_INSET)
        .py(1.5)
        .gap(LEAD_GAP)
        .center_y()
        .child(lead(icon(glyph, 13.0).color(c.text_muted)))
        .child(
            text(label)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .font(meta_font(k))
                .color(c.text_muted)
                .truncate(),
        );
    if shimmer {
        r = r.shader(thinking_shimmer_shader(c.text_strong));
    }
    r
}

/// What opens below a command: all of it, what it is for, and what it printed.
fn command_details(s: &AppState, item: &TimelineItem, k: &Kit) -> El {
    let c = &k.c;
    let mut details = disclosure_card(k);
    let TimelineItem::CommandExecution(cmd) = item else {
        return details;
    };
    let (id, command, description, output_from) =
        (&cmd.id, &cmd.command, &cmd.description, &cmd.output_from);
    // The row above has room for the start of one line.
    let whole = (command.contains('\n') || command.len() > 80).then(|| {
        text(command.trim().to_owned()).font(mono_small(k)).color(c.text_base).wrap()
    });
    let purpose = description.as_deref().filter(|desc| !desc.is_empty()).map(|desc| {
        text(desc.to_owned()).font(small_prose(k)).color(c.text_faint).wrap()
    });
    if whole.is_some() || purpose.is_some() {
        details = details
            .child(col().w_full().px(12.0).py(9.0).gap(4.0).children(whole).children(purpose))
            .child(h_hairline(k));
    }
    details = details.key(format!("cmd-details/{id}")).child(command_output(s, item, k));
    if let Some(thread_id) = output_from.clone() {
        let (shown, hidden) = (id.clone(), id.clone());
        details = details
            .on_mount(move |s: &mut AppState, _| s.show_command_output(&shown, &thread_id))
            .on_unmount(move |s: &mut AppState, _| s.hide_command_output(&hidden));
    }
    details
}

/// The commands of a group that were opened while they ran. The group stays open for them once
/// they end, or what is being read would be gone.
fn read_live(s: &AppState, group_items: &[&TimelineItem]) -> Vec<String> {
    group_items
        .iter()
        .map(|item| item.id())
        .filter(|id| s.commands_read_live.contains(*id))
        .map(str::to_owned)
        .collect()
}

/// The conversation rows are drawn for. What a row does, it does to this thread: side chats and
/// windows of their own draw rows too, while another thread is selected.
#[derive(Clone, Copy)]
pub(super) struct Feed<'a> {
    pub thread: Option<&'a ThreadShell>,
    /// Owning environment ID when rendering a thread that may belong to another connected server
    /// (such as an HQ remote peek sheet or pinned remote HQ thread). `None` means the focused env.
    pub env_id: Option<&'a str>,
    /// Whether this is the main column, which has the message box and its questions below it.
    pub main: bool,
    /// Available column width in points, used by Markdown wide tables to decide column layout
    /// and horizontal scroll overflow.
    pub width: f32,
    /// When `true` (foreign Peek sheet or non-focused remote thread), never mount inline secret
    /// inputs inside scrollback; show an "Open thread" button pointing to the owning thread.
    pub restricted: bool,
}

impl<'a> Feed<'a> {
    pub(super) fn main(s: &'a AppState, width: f32) -> Self {
        Self {
            thread: s.active_thread(),
            env_id: None,
            main: true,
            width,
            restricted: false,
        }
    }

    pub(super) fn thread_id(self) -> Option<&'a str> {
        self.thread.map(|t| t.id.as_str())
    }
}

pub(super) fn render_timeline_item(
    s: &AppState,
    feed: Feed<'_>,
    item: &TimelineItem,
    k: &Kit,
) -> El {
    render_timeline_item_with_footer(s, feed, item, true, k)
}

pub(super) fn render_timeline_item_with_footer(
    s: &AppState,
    feed: Feed<'_>,
    item: &TimelineItem,
    show_inline_footer: bool,
    k: &Kit,
) -> El {
    let solid;
    let k = match item {
        // These ask the user for something, so they have to be readable under any theme.
        TimelineItem::ApprovalRequest(_)
        | TimelineItem::UserInputRequest { .. }
        | TimelineItem::SecretRequest(_)
        | TimelineItem::LinkRequest(_)
        | TimelineItem::HandoffRequest { .. }
        | TimelineItem::FeedbackRequest { .. } => {
            solid = crate::ui::custom::kit::solid(k);
            &solid
        }
        _ => k,
    };
    let mut rendered = render_timeline_item_content(s, feed, item, show_inline_footer, k);
    if rendered.key.as_deref().is_some_and(|key| key.starts_with("request/")) {
        // Its own key keeps customizations off it; every row is found by this one.
        rendered = col().key(format!("item/{}", item.id())).w_full().child(rendered);
    }
    if feed.main && s.flashed_item.as_ref().is_some_and(|(id, _)| id == item.id()) {
        // Where a search result led to.
        rendered = col().w_full().child(rendered).child(
            el().key(crate::app::flash_key(item.id()))
                .pin(Some(-6.0), Some(-4.0), Some(-6.0), Some(-4.0))
                .radius(10.0)
                .fill(k.c.bg_accent.alpha(0.10))
                .border(1.0, k.c.bg_accent.alpha(0.5)),
        );
    }
    let Some(find) = FindTerm::for_item(s, item.id()) else {
        return rendered;
    };
    if s.find_in_item(item, &find.query.to_ascii_lowercase()).is_none() {
        return rendered;
    }
    // Messages mark the matching words themselves. Other rows (and a match that only exists in
    // a link's address) may not show the text that matched, so the row is outlined instead.
    let marks_words = match item {
        TimelineItem::UserMessage {
            id,
            text,
            automation,
            ..
        } => {
            let plain = assistant_citations_to_plain_text(&clean_user_message_text(text));
            let body_visible = automation.is_none()
                || s.expanded_automation_messages.contains(id)
                || find.current;
            body_visible && find.by(MessageAuthor::User).is_in_message(&plain)
        }
        TimelineItem::AssistantMessage { text, .. } => find.is_in_message(text),
        _ => false,
    };
    let mut wrap = col().w_full();
    if !marks_words {
        wrap = wrap
            .px(8.0)
            .py(6.0)
            .radius(10.0)
            .fill(k.c.warning.fg.alpha(if find.current { 0.08 } else { 0.03 }))
            .border(1.0, k.c.warning.fg.alpha(if find.current { 0.55 } else { 0.2 }));
    }
    let wrap = wrap.child(rendered);
    if find.current {
        wrap.key(crate::app::THREAD_FIND_ACTIVE_KEY)
    } else {
        wrap
    }
}

/// Renders an inline `t3-citation://v1/...` embed inside a user message bubble, matching
/// Electron's `AssistantCitationEmbed`: a clickable dark nested quote card showing dimmed
/// `…prefix` + highlighted quoted excerpt + dimmed `suffix…`, with the optional user comment
/// directly underneath.
#[allow(clippy::too_many_arguments)]
fn render_user_citation_embed(
    s: &AppState,
    owner: Option<&str>,
    msg_row_id: &str,
    idx: usize,
    citation: &AssistantCitation,
    find: Option<&FindTerm>,
    text_w: f32,
    k: &Kit,
) -> El {
    let c = &k.c;
    let dark = is_dark(k);
    let whole_response = citation.prefix.is_empty() && citation.suffix.is_empty();

    let quote_font = k.ty.ui;
    let preview_el = if whole_response {
        let flat_quote = collapse_whitespace(&citation.text).trim().to_owned();
        let mut hls = Vec::new();
        if let Some(f) = find {
            hls.extend(f.in_text(&flat_quote, f.current, k));
        }
        text(flat_quote)
            .min_w(0.0)
            .shrink()
            .font(quote_font)
            .color(c.text_base)
            .wrap()
            .max_lines(2)
            .text_highlights(hls)
    } else {
        let prefix_part = if citation.prefix.is_empty() {
            String::new()
        } else {
            format!(
                "…{}",
                collapse_whitespace(&citation.prefix).trim_start()
            )
        };
        let quote_part = collapse_whitespace(&citation.text).trim().to_owned();
        let suffix_part = if citation.suffix.is_empty() {
            String::new()
        } else {
            format!(
                "{}…",
                collapse_whitespace(&citation.suffix).trim_end()
            )
        };
        let q_start = prefix_part.len();
        let q_end = q_start + quote_part.len();
        let combined = format!("{prefix_part}{quote_part}{suffix_part}");
        let mut hls = vec![
            TextHighlight::new(
                q_start..q_end,
                c.text_strong.alpha(if dark { 0.12 } else { 0.10 }),
            )
            .pad(2.0)
            .vpad(0.0)
            .radius(3.0),
        ];
        if let Some(f) = find {
            hls.extend(f.in_text(&combined, f.current, k));
        }
        text(combined)
            .min_w(0.0)
            .shrink()
            .font(quote_font)
            .color(c.text_muted)
            .wrap()
            .max_lines(2)
            .spans([Span::new(q_start, q_end).color(c.text_base)])
            .text_highlights(hls)
    };

    let cit_jump = citation.clone();
    let card = col()
        .key(format!("user-citation-card/{msg_row_id}/{idx}"))
        .role("button")
        .label(format!(
            "Go to quoted response: {}",
            assistant_citation_label(citation)
        ))
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(8.0)
        .radius(8.0)
        .fill(if dark {
            Color::BLACK.alpha(0.36)
        } else {
            Color::BLACK.alpha(0.07)
        })
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.jump_to_citation(&cit_jump);
            s.apply_pending_layout_effects(tx);
        })
        .child(preview_el);

    let mut embed = col().w_full().min_w(0.0).gap(8.0).child(card);
    if let Some(comment) = citation
        .comment
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
    {
        embed = embed.child(user_text_or_markdown(
            s,
            owner,
            MarkdownId { item: msg_row_id, key: &format!("{msg_row_id}-cit-{idx}") },
            Some(format!("user-citation-comment/{msg_row_id}/{idx}")),
            comment,
            find,
            text_w,
            k,
        ));
    }
    embed
}

/// A comment on lines of a diff that went with a message: the lines, and what the user said.
fn sent_line_note(
    s: &AppState,
    owner: Option<&str>,
    (msg_row_id, idx): (&str, usize),
    note: &LineNote,
    find: Option<&FindTerm>,
    text_w: f32,
    k: &Kit,
) -> El {
    /// Quoted lines that fit in a bubble.
    const SHOWN: usize = 10;

    let c = &k.c;
    let place = format!("{} {}", note.file_path, note.range_label);
    let marks = find.map(|f| f.in_text(&place, f.current, k)).unwrap_or_default();
    let mut lines: Vec<(char, String)> = Vec::new();
    let mut more = 0usize;
    for line in note.diff.lines().filter(|line| !line.starts_with("@@")) {
        if lines.len() < SHOWN {
            let entry = match line.chars().next() {
                Some(sign @ ('+' | '-' | ' ')) if note.is_patch() => (sign, line[1..].to_owned()),
                _ => (' ', line.to_owned()),
            };
            lines.push(entry);
        } else {
            more += 1;
        }
    }
    let quote = (!lines.is_empty()).then(|| render_diff_lines(lines, k));
    let said = note.text.trim();
    col()
        .key(format!("user-line-note/{msg_row_id}/{idx}"))
        .w_full()
        .pb(4.0)
        .min_w(0.0)
        .gap(6.0)
        .child(
            text(place)
                .shrink()
                .min_w(0.0)
                .font(k.ty.small.mono())
                .color(c.text_muted)
                .truncate_head()
                .text_highlights(marks),
        )
        .children(quote)
        .children((more > 0).then(|| {
            text(format!("{} more", count_label(more, "line", "lines")))
                .font(k.ty.small)
                .color(c.text_faint)
        }))
        .children((!said.is_empty()).then(|| {
            user_text_or_markdown(
                s,
                owner,
                MarkdownId { item: msg_row_id, key: &format!("{msg_row_id}-note-{idx}") },
                Some(format!("user-line-note-text/{msg_row_id}/{idx}")),
                said,
                find,
                text_w,
                k,
            )
        }))
}

/// One-line summary for a folded automation prompt: the scheduled task's title when loaded,
/// falling back to the first non-empty line of the cleaned prompt text (matching Electron's
/// `AutomationMessageRow`).
pub(super) fn automation_summary_text<'a>(
    s: &'a AppState,
    auto: &AutomationPrompt,
    cleaned: &'a str,
) -> &'a str {
    auto.scheduled_task_id
        .as_deref()
        .and_then(|tid| s.scheduled_task_title(tid))
        .or_else(|| cleaned.lines().map(str::trim).find(|line| !line.is_empty()))
        .unwrap_or("")
}

/// Renders an automation-triggered user message folded into a compact right-aligned bubble titled
/// by its scheduled task, matching Electron's `AutomationMessageRow` + `FoldedMessageHeader`.
#[allow(clippy::too_many_arguments)]
fn render_automation_message_row(
    s: &AppState,
    feed: Feed<'_>,
    owner: Option<&str>,
    id: &str,
    auto: &AutomationPrompt,
    notes: &[LineNote],
    thread_refs: &[UserThreadRef],
    cleaned: &str,
    attachments: &[crate::protocol::ChatAttachmentSummary],
    clock_time: &str,
    is_steered: bool,
    copied: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let find = FindTerm::for_item(s, id);
    let find_reveals = find.as_ref().is_some_and(|f| {
        f.current
            && f.by(MessageAuthor::User)
                .is_in_message(&assistant_citations_to_plain_text(cleaned))
    });
    let expanded = s.expanded_automation_messages.contains(id) || find_reveals;
    let summary = automation_summary_text(s, auto, cleaned);
    let header_label = if summary.is_empty() {
        "Automation".to_owned()
    } else {
        format!("Automation: {summary}")
    };

    let toggle_id = id.to_owned();
    let mut header = row()
        .key(format!("automation-toggle/{id}"))
        .role("button")
        .label(header_label)
        .tab_stop(k)
        .min_w(0.0)
        .px(12.0)
        .py(8.0)
        .gap(6.0)
        .radius(16.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut AppState| s.toggle_automation_message(&toggle_id))
        .child(icon(&ICON_ALARM_CLOCK, 14.0).color(c.text_muted))
        .child(
            text("Automation")
                .font(k.ty.ui_medium)
                .color(c.text_muted)
                .shrink_by(0.0),
        );
    if expanded {
        header = header.w_full();
    }
    if !summary.is_empty() {
        let mut summary_el = text(summary.to_owned())
            .shrink()
            .min_w(0.0)
            .font(k.ty.ui)
            .color(c.text_base)
            .truncate();
        if expanded {
            summary_el = summary_el.grow(1.0);
        }
        header = header.child(summary_el);
    } else if expanded {
        header = header.child(el().grow(1.0));
    }
    header = header.child(
        icon(
            if expanded {
                &ICON_CHEVRON_UP
            } else {
                &ICON_CHEVRON_DOWN
            },
            12.0,
        )
        .color(c.text_muted)
        .shrink_by(0.0),
    );

    let bubble_max_w = 580.0;
    let mut bubble = col()
        .key("user-bubble")
        .shrink()
        .min_w(0.0)
        .max_w(bubble_max_w)
        .radius(16.0)
        .fill(c.layer_02)
        .child(header);
    if expanded {
        bubble = bubble.w_full();
        let bubble_md_w = (feed.width.min(bubble_max_w) - 24.0).max(160.0);
        let mut body_col = col().w_full().min_w(0.0).px(12.0).pb(12.0).gap(8.0);
        if !attachments.is_empty() {
            let mut att_row = row()
                .min_w(0.0)
                .gap(8.0)
                .scroll_x()
                .scroll_edge_fade(SCROLL_FADE);
            for att in attachments {
                att_row = att_row.child(render_message_attachment_chip(s, att, k));
            }
            att_row = att_row.child(el().grow(1.0));
            body_col = body_col.child(att_row);
        }
        if !thread_refs.is_empty() {
            let mut refs_row = row()
                .key(format!("user-msg-thread-refs/{id}"))
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .flex_wrap();
            for (idx, tref) in thread_refs.iter().enumerate() {
                refs_row = refs_row.child(render_user_thread_ref_chip(id, idx, tref, k));
            }
            body_col = body_col.child(refs_row);
        }
        for (idx, note) in notes.iter().enumerate() {
            body_col = body_col.child(sent_line_note(
                s,
                owner,
                (id, idx),
                note,
                find.as_ref(),
                bubble_md_w,
                k,
            ));
        }
        let segments = if cleaned.trim().is_empty() {
            Vec::new()
        } else {
            split_message_with_citations(cleaned)
        };
        if !segments.is_empty() {
            let mut cit_idx = 0usize;
            for (seg_idx, seg) in segments.into_iter().enumerate() {
                match seg {
                    UserMessageSegment::Citation(citation) => {
                        body_col = body_col.child(render_user_citation_embed(
                            s,
                            owner,
                            id,
                            cit_idx,
                            &citation,
                            find.as_ref(),
                            bubble_md_w,
                            k,
                        ));
                        cit_idx += 1;
                    }
                    UserMessageSegment::Text(seg_text) => {
                        if seg_text.trim().is_empty() {
                            continue;
                        }
                        let md_key = if seg_idx == 0 {
                            id.to_owned()
                        } else {
                            format!("{id}-s{seg_idx}")
                        };
                        body_col = body_col.child(user_text_or_markdown(
                            s,
                            owner,
                            MarkdownId {
                                item: id,
                                key: &md_key,
                            },
                            None,
                            &seg_text,
                            find.as_ref(),
                            bubble_md_w,
                            k,
                        ));
                    }
                }
            }
        }
        if !find_reveals {
            body_col = body_col
                .max_h(384.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .scroll_edge_fade(SCROLL_FADE);
        }
        bubble = bubble.child(body_col);
    }

    let mut stack = col().shrink().min_w(0.0).items_end().gap(4.0);
    if expanded {
        stack = stack.w_full().max_w(bubble_max_w);
    }
    if is_steered {
        stack = stack.child(
            row()
                .key(format!("msg-steer/{id}"))
                .px(4.0)
                .gap(4.0)
                .center_y()
                .child(text("↪ Steer").font(k.ty.small).color(c.text_faint)),
        );
    }
    stack = stack.child(bubble);

    if expanded {
        let copy_id = id.to_owned();
        let copy_owner = owner.map(str::to_owned);
        let mut meta_row = row()
            .key(format!("msg-meta/{id}"))
            .h(18.0)
            .px(4.0)
            .gap(8.0)
            .center_y();
        if let Some(task_id) = auto.scheduled_task_id.clone() {
            meta_row = meta_row.child(
                row()
                    .key(format!("automation-open/{id}"))
                    .role("button")
                    .label("Open automation")
                    .tab_stop(k)
                    .h(18.0)
                    .px(4.0)
                    .radius(4.0)
                    .center_y()
                    .cursor(Cursor::Pointer)
                    .hover_fill(c.layer_02)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.open_scheduled_task(&task_id, tx);
                    })
                    .child(
                        text("Open automation")
                            .font(k.ty.small)
                            .color(c.text_muted),
                    ),
            );
        }
        if !clock_time.is_empty() {
            meta_row = meta_row.child(text(clock_time.to_owned()).font(k.ty.small).color(c.text_faint));
        }
        meta_row = meta_row.child(
            row()
                .key(format!("msg-copy/{id}"))
                .role("button")
                .label("Copy message")
                .h(18.0)
                .px(4.0)
                .gap(3.0)
                .radius(4.0)
                .center_y()
                .cursor(Cursor::Pointer)
                .hover_fill(c.layer_02)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if let Some(body) =
                        lookup_timeline_message_text(s, copy_owner.as_deref(), &copy_id)
                    {
                        tx.copy(plain_user_message_text(body));
                        s.mark_message_copied(copy_id.clone());
                    }
                })
                .child(icon(if copied { &ICON_CHECK } else { &ICON_COPY }, 11.5).color(
                    if copied { c.success.fg } else { c.text_faint },
                )),
        );
        stack = stack.child(meta_row);
    }

    track_timeline_hover(
        row()
            .key(format!("item/{id}"))
            .w_full()
            .min_w(0.0)
            .justify_end()
            .py(2.0),
        id,
    )
    .child(stack)
}

pub(super) fn render_timeline_item_content(
    s: &AppState,
    feed: Feed<'_>,
    item: &TimelineItem,
    show_inline_footer: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let thread = feed.thread;
    let owner = thread.map(|t| t.id.clone());
    match item {
        TimelineItem::UserMessage {
            id,
            message_id,
            text: body,
            attachments,
            timestamp,
            automation,
        } => {
            let (notes, typed) = split_line_notes(body);
            let (thread_refs, without_threads) = extract_user_thread_refs(&typed);
            let (project_refs, without_refs) = extract_user_project_refs(&without_threads);
            let cleaned = clean_user_message_text(&without_refs);
            let is_hovered = s.hovered_timeline_item.as_deref() == Some(id.as_str());
            let is_steered = s.steered_message_ids.contains(id)
                || s.steered_message_ids.contains(message_id);
            let copied = s.copied_message_id.as_deref() == Some(id.as_str());
            let clock_time = format_message_clock_time(timestamp);

            if let Some(auto) = automation.as_deref() {
                return render_automation_message_row(
                    s,
                    feed,
                    owner.as_deref(),
                    id,
                    auto,
                    &notes,
                    &thread_refs,
                    &cleaned,
                    attachments,
                    &clock_time,
                    is_steered,
                    copied,
                    k,
                );
            }

            let segments = if cleaned.trim().is_empty() {
                Vec::new()
            } else {
                split_message_with_citations(&cleaned)
            };
            // Quotes and quoted lines sit in a wide card.
            let is_card = !notes.is_empty()
                || segments.iter().any(|seg| matches!(seg, UserMessageSegment::Citation(_)));
            let has_bubble_body = !notes.is_empty() || !segments.is_empty();

            let bubble_max_w = if is_card { 540.0 } else { 580.0 };
            let bubble_px = if is_card { 12.0 } else { 15.0 };
            let meta_scale = (k.ty.small.size / 11.5).max(1.0);
            let side_meta_w = if clock_time.is_empty() {
                34.0
            } else {
                94.0 * meta_scale
            };
            let meta_beside = feed.width >= side_meta_w + 260.0;
            let bubble_avail_w = if meta_beside {
                (feed.width - side_meta_w - 4.0).max(0.0).min(bubble_max_w)
            } else {
                feed.width.min(bubble_max_w)
            };
            let bubble_md_w = (bubble_avail_w - 2.0 * bubble_px).max(140.0);

            let mut stack = col().shrink().min_w(0.0).items_end().gap(6.0);
            if is_steered {
                stack = stack.child(
                    row()
                        .key(format!("msg-steer/{id}"))
                        .px(4.0)
                        .gap(4.0)
                        .center_y()
                        .child(text("↪ Steer").font(k.ty.small).color(c.text_faint)),
                );
            }
            // Detached right-aligned media & file attachments sit cleanly above the text bubble.
            if !attachments.is_empty() {
                let mut att_row = row()
                    .key(format!("user-msg-attachments/{id}"))
                    .shrink()
                    .min_w(0.0)
                    .max_w(bubble_max_w)
                    .gap(8.0)
                    .items_end()
                    .justify_end()
                    .scroll_x()
                    .scroll_edge_fade(SCROLL_FADE);
                for att in attachments {
                    att_row = att_row.child(render_message_attachment_chip(s, att, k));
                }
                stack = stack.child(att_row);
            }
            // Detached tagged project & clickable thread reference pills sit cleanly above the text bubble.
            if !project_refs.is_empty() || !thread_refs.is_empty() {
                let mut refs_row = row()
                    .key(format!("user-msg-thread-refs/{id}"))
                    .shrink()
                    .min_w(0.0)
                    .max_w(bubble_max_w)
                    .gap(6.0)
                    .justify_end()
                    .flex_wrap();
                for (idx, pref) in project_refs.iter().enumerate() {
                    refs_row = refs_row.child(render_user_project_ref_chip(id, idx, pref, k));
                }
                for (idx, tref) in thread_refs.iter().enumerate() {
                    refs_row = refs_row.child(render_user_thread_ref_chip(id, idx, tref, k));
                }
                stack = stack.child(refs_row);
            }

            // Hover-revealed timestamp + Copy footer (fixed compact height so hover causes zero reflow).
            let copy_id = id.clone();
            let copy_owner = owner.clone();
            let mut meta_row = row()
                .key(format!("msg-meta/{id}"))
                .h(18.0)
                .px(4.0)
                .gap(8.0)
                .center_y()
                .shrink_by(0.0)
                .opacity(if is_hovered || copied { 1.0 } else { 0.0 });
            if !clock_time.is_empty() {
                meta_row = meta_row.child(text(clock_time).font(k.ty.small).color(c.text_faint));
            }
            meta_row = meta_row.child(
                row()
                    .key(format!("msg-copy/{id}"))
                    .role("button")
                    .label("Copy message")
                    .h(18.0)
                    .px(4.0)
                    .gap(3.0)
                    .radius(4.0)
                    .center_y()
                    .cursor(Cursor::Pointer)
                    .hover_fill(c.layer_02)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        if let Some(body) =
                            lookup_timeline_message_text(s, copy_owner.as_deref(), &copy_id)
                        {
                            tx.copy(plain_user_message_text(body));
                            s.mark_message_copied(copy_id.clone());
                        }
                    })
                    .child(icon(if copied { &ICON_CHECK } else { &ICON_COPY }, 11.5).color(
                        if copied { c.success.fg } else { c.text_faint },
                    )),
            );

            if has_bubble_body {
                let mut bubble = col()
                    .key("user-bubble")
                    .shrink()
                    .min_w(0.0)
                    .max_w(bubble_max_w)
                    .px(bubble_px)
                    .py(bubble_padding(s))
                    .gap(8.0)
                    .radius(if is_card { 13.0 } else { 16.0 })
                    .fill(c.layer_02);
                if is_card {
                    bubble = bubble.border(1.0, c.border_weak.alpha(0.55));
                }
                let find = FindTerm::for_item(s, id);
                for (idx, note) in notes.iter().enumerate() {
                    bubble = bubble.child(sent_line_note(
                        s,
                        owner.as_deref(),
                        (id, idx),
                        note,
                        find.as_ref(),
                        bubble_md_w,
                        k,
                    ));
                }
                if !segments.is_empty() {
                    let mut cit_idx = 0usize;
                    for (seg_idx, seg) in segments.into_iter().enumerate() {
                        match seg {
                            UserMessageSegment::Citation(citation) => {
                                bubble = bubble.child(render_user_citation_embed(
                                    s,
                                    owner.as_deref(),
                                    id,
                                    cit_idx,
                                    &citation,
                                    find.as_ref(),
                                    bubble_md_w,
                                    k,
                                ));
                                cit_idx += 1;
                            }
                            UserMessageSegment::Text(seg_text) => {
                                if seg_text.trim().is_empty() {
                                    continue;
                                }
                                // Text between quotes has code of its own.
                                let md_key = if seg_idx == 0 {
                                    id.clone()
                                } else {
                                    format!("{id}-s{seg_idx}")
                                };
                                bubble = bubble.child(user_text_or_markdown(
                                    s,
                                    owner.as_deref(),
                                    MarkdownId { item: id, key: &md_key },
                                    None,
                                    &seg_text,
                                    find.as_ref(),
                                    bubble_md_w,
                                    k,
                                ));
                            }
                        }
                    }
                }
                if meta_beside {
                    // Beside the bubble, so the hidden footer leaves no empty line under it.
                    let beside = row().shrink().min_w(0.0).gap(4.0).items_end();
                    stack = stack.child(beside.child(meta_row).child(bubble));
                } else {
                    // Narrow panes stack the hover footer cleanly below the bubble so the text keeps full width.
                    stack = stack.child(bubble).child(meta_row);
                }
            } else {
                stack = stack.child(meta_row);
            }

            track_timeline_hover(
                row()
                    .key(format!("item/{id}"))
                    .w_full()
                    .min_w(0.0)
                    .justify_end()
                    .py(2.0),
                id,
            )
            .child(stack)
        }

        TimelineItem::AssistantMessage {
            id,
            message_id,
            text: body,
            streaming,
            timestamp,
            ..
        } => {
            // Real T3 Code assistant message: borderless Markdown prose + interactive fenced code blocks,
            // plus selectable text quote-toolbar and hover timestamp / Copy / Quote / Side Chat actions.
            let md = render_message_markdown(
                s,
                owner.as_deref(),
                MarkdownId { item: id, key: id },
                Some(message_id),
                body,
                MessageAuthor::Assistant { streaming: *streaming },
                (feed.width - 8.0).max(160.0),
                k,
            );
            // The footer always sits in its own non-overlapping row below the reply (full height
            // for comfortable final replies, compact height for compact chat or intermediate
            // commentary) so hovering never covers text and never shifts layout.
            let full_footer = show_inline_footer && !s.persisted.compact_chat;
            let has_meta = !*streaming && !body.trim().is_empty();
            let is_hovered = s.hovered_timeline_item.as_deref() == Some(id.as_str());
            let copied = s.copied_message_id.as_deref() == Some(id.as_str());
            let clock_time = format_message_clock_time(timestamp);

            let effective_msg_id = if message_id.is_empty() {
                id.clone()
            } else {
                message_id.clone()
            };
            let sel_msg_id = effective_msg_id.clone();
            let sel_item_id = id.clone();
            // A side chat branches off the main thread, so only that thread's replies start one.
            let can_side_chat = owner.is_some() && owner == s.selected_thread;
            let label_scale = (k.ty.small.size / 11.5).max(1.0);
            let labels_min_w = if can_side_chat { 250.0 } else { 160.0 } * label_scale;
            let show_labels = full_footer && (feed.width - 8.0) >= labels_min_w;
            let quote_owner = owner.clone();
            let mut block = track_timeline_hover(
                col()
                    .key(format!("item/{id}"))
                    .w_full()
                    .px(4.0)
                    .gap(if !has_meta {
                        0.0
                    } else if full_footer {
                        6.0
                    } else {
                        2.0
                    })
                    .pt(2.0)
                    .pb(if has_meta && !full_footer { 0.0 } else { 2.0 })
                    .selection_group(true)
                    .on_selection_change(move |s: &mut AppState, change, _| {
                        let Some(thread_id) = quote_owner.as_deref() else {
                            return;
                        };
                        if change.cleared() {
                            s.clear_assistant_quote(thread_id);
                        } else if !change.dragging()
                            && let Some(sel) = change.selection()
                        {
                            let trimmed = sel.text().trim();
                            if !trimmed.is_empty() {
                                let marks: Vec<rune::TextMark> = sel
                                    .texts()
                                    .iter()
                                    .filter(|t| t.is_selected())
                                    .map(|t| t.mark())
                                    .collect();
                                let citation =
                                    lookup_timeline_message_text(s, Some(thread_id), &sel_item_id)
                                        .and_then(|sel_body| {
                                            create_assistant_citation(
                                                &s.environment.environment_id,
                                                thread_id,
                                                &sel_msg_id,
                                                sel_body,
                                                trimmed,
                                            )
                                        });
                                if let Some(cit) = citation {
                                    s.selected_assistant_quote =
                                        Some(crate::app::SelectedAssistantPassage {
                                            message_id: cit.message_id,
                                            thread_id: cit.thread_id,
                                            text: cit.text,
                                            prefix: cit.prefix,
                                            suffix: cit.suffix,
                                            start: cit.start,
                                            end: cit.end,
                                            marks,
                                        });
                                } else {
                                    s.selected_assistant_quote =
                                        Some(crate::app::SelectedAssistantPassage {
                                            message_id: sel_msg_id.clone(),
                                            thread_id: thread_id.to_owned(),
                                            text: trimmed.to_owned(),
                                            prefix: String::new(),
                                            suffix: String::new(),
                                            start: 0,
                                            end: trimmed.len(),
                                            marks,
                                        });
                                }
                            }
                        }
                    }),
                id,
            )
            .child(md);

            if has_meta {
                block = block.child(assistant_message_meta(
                    id,
                    effective_msg_id,
                    clock_time,
                    owner,
                    can_side_chat,
                    is_hovered,
                    copied,
                    full_footer,
                    show_inline_footer,
                    show_labels,
                    k,
                ));
            }
            block
        }

        TimelineItem::Reasoning {
            id,
            text: body,
            streaming,
            ..
        } => {
            let expanded = s.expanded_reasoning.contains(id);
            let id_toggle = id.clone();
            let trimmed = body.trim();
            let summary = trimmed.lines().next().unwrap_or("").to_owned();

            let mut block = col()
                .key(format!("item/{id}"))
                .w_full()
                .gap(4.0)
                .child(
                    row()
                        .role("button")
                        .label("Toggle reasoning details")
                        .w_full()
                        .px(TEXT_INSET)
                        .py(2.0)
                        .gap(LEAD_GAP)
                        .radius(k.radius.sm)
                        .center_y()
                        .cursor(Cursor::Pointer)
                        .hover_fill(c.layer_01)
                        .on_press(move |s: &mut AppState| s.toggle_reasoning(&id_toggle))
                        .child(lead(icon(&ICON_BRAIN, 14.0).color(c.text_faint)))
                        .child(
                            text(if trimmed.is_empty() || *streaming && summary.is_empty() {
                                "Thinking".to_owned()
                            } else {
                                summary
                            })
                            .grow(1.0)
                            .shrink()
                            .font(k.ty.ui)
                            .color(if *streaming { c.text_base } else { c.text_muted })
                            .truncate(),
                        )
                        .children((!trimmed.is_empty()).then(|| {
                            let glyph =
                                if expanded { &ICON_CHEVRON_DOWN } else { &ICON_CHEVRON_RIGHT };
                            icon(glyph, 11.0).color(c.text_faint).shrink_by(0.0)
                        })),
                );

            if expanded && !trimmed.is_empty() {
                block = block.child(
                    row()
                        .w_full()
                        // The line runs down from the middle of the icon.
                        .pl(TEXT_INSET + LEAD_W * 0.5)
                        .pr(TEXT_INSET)
                        .gap(LEAD_W * 0.5 + LEAD_GAP - 1.0)
                        .child(v_rule(k))
                        .child(
                            text(body.clone())
                                .grow(1.0)
                                .shrink()
                                .font(small_prose(k))
                                .color(c.text_muted)
                                .wrap(),
                        ),
                );
            }
            block
        }

        TimelineItem::CommandExecution(cmd) => {
            let (id, title, command, exit_code, running) =
                (&cmd.id, &cmd.title, &cmd.command, &cmd.exit_code, &cmd.running);
            let expanded = s.expanded_commands.contains(id) || holds_current_match(s, item);
            let id_toggle = id.clone();
            let (status_label, status_color) = if *running {
                ("running".to_owned(), c.text_accent)
            } else {
                match exit_code {
                    Some(0) => ("exit 0".to_owned(), c.success.fg),
                    Some(code) => (format!("exit {code}"), c.danger.fg),
                    None => ("done".to_owned(), c.text_faint),
                }
            };
            let raw_display_cmd = if *running
                && let Some(t) = title.as_deref()
            {
                t
            } else if command.trim().is_empty() {
                title.as_deref().unwrap_or("Ran command")
            } else {
                command.as_str()
            };
            let display_cmd = crate::protocol::collapse_single_line(raw_display_cmd);

            let mut block = col()
                .key(format!("item/{id}"))
                .w_full()
                .gap(6.0)
                .child(
                    row()
                        .role("button")
                        .label("Toggle command output")
                        .w_full()
                        .px(TEXT_INSET)
                        .py(2.0)
                        .gap(LEAD_GAP)
                        .radius(k.radius.sm)
                        .center_y()
                        .cursor(Cursor::Pointer)
                        .hover_fill(c.layer_01)
                        .on_press(move |s: &mut AppState| s.toggle_command(&id_toggle))
                        .child(lead(icon(&ICON_TERMINAL, 13.5).color(if *running {
                            c.text_muted
                        } else {
                            c.text_faint
                        })))
                        .child(
                            text(display_cmd)
                                .grow(1.0)
                                .shrink()
                                .font(if *running { k.ty.ui } else { mono_small(k) })
                                .color(if *running { c.text_base } else { c.text_muted })
                                .truncate(),
                        )
                        .children((!*running).then(|| {
                            text(status_label)
                                .font(mono_small(k))
                                .color(status_color)
                                .shrink_by(0.0)
                        })),
                );

            if expanded {
                block = block
                    .child(col().w_full().px(TEXT_INSET).child(command_details(s, item, k)));
            }

            block
        }

        TimelineItem::FileChange(fc) => {
            let (id, file_name, additions, deletions, diff_from) =
                (&fc.id, &fc.file_name, &fc.additions, &fc.deletions, &fc.diff_from);
            let open_file = {
                let (owner, path) = (owner.clone(), file_name.clone());
                move |s: &mut AppState, tx: &mut Tx| {
                    s.open_thread_diff(owner.as_deref(), Some(path.clone()), tx);
                }
            };
            let mut header = disclosure_bar(36.0)
                .child(icon(&ICON_DIFF, 14.0).color(c.icon_muted))
                .child(
                    text(file_name.clone())
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(TextStyle { weight: 500.0, ..mono_small(k) })
                        .color(c.text_base)
                        .truncate(),
                );

            if *additions + *deletions > 0 {
                header = header.child(diff_stat(*additions, *deletions, k));
            }
            header = header.child(
                small_button(format!("open-diff-{id}"), "Open diff", ButtonVariant::Ghost)
                    .on_press(open_file.clone())
                    .build(k),
            );

            let mut card = disclosure_card(k).child(header);

            let change = s.file_change_of(item);
            if !change.is_empty() {
                let (lines, more) = diff_preview(change.old, change.new, change.patch);
                card = card
                    .child(h_hairline(k))
                    .child(disclosure_well(k).children(diff_line_rows(lines, k)));
                if more > 0 {
                    let label = format!(
                        "+{} {} · Open diff",
                        group_digits(more as u64),
                        if more == 1 { "line" } else { "lines" }
                    );
                    card = card.child(h_hairline(k)).child(
                        // The button's own padding puts its words where the bar's would be.
                        disclosure_bar(30.0).pl(4.0).child(
                            Button::new(label)
                                .control_size(ControlSize::Small)
                                .variant(ButtonVariant::Ghost)
                                .on_press(open_file)
                                .build(k)
                                .key(format!("diff-more/{id}")),
                        ),
                    );
                }
            } else {
                let status = s.item_details.get(id).map(|d| &d.status);
                match status {
                    Some(DetailStatus::Failed(error)) => {
                        card = card
                            .child(h_hairline(k))
                            .child(detail_failed("Couldn’t load the change.", error, id, k));
                    }
                    Some(DetailStatus::Loading) => {
                        let reserved = diff_from
                            .as_ref()
                            .and_then(|_| reserved_file_change_shape(s, id, *additions, *deletions));
                        if let Some((est_lines, est_more)) = reserved {
                            let line_h = mono_small(k).line_height + 1.0;
                            let well_h = 16.0 + (est_lines as f32) * line_h;
                            card = card.child(h_hairline(k)).child(
                                disclosure_well(k)
                                    .min_h(well_h)
                                    .child(disclosure_note("Loading the change…", k)),
                            );
                            if est_more {
                                card = card.child(h_hairline(k)).child(disclosure_bar(30.0));
                            }
                        } else {
                            card = card
                                .child(h_hairline(k))
                                .child(disclosure_note("Loading the change…", k));
                        }
                    }
                    None | Some(DetailStatus::Unasked) => {
                        if diff_from.is_some()
                            && let Some((est_lines, est_more)) =
                                reserved_file_change_shape(s, id, *additions, *deletions)
                        {
                            let line_h = mono_small(k).line_height + 1.0;
                            let well_h = 16.0 + (est_lines as f32) * line_h;
                            card = card
                                .child(h_hairline(k))
                                .child(disclosure_well(k).min_h(well_h));
                            if est_more {
                                card = card.child(h_hairline(k)).child(disclosure_bar(30.0));
                            }
                        }
                    }
                    Some(DetailStatus::Live | DetailStatus::Loaded) => {}
                }
            }
            let mut card =
                col().key(format!("item/{id}")).w_full().px(TEXT_INSET).child(card);
            if let Some(thread_id) = diff_from.clone() {
                let (added, seen, removed) = (id.clone(), id.clone(), id.clone());
                card = card
                    .on_mount(move |s: &mut AppState, _| s.add_file_change_row(&added, &thread_id))
                    .on_visible(move |s: &mut AppState, on, _| {
                        if on {
                            s.show_file_change(&seen);
                        }
                    })
                    .on_unmount(move |s: &mut AppState, _| s.remove_detail_row(&removed));
            }
            card
        }

        TimelineItem::ToolCall {
            id,
            kind,
            title,
            detail,
            viewed_image_path,
            running,
            ..
        } => {
            let tool_icon = tool_activity_icon(kind);
            let mut row_el = row()
                .w_full()
                .px(TEXT_INSET)
                .py(2.0)
                .gap(LEAD_GAP)
                .center_y()
                .child(lead(icon(tool_icon, 13.5).color(if *running {
                    c.text_muted
                } else {
                    c.text_faint
                })))
                .child(
                    text(title.clone())
                        .font(k.ty.ui)
                        .color(if *running { c.text_base } else { c.text_muted })
                        .truncate()
                        .shrink(),
                );
            if let Some(d) = detail.as_deref()
                && !d.is_empty()
                && !title.contains(d)
            {
                let short = d.rsplit('/').next().unwrap_or(d);
                if !title.contains(short) {
                    row_el = row_el.child(
                        text(short.to_owned())
                            .font(mono_small(k))
                            .color(c.text_faint)
                            .truncate()
                            .shrink(),
                    );
                }
            }
            let mut block = col().key(format!("item/{id}")).w_full().gap(6.0).child(row_el);
            if let Some(path) = viewed_image_path.as_deref()
                && let Some(tid) = owner.as_deref().or(s.selected_thread.as_deref())
            {
                let open_key = AppState::media_preview_key(tid, path);
                let open_name = std::path::Path::new(path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(path)
                    .to_owned();
                if let Some(img) = s.attachment_previews.get(&open_key) {
                    block = block.child(
                        lightbox_image_tile(
                            format!("tool-img/{id}"),
                            open_key,
                            open_name,
                            img,
                            280.0,
                            176.0,
                            k,
                        )
                        .ml(TEXT_INSET + LEAD_W + LEAD_GAP),
                    );
                } else if s.requested_asset_previews.contains(&open_key) {
                    block = block.child(
                        image_loading_placeholder(
                            format!("tool-img/{id}"),
                            open_name,
                            280.0,
                            176.0,
                            k,
                        )
                        .ml(TEXT_INSET + LEAD_W + LEAD_GAP),
                    );
                }
            }
            block
        }

        TimelineItem::HtmlArtifact {
            id,
            attachment_id,
            title,
            height,
        } => {
            let view = s.html_views.get(attachment_id);
            let frame_h = view.map_or(*height, |v| v.height);
            let is_loaded = view.is_some_and(|v| v.loaded_html.is_some());
            let is_mounted = view.is_some_and(|v| v.is_native_mounted());
            let load_error = view.and_then(|v| v.error.clone());
            let open_id = attachment_id.clone();
            let retry_id = attachment_id.clone();
            let retry_title = title.clone();

            let header = row()
                .w_full()
                .px(4.0)
                .py(2.0)
                .gap(8.0)
                .center_y()
                .child(
                    text(title.clone())
                        .grow(1.0)
                        .shrink()
                        .font(k.ty.small_medium)
                        .color(c.text_muted)
                        .truncate(),
                )
                .children(is_loaded.then(|| {
                    small_button(
                        format!("html-open/{attachment_id}"),
                        "Open in browser",
                        ButtonVariant::Ghost,
                    )
                    .on_press(move |s: &mut AppState| {
                        s.open_html_artifact_in_browser(&open_id);
                    })
                    .build(k)
                }));

            let html_placeholder = |h: f32, loaded: bool| -> El {
                let heading = text(title.clone())
                    .font(k.ty.ui_medium)
                    .color(c.text_base)
                    .truncate();
                col()
                    .w_full()
                    .h(h)
                    .px(16.0)
                    .py(14.0)
                    .radius(10.0)
                    .fill(c.layer_01)
                    .border(1.0, c.border_weak)
                    .center()
                    .gap(6.0)
                    .child(if loaded {
                        heading
                    } else {
                        row()
                            .gap(7.0)
                            .center_y()
                            .child(loading_spinner(13.5, c.text_muted))
                            .child(heading)
                    })
                    .children((!loaded).then(|| {
                        text("Loading preview…").font(k.ty.small).color(c.text_muted)
                    }))
            };

            let surface = if let Some(v) = view {
                if is_mounted {
                    el()
                        .key(format!("html-webview/{attachment_id}"))
                        .w_full()
                        .h(frame_h)
                        .radius(10.0)
                        .native_view(&v.slot)
                } else if let Some(err) = load_error {
                    col()
                        .key(format!("html-webview/{attachment_id}"))
                        .w_full()
                        .h(140.0)
                        .px(16.0)
                        .py(14.0)
                        .radius(10.0)
                        .fill(c.layer_01)
                        .border(1.0, c.danger.fg.alpha(0.35))
                        .center()
                        .gap(8.0)
                        .native_view(&v.slot)
                        .child(
                            text(format!("Failed to load {title}"))
                                .font(k.ty.ui_medium)
                                .color(c.danger.fg),
                        )
                        .child(
                            text(err)
                                .font(k.ty.small)
                                .color(c.text_muted)
                                .truncate(),
                        )
                        .child(
                            small_button(
                                format!("html-retry/{attachment_id}"),
                                "Retry",
                                ButtonVariant::Outline,
                            )
                            .on_press(move |s: &mut AppState| {
                                s.retry_html_artifact(&retry_id, &retry_title);
                            })
                            .build(k),
                        )
                } else {
                    html_placeholder(frame_h.max(120.0), is_loaded)
                        .key(format!("html-webview/{attachment_id}"))
                        .native_view(&v.slot)
                }
            } else {
                html_placeholder(frame_h.max(120.0), false)
            };

            col()
                .key(format!("item/{id}"))
                .w_full()
                .gap(4.0)
                .py(4.0)
                .child(header)
                .child(surface)
        }

        TimelineItem::TodoList {
            id,
            explanation,
            steps,
            ..
        } => {
            let expanded = s.expanded_todos.contains(id);
            let done_count = steps
                .iter()
                .filter(|st| st.status == "completed" || st.status == "done")
                .count();
            let current_step = steps
                .iter()
                .find(|st| st.status == "running" || st.status == "in_progress")
                .or_else(|| steps.iter().find(|st| st.status == "pending"));
            let summary_label = if steps.is_empty() {
                explanation
                    .clone()
                    .unwrap_or_else(|| "Tasks".to_owned())
            } else if let Some(cur) = current_step {
                format!("Tasks {done_count}/{} · {}", steps.len(), cur.step)
            } else {
                format!("Tasks {done_count}/{}", steps.len())
            };
            let id_toggle = id.clone();
            let mut block = col()
                .key(format!("item/{id}"))
                .w_full()
                .gap(4.0)
                .child(
                    row()
                        .key(format!("todo-toggle/{id}"))
                        .role("button")
                        .label(summary_label.clone())
                        .w_full()
                        .px(TEXT_INSET)
                        .py(1.5)
                        .gap(LEAD_GAP)
                        .radius(k.radius.sm)
                        .center_y()
                        .cursor(Cursor::Pointer)
                        .hover_fill(c.layer_01)
                        .on_press(move |s: &mut AppState| s.toggle_todo(&id_toggle))
                        .child(lead(icon(&ICON_LIST_TODO, 13.0).color(c.text_faint)))
                        .child(
                            text(summary_label)
                                .grow(1.0)
                                .shrink()
                                .font(meta_font(k))
                                .color(c.text_muted)
                                .truncate(),
                        )
                        .child(
                            icon(
                                if expanded {
                                    &ICON_CHEVRON_DOWN
                                } else {
                                    &ICON_CHEVRON_RIGHT
                                },
                                11.0,
                            )
                            .color(c.text_faint),
                        ),
                );
            if expanded && !steps.is_empty() {
                let mut list = col()
                    .w_full()
                    .pl(TEXT_INSET + LEAD_W + LEAD_GAP)
                    .pr(TEXT_INSET)
                    .py(2.0)
                    .gap(4.0);
                for (i, step) in steps.iter().enumerate() {
                    let (marker, ink) = match step.status.as_str() {
                        "completed" | "done" => ("✓", c.success.fg),
                        "running" | "in_progress" => ("●", c.info.fg),
                        _ => ("○", c.text_faint),
                    };
                    list = list.child(
                        row()
                            .key(format!("step-{i}"))
                            .w_full()
                            .gap(8.0)
                            .center_y()
                            .child(text(marker).font(meta_medium_font(k)).color(ink))
                            .child(
                                text(step.step.clone())
                                    .grow(1.0)
                                    .shrink()
                                    .font(meta_font(k))
                                    .color(if step.status == "completed" || step.status == "done" {
                                        c.text_muted
                                    } else {
                                        c.text_base
                                    })
                                    .wrap(),
                            ),
                    );
                }
                block = block.child(list);
            }
            block
        }

        TimelineItem::ProposedPlan {
            id,
            markdown,
            streaming,
        } => {
            let ready = !*streaming && s.can_respond() && owner.is_some();
            let plan_id = id.clone();
            col()
            .key(format!("item/{id}"))
            .w_full()
            .px(14.0)
            .py(12.0)
            .gap(10.0)
            .radius(k.radius.lg)
            .fill(c.layer_01)
            .border(1.0, c.border_weak)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(
                        text("Proposed plan")
                            .font(k.ty.ui_medium)
                            .color(c.text_base),
                    )
                    .child(if *streaming {
                        status_label("Drafting", c.text_accent, k)
                    } else {
                        status_label("Ready", c.success.fg, k)
                    })
                    .child(el().grow(1.0))
                    .child(
                        small_button(
                            format!("implement-plan-{id}"),
                            "Implement plan",
                            ButtonVariant::Contrast,
                        )
                        .disabled(!ready)
                        .on_press(move |s: &mut AppState| {
                            if let Some(thread_id) = &owner {
                                s.implement_proposed_plan(thread_id, &plan_id);
                            }
                        })
                        .build(k),
                    ),
            )
            .child({
                let plan_w = (feed.width - 28.0).round().max(160.0);
                let has_table = has_markdown_table(markdown);
                let build_plan = |is_streaming: bool| {
                    let (mut md, src) = chat_markdown(s, feed.thread_id(), markdown, plan_w, k);
                    md = md
                        .on_link_tx(AppState::handle_markdown_link_tx)
                        .on_link_hover(AppState::handle_markdown_link_hover);
                    if is_streaming {
                        md = md.key(format!("plan/{id}")).streaming(true).streaming_motion(false);
                    }
                    styled_prose(s, md, &src, has_table, plan_w, k)
                };
                if *streaming {
                    build_plan(true)
                } else {
                    let img_ver = markdown_images_version(s, feed.thread_id(), markdown);
                    let thr_ver = markdown_thread_links_version(s, markdown);
                    let ver = (
                        is_dark(k),
                        s.persisted.compact_chat,
                        plan_w as u32,
                        fnv1a_str(markdown),
                        markdown.len(),
                        img_ver,
                        thr_ver,
                    );
                    memo(format!("plan/{id}"), ver, || build_plan(false))
                }
            })
        }

        TimelineItem::ApprovalRequest(_) | TimelineItem::UserInputRequest { .. } => {
            super::requests::request_card(s, feed, item, k)
        }

        TimelineItem::Subagent(_) => render_subagent_row(s, thread, item, k),

        TimelineItem::Checkpoint {
            id,
            checkpoint_id,
            scope_id,
            turn_count,
            files_count,
        } => {
            let can_roll_back = s.can_respond() && owner.is_some();
            let diff_owner = owner.clone();
            let target = RollbackTarget {
                thread_id: owner.unwrap_or_default(),
                scope_id: scope_id.clone(),
                checkpoint_id: checkpoint_id.clone(),
                turn_count: *turn_count,
            };
            if *files_count == 0 {
                // A turn that changed no files has nothing to show; rolling back to it is still
                // there, in a thin line that shows it on hover.
                let hovered = s.hovered_timeline_item.as_deref() == Some(id.as_str());
                return track_timeline_hover(
                    row()
                        .key(format!("item/{id}"))
                        .w_full()
                        .h(16.0)
                        .px(4.0)
                        .center_y()
                        .justify_end(),
                    id,
                )
                .children(can_roll_back.then(|| {
                    row()
                        .key(format!("chk-rb-{id}"))
                        .role("button")
                        .label(format!("Roll back to turn {turn_count}"))
                        .px(6.0)
                        .gap(5.0)
                        .radius(5.0)
                        .center_y()
                        .opacity(if hovered { 1.0 } else { 0.0 })
                        .cursor(Cursor::Pointer)
                        .hover_fill(c.layer_02)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.ask_rollback(target.clone(), tx);
                        })
                        .child(icon(&ICON_CHECKPOINT, 11.0).color(c.text_faint))
                        .child(
                            text(format!("Roll back to turn {turn_count}"))
                                .font(k.ty.small)
                                .color(c.text_muted),
                        )
                }));
            }
            row()
                .key(format!("item/{id}"))
                .w_full()
                .px(TEXT_INSET)
                .py(2.0)
                .gap(LEAD_GAP)
                .center_y()
                .child(lead(icon(&ICON_CHECKPOINT, 12.5).color(c.text_faint)))
                .child(
                    text(format!(
                        "Checkpoint · Turn {turn_count} ({files_count} {})",
                        if *files_count == 1 { "file" } else { "files" }
                    ))
                    .font(meta_font(k))
                    .color(c.text_faint)
                    .shrink()
                    .min_w(0.0)
                    .truncate(),
                )
                .child(el().grow(1.0).min_w(12.0).h(1.0).fill(c.border_muted))
                .child(
                    row()
                        .gap(2.0)
                        .center_y()
                        .shrink_by(0.0)
                        .child(
                            // Every change so far, not this turn's.
                            small_button(
                                format!("chk-diff-{id}"),
                                "View thread diff",
                                ButtonVariant::Ghost,
                            )
                            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                s.open_thread_diff(diff_owner.as_deref(), None, tx);
                            })
                            .build(k),
                        )
                        .child(flush_end(
                            small_button(
                                format!("chk-rb-{id}"),
                                "Roll back",
                                ButtonVariant::Ghost,
                            )
                            .disabled(!can_roll_back)
                            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                s.ask_rollback(target.clone(), tx);
                            })
                            .build(k),
                            k,
                        )),
                )
        }

        TimelineItem::SecretRequest(req) => {
            if feed.restricted && is_runtime_request_pending(&req.status) {
                let target_tid = owner.clone();
                let target_env = feed.env_id.map(str::to_owned);
                let mut card = request_card(&req.id, true, k)
                    .child(
                        row()
                            .w_full()
                            .gap(8.0)
                            .center_y()
                            .child(icon(&ICON_KEY, 14.0).color(c.warning.fg))
                            .child(
                                text(req.label.clone())
                                    .grow(1.0)
                                    .shrink()
                                    .min_w(0.0)
                                    .font(k.ty.ui_medium)
                                    .color(c.text_strong)
                                    .truncate(),
                            ),
                    )
                    .child(
                        text("Secrets are only entered directly inside their owning thread.")
                            .font(k.ty.small)
                            .color(c.text_muted)
                            .wrap(),
                    );
                if let Some(tid) = target_tid {
                    card = card.child(
                        small_button(
                            format!("secret-open-thread/{}", req.id),
                            "Open thread",
                            ButtonVariant::Contrast,
                        )
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            let env = target_env.clone().unwrap_or_else(|| {
                                crate::app::master_feed::norm_env_id(&s.environment.environment_id)
                            });
                            s.open_secret_owning_thread(&env, &tid, tx);
                        })
                        .build(k),
                    );
                }
                card
            } else {
                render_secret_request_card(
                    s,
                    owner,
                    &req.id,
                    &req.label,
                    &req.reason,
                    req.url.as_deref(),
                    req.placeholder.as_deref(),
                    req.delivery.as_deref(),
                    &req.fields,
                    &req.status,
                    k,
                )
            }
        }

        TimelineItem::LinkRequest(req) => {
            let (id, url, reason, label, hint, requested_access, status) = (
                &req.id,
                &req.url,
                &req.reason,
                &req.label,
                &req.hint,
                &req.requested_access,
                &req.status,
            );
            let title = label
                .as_deref()
                .or(hint.as_deref())
                .or(url.as_deref())
                .unwrap_or("Remote environment");
            let pending = status == "pending";
            let request = request_key(owner, id);
            let (_, state) = request_state(s, &request, status);
            let sending = s.runtime_requests.sending.contains_key(&request);
            let can_decline =
                s.can_contact_server() && s.can("access:write") && !sending && !request.thread_id.is_empty();
            let mut card = request_card(id, pending, k).child(request_header(
                &ICON_SERVER,
                format!("Link a machine · {title}"),
                pending,
                state,
                k,
            ));
            if !reason.is_empty() {
                card = card.child(text(reason.clone()).font(k.ty.small).color(c.text_muted).wrap());
            }
            if let Some(acc) = requested_access.as_deref() {
                card = card.child(
                    text(format!(
                        "Asks for {} access. You can change it later in Settings → Access.",
                        sentence_case(acc).to_lowercase()
                    ))
                    .font(k.ty.small)
                    .color(c.text_faint)
                    .wrap(),
                );
            }
            if pending {
                card = card
                    .child(
                        text("Accept in T3 Code to link this machine, or decline it here.")
                            .font(k.ty.small)
                            .color(c.text_faint)
                            .wrap(),
                    )
                    .child(
                        row().gap(8.0).child(
                            Button::new("Decline")
                                .control_size(ControlSize::Small)
                                .variant(ButtonVariant::Outline)
                                .disabled(!can_decline)
                                .on_press(move |s: &mut AppState| {
                                    s.decline_link_request(request.clone());
                                })
                                .build(k)
                                .key(format!("link-decline/{id}")),
                        ),
                    );
            }
            card
        }

        TimelineItem::HandoffRequest {
            id,
            label,
            continuation_prompt,
            status,
        } => {
            let target = label.as_deref().unwrap_or("linked environment");
            let pending = status == "pending";
            let request = request_key(owner, id);
            let (enabled, state) = request_state(s, &request, status);
            let mut card = request_card(id, pending, k).child(request_header(
                &ICON_ARROW_RIGHT,
                format!("Hand off to {target}"),
                pending,
                state,
                k,
            ));
            if let Some(p) = continuation_prompt.as_deref() {
                card = card.child(text(p.to_owned()).font(k.ty.small).color(c.text_muted).wrap());
            }
            if pending {
                let accept_tid = request.thread_id.clone();
                let accept_item = id.clone();
                card = card.child(
                    row()
                        .gap(8.0)
                        .child(
                            Button::new("Move thread…")
                                .control_size(ControlSize::Small)
                                .variant(ButtonVariant::Contrast)
                                .disabled(!enabled)
                                .on_press(move |s: &mut AppState| {
                                    s.open_thread_handoff_dialog(
                                        &accept_tid,
                                        Some(accept_item.clone()),
                                    );
                                })
                                .build(k)
                                .key(format!("handoff-accept/{id}")),
                        )
                        .child(
                            Button::new("Decline")
                                .control_size(ControlSize::Small)
                                .variant(ButtonVariant::Outline)
                                .disabled(!enabled)
                                .on_press(move |s: &mut AppState| {
                                    s.decline_handoff_request(request.clone());
                                })
                                .build(k)
                                .key(format!("handoff-decline/{id}")),
                        ),
                );
            }
            card
        }

        TimelineItem::FeedbackRequest {
            id,
            summary,
            status,
        } => {
            let pending = status == "pending";
            let request = request_key(owner, id);
            let (enabled, state) = request_state(s, &request, status);
            let send_key = request.clone();
            let mut card = request_card(id, pending, k)
                .child(request_header(
                    &ICON_SEND,
                    "Feedback report".to_owned(),
                    pending,
                    state,
                    k,
                ))
                .child(text(summary.clone()).font(k.ty.small).color(c.text_muted).wrap());

            if pending {
                card = card.child(
                    row()
                        .gap(8.0)
                        .child(
                            small_button(
                                format!("feedback-send/{id}"),
                                "Send report",
                                ButtonVariant::Contrast,
                            )
                            .disabled(!enabled)
                            .on_press(move |s: &mut AppState| {
                                s.answer_feedback_request(send_key.clone(), true);
                            })
                            .build(k),
                        )
                        .child(
                            small_button(
                                format!("feedback-decline/{id}"),
                                "Decline",
                                ButtonVariant::Outline,
                            )
                            .disabled(!enabled)
                            .on_press(move |s: &mut AppState| {
                                s.answer_feedback_request(request.clone(), false);
                            })
                            .build(k),
                        ),
                );
            }
            card
        }

        TimelineItem::Compaction {
            id,
            status,
            summary,
            before_tokens,
            after_tokens,
        } => {
            let format_compact_tok = |n: u64| -> String {
                if n >= 1_000_000 {
                    format!("{:.1}M", n as f64 / 1_000_000.0)
                } else if n >= 1_000 {
                    format!("{:.0}k", n as f64 / 1_000.0)
                } else {
                    n.to_string()
                }
            };
            let is_failed = status.eq_ignore_ascii_case("failed");
            let is_stopped = status.eq_ignore_ascii_case("cancelled")
                || status.eq_ignore_ascii_case("interrupted");
            let is_active = matches!(
                status.as_str(),
                "running" | "in_progress" | "pending" | "starting" | "queued"
            );
            let label = if is_failed {
                "Context compaction failed"
            } else if is_stopped {
                "Context compaction stopped"
            } else if is_active {
                "Compacting context…"
            } else {
                "Context compacted"
            };
            let lead_icon = if is_failed {
                icon(&ICON_ALERT, 13.0).color(c.danger.fg)
            } else if is_active {
                loading_spinner(13.0, c.text_muted)
            } else {
                icon(&ICON_MINIMIZE, 13.0).color(c.icon_muted)
            };
            let mut r = row()
                .key(format!("item/{id}"))
                .w_full()
                .px(TEXT_INSET)
                .py(3.0)
                .gap(LEAD_GAP)
                .center_y()
                .child(lead(lead_icon))
                .child(
                    text(label)
                        .font(meta_font(k))
                        .color(if is_failed { c.danger.fg } else { c.text_muted })
                        .shrink_by(0.0),
                );
            if !is_active
                && !is_failed
                && let (Some(before), Some(after)) = (before_tokens, after_tokens)
            {
                r = r.child(num(
                    format!(
                        "({} → {} tokens)",
                        format_compact_tok(*before),
                        format_compact_tok(*after)
                    ),
                    meta_font(k),
                    c.text_faint,
                ));
            }
            if is_failed
                && let Some(reason) = summary.as_deref().filter(|s| !s.is_empty())
            {
                r = r.child(
                    text(format!("· {reason}"))
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(meta_font(k))
                        .color(c.danger.fg)
                        .wrap_anywhere(),
                );
            }
            r
        }

        TimelineItem::Notice {
            id,
            title,
            body,
            is_error,
            is_subtle,
            source_kind,
            ..
        } => {
            if *is_subtle {
                let primary = if !title.is_empty() {
                    title.as_str()
                } else {
                    body.as_str()
                };
                let secondary = if !title.is_empty() && !body.is_empty() && body != title {
                    Some(body.as_str())
                } else {
                    None
                };
                let notice_icon = match source_kind.as_deref() {
                    Some("monitor") => &ICON_EYE,
                    Some("command" | "background_command") => &ICON_TERMINAL,
                    _ => &ICON_SPARK,
                };
                let expanded = s.expanded_work_groups.contains(id);
                let mut block = col().key(format!("item/{id}")).w_full().gap(4.0);
                let mut header = row()
                    .w_full()
                    .px(TEXT_INSET)
                    .py(2.0)
                    .gap(LEAD_GAP)
                    .radius(k.radius.sm)
                    .center_y()
                    .child(lead(icon(notice_icon, 13.0).color(c.text_faint)))
                    .child(
                        text(primary.to_owned())
                            .grow(1.0)
                            .shrink()
                            .font(meta_font(k))
                            .color(c.text_muted)
                            .truncate(),
                    );
                if secondary.is_some() {
                    let toggle_id = id.clone();
                    header = header
                        .cursor(Cursor::Pointer)
                        .hover_fill(c.layer_01)
                        .on_press(move |s: &mut AppState| s.toggle_work_group(&toggle_id))
                        .child(
                            icon(
                                if expanded {
                                    &ICON_CHEVRON_DOWN
                                } else {
                                    &ICON_CHEVRON_RIGHT
                                },
                                11.0,
                            )
                            .color(c.text_faint),
                        );
                }
                block = block.child(header);
                if expanded && let Some(detail) = secondary {
                    block = block.child(
                        col().w_full().px(TEXT_INSET).child(
                            disclosure_card(k).px(12.0).py(9.0).child(
                                text(detail.to_owned())
                                    .font(small_prose(k))
                                    .color(c.text_muted)
                                    .wrap(),
                            ),
                        ),
                    );
                }
                block
            } else {
                Callout::new()
                    .variant(if *is_error {
                        CalloutVariant::Danger
                    } else {
                        CalloutVariant::Warning
                    })
                    .title(title.clone())
                    .description(body.clone())
                    .build(k)
                    .key(format!("item/{id}"))
            }
        }
    }
}

/// Builds T3 Code Nightly's grouped tool summary sentence (e.g.
/// `Ran 14 commands and read 15 files`, `Changed 9 files, ran 5 commands, and performed 11 other actions`,
/// `Read 2 files`) and chooses the matching Lucide icon.
pub(crate) fn summarize_work_items(group_items: &[&TimelineItem]) -> (String, &'static rune::Icon) {
    let mut edits = 0usize;
    let mut commands = 0usize;
    let mut reads = 0usize;
    let mut searches = 0usize;
    let mut others = 0usize;
    let mut has_reasoning = false;

    for item in group_items {
        match item {
            TimelineItem::FileChange(_) => edits += 1,
            TimelineItem::CommandExecution(_) => commands += 1,
            TimelineItem::ToolCall { kind, .. } => match kind {
                ToolActivityKind::Edit => edits += 1,
                ToolActivityKind::Command => commands += 1,
                ToolActivityKind::Read => reads += 1,
                ToolActivityKind::Search => searches += 1,
                ToolActivityKind::Other => others += 1,
            },
            TimelineItem::Subagent(_) => others += 1,
            TimelineItem::Reasoning { .. } => has_reasoning = true,
            _ => {}
        }
    }

    let mut clauses: Vec<String> = Vec::new();
    if edits > 0 {
        clauses.push(if edits == 1 {
            "changed 1 file".to_owned()
        } else {
            format!("changed {edits} files")
        });
    }
    if commands > 0 {
        clauses.push(if commands == 1 {
            "ran 1 command".to_owned()
        } else {
            format!("ran {commands} commands")
        });
    }
    if reads > 0 {
        clauses.push(if reads == 1 {
            "read 1 file".to_owned()
        } else {
            format!("read {reads} files")
        });
    }
    if searches > 0 {
        clauses.push(if searches == 1 {
            "searched 1 time".to_owned()
        } else {
            format!("searched {searches} times")
        });
    }
    if others > 0 {
        clauses.push(if others == 1 {
            "performed 1 other action".to_owned()
        } else {
            format!("performed {others} other actions")
        });
    }

    if clauses.is_empty() {
        return if has_reasoning {
            ("Thinking".to_owned(), &ICON_BRAIN)
        } else {
            ("Worked".to_owned(), &ICON_HAMMER)
        };
    }

    let summary_lower = match clauses.len() {
        1 => clauses[0].clone(),
        2 => format!("{} and {}", clauses[0], clauses[1]),
        _ => {
            let last = clauses.pop().unwrap();
            format!("{}, and {last}", clauses.join(", "))
        }
    };
    let mut chars = summary_lower.chars();
    let label = match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => summary_lower,
    };

    let icon_ref = if reads > 0 && edits == 0 && commands == 0 && searches == 0 && others == 0 {
        &ICON_EYE
    } else if commands > 0 && edits == 0 && reads == 0 && searches == 0 && others == 0 {
        &ICON_TERMINAL
    } else if edits > 0 && commands == 0 && reads == 0 && searches == 0 && others == 0 {
        &ICON_DIFF
    } else {
        &ICON_HAMMER
    };
    (label, icon_ref)
}

/// WGSL, not Rust: a stray Rust keyword here compiles fine and only fails on the GPU.
pub(crate) const THINKING_SHIMMER_WGSL: &str = r#"
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let src = rune_sample_srgb(in.uv);
    if (src.a <= 0.001) {
        return vec4<f32>(0.0);
    }
    let hi = rune_linear_to_srgb(u_rune.params[0].rgb);
    let phase = fract(u_rune.time / 1.85);
    let sweep = phase * 1.60 - 0.30;
    let dist = (in.uv.x - sweep) / 0.14;
    let band = exp(-dist * dist * 2.2);
    let rgb = mix(src.rgb, hi, band * 0.90);
    return rune_from_srgb(vec4<f32>(rgb, src.a));
}
"#;

/// Pure GPU fragment shader for Electron-style left-to-right shimmer on active thinking/tool rows.
/// Runs at native display refresh (60/120Hz) via `u_rune.time` with zero view rebuilds or layout passes.
pub(crate) fn thinking_shimmer_shader_spec() -> ShaderSpec {
    static SPEC: OnceLock<ShaderSpec> = OnceLock::new();
    SPEC.get_or_init(|| ShaderSpec::new(THINKING_SHIMMER_WGSL)).clone()
}

pub(crate) fn thinking_shimmer_shader(highlight: Color) -> ElementShader {
    ElementShader::new(thinking_shimmer_shader_spec())
        .with_clock()
        .uniform_color(highlight)
}

/// WGSL, not Rust: rotates the 270-degree spinner arc smoothly on GPU at native refresh with
/// uniform control flow (no texture sample after a non-uniform branch).
pub(crate) const SPINNER_ROTATE_WGSL: &str = r#"
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let angle = -u_rune.time * 5.2;
    let cs = cos(angle);
    let sn = sin(angle);
    let p = in.uv - vec2<f32>(0.5, 0.5);
    let r = vec2<f32>(p.x * cs - p.y * sn, p.x * sn + p.y * cs) + vec2<f32>(0.5, 0.5);
    let inside = step(0.0, r.x) * step(r.x, 1.0) * step(0.0, r.y) * step(r.y, 1.0);
    let src = rune_sample_srgb(clamp(r, vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0)));
    return rune_from_srgb(vec4<f32>(src.rgb, src.a * inside));
}
"#;

pub(crate) fn spinner_rotate_shader_spec() -> ShaderSpec {
    static SPEC: OnceLock<ShaderSpec> = OnceLock::new();
    SPEC.get_or_init(|| ShaderSpec::new(SPINNER_ROTATE_WGSL)).clone()
}

pub(crate) fn spinner_rotate_shader() -> ElementShader {
    ElementShader::new(spinner_rotate_shader_spec()).with_clock()
}

/// Electron's `INLINE_AGENT_LIMIT` (`MessagesTimeline.logic.ts:556`): show 3 subagent rows inline,
/// collapsing additional consecutive rows behind `"Show N more"` / `"Show less"`.
const INLINE_AGENT_LIMIT: usize = 3;

fn is_failure(status: &str) -> bool {
    matches!(status, "failed" | "error")
}

/// Renders a single inline subagent row matching Electron's `V2LifecycleRow.tsx` (`SubagentTimelineLink`
/// and `WorkLogButton`): borderless work-log row, provider icon, medium title, inline progress/result
/// detail or attention state, right-aligned live tabular elapsed timer (`5m 52s`), and spinner/check/stop icon.
pub(super) fn render_subagent_row(
    s: &AppState,
    thread: Option<&ThreadShell>,
    item: &TimelineItem,
    k: &Kit,
) -> El {
    let TimelineItem::Subagent(sub) = item else {
        return el();
    };
    let (
        id,
        subagent_id,
        title,
        status,
        driver,
        provider_instance_id,
        child_thread_id,
        progress,
        summary,
        started_at,
        completed_at,
        updated_at,
    ) = (
        &sub.id,
        &sub.subagent_id,
        &sub.title,
        &sub.status,
        &sub.driver,
        &sub.provider_instance_id,
        &sub.child_thread_id,
        &sub.progress,
        &sub.summary,
        &sub.started_at,
        &sub.completed_at,
        &sub.updated_at,
    );
    let c = &k.c;
    let dark = is_dark(k);
    let parent_tid = thread
        .map(|t| t.id.as_str())
        .or(s.selected_thread.as_deref())
        .unwrap_or("");
    let live_rec = s.subagent_record_for(
        parent_tid,
        subagent_id.as_deref(),
        child_thread_id.as_deref(),
    );

    let effective_child_id = child_thread_id
        .as_deref()
        .or_else(|| live_rec.and_then(|r| r.child_thread_id.as_deref()));
    let child_shell = effective_child_id.and_then(|cid| s.thread_by_id(cid));

    let live_status = live_rec
        .map(|r| r.status.as_str())
        .filter(|st| !st.is_empty())
        .unwrap_or(status.as_str());
    let settled = is_subagent_status_settled(live_status);
    let active = is_subagent_status_active(live_status);
    // Its thread can fail after the task it was given is done.
    let failed = is_failure(live_status)
        || !active && child_shell.is_some_and(|child| is_failure(&child.status));

    let effective_driver = driver
        .as_deref()
        .or_else(|| live_rec.and_then(|r| r.driver.as_deref()))
        .or_else(|| child_shell.map(|cs| cs.model_selection.provider_label()))
        .or(provider_instance_id.as_deref())
        .or_else(|| thread.map(|t| t.model_selection.provider_label()));

    let attention = child_shell
        .and_then(|cs| cs.pending_runtime_request.as_ref())
        .map(|req| match req.request_kind.as_deref() {
            Some("user_input" | "user-input") => "Needs input",
            _ => "Needs approval",
        });

    let live_progress = live_rec
        .and_then(|r| r.progress.as_deref())
        .or(progress.as_deref())
        .map(str::trim)
        .filter(|t| !t.is_empty());
    let live_result = live_rec
        .and_then(|r| r.result.as_deref())
        .or(summary.as_deref())
        .map(str::trim)
        .filter(|t| !t.is_empty());
    let raw_detail = if settled {
        live_result.or(live_progress)
    } else {
        live_progress.or(live_result)
    };
    let detail_preview = raw_detail
        .map(collapse_single_line)
        .filter(|d| !d.is_empty() && d != title);

    let eff_started = live_rec
        .and_then(|r| r.started_at.as_deref())
        .or(started_at.as_deref())
        .and_then(parse_iso8601_utc_secs);
    let eff_completed = if active {
        None
    } else {
        live_rec
            .and_then(|r| r.completed_at.as_deref())
            .or(completed_at.as_deref())
            .or_else(|| live_rec.and_then(|r| r.updated_at.as_deref()))
            .or(updated_at.as_deref())
            .and_then(parse_iso8601_utc_secs)
    };
    let elapsed_label = eff_started.map(|start| {
        let end = if active {
            s.clock_now_secs()
        } else {
            eff_completed.unwrap_or_else(|| s.clock_now_secs())
        };
        format_subagent_elapsed((end - start).max(0))
    });

    let leading_icon = match effective_driver {
        Some(drv) if !drv.is_empty() => lead(provider_badge_mark(drv, 15.0, dark, k)),
        _ => lead(icon(&ICON_SPARK, 13.5).color(c.icon_accent)),
    };

    let mut label_row = row()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(
            text(title.clone())
                .font(k.ty.ui_medium)
                .color(c.text_strong)
                .truncate()
                .shrink_by(if detail_preview.is_some() { 0.4 } else { 1.0 }),
        );
    if let Some(att) = attention {
        label_row = label_row.child(
            row()
                .key(format!("subagent-asks/{id}"))
                .h(18.0)
                .px(6.0)
                .radius(k.radius.xs)
                .center()
                .shrink_by(0.0)
                .fill(c.warning.fg.alpha(0.14))
                .child(text(att).font(k.ty.small_medium).color(c.warning.fg)),
        );
    } else if let Some(detail) = detail_preview {
        label_row = label_row.child(
            text(detail)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .font(k.ty.ui)
                .color(if failed { c.danger.fg } else { c.text_muted })
                .truncate(),
        );
    }

    // What needs a look comes before how the task went, and is said beside the title already.
    let status_glyph = if attention.is_some() {
        icon(&ICON_CHEVRON_RIGHT, 12.0).color(c.icon_muted)
    } else if failed {
        icon(&ICON_CLOSE, 13.0).color(c.danger.fg).key(format!("subagent-failed/{id}"))
    } else if live_status == "completed" {
        icon(&ICON_CHECK, 13.0).color(c.success.fg).key(format!("subagent-done/{id}"))
    } else if settled || live_status == "idle" {
        icon(&ICON_CIRCLE_STOP, 13.5).color(c.text_muted)
    } else {
        loading_spinner(13.5, c.text_muted)
    };

    let mut trailing = row().gap(8.0).center_y().shrink_by(0.0);
    if let Some(elapsed) = elapsed_label {
        trailing = trailing.child(num(elapsed, meta_font(k), c.text_muted));
    }
    trailing = trailing.child(row().w(14.0).center().child(status_glyph));

    let mut work_row = row()
        .key(format!("item/{id}"))
        .w_full()
        .min_h(26.0)
        .px(TEXT_INSET)
        .py(2.0)
        .gap(LEAD_GAP)
        .radius(k.radius.sm)
        .center_y()
        .child(leading_icon)
        .child(label_row)
        .child(trailing);

    if let Some(cid) = effective_child_id {
        let cid_open = cid.to_owned();
        let cid_prefetch = cid.to_owned();
        let cid_main = cid.to_owned();
        let title_open = title.clone();
        let title_main = title.clone();
        let driver_open = effective_driver.map(str::to_owned);
        let driver_main = driver_open.clone();
        work_row = work_row
            .role("button")
            .label(format!("Open {title}"))
            .cursor(Cursor::Pointer)
            .hover_fill(c.layer_01.alpha(0.75))
            .on_hover_change(move |s: &mut AppState, hovered, _| {
                if hovered {
                    s.prefetch_thread_intent(&cid_prefetch);
                }
            })
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.open_subagent_thread(
                    cid_open.clone(),
                    title_open.clone(),
                    driver_open.clone(),
                    false,
                );
                s.apply_pending_layout_effects(tx);
            })
            .on_secondary_press(move |s: &mut AppState, _, tx: &mut Tx| {
                s.open_subagent_thread(
                    cid_main.clone(),
                    title_main.clone(),
                    driver_main.clone(),
                    true,
                );
                s.apply_pending_layout_effects(tx);
            });
    }

    work_row
}

/// Renders a consecutive run of `TimelineItem::Subagent` rows matching Electron's
/// `TimelineV2EventRow.tsx:23-50`: shows up to `INLINE_AGENT_LIMIT` (3) rows by default (always
/// surfacing failed/waiting/attention rows), with a compact `"Show N more"` / `"Show less"` toggle.
pub(super) fn render_subagent_group(
    s: &AppState,
    thread: Option<&ThreadShell>,
    group: &[TimelineItem],
    k: &Kit,
) -> El {
    let Some(first) = group.first() else {
        return el();
    };
    let c = &k.c;
    let group_id = format!("agents-{}", first.id());
    let expanded = s.expanded_work_groups.contains(&group_id);
    let parent_tid = thread
        .map(|t| t.id.as_str())
        .or(s.selected_thread.as_deref())
        .unwrap_or("");

    let mut urgent_indices: Vec<usize> = Vec::new();
    let mut running_indices: Vec<usize> = Vec::new();
    let mut settled_indices: Vec<usize> = Vec::new();

    for (i, item) in group.iter().enumerate() {
        if let TimelineItem::Subagent(sub) = item {
            let (subagent_id, status, child_thread_id) =
                (&sub.subagent_id, &sub.status, &sub.child_thread_id);
            let live_rec = s.subagent_record_for(
                parent_tid,
                subagent_id.as_deref(),
                child_thread_id.as_deref(),
            );
            let st = live_rec
                .map(|r| r.status.as_str())
                .filter(|x| !x.is_empty())
                .unwrap_or(status.as_str());
            let cid = child_thread_id
                .as_deref()
                .or_else(|| live_rec.and_then(|r| r.child_thread_id.as_deref()));
            let has_request = cid
                .and_then(|id| s.thread_by_id(id))
                .is_some_and(|t| t.pending_runtime_request.is_some());
            if is_failure(st) || st == "waiting" || has_request {
                urgent_indices.push(i);
            } else if is_subagent_status_active(st) {
                running_indices.push(i);
            } else {
                settled_indices.push(i);
            }
        }
    }

    let overflow_pool_len = running_indices.len() + settled_indices.len();
    let hidden_count = overflow_pool_len.saturating_sub(INLINE_AGENT_LIMIT);
    let mut visible_mask = vec![true; group.len()];
    if hidden_count > 0 && !expanded {
        for &idx in running_indices
            .iter()
            .chain(settled_indices.iter())
            .skip(INLINE_AGENT_LIMIT)
        {
            visible_mask[idx] = false;
        }
    }

    let mut block = col().key(format!("subagents-block/{group_id}")).w_full().gap(2.0);
    for (i, item) in group.iter().enumerate() {
        if visible_mask[i] {
            block = block.child(render_subagent_row(s, thread, item, k));
        }
    }
    if hidden_count > 0 {
        let toggle_id = group_id.clone();
        let label = if expanded {
            "Show less".to_owned()
        } else {
            format!("Show {hidden_count} more")
        };
        let chev = if expanded {
            &ICON_CHEVRON_UP
        } else {
            &ICON_CHEVRON_DOWN
        };
        block = block.child(
            row()
                .w_full()
                // The button's own padding puts its words under the titles.
                .pl(TEXT_INSET + LEAD_W + LEAD_GAP - 6.0)
                .pt(1.0)
                .child(
                    row()
                        .key(format!("subagents-toggle/{group_id}"))
                        .role("button")
                        .label(label.clone())
                        .h(24.0)
                        .px(6.0)
                        .gap(4.0)
                        .radius(6.0)
                        .center_y()
                        .cursor(Cursor::Pointer)
                        .hover_fill(c.layer_01.alpha(0.7))
                        .on_press(move |s: &mut AppState| s.toggle_work_group(&toggle_id))
                        .child(text(label).font(meta_medium_font(k)).color(c.text_muted))
                        .child(icon(chev, 11.5).color(c.text_muted)),
                ),
        );
    }
    block
}

/// Extracts a concise single-line thinking hint from streaming reasoning text (preferring the
/// latest bold section heading or final non-empty line, stripped of markdown markers).
pub(super) fn extract_live_thinking_hint(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return "Thinking".to_owned();
    }
    let clean_line = |raw: &str| -> String {
        let stripped = raw
            .trim()
            .trim_start_matches('#')
            .trim_start_matches(['-', '*', '>'])
            .trim();
        let mut out = String::with_capacity(stripped.len().min(128));
        let mut pending_space = false;
        let mut chars_written = 0usize;
        let bytes = stripped.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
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
            let ch = stripped[i..].chars().next().unwrap();
            i += ch.len_utf8();
            if ch.is_whitespace() {
                if chars_written > 0 {
                    pending_space = true;
                }
                continue;
            }
            if pending_space {
                if chars_written == 115 {
                    out.push('…');
                    return out;
                }
                out.push(' ');
                chars_written += 1;
                pending_space = false;
            }
            if chars_written == 115 {
                out.push('…');
                return out;
            }
            out.push(ch);
            chars_written += 1;
        }
        out
    };

    // Walk backward so we stop at the latest heading without allocating for earlier lines.
    let mut latest_line: Option<String> = None;
    for raw in trimmed.lines().rev() {
        let lt = raw.trim();
        if lt.is_empty() || lt.starts_with("```") {
            continue;
        }
        let is_heading = (lt.starts_with("**") && lt.ends_with("**")) || lt.starts_with('#');
        if !is_heading && latest_line.is_some() {
            continue;
        }
        let cleaned = clean_line(lt);
        if cleaned.is_empty() {
            continue;
        }
        if is_heading {
            return cleaned;
        }
        latest_line = Some(cleaned);
    }

    latest_line.unwrap_or_else(|| "Thinking".to_owned())
}

/// Renders Electron's trailing live `🧠 Thinking` / reasoning-hint shimmer line whenever an active
/// turn has no currently running tool row or streaming reply at the tail.
pub(super) fn render_thinking_footer_row(_s: &AppState, active_slice: &[TimelineItem], k: &Kit) -> El {
    let running_subagents = active_slice
        .iter()
        .filter(|it| {
            matches!(
                it,
                TimelineItem::Subagent(sub)
                    if matches!(sub.status.as_str(), "running" | "in_progress" | "queued" | "working")
            )
        })
        .count();

    let hint = if running_subagents == 1 {
        "Waiting on 1 subagent…".to_owned()
    } else if running_subagents > 1 {
        format!("Waiting on {running_subagents} subagents…")
    } else if let Some(body) = active_slice.iter().rev().find_map(|it| match it {
        TimelineItem::Reasoning { text, .. } if !text.trim().is_empty() => Some(text.as_str()),
        _ => None,
    }) {
        extract_live_thinking_hint(body)
    } else {
        "Thinking".to_owned()
    };

    live_activity_row("thinking-live-row", &ICON_BRAIN, hint, true, k)
}

pub(super) fn active_slice_needs_thinking_footer(active_slice: &[TimelineItem]) -> bool {
    let has_running_work = active_slice.iter().any(TimelineItem::is_work_running);
    let has_streaming_reply = active_slice
        .iter()
        .any(|it| matches!(it, TimelineItem::AssistantMessage { streaming: true, .. }));
    let has_pending_prompt = active_slice.iter().any(|it| match it {
        TimelineItem::ApprovalRequest(req) => crate::protocol::is_runtime_request_pending(&req.status),
        TimelineItem::UserInputRequest { status, .. } => {
            crate::protocol::is_runtime_request_pending(status)
        }
        TimelineItem::SecretRequest(req) => crate::protocol::is_runtime_request_pending(&req.status),
        _ => false,
    });
    !has_running_work && !has_streaming_reply && !has_pending_prompt
}

/// Renders a live compact row inside an active `Working for ...` turn matching Nightly's
/// `TimelineWorkGroupRows.tsx` (`>_ Running cargo`, `🧠 Thinking`, or active tool label)
/// with Electron's sweeping shimmer highlight while running.
pub(super) fn render_live_preview_row(
    s: &AppState,
    feed: Feed<'_>,
    item: &TimelineItem,
    k: &Kit,
) -> El {
    match item {
        TimelineItem::Reasoning {
            id,
            text: body,
            streaming,
            ..
        } => live_activity_row(
            format!("live/{id}"),
            &ICON_BRAIN,
            extract_live_thinking_hint(body),
            *streaming,
            k,
        ),
        TimelineItem::CommandExecution(cmd) => {
            let (id, title, command, output, output_from, running) = (
                &cmd.id,
                &cmd.title,
                &cmd.command,
                &cmd.output,
                &cmd.output_from,
                &cmd.running,
            );
            let label = title
                .as_deref()
                .filter(|t| !t.trim().is_empty())
                .map(crate::protocol::collapse_single_line)
                .unwrap_or_else(|| {
                    let first = command.split_whitespace().next().unwrap_or("command");
                    format!("Running {first}")
                });
            let line =
                live_activity_row(format!("live/{id}"), &ICON_TERMINAL, label.clone(), *running, k);
            if output.is_none() && output_from.is_none() {
                return line;
            }
            let open = s.expanded_commands.contains(id);
            let toggle_id = id.clone();
            let line = line
                .role("button")
                .label(label)
                .radius(k.radius.sm)
                .cursor(Cursor::Pointer)
                .hover_fill(k.c.layer_01)
                .on_press(move |s: &mut AppState| s.toggle_live_command(&toggle_id))
                .child(
                    icon(if open { &ICON_CHEVRON_DOWN } else { &ICON_CHEVRON_RIGHT }, 11.0)
                        .color(k.c.text_faint),
                );
            col()
                .key(format!("live-command/{id}"))
                .w_full()
                .gap(4.0)
                .child(line)
                .children(open.then(|| {
                    col().w_full().px(TEXT_INSET).child(command_details(s, item, k))
                }))
        }
        TimelineItem::ToolCall {
            id,
            kind,
            title,
            running,
            ..
        } => live_activity_row(
            format!("live/{id}"),
            tool_activity_icon(kind),
            title.clone(),
            *running,
            k,
        ),
        _ => render_timeline_item(s, feed, item, k),
    }
}

/// Renders a Nightly grouped work summary row inside an active turn (e.g.
/// `🔨 Ran 14 commands and read 15 files`, `👁 Read 2 files` + inline read-file image thumbnails).
pub(super) fn render_active_work_summary_group(
    s: &AppState,
    feed: Feed<'_>,
    group_items: &[&TimelineItem],
    k: &Kit,
) -> El {
    let c = &k.c;
    let group_id = format!("wg-{}", group_items[0].id());
    let read_live = read_live(s, group_items);
    let expanded = s.expanded_work_groups.contains(&group_id)
        || !read_live.is_empty()
        || group_items.iter().any(|item| holds_current_match(s, item));
    let (label, icon_ref) = summarize_work_items(group_items);

    let toggle_id = group_id.clone();
    let header = row()
        .key(format!("work-group/{group_id}"))
        .role("button")
        .label(label.clone())
        .w_full()
        .px(TEXT_INSET)
        .py(1.5)
        .gap(LEAD_GAP)
        .radius(k.radius.sm)
        .center_y()
        .cursor(Cursor::Pointer)
        .hover_fill(c.layer_01)
        .on_press(move |s: &mut AppState| s.toggle_command_group(&toggle_id, &read_live))
        .child(lead(icon(icon_ref, 13.0).color(c.text_faint)))
        .child(
            text(label)
                .grow(1.0)
                .shrink()
                .font(meta_font(k))
                .color(c.text_muted)
                .truncate(),
        );

    let mut section = col()
        .key(format!("work-section/{group_id}"))
        .w_full()
        .gap(4.0)
        .child(header);

    // Inline GPU previews for any images read in this group (e.g. `Read 2 files` -> 2 snapshots).
    if !expanded
        && let Some(tid) = feed.thread_id().or(s.selected_thread.as_deref())
    {
        let mut read_imgs: Vec<(&str, Option<&rune::Image>)> = Vec::new();
        for item in group_items {
            if let TimelineItem::ToolCall {
                viewed_image_path: Some(path),
                ..
            } = item
            {
                let key = AppState::media_preview_key(tid, path);
                if let Some(img) = s.attachment_previews.get(&key) {
                    read_imgs.push((path.as_str(), Some(img)));
                } else if s.requested_asset_previews.contains(&key) {
                    read_imgs.push((path.as_str(), None));
                }
            }
        }
        if !read_imgs.is_empty() {
            let mut img_stack =
                col().w_full().pl(TEXT_INSET + LEAD_W + LEAD_GAP).gap(10.0).pt(2.0);
            for (idx, (path, img)) in read_imgs.into_iter().enumerate() {
                let open_key = AppState::media_preview_key(tid, path);
                let open_name = std::path::Path::new(path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(path)
                    .to_owned();
                let tile = match img {
                    Some(img) => lightbox_image_tile(
                        format!("read-img/{group_id}/{idx}"),
                        open_key,
                        open_name,
                        img,
                        320.0,
                        200.0,
                        k,
                    ),
                    None => image_loading_placeholder(
                        format!("read-img/{group_id}/{idx}"),
                        open_name,
                        320.0,
                        200.0,
                        k,
                    ),
                };
                img_stack = img_stack.child(tile);
            }
            section = section.child(img_stack);
        }
    }

    if expanded {
        // Their icons go under the group's words.
        let mut steps = col().w_full().pl(LEAD_W + LEAD_GAP).gap(4.0).pt(2.0).pb(4.0);
        for item in group_items {
            steps = steps.child(render_timeline_item(s, feed, item, k));
        }
        section = section.child(steps);
    }

    section
}

/// Folds a completed turn's work items into T3 Code Nightly's collapsible `Worked for ... >` row.
pub(super) fn render_completed_work_group(
    s: &AppState,
    feed: Feed<'_>,
    group_items: &[&TimelineItem],
    k: &Kit,
) -> El {
    let dark = is_dark(k);
    let group_id = format!("wg-{}", group_items[0].id());
    let read_live = read_live(s, group_items);
    let expanded = s.expanded_work_groups.contains(&group_id)
        || !read_live.is_empty()
        || group_items.iter().any(|item| holds_current_match(s, item));

    let mut hasher = crate::ui::theme::FastHasher::new();
    (dark, s.persisted.compact_chat).hash(&mut hasher);
    (expanded, &read_live).hash(&mut hasher);
    group_items.len().hash(&mut hasher);
    for item in group_items {
        hash_timeline_item(item, &mut hasher);
    }
    if expanded {
        for item in group_items {
            hash_item_detail(s, item, &mut hasher);
        }
        s.hovered_timeline_item.as_deref()
            .filter(|id| group_items.iter().any(|it| it.id() == *id))
            .hash(&mut hasher);
        hash_timeline_interactive_state(s, &mut hasher);
        (feed.thread_id(), feed.main).hash(&mut hasher);
    }
    let version = hasher.finish();

    memo(format!("work-section/{group_id}"), version, || {
        let c = &k.c;
        let step_count = group_items.len();

        let mut min_start: Option<i64> = None;
        let mut max_end: Option<i64> = None;
        for item in group_items {
            let (st, en) = item.work_timestamps();
            if let Some(secs) = st.and_then(parse_iso8601_utc_secs) {
                min_start = Some(min_start.map_or(secs, |cur| cur.min(secs)));
            }
            if let Some(secs) = en.and_then(parse_iso8601_utc_secs) {
                max_end = Some(max_end.map_or(secs, |cur| cur.max(secs)));
            }
        }

        let duration_secs = match (min_start, max_end) {
            (Some(start), Some(end)) if end >= start && (end - start) >= 1 => Some(end - start),
            _ => None,
        };

        let (summary, _icon) = summarize_work_items(group_items);
        let heading_label = match duration_secs {
            Some(secs) => format!("Worked for {}", format_work_duration(secs)),
            None => summary,
        };

        let toggle_id = group_id.clone();
        let mut header = row()
            .key(format!("work-group/{group_id}"))
            .role("button")
            .label(heading_label.clone())
            .w_full()
            .px(TEXT_INSET)
            .py(4.0)
            .gap(6.0)
            .radius(k.radius.sm)
            .center_y()
            .cursor(Cursor::Pointer)
            .hover_fill(c.layer_01)
            .on_press(move |s: &mut AppState| s.toggle_command_group(&toggle_id, &read_live))
            .child(text(heading_label).font(k.ty.ui).color(c.text_muted));

        if !expanded && step_count > 1 && duration_secs.is_some() {
            header = header.child(
                text(format!("· {step_count} steps"))
                    .font(meta_font(k))
                    .color(c.text_faint),
            );
        }
        header = header.child(
            icon(
                if expanded {
                    &ICON_CHEVRON_DOWN
                } else {
                    &ICON_CHEVRON_RIGHT
                },
                12.0,
            )
            .color(c.text_faint),
        );

        let mut section = col().w_full().gap(6.0).child(header);

        if expanded {
            section = section.child(h_hairline(k));
            let mut steps = col().w_full().gap(4.0).pt(2.0);
            for item in group_items {
                steps = steps.child(render_timeline_item(s, feed, item, k));
            }
            section = section.child(steps);
        }

        section
    })
}

/// Determines whether the trailing turn after the latest user message is actively executing.
/// When the thread itself is not busy (e.g. finished turn now `Waiting` on a background command
/// with a completed `AssistantMessage` or `Checkpoint` already emitted), stale `running: true`
/// flags on earlier work items must not render a `Working for ...` active block.
pub(super) fn turn_has_active_work(trailing: &[TimelineItem], thread_busy: bool) -> bool {
    if thread_busy {
        return true;
    }
    if trailing.is_empty() {
        return false;
    }
    let after_terminal_idx = trailing
        .iter()
        .rposition(|it| {
            matches!(
                it,
                TimelineItem::AssistantMessage { streaming: false, .. }
                    | TimelineItem::Checkpoint { .. }
            )
        })
        .map_or(0, |idx| idx + 1);
    trailing[after_terminal_idx..].iter().any(|it| {
        it.is_work_running() || matches!(it, TimelineItem::AssistantMessage { streaming: true, .. })
    })
}

/// Renders Nightly's top `Working for Xm Ys` header + hairline above an in-progress turn.
pub(super) fn render_working_turn_header(
    thread: Option<&ThreadShell>,
    active_items: &[TimelineItem],
    now_secs: i64,
    k: &Kit,
) -> El {
    let c = &k.c;
    // A thread that isn't busy can still show leftover running items; only those know their start.
    let started = thread
        .filter(|t| t.is_busy())
        .and_then(ThreadShell::working_started_secs)
        .or_else(|| {
            active_items
                .iter()
                .filter_map(|item| item.work_timestamps().0.and_then(parse_iso8601_utc_secs))
                .min()
        });
    // The clock says how long the agent has been at it, which is nothing while it waits for you.
    let waits_for_you =
        thread.is_some_and(|t| t.pending_runtime_request.is_some() || t.waits_on_user_action());
    let label = match started {
        _ if waits_for_you => "Waiting for you".to_owned(),
        Some(start) if now_secs >= start => {
            format!("Working for {}", format_work_duration((now_secs - start).max(1)))
        }
        _ => "Working…".to_owned(),
    };
    col()
        .key("working-turn-header")
        .w_full()
        .gap(8.0)
        .pt(4.0)
        .pb(6.0)
        .child(
            row().w_full().px(TEXT_INSET).child(
                text(label)
                    .font(meta_font(k))
                    .font_features([(*b"tnum", 1)])
                    .color(if waits_for_you { c.warning.fg } else { c.text_muted }),
            ),
        )
        .child(h_hairline(k))
}

/// Whether `slice[idx]` is the final assistant reply of its turn (allowing trailing
/// turn-end `Checkpoint` metadata before the next user message or end of slice).
pub(super) fn is_turn_final_assistant(slice: &[TimelineItem], idx: usize) -> bool {
    matches!(slice.get(idx), Some(TimelineItem::AssistantMessage { .. }))
        && slice[idx + 1..]
            .iter()
            .take_while(|it| !matches!(it, TimelineItem::UserMessage { .. }))
            .all(|it| matches!(it, TimelineItem::Checkpoint { .. }))
}

pub(super) fn append_completed_timeline_slice(
    mut container: El,
    s: &AppState,
    feed: Feed<'_>,
    slice: &[TimelineItem],
    k: &Kit,
) -> El {
    let mut idx = 0usize;
    while idx < slice.len() {
        if slice[idx].is_work_item() {
            let start = idx;
            while idx < slice.len() && slice[idx].is_work_item() {
                idx += 1;
            }
            let group_slice: Vec<&TimelineItem> = slice[start..idx].iter().collect();
            container = container.child(render_completed_work_group(s, feed, &group_slice, k));
        } else if matches!(slice[idx], TimelineItem::Subagent(_)) {
            let start = idx;
            while idx < slice.len() && matches!(slice[idx], TimelineItem::Subagent(_)) {
                idx += 1;
            }
            container =
                container.child(render_subagent_group(s, feed.thread, &slice[start..idx], k));
        } else {
            let show_footer = !matches!(slice[idx], TimelineItem::AssistantMessage { .. })
                || is_turn_final_assistant(slice, idx);
            container = container.child(render_timeline_item_with_footer(
                s,
                feed,
                &slice[idx],
                show_footer,
                k,
            ));
            idx += 1;
        }
    }
    container
}

/// Shared timeline item/work-group renderer used by embedded Side Chat / Subagent panes,
/// the docked HQ chatbox drawer, and HQ remote/HUD Slide-Over Peek sheets.
#[allow(clippy::too_many_arguments)]
pub(crate) fn append_timeline_items_plain(
    mut container: El,
    s: &AppState,
    items: &[TimelineItem],
    thread: Option<&ThreadShell>,
    env_id: Option<&str>,
    feed_w: f32,
    restricted: bool,
    k: &Kit,
) -> El {
    let feed = Feed {
        thread,
        env_id,
        main: false,
        width: feed_w,
        restricted,
    };
    let thread_busy = thread.is_some_and(|t| s.is_thread_effectively_busy(&t.id));
    let last_user_idx = items
        .iter()
        .rposition(|it| matches!(it, TimelineItem::UserMessage { .. }));
    let trailing_start = last_user_idx.map_or(0, |i| i + 1);
    let has_active_turn = turn_has_active_work(&items[trailing_start..], thread_busy);

    if has_active_turn && !items.is_empty() {
        container = append_completed_timeline_slice(container, s, feed, &items[..trailing_start], k);
        let active_slice = &items[trailing_start..];
        container = append_active_timeline_slice(container, s, feed, active_slice, k);
    } else {
        container = append_completed_timeline_slice(container, s, feed, items, k);
    }
    container
}

/// Names a request an agent made, by the row that shows it.
fn request_key(owner: Option<String>, item_id: &str) -> RuntimeKey {
    RuntimeKey { thread_id: owner.unwrap_or_default(), request_id: item_id.to_owned() }
}

/// Whether a request can be answered right now, and its state in words.
pub(super) fn request_state<'a>(
    s: &AppState,
    key: &RuntimeKey,
    status: &'a str,
) -> (bool, &'a str) {
    let sending = s.runtime_requests.sending.contains_key(key);
    let enabled = s.can_respond() && !sending && !key.thread_id.is_empty();
    let state = if !is_runtime_request_pending(status) {
        status
    } else if s.runtime_requests.sending.get(key) == Some(&"dismissed") {
        "Dismissing…"
    } else if sending {
        "Sending…"
    } else if !s.can("orchestration:operate") {
        "Read-only"
    } else if !enabled {
        "Offline"
    } else {
        status
    };
    (enabled, state)
}

/// Renders a pending or settled `SecretRequest` card out-of-line to keep
/// `render_timeline_item_content`'s debug stack frame compact.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
fn render_secret_request_card(
    s: &AppState,
    owner: Option<String>,
    id: &str,
    label: &str,
    reason: &str,
    url: Option<&str>,
    placeholder: Option<&str>,
    delivery: Option<&str>,
    fields: &[crate::protocol::SecretRequestField],
    status: &str,
    k: &Kit,
) -> El {
    let c = &k.c;
    let pending = is_runtime_request_pending(status);
    let request = request_key(owner, id);
    let (enabled, state) = request_state(s, &request, status);
    let can_save = enabled && s.can_submit_secret_request(&request);
    let submit_btn_key = request.clone();
    let is_file = delivery == Some("file");
    let privacy_label = if is_file {
        "Agent access for 24h"
    } else {
        "Hidden from agent"
    };
    let privacy_note = if !is_file {
        "Stored securely, never shown to the agent."
    } else if fields.len() > 1 {
        "Kept out of chat, in private files this agent's commands can read for 24 hours."
    } else {
        "Kept out of chat, in a private file this agent's commands can read for 24 hours."
    };
    let header_right = if pending && is_runtime_request_pending(state) {
        row()
            .gap(5.0)
            .center_y()
            .shrink_by(0.0)
            .help(privacy_note)
            .child(icon(&ICON_SHIELD, 12.5).color(c.text_muted))
            .child(text(privacy_label).font(k.ty.small).color(c.text_muted))
    } else {
        request_status(state, k)
    };

    let mut card = request_card(id, pending, k).child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                icon(&ICON_KEY, 14.0).color(if pending {
                    c.warning.fg
                } else {
                    c.text_muted
                }),
            )
            .child(
                text(label.to_owned())
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .font(k.ty.ui_medium)
                    .color(c.text_base)
                    .wrap(),
            )
            .child(header_right),
    );

    if !reason.is_empty() && pending {
        card = card.child(
            text(reason.to_owned())
                .font(k.ty.small)
                .color(c.text_muted)
                .wrap(),
        );
    }

    if pending && let Some(safe_url) = url {
        let open_url = safe_url.to_owned();
        let shown = safe_url.to_owned();
        card = card.child(
            row()
                .key(format!("secret-source/{id}"))
                .role("link")
                .label(format!("Open {safe_url}"))
                .min_w(0.0)
                .gap(4.0)
                .cursor(Cursor::Pointer)
                .on_press(move |_: &mut AppState| open_external_url(&open_url))
                .child(text("Get it from").font(k.ty.small).color(c.text_muted))
                .child(text(shown).font(k.ty.small).color(c.info.fg).truncate()),
        );
    }

    if pending {
        if fields.is_empty() {
            let current_edit = s
                .secret_inputs
                .get(id)
                .unwrap_or(&s.secret_fallback_edit);
            let id_edit = id.to_owned();
            let submit_key = request.clone();
            let revealed = s.is_secret_field_revealed(id, "");
            let input_key = format!("secret-input/{id}");
            card = card.child(
                TextInput::new(current_edit)
                    .width(None)
                    .secure()
                    .revealed(revealed)
                    .disabled(!enabled)
                    .label(label.to_owned())
                    .placeholder(placeholder.unwrap_or("Paste the secret"))
                    .trailing(secret_reveal_button(
                        id,
                        "",
                        label,
                        input_key.clone(),
                        revealed,
                        enabled,
                        k,
                    ))
                    .on_edit(move |s: &mut AppState| {
                        s.secret_inputs
                            .entry(id_edit.clone())
                            .or_insert_with(|| TextEdit::new(""))
                    })
                    .on_submit(move |s: &mut AppState, _| {
                        s.submit_secret_request(submit_key.clone());
                    })
                    .build(k)
                    .key(input_key),
            );
        } else {
            let mut field_col = col()
                .key(format!("secret-fields/{id}"))
                .w_full()
                .gap(8.0);
            for (idx, field) in fields.iter().enumerate() {
                let map_key = (id.to_owned(), field.name.clone());
                let current_edit = s
                    .secret_field_inputs
                    .get(&map_key)
                    .unwrap_or(&s.secret_fallback_edit);
                let edit_key = map_key.clone();
                let input_key = format!("secret-field-input/{id}/{}", field.name);
                let next_focus_key = fields
                    .get(idx + 1)
                    .map(|next| format!("secret-field-input/{id}/{}", next.name));
                let submit_key = request.clone();
                let revealed = field.secret && s.is_secret_field_revealed(id, &field.name);
                let mut input = TextInput::new(current_edit)
                    .width(None)
                    .disabled(!enabled)
                    .label(field.label.clone())
                    .placeholder(field.placeholder.as_deref().unwrap_or(""))
                    .on_edit(move |s: &mut AppState| {
                        s.secret_field_inputs
                            .entry(edit_key.clone())
                            .or_insert_with(|| TextEdit::new(""))
                    })
                    .on_submit(move |s: &mut AppState, tx: &mut Tx| {
                        if let Some(next_key) = next_focus_key.as_deref() {
                            tx.focus(next_key, false);
                        } else {
                            if !s.can_submit_secret_request(&submit_key)
                                && let Some(missing_key) =
                                    s.first_missing_secret_field_key(&submit_key)
                            {
                                tx.focus(missing_key, false);
                            }
                            s.submit_secret_request(submit_key.clone());
                        }
                    });
                if field.secret {
                    input = input
                        .secure()
                        .revealed(revealed)
                        .trailing(secret_reveal_button(
                            id,
                            &field.name,
                            &field.label,
                            input_key.clone(),
                            revealed,
                            enabled,
                            k,
                        ));
                }
                let mut label_row = row()
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .child(
                        text(field.label.clone())
                            .font(k.ty.small_medium)
                            .color(c.text_base),
                    );
                if field.optional && !field.label.to_ascii_lowercase().contains("optional") {
                    label_row = label_row.child(
                        text("(optional)").font(k.ty.small).color(c.text_faint),
                    );
                }
                field_col = field_col.child(
                    col()
                        .key(format!("secret-field/{id}/{}", field.name))
                        .w_full()
                        .gap(4.0)
                        .child(label_row)
                        .child(input.build(k).key(input_key)),
                );
            }
            card = card.child(field_col);
        }
        card = card.child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    small_button(
                        format!("secret-save/{id}"),
                        "Save securely",
                        ButtonVariant::Contrast,
                    )
                    .disabled(!can_save)
                    .on_press(move |s: &mut AppState| {
                        s.submit_secret_request(submit_btn_key.clone());
                    })
                    .build(k),
                )
                .child(
                    small_button(
                        format!("secret-decline/{id}"),
                        "Decline",
                        ButtonVariant::Outline,
                    )
                    .disabled(!enabled)
                    .on_press(move |s: &mut AppState| {
                        s.decline_secret_request(request.clone());
                    })
                    .build(k),
                ),
        );
    }
    card
}

/// Eye reveal/mask button placed in the trailing slot of a masked `SecretRequest` input.
fn secret_reveal_button(
    req_id: &str,
    field_name: &str,
    field_label: &str,
    input_key: String,
    revealed: bool,
    enabled: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let key = if field_name.is_empty() {
        format!("secret-reveal/{req_id}")
    } else {
        format!("secret-reveal/{req_id}/{field_name}")
    };
    let aria = if revealed {
        format!("Hide {field_label}")
    } else {
        format!("Show {field_label}")
    };
    let mut btn = row()
        .key(key)
        .role("button")
        .label(aria.clone())
        .help(aria)
        .size(22.0, 22.0)
        .center()
        .radius(k.radius.sm)
        .child(
            icon(if revealed { &ICON_EYE_OFF } else { &ICON_EYE }, 13.5).color(c.text_muted),
        );
    if enabled {
        let rid = req_id.to_owned();
        let fname = field_name.to_owned();
        btn = btn
            .cursor(Cursor::Pointer)
            .hover_fill(c.layer_02)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.toggle_secret_field_revealed(&rid, &fname);
                tx.focus(input_key.clone(), false);
            });
    } else {
        btn = btn.disabled(true);
    }
    btn
}

/// The frame of a card that asks something of you: tinted while it waits for an answer.
pub(super) fn request_card(id: &str, pending: bool, k: &Kit) -> El {
    let c = &k.c;
    col()
        .key(format!("request/{id}"))
        .w_full()
        .px(14.0)
        .py(12.0)
        .gap(8.0)
        .radius(k.radius.lg)
        // On the kit's background, not on whatever the page has, so that the words can be read.
        .fill(if pending { over(c.warning.bg.alpha(0.14), c.bg_deep) } else { c.layer_01 })
        .border(1.0, if pending { c.warning.border } else { c.border_weak })
}

/// A request card's top line: an icon, what is asked, and its state in words.
pub(super) fn request_header(glyph: &'static Icon, title: String, pending: bool, status: &str, k: &Kit) -> El {
    let c = &k.c;
    row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(icon(glyph, 14.0).color(if pending { c.warning.fg } else { c.text_muted }))
        .child(text(title).grow(1.0).shrink().font(k.ty.ui_medium).color(c.text_base))
        .child(request_status(status, k))
}

/// A request's state as the sidebar shows a thread's: a dot and plain words.
pub(super) fn request_status(status: &str, k: &Kit) -> El {
    let c = &k.c;
    match status {
        "Read-only" | "Offline" | "Sending…" | "Dismissing…" => {
            status_label(status, c.text_muted, k)
        }
        "pending" | "waiting" | "in_progress" => status_label("Waiting for you", c.warning.fg, k),
        "Declined" | "Cancelled" | "declined" | "denied" | "rejected" | "cancelled" | "canceled" | "expired" | "failed"
        | "dismissed" | "stale" => status_label(sentence_case(status), c.text_muted, k),
        _ => status_label(sentence_case(status), c.success.fg, k),
    }
}

/// What an approval card asks for, in T3 Code's words.
pub(crate) fn approval_title(request_kind: &str) -> String {
    match request_kind {
        "command" => "Command approval",
        "file-change" => "File change approval",
        "file-read" => "File read approval",
        "permission" => "App permission approval",
        "mcp-elicitation" => "App access approval",
        _ => "Approval needed",
    }
    .to_owned()
}
