#![forbid(unsafe_code)]

use std::ops::Range;
use std::rc::Rc;

use ghostty_vt::key::{
    Action as KeyAction, Encoder as KeyEncoder, Event as KeyEventVt, Key as VtKey, Mods as VtMods,
    OptionAsAlt,
};
use ghostty_vt::mouse::{
    Action as MouseAction, Button as MouseButton, Encoder as MouseEncoder, EncoderSize,
    Event as MouseEventVt, Position as MousePosition,
};
use ghostty_vt::render::{CellIterator, CursorVisualStyle, Dirty, RowIterator};
use ghostty_vt::screen::{CellWide, GridRef, Screen, TrackedGridRef};
use ghostty_vt::selection::{FormatOptions, SelectLineOptions, SelectWordOptions, Selection};
use ghostty_vt::style::{Palette, RgbColor, Underline};
use ghostty_vt::terminal::{Mode, Point, PointCoordinate, PointSpace, ScrollViewport};
use ghostty_vt::{Event as VtEvent, RenderState, Terminal, TerminalOptions};
use rune::{Color, Key as RuneKey, KeyEvent as RuneKeyEvent};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalCursorStyle {
    Block,
    Bar,
    Underline,
    BlockHollow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalCursorSnapshot {
    /// The first column it covers: a wide character's left half, wherever in it the cursor is.
    pub col: u16,
    pub row: u16,
    /// How many columns it covers, 2 on a wide character.
    pub span: u16,
    pub style: TerminalCursorStyle,
    pub visible: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalDecorationKind {
    Underline,
    Strikethrough,
    Overline,
}

#[derive(Clone, Debug)]
pub struct TerminalBgRun {
    pub start_col: u16,
    pub span: u16,
    pub color: Color,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TerminalTextRun {
    pub start_col: u16,
    pub text: String,
    pub fg: Color,
    pub bold: bool,
    pub italic: bool,
    pub faint: bool,
    /// The one character the cursor is on, kept apart so a block cursor can invert it.
    pub under_cursor: bool,
}

#[derive(Clone, Debug)]
pub struct TerminalDecoration {
    pub start_col: u16,
    pub span: u16,
    pub kind: TerminalDecorationKind,
    pub color: Color,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalBoxKind {
    HorizontalLight,
    HorizontalHeavy,
    HorizontalDouble,
    VerticalLight,
    VerticalHeavy,
    VerticalDouble,
    /// Light/heavy corner or junction: `(up, right, down, left)` where `0 = none, 1 = light, 2 = heavy`.
    Arms(u8, u8, u8, u8),
    /// Double-line corner or junction: `(up, right, down, left)` booleans.
    DoubleArms(bool, bool, bool, bool),
}

#[derive(Clone, Copy, Debug)]
pub enum TerminalCanvasGlyph {
    /// Solid or shaded block element in 1/8th-cell fractions (`x0..x1`, `y0..y1`), coalesced
    /// across `span` columns when full-width.
    Block {
        start_col: u16,
        span: u16,
        x0_8: u8,
        y0_8: u8,
        x1_8: u8,
        y1_8: u8,
        alpha: u8,
        color: Color,
        under_cursor: bool,
    },
    /// Crisp vector box-drawing glyph, coalesced across `span` columns for horizontal runs.
    Box {
        start_col: u16,
        span: u16,
        kind: TerminalBoxKind,
        color: Color,
        under_cursor: bool,
    },
}

#[derive(Clone, Debug, Default)]
pub struct TerminalRowSnapshot {
    /// Bumped only when `text_runs` changes so per-row UI memos skip unchanged rows.
    pub text_version: u64,
    pub bg_runs: Vec<TerminalBgRun>,
    pub text_runs: Vec<TerminalTextRun>,
    pub decorations: Vec<TerminalDecoration>,
    pub canvas_glyphs: Vec<TerminalCanvasGlyph>,
    /// The first and last selected columns.
    pub selected: Option<(u16, u16)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TerminalScrollbarSnapshot {
    pub total_rows: u64,
    pub offset: u64,
    pub viewport_rows: u64,
}

impl TerminalScrollbarSnapshot {
    pub fn is_scrolled_up(self) -> bool {
        self.total_rows > self.viewport_rows
            && self.offset + self.viewport_rows < self.total_rows
    }
}

#[derive(Clone, Debug)]
pub struct TerminalSnapshot {
    pub version: u64,
    pub cols: u16,
    pub rows: u16,
    pub default_fg: Color,
    pub default_bg: Color,
    pub cursor_color: Color,
    pub rows_data: Vec<Rc<TerminalRowSnapshot>>,
    pub cursor: Option<TerminalCursorSnapshot>,
    pub scrollbar: TerminalScrollbarSnapshot,
    pub title: String,
    pub pwd: Option<String>,
}

const fn rgb(r: u8, g: u8, b: u8) -> RgbColor {
    RgbColor { r, g, b }
}

impl Default for TerminalSnapshot {
    fn default() -> Self {
        Self {
            version: 0,
            cols: 80,
            rows: 24,
            default_fg: rgb_to_color(rgb(229, 229, 231)),
            default_bg: rgb_to_color(rgb(10, 10, 10)),
            cursor_color: rgb_to_color(rgb(244, 244, 245)),
            rows_data: Vec::new(),
            cursor: None,
            scrollbar: TerminalScrollbarSnapshot::default(),
            title: String::new(),
            pwd: None,
        }
    }
}

fn rgb_to_color(c: RgbColor) -> Color {
    Color::srgba_u8(c.r, c.g, c.b, 255)
}

fn default_theme_colors(dark: bool) -> (RgbColor, RgbColor, RgbColor, Palette) {
    let mut palette = [RgbColor::default(); 256];
    let ansi16 = if dark {
        [
            rgb(24, 24, 27),    // 0 black
            rgb(248, 113, 113), // 1 red
            rgb(74, 222, 128),  // 2 green
            rgb(250, 204, 21),  // 3 yellow
            rgb(96, 165, 250),  // 4 blue
            rgb(192, 132, 252), // 5 magenta
            rgb(34, 211, 238),  // 6 cyan
            rgb(228, 228, 231), // 7 white
            rgb(113, 113, 122), // 8 bright black
            rgb(252, 165, 165), // 9 bright red
            rgb(134, 239, 172), // 10 bright green
            rgb(253, 224, 71),  // 11 bright yellow
            rgb(147, 197, 253), // 12 bright blue
            rgb(216, 180, 254), // 13 bright magenta
            rgb(103, 232, 249), // 14 bright cyan
            rgb(250, 250, 250), // 15 bright white
        ]
    } else {
        [
            rgb(24, 24, 27),    // 0 black
            rgb(220, 38, 38),   // 1 red
            rgb(21, 128, 61),   // 2 green
            rgb(161, 98, 7),    // 3 yellow
            rgb(37, 99, 235),   // 4 blue
            rgb(147, 51, 234),  // 5 magenta
            rgb(14, 116, 144),  // 6 cyan
            // The whites stay light: programs draw them as backgrounds under dark text.
            rgb(212, 212, 216), // 7 white
            rgb(113, 113, 122), // 8 bright black
            rgb(239, 68, 68),   // 9 bright red
            rgb(18, 133, 60),   // 10 bright green
            rgb(166, 98, 0),    // 11 bright yellow
            rgb(59, 130, 246),  // 12 bright blue
            rgb(168, 85, 247),  // 13 bright magenta
            rgb(6, 127, 152),   // 14 bright cyan
            rgb(250, 250, 250), // 15 bright white
        ]
    };
    palette[..16].copy_from_slice(&ansi16);

    // Standard 216-color 6x6x6 cube (16..231).
    const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    for (r_idx, &r) in LEVELS.iter().enumerate() {
        for (g_idx, &g) in LEVELS.iter().enumerate() {
            for (b_idx, &b) in LEVELS.iter().enumerate() {
                palette[16 + r_idx * 36 + g_idx * 6 + b_idx] = rgb(r, g, b);
            }
        }
    }
    // Standard 24-step grayscale ramp (232..255).
    for i in 0..24 {
        let v = (8 + i * 10) as u8;
        palette[232 + i] = rgb(v, v, v);
    }

    if dark {
        (rgb(229, 229, 231), rgb(10, 10, 10), rgb(244, 244, 245), Palette(palette))
    } else {
        (rgb(24, 24, 27), rgb(255, 255, 255), rgb(24, 24, 27), Palette(palette))
    }
}

/// What turning the mouse wheel over the terminal did.
#[derive(Debug, PartialEq, Eq)]
pub enum TerminalWheel {
    /// Moved through the scrollback.
    Scrolled,
    /// Has to reach the program on screen, which scrolls by itself.
    Send(Vec<u8>),
}

/// A line as it was printed, over as many rows as it is wrapped to.
#[derive(Debug, Default)]
pub struct TerminalLine {
    pub text: Vec<char>,
    /// Where each character is: its row, counted from the top of the screen, column and width.
    places: Vec<(i64, u16, u16)>,
    /// Which character was asked for.
    pub at: usize,
    /// What the program says it links to there, and the characters of that link.
    pub uri: Option<(String, Range<usize>)>,
}

impl TerminalLine {
    /// Where some of its characters are on screen: a row, and the first and last column on it.
    pub fn cells(&self, span: Range<usize>) -> Vec<(u16, u16, u16)> {
        let mut cells: Vec<(u16, u16, u16)> = Vec::new();
        for (row, col, width) in self.places.get(span).into_iter().flatten() {
            let Ok(row) = u16::try_from(*row) else { continue };
            let last = col + width.saturating_sub(1);
            match cells.last_mut() {
                Some((r, _, to)) if *r == row => *to = last,
                _ => cells.push((row, *col, last)),
            }
        }
        cells
    }
}

fn uri_of(at: &GridRef<'_>, buf: &mut Vec<u8>) -> Option<String> {
    if !at.cell().and_then(|cell| cell.has_hyperlink()).unwrap_or(false) {
        return None;
    }
    if buf.len() < 512 {
        buf.resize(512, 0);
    }
    for _ in 0..2 {
        match at.hyperlink_uri(buf) {
            Ok(len) => {
                return std::str::from_utf8(&buf[..len])
                    .ok()
                    .filter(|uri| !uri.is_empty())
                    .map(str::to_owned);
            }
            Err(ghostty_vt::Error::OutOfSpace { required }) => buf.resize(required, 0),
            Err(_) => return None,
        }
    }
    None
}

const DEFAULT_MAX_SCROLLBACK: usize = 2_000_000;

struct GhosttyVtCore {
    /// Where the selection being dragged out began. Follows its cell through new output.
    selection_anchor: Option<TrackedGridRef>,
    /// Selects by characters on 1, words on 2 and lines on 3.
    selection_clicks: u32,
    mouse_encoder: MouseEncoder,
    mouse_event: MouseEventVt,
    terminal: Terminal,
    render_state: RenderState,
    row_iter: RowIterator,
    cell_iter: CellIterator,
    key_encoder: KeyEncoder,
    key_event: KeyEventVt,
}

impl GhosttyVtCore {
    fn new(cols: u16, rows: u16, dark: bool) -> Self {
        let mut terminal = Terminal::new(TerminalOptions {
            cols,
            rows,
            max_scrollback: DEFAULT_MAX_SCROLLBACK,
        })
        .expect("libghostty-vt terminal allocation");
        GhosttyTerminal::apply_theme(&mut terminal, dark);
        Self {
            selection_anchor: None,
            selection_clicks: 1,
            mouse_encoder: MouseEncoder::new().expect("libghostty-vt mouse encoder"),
            mouse_event: MouseEventVt::new().expect("libghostty-vt mouse event"),
            terminal,
            render_state: RenderState::new().expect("libghostty-vt render state"),
            row_iter: RowIterator::new().expect("libghostty-vt row iterator"),
            cell_iter: CellIterator::new().expect("libghostty-vt cell iterator"),
            key_encoder: KeyEncoder::new().expect("libghostty-vt key encoder"),
            key_event: KeyEventVt::new().expect("libghostty-vt key event"),
        }
    }
}

pub struct GhosttyTerminal {
    /// Lazily allocated on first terminal use and released on `reset()` so users who never open
    /// the terminal pay zero libghostty-vt memory overhead and detached sessions return pages.
    core: Option<GhosttyVtCore>,
    cols: u16,
    rows: u16,
    dark_theme: bool,
    title: String,
    pwd: Option<String>,
    snapshot: TerminalSnapshot,
    next_row_version: u64,
    demo_line_buf: String,
}

impl GhosttyTerminal {
    pub fn new(cols: u16, rows: u16, dark: bool) -> Self {
        let cols = cols.clamp(20, 300);
        let rows = rows.clamp(5, 120);
        let (fg, bg, cursor, _) = default_theme_colors(dark);
        let snapshot = TerminalSnapshot {
            version: 1,
            cols,
            rows,
            default_fg: rgb_to_color(fg),
            default_bg: rgb_to_color(bg),
            cursor_color: rgb_to_color(cursor),
            rows_data: Vec::new(),
            cursor: None,
            scrollbar: TerminalScrollbarSnapshot {
                total_rows: u64::from(rows),
                offset: 0,
                viewport_rows: u64::from(rows),
            },
            title: String::new(),
            pwd: None,
        };
        Self {
            core: None,
            cols,
            rows,
            dark_theme: dark,
            title: String::new(),
            pwd: None,
            snapshot,
            next_row_version: 1,
            demo_line_buf: String::new(),
        }
    }

    fn ensure_core(&mut self) -> &mut GhosttyVtCore {
        let (cols, rows, dark) = (self.cols, self.rows, self.dark_theme);
        self.core.get_or_insert_with(|| GhosttyVtCore::new(cols, rows, dark))
    }

    #[cfg(test)]
    pub fn is_allocated(&self) -> bool {
        self.core.is_some()
    }

    fn apply_theme(terminal: &mut Terminal, dark: bool) {
        let (fg, bg, cursor, palette) = default_theme_colors(dark);
        let _ = terminal.set_default_fg_color(Some(fg));
        let _ = terminal.set_default_bg_color(Some(bg));
        let _ = terminal.set_default_cursor_color(Some(cursor));
        let _ = terminal.set_default_color_palette(Some(palette));
    }

    pub fn cols(&self) -> u16 {
        self.cols
    }

    pub fn rows(&self) -> u16 {
        self.rows
    }

    pub fn snapshot(&self) -> &TerminalSnapshot {
        &self.snapshot
    }

    /// Takes on the app's appearance, and says whether that changed anything.
    pub fn sync_theme(&mut self, dark: bool) -> bool {
        if self.dark_theme == dark {
            return false;
        }
        self.dark_theme = dark;
        if let Some(core) = self.core.as_mut() {
            Self::apply_theme(&mut core.terminal, dark);
            self.refresh_snapshot(true);
        } else {
            let (fg, bg, cursor, _) = default_theme_colors(dark);
            self.snapshot.default_fg = rgb_to_color(fg);
            self.snapshot.default_bg = rgb_to_color(bg);
            self.snapshot.cursor_color = rgb_to_color(cursor);
            self.snapshot.version = self.snapshot.version.wrapping_add(1).max(1);
        }
        true
    }

    /// Feeds raw PTY bytes into `libghostty-vt` and returns any outbound query replies
    /// (DSR/DA/XTVERSION/mode reports) that must be written back to the server PTY.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        if bytes.is_empty() {
            return Vec::new();
        }
        let mut replies = Vec::new();
        let mut next_title = None;
        let mut next_pwd = None;
        {
            let core = self.ensure_core();
            core.terminal.vt_write(bytes);
            for ev in core.terminal.events() {
                match ev {
                    VtEvent::PtyWrite(data) if !data.is_empty() => replies.push(data),
                    VtEvent::TitleChanged(title) => next_title = Some(title),
                    VtEvent::PwdChanged(pwd) => {
                        let cleaned = pwd.strip_prefix("file://").unwrap_or(&pwd);
                        let path = if let Some(slash) = cleaned.find('/') {
                            &cleaned[slash..]
                        } else {
                            cleaned
                        };
                        if !path.is_empty() {
                            next_pwd = Some(path.to_owned());
                        }
                    }
                    _ => {}
                }
            }
        }
        if let Some(title) = next_title {
            self.title = title;
        }
        if let Some(pwd) = next_pwd {
            self.pwd = Some(pwd);
        }
        self.refresh_snapshot(false);
        replies
    }

    pub fn reset(&mut self) {
        self.core = None;
        self.title.clear();
        self.pwd = None;
        self.demo_line_buf.clear();
        let (fg, bg, cursor, _) = default_theme_colors(self.dark_theme);
        self.snapshot.version = self.snapshot.version.wrapping_add(1).max(1);
        self.snapshot.cols = self.cols;
        self.snapshot.rows = self.rows;
        self.snapshot.default_fg = rgb_to_color(fg);
        self.snapshot.default_bg = rgb_to_color(bg);
        self.snapshot.cursor_color = rgb_to_color(cursor);
        self.snapshot.rows_data.clear();
        self.snapshot.rows_data.shrink_to_fit();
        self.snapshot.cursor = None;
        self.snapshot.scrollbar = TerminalScrollbarSnapshot {
            total_rows: u64::from(self.rows),
            offset: 0,
            viewport_rows: u64::from(self.rows),
        };
        self.snapshot.title.clear();
        self.snapshot.pwd = None;
    }

    pub fn clear_screen(&mut self) {
        let Some(core) = self.core.as_mut() else {
            return;
        };
        core.terminal.vt_write(b"\x1b[3J\x1b[2J\x1b[H");
        let _ = core.terminal.events();
        self.refresh_snapshot(true);
    }

    pub fn resize(&mut self, cols: u16, rows: u16, cell_w_px: u32, cell_h_px: u32) -> bool {
        let cols = cols.clamp(20, 300);
        let rows = rows.clamp(5, 120);
        if cols == self.cols && rows == self.rows {
            return false;
        }
        self.cols = cols;
        self.rows = rows;
        if let Some(core) = self.core.as_mut() {
            let _ = core
                .terminal
                .resize(cols, rows, cell_w_px.max(1), cell_h_px.max(1));
            self.refresh_snapshot(true);
        } else {
            self.snapshot.cols = cols;
            self.snapshot.rows = rows;
            self.snapshot.scrollbar = TerminalScrollbarSnapshot {
                total_rows: u64::from(rows),
                offset: 0,
                viewport_rows: u64::from(rows),
            };
            self.snapshot.version = self.snapshot.version.wrapping_add(1).max(1);
        }
        true
    }

    pub fn scroll_lines(&mut self, delta: isize) {
        if delta == 0 {
            return;
        }
        let Some(core) = self.core.as_mut() else {
            return;
        };
        core.terminal.scroll_viewport(ScrollViewport::Delta(delta));
        self.refresh_snapshot(false);
    }

    pub fn scroll_to_bottom(&mut self) {
        let Some(core) = self.core.as_mut() else {
            return;
        };
        core.terminal.scroll_viewport(ScrollViewport::Bottom);
        self.refresh_snapshot(false);
    }

    /// Whether a full-screen program (such as `vim` or `less`) owns the alternate screen buffer.
    pub fn is_alt_screen(&self) -> bool {
        self.core
            .as_ref()
            .is_some_and(|c| c.terminal.active_screen().is_ok_and(|s| s == Screen::Alternate))
    }

    /// Turns the wheel by `lines` (positive reveals earlier output) with the pointer over `cell`,
    /// a column and row of the viewport.
    ///
    /// A program that takes the mouse gets wheel events. One that fills the alternate screen
    /// without it, like `less`, gets arrow keys, as there is no scrollback to move through.
    pub fn wheel(&mut self, lines: isize, cell: (u16, u16)) -> TerminalWheel {
        /// One flick must not queue up more than the program can draw.
        const MAX_STEPS: usize = 40;
        let steps = lines.unsigned_abs().min(MAX_STEPS);
        let Some(core) = self.core.as_ref() else {
            return TerminalWheel::Scrolled;
        };
        if core.terminal.is_mouse_tracking().unwrap_or(false) {
            return TerminalWheel::Send(self.encode_wheel(lines > 0, steps, cell));
        }
        let fills_screen = core.terminal.active_screen().is_ok_and(|s| s == Screen::Alternate);
        if fills_screen {
            if !core.terminal.mode(Mode::ALT_SCROLL).unwrap_or(true) {
                return TerminalWheel::Send(Vec::new());
            }
            let application = core.terminal.mode(Mode::DECCKM).unwrap_or(false);
            let arrow: &[u8] = match (lines > 0, application) {
                (true, false) => b"\x1b[A",
                (false, false) => b"\x1b[B",
                (true, true) => b"\x1bOA",
                (false, true) => b"\x1bOB",
            };
            return TerminalWheel::Send(arrow.repeat(steps));
        }
        self.scroll_lines(-lines);
        TerminalWheel::Scrolled
    }

    fn encode_wheel(&mut self, up: bool, steps: usize, (col, row): (u16, u16)) -> Vec<u8> {
        let cols = self.cols;
        let rows = self.rows;
        let Some(core) = self.core.as_mut() else {
            return Vec::new();
        };
        // Cells of a made-up whole size, as the real ones are fractions of a pixel wide.
        const CELL: (u32, u32) = (10, 20);
        core.mouse_encoder.set_options_from_terminal(&core.terminal).set_size(EncoderSize {
            screen_width: u32::from(cols) * CELL.0,
            screen_height: u32::from(rows) * CELL.1,
            cell_width: CELL.0,
            cell_height: CELL.1,
            padding_top: 0,
            padding_bottom: 0,
            padding_right: 0,
            padding_left: 0,
        });
        let col = col.min(cols.saturating_sub(1));
        let row = row.min(rows.saturating_sub(1));
        core.mouse_event
            .set_action(MouseAction::Press)
            .set_button(Some(if up { MouseButton::Four } else { MouseButton::Five }))
            .set_mods(VtMods::empty())
            .set_position(MousePosition {
                x: (u32::from(col) * CELL.0 + CELL.0 / 2) as f32,
                y: (u32::from(row) * CELL.1 + CELL.1 / 2) as f32,
            });
        let mut out = Vec::new();
        for _ in 0..steps {
            let mut one = Vec::with_capacity(16);
            if core.mouse_encoder.encode_to_vec(&core.mouse_event, &mut one).is_ok() {
                out.append(&mut one);
            }
        }
        out
    }

    fn viewport_point(&self, (col, row): (u16, u16)) -> Point {
        Point::Viewport(PointCoordinate {
            x: col.min(self.cols.saturating_sub(1)),
            y: u32::from(row.min(self.rows.saturating_sub(1))),
        })
    }

    /// Presses on `cell`. A single press only marks where a drag selects from; a second one
    /// selects the word under it and a third its line.
    pub fn begin_selection(&mut self, cell: (u16, u16), clicks: u32) {
        let point = self.viewport_point(cell);
        let core = self.ensure_core();
        core.selection_clicks = clicks.max(1);
        core.selection_anchor = core.terminal.track_grid_ref(point).ok();
        let _ = core.terminal.set_selection(None);
        if core.selection_clicks > 1 {
            self.select_to(cell);
        }
        self.refresh_snapshot(false);
    }

    /// Selects from where the press began to `cell`, both included.
    pub fn extend_selection(&mut self, cell: (u16, u16)) {
        if self.core.is_none() {
            return;
        }
        self.select_to(cell);
        self.refresh_snapshot(false);
    }

    fn select_to(&self, cell: (u16, u16)) {
        let Some(core) = self.core.as_ref() else {
            return;
        };
        let terminal = &core.terminal;
        let Some(anchor) = core
            .selection_anchor
            .as_ref()
            .and_then(|a| a.snapshot(terminal).ok().flatten())
        else {
            return;
        };
        let Ok(head) = terminal.grid_ref(self.viewport_point(cell)) else {
            return;
        };
        let place = |at: &GridRef<'_>| {
            let point = terminal.point_from_grid_ref(at, PointSpace::Screen).ok().flatten();
            point.map(|p| (p.y, p.x))
        };
        let backwards = place(&head) < place(&anchor);
        // The word or line around a cell, or the cell alone where there is none.
        let around = |at: &GridRef<'_>| {
            let unit = match core.selection_clicks {
                1 => None,
                2 => terminal.select_word(SelectWordOptions::new(at.clone())).ok().flatten(),
                _ => terminal.select_line(SelectLineOptions::new(at.clone())).ok().flatten(),
            };
            unit.map(|u| (u.start(), u.end()))
        };
        let from = match around(&anchor) {
            Some((start, end)) => if backwards { end } else { start },
            None => anchor,
        };
        let to = match around(&head) {
            Some((start, end)) => if backwards { start } else { end },
            None => head,
        };
        let _ = terminal.set_selection(Some(&Selection::new(from, to, false)));
    }

    /// Whether there was a selection to clear.
    pub fn clear_selection(&mut self) -> bool {
        let Some(core) = self.core.as_mut() else {
            return false;
        };
        core.selection_anchor = None;
        if !core.terminal.selection().is_ok_and(|s| s.is_some()) {
            return false;
        }
        let _ = core.terminal.set_selection(None);
        self.refresh_snapshot(false);
        true
    }

    #[cfg(test)]
    pub fn has_selection(&self) -> bool {
        self.core
            .as_ref()
            .is_some_and(|core| core.terminal.selection().is_ok_and(|s| s.is_some()))
    }

    /// The selected text, with wrapped lines joined and no spaces trailing them.
    pub fn selected_text(&self) -> Option<String> {
        let core = self.core.as_ref()?;
        let options = FormatOptions::new().with_unwrap(true).with_trim(true);
        let bytes = core.terminal.format_selection_alloc(options).ok().flatten()?;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        (!text.is_empty()).then_some(text)
    }

    /// The line that `cell` of the viewport is on. `None` where nothing was printed.
    pub fn line_at(&self, cell: (u16, u16)) -> Option<TerminalLine> {
        /// Enough for any address, without reading a whole file printed on one line.
        const MAX_ROWS: u32 = 24;
        let terminal = &self.core.as_ref()?.terminal;
        let here = terminal.grid_ref(self.viewport_point(cell)).ok()?;
        let place = terminal.point_from_grid_ref(&here, PointSpace::Screen).ok().flatten()?;
        let top = i64::from(place.y) - i64::from(cell.1);
        let at = |x: u16, y: u32| terminal.grid_ref(Point::Screen(PointCoordinate { x, y })).ok();
        let row = |y: u32| at(0, y).and_then(|cell| cell.row().ok());

        let mut first = place.y;
        while first > 0
            && place.y - first < MAX_ROWS
            && row(first).is_some_and(|row| row.is_wrap_continuation().unwrap_or(false))
        {
            first -= 1;
        }
        let mut last = place.y;
        while last - place.y < MAX_ROWS
            && row(last).is_some_and(|row| row.is_wrapped().unwrap_or(false))
        {
            last += 1;
        }

        let mut uri_buf = Vec::new();
        let target = uri_of(&here, &mut uri_buf);
        let mut line = TerminalLine::default();
        let mut found = None;
        let mut linked = Vec::new();
        for y in first..=last {
            for x in 0..self.cols {
                let Some(cell_ref) = at(x, y) else { break };
                let width = match cell_ref.cell().and_then(|cell| cell.wide()) {
                    Ok(CellWide::SpacerTail | CellWide::SpacerHead) => continue,
                    Ok(CellWide::Wide) => 2,
                    _ => 1,
                };
                let start = line.text.len();
                let mut chars = ['\0'; 16];
                let len = cell_ref.graphemes(&mut chars).unwrap_or(0).min(chars.len());
                line.text.extend(&chars[..len]);
                if len == 0 {
                    line.text.push(' ');
                }
                line.places.resize(line.text.len(), (i64::from(y) - top, x, width));
                if y == place.y && (x..x + width).contains(&place.x) {
                    found = Some(start);
                }
                if target.is_some() {
                    let matches_uri = uri_of(&cell_ref, &mut uri_buf) == target;
                    linked.resize(line.text.len(), matches_uri);
                }
            }
        }
        line.at = found?;
        line.uri = target.map(|uri| {
            let mut span = line.at..line.at + 1;
            while linked.get(span.end) == Some(&true) {
                span.end += 1;
            }
            while span.start > 0 && linked[span.start - 1] {
                span.start -= 1;
            }
            (uri, span)
        });
        Some(line)
    }

    pub fn encode_paste(&self, text: &str) -> Vec<u8> {
        let bracketed = self
            .core
            .as_ref()
            .is_some_and(|core| core.terminal.mode(Mode::BRACKETED_PASTE).unwrap_or(false));
        let mut out_len = text.len() + 32;
        for _ in 0..2 {
            let mut input = text.as_bytes().to_vec();
            let mut out = vec![0u8; out_len];
            match ghostty_vt::paste::encode(&mut input, bracketed, &mut out) {
                Ok(len) => {
                    out.truncate(len);
                    return out;
                }
                Err(ghostty_vt::Error::OutOfSpace { required }) => out_len = required,
                Err(_) => break,
            }
        }
        text.replace('\n', "\r").into_bytes()
    }

    pub fn encode_key(&mut self, ev: &RuneKeyEvent) -> Option<Vec<u8>> {
        // Leave macOS Cmd shortcuts (`⌘C`, `⌘V`, `⌘J`, `⌘K`, `⌘1..9`) to the host shell.
        if ev.mods.cmd || ev.mods.logo {
            return None;
        }

        let mut mods = VtMods::empty();
        if ev.mods.shift {
            mods |= VtMods::SHIFT;
        }
        if ev.mods.alt {
            mods |= VtMods::ALT;
        }
        if ev.mods.ctrl {
            mods |= VtMods::CTRL;
        }

        let mut utf8_text: Option<String> = None;
        let mut unshifted: char = '\0';
        let vt_key = match &ev.key {
            RuneKey::Enter => VtKey::Enter,
            RuneKey::Backspace => VtKey::Backspace,
            RuneKey::Delete => VtKey::Delete,
            RuneKey::Tab => VtKey::Tab,
            RuneKey::Escape => VtKey::Escape,
            RuneKey::Left => VtKey::ArrowLeft,
            RuneKey::Right => VtKey::ArrowRight,
            RuneKey::Up => VtKey::ArrowUp,
            RuneKey::Down => VtKey::ArrowDown,
            RuneKey::Home => VtKey::Home,
            RuneKey::End => VtKey::End,
            RuneKey::PageUp => VtKey::PageUp,
            RuneKey::PageDown => VtKey::PageDown,
            RuneKey::Insert => VtKey::Insert,
            RuneKey::Function(n) => function_key(*n)?,
            RuneKey::Text(s) => {
                if s.is_empty() {
                    return None;
                }
                let mut chars = s.chars();
                let first = chars.next()?;
                let single_char = chars.next().is_none();

                if single_char {
                    let code = first as u32;
                    // On macOS, Ctrl+A..Z can arrive as C0 control byte (0x01..0x1A).
                    if (0x01..=0x1a).contains(&code) {
                        mods |= VtMods::CTRL;
                        let letter = char::from_u32(b'a' as u32 + (code - 1)).unwrap_or('a');
                        unshifted = letter;
                        ascii_char_to_vt_key(letter)
                    } else if ev.mods.ctrl {
                        let base = first.to_ascii_lowercase();
                        unshifted = base;
                        ascii_char_to_vt_key(base)
                    } else if ev.mods.alt {
                        let base = first.to_ascii_lowercase();
                        unshifted = base;
                        if first.is_ascii() {
                            utf8_text = Some(s.clone());
                            ascii_char_to_vt_key(base)
                        } else {
                            return Some(s.as_bytes().to_vec());
                        }
                    } else {
                        unshifted = first.to_ascii_lowercase();
                        utf8_text = Some(s.clone());
                        ascii_char_to_vt_key(first)
                    }
                } else {
                    // Multi-codepoint grapheme / IME committed string.
                    return Some(s.as_bytes().to_vec());
                }
            }
            _ => return None,
        };

        let core = self.ensure_core();
        core.key_encoder
            .set_options_from_terminal(&core.terminal)
            .set_macos_option_as_alt(OptionAsAlt::True);
        core.key_event
            .set_action(KeyAction::Press)
            .set_key(vt_key)
            .set_mods(mods)
            .set_consumed_mods(VtMods::empty())
            .set_composing(false)
            .set_unshifted_codepoint(unshifted)
            .set_utf8(utf8_text.clone());

        let mut out = Vec::with_capacity(16);
        if core.key_encoder.encode_to_vec(&core.key_event, &mut out).is_ok() && !out.is_empty() {
            return Some(out);
        }

        // Fallback for non-ASCII / Unicode characters when Ghostty key encoder yields empty.
        if let Some(txt) = utf8_text
            && !ev.mods.ctrl
        {
            return Some(txt.into_bytes());
        }
        None
    }

    /// Minimal local interactive responder for offline demo/preview mode.
    pub fn handle_demo_input(&mut self, bytes: &[u8]) {
        for &b in bytes {
            match b {
                0x03 => {
                    self.demo_line_buf.clear();
                    self.feed(b"^C\r\n\x1b[32m$\x1b[0m ");
                }
                0x0c => {
                    self.clear_screen();
                    let line = self.demo_line_buf.clone();
                    self.feed(format!("\x1b[32m$\x1b[0m {line}").as_bytes());
                }
                b'\r' | b'\n' => {
                    let cmd = self.demo_line_buf.trim().to_owned();
                    self.demo_line_buf.clear();
                    self.feed(b"\r\n");
                    match cmd.as_str() {
                        "" => {}
                        "clear" => {
                            self.clear_screen();
                        }
                        "help" => {
                            self.feed(
                                b"\x1b[1;36mlibghostty-vt\x1b[0m demo shell \xe2\x80\x94 connect to a live T3 Code server for a real PTY.\r\n",
                            );
                        }
                        other => {
                            self.feed(
                                format!(
                                    "\x1b[90m(demo)\x1b[0m ran \x1b[1m{other}\x1b[0m \x1b[32m\u{2713}\x1b[0m\r\n"
                                )
                                .as_bytes(),
                            );
                        }
                    }
                    self.feed(b"\x1b[32m$\x1b[0m ");
                }
                0x7f | 0x08 => {
                    if self.demo_line_buf.pop().is_some() {
                        self.feed(b"\x08 \x08");
                    }
                }
                0x20..=0x7e => {
                    self.demo_line_buf.push(b as char);
                    self.feed(&[b]);
                }
                _ => {}
            }
        }
    }

    fn refresh_snapshot(&mut self, force_full: bool) {
        let Some(core) = self.core.as_mut() else {
            return;
        };
        let alloc_row_version = |counter: &mut u64| {
            let v = *counter;
            *counter = counter.wrapping_add(1).max(1);
            v
        };
        let Ok(snap) = core.render_state.update(&core.terminal) else {
            return;
        };
        let dirty = snap.dirty().unwrap_or(Dirty::Full);
        let cols = snap.cols().unwrap_or(self.cols);
        let rows = snap.rows().unwrap_or(self.rows);
        let colors = snap.colors().ok();
        let default_fg_rgb = colors
            .as_ref()
            .map_or(rgb(229, 229, 231), |c| c.foreground);
        let default_bg_rgb = colors.as_ref().map_or(rgb(10, 10, 10), |c| c.background);
        let cursor_rgb = colors
            .as_ref()
            .and_then(|c| c.cursor)
            .unwrap_or(default_fg_rgb);

        let default_fg = rgb_to_color(default_fg_rgb);
        let default_bg = rgb_to_color(default_bg_rgb);
        let cursor_color = rgb_to_color(cursor_rgb);

        let prev_cursor = self.snapshot.cursor;
        let mut cursor = snap.cursor().ok().and_then(|c| {
            let vp = c.viewport?;
            let style = match c.visual_style {
                CursorVisualStyle::Block => TerminalCursorStyle::Block,
                CursorVisualStyle::Bar => TerminalCursorStyle::Bar,
                CursorVisualStyle::Underline => TerminalCursorStyle::Underline,
                CursorVisualStyle::BlockHollow => TerminalCursorStyle::BlockHollow,
                _ => TerminalCursorStyle::Block,
            };
            let col = vp.x.saturating_sub(u16::from(vp.at_wide_tail));
            let row = vp.y;
            let preserved_span = prev_cursor
                .filter(|p| p.col == col && p.row == row)
                .map_or(1, |p| p.span);
            Some(TerminalCursorSnapshot {
                col,
                row,
                span: preserved_span,
                style,
                visible: c.visible,
            })
        });

        let sb = core.terminal.scrollbar().ok();
        let scrollbar = sb
            .map(|s| TerminalScrollbarSnapshot {
                total_rows: s.total,
                offset: s.offset,
                viewport_rows: s.len,
            })
            .unwrap_or(TerminalScrollbarSnapshot {
                total_rows: u64::from(rows),
                offset: 0,
                viewport_rows: u64::from(rows),
            });

        let full_rebuild = force_full
            || dirty == Dirty::Full
            || self.snapshot.rows_data.len() != usize::from(rows)
            || self.snapshot.cols != cols
            || self.snapshot.default_fg != default_fg
            || self.snapshot.default_bg != default_bg;

        let cursor_pos_changed =
            prev_cursor.map(|c| (c.row, c.col)) != cursor.map(|c| (c.row, c.col));

        let mut any_row_changed = full_rebuild;
        let mut grapheme_buf = String::with_capacity(16);

        if full_rebuild {
            let mut rows_data = Vec::with_capacity(usize::from(rows));
            if let Ok(mut r_iter) = core.row_iter.update(&snap) {
                while let Some(row_handle) = r_iter.next() {
                    let row_idx = rows_data.len();
                    let prev_row = self.snapshot.rows_data.get(row_idx);
                    let mut row_snap = scan_terminal_row(
                        row_handle,
                        &mut core.cell_iter,
                        row_idx,
                        prev_row.map_or(0, |r| r.text_version),
                        default_fg_rgb,
                        default_bg_rgb,
                        &mut cursor,
                        &mut grapheme_buf,
                    );
                    if prev_row.is_none_or(|r| r.text_runs != row_snap.text_runs)
                        || row_snap.text_version == 0
                    {
                        row_snap.text_version = alloc_row_version(&mut self.next_row_version);
                    }
                    rows_data.push(Rc::new(row_snap));
                }
            }
            self.snapshot.rows_data = rows_data;
        } else if let Ok(mut r_iter) = core.row_iter.update(&snap) {
            let mut row_idx = 0usize;
            while let Some(row_handle) = r_iter.next() {
                if row_idx >= self.snapshot.rows_data.len() {
                    break;
                }
                let row_dirty = dirty != Dirty::Clean && row_handle.dirty().unwrap_or(true);
                let cursor_touches = cursor_pos_changed
                    && (prev_cursor.is_some_and(|c| usize::from(c.row) == row_idx)
                        || cursor.is_some_and(|c| usize::from(c.row) == row_idx));
                let sel = row_handle.selection().ok().flatten().map(|s| (s.start_x, s.end_x));
                let sel_changed = sel != self.snapshot.rows_data[row_idx].selected;

                if row_dirty || cursor_touches {
                    let prev_row = &self.snapshot.rows_data[row_idx];
                    let mut row_snap = scan_terminal_row(
                        row_handle,
                        &mut core.cell_iter,
                        row_idx,
                        prev_row.text_version,
                        default_fg_rgb,
                        default_bg_rgb,
                        &mut cursor,
                        &mut grapheme_buf,
                    );
                    if row_snap.text_runs != prev_row.text_runs {
                        row_snap.text_version = alloc_row_version(&mut self.next_row_version);
                    }
                    self.snapshot.rows_data[row_idx] = Rc::new(row_snap);
                    any_row_changed = true;
                } else if sel_changed {
                    // Selection-only update: preserve `text_version` so row text memos stay hot!
                    Rc::make_mut(&mut self.snapshot.rows_data[row_idx]).selected = sel;
                    any_row_changed = true;
                }
                row_idx += 1;
            }
        }

        let _ = snap.clean();

        let meta_changed = self.snapshot.cols != cols
            || self.snapshot.rows != rows
            || self.snapshot.default_fg != default_fg
            || self.snapshot.default_bg != default_bg
            || self.snapshot.cursor_color != cursor_color
            || self.snapshot.cursor != cursor
            || self.snapshot.scrollbar != scrollbar
            || self.snapshot.title != self.title
            || self.snapshot.pwd != self.pwd;

        if any_row_changed || meta_changed || self.snapshot.version == 0 {
            self.snapshot.version = self.snapshot.version.wrapping_add(1).max(1);
            self.snapshot.cols = cols;
            self.snapshot.rows = rows;
            self.snapshot.default_fg = default_fg;
            self.snapshot.default_bg = default_bg;
            self.snapshot.cursor_color = cursor_color;
            self.snapshot.cursor = cursor;
            self.snapshot.scrollbar = scrollbar;
            if self.snapshot.title != self.title {
                self.snapshot.title.clone_from(&self.title);
            }
            if self.snapshot.pwd != self.pwd {
                self.snapshot.pwd.clone_from(&self.pwd);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn scan_terminal_row(
    row_handle: &ghostty_vt::render::RowIteration<'_>,
    cell_iter: &mut CellIterator,
    row_idx: usize,
    text_version: u64,
    default_fg_rgb: RgbColor,
    default_bg_rgb: RgbColor,
    cursor: &mut Option<TerminalCursorSnapshot>,
    grapheme_buf: &mut String,
) -> TerminalRowSnapshot {
    let mut row_snap = TerminalRowSnapshot {
        text_version,
        selected: row_handle.selection().ok().flatten().map(|s| (s.start_x, s.end_x)),
        ..TerminalRowSnapshot::default()
    };
    let mut col_idx: u16 = 0;

    if let Ok(mut c_iter) = cell_iter.update(row_handle) {
        while let Some(cell) = c_iter.next() {
            let wide = cell
                .raw_cell()
                .and_then(|raw| raw.wide())
                .unwrap_or(CellWide::Narrow);
            if matches!(wide, CellWide::SpacerTail | CellWide::SpacerHead) {
                col_idx = col_idx.saturating_add(1);
                continue;
            }
            let cell_span: u16 = if wide == CellWide::Wide { 2 } else { 1 };
            let mut under_cursor = false;
            if let Some(cur) = cursor.as_mut()
                && usize::from(cur.row) == row_idx
                && cur.col == col_idx
            {
                cur.span = cell_span;
                under_cursor = true;
            }
            let style = cell.style().unwrap_or_default();

            let mut fg_rgb = cell.fg_color().ok().flatten().unwrap_or(default_fg_rgb);
            let mut bg_opt = cell.bg_color().ok().flatten();
            if style.inverse {
                let resolved_bg = bg_opt.unwrap_or(default_bg_rgb);
                bg_opt = Some(fg_rgb);
                fg_rgb = resolved_bg;
            }

            if let Some(bg_rgb) = bg_opt
                && bg_rgb != default_bg_rgb
            {
                let bg_col = rgb_to_color(bg_rgb);
                if let Some(last) = row_snap.bg_runs.last_mut()
                    && last.color == bg_col
                    && last.start_col + last.span == col_idx
                {
                    last.span = last.span.saturating_add(cell_span);
                } else {
                    row_snap.bg_runs.push(TerminalBgRun {
                        start_col: col_idx,
                        span: cell_span,
                        color: bg_col,
                    });
                }
            }

            let fg_col = rgb_to_color(fg_rgb);
            let dec_color = if style.faint {
                fg_col.alpha(0.62)
            } else {
                fg_col
            };
            if style.underline != Underline::None {
                push_decoration(
                    &mut row_snap.decorations,
                    col_idx,
                    cell_span,
                    TerminalDecorationKind::Underline,
                    dec_color,
                );
            }
            if style.strikethrough {
                push_decoration(
                    &mut row_snap.decorations,
                    col_idx,
                    cell_span,
                    TerminalDecorationKind::Strikethrough,
                    dec_color,
                );
            }
            if style.overline {
                push_decoration(
                    &mut row_snap.decorations,
                    col_idx,
                    cell_span,
                    TerminalDecorationKind::Overline,
                    dec_color,
                );
            }

            grapheme_buf.clear();
            let has_text = !style.invisible
                && cell.graphemes_utf8(grapheme_buf).is_ok()
                && !grapheme_buf.is_empty()
                && grapheme_buf != " ";

            if has_text {
                // Draw standard box-drawing and block characters directly on the GPU canvas so
                // TUI borders/bars render pixel-crisp with zero CoreText shaping overhead.
                let mut chars = grapheme_buf.chars();
                if cell_span == 1
                    && let Some(ch) = chars.next()
                    && chars.next().is_none()
                    && push_canvas_glyph(
                        &mut row_snap.canvas_glyphs,
                        col_idx,
                        ch,
                        dec_color,
                        under_cursor,
                    )
                {
                    col_idx = col_idx.saturating_add(1);
                    continue;
                }

                let can_coalesce_ascii = cell_span == 1
                    && grapheme_buf.len() == 1
                    && grapheme_buf.is_ascii()
                    && !under_cursor;
                let merged = if can_coalesce_ascii
                    && let Some(last) = row_snap.text_runs.last_mut()
                    && !last.under_cursor
                    && last.fg == fg_col
                    && last.bold == style.bold
                    && last.italic == style.italic
                    && last.faint == style.faint
                    && last.text.is_ascii()
                {
                    let last_end = last.start_col + last.text.len() as u16;
                    if col_idx == last_end {
                        last.text.push_str(grapheme_buf);
                        true
                    } else if col_idx > last_end && col_idx - last_end <= 2 {
                        for _ in 0..(col_idx - last_end) {
                            last.text.push(' ');
                        }
                        last.text.push_str(grapheme_buf);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if !merged {
                    row_snap.text_runs.push(TerminalTextRun {
                        start_col: col_idx,
                        text: grapheme_buf.clone(),
                        fg: fg_col,
                        bold: style.bold,
                        italic: style.italic,
                        faint: style.faint,
                        under_cursor,
                    });
                }
            }

            col_idx = col_idx.saturating_add(1);
        }
    }

    row_snap
}

/// Classifies common Unicode box-drawing (`U+2500..=U+257F`) and block (`U+2580..=U+259F`) glyphs
/// into crisp GPU vector primitives, coalescing horizontal bars and full-width blocks into single
/// draw calls.
fn push_canvas_glyph(
    list: &mut Vec<TerminalCanvasGlyph>,
    col: u16,
    ch: char,
    color: Color,
    under_cursor: bool,
) -> bool {
    let code = ch as u32;
    if !(0x2500..=0x259F).contains(&code) {
        return false;
    }

    let block: Option<(u8, u8, u8, u8, u8)> = match ch {
        '▀' => Some((0, 0, 8, 4, 255)),
        '▁' => Some((0, 7, 8, 8, 255)),
        '▂' => Some((0, 6, 8, 8, 255)),
        '▃' => Some((0, 5, 8, 8, 255)),
        '▄' => Some((0, 4, 8, 8, 255)),
        '▅' => Some((0, 3, 8, 8, 255)),
        '▆' => Some((0, 2, 8, 8, 255)),
        '▇' => Some((0, 1, 8, 8, 255)),
        '█' => Some((0, 0, 8, 8, 255)),
        '▉' => Some((0, 0, 7, 8, 255)),
        '▊' => Some((0, 0, 6, 8, 255)),
        '▋' => Some((0, 0, 5, 8, 255)),
        '▌' => Some((0, 0, 4, 8, 255)),
        '▍' => Some((0, 0, 3, 8, 255)),
        '▎' => Some((0, 0, 2, 8, 255)),
        '▏' => Some((0, 0, 1, 8, 255)),
        '▐' => Some((4, 0, 8, 8, 255)),
        '░' => Some((0, 0, 8, 8, 64)),
        '▒' => Some((0, 0, 8, 8, 128)),
        '▓' => Some((0, 0, 8, 8, 192)),
        '▔' => Some((0, 0, 8, 1, 255)),
        '▕' => Some((7, 0, 8, 8, 255)),
        _ => None,
    };
    if let Some((x0_8, y0_8, x1_8, y1_8, alpha)) = block {
        let full_width = x0_8 == 0 && x1_8 == 8;
        if full_width
            && !under_cursor
            && let Some(TerminalCanvasGlyph::Block {
                start_col,
                span,
                x0_8: lx0,
                y0_8: ly0,
                x1_8: lx1,
                y1_8: ly1,
                alpha: la,
                color: lc,
                under_cursor: luc,
            }) = list.last_mut()
            && !*luc
            && *lx0 == x0_8
            && *ly0 == y0_8
            && *lx1 == x1_8
            && *ly1 == y1_8
            && *la == alpha
            && *lc == color
            && *start_col + *span == col
        {
            *span = span.saturating_add(1);
            return true;
        }
        list.push(TerminalCanvasGlyph::Block {
            start_col: col,
            span: 1,
            x0_8,
            y0_8,
            x1_8,
            y1_8,
            alpha,
            color,
            under_cursor,
        });
        return true;
    }

    let box_kind = match ch {
        '─' => Some(TerminalBoxKind::HorizontalLight),
        '━' => Some(TerminalBoxKind::HorizontalHeavy),
        '═' => Some(TerminalBoxKind::HorizontalDouble),
        '│' => Some(TerminalBoxKind::VerticalLight),
        '┃' => Some(TerminalBoxKind::VerticalHeavy),
        '║' => Some(TerminalBoxKind::VerticalDouble),
        // Light/rounded/heavy corners & junctions: (up, right, down, left)
        '┌' | '╭' => Some(TerminalBoxKind::Arms(0, 1, 1, 0)),
        '┏' => Some(TerminalBoxKind::Arms(0, 2, 2, 0)),
        '┐' | '╮' => Some(TerminalBoxKind::Arms(0, 0, 1, 1)),
        '┓' => Some(TerminalBoxKind::Arms(0, 0, 2, 2)),
        '└' | '╰' => Some(TerminalBoxKind::Arms(1, 1, 0, 0)),
        '┗' => Some(TerminalBoxKind::Arms(2, 2, 0, 0)),
        '┘' | '╯' => Some(TerminalBoxKind::Arms(1, 0, 0, 1)),
        '┛' => Some(TerminalBoxKind::Arms(2, 0, 0, 2)),
        '├' => Some(TerminalBoxKind::Arms(1, 1, 1, 0)),
        '┝' => Some(TerminalBoxKind::Arms(1, 2, 1, 0)),
        '┠' => Some(TerminalBoxKind::Arms(2, 1, 2, 0)),
        '┣' => Some(TerminalBoxKind::Arms(2, 2, 2, 0)),
        '┤' => Some(TerminalBoxKind::Arms(1, 0, 1, 1)),
        '┥' => Some(TerminalBoxKind::Arms(1, 0, 1, 2)),
        '┨' => Some(TerminalBoxKind::Arms(2, 0, 2, 1)),
        '┫' => Some(TerminalBoxKind::Arms(2, 0, 2, 2)),
        '┬' => Some(TerminalBoxKind::Arms(0, 1, 1, 1)),
        '┯' => Some(TerminalBoxKind::Arms(0, 2, 1, 2)),
        '┰' => Some(TerminalBoxKind::Arms(0, 1, 2, 1)),
        '┳' => Some(TerminalBoxKind::Arms(0, 2, 2, 2)),
        '┴' => Some(TerminalBoxKind::Arms(1, 1, 0, 1)),
        '┷' => Some(TerminalBoxKind::Arms(1, 2, 0, 2)),
        '┸' => Some(TerminalBoxKind::Arms(2, 1, 0, 1)),
        '┻' => Some(TerminalBoxKind::Arms(2, 2, 0, 2)),
        '┼' => Some(TerminalBoxKind::Arms(1, 1, 1, 1)),
        '┿' => Some(TerminalBoxKind::Arms(1, 2, 1, 2)),
        '╂' => Some(TerminalBoxKind::Arms(2, 1, 2, 1)),
        '╋' => Some(TerminalBoxKind::Arms(2, 2, 2, 2)),
        '╴' => Some(TerminalBoxKind::Arms(0, 0, 0, 1)),
        '╵' => Some(TerminalBoxKind::Arms(1, 0, 0, 0)),
        '╶' => Some(TerminalBoxKind::Arms(0, 1, 0, 0)),
        '╷' => Some(TerminalBoxKind::Arms(0, 0, 1, 0)),
        '╸' => Some(TerminalBoxKind::Arms(0, 0, 0, 2)),
        '╹' => Some(TerminalBoxKind::Arms(2, 0, 0, 0)),
        '╺' => Some(TerminalBoxKind::Arms(0, 2, 0, 0)),
        '╻' => Some(TerminalBoxKind::Arms(0, 0, 2, 0)),
        // Double-line corners & junctions
        '╔' => Some(TerminalBoxKind::DoubleArms(false, true, true, false)),
        '╗' => Some(TerminalBoxKind::DoubleArms(false, false, true, true)),
        '╚' => Some(TerminalBoxKind::DoubleArms(true, true, false, false)),
        '╝' => Some(TerminalBoxKind::DoubleArms(true, false, false, true)),
        '╠' => Some(TerminalBoxKind::DoubleArms(true, true, true, false)),
        '╣' => Some(TerminalBoxKind::DoubleArms(true, false, true, true)),
        '╦' => Some(TerminalBoxKind::DoubleArms(false, true, true, true)),
        '╩' => Some(TerminalBoxKind::DoubleArms(true, true, false, true)),
        '╬' => Some(TerminalBoxKind::DoubleArms(true, true, true, true)),
        _ => None,
    };
    let Some(kind) = box_kind else {
        return false;
    };

    let coalescable = matches!(
        kind,
        TerminalBoxKind::HorizontalLight
            | TerminalBoxKind::HorizontalHeavy
            | TerminalBoxKind::HorizontalDouble
    );
    if coalescable
        && !under_cursor
        && let Some(TerminalCanvasGlyph::Box {
            start_col,
            span,
            kind: lk,
            color: lc,
            under_cursor: luc,
        }) = list.last_mut()
        && !*luc
        && *lk == kind
        && *lc == color
        && *start_col + *span == col
    {
        *span = span.saturating_add(1);
        return true;
    }
    list.push(TerminalCanvasGlyph::Box {
        start_col: col,
        span: 1,
        kind,
        color,
        under_cursor,
    });
    true
}

fn push_decoration(
    list: &mut Vec<TerminalDecoration>,
    start_col: u16,
    span: u16,
    kind: TerminalDecorationKind,
    color: Color,
) {
    if let Some(last) = list.last_mut()
        && last.kind == kind
        && last.color == color
        && last.start_col + last.span == start_col
    {
        last.span = last.span.saturating_add(span);
    } else {
        list.push(TerminalDecoration {
            start_col,
            span,
            kind,
            color,
        });
    }
}

fn function_key(n: u8) -> Option<VtKey> {
    const FKEYS: [VtKey; 24] = [
        VtKey::F1,  VtKey::F2,  VtKey::F3,  VtKey::F4,  VtKey::F5,  VtKey::F6,
        VtKey::F7,  VtKey::F8,  VtKey::F9,  VtKey::F10, VtKey::F11, VtKey::F12,
        VtKey::F13, VtKey::F14, VtKey::F15, VtKey::F16, VtKey::F17, VtKey::F18,
        VtKey::F19, VtKey::F20, VtKey::F21, VtKey::F22, VtKey::F23, VtKey::F24,
    ];
    FKEYS.get(usize::from(n.checked_sub(1)?)).copied()
}

fn ascii_char_to_vt_key(ch: char) -> VtKey {
    const LETTERS: [VtKey; 26] = [
        VtKey::A, VtKey::B, VtKey::C, VtKey::D, VtKey::E, VtKey::F, VtKey::G, VtKey::H, VtKey::I,
        VtKey::J, VtKey::K, VtKey::L, VtKey::M, VtKey::N, VtKey::O, VtKey::P, VtKey::Q, VtKey::R,
        VtKey::S, VtKey::T, VtKey::U, VtKey::V, VtKey::W, VtKey::X, VtKey::Y, VtKey::Z,
    ];
    match ch.to_ascii_lowercase() {
        c @ 'a'..='z' => LETTERS[usize::from(c as u8 - b'a')],
        '0' | ')' => VtKey::Digit0,
        '1' | '!' => VtKey::Digit1,
        '2' | '@' => VtKey::Digit2,
        '3' | '#' => VtKey::Digit3,
        '4' | '$' => VtKey::Digit4,
        '5' | '%' => VtKey::Digit5,
        '6' | '^' => VtKey::Digit6,
        '7' | '&' => VtKey::Digit7,
        '8' | '*' => VtKey::Digit8,
        '9' | '(' => VtKey::Digit9,
        ' ' => VtKey::Space,
        '-' | '_' => VtKey::Minus,
        '=' | '+' => VtKey::Equal,
        '[' | '{' => VtKey::BracketLeft,
        ']' | '}' => VtKey::BracketRight,
        '\\' | '|' => VtKey::Backslash,
        ';' | ':' => VtKey::Semicolon,
        '\'' | '"' => VtKey::Quote,
        '`' | '~' => VtKey::Backquote,
        ',' | '<' => VtKey::Comma,
        '.' | '>' => VtKey::Period,
        '/' | '?' => VtKey::Slash,
        _ => VtKey::Unidentified,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terminal(output: &str) -> GhosttyTerminal {
        let mut term = GhosttyTerminal::new(20, 6, true);
        term.feed(output.as_bytes());
        term
    }

    #[test]
    fn the_wheel_reaches_a_program_that_fills_the_screen() {
        let send = |bytes: &[u8]| TerminalWheel::Send(bytes.to_vec());
        let lines: String = (0..30).map(|i| format!("line {i}\r\n")).collect();
        let mut term = terminal(&lines);
        assert_eq!(term.wheel(2, (0, 0)), TerminalWheel::Scrolled);
        assert!(term.snapshot().scrollbar.is_scrolled_up());

        // `less` leaves the mouse alone, and `vim` asks for the other kind of arrow keys.
        term.feed(b"\x1b[?1049h");
        assert_eq!(term.wheel(2, (0, 0)), send(b"\x1b[A\x1b[A"));
        assert_eq!(term.wheel(-1, (0, 0)), send(b"\x1b[B"));
        term.feed(b"\x1b[?1h");
        assert_eq!(term.wheel(1, (0, 0)), send(b"\x1bOA"));

        // `htop` takes the mouse, and is told where the pointer is.
        term.feed(b"\x1b[?1000h\x1b[?1006h");
        assert_eq!(term.wheel(1, (4, 2)), send(b"\x1b[<64;5;3M"));
        assert_eq!(term.wheel(-2, (4, 2)), send(b"\x1b[<65;5;3M\x1b[<65;5;3M"));
        assert_eq!(term.wheel(1, (999, 999)), send(b"\x1b[<64;20;6M"), "never off the screen");

        term.feed(b"\x1b[?1000l\x1b[?1049l");
        assert_eq!(term.wheel(1, (0, 0)), TerminalWheel::Scrolled);
    }

    #[test]
    fn the_cursor_covers_the_whole_of_a_wide_character() {
        // Back one column from after it is its right half.
        let term = terminal("a日\x1b[D");
        let cursor = term.snapshot().cursor.unwrap();
        assert_eq!((cursor.col, cursor.span), (1, 2));
        let term = terminal("ab\x1b[D");
        let cursor = term.snapshot().cursor.unwrap();
        assert_eq!((cursor.col, cursor.span), (1, 1));
    }

    #[test]
    fn a_selection_runs_either_way_and_by_words_and_lines() {
        let mut term = terminal("cargo test --locked\r\nok");
        let selected = |term: &mut GhosttyTerminal, from, to, clicks| {
            term.begin_selection(from, clicks);
            if from != to {
                term.extend_selection(to);
            }
            term.selected_text()
        };
        assert_eq!(selected(&mut term, (6, 0), (9, 0), 1).as_deref(), Some("test"));
        assert_eq!(selected(&mut term, (9, 0), (6, 0), 1).as_deref(), Some("test"));
        assert_eq!(selected(&mut term, (11, 0), (1, 1), 1).as_deref(), Some("--locked\nok"));
        assert_eq!(selected(&mut term, (7, 0), (7, 0), 1), None, "a click selects nothing");
        assert_eq!(selected(&mut term, (7, 0), (7, 0), 2).as_deref(), Some("test"));
        assert_eq!(selected(&mut term, (7, 0), (2, 0), 2).as_deref(), Some("cargo test"));
        assert_eq!(
            selected(&mut term, (7, 0), (7, 0), 3).as_deref(),
            Some("cargo test --locked")
        );
        assert!(term.clear_selection());
        assert!(!term.has_selection() && !term.clear_selection());
    }

    #[test]
    fn colors_read_on_a_light_background() {
        let (text, background, _, palette) = default_theme_colors(false);
        let contrast = |a: RgbColor, b: RgbColor| {
            let luminance = |c: RgbColor| rgb_to_color(c).luminance() + 0.05;
            let (a, b) = (luminance(a), luminance(b));
            a.max(b) / a.min(b)
        };
        for (i, color) in palette.0[..16].iter().enumerate() {
            if i == 7 || i == 15 {
                assert!(contrast(text, *color) > 7.0, "{i} is a background for dark text");
            } else {
                assert!(contrast(background, *color) > 3.5, "{i} is hard to read");
            }
        }
        for i in [2, 3, 6] {
            assert!(contrast(background, palette.0[i]) > 4.5, "{i} is hard to read");
        }
    }

    #[test]
    fn partial_updates_and_selection_preserve_unchanged_row_versions() {
        let mut term = terminal("row zero\r\nrow one");
        let row0_before = Rc::clone(&term.snapshot().rows_data[0]);
        let row1_ver_before = term.snapshot().rows_data[1].text_version;

        // Updating only row 1 must leave row 0's Rc and text_version untouched.
        term.feed(b" more");
        assert!(
            Rc::ptr_eq(&row0_before, &term.snapshot().rows_data[0]),
            "unchanged row 0 should be reused without re-scanning"
        );
        assert_ne!(term.snapshot().rows_data[1].text_version, row1_ver_before);

        // Selection-only update must keep text_version identical so per-row text memos stay hot.
        let row0_ver = term.snapshot().rows_data[0].text_version;
        let snap_ver = term.snapshot().version;
        term.begin_selection((0, 0), 1);
        term.extend_selection((3, 0));
        assert_eq!(term.snapshot().rows_data[0].selected, Some((0, 3)));
        assert_eq!(term.snapshot().rows_data[0].text_version, row0_ver);
        assert_ne!(term.snapshot().version, snap_ver);
    }

    #[test]
    fn box_drawing_and_blocks_coalesce_into_canvas_glyphs() {
        let line = format!("╭{}╮\r\n{}", "─".repeat(12), "█".repeat(8));
        let term = terminal(&line);
        let row0 = &term.snapshot().rows_data[0];
        let row1 = &term.snapshot().rows_data[1];
        assert!(row0.text_runs.is_empty(), "box border draws on GPU canvas");
        assert_eq!(row0.canvas_glyphs.len(), 3, "left corner + coalesced bar + right corner");
        assert!(matches!(
            row0.canvas_glyphs[1],
            TerminalCanvasGlyph::Box {
                start_col: 1,
                span: 12,
                kind: TerminalBoxKind::HorizontalLight,
                ..
            }
        ));
        assert!(row1.text_runs.is_empty(), "block bar draws on GPU canvas");
        assert_eq!(row1.canvas_glyphs.len(), 1);
        assert!(matches!(
            row1.canvas_glyphs[0],
            TerminalCanvasGlyph::Block {
                start_col: 0,
                span: 8,
                ..
            }
        ));
    }

    #[test]
    fn ghostty_terminal_allocates_lazily_and_releases_on_reset() {
        let mut term = GhosttyTerminal::new(80, 24, true);
        assert!(!term.is_allocated(), "unused terminal must not allocate libghostty-vt");
        term.resize(100, 30, 8, 16);
        assert!(!term.is_allocated(), "resizing an unused terminal must stay unallocated");
        assert_eq!((term.cols(), term.rows()), (100, 30));

        term.feed(b"hello world");
        assert!(term.is_allocated(), "feeding PTY bytes must allocate libghostty-vt");

        term.reset();
        assert!(!term.is_allocated(), "reset must drop libghostty-vt core to reclaim scrollback");
    }
}
