#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use rune::{
    Color, Cursor, El, LineCap, PointerEvent, Shape, Span, TextStyle, Tx, canvas_with, col, el, row, text,
};
use rune_kit::{ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Placement};

use crate::app::{AppState, TERMINAL_DRAWER_H, TerminalHost, TerminalTab, TerminalTabState};
use crate::terminal_vt::{
    TerminalBoxKind, TerminalCanvasGlyph, TerminalCursorStyle, TerminalDecorationKind,
    TerminalRowSnapshot,
};
use crate::ui::custom::memo;
use crate::ui::icon_tooltip;
use crate::ui::theme::{
    Button, ICON_PLUS, SCROLL_FADE, TabStop as _, close_icon_btn, h_hairline, is_dark,
    meta_font, meta_medium_font, sentence_case, small_button,
};

const TERM_FONT_SIZE: f32 = 12.5;
const TERM_BOLD_WEIGHT: f32 = 650.0;
pub const TERM_PAD_X: f32 = 12.0;
pub const TERM_PAD_Y: f32 = 8.0;
/// The width a window needs for the terminal's title to go beside the tabs.
const TITLE_W: f32 = 1100.0;

const TERM_ROW_KEYS: [&str; 120] = [
    "term-row/0", "term-row/1", "term-row/2", "term-row/3", "term-row/4", "term-row/5",
    "term-row/6", "term-row/7", "term-row/8", "term-row/9", "term-row/10", "term-row/11",
    "term-row/12", "term-row/13", "term-row/14", "term-row/15", "term-row/16", "term-row/17",
    "term-row/18", "term-row/19", "term-row/20", "term-row/21", "term-row/22", "term-row/23",
    "term-row/24", "term-row/25", "term-row/26", "term-row/27", "term-row/28", "term-row/29",
    "term-row/30", "term-row/31", "term-row/32", "term-row/33", "term-row/34", "term-row/35",
    "term-row/36", "term-row/37", "term-row/38", "term-row/39", "term-row/40", "term-row/41",
    "term-row/42", "term-row/43", "term-row/44", "term-row/45", "term-row/46", "term-row/47",
    "term-row/48", "term-row/49", "term-row/50", "term-row/51", "term-row/52", "term-row/53",
    "term-row/54", "term-row/55", "term-row/56", "term-row/57", "term-row/58", "term-row/59",
    "term-row/60", "term-row/61", "term-row/62", "term-row/63", "term-row/64", "term-row/65",
    "term-row/66", "term-row/67", "term-row/68", "term-row/69", "term-row/70", "term-row/71",
    "term-row/72", "term-row/73", "term-row/74", "term-row/75", "term-row/76", "term-row/77",
    "term-row/78", "term-row/79", "term-row/80", "term-row/81", "term-row/82", "term-row/83",
    "term-row/84", "term-row/85", "term-row/86", "term-row/87", "term-row/88", "term-row/89",
    "term-row/90", "term-row/91", "term-row/92", "term-row/93", "term-row/94", "term-row/95",
    "term-row/96", "term-row/97", "term-row/98", "term-row/99", "term-row/100", "term-row/101",
    "term-row/102", "term-row/103", "term-row/104", "term-row/105", "term-row/106", "term-row/107",
    "term-row/108", "term-row/109", "term-row/110", "term-row/111", "term-row/112", "term-row/113",
    "term-row/114", "term-row/115", "term-row/116", "term-row/117", "term-row/118", "term-row/119",
];

fn term_row_key(row_idx: usize) -> Cow<'static, str> {
    TERM_ROW_KEYS
        .get(row_idx)
        .map_or_else(|| Cow::Owned(format!("term-row/{row_idx}")), |&k| Cow::Borrowed(k))
}

fn terminal_font(bold: bool, italic: bool) -> TextStyle {
    let mut style = TextStyle::new(
        TERM_FONT_SIZE,
        if bold { TERM_BOLD_WEIGHT } else { 400.0 },
    )
    .mono()
    .lh(18.0);
    if italic {
        style = style.italic();
    }
    style
}

fn color_bits(c: Color) -> [u32; 4] {
    [c.r.to_bits(), c.g.to_bits(), c.b.to_bits(), c.a.to_bits()]
}

fn draw_canvas_glyph(
    mut shape: Shape,
    glyph: TerminalCanvasGlyph,
    y: f32,
    cell_w: f32,
    cell_h: f32,
    inverts_glyph: bool,
    default_bg: Color,
) -> Shape {
    match glyph {
        TerminalCanvasGlyph::Block {
            start_col,
            span,
            x0_8,
            y0_8,
            x1_8,
            y1_8,
            alpha,
            color,
            under_cursor,
        } => {
            let x = TERM_PAD_X + f32::from(start_col) * cell_w;
            let bx = x + (f32::from(x0_8) / 8.0) * cell_w;
            let by = y + (f32::from(y0_8) / 8.0) * cell_h;
            let bw = if x0_8 == 0 && x1_8 == 8 {
                f32::from(span) * cell_w + 0.5
            } else {
                (f32::from(x1_8.saturating_sub(x0_8)) / 8.0) * cell_w + 0.5
            };
            let bh = (f32::from(y1_8.saturating_sub(y0_8)) / 8.0) * cell_h + 0.5;
            let base = if under_cursor && inverts_glyph {
                default_bg
            } else {
                color
            };
            let paint = if alpha < 255 {
                base.alpha(f32::from(alpha) / 255.0)
            } else {
                base
            };
            shape = shape.rect([bx, by, bw, bh], paint);
        }
        TerminalCanvasGlyph::Box {
            start_col,
            span,
            kind,
            color,
            under_cursor,
        } => {
            let paint = if under_cursor && inverts_glyph {
                default_bg
            } else {
                color
            };
            let x = TERM_PAD_X + f32::from(start_col) * cell_w;
            let w_total = f32::from(span) * cell_w;
            let cx = x + cell_w * 0.5;
            let cy = y + cell_h * 0.5;
            match kind {
                TerminalBoxKind::HorizontalLight => {
                    shape = shape.rect([x, cy - 0.5, w_total + 0.5, 1.0], paint);
                }
                TerminalBoxKind::HorizontalHeavy => {
                    shape = shape.rect([x, cy - 1.0, w_total + 0.5, 2.0], paint);
                }
                TerminalBoxKind::HorizontalDouble => {
                    shape = shape
                        .rect([x, cy - 1.75, w_total + 0.5, 1.0], paint)
                        .rect([x, cy + 0.75, w_total + 0.5, 1.0], paint);
                }
                TerminalBoxKind::VerticalLight => {
                    shape = shape.rect([cx - 0.5, y, 1.0, cell_h + 0.5], paint);
                }
                TerminalBoxKind::VerticalHeavy => {
                    shape = shape.rect([cx - 1.0, y, 2.0, cell_h + 0.5], paint);
                }
                TerminalBoxKind::VerticalDouble => {
                    shape = shape
                        .rect([cx - 1.75, y, 1.0, cell_h + 0.5], paint)
                        .rect([cx + 0.75, y, 1.0, cell_h + 0.5], paint);
                }
                TerminalBoxKind::Arms(up, right, down, left) => {
                    let thickness = |t: u8| if t >= 2 { 2.0 } else { 1.0 };
                    let h_half = if left >= 2 || right >= 2 { 1.0 } else { 0.5 };
                    let v_half = if up >= 2 || down >= 2 { 1.0 } else { 0.5 };
                    if up > 0 {
                        let tw = thickness(up);
                        shape = shape.rect([cx - tw * 0.5, y, tw, (cy - y) + h_half], paint);
                    }
                    if down > 0 {
                        let tw = thickness(down);
                        let top = cy - h_half;
                        shape = shape.rect([cx - tw * 0.5, top, tw, (y + cell_h + 0.5) - top], paint);
                    }
                    if left > 0 {
                        let th = thickness(left);
                        shape = shape.rect([x, cy - th * 0.5, (cx - x) + v_half, th], paint);
                    }
                    if right > 0 {
                        let th = thickness(right);
                        let lx = cx - v_half;
                        shape = shape.rect([lx, cy - th * 0.5, (x + cell_w + 0.5) - lx, th], paint);
                    }
                }
                TerminalBoxKind::DoubleArms(up, right, down, left) => {
                    let v_l = cx - 1.75;
                    let v_r = cx + 0.75;
                    let h_t = cy - 1.75;
                    let h_b = cy + 0.75;
                    if up {
                        let end_l = if left { h_t + 1.0 } else { h_b + 1.0 };
                        let end_r = if right { h_t + 1.0 } else { h_b + 1.0 };
                        shape = shape
                            .rect([v_l, y, 1.0, (end_l - y).max(1.0)], paint)
                            .rect([v_r, y, 1.0, (end_r - y).max(1.0)], paint);
                    }
                    if down {
                        let start_l = if left { h_b } else { h_t };
                        let start_r = if right { h_b } else { h_t };
                        let bot = y + cell_h + 0.5;
                        shape = shape
                            .rect([v_l, start_l, 1.0, (bot - start_l).max(1.0)], paint)
                            .rect([v_r, start_r, 1.0, (bot - start_r).max(1.0)], paint);
                    }
                    if left {
                        let end_t = if up { v_l + 1.0 } else { v_r + 1.0 };
                        let end_b = if down { v_l + 1.0 } else { v_r + 1.0 };
                        shape = shape
                            .rect([x, h_t, (end_t - x).max(1.0), 1.0], paint)
                            .rect([x, h_b, (end_b - x).max(1.0), 1.0], paint);
                    }
                    if right {
                        let start_t = if up { v_r } else { v_l };
                        let start_b = if down { v_r } else { v_l };
                        let r_edge = x + cell_w + 0.5;
                        shape = shape
                            .rect([start_t, h_t, (r_edge - start_t).max(1.0), 1.0], paint)
                            .rect([start_b, h_b, (r_edge - start_b).max(1.0), 1.0], paint);
                    }
                }
            }
        }
    }
    shape
}

/// Collapses all contiguous ASCII text runs on a terminal row into a single `Span`-styled `text`
/// element so colored/bold/italic lines shape in one CoreText pass instead of one element per run,
/// while keeping non-ASCII / wide glyphs pinned at their exact column to prevent font-fallback
/// advance drift.
fn build_terminal_row(
    row_data: &TerminalRowSnapshot,
    y: f32,
    cell_w: f32,
    cell_h: f32,
    default_fg: Color,
    default_bg: Color,
    inverts_glyph: bool,
) -> El {
    let base_font = terminal_font(false, false);

    struct AsciiGroup {
        start_col: u16,
        end_col: u16,
        text: String,
        spans: Vec<Span>,
    }

    let mut pieces: Vec<(f32, El)> = Vec::new();
    let mut current: Option<AsciiGroup> = None;

    let flush_group = |group: Option<AsciiGroup>, pieces: &mut Vec<(f32, El)>| {
        let Some(g) = group else {
            return;
        };
        let x = TERM_PAD_X + f32::from(g.start_col) * cell_w;
        let mut t = text(g.text).font(base_font).color(default_fg);
        if !g.spans.is_empty() {
            t = t.spans(g.spans);
        }
        pieces.push((x, t));
    };

    for run in &row_data.text_runs {
        let color = if run.under_cursor && inverts_glyph {
            default_bg
        } else if run.faint {
            run.fg.alpha(0.62)
        } else {
            run.fg
        };

        if run.text.is_ascii() {
            let run_len = run.text.len() as u16;
            let can_append = current
                .as_ref()
                .is_some_and(|g| run.start_col >= g.end_col);
            if !can_append {
                flush_group(current.take(), &mut pieces);
            }
            let g = current.get_or_insert_with(|| AsciiGroup {
                start_col: run.start_col,
                end_col: run.start_col,
                text: String::with_capacity(64),
                spans: Vec::new(),
            });
            let gap = run.start_col.saturating_sub(g.end_col);
            for _ in 0..gap {
                g.text.push(' ');
            }
            let byte_start = g.text.len();
            g.text.push_str(&run.text);
            let byte_end = g.text.len();
            g.end_col = run.start_col.saturating_add(run_len);

            if color != default_fg || run.bold || run.italic {
                let mut sp = Span::new(byte_start, byte_end);
                if color != default_fg {
                    sp = sp.color(color);
                }
                if run.bold {
                    sp = sp.weight(TERM_BOLD_WEIGHT);
                }
                if run.italic {
                    sp = sp.italic();
                }
                g.spans.push(sp);
            }
        } else {
            flush_group(current.take(), &mut pieces);
            let x = TERM_PAD_X + f32::from(run.start_col) * cell_w;
            pieces.push((
                x,
                text(run.text.clone())
                    .font(terminal_font(run.bold, run.italic))
                    .color(color),
            ));
        }
    }
    flush_group(current, &mut pieces);

    if pieces.len() == 1 {
        let (x, piece) = pieces.pop().unwrap();
        piece.pin(Some(x), Some(y), None, None)
    } else {
        el().pin(Some(0.0), Some(y), Some(0.0), None)
            .h(cell_h)
            .children(
                pieces
                    .into_iter()
                    .map(|(x, piece)| piece.pin(Some(x), Some(0.0), None, None)),
            )
    }
}

fn build_terminal_body(s: &AppState, k: &Kit, host: TerminalHost) -> El {
    let c = &k.c;
    let dark = is_dark(k);
    let in_right_panel = host == TerminalHost::RightPanel;
    let can_terminal = s.can("terminal:operate");
    let snap = s.terminal_vt.snapshot();
    let cell_w = s.terminal_cell_w.max(4.0);
    let cell_h = s.terminal_cell_h.max(12.0);
    let scrolled_up = snap.scrollbar.is_scrolled_up();
    let ended = s.terminal_has_ended();

    let win_w = rune::memo::window_size().map_or(f32::INFINITY, |(w, _)| w);
    let show_title = !in_right_panel && win_w >= TITLE_W;
    // What the program calls its window, or the folder the shell is in.
    let title_label = if !show_title {
        String::new()
    } else if !snap.title.trim().is_empty() {
        snap.title.clone()
    } else if let Some(pwd) = snap.pwd.as_deref() {
        pwd.to_owned()
    } else {
        s.active_workspace_cwd().unwrap_or_default()
    };
    let tabs = s.terminal_tabs();
    let focused = s.terminal_focused;
    // Harmonize r3's own dark VT default (`rgb(10, 10, 10)`) with the dark canvas, while keeping
    // light mode's calibrated white surface (preserving ANSI green/yellow >= 4.5:1 contrast) and
    // any OSC 11 program background override intact.
    let dark_vt_default = Color::srgba_u8(10, 10, 10, 255);
    let well_bg = if dark && color_bits(snap.default_bg) == color_bits(dark_vt_default) {
        c.bg_base
    } else {
        snap.default_bg
    };

    let mut header_h = DefaultHasher::new();
    (
        dark,
        in_right_panel,
        can_terminal,
        ended,
        focused,
        &s.terminal_status,
        show_title.then_some(&title_label),
        &tabs,
        s.can_open_terminal(),
        scrolled_up,
        s.terminal_session_runs(),
        s.is_confirming_end_terminal(),
    )
        .hash(&mut header_h);
    (
        color_bits(c.bg_accent),
        color_bits(c.layer_01),
        color_bits(c.layer_02),
        color_bits(c.border_strong),
    )
        .hash(&mut header_h);
    let header_ver = header_h.finish();

    let header = memo("terminal-header", header_ver, || {
        let mut bar = row()
            .w_full()
            .h(34.0)
            .pl(8.0)
            .pr(8.0)
            .gap(6.0)
            .center_y()
            .fill(c.layer_01)
            .child(tab_strip(s, &tabs, focused, k));

        if s.is_confirming_end_terminal() {
            return bar.child(end_session_question(s, k));
        }
        if ended {
            bar = bar.child(
                text(sentence_case(&s.terminal_status))
                    .key("terminal-exit-status")
                    .shrink_by(0.0)
                    .font(k.ty.small)
                    .color(c.warning.fg),
            );
        }
        if show_title {
            bar = bar.child(
                text(title_label)
                    .key("terminal-title")
                    .max_w(320.0)
                    .font(k.ty.small.mono())
                    .color(c.text_faint)
                    .truncate(),
            );
        }

        if scrolled_up {
            bar = bar.child(
                small_button("terminal-scroll-bottom", "Bottom", ButtonVariant::Ghost)
                    .on_press(|s: &mut AppState| s.terminal_vt.scroll_to_bottom())
                    .build(k),
            );
        }

        if ended {
            bar = bar.child(
                small_button("terminal-restart", "Restart", ButtonVariant::Outline)
                    .disabled(!can_terminal)
                    .on_press(|s: &mut AppState| s.restart_terminal())
                    .build(k),
            );
        } else {
            bar = bar.child(
                small_button("terminal-ctrl-c", "Ctrl+C", ButtonVariant::Ghost)
                    .disabled(!can_terminal)
                    .on_press(|s: &mut AppState| s.send_terminal_ctrl_c())
                    .build(k),
            );
        }

        bar = bar.child(
            small_button("terminal-clear", "Clear", ButtonVariant::Ghost)
                .disabled(!can_terminal)
                .on_press(|s: &mut AppState| s.clear_terminal())
                .build(k),
        );

        // In the right panel, closing its tab hides the terminal.
        if !in_right_panel {
            bar = bar.child(icon_tooltip(
                Button::new("Hide")
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Ghost)
                    .on_press(|s: &mut AppState| s.hide_terminal())
                    .build(k),
                "terminal-hide",
                "Hide the terminals. What runs in them goes on",
                Some("⌘J"),
                Placement::Top,
            ));
        }
        bar
    });

    let cursor_snap = snap.cursor;
    let inverts_glyph = focused
        && !scrolled_up
        && cursor_snap.is_some_and(|c| c.visible && c.style == TerminalCursorStyle::Block);

    let mut canvas_h = DefaultHasher::new();
    (
        dark,
        snap.version,
        focused,
        scrolled_up,
        cell_w.to_bits(),
        cell_h.to_bits(),
        color_bits(well_bg),
        color_bits(c.text_muted),
        color_bits(c.bg_accent),
        s.terminal_link().map(|link| &link.cells),
    )
        .hash(&mut canvas_h);
    let canvas_ver = canvas_h.finish();

    let bg_canvas = memo("terminal-canvas", canvas_ver, || {
        // Cheap `Rc` clones of each row — zero per-row `Vec` copies on every frame.
        let rows_rc = snap.rows_data.clone();
        let cursor_color = snap.cursor_color;
        let default_bg = well_bg;
        let scrollbar = snap.scrollbar;
        let thumb_color = c.text_muted.alpha(0.35);
        let selection_color = c.bg_accent.alpha(0.32);
        let link = s.terminal_link().map(|link| link.cells.clone()).unwrap_or_default();
        let link_color = snap.default_fg;

        canvas_with(move |[w, h], _scale| {
            let mut shape = Shape::new();
            if w <= 2.0 || h <= 2.0 {
                return shape;
            }

            // Pass 1: cell backgrounds and selection highlights.
            for (row_idx, row_snap) in rows_rc.iter().enumerate() {
                let y = TERM_PAD_Y + row_idx as f32 * cell_h;
                if y > h {
                    break;
                }
                for bg in &row_snap.bg_runs {
                    let x = TERM_PAD_X + f32::from(bg.start_col) * cell_w;
                    let bw = f32::from(bg.span) * cell_w + 0.5;
                    shape = shape.rect([x, y, bw, cell_h + 0.5], bg.color);
                }
                if let Some((from, to)) = row_snap.selected {
                    let x = TERM_PAD_X + f32::from(from) * cell_w;
                    let sw = f32::from(to.saturating_sub(from) + 1) * cell_w;
                    shape = shape.rect([x, y, sw, cell_h], selection_color);
                }
            }

            // Pass 2: cursor (drawn below inverted box-drawing glyphs & text).
            if let Some(cur) = cursor_snap
                && cur.visible
                && !scrolled_up
            {
                let cx = TERM_PAD_X + f32::from(cur.col) * cell_w;
                let cy = TERM_PAD_Y + f32::from(cur.row) * cell_h;
                let cw = f32::from(cur.span) * cell_w;
                let hollow_rect = |s: Shape, col: Color| {
                    s.segment([cx, cy + 1.0], [cx + cw, cy + 1.0], 1.0, LineCap::Butt, col)
                        .segment(
                            [cx, cy + cell_h - 1.0],
                            [cx + cw, cy + cell_h - 1.0],
                            1.0,
                            LineCap::Butt,
                            col,
                        )
                        .segment([cx, cy + 1.0], [cx, cy + cell_h - 1.0], 1.0, LineCap::Butt, col)
                        .segment(
                            [cx + cw, cy + 1.0],
                            [cx + cw, cy + cell_h - 1.0],
                            1.0,
                            LineCap::Butt,
                            col,
                        )
                };
                if focused {
                    match cur.style {
                        TerminalCursorStyle::Block => {
                            shape = shape.rounded_rect(
                                [cx, cy + 1.0, cw, cell_h - 2.0],
                                1.5,
                                cursor_color.alpha(0.85),
                            );
                        }
                        TerminalCursorStyle::Bar => {
                            shape = shape.rounded_rect(
                                [cx, cy + 1.0, 2.0, cell_h - 2.0],
                                1.0,
                                cursor_color,
                            );
                        }
                        TerminalCursorStyle::Underline => {
                            shape = shape.rect([cx, cy + cell_h - 2.5, cw, 2.0], cursor_color);
                        }
                        TerminalCursorStyle::BlockHollow => {
                            shape = hollow_rect(shape, cursor_color.alpha(0.75));
                        }
                    }
                } else {
                    shape = hollow_rect(shape, cursor_color.alpha(0.45));
                }
            }

            // Pass 3: crisp GPU box-drawing / block glyphs and text decorations.
            for (row_idx, row_snap) in rows_rc.iter().enumerate() {
                let y = TERM_PAD_Y + row_idx as f32 * cell_h;
                if y > h {
                    break;
                }
                for &glyph in &row_snap.canvas_glyphs {
                    shape = draw_canvas_glyph(
                        shape,
                        glyph,
                        y,
                        cell_w,
                        cell_h,
                        inverts_glyph,
                        default_bg,
                    );
                }
                for dec in &row_snap.decorations {
                    let x0 = TERM_PAD_X + f32::from(dec.start_col) * cell_w;
                    let x1 = x0 + f32::from(dec.span) * cell_w;
                    let dy = match dec.kind {
                        TerminalDecorationKind::Underline => y + cell_h - 1.5,
                        TerminalDecorationKind::Strikethrough => y + cell_h * 0.52,
                        TerminalDecorationKind::Overline => y + 1.0,
                    };
                    shape = shape.segment([x0, dy], [x1, dy], 1.0, LineCap::Butt, dec.color);
                }
            }

            for &(row, from, to) in &link {
                let y = TERM_PAD_Y + (f32::from(row) + 1.0) * cell_h - 1.5;
                let x = TERM_PAD_X + f32::from(from) * cell_w;
                let end = TERM_PAD_X + f32::from(to + 1) * cell_w;
                shape = shape.segment([x, y], [end, y], 1.0, LineCap::Butt, link_color);
            }

            // Pass 4: scrollback indicator thumb along the right edge.
            if scrollbar.total_rows > scrollbar.viewport_rows && scrollbar.total_rows > 0 {
                let track_h = (h - 12.0).max(20.0);
                let ratio =
                    (scrollbar.viewport_rows as f32 / scrollbar.total_rows as f32).clamp(0.06, 1.0);
                let thumb_h = (track_h * ratio).max(20.0);
                let max_off = (scrollbar.total_rows - scrollbar.viewport_rows).max(1) as f32;
                let pos = (scrollbar.offset as f32 / max_off).clamp(0.0, 1.0);
                let thumb_y = 6.0 + pos * (track_h - thumb_h);
                shape = shape.rounded_rect([w - 6.0, thumb_y, 3.5, thumb_h], 2.0, thumb_color);
            }

            shape
        })
        .w_full()
        .h_full()
    });

    // Hidden 10-char monospace probe so Core Text / Parley reports the exact live cell advance.
    let metric_probe = text("MMMMMMMMMM")
        .font(terminal_font(false, false))
        .color(Color::TRANSPARENT)
        .pin(Some(0.0), Some(0.0), None, None)
        .on_layout_tx(|s: &mut AppState, rect: [f32; 4], _| {
            s.terminal_update_cell_metrics(rect[2] / 10.0, rect[3]);
        });

    let win_h = rune::memo::window_size().map_or(f32::INFINITY, |(_, h)| h);
    let mut surface = col()
        .key("ghostty-terminal-surface")
        .role("textbox")
        .label("Interactive Ghostty terminal")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .clip_rounded(0.0)
        .fill(well_bg)
        .cursor(if s.follows_terminal_link() { Cursor::Pointer } else { Cursor::Text })
        .focusable(true)
        .no_focus_ring()
        .on_focus_change(|s: &mut AppState, focused, _| s.terminal_focus_changed(focused))
        .on_drag(|s: &mut AppState, drag, tx: &mut Tx| {
            if drag.phase == rune::Phase::Down {
                s.terminal_focused = true;
                tx.focus("ghostty-terminal-surface", false);
            }
            s.terminal_press(drag, tx.mods().cmd, tx);
        })
        .on_pointer_move_local(|s: &mut AppState, at: PointerEvent, tx: &mut Tx| {
            if at.pressing || !s.terminal_pointer_moved(at.x, at.y, tx.mods().cmd) {
                tx.live_only();
            }
        })
        .on_hover_change(|s: &mut AppState, inside, tx: &mut Tx| {
            if inside || s.terminal_link().is_none() {
                tx.live_only();
            }
            if !inside {
                s.leave_terminal_link();
            }
        })
        .on_layout_tx(|s: &mut AppState, rect: [f32; 4], _| {
            s.terminal_resize_to_pixels(rect[2], rect[3]);
        })
        .on_key(|s: &mut AppState, ev, tx: &mut Tx| {
            if ev.is_command('c')
                && let Some(selected) = s.terminal_vt.selected_text()
            {
                tx.copy(selected);
                return true;
            }
            s.terminal_handle_key(ev)
        })
        .on_wheel(|s: &mut AppState, ev, _| s.terminal_handle_wheel(ev.dy, ev.x, ev.y))
        .child(bg_canvas)
        .child(metric_probe);

    let fg_bits = color_bits(snap.default_fg);
    let bg_bits = color_bits(well_bg);
    let cell_w_bits = cell_w.to_bits();
    let cell_h_bits = cell_h.to_bits();
    for (row_idx, row_data) in snap.rows_data.iter().enumerate() {
        if row_data.text_runs.is_empty() {
            continue;
        }
        let row_inverts = inverts_glyph
            && cursor_snap.is_some_and(|cur| usize::from(cur.row) == row_idx);
        let mut rh = DefaultHasher::new();
        (
            row_idx,
            row_data.text_version,
            row_inverts,
            fg_bits,
            bg_bits,
            cell_w_bits,
            cell_h_bits,
        )
            .hash(&mut rh);
        let row_ver = rh.finish();
        let y = TERM_PAD_Y + row_idx as f32 * cell_h;
        surface = surface.child(memo(term_row_key(row_idx), row_ver, || {
            build_terminal_row(
                row_data,
                y,
                cell_w,
                cell_h,
                snap.default_fg,
                well_bg,
                row_inverts,
            )
        }));
    }

    if !can_terminal {
        surface = surface.child(
            row()
                .pin(None, None, Some(12.0), Some(10.0))
                .px(10.0)
                .py(4.0)
                .radius(6.0)
                .fill(c.layer_01.alpha(0.92))
                .border(1.0, c.border_weak)
                .child(
                    text("Read-only: this sign-in can't type in the terminal")
                        .font(k.ty.small)
                        .color(c.text_muted),
                ),
        );
    }

    if let Some(link) = s.terminal_link() {
        surface = surface.child(
            row()
                .key("terminal-link")
                .pin(Some(12.0), None, None, Some(10.0))
                .max_w(560.0)
                .px(10.0)
                .py(4.0)
                .gap(6.0)
                .radius(6.0)
                .fill(c.layer_01.alpha(0.95))
                .border(1.0, c.border_weak)
                .child(
                    text("⌘-click to open").shrink_by(0.0).font(k.ty.small).color(c.text_muted),
                )
                .child(
                    text(link.opens()).font(k.ty.small.mono()).color(c.text_base).truncate(),
                ),
        );
    }

    // Subtle top hairline separates the tab strip from the terminal viewport when focused,
    // replacing a heavy full-perimeter focus ring while preserving focus telemetry and layout.
    let header_divider = if focused {
        el().key("terminal-focus-ring")
            .w_full()
            .h(1.0)
            .shrink_by(0.0)
            .fill(c.border_focus.alpha(0.30))
    } else {
        h_hairline(k)
    };

    let mut root = col()
        .key(if in_right_panel {
            "terminal-panel-surface"
        } else {
            "terminal-drawer"
        })
        .w_full()
        .fill(well_bg);
    if in_right_panel {
        root = root.grow(1.0).min_h(0.0);
    } else {
        root = root
            .h(AppState::terminal_drawer_fit(s.terminal_drawer_h, win_h))
            .shrink_by(0.0)
            .child(resize_handle(win_h, k));
    }

    root.child(header)
        .child(header_divider)
        .child(surface)
        .child(el().h(0.0))
}

/// The edge above the terminal, which is dragged to make it taller or shorter.
fn resize_handle(win_h: f32, k: &Kit) -> El {
    let c = &k.c;
    col()
        .key("terminal-resize-div")
        .role("separator")
        .label("Resize terminal")
        .w_full()
        .h(6.0)
        .shrink_by(0.0)
        .fill(c.layer_01)
        .hover_fill(c.border_focus.alpha(0.55))
        .cursor(Cursor::ResizeRow)
        .on_drag(move |s: &mut AppState, drag, _| {
            if drag.phase == rune::Phase::Down {
                if drag.clicks == 2 {
                    s.terminal_drawer_h = TERMINAL_DRAWER_H[1];
                }
                // Dragging starts from the height on screen, not a taller one that didn't fit.
                drag.data = AppState::terminal_drawer_fit(s.terminal_drawer_h, win_h);
            } else if drag.dy != 0.0 {
                s.resize_terminal_drawer(drag.data - drag.dy, win_h);
            }
        })
        .child(h_hairline(k))
}

/// The open thread's terminals.
fn tab_strip(s: &AppState, tabs: &[TerminalTab], focused: bool, k: &Kit) -> El {
    let c = &k.c;
    let can_terminal = s.can("terminal:operate");
    let mut strip = row()
        .key("terminal-tabs")
        .role("tablist")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h(34.0)
        .gap(2.0)
        .center_y()
        .scroll_x()
        .scroll_x_wheel(true)
        .scroll_edge_fade(SCROLL_FADE)
        .scroll_margin(SCROLL_FADE);
    for tab in tabs {
        let (ink, state) = match tab.state {
            TerminalTabState::Busy => (c.success.fg, ", running"),
            TerminalTabState::Ended => (c.warning.fg, ", ended"),
            TerminalTabState::Idle => (c.text_faint, ""),
            TerminalTabState::Unknown => (c.text_accent, ""),
        };
        let (id, id_close) = (tab.id.clone(), tab.id.clone());
        let close = can_terminal.then(|| {
            icon_tooltip(
                close_icon_btn(20.0, format!("Close {}", tab.label), k)
                    .hover_fill(c.layer_03)
                    .opacity(if tab.on_screen { 0.85 } else { 0.55 })
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.ask_close_terminal(&id_close);
                        s.apply_pending_layout_effects(tx);
                    }),
                format!("terminal-tab-close/{}", tab.id),
                if tab.state == TerminalTabState::Ended {
                    "Close"
                } else {
                    "Close, and end its shell"
                },
                None,
                Placement::Top,
            )
        });
        let indicator = tab.on_screen.then(|| {
            el().pin(Some(6.0), None, Some(6.0), Some(0.0))
                .h(2.0)
                .radius(1.0)
                .fill(if focused { c.bg_accent } else { c.border_strong.alpha(0.55) })
        });
        strip = strip.child(
            row()
                .key(format!("terminal-tab/{}", tab.id))
                .role("tab")
                .label(format!("{}{state}", tab.label))
                .a11y_selected(tab.on_screen)
                .tab_stop(k)
                .h(34.0)
                .pl(8.0)
                .pr(if can_terminal { 3.0 } else { 8.0 })
                .gap(6.0)
                .center_y()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .fill(if tab.on_screen { c.layer_02.alpha(0.55) } else { Color::TRANSPARENT })
                .hover_fill(if tab.on_screen { c.layer_02.alpha(0.75) } else { c.hover })
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.show_terminal(&id);
                    s.apply_pending_layout_effects(tx);
                })
                .child(el().size(6.0, 6.0).radius(3.0).fill(ink))
                .child(
                    text(tab.label.clone())
                        .max_w(150.0)
                        .font(if tab.on_screen { meta_medium_font(k) } else { meta_font(k) })
                        .color(if tab.on_screen { c.text_strong } else { c.text_muted })
                        .truncate(),
                )
                .children(close)
                .children(indicator),
        );
    }
    strip.child(icon_tooltip(
        IconButton::new(&ICON_PLUS)
            .label("New terminal")
            .control_size(ControlSize::Small)
            .variant(IconButtonVariant::GhostMuted)
            .disabled(!s.can_open_terminal())
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.new_terminal();
                s.apply_pending_layout_effects(tx);
            })
            .build(k),
        "terminal-new",
        "New terminal",
        Some("⌘T"),
        Placement::Top,
    ))
}

/// Asks before ending a shell that runs something, or may do.
fn end_session_question(s: &AppState, k: &Kit) -> El {
    let k = &crate::ui::custom::kit::solid(k);
    row()
        .key("terminal-end-controls")
        .gap(6.0)
        .center_y()
        .shrink_by(0.0)
        .child(
            text("End the shell and what it runs?").font(k.ty.small).color(k.c.text_base),
        )
        .child(
            Button::new("End")
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Danger)
                .disabled(!s.can("terminal:operate"))
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.confirm_end_terminal();
                    s.apply_pending_layout_effects(tx);
                })
                .build(k)
                .key("terminal-end-confirm"),
        )
        .child(
            Button::new("Cancel")
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Neutral)
                .on_press(|s: &mut AppState| s.cancel_end_terminal())
                .build(k)
                .key("terminal-end-cancel"),
        )
}

pub fn terminal_drawer(s: &AppState, k: &Kit) -> El {
    build_terminal_body(s, k, TerminalHost::Drawer)
}

pub fn terminal_panel_surface(s: &AppState, k: &Kit) -> El {
    build_terminal_body(s, k, TerminalHost::RightPanel)
}
