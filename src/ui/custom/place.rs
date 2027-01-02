#![forbid(unsafe_code)]

//! Where panels go in the window.

use rune::{Color, Cursor, El, Tx, col, icon, row, text};
use rune_kit::Kit;

use super::panels::frame;
use super::{find, icons::icon_named, node_at, slot_at};
use crate::app::{AppState, WorkspaceTab};
use crate::custom::spec::{Anchor, Panel, Place, Slot};
use crate::ui::theme::{
    CONTROL_H_TOOLBAR, ICON_LAYERS, TabStop as _, icon_tooltip, neutral_selection_fill,
};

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

/// Full-width band at the top of Hub (above the stream), when a panel is in `hub-band`.
/// Capped in height with scrolling so panels can never push protected `Needs you` controls or the
/// bottom composer out of the viewport.
pub fn hub_band(s: &AppState, k: &Kit) -> Option<El> {
    let mut panels = in_slot(s, Slot::HubBand).peekable();
    panels.peek()?;
    let c = &k.c;
    Some(
        col()
            .key("hub-band")
            .label("Hub band")
            .w_full()
            .min_w(0.0)
            .min_h(0.0)
            .max_h(220.0)
            .scroll(rune::ScrollSpec::default())
            .shrink_by(0.0)
            .gap(8.0)
            .children(panels.map(|(id, panel)| {
                let framed = frame(s, id, panel, k);
                let framed = if panel.width.is_some() { framed } else { framed.w_full() };
                framed
                    .min_w(0.0)
                    .shrink_by(0.0)
                    .px(10.0)
                    .py(8.0)
                    .radius(k.radius.md)
                    .fill(c.layer_01)
                    .border(1.0, c.border_weak)
            })),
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
    let custom_bottom = if in_slot(s, Slot::StatusBar).next().is_some() { STATUS_BAR_H } else { 0.0 };
    let mut taken = Taken {
        left: 0.0,
        right: 0.0,
        bottom: custom_bottom + crate::ui::usage_bar::height(s),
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

/// Maximum rendered dimensions for floating panels so they cannot blanket the viewport.
const MAX_FLOAT_WIDTH: f32 = 480.0;
const MAX_FLOAT_HEIGHT: f32 = 560.0;

fn timeline_has_pending_request(items: &[crate::protocol::TimelineItem]) -> bool {
    use crate::protocol::{TimelineItem, is_runtime_request_pending};
    items.iter().any(|item| match item {
        TimelineItem::ApprovalRequest(req) => is_runtime_request_pending(&req.status),
        TimelineItem::UserInputRequest { status, .. } => is_runtime_request_pending(status),
        TimelineItem::SecretRequest(req) => is_runtime_request_pending(&req.status),
        _ => false,
    })
}

/// Returns `true` while a blocking modal or protected inline approval, question, workflow prompt,
/// or secret card is on screen so floating custom panels cannot overlap or obscure user decisions.
fn has_visible_protected_decision(s: &AppState) -> bool {
    if s.has_blocking_modal() {
        return true;
    }
    match s.active_tab {
        WorkspaceTab::Chat | WorkspaceTab::Diff | WorkspaceTab::Files => {
            if let Some(tid) = s.selected_thread.as_deref()
                && s.timelines
                    .get(tid)
                    .is_some_and(|items| timeline_has_pending_request(items))
            {
                return true;
            }
            if let Some(tid) = s.active_right_panel_side_chat_id()
                && s.timelines
                    .get(tid)
                    .is_some_and(|items| timeline_has_pending_request(items))
            {
                return true;
            }
            false
        }
        WorkspaceTab::Master => {
            s.threads.iter().any(|t| t.is_waiting_on_user())
                || s.other_servers
                    .list()
                    .iter()
                    .any(|o| o.threads.iter().any(|t| t.is_waiting_on_user()))
        }
        WorkspaceTab::Automations => !s.workflows.questions.is_empty(),
        _ => false,
    }
}

/// Re-enforces floating-panel geometry caps after customization rules run so a rule targeting
/// `panel/<id>` or `float-*` cannot expand a floating panel past `MAX_FLOAT_WIDTH × MAX_FLOAT_HEIGHT`.
pub fn clamp_floating(layers: &mut [El]) {
    for layer in layers.iter_mut() {
        let is_float = matches!(
            layer.key.as_deref(),
            Some("float-top-right" | "float-bottom-right" | "float-bottom-left")
        );
        if !is_float {
            continue;
        }
        layer.set_max_w(MAX_FLOAT_WIDTH);
        layer.set_max_h(MAX_FLOAT_HEIGHT);
        for child in &mut layer.children {
            child.set_max_w(MAX_FLOAT_WIDTH);
            child.set_max_h(MAX_FLOAT_HEIGHT);
        }
    }
}

/// The panels floating over the page.
pub fn floating(s: &AppState, taken: &Taken, k: &Kit, layer: &mut Vec<El>) {
    if has_visible_protected_decision(s) {
        return;
    }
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
                    let width = Some(panel.width.unwrap_or(260.0).min(MAX_FLOAT_WIDTH));
                    let height = panel.height.map(|h| h.min(MAX_FLOAT_HEIGHT));
                    frame(s, id, &Panel { width, height, ..panel.clone() }, k)
                        .max_w(MAX_FLOAT_WIDTH)
                        .max_h(MAX_FLOAT_HEIGHT)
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

/// Top-bar navigation pills for panels that are pages (`Slot::Page`).
pub fn top_bar_page_buttons(s: &AppState, k: &Kit) -> Vec<El> {
    let c = &k.c;
    let selection = neutral_selection_fill(k);
    in_slot(s, Slot::Page)
        .map(|(id, panel)| {
            let active = s.active_tab == WorkspaceTab::Panel && s.custom.page.as_ref() == Some(id);
            let glyph = panel.icon.as_deref().and_then(icon_named).unwrap_or(&ICON_LAYERS);
            let title = panel.title(id).to_owned();
            let open = id.clone();
            row()
                .key(format!("nav-page/{id}"))
                .role("button")
                .label(title.clone())
                .a11y_selected(active)
                .h(CONTROL_H_TOOLBAR)
                .px(8.0)
                .gap(5.0)
                .radius(k.radius.sm)
                .center_y()
                .shrink_by(0.0)
                .tab_stop(k)
                .cursor(Cursor::Pointer)
                .fill(if active { selection } else { Color::TRANSPARENT })
                .hover_fill(if active { selection } else { c.layer_02 })
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.open_panel_page(&open);
                    s.apply_pending_layout_effects(tx);
                })
                .child(icon(glyph, 13.0).color(if active { c.icon_accent } else { c.icon_muted }))
                .child(
                    text(title)
                        .font(if active { k.ty.small_medium } else { k.ty.small })
                        .color(if active { c.text_strong } else { c.text_muted })
                        .max_w(140.0)
                        .truncate(),
                )
        })
        .collect()
}

fn has_exact_key(e: &El, target: &str) -> bool {
    e.key.as_deref() == Some(target) || e.all_children().any(|c| has_exact_key(c, target))
}

/// Where r3's own slots are, as the first of these that is on screen.
fn anchors(slot: Slot) -> Vec<Anchor> {
    let at = |make: fn(String) -> Anchor, keys: &[&str]| {
        keys.iter().map(|k| make((*k).to_owned())).collect()
    };
    match slot {
        Slot::Toolbar => at(Anchor::Before, &["palette-toggle"]),
        Slot::HubBand => vec![
            Anchor::First("hub-band-anchor".to_owned()),
            Anchor::Before("hub-stream-col".to_owned()),
            Anchor::Before("master-home-stream-col".to_owned()),
        ],
        Slot::SidebarTop => at(Anchor::First, &["sidebar-mode-lab", "sidebar-mode-boring"]),
        Slot::SidebarBottom => at(Anchor::Last, &["sidebar-mode-lab", "sidebar-mode-boring"]),
        Slot::AboveComposer => at(Anchor::First, &["composer-shell"]),
        Slot::Rail => at(Anchor::Before, &["rail-settings", "nav-server"]),
        _ => Vec::new(),
    }
}

/// Puts the panels that go beside or in place of an element there.
pub fn anchored(s: &AppState, root: &mut El, k: &Kit) {
    if !has_exact_key(root, "hub-band")
        && in_slot(s, Slot::HubBand).next().is_some()
    {
        let found = anchors(Slot::HubBand)
            .into_iter()
            .find_map(|place| find(root, place.key(), true).map(|path| (place, path)));
        if let Some((place, target)) = found
            && let Some((parent, index)) = slot_at(root, &target, &place)
            && let Some(band) = hub_band(s, k)
            && let Some(parent) = node_at(root, &parent)
        {
            let framed = if matches!(&place, Anchor::First(key) if key == "hub-band-anchor") {
                band
            } else {
                for child in &mut parent.children {
                    if child
                        .key
                        .as_deref()
                        .is_some_and(|key| key == "master-home-stream-col" || key == "hub-stream-col")
                    {
                        super::with(child, |c| c.min_h(0.0).shrink_by(1.0));
                    }
                }
                band.px(16.0).pt(8.0)
            };
            let index = index.min(parent.children.len());
            parent.children.insert(index, framed);
        }
    }
    for (id, panel) in &s.custom.look.spec.panels {
        if matches!(panel.place, Place::Slot(Slot::HubBand)) {
            continue;
        }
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
