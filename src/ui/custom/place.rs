#![forbid(unsafe_code)]

//! Where panels go in the window.

use rune::{Color, Cursor, El, Tx, col, row, text};
use rune_kit::Kit;

use super::panels::frame;
use super::{find, icons::icon_named, node_at, slot_at};
use crate::app::{AppState, WorkspaceTab};
use crate::custom::spec::{Anchor, Panel, Place, Slot};
use crate::ui::theme::{ICON_LAYERS, icon_tooltip};

/// The panels in `slot`, by name.
fn in_slot(s: &AppState, slot: Slot) -> impl Iterator<Item = (&String, &Panel)> {
    s.custom
        .look
        .spec
        .panels
        .iter()
        .filter(move |(_, panel)| panel.place == Place::Slot(slot))
}

/// The strip along the bottom of the window, when a panel is in it.
pub fn status_bar(s: &AppState, k: &Kit) -> Option<El> {
    let mut panels = in_slot(s, Slot::StatusBar).peekable();
    panels.peek()?;
    Some(
        row()
            .key("status-bar")
            .label("Status bar")
            .w_full()
            .h(STATUS_BAR_H)
            .shrink_by(0.0)
            .px(12.0)
            .gap(16.0)
            .center_y()
            .fill(k.c.bg_base)
            .children(panels.map(|(id, panel)| frame(s, id, panel, k))),
    )
}

pub const DOCK_LEFT: Slot = Slot::DockLeft;
pub const DOCK_RIGHT: Slot = Slot::DockRight;
const DOCK_W: f32 = 280.0;
const STATUS_BAR_H: f32 = 26.0;

/// Narrower than this there is nothing left of a panel to see; it is also the narrowest one that
/// a document can ask for.
const DOCK_MIN_W: f32 = 24.0;

/// What docked panels and the status bar take of the window.
pub struct Taken {
    pub left: f32,
    pub right: f32,
    pub bottom: f32,
    /// How much of the width they ask for docked panels get.
    fit: f32,
}

impl Taken {
    /// How wide a docked panel is, 0 when there is no room for it.
    fn dock_w(&self, panel: &Panel) -> f32 {
        let wanted = panel.width.unwrap_or(DOCK_W);
        if self.fit >= 1.0 {
            return wanted;
        }
        let width = (wanted * self.fit).floor();
        if width < DOCK_MIN_W { 0.0 } else { width }
    }
}

/// Docked panels share `room`, which is what the window has beside the page. When they ask for
/// more, all of them narrow alike, so that the page stays wide enough to read. All of this is in
/// the view's points, so `layout.zoom` leaves less room.
pub fn taken(s: &AppState, room: f32) -> Taken {
    let docked = |slot| in_slot(s, slot).map(|(_, panel)| panel);
    let wanted: f32 =
        docked(DOCK_LEFT).chain(docked(DOCK_RIGHT)).map(|p| p.width.unwrap_or(DOCK_W)).sum();
    let mut taken = Taken {
        left: 0.0,
        right: 0.0,
        bottom: if in_slot(s, Slot::StatusBar).next().is_some() { STATUS_BAR_H } else { 0.0 },
        fit: if wanted > room { room.max(0.0) / wanted } else { 1.0 },
    };
    taken.left = docked(DOCK_LEFT).map(|p| taken.dock_w(p)).sum();
    taken.right = docked(DOCK_RIGHT).map(|p| taken.dock_w(p)).sum();
    taken
}

/// The panels docked at one side of the page. `top` clears the window buttons.
pub fn dock(s: &AppState, slot: Slot, taken: &Taken, top: f32, k: &Kit) -> Option<El> {
    let mut panels = in_slot(s, slot)
        .map(|(id, panel)| (id, panel, taken.dock_w(panel)))
        .filter(|(.., width)| *width > 0.0)
        .peekable();
    panels.peek()?;
    let frames = panels.map(|(id, panel, width)| {
        frame(s, id, &Panel { width: Some(width), height: None, ..panel.clone() }, k)
            .h_full()
            .shrink_by(0.0)
    });
    Some(
        col()
            .key(slot.name())
            .h_full()
            .shrink_by(0.0)
            .fill(k.c.bg_base)
            .children((top > 0.0).then(|| row().w_full().h(top).shrink_by(0.0).window_drag()))
            .child(row().w_full().grow(1.0).min_h(0.0).children(frames)),
    )
}

/// The panels floating over the page.
pub fn floating(s: &AppState, taken: &Taken, k: &Kit, layer: &mut Vec<El>) {
    let c = &k.c;
    let rail = super::super::rail::sides(s);
    let bottom = 16.0 + taken.bottom;
    let left = 16.0 + rail[0] + taken.left;
    let right = 16.0 + rail[1] + taken.right;
    for (slot, [top, right, bottom, left]) in [
        (Slot::FloatTopRight, [Some(60.0), Some(right), None, None]),
        (Slot::FloatBottomRight, [None, Some(right), Some(bottom), None]),
        (Slot::FloatBottomLeft, [None, None, Some(bottom), Some(left)]),
    ] {
        let mut panels = in_slot(s, slot).peekable();
        if panels.peek().is_none() {
            continue;
        }
        layer.push(
            col()
                .key(slot.name())
                .pin(left, top, right, bottom)
                .gap(8.0)
                .children(panels.map(|(id, panel)| {
                    let width = Some(panel.width.unwrap_or(260.0));
                    frame(s, id, &Panel { width, ..panel.clone() }, k)
                        .fill(c.layer_01)
                        .border(1.0, c.border_base)
                        .radius(k.radius.lg)
                        .drop_shadow(0.0, 8.0, 24.0, Color::BLACK.alpha(0.22))
                })),
        );
    }
}

/// A panel as a page of its own.
pub fn page(s: &AppState, k: &Kit) -> El {
    let page = col().key("panel-page").w_full().grow(1.0).min_h(0.0);
    let open = s.custom.page.as_deref();
    match open.and_then(|id| Some((id, s.custom.look.spec.panels.get(id)?))) {
        Some((id, panel)) => page.child(
            frame(s, id, &Panel { width: None, height: None, ..panel.clone() }, k)
                .w_full()
                .grow(1.0),
        ),
        None => page.center().child(
            text("This page is no longer part of your customizations.")
                .font(k.ty.ui)
                .color(k.c.text_muted),
        ),
    }
}

/// The rail's tiles for panels that are pages.
pub fn page_tiles(s: &AppState, k: &Kit) -> Vec<El> {
    in_slot(s, Slot::Page)
        .map(|(id, panel)| {
            let active = s.active_tab == WorkspaceTab::Panel && s.custom.page.as_ref() == Some(id);
            let icon = panel.icon.as_deref().and_then(icon_named).unwrap_or(&ICON_LAYERS);
            let title = panel.title(id).to_owned();
            let open = id.clone();
            icon_tooltip(
                super::super::rail::tile(icon, &title, active, k)
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.open_panel_page(&open);
                        s.apply_pending_layout_effects(tx);
                    }),
                format!("rail-page/{id}"),
                title,
                None,
                super::super::rail::tooltip_side(s),
            )
        })
        .collect()
}

/// Where r3's own slots are, as the first of these that is on screen.
fn anchors(slot: Slot) -> Vec<Anchor> {
    let at = |make: fn(String) -> Anchor, keys: &[&str]| {
        keys.iter().map(|k| make((*k).to_owned())).collect()
    };
    match slot {
        Slot::Toolbar => at(Anchor::Before, &["palette-toggle"]),
        Slot::SidebarTop => at(Anchor::First, &["sidebar-mode-lab", "sidebar-mode-boring"]),
        Slot::SidebarBottom => at(Anchor::Last, &["sidebar-mode-lab", "sidebar-mode-boring"]),
        Slot::AboveComposer => at(Anchor::First, &["composer-shell"]),
        Slot::Rail => at(Anchor::Before, &["rail-settings"]),
        _ => Vec::new(),
    }
}

/// Puts the panels that go beside or in place of an element there.
pub fn anchored(s: &AppState, root: &mut El, k: &Kit) {
    for (id, panel) in &s.custom.look.spec.panels {
        let places = match &panel.place {
            Place::Slot(slot) => anchors(*slot),
            Place::At(anchor) => vec![anchor.clone()],
            Place::Replace(key) => vec![Anchor::Before(key.clone())],
        };
        let Some((place, target)) = places
            .into_iter()
            .find_map(|place| find(root, place.key(), true).map(|path| (place, path)))
        else {
            continue;
        };
        let replaces = matches!(panel.place, Place::Replace(_));
        if replaces
            && node_at(root, &target).is_none_or(|old| super::holds_protected(old))
        {
            continue;
        }
        let Some((parent, index)) = slot_at(root, &target, &place) else { continue };
        let mut framed = frame(s, id, panel, k);
        if matches!(panel.place, Place::Slot(Slot::SidebarTop | Slot::SidebarBottom | Slot::AboveComposer)) {
            framed = framed.w_full().shrink_by(0.0);
        }
        let Some(parent) = node_at(root, &parent) else { continue };
        if matches!(panel.place, Place::Slot(Slot::SidebarTop | Slot::SidebarBottom)) {
            // The list takes all the height there is, so it has to give some of it up.
            for list in &mut parent.children {
                super::with(list, |list| list.min_h(0.0).shrink_by(1.0));
            }
        }
        let index = index.min(parent.children.len());
        if replaces && index < parent.children.len() {
            parent.children[index] = framed;
        } else {
            parent.children.insert(index, framed);
        }
    }
}
