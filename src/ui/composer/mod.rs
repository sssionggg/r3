#![forbid(unsafe_code)]

mod command_menu;
mod model_picker;
mod popovers;

pub use model_picker::{
    handle_model_picker_shortcut, master_new_work_model_picker_popover,
    pr_composer_model_picker_popover, side_chat_model_picker_popover,
};
pub(crate) use command_menu::CommandMenu;
pub(crate) use popovers::{render_run_stop, subagent_row};

pub(super) use model_picker::*;
use popovers::*;


use rune::{
    Color, Cursor, El, FileDialogOptions, IntoPressHandler, Key, Shadow,
    SurfaceFit, Tx, col, el, icon, row, text,
};
use rune_kit::{
    ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Placement, TextArea,
    TextAreaMetrics, TextInput,
};

use crate::app::{
    AppState, ComposerAttachment, ComposerAttachmentStatus, QuestionDraft,
};
use crate::client::RuntimeKey;
use crate::protocol::{
    AssistantCitation, ThreadShell, UserInputQuestion, assistant_citation_label, format_byte_size,
};
use crate::ui::line_notes::note_chip;
use crate::ui::theme::{
    Button, ICON_ALERT, ICON_CHECK, ICON_CHEVRON_DOWN, ICON_CHEVRON_UP, ICON_CLOSE, ICON_COMPOSE, ICON_FILE,
    ICON_IMAGE, ICON_LIST_TODO, ICON_MIC, ICON_PAPERCLIP, ICON_PEN, ICON_QUOTE, ICON_REFRESH,
    ICON_SEND, CONTROL_H_TOOLBAR, ICON_SHIELD, ICON_SPARK, ICON_STASH, ICON_STASHED, ICON_STOP,
    ICON_WIFI_OFF, ICON_ZAP, SCROLL_FADE, TabStop as _, close_icon_btn, elevate_raised,
    group_label, h_rule, icon_tile, icon_tooltip, is_dark, loading_spinner,
    meta_font, meta_medium_font, provider_badge_mark, selection_fill, voice_listening_pill,
};

/// Says that files dragged over a message field will be attached to it.
pub(in crate::ui) fn drop_hint(key: &'static str, k: &Kit) -> El {
    let c = &k.c;
    row()
        .key(key)
        .w_full()
        .px(8.0)
        .py(4.0)
        .gap(6.0)
        .radius(8.0)
        .fill(c.bg_accent.alpha(0.12))
        .center_y()
        .child(icon(&ICON_PAPERCLIP, 13.0).color(c.bg_accent))
        .child(
            text("Drop images or files to attach")
                .font(k.ty.small_medium)
                .color(c.bg_accent),
        )
}

/// Attaches the main composer's file/image drag-hover and drop-to-attach handlers to `el`.
pub(crate) fn attach_composer_file_drop(el: El) -> El {
    el.on_drop_hover(|s: &mut AppState, hovered, _| {
        s.composer_drop_hover = hovered;
    })
    .on_drop_files(|s: &mut AppState, paths, tx| {
        if s.can_draft_composer() {
            s.attach_files_from_paths(paths);
            s.composer.focused = true;
            tx.focus("composer-input", false);
        } else {
            s.composer_drop_hover = false;
        }
    })
}

/// The round buttons at the end of a composer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RoundAction {
    /// Bright, for when there is something to send.
    Send,
    /// The same button with nothing to send.
    Idle,
    /// Quiet, since an agent at work is nothing to be alarmed about. It turns red
    /// under the pointer, where it matters what a press would do.
    Stop,
}

impl RoundAction {
    pub(crate) fn of(can_send: bool, stops: bool) -> Self {
        match (stops, can_send) {
            (true, _) => Self::Stop,
            (false, true) => Self::Send,
            (false, false) => Self::Idle,
        }
    }
}

/// The size of a composer's round buttons.
pub(crate) const ROUND_ACTION: f32 = 30.0;
/// The room a tool takes in a composer's bar, with the gap after it.
pub(crate) const ICON_TOOL: f32 = 32.0;
pub(crate) const PLAN_ROOM: f32 = 64.0;
const PERMISSION_ROOM: f32 = 102.0;

pub(crate) fn round_action_icon_btn<M>(
    key: impl Into<String>,
    action: RoundAction,
    glyph: &'static rune::Icon,
    tooltip: (&'static str, Option<&'static str>),
    disabled: bool,
    on_press: impl IntoPressHandler<M>,
    k: &Kit,
) -> El {
    let c = &k.c;
    let (label, shortcut) = tooltip;
    let button = match action {
        RoundAction::Stop => row()
            .role("button")
            .label(label)
            .focusable(true)
            .focus_ring(2.0, 1.0, c.border_focus)
            .press_on_return()
            .hover_group()
            .size(ROUND_ACTION, ROUND_ACTION)
            .shrink_by(0.0)
            .center()
            .fill(c.layer_02)
            .border(1.0, c.border_weak)
            .hover_fill(c.layer_03)
            .cursor(Cursor::Pointer)
            .on_press(on_press)
            .child(icon(glyph, 16.0).color(c.text_strong).group_color(c.danger.fg)),
        RoundAction::Send | RoundAction::Idle => IconButton::new(glyph)
            .variant(if action == RoundAction::Send {
                IconButtonVariant::Submit
            } else {
                IconButtonVariant::Neutral
            })
            .control_size(ControlSize::Large)
            .side(ROUND_ACTION)
            .label(label)
            .disabled(disabled)
            .on_press(on_press)
            .build(k),
    };
    icon_tooltip(
        button.radius(ROUND_ACTION * 0.5),
        key,
        label,
        shortcut,
        Placement::Top,
    )
}

fn composer_banner(
    key: &'static str,
    cancel: (&'static str, &'static str, fn(&mut AppState)),
    glyph: (&'static rune::Icon, Color),
    message: (&'static str, Color),
    border: Color,
    k: &Kit,
) -> El {
    let c = &k.c;
    row()
        .key(key)
        .w_full()
        .px(12.0)
        .py(6.0)
        .gap(8.0)
        .radius(10.0)
        .center_y()
        .fill(c.layer_01)
        .border(1.0, border)
        .child(icon(glyph.0, 12.0).color(glyph.1))
        .child(
            text(message.0)
                .grow(1.0)
                .shrink()
                .font(k.ty.small)
                .color(message.1)
                .truncate(),
        )
        .child(
            row()
                .key(cancel.0)
                .role("button")
                .label(cancel.1)
                .px(6.0)
                .py(2.0)
                .radius(5.0)
                .cursor(Cursor::Pointer)
                .hover_fill(c.layer_02)
                .on_press(cancel.2)
                .child(text("Cancel").font(k.ty.small_medium).color(c.text_faint)),
        )
}

fn citation_chip(
    side_tid: Option<&str>,
    cit_idx: usize,
    cit: &AssistantCitation,
    k: &Kit,
) -> El {
    let c = &k.c;
    let label = assistant_citation_label(cit);
    let has_comment = cit
        .comment
        .as_deref()
        .is_some_and(|cm| !cm.trim().is_empty());
    let (chip_key, edit_key, rm_key) = match side_tid {
        Some(tid) => (
            format!("side-chat-citation/{tid}/{cit_idx}"),
            format!("side-chat-citation-edit/{tid}/{cit_idx}"),
            format!("side-chat-citation-rm/{tid}/{cit_idx}"),
        ),
        None => (
            format!("composer-citation/{cit_idx}"),
            format!("composer-citation-edit/{cit_idx}"),
            format!("composer-citation-rm/{cit_idx}"),
        ),
    };
    let tid_edit = side_tid.map(str::to_owned);
    let tid_rm = side_tid.map(str::to_owned);
    row()
        .key(chip_key)
        .h(26.0)
        .px(8.0)
        .gap(5.0)
        .radius(7.0)
        .center_y()
        .fill(c.layer_02)
        .border(
            1.0,
            if has_comment {
                c.bg_accent.alpha(0.45)
            } else {
                c.border_weak
            },
        )
        .child(
            row()
                .key(edit_key)
                .role("button")
                .label(format!("Edit citation comment: {label}"))
                .max_w(260.0)
                .gap(5.0)
                .center_y()
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if let Some(tid) = tid_edit.as_deref() {
                        s.open_side_chat_citation_editor_for_chip(tid, cit_idx, [0.0; 4], tx);
                    } else {
                        s.open_citation_editor_for_chip(cit_idx, [0.0; 4], tx);
                    }
                })
                .child(icon(&ICON_QUOTE, 11.5).color(c.bg_accent))
                .child(
                    text(label)
                        .min_w(0.0)
                        .shrink()
                        .font(k.ty.small_medium)
                        .color(c.text_base)
                        .truncate(),
                )
                .child(icon(&ICON_PEN, 10.0).color(c.text_faint)),
        )
        .child(
            close_icon_btn(16.0, "Remove citation", k)
                .key(rm_key)
                .hover_fill(c.layer_03)
                .on_press(move |s: &mut AppState| {
                    if let Some(tid) = tid_rm.as_deref() {
                        s.remove_side_chat_citation(tid, cit_idx);
                    } else {
                        s.remove_composer_citation(cit_idx);
                    }
                }),
        )
}

/// Returns a `Kit` whose `TextArea` has zero inner padding so plain inputs inside padded cards
/// (composer, side chat, inline citation editor) align flush with chips, thumbnails, and icons.
pub(crate) fn flush_textarea_kit(k: &Kit) -> std::rc::Rc<Kit> {
    crate::ui::custom::derived_kit_rc(k, crate::ui::custom::KIT_SLOT_FLUSH_TEXTAREA, |k| {
        let mut out = k.clone();
        let base = out
            .metrics
            .text_area
            .unwrap_or_else(|| TextAreaMetrics::kit(k));
        out.metrics.text_area = Some(TextAreaMetrics {
            padding: 0.0,
            ..base
        });
        out
    })
}

/// The kit draws a disabled field at half strength, its placeholder included, which is too faint
/// to read. So a disabled composer leaves its placeholder empty and draws `hint` over the field.
fn with_disabled_hint(input: El, hint: Option<&'static str>, k: &Kit) -> El {
    let Some(hint) = hint else {
        return input;
    };
    let TextAreaMetrics { style, padding } = k
        .metrics
        .text_area
        .unwrap_or_else(|| TextAreaMetrics::kit(k));
    col().w_full().child(input).child(
        text(hint)
            .key("composer-disabled-hint")
            .pin(Some(padding), Some(padding), Some(padding), None)
            .font(style)
            .color(k.c.text_muted)
            .truncate()
            .inert(),
    )
}

/// Whether the main chat and a chat or PR composer in the right panel or Master drawer can both be
/// typed into, so that which one has the keyboard has to be plain to see.
fn has_two_composers(s: &AppState) -> bool {
    s.active_tab == crate::app::WorkspaceTab::Chat
        && s.is_chat_composer_mounted()
        && (s.is_master_chatbox_visible()
            || s.active_right_panel_thread_id()
                .is_some_and(|id| s.is_editable_side_chat_thread(id))
            || (s.is_right_panel_open()
                && matches!(
                    s.active_right_panel_surface().map(|surf| &surf.kind),
                    Some(crate::app::RightPanelSurfaceKind::PullRequest(_))
                )
                && s.active_pr_view.is_some()))
}

/// How a composer's card says that it has the keyboard.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rim {
    Rest,
    /// The only place to type: a soft glow is enough.
    Focused,
    /// One of two places to type: a line that can't be missed.
    Chosen,
}

impl Rim {
    pub(crate) fn of(focused: bool, two: bool) -> Self {
        match (focused, two) {
            (false, _) => Self::Rest,
            (true, false) => Self::Focused,
            (true, true) => Self::Chosen,
        }
    }
}

/// The card that is typed into, in the main chat, a side chat or a window of its own.
pub(crate) fn typing_card(key: impl Into<String>, rim: Rim, k: &Kit) -> El {
    let c = &k.c;
    let card = col()
        .key(key.into())
        .w_full()
        .px(14.0)
        .py(11.0)
        .gap(8.0)
        .radius(k.radius.xl)
        .fill(c.layer_01)
        .border(
            1.0,
            match rim {
                Rim::Rest => c.border_base,
                Rim::Focused => c.border_strong,
                Rim::Chosen => c.border_focus,
            },
        );
    let card = elevate_raised(card, k);
    if rim == Rim::Rest {
        return card;
    }
    card.box_shadow(Shadow {
        spread: 3.0,
        color: c.border_focus.alpha(if is_dark(k) { 0.16 } else { 0.18 }),
        ..Shadow::default()
    })
}

/// How wide the model button has to be for its name to be recognized: all of a short name, and
/// a good part of a long one. The effort beside it isn't counted, since it can go.
fn model_button_room(s: &AppState, thread: Option<&ThreadShell>, k: &Kit) -> f32 {
    model_button_room_for_target(s, None, thread, k)
}

pub(crate) fn model_button_room_for_target(
    s: &AppState,
    target: Option<&str>,
    thread: Option<&ThreadShell>,
    k: &Kit,
) -> f32 {
    const READABLE: f32 = 140.0;
    // Padding, the provider's mark, the chevron, and the gaps between them.
    const REST: f32 = 16.0 + 16.0 + 12.0 + 2.0 * 6.0;
    let Some(thread) = thread else {
        return READABLE;
    };
    let name = s.model_name_for_target(target, &thread.model_selection);
    let scale = k.ty.ui.size / 13.0;
    REST + (name.chars().count() as f32 * 6.9).min(READABLE) * scale
}

fn short_attachment_error(err: &str) -> String {
    const MAX_CHARS: usize = 120;
    let collapsed = crate::protocol::collapse_whitespace(err);
    if collapsed.is_empty() {
        return "Upload failed".to_owned();
    }
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(MAX_CHARS).collect();
    if chars.next().is_some() {
        format!("{}…", head.trim_end())
    } else {
        head
    }
}

pub(crate) fn render_attachment_chip(
    att: &ComposerAttachment, can_operate: bool, popout: Option<&str>, k: &Kit,
) -> El {
    let c = &k.c;
    let is_uploading = matches!(att.status, ComposerAttachmentStatus::Uploading);
    let is_waiting = matches!(att.status, ComposerAttachmentStatus::Waiting);
    let failed_err = att.failed_error();
    let is_failed = failed_err.is_some();
    let can_retry = can_operate && att.can_retry_upload();
    let border_color = if is_failed {
        c.danger.fg.alpha(0.65)
    } else if is_uploading || is_waiting {
        c.bg_accent.alpha(0.55)
    } else {
        c.border_weak
    };

    let show_thumb_tile = popout.is_none()
        || matches!(
            popout,
            Some(
                crate::app::MASTER_ATTACHMENT_TARGET
                    | crate::app::MASTER_NEW_WORK_ATTACHMENT_TARGET
                    | crate::app::PR_COMPOSER_ATTACHMENT_TARGET
            )
        );
    if show_thumb_tile && att.is_image()
        && let Some(img) = att.preview.as_ref()
    {
        let open_id = att.local_id.clone();
        let open_name = att.name.clone();
        let ctx_id = att.local_id.clone();
        let ctx_name = att.name.clone();
        let thumb_key = format!("att-thumb/{}", att.local_id);
        let thumb = el()
            .role("button")
            .label(format!("Expand {}", att.name))
            .size(64.0, 64.0)
            .radius(9.0)
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut AppState| {
                s.open_image_lightbox(&open_id, &open_name);
            })
            .on_secondary_press(move |s: &mut AppState, at, tx| {
                crate::ui::native_menus::open_image_context_menu(
                    s,
                    ctx_id.clone(),
                    ctx_name.clone(),
                    false,
                    at,
                    tx,
                );
            })
            .pixels_fit(img.pixels(), SurfaceFit::Fill);
        let thumb = if let Some(err) = failed_err {
            icon_tooltip(
                thumb,
                thumb_key,
                format!("Upload failed: {}", short_attachment_error(err)),
                None,
                Placement::Top,
            )
        } else {
            thumb.key(thumb_key)
        };
        let mut tile = col()
            .key(format!("att-chip/{}", att.local_id))
            .size(64.0, 64.0)
            .radius(10.0)
            .fill(c.layer_02)
            .border(1.0, border_color)
            .clip_rounded(10.0)
            .child(thumb);

        if let Some(err) = failed_err {
            let short = short_attachment_error(err);
            let bar = if can_retry {
                let retry_id = att.local_id.clone();
                icon_tooltip(
                    row()
                        .role("button")
                        .label(format!("Retry upload for {}", att.name))
                        .tab_stop(k)
                        .absolute(0.0, 44.0)
                        .size(64.0, 20.0)
                        .gap(3.0)
                        .center()
                        .cursor(Cursor::Pointer)
                        .fill(Color::BLACK.alpha(0.76))
                        .hover_fill(Color::BLACK.alpha(0.92))
                        .on_press(move |s: &mut AppState| {
                            s.retry_attachment_upload(&retry_id);
                        })
                        .child(icon(&ICON_REFRESH, 9.5).color(c.danger.fg))
                        .child(text("Retry").font(k.ty.small).color(c.danger.fg)),
                    format!("att-retry/{}", att.local_id),
                    format!("Upload failed: {short} · Click to retry"),
                    None,
                    Placement::Top,
                )
            } else {
                icon_tooltip(
                    row()
                        .absolute(0.0, 44.0)
                        .size(64.0, 20.0)
                        .center()
                        .fill(Color::BLACK.alpha(0.68))
                        .child(text("Failed").font(k.ty.small).color(c.danger.fg)),
                    format!("att-failed/{}", att.local_id),
                    format!("Upload failed: {short}"),
                    None,
                    Placement::Top,
                )
            };
            tile = tile.child(bar);
        } else if is_uploading || is_waiting {
            let status_label = if is_uploading { "Sending" } else { "Waiting" };
            let status_color = if is_uploading {
                Color::WHITE
            } else {
                Color::WHITE.alpha(0.85)
            };
            tile = tile.child(
                row()
                    .absolute(0.0, 44.0)
                    .size(64.0, 20.0)
                    .center()
                    .fill(Color::BLACK.alpha(0.68))
                    .child(text(status_label).font(k.ty.small).color(status_color)),
            );
        }

        if can_operate {
            let overlay_btn = |key: String, label: String, x: f32, glyph: &'static rune::Icon| {
                icon_tile(18.0, 9.0, label, glyph, 10.0, Color::WHITE, k)
                    .key(key)
                    .absolute(x, 4.0)
                    .fill(Color::BLACK.alpha(0.72))
                    .hover_fill(Color::BLACK)
                    .border(1.0, Color::WHITE.alpha(0.2))
            };
            if att.raw_bytes.is_some() && !is_uploading {
                let annot_id = att.local_id.clone();
                tile = tile.child(
                    overlay_btn(
                        format!("att-annotate/{}", att.local_id),
                        format!("Annotate {}", att.name),
                        4.0,
                        &ICON_PEN,
                    )
                    .on_press(move |s: &mut AppState| {
                        s.open_image_annotation(&annot_id);
                    }),
                );
            }
            let local_id = att.local_id.clone();
            let rm_target = popout.map(str::to_owned);
            tile = tile.child(
                overlay_btn(
                    format!("att-remove/{}", att.local_id),
                    format!("Remove {}", att.name),
                    42.0,
                    &ICON_CLOSE,
                )
                .on_press(move |s: &mut AppState| {
                    s.remove_attachment_from(rm_target.as_deref(), &local_id);
                }),
            );
        }

        return tile;
    }

    let mut chip = row()
        .key(format!("att-chip/{}", att.local_id))
        .px(8.0)
        .py(4.0)
        .gap(6.0)
        .radius(8.0)
        .fill(c.layer_02)
        .border(1.0, border_color)
        .center_y()
        .child(
            icon(
                if att.is_image() {
                    &ICON_IMAGE
                } else {
                    &ICON_FILE
                },
                13.0,
            )
            .color(if is_failed {
                c.danger.fg
            } else if att.is_image() {
                c.bg_accent
            } else {
                c.text_muted
            }),
        )
        .child(
            text(att.name.clone())
                .max_w(160.0)
                .font(k.ty.small_medium)
                .color(c.text_base)
                .truncate(),
        );

    let meta_text = match &att.status {
        ComposerAttachmentStatus::Waiting => "Waiting to upload".to_owned(),
        ComposerAttachmentStatus::Uploading => "Uploading…".to_owned(),
        ComposerAttachmentStatus::Ready(_) => format_byte_size(att.size_bytes),
        ComposerAttachmentStatus::Failed(_) => "Failed".to_owned(),
    };
    if is_uploading {
        chip = chip.child(loading_spinner(11.0, c.bg_accent));
    }
    let meta = text(meta_text).font(k.ty.small).color(if is_failed {
        c.danger.fg
    } else if is_uploading || is_waiting {
        c.bg_accent
    } else {
        c.text_faint
    });
    chip = chip.child(if let Some(err) = failed_err {
        icon_tooltip(
            meta,
            format!("att-failed/{}", att.local_id),
            format!("Upload failed: {}", short_attachment_error(err)),
            None,
            Placement::Top,
        )
    } else {
        meta
    });

    if can_retry && let Some(err) = failed_err {
        let retry_id = att.local_id.clone();
        chip = chip.child(icon_tooltip(
            IconButton::new(&ICON_REFRESH)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label(format!("Retry upload for {}", att.name))
                .on_press(move |s: &mut AppState| {
                    s.retry_attachment_upload(&retry_id);
                })
                .build(k),
            format!("att-retry/{}", att.local_id),
            format!("Retry upload ({})", short_attachment_error(err)),
            None,
            Placement::Top,
        ));
    }

    if can_operate {
        let local_id = att.local_id.clone();
        let thread = popout.map(str::to_owned);
        chip = chip.child(
            IconButton::new(&ICON_CLOSE)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label(format!("Remove {}", att.name))
                .on_press(move |s: &mut AppState| s.remove_attachment_from(thread.as_deref(), &local_id))
                .build(k)
                .key(format!("att-remove/{}", att.local_id)),
        );
    }

    chip
}

/// Anchor to the card itself so both the centered draft and bottom composer
/// can use the space above or below it without moving the chat scroll position.
pub(super) fn composer_popover(s: &AppState, available_width: f32, k: &Kit) -> Option<El> {
    if !s.can_draft_composer() || s.active_modal != crate::app::ActiveModal::None {
        return None;
    }
    let width = composer_width(available_width);
    let active = s.active_thread();
    let inner = if s.model_picker_open {
        render_model_picker_popover(
            s,
            None,
            active,
            &s.active_model_option_descriptors(),
            width < 600.0,
            k,
        )
    } else if s.composer_stash_menu_open && !s.composer_stashes.is_empty() {
        render_composer_stash_popover(s, k)
    } else if let Some((trigger, items)) = s.composer_menu_items() {
        CommandMenu {
            key: "composer-command-menu",
            list_key: "composer-command-list",
            row_key: "composer-cmd",
            trigger: &trigger,
            items: &items,
            active: s.composer_menu_index,
            is_loading_files: !s.has_file_index(),
            is_scanning_skills: s.is_active_workspace_skills_scanning(),
            favors_file_names: false,
            is_small: false,
            accept: |s, idx, tx| {
                s.composer_menu_accept(idx);
                tx.focus("composer-input", false);
            },
        }
        .view(k)
        .fill(k.c.layer_01)
    } else {
        return None;
    };

    Some(
        col()
            .key("composer-popover-overlay")
            .w(width)
            .min_h(0.0)
            .items_end()
            .child(inner.shrink().min_h(0.0))
            .anchored_fit("composer-card", rune::Side::Top, rune::Align::End, 6.0)
            .anchored_in("chat-workspace")
            .anchored_round(),
    )
}

pub(super) fn composer_width(available_width: f32) -> f32 {
    (available_width - 40.0).min(crate::ui::custom::chat_column_w())
}

fn composer_status(s: &AppState, k: &Kit) -> El {
    use crate::app::ConnectionState;
    let c = &k.c;
    let (key, description) = match s.connection {
        ConnectionState::Disconnected => (
            "composer-disconnected",
            "Connect to a server to send messages.",
        ),
        ConnectionState::Connecting(_) => ("composer-connecting", "Connecting to the server…"),
        ConnectionState::Offline { .. } => (
            "composer-offline",
            "Offline — reconnecting to the server…",
        ),
        ConnectionState::Connected { .. } => (
            "composer-read-only",
            "Read-only session. Sending messages requires write access.",
        ),
    };
    let leading_icon = match s.connection {
        ConnectionState::Connecting(_) | ConnectionState::Offline { .. } => {
            loading_spinner(15.0, c.warning.fg)
        }
        ConnectionState::Disconnected | ConnectionState::Connected { .. } => {
            icon(&ICON_SHIELD, 16.0).color(c.icon_muted)
        }
    };
    let mut status = row()
        .key(key)
        .w_full()
        .max_w(crate::ui::custom::chat_column_w())
        .px(15.0)
        .py(12.0)
        .center_y()
        .gap(10.0)
        .radius(12.0)
        .border(1.0, c.border_base)
        .fill(c.layer_01)
        .child(leading_icon)
        .child(
            text(description)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .wrap()
                .font(k.ty.ui)
                .color(c.text_muted),
        );
    if matches!(s.connection, ConnectionState::Disconnected) {
        status = status.child(
            Button::new("Connect…")
                .on_press(|s: &mut AppState| s.open_modal(crate::app::ActiveModal::Connect))
                .build(k)
                .key("composer-connect"),
        );
    }
    status
}

/// Electron-style warm-amber offline/reconnecting banner tucked directly onto the top rim of a
/// composer card (`ComposerBanner.Attachment` + `ComposerBanner.Root` with `variant="warning"`).
fn render_offline_composer_banner(
    s: &AppState,
    available_width: f32,
    keys: (impl Into<String>, impl Into<String>, impl Into<String>),
    shell_gap: f32,
    k: &Kit,
) -> Option<El> {
    let copy = s.offline_banner_copy()?;
    let (banner_key, disconnect_key, retry_key) = keys;
    let c = &k.c;
    let dark = is_dark(k);
    let amber = if dark {
        rune::color::hex("#f59e0b").unwrap_or(c.warning.fg)
    } else {
        rune::color::hex("#d97706").unwrap_or(c.warning.fg)
    };
    let surface_fill = c.layer_01.mix(amber, if dark { 0.11 } else { 0.09 });
    let surface_border = c.layer_01.mix(amber, if dark { 0.38 } else { 0.36 });
    let retry_label = if copy.reconnecting {
        "Retry now"
    } else {
        "Reconnect"
    };
    let show_desc = available_width >= 440.0;

    // Tuck the lower edge cleanly behind `composer-card`'s flat top rim so there is never a
    // fractional-DPI gap, while horizontal inset (`>= k.radius.xl`) keeps both vertical edges
    // inside the card's corner arcs.
    const TUCK: f32 = 4.0;
    let inset = if available_width < 360.0 { 16.0 } else { 20.0 };

    let action_btn = |key: String, label: &'static str, spoken: &'static str, on_press: fn(&mut AppState)| {
        row()
            .key(key)
            .role("button")
            .label(spoken)
            .tab_stop(k)
            .h(24.0)
            .px(8.0)
            .radius(k.radius.sm)
            .center_y()
            .shrink_by(0.0)
            .cursor(Cursor::Pointer)
            .hover_fill(c.hover)
            .on_press(on_press)
            .child(
                text(label)
                    .font(meta_medium_font(k))
                    .color(c.text_strong),
            )
    };

    let mut content = row()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(7.0)
        .center_y()
        .child(
            text(copy.title.clone())
                .font(meta_medium_font(k))
                .color(c.text_strong)
                .min_w(0.0)
                .shrink_by(0.05)
                .truncate()
                .help_when_truncated(copy.title),
        );
    if show_desc
        && let Some(desc) = copy.description
    {
        content = content.child(
            text(desc.clone())
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .font(meta_font(k))
                .color(c.text_muted)
                .truncate()
                .help_when_truncated(desc),
        );
    }

    let actions = row()
        .gap(2.0)
        .center_y()
        .shrink_by(0.0)
        .child(action_btn(
            disconnect_key.into(),
            "Disconnect server",
            "Disconnect server",
            AppState::disconnect_active_offline_server,
        ))
        .child(action_btn(
            retry_key.into(),
            retry_label,
            retry_label,
            AppState::reconnect_now,
        ));

    let banner = row()
        .key(banner_key.into())
        .role("alert")
        .w_full()
        .pt(7.0)
        .pb(7.0 + TUCK)
        .pl(12.0)
        .pr(6.0)
        .gap(8.0)
        .center_y()
        .corners([k.radius.xl, k.radius.xl, 0.0, 0.0])
        .fill(surface_fill)
        .border_sides([1.0, 1.0, 0.0, 1.0], surface_border)
        .child(icon(&ICON_WIFI_OFF, 13.0).color(c.icon_muted).shrink_by(0.0))
        .child(content)
        .child(actions);

    Some(
        col()
            .w_full()
            .px(inset)
            .mb(-(shell_gap + TUCK))
            .child(banner),
    )
}

pub(crate) fn model_button(s: &AppState, side: Option<&str>, compact: bool, k: &Kit) -> El {
    let c = &k.c;
    let synthetic_master = match side {
        Some(crate::app::MASTER_MODEL_TARGET) => Some(s.master_synthetic_shell()),
        Some(crate::app::MASTER_NEW_WORK_MODEL_TARGET) => Some(s.master_new_work_synthetic_shell()),
        Some(crate::app::PR_COMPOSER_MODEL_TARGET) => Some(s.pr_composer_synthetic_shell()),
        _ => None,
    };
    let active = synthetic_master.as_ref().or_else(|| match side {
        Some(id) => s.thread_by_id(id),
        None => s.active_thread(),
    });
    let Some(thread) = active else {
        return Button::new("Choose project…")
            .variant(ButtonVariant::Outline)
            .on_press(|s: &mut AppState| s.open_modal(crate::app::ActiveModal::NewThread))
            .build(k)
            .key("composer-choose-project");
    };
    let open = match side {
        Some(id) => s.side_chat_model_picker_thread.as_deref() == Some(id),
        None => s.model_picker_open,
    };
    let key = side.map_or_else(
        || "composer-model-picker".to_owned(),
        |id| format!("side-chat-model-trigger/{id}"),
    );
    let target = side.map(str::to_owned);
    let option_descriptors = s.model_option_descriptors_for_target(side, active);
    let dark = is_dark(k);
    let selection = &thread.model_selection;
    let active_prov_label = selection.provider_label();
    let active_model_display = s.model_name_for_target(side, selection);

    let effort_suffix: Option<String> = option_descriptors
        .iter()
        .find(|d| !is_speed_descriptor(d) && is_reasoning_descriptor(d))
        .and_then(|desc| {
            if desc.kind == "select" && !desc.options.is_empty() {
                let (_, lbl) = current_select_choice(desc, active);
                (!lbl.is_empty()).then(|| lbl.to_owned())
            } else if desc.kind == "boolean" {
                current_bool_value(desc, active).then(|| desc.label.clone())
            } else {
                None
            }
        });
    let is_fast_active = option_descriptors.iter().any(|d| {
        if d.id == "fastMode" && d.kind == "boolean" {
            current_bool_value(d, active)
        } else if d.id == "serviceTier" && d.kind == "select" {
            let (cur_id, _) = current_select_choice(d, active);
            crate::app::contains_ignore_ascii_case(cur_id, "fast")
        } else {
            false
        }
    });
    let mut model_help = format!("Change model and settings · {active_model_display}");
    if let Some(effort) = &effort_suffix {
        model_help.push_str(" · ");
        model_help.push_str(effort);
    }

    let problem = s
        .provider_of_for_target(side, selection)
        .and_then(|p| p.picker_problem());
    let mut spoken = format!("Model and settings, {active_model_display}");
    if let Some((health, why)) = &problem {
        spoken.push_str(&format!(", {}", health.label()));
        model_help = format!("{}: {why}", health.label());
    }

    let mut model_trigger = row()
        .role("button")
        .label(spoken)
        .focusable(true)
        .focus_ring(2.0, 1.0, c.border_focus)
        .h(CONTROL_H_TOOLBAR)
        .px(8.0)
        .gap(6.0)
        .min_w(0.0)
        .shrink()
        .radius(k.radius.md)
        .center_y()
        .cursor(Cursor::Pointer)
        .hover_fill(c.layer_02)
        .fill(if open { c.layer_02 } else { Color::TRANSPARENT })
        .on_press(move |s: &mut AppState| {
            if let Some(id) = target.as_deref() {
                s.toggle_side_chat_model_picker(id);
            } else {
                s.toggle_model_picker();
            }
        });
    if !active_prov_label.is_empty() && active_prov_label != "default" {
        model_trigger = model_trigger.child(provider_badge_mark(active_prov_label, 16.0, dark, k));
    }
    model_trigger = model_trigger.child(
        text(active_model_display)
            .font(k.ty.ui_medium)
            .color(c.text_base)
            .min_w(0.0)
            .shrink()
            .truncate(),
    );
    if let Some(eff) = effort_suffix
        && !compact
    {
        model_trigger = model_trigger.child(
            text(eff)
                .max_w(82.0)
                .truncate()
                .font(meta_font(k))
                .color(c.text_muted),
        );
    }
    if is_fast_active {
        model_trigger = model_trigger.child(icon(&ICON_ZAP, 12.0).color(c.warning.fg));
    }
    if let Some((health, _)) = &problem {
        let color = if health.cannot_run() { c.warning.fg } else { c.icon_muted };
        model_trigger =
            model_trigger.child(icon(&ICON_ALERT, 13.0).color(color).key(format!("{key}-problem")));
    }
    icon_tooltip(
        model_trigger.child(icon(&ICON_CHEVRON_DOWN, 12.0).color(c.icon_muted)),
        key,
        model_help,
        Some("⇧⌘M"),
        Placement::Top,
    )
}

pub(crate) fn plan_button(side: Option<&str>, plan_mode: bool, k: &Kit) -> El {
    let c = &k.c;
    let target = side.map(str::to_owned);
    let key = side.map_or_else(
        || "composer-plan-toggle".to_owned(),
        |id| format!("side-chat-plan/{id}"),
    );
    let plan_help = if plan_mode {
        "Switch to Build mode"
    } else {
        "Switch to Plan mode"
    };
    let ink = if plan_mode {
        c.text_accent
    } else {
        c.text_muted
    };
    icon_tooltip(
        row()
            .role("button")
            .label(plan_help)
            .a11y_selected(plan_mode)
            .focusable(true)
            .focus_ring(2.0, 1.0, c.border_focus)
            .h(CONTROL_H_TOOLBAR)
            .px(8.0)
            .gap(5.0)
            .radius(k.radius.md)
            .center_y()
            .cursor(Cursor::Pointer)
            .fill(if plan_mode {
                selection_fill(k)
            } else {
                Color::TRANSPARENT
            })
            .hover_fill(c.layer_02)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if let Some(id) = target.as_deref() {
                    s.toggle_thread_interaction_mode(id);
                    if id == crate::app::MASTER_NEW_WORK_MODEL_TARGET {
                        s.master_feed.new_work.input.focused = true;
                        tx.focus(crate::app::MASTER_NEW_WORK_INPUT_KEY, false);
                    } else if id == crate::app::PR_COMPOSER_MODEL_TARGET {
                        if let Some(view) = s.active_pr_view.as_mut() {
                            view.message_input.focused = true;
                        }
                        tx.focus(crate::app::PR_COMPOSER_INPUT_KEY, false);
                    } else if s.is_master_model_picker_target(id) {
                        s.master.input.focused = true;
                        tx.focus(crate::app::MASTER_INPUT_KEY, false);
                    } else {
                        tx.focus(format!("side-chat-input/{id}"), false);
                    }
                } else {
                    s.toggle_interaction_mode();
                    tx.focus("composer-input", false);
                }
            })
            .child(icon(&ICON_LIST_TODO, 14.0).color(ink))
            .child(text("Plan").font(meta_medium_font(k)).color(ink)),
        key,
        plan_help,
        Some("⇧⌘A"),
        Placement::Top,
    )
}

fn permission_button(s: &AppState, side: Option<&str>, runtime_mode: &str, k: &Kit) -> El {
    let c = &k.c;
    let open = s.model_picker_permissions_open
        && match side {
            Some(id) => s.side_chat_model_picker_thread.as_deref() == Some(id),
            None => s.model_picker_open,
        };
    let target = side.map(str::to_owned);
    let key = side.map_or_else(
        || "composer-runtime-mode".to_owned(),
        |id| format!("side-chat-perm/{id}"),
    );
    let mode_label = crate::ui::theme::runtime_mode_label(runtime_mode);
    row()
        .key(key)
        .role("button")
        .label(format!("Permissions: {mode_label}"))
        .focusable(true)
        .focus_ring(2.0, 1.0, c.border_focus)
        .h(CONTROL_H_TOOLBAR)
        .px(8.0)
        .gap(5.0)
        .radius(k.radius.md)
        .center_y()
        .cursor(Cursor::Pointer)
        .fill(if open { c.layer_02 } else { Color::TRANSPARENT })
        .hover_fill(c.layer_02)
        .on_press(move |s: &mut AppState| {
            if let Some(id) = target.as_deref() {
                if s.side_chat_model_picker_thread.as_deref() != Some(id) {
                    s.toggle_side_chat_model_picker(id);
                }
            } else if !s.model_picker_open {
                s.toggle_model_picker();
            }
            s.model_picker_permissions_open = true;
        })
        .child(
            icon(&ICON_SHIELD, 13.0).color(if runtime_mode == "full-access" {
                c.icon_muted
            } else {
                c.warning.fg
            }),
        )
        .child(text(mode_label).font(meta_medium_font(k)).color(if open {
            c.text_base
        } else {
            c.text_muted
        }))
}

pub fn composer(s: &AppState, available_width: f32, k: &Kit) -> El {
    let width = composer_width(available_width);
    let c = &k.c;
    let active = s.active_thread();
    let is_busy = active.is_some_and(ThreadShell::is_busy);
    let can_operate = s.can("orchestration:operate");
    let can_draft = s.can_draft_composer();
    let is_offline = s.is_connection_offline();
    let frame = col()
        .key("composer-shell")
        .w_full()
        .px(20.0)
        .pb(14.0)
        .pt(6.0)
        .items_center();
    let mut shell = col().w_full().max_w(crate::ui::custom::chat_column_w()).gap(6.0);

    let approvals = render_child_requests(s, k);
    let needs_you = approvals.is_some()
        || active.is_some_and(|t| {
            t.pending_background_tasks.iter().any(|b| b.needs_user_action == Some(true))
        });
    let handoff = active.and_then(|t| render_thread_handoff_banner(s, t, k));
    let stopping = active.and_then(|t| render_run_stop(s, &t.id, k));
    let parts = [approvals, handoff, stopping, render_activity(s, can_operate, k)]
        .into_iter()
        .flatten()
        .collect();
    if let Some(stack) = composer_status_stack(parts, needs_you, k) {
        shell = shell.child(stack);
    }

    if active.is_some_and(ThreadShell::handoff_closes_composer) {
        return frame.child(shell);
    }

    if !can_draft {
        return frame.child(shell.child(composer_status(s, k)));
    }

    // Electron-parity `ComposerPendingUserInputPanel`: dock the stepped question & option picker
    // directly above the composer card whenever the active thread has a pending `user_input_request`,
    // keeping the normal composer calm underneath (for `/clear`, `/side`, or steering) without
    // stacking two glowing blue focus rings.
    let mut pending_ui_expanded = false;
    if let Some((req_key, questions, dismissible, _)) = s.active_pending_user_input() {
        pending_ui_expanded = !s.runtime_requests.collapsed_questions.contains(&req_key);
        let questions_owned: Vec<UserInputQuestion> = questions.to_vec();
        shell = shell.child(render_pending_user_input_panel(
            s,
            req_key,
            &questions_owned,
            dismissible,
            k,
        ));
    }

    let can_send = s.can_send_composer();

    let plan_mode = active.is_some_and(|t| t.interaction_mode == "plan");

    let input_k = flush_textarea_kit(k);
    let input_decos = crate::composer_md::composer_decorations(&s.composer, &input_k);
    let input_strikes = input_decos.strikes;
    let input = TextArea::new(&s.composer)
        .plain()
        .width(None)
        .placeholder(if s.editing_queued_run.is_some() {
            "Edit the queued message…"
        } else if plan_mode {
            "Describe what you want to plan…"
        } else {
            "Ask anything. @ files, # pull requests, $ skills, / commands"
        })
        .auto_grow(1, 10)
        .max_height(240.0)
        .scroll_bar(true)
        .decorations(input_decos.spans)
        .on_edit(|s: &mut AppState| &mut s.composer)
        .on_change(|s: &mut AppState, tx| {
            s.after_composer_text_edit(tx);
        })
        .on_input_paste(|s: &mut AppState, content, tx| {
            if !s.can_draft_composer() {
                return false;
            }
            if let Some(img) = content.image() {
                s.attach_pasted_png(img.png());
                return true;
            }
            if !content.files().is_empty() {
                let paths: Vec<std::path::PathBuf> = content.files().to_vec();
                s.attach_files_from_paths(&paths);
                return true;
            }
            if crate::composer_md::try_paste_html_fallback(
                &mut s.composer,
                content.text(),
                content.html(),
            ) {
                s.after_composer_text_edit(tx);
                return true;
            }
            false
        })
        .on_key_preview(|s: &mut AppState, ev, tx| {
            // Dismiss an open composer autocomplete popover (`@`, `/`, `$`, `#`) before letting
            // Escape blur or pop an HQ Slide-Over Sheet or fall through to global window handlers.
            if ev.key == Key::Escape
                && s.composer.preedit().is_none()
                && !s.model_picker_open
                && s.composer_menu_items().is_some()
            {
                s.dismiss_composer_menu();
                return true;
            }
            // Rune normally consumes Escape by blurring a focused text area before
            // the window handler runs. Give the empty composer the same two presses,
            // and let Escape inside a focused-server HQ Slide-Over Sheet run the window
            // handler (dismissing popovers/dictation first, then blurring the composer
            // while keeping the sheet open and Hub row highlighted) even when draft text
            // has been typed.
            if ev.key == Key::Escape
                && s.composer.preedit().is_none()
                && (s.composer.text.trim().is_empty()
                    || s.is_master_focused_thread_chat_sheet_open())
            {
                return crate::app::handle_key(s, ev, tx);
            }
            if s.handle_pending_question_shortcut(ev, tx, true) {
                return true;
            }
            if s.handle_thread_list_key(ev) {
                return true;
            }
            if ev.is_command('[') && !ev.mods.shift && !ev.mods.alt {
                s.navigate_back_in_window(tx);
                return true;
            }
            if ev.is_command(']') && !ev.mods.shift && !ev.mods.alt {
                s.navigate_forward_in_window(tx);
                return true;
            }
            // If the composer has no text undo/redo history (e.g. freshly opened or auto-focused
            // when settling/selecting a thread, even if restoring a saved draft), let ⌘Z / ⇧⌘Z
            // undo or redo sidebar/settle actions. Once the user edits text in the composer,
            // ⌘Z / ⇧⌘Z strictly belongs to the composer even if undone back to empty.
            if s.composer.history_len() == (0, 0)
                && s.composer.preedit().is_none()
                && s.handle_sidebar_group_undo_key(ev, tx)
            {
                return true;
            }
            if ev.key == Key::Tab
                && !ev.mods.shift
                && !ev.mods.cmd
                && !ev.mods.ctrl
                && !ev.mods.alt
                && s.composer.text.is_empty()
                && s.composer.preedit().is_none()
                && s.active_prompt_suggestion().is_some()
            {
                return s.accept_prompt_suggestion(tx);
            }
            if !s.model_picker_open
                && let Some((_, items)) = s.composer_menu_items()
            {
                match ev.key {
                    Key::Up | Key::Down if !items.is_empty() => {
                        let delta = if ev.key == Key::Up { -1 } else { 1 };
                        s.composer_menu_index =
                            crate::app::step_selection(s.composer_menu_index, items.len(), delta);
                        tx.scroll_into_view(format!(
                            "composer-cmd/{}",
                            items[s.composer_menu_index].id
                        ));
                        return true;
                    }
                    Key::Tab if !items.is_empty() => {
                        s.composer_menu_accept(s.composer_menu_index.min(items.len() - 1));
                        tx.focus("composer-input", false);
                        return true;
                    }
                    Key::Escape => {
                        s.dismiss_composer_menu();
                        return true;
                    }
                    _ => {}
                }
            }
            // ⌥↑ at caret start edits the last queued message (`thread.editQueuedMessage`).
            if ev.key == Key::Up
                && ev.mods.alt
                && !ev.mods.cmd
                && !ev.mods.ctrl
                && !ev.mods.shift
                && s.composer.anchor == 0
                && s.composer.focus == 0
                && !tx.key_repeat()
                && s.edit_last_queued_run()
            {
                s.apply_pending_layout_effects(tx);
                return true;
            }
            // ⇧⌘↩ and ⌃↩ steer or start the first queued message (`thread.steerQueuedMessage`).
            if ev.key == Key::Enter
                && !ev.mods.alt
                && ((ev.mods.cmd && ev.mods.shift)
                    || (ev.mods.ctrl
                        && !ev.mods.cmd
                        && !ev.mods.shift
                        && (cfg!(target_os = "macos") || s.composer_is_empty())))
            {
                if !tx.key_repeat() && s.steer_first_queued_run() {
                    s.request_timeline_scroll_to_bottom(tx);
                }
                return true;
            }
            // ⌘↩ queues behind the active run when busy (`composer.sendAlternate`), or sends
            // immediately when idle (even from inside a fenced code block or trigger menu).
            if ev.key == Key::Enter && ev.mods.cmd && !ev.mods.shift && !ev.mods.alt {
                let queue_instead = s.active_thread().is_some_and(ThreadShell::is_busy)
                    && s.editing_queued_run.is_none();
                let sent = if queue_instead {
                    s.queue_composer_message()
                } else {
                    s.submit_composer()
                };
                if sent {
                    s.request_timeline_scroll_to_bottom(tx);
                }
                return true;
            }
            if !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.shift {
                if ev.key == Key::Up && s.prompt_history_step(-1) {
                    return true;
                }
                if ev.key == Key::Down && s.prompt_history_step(1) {
                    return true;
                }
            }
            false
        })
        .on_key(|s: &mut AppState, ev, tx| {
            // On a draft hero with no active text selection, `⇧⌘X` stays bound to toggling
            // Local/Worktree instead of inserting empty `~~~~` strikethrough delimiters.
            if ev.is_command('x')
                && ev.mods.shift
                && !ev.mods.alt
                && !(cfg!(target_os = "macos") && ev.mods.ctrl)
                && s.is_active_thread_draft_hero()
                && s.composer.anchor == s.composer.focus
            {
                return false;
            }
            let before = s.composer.text.clone();
            let handled = crate::composer_md::handle_markdown_key(&mut s.composer, ev);
            if handled && s.composer.text != before {
                s.after_composer_text_edit(tx);
            }
            handled
        })
        .on_submit(|s: &mut AppState, tx: &mut Tx| {
            if !s.model_picker_open
                && let Some((_, items)) = s.composer_menu_items()
                && !items.is_empty()
            {
                let idx = s.composer_menu_index.min(items.len() - 1);
                s.composer_menu_accept(idx);
                tx.focus("composer-input", false);
                return;
            }
            if s.submit_composer() {
                s.request_timeline_scroll_to_bottom(tx);
            }
        })
        .build(&input_k);
    let input = crate::composer_md::apply_composer_textarea_decorations(input, input_strikes)
        .key("composer-input");

    let editing = s.editing_queued_run.is_some();
    // An incomplete draft (e.g. uploading or editing) must never turn Send into Stop.
    let has_text = !s.composer.text.trim().is_empty();
    let stop_only = can_operate
        && !is_offline
        && is_busy
        && !editing
        && !can_send
        && !has_text
        && s.composer_attachments.is_empty()
        && s.composer_context_threads.is_empty()
        && s.composer_citations.is_empty()
        && s.composer_line_notes.is_empty();
    let has_uploading = s.has_uploading_attachments();
    let has_failed = s.has_failed_attachments();
    let can_esc_stop = s.can_esc_stop();
    let runtime_mode = active
        .map(|t| t.runtime_mode.as_str())
        .unwrap_or("full-access");
    let show_permissions = active.is_some() && !s.is_active_thread_draft_hero();
    let show_run_controls = can_operate && !is_offline && is_busy && !stop_only && !editing;

    let action_bar_ver = {
        use std::hash::{Hash, Hasher};
        let mut vh = crate::ui::theme::FastHasher::new();
        is_dark(k).hash(&mut vh);
        k.ty.ui.size.to_bits().hash(&mut vh);
        width.to_bits().hash(&mut vh);
        s.selected_thread.as_deref().hash(&mut vh);
        s.threads.rev().hash(&mut vh);
        s.archived_threads.rev().hash(&mut vh);
        s.providers.rev().hash(&mut vh);
        s.model_capability_profiles.rev().hash(&mut vh);
        can_operate.hash(&mut vh);
        is_offline.hash(&mut vh);
        editing.hash(&mut vh);
        is_busy.hash(&mut vh);
        can_send.hash(&mut vh);
        stop_only.hash(&mut vh);
        has_uploading.hash(&mut vh);
        has_failed.hash(&mut vh);
        can_esc_stop.hash(&mut vh);
        plan_mode.hash(&mut vh);
        runtime_mode.hash(&mut vh);
        show_permissions.hash(&mut vh);
        show_run_controls.hash(&mut vh);
        has_text.hash(&mut vh);
        s.speech_listening.hash(&mut vh);
        s.dictating_master().hash(&mut vh);
        s.dictating_master_new_work().hash(&mut vh);
        s.dictating_pr().hash(&mut vh);
        if s.speech_listening {
            s.speech_level.to_bits().hash(&mut vh);
        }
        s.composer_stashes.len().hash(&mut vh);
        s.composer_stash_menu_open.hash(&mut vh);
        s.model_picker_open.hash(&mut vh);
        s.model_picker_permissions_open.hash(&mut vh);
        vh.finish()
    };

    let action_row = crate::ui::custom::memo("composer-action-bar", action_bar_ver, || {
        let (send_icon, send_label) = if stop_only {
            (&ICON_STOP, "Stop generation")
        } else if is_offline {
            (&ICON_SEND, "Server is offline")
        } else if has_uploading {
            (&ICON_SEND, "Waiting for attachments to upload")
        } else if has_failed {
            (&ICON_SEND, "Retry or remove failed attachments before sending")
        } else if editing {
            (&ICON_CHECK, "Save queued message")
        } else if is_busy {
            (&ICON_SEND, "Send now to steer the current run")
        } else {
            (&ICON_SEND, "Send message")
        };
        let send_btn = round_action_icon_btn(
            "composer-send",
            RoundAction::of(can_send, stop_only),
            send_icon,
            (
                send_label,
                if stop_only {
                    can_esc_stop.then_some("Esc ×2")
                } else {
                    can_send.then_some("↩")
                },
            ),
            !can_send && !stop_only,
            move |s: &mut AppState, tx: &mut Tx| {
                if stop_only {
                    s.stop_active_thread();
                } else if s.submit_composer() {
                    s.request_timeline_scroll_to_bottom(tx);
                    tx.focus("composer-input", false);
                }
            },
            k,
        );

        let attach_btn = icon_tooltip(
            IconButton::new(&ICON_PAPERCLIP)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Large)
                .label("Attach files or images")
                .on_press(|_: &mut AppState, tx: &mut Tx| {
                    let options = FileDialogOptions {
                        title: "Attach images or files".into(),
                        ..Default::default()
                    };
                    tx.open_files(options, |s: &mut AppState, result, tx| match result {
                        Ok(Some(paths)) if !paths.is_empty() => {
                            s.attach_files_from_paths(&paths);
                            s.composer.focused = true;
                            tx.focus("composer-input", false);
                        }
                        Ok(_) => {}
                        Err(err) => {
                            s.error_banner = Some(format!("Could not open file picker: {err}"));
                        }
                    });
                })
                .build(k),
            "composer-attach",
            "Attach files or images",
            None,
            Placement::Top,
        );

        // What the bar holds beside the model, so that its name is never cut to a fragment: with
        // less room than this the tools get a row of their own.
        let scale = k.ty.ui.size / 13.0;
        let min_inline_width = 28.0 + 2.0 * ICON_TOOL + 2.0 + PLAN_ROOM * scale
            + if has_text { ICON_TOOL } else { 0.0 }
            + if show_permissions { PERMISSION_ROOM * scale } else { 0.0 }
            + if s.composer_stashes.is_empty() { 0.0 } else { 86.0 * scale }
            + if s.speech_listening { 90.0 } else { 0.0 }
            + model_button_room(s, active, k)
            + if show_run_controls { ROUND_ACTION + 6.0 } else { 0.0 }
            + if show_run_controls && can_send { 70.0 * scale } else { 0.0 }
            + ROUND_ACTION
            + 6.0;
        let split_tools = width < min_inline_width;
        // The effort goes before the bar takes a second row; the tooltip still says it.
        let compact_model = !split_tools && width < min_inline_width + 50.0;
        let model_trigger = model_button(s, None, compact_model, k);

        let mut tools = row()
            .key("composer-tools")
            .gap(4.0)
            .center_y()
            .child(attach_btn);

        if cfg!(target_os = "macos")
            && s.speech_listening
            && !s.dictating_master()
            && !s.dictating_master_new_work()
            && !s.dictating_pr()
        {
            tools = tools.child(voice_listening_pill(
                "composer-mic-btn",
                s.speech_level,
                width >= 550.0,
                k,
            ));
        } else if cfg!(target_os = "macos") {
            tools = tools.child(icon_tooltip(
                IconButton::new(&ICON_MIC)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Large)
                    .label("Dictate with macOS Speech")
                    .on_press(|s: &mut AppState| s.toggle_speech_dictation())
                    .build(k),
                "composer-mic-btn",
                "Voice dictation (macOS Speech)",
                Some("⇧⌘D"),
                Placement::Top,
            ));
        }

        if has_text {
            tools = tools.child(icon_tooltip(
                IconButton::new(&ICON_STASH)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Large)
                    .label("Stash draft (⌘S)")
                    .on_press(|s: &mut AppState| {
                        s.stash_current_composer_draft();
                    })
                    .build(k),
                "composer-stash-btn",
                "Stash draft",
                Some("⌘S"),
                Placement::Top,
            ));
        }
        if !s.composer_stashes.is_empty() {
            let stash_count = s.composer_stashes.len();
            tools = tools.child(
                row()
                    .key("composer-stash-menu-btn")
                    .role("button")
                    .label(format!("Stashed drafts ({stash_count})"))
                    .h(CONTROL_H_TOOLBAR)
                    .px(8.0)
                    .gap(5.0)
                    .radius(k.radius.md)
                    .center_y()
                    .cursor(Cursor::Pointer)
                    .hover_fill(c.layer_02)
                    .fill(if s.composer_stash_menu_open {
                        c.layer_02
                    } else {
                        Color::TRANSPARENT
                    })
                    .on_press(|s: &mut AppState| s.toggle_composer_stash_menu())
                    .child(icon(&ICON_STASHED, 13.0).color(c.icon_muted))
                    .child(
                        text(if width < 550.0 {
                            stash_count.to_string()
                        } else {
                            format!("Stash {stash_count}")
                        })
                        .font(meta_medium_font(k))
                        .color(c.text_muted),
                    ),
            );
        }

        if active.is_some() {
            tools = tools.child(plan_button(None, plan_mode, k));
        }
        if show_permissions {
            tools = tools.child(permission_button(s, None, runtime_mode, k));
        }

        let mut actions = row().key("composer-actions").gap(6.0).center_y();
        if split_tools {
            actions = actions.w_full().child(model_trigger).child(el().grow(1.0));
        } else {
            actions = actions
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(el().grow(1.0))
                .child(model_trigger);
        }
        if show_run_controls {
            if can_send {
                actions = actions.child(icon_tooltip(
                    Button::new("Queue")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Regular)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            if s.queue_composer_message() {
                                tx.focus("composer-input", false);
                            }
                        })
                        .build(k)
                        .h(CONTROL_H_TOOLBAR)
                        .radius(k.radius.md),
                    "composer-queue-btn",
                    "Send after the current run",
                    Some("⌘↩"),
                    Placement::Top,
                ));
            }
            actions = actions.child(round_action_icon_btn(
                "composer-stop",
                RoundAction::Stop,
                &ICON_STOP,
                ("Stop generation", can_esc_stop.then_some("Esc ×2")),
                false,
                |s: &mut AppState| s.stop_active_thread(),
                k,
            ));
        }
        actions = actions.child(send_btn);
        if split_tools {
            col().w_full().gap(6.0).child(tools).child(actions)
        } else {
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(tools)
                .child(actions)
        }
    });

    if s.esc_stop_armed() {
        shell = shell.child(
            text("Press Esc again to stop")
                .key("composer-esc-stop-hint")
                .font(k.ty.small_medium)
                .color(c.warning.fg),
        );
    }

    if s.editing_queued_run.is_some() {
        shell = shell.child(composer_banner(
            "composer-editing-queued-banner",
            (
                "composer-editing-queued-cancel",
                "Cancel editing queued message",
                AppState::cancel_edit_queued_run,
            ),
            (&ICON_PEN, c.bg_accent),
            ("Editing queued message · press Enter to save", c.text_base),
            c.bg_accent.alpha(0.5),
            k,
        ));
    }

    if s.is_fresh_session_armed() {
        shell = shell.child(composer_banner(
            "composer-fresh-session-banner",
            (
                "composer-fresh-session-cancel",
                "Cancel fresh session",
                AppState::disarm_fresh_session,
            ),
            (&ICON_SPARK, c.info.fg),
            (
                "Next message starts a fresh session · earlier messages stay visible",
                c.text_muted,
            ),
            c.border_weak,
            k,
        ));
    }

    if let Some(tid) = s.selected_thread.as_ref().filter(|tid| s.custom.is_linked(tid)) {
        shell = shell.child(crate::ui::custom::card::linked_banner(tid, k));
    }

    if let Some(sug) = s.active_prompt_suggestion() {
        let suggestion_text = sug.text.clone();
        shell = shell.child(
            row()
                .key("composer-prompt-suggestion")
                .w_full()
                .px(12.0)
                .py(6.0)
                .gap(8.0)
                .radius(10.0)
                .center_y()
                .fill(c.layer_01)
                .border(1.0, c.border_weak)
                .child(
                    row()
                        .key("composer-prompt-suggestion-accept")
                        .role("button")
                        .label(format!("Use suggested prompt: {suggestion_text}"))
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(7.0)
                        .center_y()
                        .cursor(Cursor::Pointer)
                        .tab_stop(k)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            s.accept_prompt_suggestion(tx);
                        })
                        .child(icon(&ICON_SPARK, 12.0).color(c.bg_accent).shrink_by(0.0))
                        .child(
                            text(suggestion_text.clone())
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .font(k.ty.small)
                                .color(c.text_base)
                                .truncate()
                                .help_when_truncated(suggestion_text),
                        )
                        .child(
                            row()
                                .px(5.0)
                                .py(1.0)
                                .radius(4.0)
                                .fill(c.layer_02)
                                .border(1.0, c.border_weak)
                                .shrink_by(0.0)
                                .child(text("Tab").font(meta_font(k)).color(c.text_faint)),
                        ),
                )
                .child(
                    close_icon_btn(18.0, "Dismiss prompt suggestion", k)
                        .key("composer-prompt-suggestion-dismiss")
                        .hover_fill(c.layer_02)
                        .on_press(|s: &mut AppState| s.dismiss_prompt_suggestion()),
                ),
        );
    }

    let in_hub_sheet = s.is_master_focused_thread_sheet_open();
    let composer_active_on_screen = s.is_chat_composer_on_screen()
        || (in_hub_sheet
            && s.active_modal == crate::app::ActiveModal::None
            && !s.is_master_new_work_popup_visible()
            && s.renaming_thread.is_none());
    let has_keyboard = s.composer.focused
        && composer_active_on_screen
        && (!pending_ui_expanded || !s.composer.text.is_empty());
    let mut card = typing_card("composer-card", Rim::of(has_keyboard, has_two_composers(s)), k);
    if s.composer_drop_hover {
        card = card.fill(c.layer_02).border(1.5, c.bg_accent);
    } else if pending_ui_expanded && !has_keyboard {
        card = card.border(1.0, c.border_weak);
    }
    let mut card = attach_composer_file_drop(card);

    if s.composer_drop_hover {
        card = card.child(drop_hint("composer-drop-hint", k));
    }

    if !s.composer_fanout_models.is_empty() {
        let mut fan_strip = row()
            .key("composer-fanout-strip")
            .w_full()
            .gap(6.0)
            .center_y()
            .scroll_x()
            .scroll_x_wheel(true)
            .scroll_edge_fade(SCROLL_FADE)
            .child(group_label("Compare", Some(s.composer_fanout_models.len()), k));
        for fm in &s.composer_fanout_models {
            let prov = fm.provider_label().to_owned();
            let slug = fm.model.clone();
            let label = s.model_name(fm);
            fan_strip = fan_strip.child(
                row()
                    .key(format!("fanout-chip/{prov}/{slug}"))
                    .h(24.0)
                    .px(7.0)
                    .gap(5.0)
                    .radius(6.0)
                    .center_y()
                    .fill(c.bg_accent.alpha(0.14))
                    .border(1.0, c.bg_accent.alpha(0.35))
                    .child(text(label).font(k.ty.small_medium).color(c.text_base))
                    .child(
                        close_icon_btn(14.0, "Remove model from comparison", k)
                            .hover_fill(c.layer_03)
                            .on_press(move |s: &mut AppState| s.remove_fanout_model(&prov, &slug)),
                    ),
            );
        }
        fan_strip = fan_strip.child(el().grow(1.0)).child(
            row()
                .key("fanout-clear-btn")
                .role("button")
                .label("Clear multi-model comparison")
                .px(6.0)
                .py(2.0)
                .radius(5.0)
                .cursor(Cursor::Pointer)
                .hover_fill(c.layer_02)
                .on_press(|s: &mut AppState| s.clear_fanout_models())
                .child(text("Clear").font(k.ty.small).color(c.text_faint)),
        );
        card = card.child(fan_strip);
    }

    if !s.composer_attachments.is_empty()
        || !s.composer_context_threads.is_empty()
        || !s.composer_citations.is_empty()
        || !s.composer_line_notes.is_empty()
    {
        let mut att_strip = row()
            .key("composer-attachments")
            .w_full()
            .gap(6.0)
            .scroll_x()
            .scroll_x_wheel(true)
            .scroll_edge_fade(SCROLL_FADE);
        for (cit_idx, cit) in s.composer_citations.iter().enumerate() {
            att_strip = att_strip.child(citation_chip(None, cit_idx, cit, k));
        }
        att_strip = att_strip.children(s.composer_line_notes.iter().map(|note| note_chip(note, k)));
        for (_, ctx_tid, ctx_title) in &s.composer_context_threads {
            let tid_rm = ctx_tid.clone();
            let tid_open = ctx_tid.clone();
            let chip = row()
                .key(format!("composer-ctx-thread/{ctx_tid}"))
                .h(26.0)
                .px(8.0)
                .gap(5.0)
                .radius(7.0)
                .center_y()
                .fill(c.layer_02)
                .border(1.0, c.border_weak)
                .child(
                    row()
                        .role("button")
                        .label(format!("Open side chat: {ctx_title}"))
                        .tab_stop(k)
                        .gap(5.0)
                        .center_y()
                        .cursor(Cursor::Pointer)
                        .on_press(move |s: &mut AppState| s.reopen_existing_side_chat(&tid_open))
                        .child(icon(&ICON_COMPOSE, 12.0).color(c.bg_accent))
                        .child(
                            text(ctx_title.clone())
                                .max_w(160.0)
                                .font(k.ty.small_medium)
                                .color(c.text_base)
                                .truncate(),
                        ),
                )
                .child(
                    close_icon_btn(16.0, "Remove side chat reference", k)
                        .key(format!("composer-ctx-rm/{ctx_tid}"))
                        .hover_fill(c.layer_03)
                        .on_press(move |s: &mut AppState| s.remove_composer_context_thread(&tid_rm)),
                );
            att_strip = att_strip.child(chip);
        }
        for att in &s.composer_attachments {
            att_strip = att_strip.child(render_attachment_chip(att, can_draft, None, k));
        }
        att_strip = att_strip.child(el().grow(1.0));
        card = card.child(att_strip);
    }

    let disabled_hint = (!can_draft && s.composer.text.is_empty()).then(|| {
        if !s.connection.is_live() && s.bridge.is_some() {
            "Connect to a T3 Code server (⇧⌘,) to start messaging…"
        } else {
            "Read-only session — orchestration:operate scope required"
        }
    });
    let input_box = col()
        .w_full()
        .py(4.0)
        .child(with_disabled_hint(input, disabled_hint, &input_k));
    let card = card.child(input_box).child(action_row);

    if let Some(offline_banner) = render_offline_composer_banner(
        s,
        width,
        ("banner-offline", "banner-offline-disconnect", "banner-offline-retry"),
        6.0,
        k,
    ) {
        shell = shell.child(offline_banner);
    }

    frame.child(shell.child(card))
}

/// Renders Electron's `ComposerPendingUserInputPanel` docked directly above the composer card,
/// complete with stepped `1/N` navigation, radio/checkbox option rows with shortcut badges, a
/// dedicated custom-answer `TextInput`, and `Back` / `Next` / `Submit answers` controls.
fn render_pending_user_input_panel(
    s: &AppState,
    req_key: RuntimeKey,
    questions: &[UserInputQuestion],
    dismissible: bool,
    k: &Kit,
) -> El {
    let k = &crate::ui::custom::kit::solid(k);
    let c = &k.c;
    let dark = is_dark(k);
    let total = questions.len();
    let idx = s.active_question_index(&req_key, total);
    let Some(active_q) = questions.get(idx) else {
        return el();
    };
    let collapsed = s.runtime_requests.collapsed_questions.contains(&req_key);
    let pending = s.runtime_requests.sending.get(&req_key);
    let sending = pending.is_some();
    let dismissing = pending == Some(&"dismissed");
    let enabled = s.can_respond() && !sending;
    let draft = s
        .runtime_requests
        .drafts
        .get(&req_key)
        .and_then(|m| m.get(&active_q.id));
    let edit_ref = s.pending_question_custom_edit(&req_key, &active_q.id);
    let custom_active = !edit_ref.text.trim().is_empty()
        || matches!(draft, Some(QuestionDraft::Custom(ed)) if !ed.text.trim().is_empty());
    let custom_focused = edit_ref.focused;
    let shortcut_prefix = if custom_focused || s.composer.focused {
        "⌥"
    } else {
        ""
    };

    let header_title = if active_q.header.trim().is_empty() {
        "Question".to_owned()
    } else {
        active_q.header.clone()
    };

    let key_toggle = req_key.clone();
    let mut header = row()
        .key("composer-ui-toggle")
        .role("button")
        .label(if collapsed {
            "Show question and options"
        } else {
            "Hide question and options"
        })
        .w_full()
        .px(14.0)
        .py(8.0)
        .gap(8.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .hover_fill(c.layer_02.alpha(0.55))
        .on_press(move |s: &mut AppState| s.toggle_pending_question_collapsed(key_toggle.clone()))
        .child(
            text(header_title)
                .font(k.ty.small_medium)
                .color(c.info.fg)
                .shrink_by(0.0),
        );

    if collapsed {
        header = header
            .child(text("·").font(k.ty.small).color(c.text_faint))
            .child(
                text(active_q.question.clone())
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .font(k.ty.small)
                    .color(c.text_muted)
                    .truncate(),
            );
    } else {
        header = header.child(el().grow(1.0));
    }

    if total > 1 {
        header = header.child(
            text(format!("{}/{total}", idx + 1))
                .font(k.ty.small.mono())
                .color(c.text_muted)
                .shrink_by(0.0),
        );
    }
    header = header.child(
        icon(
            if collapsed {
                &ICON_CHEVRON_DOWN
            } else {
                &ICON_CHEVRON_UP
            },
            13.0,
        )
        .color(c.icon_muted)
        .shrink_by(0.0),
    );

    if dismissing {
        header = header.child(text("Dismissing…").font(k.ty.small).color(c.text_muted));
    } else if dismissible && enabled {
        let key_dismiss = req_key.clone();
        header = header.child(icon_tooltip(
            close_icon_btn(20.0, "Dismiss question without answering", k).on_press(
                move |s: &mut AppState| {
                    s.dismiss_pending_user_input(key_dismiss.clone());
                },
            ),
            "composer-ui-dismiss",
            "Dismiss question without answering",
            None,
            Placement::Top,
        ));
    }

    let mut panel = col()
        .key("composer-user-input-panel")
        .w_full()
        .radius(if collapsed { 12.0 } else { 16.0 })
        .fill(c.layer_01)
        .border(1.0, c.border_base)
        .drop_shadow(
            0.0,
            3.0,
            12.0,
            Color::BLACK.alpha(if dark { 0.16 } else { 0.06 }),
        )
        .clip_rounded(if collapsed { 12.0 } else { 16.0 })
        .child(header);

    if !collapsed {
        let mut body = col().w_full().px(14.0).pb(10.0).pt(2.0).gap(8.0);
        body = body.child(
            text(active_q.question.clone())
                .w_full()
                .min_w(0.0)
                .font(k.ty.ui_medium)
                .color(c.text_base)
                .wrap_anywhere(),
        );
        if active_q.multi_select {
            let hint = match active_q.min_selections {
                Some(n) => format!("Select at least {n}"),
                None => "Select all that apply".to_owned(),
            };
            body = body.child(text(hint).font(k.ty.small).color(c.text_muted));
        }

        if !active_q.options.is_empty() {
            let mut opts_col = col().w_full().gap(5.0);
            for (opt_idx, opt) in active_q.options.iter().enumerate() {
                let value = opt.value.as_ref().unwrap_or(&opt.label).clone();
                let is_selected = !custom_active && draft.is_some_and(|d| d.selected(&value));
                let shortcut = (opt_idx < 9).then(|| format!("{shortcut_prefix}{}", opt_idx + 1));
                opts_col = opts_col.child(crate::ui::timeline::question_option_row(
                    format!("composer-qopt/{}/{opt_idx}", active_q.id),
                    req_key.clone(),
                    active_q,
                    opt,
                    value,
                    is_selected,
                    enabled,
                    shortcut,
                    true,
                    k,
                ));
            }
            body = body.child(opts_col);
        }

        // Dedicated custom-answer TextInput styled seamlessly with the card's surface ladder.
        let must_select = active_q.multi_select
            && active_q.required == Some(true)
            && active_q.min_selections.is_some();
        let allow_custom = active_q.allow_custom && !must_select;
        if allow_custom && enabled {
            let initial_ans = active_q.initial_answer.clone().unwrap_or_default();
            let key_edit = req_key.clone();
            let qid_edit = active_q.id.clone();
            let key_submit = req_key.clone();
            let placeholder = if active_q.options.is_empty() {
                "Type your answer…"
            } else {
                "Or type a custom answer…"
            };
            let q_input_key = format!("composer-qinput/{}/{}", req_key.request_id, active_q.id);
            let input_field = TextInput::new(edit_ref)
                .plain()
                .width(None)
                .placeholder(placeholder)
                .on_edit(move |s: &mut AppState| {
                    s.pending_question_custom_edit_mut(
                        key_edit.clone(),
                        qid_edit.clone(),
                        initial_ans.clone(),
                    )
                })
                .on_submit(move |s: &mut AppState, _tx: &mut Tx| {
                    s.advance_or_submit_pending_question(key_submit.clone());
                })
                .on_key_preview(|s: &mut AppState, ev, tx| {
                    s.handle_pending_question_shortcut(ev, tx, true)
                })
                .build(k)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .key(q_input_key);
            body = body.child(
                row()
                    .w_full()
                    .min_h(34.0)
                    .px(10.0)
                    .py(5.0)
                    .radius(8.0)
                    .center_y()
                    .fill(c.layer_02.alpha(0.55))
                    .border(
                        1.0,
                        if custom_focused {
                            c.border_focus.alpha(0.75)
                        } else {
                            c.border_weak
                        },
                    )
                    .child(input_field),
            );
        }

        panel = panel.child(
            col()
                .key(format!("composer-ui-scroll/{}", active_q.id))
                .w_full()
                .max_h(260.0)
                .scroll(rune::ScrollSpec {
                    stick_bottom: false,
                })
                .child(body),
        );

        let is_last = idx + 1 >= total;
        let can_advance = s.question_can_advance(&req_key, active_q);
        let all_complete = s.runtime_requests.answers(&req_key, questions).is_some();
        let answered_count = questions
            .iter()
            .filter(|q| s.question_can_advance(&req_key, q))
            .count();

        let status_hint = if dismissing {
            "Waiting for the server…".to_owned()
        } else if sending {
            "Sending your answer…".to_owned()
        } else if !enabled {
            "Reconnect to answer this question".to_owned()
        } else if total > 1 {
            format!("Answered {answered_count} of {total}")
        } else if !active_q.options.is_empty() {
            "Pick an option or type a custom answer".to_owned()
        } else {
            "Press Enter to submit".to_owned()
        };

        let mut footer = row()
            .w_full()
            .px(14.0)
            .py(8.0)
            .gap(8.0)
            .center_y()
            .fill(c.layer_02.alpha(0.35))
            .child(
                text(status_hint)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .font(k.ty.small)
                    .color(c.text_muted)
                    .truncate(),
            );

        if idx > 0 {
            let key_back = req_key.clone();
            footer = footer.child(
                Button::new("Back")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .disabled(sending)
                    .on_press(move |s: &mut AppState| s.previous_pending_question(key_back.clone()))
                    .build(k)
                    .key("composer-ui-back"),
            );
        }

        if !is_last {
            let key_next = req_key.clone();
            footer = footer.child(
                Button::new("Next")
                    .variant(ButtonVariant::Contrast)
                    .control_size(ControlSize::Small)
                    .disabled(!enabled || !can_advance)
                    .on_press(move |s: &mut AppState| {
                        s.advance_or_submit_pending_question(key_next.clone());
                    })
                    .build(k)
                    .key("composer-ui-next"),
            );
        } else {
            let key_submit = req_key.clone();
            let submit_lbl = if dismissing {
                "Dismiss"
            } else if sending {
                "Sending…"
            } else if total == 1 {
                "Submit answer"
            } else {
                "Submit answers"
            };
            footer = footer.child(
                Button::new(submit_lbl)
                    .variant(ButtonVariant::Contrast)
                    .control_size(ControlSize::Small)
                    .disabled(!enabled || !all_complete)
                    .on_press(move |s: &mut AppState| s.submit_answers(key_submit.clone()))
                    .build(k)
                    .key("composer-ui-submit"),
            );
        }

        panel = panel
            .child(h_rule(k))
            .child(footer);
    }

    panel
}

fn reply_input(
    edit: &rune::TextEdit,
    plan_mode: bool,
    k: &Kit,
) -> (TextArea, Vec<(usize, usize, Option<Color>)>) {
    let decos = crate::composer_md::composer_decorations(edit, k);
    let area = TextArea::new(edit)
        .plain()
        .width(None)
        .placeholder(if plan_mode {
            "Describe what you want to plan…"
        } else {
            "Ask anything…"
        })
        .auto_grow(1, 10)
        .max_height(240.0)
        .scroll_bar(true)
        .decorations(decos.spans);
    (area, decos.strikes)
}

pub(super) fn popout_composer(s: &AppState, thread_id: &str, scroll_key: &str, k: &Kit) -> El {
    let shell = col()
        .key(format!("popout-composer/{thread_id}"))
        .w_full()
        .px(14.0)
        .py(12.0)
        .fill(k.c.bg_deep);
    if !s.can_draft_composer() {
        return shell.child(composer_status(s, k).key(format!("popout-status/{thread_id}")));
    }

    let thread = s.thread_by_id(thread_id);
    let plan = thread.is_some_and(|t| t.interaction_mode == "plan");
    let fallback = crate::composer_md::new_edit("");
    let draft = s.popout_composers.get(thread_id).unwrap_or(&fallback);
    let edit = thread_id.to_owned();
    let paste = thread_id.to_owned();
    let key = thread_id.to_owned();
    let stop = thread_id.to_owned();
    let send = {
        let thread_id = thread_id.to_owned();
        let scroll_key = scroll_key.to_owned();
        move |s: &mut AppState, tx: &mut Tx| {
            if s.can_send_popout(&thread_id) {
                s.send_popout_message(&thread_id);
                tx.scroll_to_bottom(&scroll_key);
                tx.focus(format!("popout-input/{thread_id}"), false);
            }
        }
    };
    let cmd_send = send.clone();
    let popout_input_k = flush_textarea_kit(k);
    let (popout_area, popout_strikes) = reply_input(draft, plan, &popout_input_k);
    let input = popout_area
        .on_edit(move |s: &mut AppState| s.popout_composer_mut(&edit))
        .on_input_paste(move |s: &mut AppState, content, _| {
            if !s.can_draft_composer() {
                return true;
            }
            if !content.files().is_empty() {
                s.attach_paths_to(Some(&paste), content.files());
                return true;
            }
            if let Some(img) = content.image() {
                s.attach_png_to(Some(&paste), img.png());
                return true;
            }
            crate::composer_md::try_paste_html_fallback(
                s.popout_composer_mut(&paste),
                content.text(),
                content.html(),
            )
        })
        .on_key_preview(move |s: &mut AppState, ev, tx| {
            if ev.key == Key::Enter && ev.mods.cmd && !ev.mods.shift && !ev.mods.alt {
                cmd_send(s, tx);
                return true;
            }
            false
        })
        .on_key(move |s: &mut AppState, ev, _| {
            crate::composer_md::handle_markdown_key(s.popout_composer_mut(&key), ev)
        })
        .on_submit(send.clone())
        .build(&popout_input_k);
    let input = crate::composer_md::apply_composer_textarea_decorations(input, popout_strikes)
        .w_full()
        .py(4.0)
        .key(format!("popout-input/{thread_id}"));
    let files = s.popout_attachments(thread_id);
    let mut card = typing_card(
        format!("popout-composer-card/{thread_id}"),
        Rim::of(draft.focused, false),
        k,
    );
    if !files.is_empty() {
        card = card.child(
            row()
                .key(format!("popout-attachments/{thread_id}"))
                .w_full()
                .gap(6.0)
                .scroll_x()
                .scroll_x_wheel(true)
                .scroll_edge_fade(SCROLL_FADE)
                .children(
                    files
                        .iter()
                        .map(|a| render_attachment_chip(a, true, Some(thread_id), k)),
                ),
        );
    }
    let actions = row()
        .key(format!("popout-actions/{thread_id}"))
        .w_full()
        .gap(6.0)
        .center_y()
        .children(thread.map(|t| {
            let mode = if plan { "Plan" } else { "Chat" };
            text(format!("{}  ·  {mode}", t.model_selection.display_label()))
                .key(format!("popout-model/{thread_id}"))
                .font(k.ty.small_medium)
                .color(k.c.text_muted)
                .shrink()
                .min_w(0.0)
                .truncate()
        }))
        .child(el().grow(1.0))
        .children(s.is_thread_effectively_busy(thread_id).then(|| {
            Button::new("Stop thread")
                .icon(&ICON_STOP)
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Outline)
                .on_press(move |s: &mut AppState| s.stop_thread_by_id(&stop))
                .build(k)
                .key(format!("popout-stop/{thread_id}"))
        }))
        .child(
            Button::new("Send")
                .icon(&ICON_SEND)
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Contrast)
                .disabled(!s.can_send_popout(thread_id))
                .on_press(send)
                .build(k)
                .key(format!("popout-send/{thread_id}")),
        );
    shell
        .gap(6.0)
        .children(render_run_stop(s, thread_id, k))
        .children(render_offline_composer_banner(
            s,
            520.0,
            (
                format!("banner-offline-popout/{thread_id}"),
                format!("banner-offline-popout-disconnect/{thread_id}"),
                format!("banner-offline-popout-retry/{thread_id}"),
            ),
            6.0,
            k,
        ))
        .child(card.child(input).child(actions))
}

pub fn side_chat_composer(s: &AppState, thread_id: &str, scroll_key: &str, k: &Kit) -> El {
    let shell = col()
        .key(format!("side-chat-composer-shell/{thread_id}"))
        .w_full()
        // As far in as the messages above it.
        .px(16.0)
        .pb(14.0)
        .pt(6.0);
    if !s.can_draft_composer() {
        return shell.child(composer_status(s, k).key(format!("side-chat-status/{thread_id}")));
    }
    let side_thr = s.thread_by_id(thread_id).or_else(|| s.active_thread());
    let is_busy = side_thr.is_some_and(ThreadShell::is_busy);
    let fallback_edit = crate::composer_md::new_edit("");
    let edit_ref = s
        .side_chat_composers
        .get(thread_id)
        .unwrap_or(&fallback_edit);
    let side_citations = s
        .side_chat_citations
        .get(thread_id)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let can_send = !s.is_connection_offline()
        && (!edit_ref.text.trim().is_empty() || !side_citations.is_empty());
    let plan_mode = side_thr.is_some_and(|t| t.interaction_mode == "plan");

    let tid_edit = thread_id.to_owned();
    let tid_paste = thread_id.to_owned();
    let tid_key_prev = thread_id.to_owned();
    let tid_key_md = thread_id.to_owned();
    let tid_key_submit = thread_id.to_owned();
    let sk_key_submit = scroll_key.to_owned();
    let tid_submit = thread_id.to_owned();
    let sk_submit = scroll_key.to_owned();
    let tid_send = thread_id.to_owned();
    let sk_send = scroll_key.to_owned();
    let tid_stop = thread_id.to_owned();
    let tid_stop_btn = thread_id.to_owned();

    let sc_input_k = flush_textarea_kit(k);
    let (sc_area, sc_strikes) = reply_input(edit_ref, plan_mode, &sc_input_k);
    let input = sc_area
        .on_edit(move |s: &mut AppState| s.side_chat_composer_mut(&tid_edit))
        .on_input_paste(move |s: &mut AppState, content, _| {
            if !s.can_draft_composer() {
                return false;
            }
            // Side chats take text only. Left unclaimed, a file would go to the main chat.
            let has_file = !content.files().is_empty();
            if has_file || (content.image().is_some() && content.text().is_empty()) {
                s.set_notice_banner(
                    "Side chats can't take images or files. Attach them in the main chat.",
                );
                return true;
            }
            crate::composer_md::try_paste_html_fallback(
                s.side_chat_composer_mut(&tid_paste),
                content.text(),
                content.html(),
            )
        })
        .on_key_preview(move |s: &mut AppState, ev, tx| {
            if s.handle_thread_list_key(ev) {
                return true;
            }
            if ev.is_command('[') && !ev.mods.shift && !ev.mods.alt {
                s.navigate_back_in_window(tx);
                return true;
            }
            if ev.is_command(']') && !ev.mods.shift && !ev.mods.alt {
                s.navigate_forward_in_window(tx);
                return true;
            }
            if s.side_chat_composers
                .get(&tid_key_prev)
                .is_some_and(|ed| ed.history_len() == (0, 0) && ed.preedit().is_none())
                && s.handle_sidebar_group_undo_key(ev, tx)
            {
                return true;
            }
            if ev.mods.shift && !ev.mods.alt && (ev.is_command('m') || ev.is_command('e')) {
                s.toggle_side_chat_model_picker(&tid_key_prev);
                return true;
            }
            if ev.mods.shift && !ev.mods.alt && ev.is_command('a') {
                s.toggle_thread_interaction_mode(&tid_key_prev);
                return true;
            }
            if ev.key == Key::Enter && ev.mods.cmd && !ev.mods.shift && !ev.mods.alt {
                s.send_side_chat_message(&tid_key_submit);
                tx.scroll_to_bottom(&sk_key_submit);
                return true;
            }
            false
        })
        .on_key(move |s: &mut AppState, ev, _| {
            crate::composer_md::handle_markdown_key(s.side_chat_composer_mut(&tid_key_md), ev)
        })
        .on_submit(move |s: &mut AppState, tx: &mut Tx| {
            s.send_side_chat_message(&tid_submit);
            tx.scroll_to_bottom(&sk_submit);
        })
        .build(&sc_input_k);
    let input = crate::composer_md::apply_composer_textarea_decorations(input, sc_strikes)
        .w_full()
        .py(4.0)
        .key(format!("side-chat-input/{thread_id}"));

    let send_action_label = if is_busy && !can_send {
        "Stop generation"
    } else if is_busy {
        "Steer side chat"
    } else {
        "Send message"
    };
    let send_shortcut = if is_busy && !can_send { None } else { Some("↩") };
    let send_btn = round_action_icon_btn(
        format!("side-chat-send/{thread_id}"),
        RoundAction::of(can_send, is_busy && !can_send),
        if is_busy && !can_send {
            &ICON_STOP
        } else {
            &ICON_SEND
        },
        (send_action_label, send_shortcut),
        !can_send && !is_busy,
        move |s: &mut AppState, tx: &mut Tx| {
            let busy_now = s.thread_by_id(&tid_stop).is_some_and(ThreadShell::is_busy);
            let has_content = s
                .side_chat_composers
                .get(&tid_send)
                .is_some_and(|e| !e.text.trim().is_empty())
                || s.side_chat_citations
                    .get(&tid_send)
                    .is_some_and(|c| !c.is_empty());
            if !has_content && busy_now {
                s.interrupt_side_chat(&tid_stop);
            } else {
                s.send_side_chat_message(&tid_send);
                tx.scroll_to_bottom(&sk_send);
                tx.focus(format!("side-chat-input/{tid_send}"), false);
            }
        },
        k,
    );

    let runtime_mode = side_thr.map_or("full-access", |thread| thread.runtime_mode.as_str());
    let measured = s.right_panel_w.get();
    let width = if measured > 0.0 { measured } else { s.inspector.width() };
    let scale = k.ty.ui.size / 13.0;
    let min_inline = 32.0 + 28.0 + (PLAN_ROOM + PERMISSION_ROOM) * scale
        + model_button_room(s, side_thr, k)
        + if is_busy && can_send { ROUND_ACTION + 6.0 } else { 0.0 }
        + ROUND_ACTION
        + 8.0;
    let split_tools = width < min_inline;
    let tools = row()
        .key(format!("side-chat-tools/{thread_id}"))
        .gap(4.0)
        .center_y()
        .flex_wrap()
        .child(plan_button(Some(thread_id), plan_mode, k))
        .child(permission_button(s, Some(thread_id), runtime_mode, k));
    let model = model_button(s, Some(thread_id), width < min_inline + 60.0, k);
    let actions = row()
        .key(format!("side-chat-actions/{thread_id}"))
        .w_full()
        .gap(6.0)
        .center_y();
    let mut actions = if split_tools {
        actions.child(model).child(el().grow(1.0))
    } else {
        actions.child(el().grow(1.0)).child(model)
    };

    if is_busy && can_send {
        actions = actions.child(round_action_icon_btn(
            format!("side-chat-stop/{thread_id}"),
            RoundAction::Stop,
            &ICON_STOP,
            ("Stop side chat", None),
            false,
            move |s: &mut AppState| s.interrupt_side_chat(&tid_stop_btn),
            k,
        ));
    }
    let mut card = typing_card(
        format!("side-chat-composer-card/{thread_id}"),
        Rim::of(
            edit_ref.focused && s.active_modal == crate::app::ActiveModal::None,
            has_two_composers(s),
        ),
        k,
    );
    if !side_citations.is_empty() {
        let mut cit_strip = row()
            .key(format!("side-chat-citations/{thread_id}"))
            .w_full()
            .gap(6.0)
            .scroll_x()
            .scroll_x_wheel(true)
            .scroll_edge_fade(SCROLL_FADE);
        for (cit_idx, cit) in side_citations.iter().enumerate() {
            cit_strip = cit_strip.child(citation_chip(Some(thread_id), cit_idx, cit, k));
        }
        card = card.child(cit_strip);
    }
    let actions = actions.child(send_btn);
    let toolbar = if split_tools {
        col().w_full().gap(6.0).child(tools.w_full()).child(actions)
    } else {
        row().w_full().gap(6.0).center_y().child(tools).child(actions.shrink().min_w(0.0))
    };
    card = card.child(input).child(toolbar);
    shell.gap(6.0).children(render_run_stop(s, thread_id, k)).child(card)
}
