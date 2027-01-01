#![forbid(unsafe_code)]

mod command_output;
mod density;
mod markdown;
#[cfg(test)]
pub(crate) use markdown::message_image_tile_size;
pub(crate) mod mermaid;
mod items;
pub(crate) mod requests;
mod draft_hero;
mod minimap;
mod workspace_card;

pub(crate) use density::{chat_kit, message_gap};
pub use draft_hero::{mount_draft_hero_base_popover, mount_draft_hero_env_popover};
pub use minimap::mount_minimap_hover_card;
pub(crate) use items::{
    append_timeline_items_plain, approval_title, spinner_rotate_shader, spinner_rotate_shader_spec,
    thinking_shimmer_shader, thinking_shimmer_shader_spec,
};
pub(crate) use requests::question_option_row;
pub(crate) use workspace_card::pr_health_visual;
pub(crate) use markdown::{
    MarkdownSegment, build_scroll_wide_markdown, diff_preview_shape,
    extract_markdown_image_sources, normalize_markdown_image_path, split_markdown_fences,
};
#[cfg(test)]
pub(crate) use items::{SPINNER_ROTATE_WGSL, THINKING_SHIMMER_WGSL};

use density::bubble_padding;
pub(super) use markdown::*;
pub(super) use items::*;
use draft_hero::*;
pub(super) use minimap::*;
use workspace_card::*;


use std::borrow::Cow;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use rune::{
    Color, Cursor, El, GrowthSpec, IntersectionSpec, Key,
    ScrollPos, ScrollSpec, Tx, col, el, icon, oklch,
    row, text,
};
use rune_kit::{
    ButtonVariant, HoverCard, Kit, Placement, TextArea, TextInput,
};

use crate::ui::custom::{list_row, memo};
use crate::app::{
    ActiveModal, AppState, ConnectionState, SavedThreadScroll,
};
use crate::protocol::{ThreadShell, TimelineItem, format_relative_time_at};
use crate::ui::composer::{attach_composer_file_drop, composer, composer_popover};
use crate::ui::theme::{
    Button, ICON_BRANCH, ICON_CHEVRON_DOWN, ICON_CHEVRON_RIGHT, ICON_CHEVRON_UP,
    ICON_COMPOSE, ICON_COPY, ICON_MIC, ICON_MONITOR, ICON_PAPERCLIP, ICON_QUOTE, ICON_SEARCH,
    ICON_TERMINAL, TabStop as _, centered_status, close_icon_btn, elevate_raised, h_hairline,
    hash_unordered, icon_tile, icon_tooltip, is_dark, loading_spinner, pr_look,
    project_hue, scroll_pane, small_button, v_rule, voice_listening_pill,
};

pub(super) fn hash_timeline_item<H: Hasher>(item: &TimelineItem, h: &mut H) {
    std::mem::discriminant(item).hash(h);
    match item {
        TimelineItem::UserMessage {
            id,
            message_id,
            text,
            attachments,
            timestamp,
            automation,
        } => {
            id.hash(h);
            message_id.hash(h);
            fnv1a_str(text).hash(h);
            text.len().hash(h);
            attachments.len().hash(h);
            for a in attachments {
                a.id.hash(h);
                a.name.hash(h);
                a.size_bytes.hash(h);
            }
            timestamp.hash(h);
            automation.hash(h);
        }
        TimelineItem::AssistantMessage {
            id,
            message_id,
            text,
            streaming,
            timestamp,
            meta,
        } => {
            id.hash(h);
            message_id.hash(h);
            fnv1a_str(text).hash(h);
            text.len().hash(h);
            streaming.hash(h);
            timestamp.hash(h);
            meta.hash(h);
        }
        TimelineItem::Reasoning {
            id,
            text,
            streaming,
            started_at,
            updated_at,
        } => {
            id.hash(h);
            fnv1a_str(text).hash(h);
            text.len().hash(h);
            streaming.hash(h);
            started_at.hash(h);
            updated_at.hash(h);
        }
        TimelineItem::CommandExecution(cmd) => {
            cmd.id.hash(h);
            cmd.title.hash(h);
            cmd.command.hash(h);
            cmd.description.hash(h);
            cmd.output.as_deref().map(fnv1a_str).hash(h);
            cmd.output.as_deref().map(str::len).hash(h);
            cmd.output_from.hash(h);
            cmd.exit_code.hash(h);
            cmd.running.hash(h);
            cmd.started_at.hash(h);
            cmd.updated_at.hash(h);
        }
        TimelineItem::FileChange(fc) => {
            fc.id.hash(h);
            fc.file_name.hash(h);
            fc.additions.hash(h);
            fc.deletions.hash(h);
            fc.diff_str.as_deref().map(fnv1a_str).hash(h);
            fc.old_str.as_deref().map(fnv1a_str).hash(h);
            fc.new_str.as_deref().map(fnv1a_str).hash(h);
            fc.diff_from.hash(h);
            fc.started_at.hash(h);
            fc.updated_at.hash(h);
        }
        TimelineItem::ToolCall {
            id,
            kind,
            title,
            detail,
            viewed_image_path,
            running,
            started_at,
            updated_at,
        } => {
            id.hash(h);
            std::mem::discriminant(kind).hash(h);
            title.hash(h);
            detail.as_deref().map(fnv1a_str).hash(h);
            viewed_image_path.hash(h);
            running.hash(h);
            started_at.hash(h);
            updated_at.hash(h);
        }
        TimelineItem::HtmlArtifact {
            id,
            attachment_id,
            title,
            height,
        } => {
            id.hash(h);
            attachment_id.hash(h);
            title.hash(h);
            height.to_bits().hash(h);
        }
        TimelineItem::ProposedPlan {
            id,
            markdown,
            streaming,
        } => {
            id.hash(h);
            fnv1a_str(markdown).hash(h);
            markdown.len().hash(h);
            streaming.hash(h);
        }
        TimelineItem::TodoList {
            id,
            explanation,
            steps,
            ..
        } => {
            id.hash(h);
            explanation.hash(h);
            steps.len().hash(h);
            for st in steps {
                st.step.hash(h);
                st.status.hash(h);
            }
        }
        TimelineItem::ApprovalRequest(req) => {
            req.id.hash(h);
            req.request_id.hash(h);
            req.request_kind.hash(h);
            req.options.hash(h);
            req.prompt.hash(h);
            req.reason.hash(h);
            req.status.hash(h);
        }
        TimelineItem::UserInputRequest {
            id,
            request_id,
            questions,
            status,
            response_mode,
            answered_map,
        } => {
            id.hash(h);
            request_id.hash(h);
            questions.hash(h);
            status.hash(h);
            response_mode.hash(h);
            answered_map.hash(h);
        }
        TimelineItem::Subagent(sub) => {
            sub.id.hash(h);
            sub.subagent_id.hash(h);
            sub.title.hash(h);
            sub.status.hash(h);
            sub.driver.hash(h);
            sub.provider_instance_id.hash(h);
            sub.origin.hash(h);
            sub.child_thread_id.hash(h);
            sub.progress.hash(h);
            sub.summary.hash(h);
            sub.started_at.hash(h);
            sub.completed_at.hash(h);
            sub.updated_at.hash(h);
        }
        TimelineItem::Checkpoint {
            id,
            checkpoint_id,
            scope_id,
            turn_count,
            files_count,
        } => {
            id.hash(h);
            checkpoint_id.hash(h);
            scope_id.hash(h);
            turn_count.hash(h);
            files_count.hash(h);
        }
        TimelineItem::Compaction {
            id,
            status,
            summary,
            before_tokens,
            after_tokens,
        } => {
            id.hash(h);
            status.hash(h);
            summary.hash(h);
            before_tokens.hash(h);
            after_tokens.hash(h);
        }
        TimelineItem::SecretRequest(req) => {
            req.id.hash(h);
            req.label.hash(h);
            req.reason.hash(h);
            req.url.hash(h);
            req.placeholder.hash(h);
            req.delivery.hash(h);
            req.fields.hash(h);
            req.status.hash(h);
        }
        TimelineItem::LinkRequest(req) => {
            req.id.hash(h);
            req.label.hash(h);
            req.hint.hash(h);
            req.reason.hash(h);
            req.requested_access.hash(h);
            req.status.hash(h);
        }
        TimelineItem::HandoffRequest {
            id,
            label,
            continuation_prompt,
            status,
        } => {
            id.hash(h);
            label.hash(h);
            continuation_prompt.hash(h);
            status.hash(h);
        }
        TimelineItem::FeedbackRequest {
            id,
            summary,
            status,
        } => {
            id.hash(h);
            summary.hash(h);
            status.hash(h);
        }
        TimelineItem::Notice {
            id,
            title,
            body,
            is_error,
            is_subtle,
            source_kind,
            source_thread_id,
            source_environment_id,
        } => {
            id.hash(h);
            title.hash(h);
            fnv1a_str(body).hash(h);
            is_error.hash(h);
            is_subtle.hash(h);
            source_kind.hash(h);
            source_thread_id.hash(h);
            source_environment_id.hash(h);
        }
    }
}

/// What was loaded for `item` after its thread.
pub(super) fn hash_item_detail<H: Hasher>(
    s: &AppState,
    item: &TimelineItem,
    h: &mut H,
) {
    s.item_details.get(item.id()).map(|detail| detail.revision).hash(h);
    s.item_details.diff_preview_shape(item.id()).hash(h);
}

pub(super) fn hash_str_set_xor<H: Hasher + Default>(
    set: &std::collections::HashSet<String>,
    h: &mut H,
) {
    hash_unordered(set.len(), set, h, |entry, eh| entry.hash(eh));
}

/// Interactive state shared across all turns in the active timeline; computed once per frame in
/// `virtual_turns` instead of repeating linear thread/timeline scans for every mounted turn.
pub(super) fn hash_timeline_global_interactive_state<H: Hasher + Default>(s: &AppState, h: &mut H) {
    s.persisted.compact_chat.hash(h);
    s.persisted.fold_background_updates.hash(h);
    s.can("orchestration:operate").hash(h);
    s.can("access:write").hash(h);
    s.can("source-control:write").hash(h);
    s.selected_thread.as_deref().and_then(|id| s.terminal_command_cwd(id)).hash(h);
    s.can_respond().hash(h);
    s.selected_thread.hash(h);
    // Rows act on the thread they belong to, and can't until its details have loaded.
    s.active_thread().is_some().hash(h);
    s.is_chat_composer_mounted().hash(h);
    s.active_pending_user_input()
        .map(|(key, ..)| key)
        .hash(h);
    s.runtime_requests.drafts.hash(h);
    s.runtime_requests.sending.hash(h);
    hash_unordered(
        s.runtime_requests.dismissed.len(),
        &s.runtime_requests.dismissed,
        h,
        |dk, dh| dk.hash(dh),
    );
    hash_unordered(
        s.runtime_requests.collapsed_questions.len(),
        &s.runtime_requests.collapsed_questions,
        h,
        |ck, ch| ck.hash(ch),
    );
    s.can("source-control:write").hash(h);
    s.thread_find_open.hash(h);
    if s.thread_find_open {
        s.thread_find_query.text.hash(h);
        s.thread_find_active_item.hash(h);
    }
    hash_unordered(
        s.attachment_previews.len(),
        &s.attachment_previews,
        h,
        |(k, img), ih| {
            k.hash(ih);
            img.is_ready().hash(ih);
            img.error().is_some().hash(ih);
            img.size().hash(ih);
        },
    );
    hash_str_set_xor(&s.requested_asset_previews, h);
}

/// Scopes per-item interactive flags (expanded commands/reasoning/todos/work-groups, copy flash,
/// code-block wraps, html views, secret inputs) to items actually inside `items`, so toggling one
/// item only invalidates the turn containing it.
fn hash_turn_scoped_interactive_state<H: Hasher + Default>(
    s: &AppState,
    items: &[TimelineItem],
    h: &mut H,
) {
    let has_expanded_wg = !s.expanded_work_groups.is_empty();
    let has_expanded_cmd = !s.expanded_commands.is_empty();
    let has_read_live = !s.commands_read_live.is_empty();
    let has_expanded_out = !s.expanded_command_outputs.is_empty();
    let has_expanded_reasoning = !s.expanded_reasoning.is_empty();
    let has_expanded_todos = !s.expanded_todos.is_empty();
    let has_expanded_auto = !s.expanded_automation_messages.is_empty();
    let has_steered = !s.steered_message_ids.is_empty();
    let has_wraps = !s.code_block_wrap_overrides.is_empty();
    let has_mermaid_src = !s.mermaid_source_blocks.is_empty();
    let copied_code = s.copied_code_block.as_deref();
    let copied_msg = s.copied_message_id.as_deref();
    let flashed = s.flashed_item.as_ref().map(|(id, _)| id.as_str());
    let mut has_secret_req = false;

    for item in items {
        let id = item.id();
        if flashed == Some(id) {
            1u8.hash(h);
            id.hash(h);
        }
        if has_expanded_wg {
            // Work groups are keyed `wg-{first_item_id}` (or raw id, e.g. SystemNotice);
            // folded background updates are keyed `bgu-{first_item_id}`.
            if s.expanded_work_groups.contains(id) {
                2u8.hash(h);
                id.hash(h);
            } else if item.is_work_item()
                && s.expanded_work_groups
                    .iter()
                    .any(|g| g.strip_prefix("wg-") == Some(id))
            {
                3u8.hash(h);
                id.hash(h);
            }
            if s.persisted.fold_background_updates
                && s.expanded_work_groups
                    .iter()
                    .any(|g| g.strip_prefix("bgu-") == Some(id))
            {
                15u8.hash(h);
                id.hash(h);
            }
        }
        match item {
            TimelineItem::CommandExecution(_) => {
                if has_expanded_cmd && s.expanded_commands.contains(id) {
                    4u8.hash(h);
                    id.hash(h);
                }
                if has_read_live && s.commands_read_live.contains(id) {
                    5u8.hash(h);
                    id.hash(h);
                }
                if has_expanded_out && s.expanded_command_outputs.contains(id) {
                    6u8.hash(h);
                    id.hash(h);
                }
                if let Some(cb) = copied_code
                    && (cb.strip_prefix("cmd-log:") == Some(id)
                        || cb.strip_prefix("cmd-output:") == Some(id))
                {
                    11u8.hash(h);
                    cb.hash(h);
                }
            }
            TimelineItem::Reasoning { .. } => {
                if has_expanded_reasoning && s.expanded_reasoning.contains(id) {
                    7u8.hash(h);
                    id.hash(h);
                }
            }
            TimelineItem::TodoList { .. } => {
                if has_expanded_todos && s.expanded_todos.contains(id) {
                    8u8.hash(h);
                    id.hash(h);
                }
            }
            TimelineItem::UserMessage {
                message_id,
                automation,
                ..
            } => {
                if has_expanded_auto && s.expanded_automation_messages.contains(id) {
                    13u8.hash(h);
                    id.hash(h);
                }
                if let Some(auto) = automation {
                    14u8.hash(h);
                    auto.scheduled_task_id
                        .as_deref()
                        .and_then(|tid| s.scheduled_task_title(tid))
                        .hash(h);
                }
                if copied_msg == Some(id) || copied_msg == Some(message_id.as_str()) {
                    9u8.hash(h);
                    id.hash(h);
                }
                if has_steered
                    && (s.steered_message_ids.contains(id)
                        || s.steered_message_ids.contains(message_id))
                {
                    10u8.hash(h);
                    id.hash(h);
                }
                if let Some(cb) = copied_code
                    && (cb.contains(id) || cb.contains(message_id.as_str()))
                {
                    11u8.hash(h);
                    cb.hash(h);
                }
                if has_wraps {
                    let mut wx = 0u64;
                    for (bk, w) in &s.code_block_wrap_overrides {
                        if bk.contains(id) || bk.contains(message_id.as_str()) {
                            let mut wh = H::default();
                            bk.hash(&mut wh);
                            w.hash(&mut wh);
                            wx ^= wh.finish();
                        }
                    }
                    wx.hash(h);
                }
                if has_mermaid_src {
                    let mut mx = 0u64;
                    for bk in &s.mermaid_source_blocks {
                        if bk.contains(id) || bk.contains(message_id.as_str()) {
                            let mut mh = H::default();
                            bk.hash(&mut mh);
                            mx ^= mh.finish();
                        }
                    }
                    mx.hash(h);
                }
            }
            TimelineItem::AssistantMessage { message_id, .. } => {
                if copied_msg == Some(id) || copied_msg == Some(message_id.as_str()) {
                    9u8.hash(h);
                    id.hash(h);
                }
                if has_steered
                    && (s.steered_message_ids.contains(id)
                        || s.steered_message_ids.contains(message_id))
                {
                    10u8.hash(h);
                    id.hash(h);
                }
                if let Some(cb) = copied_code
                    && (cb.contains(id) || cb.contains(message_id.as_str()))
                {
                    11u8.hash(h);
                    cb.hash(h);
                }
                if has_wraps {
                    let mut wx = 0u64;
                    for (bk, w) in &s.code_block_wrap_overrides {
                        if bk.contains(id) || bk.contains(message_id.as_str()) {
                            let mut wh = H::default();
                            bk.hash(&mut wh);
                            w.hash(&mut wh);
                            wx ^= wh.finish();
                        }
                    }
                    wx.hash(h);
                }
                if has_mermaid_src {
                    let mut mx = 0u64;
                    for bk in &s.mermaid_source_blocks {
                        if bk.contains(id) || bk.contains(message_id.as_str()) {
                            let mut mh = H::default();
                            bk.hash(&mut mh);
                            mx ^= mh.finish();
                        }
                    }
                    mx.hash(h);
                }
            }
            TimelineItem::ProposedPlan { .. } => {
                if copied_msg == Some(id) {
                    9u8.hash(h);
                    id.hash(h);
                }
                if let Some(cb) = copied_code
                    && cb.contains(id)
                {
                    11u8.hash(h);
                    cb.hash(h);
                }
                if has_wraps {
                    let mut wx = 0u64;
                    for (bk, w) in &s.code_block_wrap_overrides {
                        if bk.contains(id) {
                            let mut wh = H::default();
                            bk.hash(&mut wh);
                            w.hash(&mut wh);
                            wx ^= wh.finish();
                        }
                    }
                    wx.hash(h);
                }
                if has_mermaid_src {
                    let mut mx = 0u64;
                    for bk in &s.mermaid_source_blocks {
                        if bk.contains(id) {
                            let mut mh = H::default();
                            bk.hash(&mut mh);
                            mx ^= mh.finish();
                        }
                    }
                    mx.hash(h);
                }
            }
            TimelineItem::HtmlArtifact { attachment_id, .. } => {
                if let Some(v) = s.html_views.get(attachment_id) {
                    12u8.hash(h);
                    attachment_id.hash(h);
                    v.height.to_bits().hash(h);
                    v.loaded_html.is_some().hash(h);
                    v.error.as_deref().hash(h);
                    v.is_native_mounted().hash(h);
                }
            }
            TimelineItem::SecretRequest(_) => {
                has_secret_req = true;
            }
            _ => {}
        }
    }

    if has_secret_req {
        hash_unordered(
            s.secret_inputs.len(),
            &s.secret_inputs,
            h,
            |(sid, edit), sh| {
                sid.hash(sh);
                edit.hash(sh);
            },
        );
        hash_unordered(
            s.secret_field_inputs.len(),
            &s.secret_field_inputs,
            h,
            |((sid, field), edit), sh| {
                sid.hash(sh);
                field.hash(sh);
                edit.hash(sh);
            },
        );
        hash_unordered(
            s.secret_revealed_fields.len(),
            &s.secret_revealed_fields,
            h,
            |(sid, field), sh| {
                sid.hash(sh);
                field.hash(sh);
            },
        );
    }
}

pub(super) fn hash_timeline_interactive_state<H: Hasher + Default>(s: &AppState, h: &mut H) {
    hash_timeline_global_interactive_state(s, h);
    hash_str_set_xor(&s.expanded_work_groups, h);
    hash_str_set_xor(&s.expanded_commands, h);
    hash_str_set_xor(&s.commands_read_live, h);
    hash_str_set_xor(&s.expanded_command_outputs, h);
    hash_str_set_xor(&s.expanded_reasoning, h);
    hash_str_set_xor(&s.expanded_todos, h);
    hash_str_set_xor(&s.expanded_automation_messages, h);
    hash_unordered(
        s.scheduled_tasks.len(),
        &s.scheduled_tasks,
        h,
        |task, th| {
            task.id.hash(th);
            task.title.hash(th);
        },
    );
    hash_unordered(
        s.code_block_wrap_overrides.len(),
        &s.code_block_wrap_overrides,
        h,
        |(bk, w), wh| {
            bk.hash(wh);
            w.hash(wh);
        },
    );
    hash_str_set_xor(&s.mermaid_source_blocks, h);
    s.copied_code_block.hash(h);
    s.flashed_item.as_ref().map(|(id, _)| id).hash(h);
    s.copied_message_id.hash(h);
    s.steered_message_ids.len().hash(h);
    hash_unordered(
        s.html_views.len(),
        &s.html_views,
        h,
        |(aid, v), vh| {
            aid.hash(vh);
            v.height.to_bits().hash(vh);
            v.loaded_html.is_some().hash(vh);
            v.error.as_deref().hash(vh);
            v.is_native_mounted().hash(vh);
        },
    );
    hash_unordered(
        s.secret_inputs.len(),
        &s.secret_inputs,
        h,
        |(sid, edit), sh| {
            sid.hash(sh);
            edit.hash(sh);
        },
    );
    hash_unordered(
        s.secret_field_inputs.len(),
        &s.secret_field_inputs,
        h,
        |((sid, field), edit), sh| {
            sid.hash(sh);
            field.hash(sh);
            edit.hash(sh);
        },
    );
    hash_unordered(
        s.secret_revealed_fields.len(),
        &s.secret_revealed_fields,
        h,
        |(sid, field), sh| {
            sid.hash(sh);
            field.hash(sh);
        },
    );
}

/// Hashes what a subagent's row reads besides the item itself: its record and its thread, which
/// change while the item doesn't. Whether it is still running.
fn hash_live_subagent<H: Hasher>(
    s: &AppState,
    parent_id: &str,
    item: &TimelineItem,
    h: &mut H,
) -> bool {
    let TimelineItem::Subagent(sub) = item else {
        return false;
    };
    let (subagent_id, status, child_thread_id) =
        (&sub.subagent_id, &sub.status, &sub.child_thread_id);
    let live_rec =
        s.subagent_record_for(parent_id, subagent_id.as_deref(), child_thread_id.as_deref());
    if let Some(rec) = live_rec {
        rec.status.hash(h);
        rec.progress.hash(h);
        rec.result.hash(h);
        rec.started_at.hash(h);
        rec.completed_at.hash(h);
        rec.updated_at.hash(h);
        rec.child_thread_id.hash(h);
        rec.driver.hash(h);
    }
    let child_id = child_thread_id
        .as_deref()
        .or_else(|| live_rec.and_then(|r| r.child_thread_id.as_deref()));
    if let Some(child) = child_id.and_then(|id| s.thread_by_id(id)) {
        child
            .pending_runtime_request
            .as_ref()
            .map(|r| r.request_kind.as_deref())
            .hash(h);
        child.status.hash(h);
        child.model_selection.provider.hash(h);
    }
    let status = live_rec
        .map(|r| r.status.as_str())
        .filter(|status| !status.is_empty())
        .unwrap_or(status.as_str());
    crate::protocol::is_subagent_status_active(status)
}

/// Matches upstream `TURN_FOLD_CLASSIFICATION_TEXT_MAX_CHARS` (`packages/shared/src/turnFoldReplies.ts`).
const BRIEF_BACKGROUND_UPDATE_MAX_CHARS: usize = 400;

fn is_background_wake_source(source_kind: Option<&str>) -> bool {
    matches!(
        source_kind,
        Some(
            "monitor"
                | "delegated_task"
                | "subagent"
                | "command"
                | "background_command"
                | "background_task"
                | "pull_request"
        )
    )
}

fn contains_markdown_image(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 2 < bytes.len() {
        if bytes[i] == b'!' && bytes[i + 1] == b'[' {
            if let Some(close) = bytes[i + 2..].iter().position(|&b| b == b']') {
                let _ = close;
                return true;
            }
            return false;
        }
        i += 1;
    }
    false
}

fn is_brief_background_update(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.chars().count() < BRIEF_BACKGROUND_UPDATE_MAX_CHARS && !contains_markdown_image(trimmed)
}

/// Identifies items in a completed turn slice that belong to brief background wake updates
/// superseded by a later reply (mirroring upstream `selectSupersededTurnFoldUpdateIds`).
pub(crate) fn select_folded_background_update_mask(slice: &[TimelineItem]) -> Vec<bool> {
    let mut superseded_msgs = vec![false; slice.len()];
    let mut answered = false;
    let mut in_wake_run = false;
    let mut replied = false;
    let mut run_updates: Vec<usize> = Vec::new();
    let mut earlier_updates: Vec<usize> = Vec::new();

    let end_run = |replied: &mut bool,
                   earlier_updates: &mut Vec<usize>,
                   run_updates: &mut Vec<usize>,
                   superseded_msgs: &mut [bool]| {
        if !*replied {
            return;
        }
        for &idx in earlier_updates.iter() {
            superseded_msgs[idx] = true;
        }
        std::mem::swap(earlier_updates, run_updates);
        run_updates.clear();
        *replied = false;
    };

    for (idx, item) in slice.iter().enumerate() {
        match item {
            TimelineItem::Notice {
                is_error: false,
                source_kind,
                ..
            } if is_background_wake_source(source_kind.as_deref()) => {
                end_run(
                    &mut replied,
                    &mut earlier_updates,
                    &mut run_updates,
                    &mut superseded_msgs,
                );
                in_wake_run = answered;
            }
            TimelineItem::UserMessage { .. } => {
                answered = false;
                in_wake_run = false;
                replied = false;
                run_updates.clear();
                earlier_updates.clear();
            }
            TimelineItem::UserInputRequest {
                status,
                answered_map,
                ..
            } if !answered_map.is_empty() || status == "completed" => {
                answered = false;
                in_wake_run = false;
                replied = false;
                run_updates.clear();
                earlier_updates.clear();
            }
            TimelineItem::AssistantMessage {
                text,
                streaming: false,
                meta,
                ..
            } if !meta.as_deref().is_some_and(|m| m.is_async() || m.is_commentary()) => {
                answered = true;
                replied = true;
                if in_wake_run && is_brief_background_update(text) {
                    run_updates.push(idx);
                }
            }
            _ => {}
        }
    }
    end_run(
        &mut replied,
        &mut earlier_updates,
        &mut run_updates,
        &mut superseded_msgs,
    );

    if !superseded_msgs.iter().any(|&v| v) {
        return superseded_msgs;
    }

    // Fold each superseded brief update together with its immediately preceding wake notice and
    // any work items belonging to that wake run.
    let mut folded = superseded_msgs.clone();
    for (idx, &is_superseded) in superseded_msgs.iter().enumerate() {
        if !is_superseded {
            continue;
        }
        let mut cursor = idx;
        while cursor > 0 {
            cursor -= 1;
            if folded[cursor] {
                break;
            }
            match &slice[cursor] {
                it if it.is_work_item() => {
                    folded[cursor] = true;
                }
                TimelineItem::Notice {
                    is_error: false,
                    source_kind,
                    ..
                } if is_background_wake_source(source_kind.as_deref()) => {
                    folded[cursor] = true;
                    break;
                }
                _ => break,
            }
        }
    }
    folded
}

fn render_folded_background_updates(
    s: &AppState,
    feed: Feed<'_>,
    group_slice: &[TimelineItem],
    k: &Kit,
) -> El {
    let c = &k.c;
    let group_id = format!("bgu-{}", group_slice[0].id());
    let has_match = group_slice
        .iter()
        .any(|item| command_output::holds_current_match(s, item));
    let expanded = s.expanded_work_groups.contains(&group_id) || has_match;
    let update_count = group_slice
        .iter()
        .filter(|it| matches!(it, TimelineItem::AssistantMessage { .. }))
        .count()
        .max(1);
    let label = if update_count == 1 {
        "1 background update".to_owned()
    } else {
        format!("{update_count} background updates")
    };
    let toggle_id = group_id.clone();
    let header = row()
        .key(format!("bg-update-toggle/{group_id}"))
        .role("button")
        .label(label.clone())
        .w_full()
        .px(4.0)
        .py(4.0)
        .gap(6.0)
        .radius(k.radius.sm)
        .center_y()
        .cursor(Cursor::Pointer)
        .hover_fill(c.layer_01)
        .on_press(move |s: &mut AppState| s.toggle_work_group(&toggle_id))
        .child(text(label).font(k.ty.ui).color(c.text_muted))
        .child(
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

    let mut section = col()
        .key(format!("bg-updates/{group_id}"))
        .w_full()
        .gap(6.0)
        .child(header);
    if expanded {
        section = section.child(h_hairline(k));
        let body = append_completed_timeline_slice_inner(
            col().w_full().gap(6.0).pt(2.0),
            s,
            feed,
            group_slice,
            false,
            k,
        );
        section = section.child(body);
    }
    section
}

fn append_completed_timeline_slice(
    container: El,
    s: &AppState,
    feed: Feed<'_>,
    slice: &[TimelineItem],
    k: &Kit,
) -> El {
    append_completed_timeline_slice_inner(
        container,
        s,
        feed,
        slice,
        s.persisted.fold_background_updates,
        k,
    )
}

fn append_completed_timeline_slice_inner(
    mut container: El,
    s: &AppState,
    feed: Feed<'_>,
    slice: &[TimelineItem],
    fold_background: bool,
    k: &Kit,
) -> El {
    let folded_mask = fold_background.then(|| select_folded_background_update_mask(slice));
    let mut idx = 0usize;
    while idx < slice.len() {
        if let Some(mask) = folded_mask.as_deref()
            && mask[idx]
        {
            let start = idx;
            while idx < slice.len() && mask[idx] {
                idx += 1;
            }
            container = container.child(render_folded_background_updates(
                s,
                feed,
                &slice[start..idx],
                k,
            ));
        } else if slice[idx].is_work_item() {
            let start = idx;
            while idx < slice.len()
                && slice[idx].is_work_item()
                && folded_mask.as_deref().is_none_or(|m| !m[idx])
            {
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

fn append_active_timeline_slice(
    mut container: El,
    s: &AppState,
    feed: Feed<'_>,
    active_slice: &[TimelineItem],
    k: &Kit,
) -> El {
    let needs_thinking_footer = active_slice_needs_thinking_footer(active_slice);
    let mut work_block = Some(col().key("active-work-block").w_full().gap(2.0));
    let mut work_block_idx = 0usize;
    let push_work = |block: &mut Option<El>, idx: &mut usize, child: El| {
        let b = block.get_or_insert_with(|| {
            let cur = *idx;
            *idx += 1;
            col().key(format!("active-work-block-{cur}")).w_full().gap(2.0)
        });
        let taken = std::mem::replace(b, el());
        *b = taken.child(child);
    };
    let flush_work = |cont: &mut El, block: &mut Option<El>| {
        if let Some(b) = block.take() {
            let taken = std::mem::replace(cont, el());
            *cont = taken.child(b);
        }
    };

    push_work(
        &mut work_block,
        &mut work_block_idx,
        render_working_turn_header(feed.thread, active_slice, s.clock_now_secs(), k),
    );
    let mut aidx = 0usize;
    while aidx < active_slice.len() {
        if active_slice[aidx].is_work_item() {
            let start = aidx;
            while aidx < active_slice.len() && active_slice[aidx].is_work_item() {
                aidx += 1;
            }
            let run = &active_slice[start..aidx];
            let is_trailing_run = aidx == active_slice.len();
            let first_live = run.iter().position(|it| it.is_work_running());

            match first_live {
                Some(live_pos) => {
                    if live_pos > 0 {
                        let done_slice: Vec<&TimelineItem> = run[..live_pos].iter().collect();
                        let only_reasoning = done_slice
                            .iter()
                            .all(|it| matches!(it, TimelineItem::Reasoning { .. }));
                        if !only_reasoning {
                            push_work(
                                &mut work_block,
                                &mut work_block_idx,
                                render_active_work_summary_group(s, feed, &done_slice, k),
                            );
                        }
                    }
                    for live_item in &run[live_pos..] {
                        push_work(
                            &mut work_block,
                            &mut work_block_idx,
                            render_live_preview_row(s, feed, live_item, k),
                        );
                    }
                }
                None => {
                    let only_reasoning = run
                        .iter()
                        .all(|it| matches!(it, TimelineItem::Reasoning { .. }));
                    if is_trailing_run
                        && run.len() == 1
                        && matches!(run[0], TimelineItem::Reasoning { .. })
                        && !needs_thinking_footer
                    {
                        push_work(
                            &mut work_block,
                            &mut work_block_idx,
                            render_live_preview_row(s, feed, &run[0], k),
                        );
                    } else if only_reasoning && (needs_thinking_footer || !is_trailing_run) {
                        // Avoid stacking a redundant static `🧠 Thinking` row above Tasks / tool
                        // summaries while the trailing live thinking line is already visible.
                    } else {
                        let done_slice: Vec<&TimelineItem> = run.iter().collect();
                        push_work(
                            &mut work_block,
                            &mut work_block_idx,
                            render_active_work_summary_group(s, feed, &done_slice, k),
                        );
                    }
                }
            }
        } else if matches!(active_slice[aidx], TimelineItem::Subagent(_)) {
            let start = aidx;
            while aidx < active_slice.len()
                && matches!(active_slice[aidx], TimelineItem::Subagent(_))
            {
                aidx += 1;
            }
            push_work(
                &mut work_block,
                &mut work_block_idx,
                render_subagent_group(s, feed.thread, &active_slice[start..aidx], k),
            );
        } else if matches!(active_slice[aidx], TimelineItem::TodoList { .. }) {
            push_work(
                &mut work_block,
                &mut work_block_idx,
                render_timeline_item(s, feed, &active_slice[aidx], k),
            );
            aidx += 1;
        } else {
            flush_work(&mut container, &mut work_block);
            let show_footer = !matches!(active_slice[aidx], TimelineItem::AssistantMessage { .. })
                || (is_turn_final_assistant(active_slice, aidx) && !needs_thinking_footer);
            container = container.child(render_timeline_item_with_footer(
                s,
                feed,
                &active_slice[aidx],
                show_footer,
                k,
            ));
            aidx += 1;
        }
    }
    if needs_thinking_footer {
        push_work(
            &mut work_block,
            &mut work_block_idx,
            render_thinking_footer_row(s, active_slice, k),
        );
    }
    flush_work(&mut container, &mut work_block);
    container
}

/// Vertical breathing room `(above, below)` around the pinned sticky prompt card.
const STICKY_PROMPT_PAD: (f32, f32) = (12.0, 10.0);
/// Intersection top band used by `observed_user_prompt` so jumping back to a 1-line turn cleanly
/// brings the bubble below this threshold and hides the sticky card without oscillating.
const STICKY_PROMPT_INTERSECT_BAND: f32 = 42.0;
const STICKY_PROMPT_FADE_H: f32 = 10.0;
const STICKY_PROMPT_COLLAPSED_LINES: usize = 2;
const STICKY_PROMPT_EXPANDED_MAX_H: f32 = 220.0;

/// Bounded UTF-8 prefix of `text` (at most `max_chars` Unicode scalar values) so line
/// measurement stays O(1) even when a prompt contains a huge pasted block.
fn sticky_prompt_measure_prefix(text: &str, max_chars: usize) -> (&str, bool) {
    match text.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => (&text[..byte_idx], true),
        None => (text, false),
    }
}

/// Counts visual lines at `max_width` (with `wrap_anywhere`, matching the rendered text element)
/// so the collapsed sticky prompt knows whether it sits on 1 line, fits within 2 lines, or
/// overflows past 2 lines and needs the inline `More` toggle.
fn measure_sticky_prompt_collapsed_lines(
    full_preview: &str,
    logical_lines: usize,
    style: rune::TextStyle,
    max_width: f32,
) -> (usize, bool) {
    if logical_lines > STICKY_PROMPT_COLLAPSED_LINES {
        return (logical_lines, true);
    }
    let (probe, truncated_probe) = sticky_prompt_measure_prefix(full_preview, 1024);
    let opts = rune::text::RichLayoutOptions::new().wrap_anywhere();
    let measured = rune::text::measure_lines_with(probe, style, Some(max_width), opts).len();
    let visual_lines = measured.max(logical_lines).max(1);
    let overflows = truncated_probe || visual_lines > STICKY_PROMPT_COLLAPSED_LINES;
    (visual_lines, overflows)
}

/// Room the Find bar takes above the sticky prompt.
fn sticky_prompt_top(s: &AppState) -> f32 {
    if s.thread_find_open { 44.0 } else { 0.0 }
}

/// How much of the top of the timeline must be cleared before a user prompt pins at the top.
fn sticky_prompt_band(s: &AppState) -> f32 {
    sticky_prompt_top(s) + STICKY_PROMPT_INTERSECT_BAND
}

/// What `visible_user_prompts` holds for a prompt that is all the way under the
/// bar at the top. A prompt in neither state hasn't been drawn yet, and saying it
/// twice for a frame would be a flash.
fn passed_prompt(turn_id: &str) -> String {
    format!("passed/{turn_id}")
}

/// Watches a prompt go under the bar that repeats it at the top, so that the bar
/// comes only once nothing of the prompt itself can be read.
fn observed_user_prompt(s: &AppState, turn_id: &str, scroll_root_key: &str, child: El) -> El {
    // Far enough up for a prompt above any answer.
    const FAR: f32 = 1.0e6;
    let band = sticky_prompt_band(s);
    let (moved, mounted, gone) = (turn_id.to_owned(), turn_id.to_owned(), turn_id.to_owned());
    let place = |s: &mut AppState, turn_id: &str, on_screen: bool, passed: bool, tx: &mut Tx| {
        let mark = passed_prompt(turn_id);
        // Only the bar shows any of this, and it asks for nothing else.
        if s.visible_user_prompts.contains(&mark) == passed {
            tx.live_only();
        }
        s.set_user_prompt_visible(turn_id, on_screen);
        s.set_user_prompt_visible(&mark, passed);
    };
    let watched = col()
        .w_full()
        .on_intersection(
            IntersectionSpec::new()
                .root(scroll_root_key.to_owned())
                .root_margin([-band, 0.0, 0.0, 0.0])
                .threshold(0.0),
            move |s: &mut AppState, entry, tx| {
                let above = entry.target_rect[1] < entry.root_rect[1];
                place(s, &moved, entry.is_intersecting, !entry.is_intersecting && above, tx);
            },
        )
        .on_unmount(move |s: &mut AppState, tx| place(s, &gone, false, false, tx))
        .child(child);
    // One that is out of sight from the start never leaves, so the watch above
    // says nothing about it. This one always speaks once.
    col()
        .w_full()
        .on_intersection(
            IntersectionSpec::new()
                .root(scroll_root_key.to_owned())
                .root_margin([FAR, 0.0, 0.0, 0.0])
                .threshold(0.0),
            move |s: &mut AppState, entry, tx| {
                let bar_bottom = entry.root_rect[1] + FAR + band;
                let passed = entry.target_rect[1] + entry.target_rect[3] <= bar_bottom;
                place(s, &mounted, entry.is_intersecting && !passed, passed, tx);
            },
        )
        .child(watched)
}

fn render_sticky_prompt_bar(
    s: &AppState,
    items: &[TimelineItem],
    user_positions: &[usize],
    (gutter, lane): (f32, f32),
    stage_w: f32,
    k: &Kit,
) -> Option<El> {
    if s.minimap_visible_turns.is_empty() {
        return None;
    }
    let (pos_idx, &turn_start) = user_positions
        .iter()
        .enumerate()
        .find(|(_, idx)| s.minimap_visible_turns.contains(items[**idx].id()))?;
    let turn_end = user_positions
        .get(pos_idx + 1)
        .copied()
        .unwrap_or(items.len());
    if turn_end <= turn_start + 1 {
        return None;
    }
    let TimelineItem::UserMessage {
        id,
        text: body,
        attachments,
        automation,
        ..
    } = &items[turn_start]
    else {
        return None;
    };
    if !s.visible_user_prompts.contains(&passed_prompt(id)) {
        return None;
    }

    let cleaned = crate::protocol::plain_user_message_text(body);
    let lines: Vec<String> = if let Some(auto) = automation.as_deref() {
        let summary = automation_summary_text(s, auto, &cleaned);
        vec![if summary.is_empty() {
            "Automation".to_owned()
        } else {
            format!("Automation · {summary}")
        }]
    } else {
        let preserved: Vec<String> = cleaned
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect();
        if preserved.is_empty() {
            if attachments.is_empty() {
                return None;
            }
            vec![if attachments.len() == 1 {
                attachments[0].name.clone()
            } else {
                format!("{} attachments", attachments.len())
            }]
        } else {
            preserved
        }
    };

    let c = &k.c;
    let full_preview = lines.join("\n");
    let prompt_font = rune::TextStyle {
        size: k.text_size(12.5),
        line_height: k.text_size(18.0),
        ..k.ty.ui
    };
    let attachment_badge = (!attachments.is_empty() && !cleaned.trim().is_empty()).then(|| {
        if attachments.len() == 1 {
            "1 file".to_owned()
        } else {
            format!("{} files", attachments.len())
        }
    });
    let pill_w = (stage_w - gutter - lane)
        .min(crate::ui::custom::chat_column_w())
        .max(0.0);
    let attachment_w = attachment_badge.as_ref().map_or(0.0, |lbl| {
        let label_w = rune::text::measure(lbl, &[], k.ty.small, None).0;
        // action gap(6) + border(2) + px(6)*2(12) + icon(10.5) + gap(3.5) + text
        6.0 + 2.0 + 12.0 + 10.5 + 3.5 + label_w
    });
    // Horizontal chrome besides the text block and optional More button:
    // border(2) + px(14)*2(28) + accent(2.5) + 2*gap(11)(22) + jump button(22) + subpixel cushion(2)
    let text_w_without_expand =
        (pill_w - 2.0 - 28.0 - 2.5 - 22.0 - 22.0 - attachment_w - 2.0).max(80.0);
    let (visual_lines, overflows_collapsed) = measure_sticky_prompt_collapsed_lines(
        &full_preview,
        lines.len(),
        prompt_font,
        text_w_without_expand,
    );
    let can_expand = automation.is_none() && overflows_collapsed;
    let expanded =
        can_expand && s.sticky_prompt_expanded_turn.as_deref() == Some(id.as_str());
    let single_line = visual_lines <= 1 && !expanded;
    let jump_turn_id = id.clone();
    let ground = c.bg_deep;

    let text_block = if expanded {
        let mut expanded_col = col()
            .key("timeline-sticky-prompt-expanded")
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .max_h(STICKY_PROMPT_EXPANDED_MAX_H)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .gap(3.0);
        for line in &lines {
            expanded_col = expanded_col.child(
                text(line.clone())
                    .w_full()
                    .font(prompt_font)
                    .color(c.text_base)
                    .wrap_anywhere(),
            );
        }
        expanded_col
    } else {
        col().grow(1.0).shrink().min_w(0.0).child(
            text(full_preview.clone())
                .w_full()
                .font(prompt_font)
                .color(c.text_base)
                .wrap_anywhere()
                .max_lines(STICKY_PROMPT_COLLAPSED_LINES)
                .help_when_truncated(full_preview.clone()),
        )
    };

    let mut actions = row().gap(6.0).center_y().shrink_by(0.0);
    if !single_line {
        actions = actions.pt(1.0);
    }

    if let Some(count_lbl) = attachment_badge {
        actions = actions.child(
            row()
                .h(22.0)
                .px(6.0)
                .gap(3.5)
                .radius(6.0)
                .center_y()
                .shrink_by(0.0)
                .fill(c.layer_02)
                .border(1.0, c.border_weak)
                .child(icon(&ICON_PAPERCLIP, 10.5).color(c.text_muted))
                .child(text(count_lbl).font(k.ty.small).color(c.text_muted)),
        );
    }

    if can_expand {
        let toggle_label = if expanded { "Less" } else { "More" };
        let toggle_turn_id = id.clone();
        actions = actions.child(
            row()
                .key("timeline-sticky-prompt-expand")
                .role("button")
                .tab_stop(k)
                .label(if expanded {
                    "Collapse pinned prompt"
                } else {
                    "Expand full pinned prompt"
                })
                .h(22.0)
                .px(7.0)
                .radius(6.0)
                .center_y()
                .shrink_by(0.0)
                .fill(c.layer_02)
                .hover_fill(c.layer_03)
                .border(1.0, c.border_weak)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut AppState| {
                    if s.sticky_prompt_expanded_turn.as_deref() == Some(toggle_turn_id.as_str()) {
                        s.sticky_prompt_expanded_turn = None;
                    } else {
                        s.sticky_prompt_expanded_turn = Some(toggle_turn_id.clone());
                    }
                })
                .child(
                    text(toggle_label)
                        .font(k.ty.small_medium)
                        .color(c.text_muted),
                ),
        );
    }

    let jump_btn_turn_id = id.clone();
    actions = actions.child(icon_tooltip(
        row()
            .role("button")
            .tab_stop(k)
            .label("Jump to prompt")
            .size(22.0, 22.0)
            .radius(6.0)
            .center()
            .shrink_by(0.0)
            .fill(c.layer_02)
            .hover_fill(c.layer_03)
            .border(1.0, c.border_weak)
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                let inset = if s.thread_find_open {
                    56.0
                } else {
                    crate::app::MINIMAP_JUMP_TOP
                };
                s.sticky_prompt_expanded_turn = None;
                s.minimap_active_turn_id = Some(jump_btn_turn_id.clone());
                s.minimap_jumped_at = Some(std::time::Instant::now());
                tx.scroll_key_to(format!("turn/{jump_btn_turn_id}"), inset);
            })
            .child(icon(&ICON_CHEVRON_UP, 11.5).color(c.text_muted)),
        "timeline-sticky-prompt-jump",
        "Jump to prompt",
        None,
        Placement::Bottom,
    ));

    let mut pill = row()
        .key("timeline-sticky-prompt")
        .role("button")
        .label(format!("Jump to prompt: {full_preview}"))
        .w_full()
        .max_w(crate::ui::custom::chat_column_w())
        .px(14.0)
        .py(10.0)
        .gap(11.0)
        .radius(k.radius.md)
        .fill(c.layer_01)
        .border(1.0, c.border_weak);
    pill = if single_line {
        pill.center_y()
    } else {
        pill.items_stretch()
    };
    if !expanded {
        pill = pill
            .cursor(Cursor::Pointer)
            .hover_fill(c.layer_02)
            .wheel_passes_below()
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                let inset = if s.thread_find_open {
                    56.0
                } else {
                    crate::app::MINIMAP_JUMP_TOP
                };
                s.sticky_prompt_expanded_turn = None;
                s.minimap_active_turn_id = Some(jump_turn_id.clone());
                s.minimap_jumped_at = Some(std::time::Instant::now());
                tx.scroll_key_to(format!("turn/{jump_turn_id}"), inset);
            });
    }
    let accent = if single_line {
        el().w(2.5)
            .h(16.0)
            .radius(1.5)
            .shrink_by(0.0)
            .fill(c.bg_accent.alpha(0.85))
    } else {
        el().w(2.5)
            .min_h(16.0)
            .my(2.0)
            .radius(1.5)
            .shrink_by(0.0)
            .fill(c.bg_accent.alpha(0.85))
    };
    let actions_slot = if single_line {
        actions
    } else {
        col().shrink_by(0.0).child(actions)
    };
    pill = elevate_raised(
        pill.child(accent).child(text_block).child(actions_slot),
        k,
    );

    Some(
        col()
            .key("timeline-sticky-prompt-wrap")
            // A little wider than the messages, so that nothing of them shows beside it.
            .pin(Some(gutter - 8.0), Some(0.0), Some(lane - 8.0), None)
            .wheel_passes_below()
            .child(
                col()
                    .key("timeline-sticky-prompt-strip")
                    .w_full()
                    .px(8.0)
                    .pt(sticky_prompt_top(s) + STICKY_PROMPT_PAD.0)
                    .pb(STICKY_PROMPT_PAD.1)
                    .items_center()
                    .fill(ground)
                    .wheel_passes_below()
                    .child(pill),
            )
            .child(
                el().key("timeline-sticky-prompt-fade")
                    .w_full()
                    .h(STICKY_PROMPT_FADE_H)
                    .gradient(ground, ground.alpha(0.0))
                    .wheel_passes_below(),
            ),
    )
}

#[derive(Clone, Copy)]
struct CachedTurnBase {
    base_hash: u64,
    has_subagent: bool,
}

fn cached_turn_base_hash(
    parent: &str,
    items: &[TimelineItem],
    slice_rev: Option<u64>,
    turn_start: usize,
) -> CachedTurnBase {
    let compute = || {
        let mut h = crate::ui::theme::FastHasher::new();
        let mut has_subagent = false;
        for item in items {
            hash_timeline_item(item, &mut h);
            has_subagent |= matches!(item, TimelineItem::Subagent { .. });
        }
        CachedTurnBase {
            base_hash: h.finish(),
            has_subagent,
        }
    };
    let Some(rev) = slice_rev else {
        return compute();
    };
    thread_local! {
        static TURN_BASE_CACHE: std::cell::RefCell<
            std::collections::HashMap<(u64, u64, usize, usize), CachedTurnBase>,
        > = std::cell::RefCell::new(std::collections::HashMap::new());
    }
    let key = (fnv1a_str(parent), rev, turn_start, items.len());
    if let Some(hit) = TURN_BASE_CACHE.with(|c| c.borrow().get(&key).copied()) {
        return hit;
    }
    let computed = compute();
    TURN_BASE_CACHE.with(|c| {
        let mut map = c.borrow_mut();
        if map.len() >= 512 {
            map.clear();
        }
        map.insert(key, computed);
    });
    computed
}

#[cfg(test)]
pub(crate) fn hash_turn_items(s: &AppState, parent: &str, items: &[TimelineItem]) -> u64 {
    let mut gh = crate::ui::theme::FastHasher::new();
    hash_timeline_global_interactive_state(s, &mut gh);
    hash_turn_items_with_global(s, parent, items, None, 0, gh.finish())
}

fn hash_turn_items_with_global(
    s: &AppState,
    parent: &str,
    items: &[TimelineItem],
    slice_rev: Option<u64>,
    turn_start: usize,
    global_interactive: u64,
) -> u64 {
    let mut h = crate::ui::theme::FastHasher::new();
    global_interactive.hash(&mut h);
    let base = cached_turn_base_hash(parent, items, slice_rev, turn_start);
    base.base_hash.hash(&mut h);
    let hovered_idx = s
        .hovered_timeline_item
        .as_deref()
        .and_then(|hov| items.iter().position(|item| item.id() == hov));
    hovered_idx.hash(&mut h);
    if !s.item_details.is_empty() {
        for (idx, item) in items.iter().enumerate() {
            if let Some(detail) = s.item_details.get(item.id()) {
                (idx, detail.revision).hash(&mut h);
            }
        }
    }
    0xFFu8.hash(&mut h);
    if base.has_subagent {
        let mut has_live_subagent = false;
        for item in items {
            has_live_subagent |= hash_live_subagent(s, parent, item, &mut h);
        }
        if has_live_subagent {
            s.clock_now_secs().hash(&mut h);
        }
    }
    hash_turn_scoped_interactive_state(s, items, &mut h);
    h.finish()
}

#[allow(clippy::too_many_arguments)]
fn render_turn_block(
    s: &AppState,
    feed: Feed<'_>,
    turn: &[TimelineItem],
    slice_gen: Option<u64>,
    turn_start: usize,
    is_active: bool,
    scroll_root_key: &str,
    global_interactive: u64,
    k: &Kit,
) -> El {
    let (turn_item, body_slice) = turn.split_first().expect("turn starts with a prompt");
    let turn_id = turn_item.id();
    let prompt = || {
        let row = render_timeline_item(s, feed, turn_item, k);
        if feed.main {
            observed_user_prompt(s, turn_id, scroll_root_key, row)
        } else {
            row
        }
    };
    let dark = is_dark(k);
    // A match inside a folded work group or folded background update isn't rendered until opened,
    // so its turn carries the outline.
    let has_folded_match = s.thread_find_open
        && s.thread_find_active_item.as_deref().is_some_and(|id| {
            body_slice
                .iter()
                .any(|it| it.is_work_item() && it.id() == id)
                || (s.persisted.fold_background_updates && {
                    let mask = select_folded_background_update_mask(body_slice);
                    body_slice
                        .iter()
                        .zip(mask)
                        .any(|(it, folded)| folded && it.id() == id)
                })
        });
    let apply_find_highlight = |el_block: El| -> El {
        if has_folded_match {
            el_block
                .px(8.0)
                .py(6.0)
                .radius(10.0)
                .border(1.0, k.c.warning.fg.alpha(0.28))
        } else {
            el_block
        }
    };
    let block = || col().w_full().gap(message_gap(s)).child(prompt());
    let key = if feed.restricted && scroll_root_key == "master-peek-scroll" {
        format!("peek-turn/{turn_id}")
    } else {
        format!("turn/{turn_id}")
    };
    if is_active {
        let active = append_active_timeline_slice(block().key(key), s, feed, body_slice, k);
        return apply_find_highlight(active);
    }
    let version = (
        dark,
        has_folded_match,
        scroll_root_key,
        feed.main,
        feed.restricted,
        feed.env_id,
        feed.width.round() as u32,
        feed.thread_id(),
        hash_turn_items_with_global(
            s,
            feed.thread_id().unwrap_or(""),
            turn,
            slice_gen,
            turn_start,
            global_interactive,
        ),
    );
    memo(key, version, || {
        apply_find_highlight(append_completed_timeline_slice(
            block(),
            s,
            feed,
            body_slice,
            k,
        ))
    })
}

/// Space beside the messages where the Thread Details card has a lane of its own.
const STAGE_GUTTER: f32 = 36.0;
/// Space beside the messages otherwise: what the composer has, so that in a stage too narrow for
/// the whole column (beside a docked panel) both are equally wide.
const CHAT_GUTTER: f32 = 20.0;

/// Right inset that keeps the chat column clear of the Thread Details card, or `None` when the
/// stage is too narrow to show both. Same rule as the web app's `threadDetailsCardLayout.ts`.
pub(crate) fn thread_card_lane(stage_w: f32) -> Option<f32> {
    thread_card_lane_with_min_chat(stage_w, 640.0)
}

/// Right inset for the Thread Details card inside a stacked HQ Slide-Over Sheet, keeping the
/// details card cleanly side-by-side by default across standard desktop widths (`sheet_w >= 810`).
pub(crate) fn sheet_thread_card_lane(sheet_w: f32) -> Option<f32> {
    thread_card_lane_with_min_chat(sheet_w, 460.0)
}

fn thread_card_lane_with_min_chat(stage_w: f32, min_chat: f32) -> Option<f32> {
    const CARD_LANE: f32 = 284.0 + 14.0 + 16.0;
    if stage_w - CARD_LANE - STAGE_GUTTER < min_chat {
        return None;
    }
    let centered = STAGE_GUTTER + crate::ui::custom::chat_column_w() + 2.0 * CARD_LANE - stage_w;
    Some(centered.clamp(STAGE_GUTTER, CARD_LANE))
}

fn connect_welcome(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let frame = col()
        .key("connect-welcome")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(24.0)
        .center();
    if let ConnectionState::Connecting(target) = &s.connection {
        let label = if target.starts_with("Starting local") {
            "Starting the local server…"
        } else {
            "Connecting to T3 Code…"
        };
        return frame.child(
            row()
                .key("connection-progress")
                .gap(8.0)
                .center_y()
                .child(loading_spinner(15.0, c.text_muted))
                .child(
                    text(label)
                        .font(k.ty.body_medium)
                        .color(c.text_base),
                ),
        );
    }

    let option = |key: &'static str, glyph, title: &'static str, detail: &'static str| {
        let card = row()
            .key(key)
            .role("button")
            .label(format!("{title}. {detail}"))
            .focusable(true)
            .focus_ring(2.0, 2.0, c.border_focus)
            .w_full()
            .px(15.0)
            .py(13.0)
            .gap(13.0)
            .radius(k.radius.lg)
            .center_y()
            .fill(c.layer_01)
            .hover_fill(c.layer_02)
            .border(1.0, c.border_weak)
            .cursor(Cursor::Pointer)
            .child(
                row()
                    .size(34.0, 34.0)
                    .center()
                    .radius(k.radius.md)
                    .fill(crate::ui::theme::selection_fill(k))
                    .child(icon(glyph, 19.0).color(c.icon_accent)),
            )
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(3.0)
                    .child(text(title).font(k.ty.ui_medium).color(c.text_strong))
                    .child(text(detail).font(k.ty.ui).color(c.text_muted).wrap()),
            )
            .child(icon(&ICON_CHEVRON_RIGHT, 14.0).color(c.icon_muted));
        elevate_raised(card, k)
    };
    let discovered = s.local_server_running || !s.discovered_local_servers.is_empty();
    let (local_title, local_detail) = if discovered {
        (
            "Use a local server",
            "Choose a server already running on this computer.",
        )
    } else {
        (
            "Start a local server",
            "Run a private T3 Code server on this computer.",
        )
    };
    frame.child(
        col()
            .w_full()
            .max_w(456.0)
            .gap(10.0)
            .child(
                elevate_raised(
                    row()
                        .size(44.0, 44.0)
                        .center()
                        .radius(k.radius.lg)
                        .fill(c.layer_01)
                        .border(1.0, c.border_weak),
                    k,
                )
                .child(icon(&crate::ui::theme::ICON_SERVER, 22.0).color(c.icon_muted)),
            )
            .child(
                text("Connect to T3 Code")
                    .pt(6.0)
                    .font(rune::TextStyle::new(24.0, 600.0).lh(32.0))
                    .color(c.text_strong),
            )
            .child(
                text("Choose where your agents will run.")
                    .font(k.ty.body)
                    .color(c.text_muted)
                    .pb(10.0),
            )
            .child(
                option(
                    "welcome-t3-connect",
                    &crate::ui::theme::ICON_SERVER,
                    "T3 Connect",
                    "Sign in to choose one of your linked machines.",
                )
                .on_press(|s: &mut AppState| {
                    s.connect_tab = crate::app::ConnectModalTab::T3Connect;
                    s.open_modal(ActiveModal::Connect);
                }),
            )
            .child(
                option("welcome-local", &ICON_MONITOR, local_title, local_detail).on_press(
                    move |s: &mut AppState| {
                        if discovered {
                            s.connect_tab = crate::app::ConnectModalTab::Direct;
                            s.open_modal(ActiveModal::Connect);
                        } else {
                            s.start_local_server();
                        }
                    },
                ),
            )
            .child(
                option(
                    "welcome-pair",
                    &ICON_TERMINAL,
                    "Connect directly",
                    "Paste a pairing link or enter a server address.",
                )
                .on_press(|s: &mut AppState| {
                    s.connect_tab = crate::app::ConnectModalTab::Direct;
                    s.server_url.set_selection(0, s.server_url.text.len());
                    s.open_modal(ActiveModal::Connect);
                }),
            ),
    )
}

fn empty_workspace(s: &AppState, k: &Kit) -> El {
    let writable = s.can("orchestration:operate");
    let (title, detail) = if writable {
        (
            "Add your first project",
            "Choose a folder on the connected server to start a thread.",
        )
    } else {
        (
            "No projects yet",
            "This session is read-only. Projects will appear here when someone adds one.",
        )
    };
    let mut body = col()
        .key("empty-workspace")
        .grow(1.0)
        .w_full()
        .min_h(0.0)
        .px(24.0)
        .gap(10.0)
        .center()
        .child(
            row()
                .size(44.0, 44.0)
                .center()
                .radius(k.radius.lg)
                .fill(crate::ui::theme::selection_fill(k))
                .child(icon(&crate::ui::theme::ICON_FOLDER, 23.0).color(k.c.icon_accent)),
        )
        .child(
            text(title)
                .font(rune::TextStyle::new(22.0, 600.0).lh(30.0))
                .color(k.c.text_strong),
        )
        .child(
            text(detail)
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap()
                .pb(8.0),
        );
    if writable {
        body = body.child(
            Button::new("Add project…")
                .variant(ButtonVariant::Contrast)
                .on_press(|s: &mut AppState| s.open_modal(ActiveModal::AddProject))
                .build(k)
                .key("empty-add-project"),
        );
        if s.scratch_workspace_root.is_some() {
            body = body.child(
                Button::new("Start without a project")
                    .variant(ButtonVariant::Ghost)
                    .on_press(|s: &mut AppState| s.start_new_draft_thread_for_project(None, true))
                    .build(k)
                    .key("empty-scratch-thread"),
            );
        }
    }
    body
}

pub fn chat_workspace(s: &AppState, stage_w: f32, has_selection_anchor: bool, k: &Kit) -> El {
    if s.needs_connection() {
        return connect_welcome(s, k);
    }
    if s.threads.is_empty() && s.active_thread().is_none() && !s.has_active_project() {
        return empty_workspace(s, k);
    }
    let card_lane = (s.thread_card_fits.get()
        && s.thread_card_shown()
        && s.active_thread().is_some())
    .then(|| {
        if s.is_master_focused_thread_chat_sheet_open() {
            sheet_thread_card_lane(stage_w)
        } else {
            thread_card_lane(stage_w)
        }
    })
    .flatten();
    let (gutter, lane) =
        card_lane.map_or((CHAT_GUTTER, CHAT_GUTTER), |lane| (STAGE_GUTTER, lane));
    if s.is_active_thread_draft_hero() && s.can_draft_composer() {
        return attach_composer_file_drop(
            row()
                .key("chat-workspace")
                .w_full()
                .grow(1.0)
                .min_h(0.0),
        )
        .child(render_new_thread_hero_canvas(s, stage_w, k))
        .children(composer_popover(s, stage_w, k));
    }
    let c = &k.c;
    let dark = is_dark(k);
    let items_tracked = s.selected_thread.as_deref().and_then(|id| s.timelines.get(id));
    let items: &[TimelineItem] = items_tracked.map_or(&[], |v| v.as_slice());
    let items_struct_rev = items_tracked.map(|v| {
        if v.last()
            .is_some_and(|it| !matches!(it, TimelineItem::UserMessage { .. }))
        {
            (v.slice_rev(v.len().saturating_sub(1)), v.len())
        } else {
            (v.rev(), v.len())
        }
    });
    let thread_id_for_turns = s.selected_thread.as_deref().unwrap_or_default();
    let user_positions = cached_turn_starts(thread_id_for_turns, items, items_struct_rev);
    let chat_k = chat_kit(s, k);
    let feed_w = (stage_w - gutter - lane)
        .min(crate::ui::custom::chat_column_w())
        .max(200.0)
        .floor();
    // Also virtualize a bounded tail starting mid-turn, so prepending earlier
    // history never changes containers or loses the viewport's anchor.
    let feed = if !items.is_empty() {
        let turns_list = virtual_turns(
            s, items, items_struct_rev, &user_positions, None, s.active_timeline_scroll_key(), feed_w, false, Rc::clone(&chat_k),
        );
        let mut wrap = col()
            .key("timeline-content")
            .w_full()
            .max_w(crate::ui::custom::chat_column_w())
            .gap(message_gap(s))
            .child(turns_list);
        if let Some(wt_card) = render_worktree_setup_card(s, k) {
            wrap = wrap.child(wt_card);
        }
        wrap
    } else {
        let mut feed_hasher = std::collections::hash_map::DefaultHasher::new();
        (dark, s.persisted.compact_chat).hash(&mut feed_hasher);
        s.selected_thread.hash(&mut feed_hasher);
        s.active_thread().is_some().hash(&mut feed_hasher);
        s.threads.is_empty().hash(&mut feed_hasher);
        if let Some(wt) = s.active_worktree_setup() {
            wt.sequence.hash(&mut feed_hasher);
            wt.phase.hash(&mut feed_hasher);
            wt.stages.len().hash(&mut feed_hasher);
            wt.error.hash(&mut feed_hasher);
            s.can("orchestration:operate").hash(&mut feed_hasher);
        }
        s.can("orchestration:operate").hash(&mut feed_hasher);
        if let Some(tid) = s.selected_thread.as_deref() {
            s.loading_threads.contains(tid).hash(&mut feed_hasher);
            s.timelines.contains_key(tid).hash(&mut feed_hasher);
            s.is_thread_effectively_busy(tid).hash(&mut feed_hasher);
        }
        if let Some(thread) = s.active_thread() {
            thread.item_count.hash(&mut feed_hasher);
            thread.is_subagent().hash(&mut feed_hasher);
        }
        match &s.connection {
            ConnectionState::Disconnected => 0u8.hash(&mut feed_hasher),
            ConnectionState::Connecting(msg) => {
                1u8.hash(&mut feed_hasher);
                msg.hash(&mut feed_hasher);
            }
            ConnectionState::Offline { label, .. } => {
                3u8.hash(&mut feed_hasher);
                label.hash(&mut feed_hasher);
            }
            ConnectionState::Connected { ws_live, .. } => {
                2u8.hash(&mut feed_hasher);
                ws_live.hash(&mut feed_hasher);
            }
        }
        let feed_version = feed_hasher.finish();

        memo("timeline-content", feed_version, || {
            let k = &*chat_k;
            let mut feed = col()
                .w_full()
                .max_w(crate::ui::custom::chat_column_w())
                .gap(message_gap(s));
            let has_thread = s.active_thread().is_some();
            let empty = if let ConnectionState::Connecting(msg) = &s.connection {
                centered_status(
                    Some(loading_spinner(15.0, c.text_muted)),
                    "Connecting…",
                    Some(msg.as_str()),
                    None,
                    k,
                )
            } else if let ConnectionState::Offline { label, .. } = &s.connection {
                let host = if label.trim().is_empty() {
                    "your server"
                } else {
                    label.as_str()
                };
                centered_status(
                    Some(loading_spinner(15.0, c.warning.fg)),
                    format!("Offline — reconnecting to {host}…"),
                    Some("Previously viewed threads stay cached in the sidebar. Live sync will resume automatically once network returns."),
                    Some(
                        Button::new("Reconnect now")
                            .variant(ButtonVariant::Outline)
                            .on_press(|s: &mut AppState| s.reconnect_now())
                            .build(k)
                            .key("empty-offline-retry-btn"),
                    ),
                    k,
                )
            } else if !s.connection.is_live() && s.threads.is_empty() {
                centered_status(
                    None,
                    "Not connected to a server",
                    Some("Sign in with T3 Connect, attach a running local `t3 serve`, or paste a `t3 pair` URL to view your threads."),
                    Some(
                        Button::new("Connect to Server (⇧⌘,)")
                            .variant(ButtonVariant::Contrast)
                            .on_press(|s: &mut AppState| s.open_modal(ActiveModal::Connect))
                            .build(k)
                            .key("empty-connect-btn"),
                    ),
                    k,
                )
            } else if let Some(selected_tid) = s.selected_thread.as_deref()
                && (s.loading_threads.contains(selected_tid)
                    || (s.connection.is_live()
                        && s.active_thread().is_some_and(|t| t.item_count > 0)
                        && !s.timelines.contains_key(selected_tid)))
            {
                let is_loading = s.loading_threads.contains(selected_tid);
                let retry_tid = selected_tid.to_owned();
                centered_status(
                    is_loading.then(|| loading_spinner(15.0, c.text_muted)),
                    if is_loading {
                        "Loading conversation…"
                    } else {
                        "Conversation didn't load"
                    },
                    Some(if is_loading {
                        "Syncing messages from the connected host."
                    } else {
                        "The connection may have blipped while fetching this thread."
                    }),
                    (!is_loading).then(|| {
                        small_button(
                            "empty-retry-thread",
                            "Retry loading",
                            ButtonVariant::Outline,
                        )
                        .on_press(move |s: &mut AppState| {
                            s.retry_load_thread(&retry_tid, false);
                        })
                        .build(k)
                    }),
                    k,
                )
            } else if let Some(selected_tid) = s.selected_thread.as_deref()
                && s.is_thread_effectively_busy(selected_tid)
            {
                centered_status(
                    Some(loading_spinner(14.5, c.bg_accent)),
                    "Subagent is running…",
                    Some("Waiting for the first steps from the agent."),
                    None,
                    k,
                )
            } else {
                let body = match (has_thread, s.can("orchestration:operate")) {
                    (true, true) => "Send a message below to start the conversation.",
                    (true, false) => "Messages will appear here as the conversation starts.",
                    (false, true) => "Choose a thread from the sidebar or start a new one.",
                    (false, false) => "Choose a thread from the sidebar to read its messages.",
                };
                centered_status(
                    None,
                    if has_thread {
                        "No messages yet"
                    } else {
                        "No thread selected"
                    },
                    Some(body),
                    (!has_thread && s.can("orchestration:operate")).then(|| {
                        Button::new("New thread")
                            .variant(ButtonVariant::Outline)
                            .on_press(|s: &mut AppState| s.start_new_draft_thread())
                            .build(k)
                            .key("empty-new-thread")
                    }),
                    k,
                )
            };
            feed = feed.child(empty.py(64.0).gap(10.0));
            if let Some(wt_card) = render_worktree_setup_card(s, k) {
                feed = feed.child(wt_card);
            }
            feed
        })
    };

    // Per-thread scroll viewport key ensures each thread has fresh edge-trigger observers
    // (`on_scroll_tail_gap_if`, `on_at_bottom_if`, `on_near_top_if`) and never inherits
    // stale scroll offsets from another thread, while `on_scroll_offset` persists exact
    // per-thread scroll positions with zero view rebuild overhead.
    let scroll_key = s.active_timeline_scroll_key();
    let area_key = match s.selected_thread.as_deref() {
        Some(tid) if !tid.is_empty() => format!("timeline-area/{tid}"),
        _ => "timeline-area".to_owned(),
    };
    let active_tid_for_scroll = s.selected_thread.clone().unwrap_or_default();
    let saved_map = std::rc::Rc::clone(&s.thread_scroll_positions);
    let guard_ref = std::rc::Rc::clone(&s.scroll_restore_guard);
    let scroll_rev_ref = std::rc::Rc::clone(&s.scroll_offset_rev);
    let scroll_viewport = col()
        .key(scroll_key.clone())
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .pl(gutter)
        .pr(lane)
        // The find bar floats over the top of the timeline, so leave it room there.
        .pt(if s.thread_find_open { 20.0 + 36.0 } else { 20.0 })
        .pb(28.0)
        .items_center()
        .scroll(ScrollSpec { stick_bottom: true })
        .scroll_anchor()
        .on_scroll_offset(move |pos: ScrollPos| {
            if active_tid_for_scroll.is_empty() || pos.max[1] <= 1.0 {
                return;
            }
            if guard_ref.borrow().as_deref() == Some(active_tid_for_scroll.as_str()) {
                return;
            }
            let tail_gap = (pos.max[1] - pos.offset[1]).max(0.0);
            let content_h = (pos.max[1] + pos.viewport[1] - 48.0).max(0.0);
            let at_bottom = tail_gap <= 24.0;
            let mut map = saved_map.borrow_mut();
            let entry = map
                .entry(active_tid_for_scroll.clone())
                .or_insert_with(|| SavedThreadScroll {
                    offset_y: 0.0,
                    max_y: 0.0,
                    content_h: 0.0,
                    at_bottom: true,
                    anchors: Vec::new(),
                });
            entry.offset_y = pos.offset[1];
            entry.max_y = pos.max[1];
            entry.content_h = content_h;
            entry.at_bottom = at_bottom;
            if at_bottom {
                entry.anchors.clear();
            }
            scroll_rev_ref.set(scroll_rev_ref.get().wrapping_add(1));
        })
        .on_at_bottom_if(|s: &mut AppState, at_bottom: bool| {
            s.set_timeline_at_bottom(at_bottom);
            s.maybe_auto_load_earlier_messages()
        })
        .on_scroll_tail_gap_if(120.0, |s: &mut AppState, far: bool| {
            let changed = s.timeline_away_from_bottom != far;
            s.timeline_away_from_bottom = far;
            if far {
                s.pending_scroll_to_bottom_instant = false;
                if s.pending_restore_scroll.is_none() {
                    *s.scroll_restore_guard.borrow_mut() = None;
                }
            }
            changed
        })
        .on_near_top_if(600.0, |s: &mut AppState, near: bool| {
            s.timeline_near_top = near;
            s.maybe_auto_load_earlier_messages()
        })
        .child(feed);

    let scroll_with_bar = scroll_pane(&area_key, &scroll_key, scroll_viewport, k);

    let mut timeline_stage = col()
        .key("timeline-stage")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(scroll_with_bar);

    if let Some(sticky_prompt) =
        render_sticky_prompt_bar(s, items, &user_positions, (gutter, lane), stage_w, k)
    {
        timeline_stage = timeline_stage.child(sticky_prompt);
    }

    if let Some(minimap) = render_timeline_minimap(s, items, k) {
        // Its ticks were placed for the wider gutter. In the narrow one they
        // move over, to stay in the middle between the edge and the words.
        let missing =
            (STAGE_GUTTER - (stage_w - feed_w) * 0.5).clamp(0.0, STAGE_GUTTER - CHAT_GUTTER);
        timeline_stage = timeline_stage.child(if missing > 0.0 && lane == gutter {
            el().pin(Some(-missing * 0.5), Some(0.0), None, Some(0.0))
                .wheel_passes_below()
                .child(minimap)
        } else {
            minimap
        });
    }

    let away_from_end = s.timeline_away_from_bottom && !items.is_empty();
    if away_from_end {
        let thread_busy = s
            .active_thread()
            .is_some_and(ThreadShell::is_busy);
        let sk_jump = scroll_key.clone();
        let mut jump_btn = row()
            .key("scroll-to-bottom-btn")
            .role("button")
            .label("Scroll to end")
            .px(12.0)
            .h(JUMP_PILL_H)
            .gap(6.0)
            .center_y()
            .radius(999.0)
            .fill(c.surface_float)
            .border(1.0, c.border_weak)
            .drop_shadow(0.0, 4.0, 14.0, Color::BLACK.alpha(if dark { 0.4 } else { 0.12 }))
            .cursor(Cursor::Pointer)
            .hover_fill(c.layer_02)
            .wheel_passes_below()
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.timeline_away_from_bottom = false;
                s.timeline_at_bottom = true;
                s.minimap_active_turn_id = None;
                *s.scroll_restore_guard.borrow_mut() = None;
                tx.scroll_to_bottom(&sk_jump);
                if s.can("orchestration:operate") {
                    s.composer.focused = true;
                    tx.focus("composer-input", false);
                }
            })
            .child(icon(&ICON_CHEVRON_DOWN, 13.0).color(c.text_muted))
            .child(
                text("Scroll to end")
                    .font(k.ty.small_medium)
                    .color(c.text_base),
            );
        if thread_busy {
            jump_btn = jump_btn.child(
                text("· Working")
                    .font(k.ty.small)
                    .color(c.text_muted),
            );
        }
        timeline_stage = timeline_stage.child(
            row()
                .key("scroll-to-bottom-wrap")
                .pin(Some(0.0), None, Some(lane - gutter), Some(JUMP_PILL_BOTTOM))
                .justify_center()
                .child(jump_btn),
        );
    }

    let details_card = render_thread_workspace_card(s, k);
    let details_open = details_card.is_some();
    if let Some(card) = details_card {
        if !s.thread_card_fits.get() {
            timeline_stage = timeline_stage.child(
                el().key("thread-card-popover-backdrop")
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .wheel_passes_below()
                    .on_press(|s: &mut AppState| s.close_thread_card_popover()),
            );
        }
        timeline_stage = timeline_stage.child(
            col()
                .key("thread-workspace-card-popover")
                .pin(None, Some(10.0), Some(14.0), None)
                .max_h_frac(0.96)
                .w(284.0)
                .child(card),
        );
    }

    if s.thread_find_open {
        timeline_stage = timeline_stage.child(render_thread_find_bar(s, details_open, stage_w, k));
    }

    if let Some(tid) = s.selected_thread.as_deref() {
        // Over the messages like the pill it stands on, not over the lane beside them.
        let bottom = if away_from_end {
            JUMP_PILL_BOTTOM + JUMP_PILL_H + 8.0
        } else {
            JUMP_PILL_BOTTOM
        };
        timeline_stage = timeline_stage.children(fallback_selection_quote_toolbar(
            s,
            tid,
            has_selection_anchor,
            true,
            lane - gutter,
            bottom,
            k,
        ));
    }


    // The composer pads itself by the chat's gutter. Beside the details card the messages have more.
    let extra = if lane > gutter { STAGE_GUTTER - CHAT_GUTTER } else { 0.0 };
    let composer_w = stage_w - (lane - gutter) - 2.0 * extra;
    let chat_column = col()
        .key("chat-main-column")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .child(timeline_stage)
        .child(
            row()
                .w_full()
                .pl(extra)
                .pr(lane - gutter + extra)
                .child(composer(s, composer_w, k)),
        );

    attach_composer_file_drop(
        row()
            .key("chat-workspace")
            .w_full()
            .grow(1.0)
            .min_h(0.0),
    )
    .child(chat_column)
    .children(composer_popover(s, composer_w, k))
}

fn load_earlier_row(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let Some(hist) = s.active_thread_history() else {
        return el().no_scroll_anchor();
    };
    let label = if hist.loading {
        "Loading earlier turns…".to_owned()
    } else if let Some(err) = hist.error.as_deref() {
        format!("Retry earlier turns: {}", err.trim())
    } else {
        "Load earlier turns".to_owned()
    };
    let btn_color = if hist.error.is_some() {
        c.danger.fg
    } else if hist.loading {
        c.text_faint
    } else {
        c.text_muted
    };
    let mut pill = row()
        .key("load-earlier-btn")
        .role("button")
        .label(label.clone())
        .shrink()
        .min_w(0.0)
        .max_w(420.0)
        .px(10.0)
        .h(24.0)
        .gap(6.0)
        .center_y()
        .radius(999.0)
        .fill(if hist.error.is_some() {
            c.danger.bg.alpha(0.35)
        } else {
            Color::TRANSPARENT
        })
        .cursor(if hist.loading {
            Cursor::Default
        } else {
            Cursor::Pointer
        })
        .hover_fill(if hist.loading {
            Color::TRANSPARENT
        } else {
            c.layer_02
        })
        .on_press(|s: &mut AppState| s.load_earlier_messages())
        .child(if hist.loading {
            loading_spinner(12.0, btn_color)
        } else {
            icon(&ICON_CHEVRON_UP, 12.0).color(btn_color)
        })
        .child(
            text(label.lines().next().unwrap_or_default().to_owned())
                .shrink()
                .font(k.ty.small)
                .color(btn_color)
                .truncate()
                .help_when_truncated(label.clone()),
        );
    if hist.error.is_some() {
        pill = pill.border(1.0, c.danger.fg.alpha(0.45));
    }
    row()
        .no_scroll_anchor()
        .w_full()
        .h(32.0)
        .gap(12.0)
        .center_y()
        .child(el().grow(1.0).min_w(16.0).h(1.0).fill(c.border_weak))
        .child(pill)
        .child(el().grow(1.0).min_w(16.0).h(1.0).fill(c.border_weak))
}

fn turn_starts(items: &[TimelineItem]) -> Vec<usize> {
    items
        .iter()
        .enumerate()
        .filter_map(|(i, it)| matches!(it, TimelineItem::UserMessage { .. }).then_some(i))
        .collect()
}

fn cached_turn_starts(
    thread_id: &str,
    items: &[TimelineItem],
    items_struct_rev: Option<(u64, usize)>,
) -> Rc<Vec<usize>> {
    let Some((rev, len)) = items_struct_rev else {
        return Rc::new(turn_starts(items));
    };
    type Entry = ((u64, u64, usize), Rc<Vec<usize>>);
    thread_local! {
        static CACHE: std::cell::RefCell<Vec<Entry>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    let key = (fnv1a_str(thread_id), rev, len);
    CACHE.with_borrow_mut(|entries| {
        if let Some((_, cached)) = entries.iter().find(|(k, _)| *k == key) {
            return Rc::clone(cached);
        }
        let built = Rc::new(turn_starts(items));
        if entries.len() >= 8 {
            entries.remove(0);
        }
        entries.push((key, Rc::clone(&built)));
        built
    })
}

fn cached_virtual_turn_rows(
    thread_id: &str,
    items: &[TimelineItem],
    items_struct_rev: Option<(u64, usize)>,
    user_positions: &[usize],
    show_load_earlier: bool,
    compact_chat: bool,
) -> (Rc<Vec<TimelineVirtualRow>>, u64) {
    let build = || {
        let mut vrows: Vec<TimelineVirtualRow> = Vec::with_capacity(user_positions.len() + 2);
        if show_load_earlier {
            vrows.push(TimelineVirtualRow::LoadEarlier);
        }
        let orphan_end = user_positions.first().copied().unwrap_or(items.len());
        if orphan_end > 0 {
            vrows.push(TimelineVirtualRow::OrphanLead(orphan_end));
        }
        for (pos_idx, &turn_start) in user_positions.iter().enumerate() {
            let turn_end = user_positions
                .get(pos_idx + 1)
                .copied()
                .unwrap_or(items.len());
            vrows.push(TimelineVirtualRow::Turn {
                start: turn_start,
                end: turn_end,
                id: items[turn_start].id().to_owned(),
                is_last: pos_idx + 1 == user_positions.len(),
            });
        }
        let mut key_ver_h = crate::ui::theme::FastHasher::new();
        compact_chat.hash(&mut key_ver_h);
        thread_id.hash(&mut key_ver_h);
        for vr in &vrows {
            match vr {
                TimelineVirtualRow::LoadEarlier => 0u8.hash(&mut key_ver_h),
                TimelineVirtualRow::OrphanLead(_) => 1u8.hash(&mut key_ver_h),
                TimelineVirtualRow::Turn { id, .. } => {
                    2u8.hash(&mut key_ver_h);
                    id.hash(&mut key_ver_h);
                }
            }
        }
        (Rc::new(vrows), key_ver_h.finish())
    };
    let Some((rev, len)) = items_struct_rev else {
        return build();
    };
    type Entry = ((u64, u64, usize, bool, bool), Rc<Vec<TimelineVirtualRow>>, u64);
    thread_local! {
        static CACHE: std::cell::RefCell<Vec<Entry>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    let key = (fnv1a_str(thread_id), rev, len, show_load_earlier, compact_chat);
    CACHE.with_borrow_mut(|entries| {
        if let Some((_, rows, ver)) = entries.iter().find(|(k, _, _)| *k == key) {
            return (Rc::clone(rows), *ver);
        }
        let (rows, ver) = build();
        if entries.len() >= 8 {
            entries.remove(0);
        }
        entries.push((key, Rc::clone(&rows), ver));
        (rows, ver)
    })
}

pub(super) fn popout_turns(
    s: &AppState,
    thread_id: &str,
    items: &[TimelineItem],
    scroll_key: &str,
    feed_w: f32,
    k: &Kit,
) -> El {
    let items_struct_rev = s.timelines.get(thread_id).map(|v| {
        if v.last()
            .is_some_and(|it| !matches!(it, TimelineItem::UserMessage { .. }))
        {
            (v.slice_rev(v.len().saturating_sub(1)), v.len())
        } else {
            (v.rev(), v.len())
        }
    });
    let positions = cached_turn_starts(thread_id, items, items_struct_rev);
    virtual_turns(
        s,
        items,
        items_struct_rev,
        &positions,
        Some(thread_id),
        scroll_key.to_owned(),
        feed_w,
        false,
        chat_kit(s, k),
    )
}

/// Shared global interactive timeline hash computed once per Master stream frame.
pub(crate) fn timeline_global_interactive_hash(s: &AppState) -> u64 {
    let mut global_ih = crate::ui::theme::FastHasher::new();
    hash_timeline_global_interactive_state(s, &mut global_ih);
    global_ih.finish()
}

/// Renders one Master conversation turn slice inside the Master Control Center virtualized stream,
/// reusing `r3`'s rich turn block renderer (markdown, tool calls, citations, HTML renders, links).
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_master_turn_slice(
    s: &AppState,
    env_id: &str,
    thread_id: &str,
    slice: &[TimelineItem],
    start_idx: usize,
    is_active_turn: bool,
    scroll_root_key: &str,
    feed_w: f32,
    global_interactive: u64,
    k: &Kit,
) -> El {
    let is_focused = crate::app::master_feed::norm_env_id(&s.environment.environment_id)
        == crate::app::master_feed::norm_env_id(env_id);
    let feed = Feed {
        thread: s.thread_in_env(env_id, thread_id),
        env_id: Some(env_id),
        main: false,
        width: feed_w,
        // HQ's own Master thread renders secret inputs inline when its home server is focused;
        // when HQ lives on a remote non-focused server, route via "Open thread" onto that server.
        restricted: !is_focused,
    };
    let slice_rev = if is_focused {
        s.timelines
            .get(thread_id)
            .map(|v| v.slice_rev((start_idx + slice.len()).min(v.len())))
    } else {
        None
    };
    let ck = chat_kit(s, k);
    render_turn_block(
        s,
        feed,
        slice,
        slice_rev,
        start_idx,
        is_active_turn,
        scroll_root_key,
        global_interactive,
        &ck,
    )
}

/// Each window reads its own live slice when Rune materializes a row. Only the main
/// timeline owns history pagination, the sticky prompt and minimap visibility.
#[allow(clippy::too_many_arguments)]
fn virtual_turns(
    s: &AppState,
    items: &[TimelineItem],
    items_struct_rev: Option<(u64, usize)>,
    user_positions: &[usize],
    popout: Option<&str>,
    scroll_root_key: String,
    feed_w: f32,
    restricted: bool,
    chat_k: Rc<Kit>,
) -> El {
    let thread_id = popout.or(s.selected_thread.as_deref()).unwrap_or_default();
    let tail = user_positions.last().map_or(0, |i| i + 1);
    let has_active_turn =
        turn_has_active_work(&items[tail..], s.is_thread_effectively_busy(thread_id));
    let show_load_earlier = popout.is_none()
        && s.active_thread_history()
            .is_some_and(|h| (h.has_more || h.loading || h.error.is_some()) && !items.is_empty());
    let (rows_rc, key_ver) = cached_virtual_turn_rows(
        thread_id,
        items,
        items_struct_rev,
        user_positions,
        show_load_earlier,
        s.persisted.compact_chat,
    );
    let mut global_ih = crate::ui::theme::FastHasher::new();
    hash_timeline_global_interactive_state(s, &mut global_ih);
    let global_interactive = global_ih.finish();
    let row_height = if popout.is_some() {
        260.0
    } else {
        s.active_timeline_row_height_hint
    };
    let row_count = rows_rc.len();
    let rows_key = Rc::clone(&rows_rc);
    let rows_est = Rc::clone(&rows_rc);
    let rows_build = Rc::clone(&rows_rc);
    let rows_vis = Rc::clone(&rows_rc);
    let k_cloned = chat_k;
    let list_key = if popout.is_some() {
        "popout-turns/"
    } else {
        "timeline-turns/"
    };
    let popout_for_est = popout.map(str::to_owned);
    let popout = popout.map(str::to_owned);
    let est_version = (
        key_ver,
        feed_w.round() as u32,
        s.persisted.compact_chat,
        s.expanded_work_groups.len(),
        has_active_turn,
    );

    // Keep `load-earlier-wrap` (with `.no_scroll_anchor()`) inside `timeline-turns/{tid}`
    // so Rune's virtual-list prepend anchoring holds the first real `turn/{id}` in place
    // even when the user is scrolled all the way to `offset_y == 0.0`.
    // `.instant_changes()` lands non-streaming row height updates on frame 0 so `GrowTrack`
    // never clips an expanding turn above the viewport while `scroll_anchor` shifts the offset.
    let turns_list = col()
        .key(format!("{list_key}{thread_id}"))
        .w_full()
        .gap(message_gap(s))
        .growth(GrowthSpec::default())
        .instant_changes()
        .virtual_rows_version(key_ver);
    let turns_list = if popout.is_some() {
        turns_list
    } else {
        turns_list
            // The end of the turn before one the minimap jumped to doesn't count as on screen.
            .visible_rows_inset(crate::app::MINIMAP_JUMP_TOP - message_gap(s) * 0.5, 0.0)
            .on_visible_rows_detail(move |st: &mut AppState, rows| {
                let range = rows.overlapping;
                let start = range.start.min(rows_vis.len());
                let end = range.end.min(rows_vis.len());
                let ids: Vec<String> = rows_vis[start..end]
                    .iter()
                    .filter_map(|vr| match vr {
                        TimelineVirtualRow::Turn { id, .. } => Some(id.clone()),
                        _ => None,
                    })
                    .collect();
                st.set_minimap_visible_turn_range(&ids)
            })
    };
    turns_list
        .virtual_rows(
            row_count,
            row_height,
            move |_st: &AppState, i| rows_key[i].key(),
            move |st: &AppState, i| {
                let entry = &rows_build[i];
                let (live_tracked, feed) = match popout.as_deref() {
                    Some(id) => (
                        st.timelines.get(id),
                        Feed {
                            thread: st.thread_by_id(id),
                            env_id: None,
                            main: false,
                            width: feed_w,
                            restricted,
                        },
                    ),
                    None => (
                        st.selected_thread
                            .as_deref()
                            .and_then(|id| st.timelines.get(id)),
                        Feed::main(st, feed_w),
                    ),
                };
                let live_items = live_tracked
                    .map(crate::tracked::TrackedVec::as_slice)
                    .unwrap_or_default();
                let built = match entry {
                    TimelineVirtualRow::LoadEarlier => load_earlier_row(st, &k_cloned),
                    TimelineVirtualRow::OrphanLead(end_idx) => {
                        let clamped = (*end_idx).min(live_items.len());
                        let lead = col().w_full().gap(message_gap(st));
                        let slice = &live_items[..clamped];
                        // Without a message on screen yet, the run in progress is up here.
                        if has_active_turn && clamped == live_items.len() {
                            append_active_timeline_slice(lead, st, feed, slice, &k_cloned)
                        } else {
                            append_completed_timeline_slice(lead, st, feed, slice, &k_cloned)
                        }
                    }
                    TimelineVirtualRow::Turn {
                        start,
                        end,
                        id: _,
                        is_last,
                    } => {
                        if *start >= live_items.len() {
                            return el();
                        }
                        let clamped_end = (*end).min(live_items.len());
                        let slice_rev = live_tracked.map(|v| v.slice_rev(clamped_end));
                        render_turn_block(
                            st,
                            feed,
                            &live_items[*start..clamped_end],
                            slice_rev,
                            *start,
                            *is_last && has_active_turn,
                            &scroll_root_key,
                            global_interactive,
                            &k_cloned,
                        )
                    }
                };
                list_row(list_key, &entry.key(), built)
            },
        )
        .virtual_row_estimates_version(est_version)
        .virtual_row_estimates(move |st: &AppState, i| {
            let entry = rows_est.get(i)?;
            let live_items = match popout_for_est.as_deref() {
                Some(id) => st.timelines.get(id),
                None => st
                    .selected_thread
                    .as_deref()
                    .and_then(|id| st.timelines.get(id)),
            }
            .map(crate::tracked::TrackedVec::as_slice)
            .unwrap_or_default();
            let est = match entry {
                TimelineVirtualRow::LoadEarlier => 44.0,
                TimelineVirtualRow::OrphanLead(end_idx) => {
                    let clamped = (*end_idx).min(live_items.len());
                    estimate_timeline_slice_height(
                        st,
                        &live_items[..clamped],
                        feed_w,
                        has_active_turn && clamped == live_items.len(),
                    )
                }
                TimelineVirtualRow::Turn {
                    start,
                    end,
                    is_last,
                    ..
                } => {
                    if *start >= live_items.len() {
                        return Some(row_height);
                    }
                    let clamped_end = (*end).min(live_items.len());
                    estimate_timeline_slice_height(
                        st,
                        &live_items[*start..clamped_end],
                        feed_w,
                        *is_last && has_active_turn,
                    )
                }
            };
            Some(est)
        })
}

/// Fast, allocation-free height estimate (logical points) for a contiguous slice of timeline
/// items at `feed_w`. Used by Rune's `.virtual_row_estimates` for unmeasured off-screen turns and
/// by history-prepend anchoring to tell when leading orphan items push the first turn past overscan.
pub(crate) fn estimate_timeline_slice_height(
    s: &AppState,
    slice: &[TimelineItem],
    feed_w: f32,
    is_active: bool,
) -> f32 {
    if slice.is_empty() {
        return 60.0;
    }
    let compact = s.persisted.compact_chat;
    let line_h = if compact { 19.5 } else { 22.0 };
    let chars_per_line = ((feed_w - 28.0) / 7.8).max(24.0);
    let gap = message_gap(s);

    fn est_text_h(text: &str, cpl: f32, line_h: f32) -> f32 {
        if text.is_empty() {
            return line_h;
        }
        let mut h = 0.0_f32;
        for line in text.split('\n') {
            if line.is_empty() {
                h += line_h * 0.65;
            } else {
                let wraps = (line.len() as f32 / cpl).ceil().max(1.0);
                h += wraps * line_h;
            }
        }
        h.max(line_h)
    }

    let mut total = if is_active { 32.0 } else { 0.0 };
    let mut blocks = 0usize;
    let mut idx = 0usize;
    while idx < slice.len() {
        if slice[idx].is_work_item() {
            let start = idx;
            while idx < slice.len() && slice[idx].is_work_item() {
                idx += 1;
            }
            let first_id = slice[start].id();
            let expanded = is_active
                || s.expanded_work_groups
                    .iter()
                    .any(|g| g.strip_prefix("wg-") == Some(first_id));
            if !expanded {
                total += 30.0;
            } else {
                total += 30.0;
                for it in &slice[start..idx] {
                    total += match it {
                        TimelineItem::FileChange(fc) => {
                            let (lines, more) = s
                                .item_details
                                .diff_preview_shape(&fc.id)
                                .unwrap_or_else(|| {
                                    if fc.diff_str.is_some() || fc.old_str.is_some() || fc.new_str.is_some() {
                                        diff_preview_shape(
                                            fc.old_str.as_deref(),
                                            fc.new_str.as_deref(),
                                            fc.diff_str.as_deref(),
                                        )
                                    } else {
                                        let ch = fc.additions.saturating_add(fc.deletions);
                                        (ch.min(DIFF_PREVIEW_SHOWN_LINES), ch > DIFF_PREVIEW_SHOWN_LINES)
                                    }
                                });
                            if lines > 0 {
                                38.0 + 17.0 + (lines as f32) * 18.5 + if more { 31.0 } else { 0.0 }
                            } else {
                                38.0
                            }
                        }
                        TimelineItem::CommandExecution(cmd) => {
                            if s.expanded_commands.contains(&cmd.id) || cmd.running {
                                180.0
                            } else {
                                32.0
                            }
                        }
                        TimelineItem::Reasoning { id, text, streaming, .. } => {
                            if *streaming || s.expanded_reasoning.contains(id) {
                                28.0 + est_text_h(text, chars_per_line, 18.0).min(360.0)
                            } else {
                                26.0
                            }
                        }
                        TimelineItem::ToolCall {
                            viewed_image_path, ..
                        } => {
                            if viewed_image_path.is_some() {
                                204.0
                            } else {
                                24.0
                            }
                        }
                        _ => 28.0,
                    };
                }
            }
            blocks += 1;
        } else if matches!(slice[idx], TimelineItem::Subagent(_)) {
            let start = idx;
            while idx < slice.len() && matches!(slice[idx], TimelineItem::Subagent(_)) {
                idx += 1;
            }
            total += ((idx - start).min(6) as f32) * 38.0;
            blocks += 1;
        } else {
            let h = match &slice[idx] {
                TimelineItem::UserMessage {
                    text, attachments, ..
                } => {
                    let img_count = attachments.iter().filter(|a| a.is_image()).count();
                    let img_rows = img_count.div_ceil(3) as f32;
                    let other_att = attachments.len() > img_count;
                    24.0 + est_text_h(text, (chars_per_line * 0.82).max(20.0), line_h)
                        + img_rows * 164.0
                        + if other_att { 32.0 } else { 0.0 }
                }
                TimelineItem::AssistantMessage { text, .. } => {
                    24.0 + est_text_h(text, chars_per_line, line_h)
                }
                TimelineItem::HtmlArtifact { height, .. } => height.max(120.0) + 32.0,
                TimelineItem::ProposedPlan { markdown, .. } => {
                    64.0 + est_text_h(markdown, chars_per_line, line_h)
                }
                TimelineItem::TodoList { id, steps, .. } => {
                    if s.expanded_todos.contains(id) {
                        36.0 + (steps.len().min(8) as f32) * 24.0
                    } else {
                        36.0
                    }
                }
                _ => 56.0,
            };
            total += h;
            blocks += 1;
            idx += 1;
        }
    }
    if blocks > 1 {
        total += ((blocks - 1) as f32) * gap;
    }
    total.clamp(44.0, 24_000.0)
}

/// A row of a long thread, of which only those on screen are built.
#[derive(Clone)]
enum TimelineVirtualRow {
    LoadEarlier,
    OrphanLead(usize),
    Turn {
        start: usize,
        end: usize,
        id: String,
        is_last: bool,
    },
}

impl TimelineVirtualRow {
    fn key(&self) -> Cow<'static, str> {
        match self {
            TimelineVirtualRow::LoadEarlier => Cow::Borrowed("load-earlier-wrap"),
            TimelineVirtualRow::OrphanLead(_) => Cow::Borrowed("timeline-orphan-lead"),
            TimelineVirtualRow::Turn { id, .. } => Cow::Owned(format!("turn/{id}")),
        }
    }
}

/// Renders live isolated-worktree provisioning progress (`subscribeWorktreeSetup`):
/// `check-project -> fetch -> checkout -> submodules -> setup-script -> agent` + Cancel button.
pub(super) fn render_worktree_setup_card(s: &AppState, k: &Kit) -> Option<El> {
    let snap = s.active_worktree_setup()?;
    let c = &k.c;
    let is_failed = snap.phase == "failed";
    let title = if is_failed {
        "Worktree setup failed"
    } else {
        "Setting up worktree…"
    };
    let subtitle = snap
        .branch
        .as_deref()
        .or(snap.base_ref.as_deref())
        .unwrap_or("");

    let mut hdr = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(if is_failed {
            icon(&ICON_BRANCH, 13.5).color(c.danger.fg)
        } else {
            loading_spinner(13.5, c.text_accent)
        })
        .child(
            text(title)
                .font(k.ty.ui_medium)
                .color(if is_failed { c.danger.fg } else { c.text_base }),
        );
    if !subtitle.is_empty() {
        hdr = hdr.child(
            text(subtitle.to_owned())
                .font(k.ty.small.mono())
                .color(c.text_muted)
                .truncate()
                .shrink(),
        );
    }
    hdr = hdr.child(el().grow(1.0));
    if !is_failed {
        hdr = hdr.child(
            small_button("worktree-setup-cancel", "Cancel", ButtonVariant::Ghost)
                .on_press(|s: &mut AppState| s.cancel_active_worktree_setup())
                .build(k),
        );
    }

    let mut stages_col = col().w_full().gap(5.0);
    for stage in &snap.stages {
        if stage.status == "skipped" {
            continue;
        }
        let (badge_color, marker) = match stage.status.as_str() {
            "done" => (c.success.fg, "✓"),
            "running" => (c.text_accent, "●"),
            "warning" => (c.warning.fg, "!"),
            "failed" => (c.danger.fg, "×"),
            _ => (c.text_faint, "○"),
        };
        let mut srow = row()
            .key(format!("wt-stage/{}", stage.id))
            .w_full()
            .gap(8.0)
            .center_y()
            .child(text(marker).font(k.ty.small_medium.mono()).color(badge_color))
            .child(
                text(stage.display_label())
                    .font(if stage.status == "running" {
                        k.ty.small_medium
                    } else {
                        k.ty.small
                    })
                    .color(if stage.status == "pending" {
                        c.text_faint
                    } else {
                        c.text_base
                    }),
            );
        if let Some(pct) = stage.percent {
            srow = srow.child(
                text(format!("{pct}%"))
                    .font(k.ty.small.mono())
                    .color(c.text_muted),
            );
        }
        if let Some(detail) = stage.detail.as_deref().filter(|d| !d.trim().is_empty()) {
            srow = srow.child(
                text(detail.to_owned())
                    .grow(1.0)
                    .shrink()
                    .font(k.ty.small)
                    .color(c.text_faint)
                    .truncate(),
            );
        }
        stages_col = stages_col.child(srow);
        if stage.status == "running"
            && let Some(last_line) = stage.tail.last().filter(|l| !l.trim().is_empty())
        {
            stages_col = stages_col.child(
                row()
                    .w_full()
                    .pl(18.0)
                    .child(
                        text(last_line.clone())
                            .font(k.ty.small.mono())
                            .color(c.text_faint)
                            .truncate(),
                    ),
            );
        }
    }

    let mut card = col()
        .key("worktree-setup-card")
        .w_full()
        .px(14.0)
        .py(12.0)
        .gap(8.0)
        .radius(12.0)
        .fill(c.layer_01)
        .border(
            1.0,
            if is_failed {
                c.danger.fg.alpha(0.45)
            } else {
                c.border_base
            },
        )
        .child(hdr)
        .child(stages_col);

    if let Some(err) = snap.error.as_deref().filter(|e| !e.trim().is_empty()) {
        card = card.child(
            text(err.to_owned())
                .font(k.ty.small)
                .color(c.danger.fg)
                .wrap(),
        );
    }
    if is_failed && s.can("orchestration:operate") {
        let sk = &crate::ui::custom::kit::solid(k);
        card = card.child(
            row()
                .key("worktree-setup-recovery")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    small_button("worktree-setup-retry", "Retry", ButtonVariant::Contrast)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            s.retry_failed_worktree();
                            s.apply_pending_layout_effects(tx);
                        })
                        .build(sk),
                )
                .child(
                    small_button(
                        "worktree-setup-to-draft",
                        "Return to draft",
                        ButtonVariant::Outline,
                    )
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        s.return_failed_worktree_to_draft();
                        s.apply_pending_layout_effects(tx);
                    })
                    .build(sk),
                ),
        );
    }
    Some(card)
}

/// Height of the "Scroll to end" pill, and its distance from the composer below it.
const JUMP_PILL_H: f32 = 26.0;
const JUMP_PILL_BOTTOM: f32 = 14.0;

enum SelectionQuoteMode {
    Cite {
        anchor: [f32; 4],
        can_side_chat: bool,
    },
    PopoutQuote,
}

fn render_selection_quote_pill(
    passage: &crate::app::SelectedAssistantPassage,
    mode: SelectionQuoteMode,
    k: &Kit,
) -> El {
    let c = &k.c;
    let dark = is_dark(k);
    let popout = matches!(mode, SelectionQuoteMode::PopoutQuote);
    let can_side_chat = matches!(
        mode,
        SelectionQuoteMode::Cite {
            can_side_chat: true,
            ..
        }
    );
    let item_radius = if popout { 999.0 } else { 7.0 };
    let side_val = passage.text.clone();
    let copy_val = passage.text.clone();

    let primary_btn = match mode {
        SelectionQuoteMode::Cite { anchor, .. } => row()
            .key("selection-quote-reply")
            .role("button")
            .label("Cite selection in composer")
            .h(24.0)
            .px(8.0)
            .gap(5.0)
            .radius(item_radius)
            .center_y()
            .cursor(Cursor::Pointer)
            .hover_fill(c.layer_02)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.open_citation_editor_from_selection(anchor, tx);
            })
            .child(icon(&ICON_QUOTE, 11.5).color(c.bg_accent))
            .child(text("Cite").font(k.ty.small_medium).color(c.text_base)),
        SelectionQuoteMode::PopoutQuote => {
            let quote_owner = passage.thread_id.clone();
            let quote_val = passage.text.clone();
            row()
                .key("selection-quote-reply")
                .role("button")
                .label("Quote in reply")
                .h(24.0)
                .px(9.0)
                .gap(5.0)
                .radius(item_radius)
                .center_y()
                .cursor(Cursor::Pointer)
                .hover_fill(c.layer_02)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.quote_text_into_thread(&quote_owner, &quote_val, tx);
                })
                .child(icon(&ICON_QUOTE, 11.5).color(c.bg_accent))
                .child(text("Quote").font(k.ty.small_medium).color(c.text_base))
        }
    };

    row()
        .key("selection-quote-toolbar")
        .keeps_text_selection()
        .h(32.0)
        .px(if popout { 5.0 } else { 6.0 })
        .gap(2.0)
        .center_y()
        .radius(if popout { 999.0 } else { 10.0 })
        .fill(c.layer_01.alpha(0.98))
        .border(1.0, if popout { c.border_strong } else { c.border_base })
        .drop_shadow(
            0.0,
            6.0,
            18.0,
            Color::BLACK.alpha(if dark {
                0.45
            } else if popout {
                0.16
            } else {
                0.14
            }),
        )
        .child(primary_btn)
        .children(can_side_chat.then(|| v_rule(k).h(14.0)))
        .children(can_side_chat.then(|| {
            row()
                .key("selection-quote-side-chat")
                .role("button")
                .label("Ask about selection in side chat")
                .h(24.0)
                .px(8.0)
                .gap(5.0)
                .radius(item_radius)
                .center_y()
                .cursor(Cursor::Pointer)
                .hover_fill(c.layer_02)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.ask_quote_in_side_chat(&side_val);
                    tx.clear_text_selection();
                })
                .child(icon(&ICON_COMPOSE, 11.5).color(c.text_muted))
                .child(text("Side chat").font(k.ty.small_medium).color(c.text_base))
        }))
        .child(v_rule(k).h(14.0))
        .child(
            row()
                .key("selection-quote-copy")
                .role("button")
                .label("Copy selection")
                .h(24.0)
                .px(8.0)
                .gap(if popout { 4.0 } else { 5.0 })
                .radius(item_radius)
                .center_y()
                .cursor(Cursor::Pointer)
                .hover_fill(c.layer_02)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    tx.copy(copy_val.clone());
                    s.selected_assistant_quote = None;
                    if popout {
                        s.set_notice_banner("Copied selection to clipboard");
                    } else {
                        tx.clear_text_selection();
                    }
                })
                .child(icon(&ICON_COPY, if popout { 11.0 } else { 11.5 }).color(c.text_muted))
                .child(text("Copy").font(k.ty.small).color(c.text_muted)),
        )
        .child(
            close_icon_btn(22.0, "Dismiss selection toolbar", k)
                .key("selection-quote-dismiss")
                .radius(item_radius)
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.selected_assistant_quote = None;
                    tx.clear_text_selection();
                }),
        )
}

fn pinned_selection_quote_toolbar(pill: El, right: f32, bottom: f32) -> El {
    row()
        .key("selection-quote-toolbar-wrap")
        .pin(Some(0.0), None, Some(right), Some(bottom))
        .justify_center()
        .child(pill)
}

/// Floating selection action toolbar anchored directly over the highlighted assistant text
/// (`Cx::selection_rects()` + `El::keeps_text_selection()`). Clicking `Cite` opens Electron's
/// inline comment popover right over the selection while preserving the blue highlight mark.
/// When no live selection rect is active, `chat_workspace` renders the same pill centered over
/// the messages column above any "Scroll to end" pill.
pub fn mount_selection_quote_toolbar(
    s: &AppState,
    anchor_rect: Option<[f32; 4]>,
    win_w: f32,
    win_h: f32,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    let Some([ax, ay, aw, ah]) = anchor_rect else {
        return;
    };
    if !s.on_threads_page() || s.citation_editor.is_some() {
        return;
    }
    let active_rp_tid = s
        .is_right_panel_open()
        .then(|| s.active_right_panel_thread_id())
        .flatten();
    let Some(passage) = s.selected_assistant_quote.as_ref().filter(|p| {
        !p.text.trim().is_empty()
            && (p.thread_id.is_empty()
                || s.selected_thread.as_deref() == Some(p.thread_id.as_str())
                || active_rp_tid == Some(p.thread_id.as_str()))
    }) else {
        return;
    };
    let is_main_thread = passage.thread_id.is_empty()
        || s.selected_thread.as_deref() == Some(passage.thread_id.as_str());

    let pill = render_selection_quote_pill(
        passage,
        SelectionQuoteMode::Cite {
            anchor: [ax, ay, aw, ah],
            can_side_chat: is_main_thread,
        },
        k,
    );
    let est_w = if is_main_thread { 248.0_f32 } else { 156.0_f32 };
    let left = (ax + aw * 0.5 - est_w * 0.5).clamp(12.0, (win_w - est_w - 12.0).max(12.0));
    let above_y = ay - 40.0;
    let top = if above_y >= 52.0 {
        above_y
    } else {
        (ay + ah + 8.0).min((win_h - 48.0).max(52.0))
    };
    layer.push(
        row()
            .key("selection-quote-toolbar-wrap")
            .pin(Some(left), Some(top), None, None)
            .child(pill),
    );
}

/// Fallback selection toolbar for the main thread and right-panel side chats / subagents when no
/// live selection rect is active.
pub(crate) fn fallback_selection_quote_toolbar(
    s: &AppState,
    thread_id: &str,
    has_selection_anchor: bool,
    can_side_chat: bool,
    right: f32,
    bottom: f32,
    k: &Kit,
) -> Option<El> {
    if has_selection_anchor || s.citation_editor.is_some() {
        return None;
    }
    let passage = s.selected_assistant_quote.as_ref().filter(|quote| {
        !quote.text.trim().is_empty()
            && (quote.thread_id == thread_id || (can_side_chat && quote.thread_id.is_empty()))
    })?;
    Some(pinned_selection_quote_toolbar(
        render_selection_quote_pill(
            passage,
            SelectionQuoteMode::Cite {
                anchor: [0.0; 4],
                can_side_chat,
            },
            k,
        ),
        right,
        bottom,
    ))
}

/// Floating quote-reply toolbar displayed over a popout thread whose assistant reply has selected
/// text.
pub(crate) fn selection_quote_toolbar(
    s: &AppState,
    thread_id: &str,
    right: f32,
    bottom: f32,
    k: &Kit,
) -> Option<El> {
    let quote = s
        .selected_assistant_quote
        .as_ref()
        .filter(|quote| quote.thread_id == thread_id && !quote.text.trim().is_empty())?;
    Some(pinned_selection_quote_toolbar(
        render_selection_quote_pill(quote, SelectionQuoteMode::PopoutQuote, k),
        right,
        bottom,
    ))
}

/// Floating inline citation comment popover matching Electron's `AssistantCitationCommentEditor`:
/// anchored directly above the highlighted selection (growing upward as comment text wraps),
/// with optional voice dictation, `Cancel`, blue `Save ↵`, and outlined `Send ⌘↵`.
pub fn mount_citation_comment_popover(
    s: &AppState,
    win_w: f32,
    win_h: f32,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    let Some(ed) = s.citation_editor.as_ref() else {
        return;
    };
    let c = &k.c;
    let dark = is_dark(k);
    let can_operate = s.can("orchestration:operate");
    let listening = s.speech_listening && s.dictating_citation();
    let pop_w = 344.0_f32.min((win_w - 24.0).max(240.0));

    let comment_k = crate::ui::composer::flush_textarea_kit(k);
    let comment_input = TextArea::new(&s.citation_comment_input)
        .plain()
        .width(None)
        .placeholder("Add an optional comment...")
        .auto_grow(2, 6)
        .max_height(136.0)
        .scroll_bar(true)
        .on_edit(|s: &mut AppState| &mut s.citation_comment_input)
        .on_key_preview(|s: &mut AppState, ev, tx| {
            if ev.key == Key::Escape {
                s.cancel_citation_editor(tx);
                return true;
            }
            if ev.key == Key::Enter && !ev.mods.shift && !ev.mods.alt {
                if ev.mods.cmd || ev.mods.ctrl {
                    if s.can("orchestration:operate") {
                        s.save_and_send_citation_editor(tx);
                    } else {
                        s.save_citation_editor(tx);
                    }
                } else {
                    s.save_citation_editor(tx);
                }
                return true;
            }
            false
        })
        .build(&comment_k)
        .py(2.0)
        .key("citation-comment-input");

    let mic_btn = if listening {
        voice_listening_pill("citation-comment-mic", s.speech_level, false, k)
    } else {
        icon_tile(28.0, 7.0, "Dictate comment", &ICON_MIC, 14.0, c.text_muted, k)
            .key("citation-comment-mic")
            .on_press(|s: &mut AppState| s.toggle_speech_dictation())
    };

    let cancel_btn = row()
        .key("citation-comment-cancel")
        .role("button")
        .label("Cancel citation")
        .h(28.0)
        .px(9.0)
        .radius(8.0)
        .center()
        .cursor(Cursor::Pointer)
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            s.cancel_citation_editor(tx);
        })
        .child(text("Cancel").font(k.ty.small_medium).color(c.text_muted));

    let save_btn = row()
        .key("citation-comment-save")
        .role("button")
        .label("Save citation comment (Enter)")
        .h(28.0)
        .px(11.0)
        .gap(4.0)
        .radius(8.0)
        .center()
        .cursor(Cursor::Pointer)
        .fill(c.bg_accent)
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            s.save_citation_editor(tx);
        })
        .child(text("Save").font(k.ty.small_medium).color(Color::WHITE))
        .child(text("↵").font(k.ty.small).color(Color::WHITE.alpha(0.85)));

    let mut actions = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(mic_btn)
        .child(el().grow(1.0))
        .child(cancel_btn)
        .child(save_btn);

    if can_operate {
        let send_btn = row()
            .key("citation-comment-send")
            .role("button")
            .label("Save and send citation (⌘Enter)")
            .h(28.0)
            .px(10.0)
            .gap(4.0)
            .radius(8.0)
            .center()
            .cursor(Cursor::Pointer)
            .fill(c.layer_02)
            .border(1.0, c.border_strong)
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.save_and_send_citation_editor(tx);
            })
            .child(text("Send").font(k.ty.small_medium).color(c.text_strong))
            .child(text("⌘↵").font(k.ty.small).color(c.text_muted));
        actions = actions.child(send_btn);
    }

    let card = col()
        .key("citation-comment-popover")
        .w(pop_w)
        .px(12.0)
        .py(11.0)
        .gap(10.0)
        .radius(12.0)
        .fill(c.layer_01.alpha(0.99))
        .border(1.0, c.border_base)
        .drop_shadow(
            0.0,
            10.0,
            28.0,
            Color::BLACK.alpha(if dark { 0.56 } else { 0.2 }),
        )
        .child(comment_input)
        .child(actions);

    let [ax, ay, aw, ah] = ed.anchor_rect;
    let has_anchor = aw > 0.0 || ah > 0.0 || ax > 0.0 || ay > 0.0;
    let positioned = if has_anchor {
        let left = ax.clamp(12.0, (win_w - pop_w - 12.0).max(12.0));
        if ay >= 176.0 {
            let bottom = (win_h - (ay - 10.0)).max(16.0);
            col()
                .key("citation-comment-wrap")
                .pin(Some(left), None, None, Some(bottom))
                .child(card)
        } else {
            let top = (ay + ah + 10.0).min((win_h - 140.0).max(52.0));
            col()
                .key("citation-comment-wrap")
                .pin(Some(left), Some(top), None, None)
                .child(card)
        }
    } else {
        row()
            .key("citation-comment-wrap")
            .pin(Some(0.0), None, Some(0.0), Some(144.0))
            .justify_center()
            .child(card)
    };

    layer.push(
        el().key("citation-comment-backdrop")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .wheel_passes_below()
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.cancel_citation_editor(tx);
            }),
    );
    layer.push(positioned);
}

/// The find bar's `(right inset, width)`: beside the details card when there is room for both,
/// otherwise over it, and never past the stage's left edge.
pub(crate) fn find_bar_frame(stage_w: f32, details_card_open: bool) -> (f32, f32) {
    const EDGE: f32 = 10.0;
    let width = (stage_w - 2.0 * EDGE).clamp(0.0, 316.0);
    let right: f32 = if details_card_open { 310.0 } else { 18.0 };
    (right.min(stage_w - width - EDGE).max(EDGE), width)
}

pub(super) fn render_thread_find_bar(
    s: &AppState,
    details_card_open: bool,
    stage_w: f32,
    k: &Kit,
) -> El {
    let c = &k.c;
    let dark = is_dark(k);
    let matches = s.thread_find_matches();
    let query = s.thread_find_query.text.trim();
    let has_query = !query.is_empty();
    let server_active = has_query && s.thread_find_server_query == query;
    let server_total = server_active.then_some(s.thread_find_server_total).flatten();
    let total_matches = server_total.unwrap_or(matches.len());
    let count_text = if !has_query {
        String::new()
    } else if server_active && s.thread_find_server_loading && server_total.is_none() {
        "Searching…".to_owned()
    } else if total_matches == 0 {
        "0 / 0".to_owned()
    } else {
        let active_idx = if server_total.is_some() {
            s.thread_find_server_active_idx
        } else {
            s.thread_find_active_idx
        };
        let cur = active_idx.min(total_matches - 1) + 1;
        format!("{cur} / {total_matches}")
    };
    let count_color = if has_query && total_matches == 0 && !s.thread_find_server_loading {
        c.danger.fg
    } else {
        c.text_faint
    };
    let (right_offset, width) = find_bar_frame(stage_w, details_card_open);

    let input = TextInput::new(&s.thread_find_query)
        .placeholder("Find in thread…")
        .plain()
        .width(None)
        .on_edit(|s: &mut AppState| &mut s.thread_find_query)
        .on_change(|s: &mut AppState, tx: &mut Tx| {
            s.thread_find_on_query_change();
            s.apply_pending_layout_effects(tx);
        })
        .on_submit(|s: &mut AppState, tx: &mut Tx| {
            let step = if tx.mods().shift { -1 } else { 1 };
            s.thread_find_step(step);
            s.apply_pending_layout_effects(tx);
        })
        // The field would otherwise take the first Esc to give up focus.
        .on_key_preview(|s: &mut AppState, ev, tx| {
            let escape = ev.key == rune::Key::Escape;
            if escape {
                s.close_thread_find();
                s.apply_pending_layout_effects(tx);
            }
            escape
        })
        .build(k)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .key("thread-find-input");

    let mut bar = row()
        .key("thread-find-bar")
        .pin(None, Some(10.0), Some(right_offset), None)
        .w(width)
        .h(36.0)
        .px(10.0)
        .gap(6.0)
        .center_y()
        .radius(10.0)
        .fill(c.layer_01.alpha(0.97))
        .border(1.0, c.border_base)
        .drop_shadow(
            0.0,
            6.0,
            18.0,
            Color::BLACK.alpha(if dark { 0.45 } else { 0.14 }),
        )
        .child(icon(&ICON_SEARCH, 13.0).color(c.text_faint))
        .child(input);

    if !count_text.is_empty() {
        bar = bar.child(
            text(count_text)
                .font(k.ty.small.mono())
                .color(count_color),
        );
    }

    let can_nav = total_matches > 0;
    let nav_btn = |key: &'static str, label: &'static str, glyph: &'static rune::Icon, step: isize| {
        let color = if can_nav {
            c.text_muted
        } else {
            c.text_faint.alpha(0.45)
        };
        icon_tile(22.0, 5.0, label, glyph, 12.0, color, k)
            .key(key)
            .cursor(if can_nav {
                Cursor::Pointer
            } else {
                Cursor::Default
            })
            .hover_fill(if can_nav {
                c.layer_02
            } else {
                Color::TRANSPARENT
            })
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.thread_find_step(step);
                s.apply_pending_layout_effects(tx);
            })
    };
    bar.child(nav_btn(
        "thread-find-prev",
        "Previous match (⇧⌘G)",
        &ICON_CHEVRON_UP,
        -1,
    ))
    .child(nav_btn(
        "thread-find-next",
        "Next match (⌘G)",
        &ICON_CHEVRON_DOWN,
        1,
    ))
    .child(
        close_icon_btn(22.0, "Close find (Esc)", k)
            .key("thread-find-close")
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.close_thread_find();
                s.apply_pending_layout_effects(tx);
            }),
    )
}

/// Floating Electron-style `PullRequestLinkPreview` card anchored above a hovered inline PR link
/// in chat or PR markdown (`acme/orders-core-rs #222 · Merged`, title, author + `opened 1d ago`).
pub fn mount_pr_link_hover_card(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(hover) = s.pr_link_hover.active.as_ref() else {
        return;
    };
    let c = &k.c;
    let preview = s.resolve_pr_link_preview(&hover.repository, hover.number);
    let loading = s.pr_link_preview_in_flight.contains(&hover.key);

    let repo_label = preview
        .as_ref()
        .map(|p| p.repository.as_str())
        .filter(|r| !r.is_empty())
        .unwrap_or(hover.repository.as_str());
    let num = preview.as_ref().map(|p| p.number).filter(|&n| n > 0).unwrap_or(hover.number);

    let mut header = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(
            text(repo_label.to_owned())
                .shrink()
                .min_w(0.0)
                .font(k.ty.small)
                .color(c.text_muted)
                .truncate(),
        )
        .child(
            text(format!("#{num}"))
                .shrink_by(0.0)
                .font(k.ty.small)
                .color(c.text_muted),
        );

    if let Some(p) = preview.as_ref() {
        let look = pr_look(Some(p.state.as_str()), p.is_draft, k);
        header = header
            .child(text("·").font(k.ty.small).color(c.text_faint))
            .child(
                row()
                    .shrink_by(0.0)
                    .gap(4.0)
                    .center_y()
                    .child(icon(look.icon, 12.0).color(look.color))
                    .child(text(look.label).font(k.ty.small).color(c.text_muted)),
            );
    }

    let open_url = hover.url.clone();
    let mut body = col()
        .key("pr-link-hover-body")
        .role("button")
        .label(format!("Open pull request {repo_label} #{num}"))
        .w_full()
        .px(6.0)
        .py(4.0)
        .gap(6.0)
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.handle_markdown_link_tx(&open_url, tx);
        })
        .child(header);

    if let Some(p) = preview.as_ref() {
        if !p.title.trim().is_empty() {
            body = body.child(
                text(p.title.clone())
                    .font(k.ty.ui_medium)
                    .color(c.text_strong)
                    .wrap(),
            );
        }
        let author_text = p.author.as_ref().map(|a| {
            if let Some(name) = a.name.as_deref().map(str::trim).filter(|n| !n.is_empty())
                && !name.eq_ignore_ascii_case(&a.login)
            {
                format!("{name} (@{})", a.login)
            } else {
                format!("@{}", a.login)
            }
        });
        let opened_rel = (!p.created_at.trim().is_empty())
            .then(|| format_relative_time_at(&p.created_at, s.clock_now_secs()))
            .filter(|r| !r.is_empty());

        if author_text.is_some() || opened_rel.is_some() {
            let mut footer = row().w_full().pt(2.0).gap(6.0).center_y();
            if let Some(author_lbl) = author_text {
                let login = p
                    .author
                    .as_ref()
                    .map(|a| a.login.as_str())
                    .unwrap_or("g");
                let initial = login
                    .chars()
                    .next()
                    .unwrap_or('?')
                    .to_ascii_uppercase()
                    .to_string();
                let hue = project_hue(login);
                let tint = oklch(0.74, 0.14, hue);
                let mut av_font = k.ty.small_medium;
                av_font.size = 9.0;
                footer = footer
                    .child(
                        row()
                            .size(16.0, 16.0)
                            .radius(999.0)
                            .center()
                            .shrink_by(0.0)
                            .fill(tint.alpha(0.22))
                            .child(text(initial).font(av_font).color(tint)),
                    )
                    .child(
                        text(author_lbl)
                            .shrink()
                            .min_w(0.0)
                            .font(k.ty.small)
                            .color(c.text_muted)
                            .truncate(),
                    );
            }
            if let Some(rel) = opened_rel {
                let opened_str = if rel == "now" {
                    "opened just now".to_owned()
                } else {
                    format!("opened {rel} ago")
                };
                if p.author.is_some() {
                    footer = footer.child(text("·").font(k.ty.small).color(c.text_faint));
                }
                footer = footer.child(
                    text(opened_str)
                        .shrink_by(0.0)
                        .font(k.ty.small)
                        .color(c.text_muted),
                );
            }
            body = body.child(footer);
        }
    } else if loading {
        body = body.child(
            row()
                .gap(6.0)
                .center_y()
                .child(loading_spinner(12.0, c.text_faint))
                .child(
                    text("Loading pull request preview…")
                        .font(k.ty.small)
                        .color(c.text_faint),
                ),
        );
    } else {
        body = body.child(
            text("Click to open pull request")
                .font(k.ty.small)
                .color(c.text_faint),
        );
    }

    HoverCard::new("pr-link-hover")
        .anchor_rect(hover.rect)
        .placement(Placement::Top)
        .gutter(8.0)
        .width(320.0)
        .label(format!("Pull request {repo_label} #{num}"))
        .open(true)
        .on_hover(|s: &mut AppState, over| s.on_pr_link_hover_card_hover(over))
        .child(body)
        .build_overlay(k, layer);
}
