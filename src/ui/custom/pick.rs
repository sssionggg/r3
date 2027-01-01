#![forbid(unsafe_code)]

//! Pointing at an element to talk about it: the user picks one in the window and its name goes
//! into their message.

use rune::{Color, Cursor, El, Key, KeyEvent, Tx, el, row, text};
use rune_kit::Kit;

use super::screen::general;
use crate::app::{AppState, WorkspaceTab};
use crate::custom::protect::is_protected;

/// The nearest name for the element at `path`: itself, or what it is in.
fn name_at(path: &str) -> Option<String> {
    let mut rest = path;
    let mut name = None;
    // A key can have a `/` in it as well, so the names are looked for from the longest on.
    while !rest.is_empty() {
        let part = rest.rsplit('/').next().unwrap_or(rest);
        if !part.is_empty() && part.bytes().any(|b| b.is_ascii_alphabetic()) {
            name = Some(part.to_owned());
            break;
        }
        rest = rest.strip_suffix(part)?.trim_end_matches('/');
    }
    name
}

/// Covers the window while an element is being picked.
pub fn mount(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if !s.custom.picking {
        return;
    }
    let c = &k.c;
    let mut cover = el()
        .key("custom-pick")
        .label("Pick an element")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .cursor(Cursor::Crosshair)
        .on_pointer_move_local(|_: &mut AppState, p, tx: &mut Tx| {
            look_at(p.window_x, p.window_y, tx);
        })
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            s.finish_picking(tx);
        });
    if let Some((key, [x, y, w, h])) = &s.custom.picked {
        let above = *y > 34.0;
        cover = cover
            .child(
                el().absolute(*x, *y)
                    .size(*w, *h)
                    .radius(4.0)
                    .fill(c.bg_accent.alpha(0.16))
                    .border(1.5, c.bg_accent),
            )
            .child(
                row()
                    .absolute(x.max(6.0), if above { y - 26.0 } else { y + h + 4.0 })
                    .h(22.0)
                    .px(7.0)
                    .radius(6.0)
                    .center_y()
                    .fill(c.layer_03)
                    .border(1.0, c.border_strong)
                    .drop_shadow(0.0, 4.0, 12.0, Color::BLACK.alpha(0.3))
                    .child(text(key.clone()).font(k.ty.small.mono()).color(c.text_strong)),
            );
    }
    let instruction = row()
        .key("custom-pick-instructions")
        .pin(Some(0.0), Some(12.0), Some(0.0), None)
        .center()
        .child(
            text("Click an element to customize it · Esc to cancel")
                .px(14.0)
                .py(8.0)
                .radius(10.0)
                .font(k.ty.ui_medium)
                .color(c.text_strong)
                .fill(c.layer_01)
                .border(1.0, c.border_strong)
                .drop_shadow(0.0, 4.0, 12.0, Color::BLACK.alpha(0.3)),
        );
    layer.push(cover.child(instruction));
}

fn look_at(x: f32, y: f32, tx: &mut Tx) {
    tx.element_at_in("rail-shell", x, y, |s: &mut AppState, found, _| {
        let found = found.map(|p| (p.key().map(str::to_owned), p.path().to_owned(), p.rect()));
        s.custom.picked = found.and_then(|(key, path, rect)| {
            let key = key.or_else(|| name_at(&path))?;
            (!is_protected(&key)).then(|| (general(&key), rect))
        });
    });
}

impl AppState {
    pub fn start_picking(&mut self) {
        self.custom.picking = true;
        self.custom.picked = None;
        self.clear_active_tooltip();
    }

    /// Puts the picked element's name in the message.
    fn finish_picking(&mut self, tx: &mut Tx) {
        self.custom.picking = false;
        if let Some((key, _)) = self.custom.picked.take() {
            if self.active_tab == WorkspaceTab::Master
                && !self.is_master_focused_thread_chat_sheet_open()
            {
                self.reset_master_composer_mode();
                let current = crate::composer_md::to_markdown(&self.master.input);
                let trimmed_start = current.trim_start();
                let has_ui_cmd = trimmed_start
                    .strip_prefix("/ui")
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace));
                let next = if current.trim().is_empty() {
                    format!("/ui {key} ")
                } else {
                    let base = if has_ui_cmd {
                        current
                    } else {
                        format!("/ui {current}")
                    };
                    let sep = if base.ends_with(char::is_whitespace) { "" } else { " " };
                    format!("{base}{sep}{key} ")
                };
                self.master.input = crate::composer_md::new_edit(&next);
                let end = self.master.input.text.len();
                self.master.input.anchor = end;
                self.master.input.focus = end;
                self.master.input.focused = true;
                self.pending_focus_key = Some(crate::app::MASTER_INPUT_KEY.to_owned());
            } else {
                if self.active_tab != WorkspaceTab::Chat {
                    self.switch_tab(WorkspaceTab::Chat);
                }
                if self.composer.text.trim().is_empty() {
                    self.composer.insert("/ui ");
                }
                self.composer.insert(&format!("`{key}` "));
                self.request_focus_composer();
            }
        }
        self.apply_pending_layout_effects(tx);
    }

    /// Escape gives up on picking.
    pub fn picking_key(&mut self, ev: &KeyEvent) -> bool {
        if !self.custom.picking {
            return false;
        }
        if ev.key == Key::Escape {
            self.custom.picking = false;
            self.custom.picked = None;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unnamed_element_goes_by_what_it_is_in() {
        assert_eq!(name_at("0/rail-shell/nav-rail/0/1").as_deref(), Some("nav-rail"));
        assert_eq!(name_at("rail-shell").as_deref(), Some("rail-shell"));
        assert_eq!(name_at("0/1"), None);
    }
}
