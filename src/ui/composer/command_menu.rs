#![forbid(unsafe_code)]

//! What a composer suggests while the user types `/` (commands and skills), `$` or `:` (skills),
//! `#` (pull requests) or `@` (files).

use rune::{Color, Cursor, El, ScrollSpec, Tx, col, el, icon, row, text};
use rune_kit::Kit;

use crate::app::{AppState, ComposerMenuItem, ComposerTrigger, ComposerTriggerKind};
use crate::ui::theme::{
    ICON_FILE, ICON_PR, ICON_SLASH, ICON_SPARK, SCROLL_FADE, h_rule, selection_fill,
};

pub(crate) struct CommandMenu<'a> {
    pub key: &'static str,
    pub list_key: &'static str,
    /// What the keys of the rows start with.
    pub row_key: &'static str,
    pub trigger: &'a ComposerTrigger,
    pub items: &'a [ComposerMenuItem],
    /// The row that Return takes.
    pub active: usize,
    pub is_loading_files: bool,
    pub is_scanning_skills: bool,
    /// Gives a file's name the room, and not the folder that it is in.
    pub favors_file_names: bool,
    /// For the narrow chat with Hub.
    pub is_small: bool,
    pub accept: fn(&mut AppState, usize, &mut Tx),
}

impl CommandMenu<'_> {
    /// The menu, without what it lies on.
    pub fn view(&self, k: &Kit) -> El {
        let c = &k.c;
        let radius = if self.is_small { k.radius.md } else { 12.0 };
        let (heading, heading_icon) = match self.trigger.kind {
            ComposerTriggerKind::SlashCommand => ("Commands", &ICON_SLASH),
            ComposerTriggerKind::Skill => ("Skills", &ICON_SPARK),
            ComposerTriggerKind::PullRequest => ("Pull requests", &ICON_PR),
            ComposerTriggerKind::Path => ("Workspace files", &ICON_FILE),
        };
        let hint = if self.is_small { "↑↓ · ↵ · Esc" } else { "↑↓ Navigate · ↵ Select · Esc" };
        let header = row()
            .w_full()
            .px(10.0)
            .py(6.0)
            .gap(6.0)
            .center_y()
            .child(icon(heading_icon, 12.0).color(c.text_faint))
            .child(text(heading).font(k.ty.small_medium).color(c.text_muted))
            .child(el().grow(1.0))
            .child(text(hint).font(k.ty.small).color(c.text_faint));

        let list = col()
            .key(self.list_key)
            .w_full()
            .max_h(if self.is_small { 200.0 } else { 240.0 })
            .min_h(0.0)
            .shrink()
            .px(6.0)
            .py(5.0)
            .gap(2.0)
            .scroll(ScrollSpec { stick_bottom: false })
            .scroll_edge_fade(SCROLL_FADE);
        let list = if self.items.is_empty() {
            let why = text(self.empty_text(heading)).font(k.ty.small).color(c.text_faint);
            list.child(row().w_full().px(8.0).py(10.0).child(why))
        } else {
            list.children((0..self.items.len()).map(|idx| self.item_row(idx, k)))
        };

        col()
            .key(self.key)
            .w_full()
            .radius(radius)
            .border(1.0, c.border_base)
            .clip_rounded(radius)
            .child(header)
            .child(h_rule(k))
            .child(list)
    }

    fn empty_text(&self, heading: &str) -> String {
        use ComposerTriggerKind as Kind;
        match self.trigger.kind {
            Kind::Path if self.is_loading_files => "Loading files…".to_owned(),
            Kind::Skill | Kind::SlashCommand if self.is_scanning_skills => {
                "Searching workspace skills…".to_owned()
            }
            Kind::Skill if self.trigger.query.trim().is_empty() => {
                let commands = if self.is_small { "commands" } else { "provider commands" };
                format!("No skills found. Try / to browse {commands}.")
            }
            _ => format!("No matching {heading}"),
        }
    }

    fn item_row(&self, idx: usize, k: &Kit) -> El {
        let c = &k.c;
        let item = &self.items[idx];
        let is_active = idx == self.active.min(self.items.len() - 1);
        let accept = self.accept;
        // As in Electron, there is no icon for commands, whose names start with `/` already.
        let item_icon = match self.trigger.kind {
            ComposerTriggerKind::SlashCommand => None,
            ComposerTriggerKind::Skill => Some(&ICON_SPARK),
            ComposerTriggerKind::PullRequest => Some(&ICON_PR),
            ComposerTriggerKind::Path => Some(&ICON_FILE),
        };
        let icon_size = if self.is_small { 12.0 } else { 12.5 };
        let label = text(item.label.clone())
            .font(k.ty.small_medium)
            .color(if is_active { c.text_strong } else { c.text_base });
        let description = text(item.description.clone()).font(k.ty.small).color(c.text_muted);
        let fills_row = |words: El| words.grow(1.0).shrink().min_w(0.0).truncate();
        let (label, description) =
            if self.favors_file_names && self.trigger.kind == ComposerTriggerKind::Path {
                (fills_row(label), description.nowrap())
            } else {
                (label.nowrap(), fills_row(description))
            };
        row()
            .key(format!("{}/{}", self.row_key, item.id))
            .role("button")
            .label(format!("{} — {}", item.label, item.description))
            .w_full()
            // As tall as a row with a badge, so every row is the same height.
            .min_h(if self.is_small { 28.0 } else { 29.0 })
            .px(8.0)
            .gap(if self.is_small { 7.0 } else { 8.0 })
            .radius(if self.is_small { 6.0 } else { 7.0 })
            .center_y()
            .cursor(Cursor::Pointer)
            .a11y_selected(is_active)
            .hover_fill(c.layer_02)
            .fill(if is_active { selection_fill(k) } else { Color::TRANSPARENT })
            .on_press(move |s: &mut AppState, tx: &mut Tx| accept(s, idx, tx))
            .children(item_icon.map(|item_icon| {
                icon(item_icon, icon_size).color(if is_active { c.text_base } else { c.text_faint })
            }))
            .child(label)
            .child(description)
            .children(item.badge.as_deref().map(|badge| {
                row()
                    .px(if self.is_small { 5.0 } else { 6.0 })
                    .py(1.5)
                    .radius(4.0)
                    .shrink_by(0.0)
                    .fill(c.layer_03)
                    .child(text(badge).font(k.ty.small).color(c.text_muted))
            }))
    }
}
