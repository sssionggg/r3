#![forbid(unsafe_code)]

//! Discord-style syntax-preserving live-styled Markdown composer.
//!
//! Raw Markdown stays verbatim in a plain `TextEdit` buffer — syntax delimiters (`` ` ``,
//! ```` ``` ````, `**`, `*`, `~~`, `# `, `> `, `- `, `1. `, `[text](url)`) are never stripped or
//! hidden. Instead, `composer_decorations` projects pre-flattened `rune::Span` styling,
//! strikethrough ranges, and fenced-code syntax highlights directly over the plain buffer (with a
//! thread-local LRU cache), while `handle_markdown_key` wraps/unwraps raw Markdown delimiters on
//! formatting shortcuts (`⌘B`, `⌘I`, `⇧⌘X`, `⌘E`), handles selection-surround typing, indents
//! fenced code and list lines on `Tab`/`Shift+Tab`, and inserts newlines on `Enter` inside fenced
//! code blocks.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::ops::Range;

use rune::{Color, El, Key, KeyEvent, Span, TextEdit};
use rune_kit::syntax::{Highlighter, SyntaxTheme};
use rune_kit::{Kit, TextAreaMetrics, TextRole};

use crate::ui::theme::{FastHasher, is_dark};

/// Paint-only live Markdown decorations computed over a plain composer `TextEdit::text` buffer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ComposerDecorations {
    /// Pre-flattened, sorted, non-overlapping styled byte ranges (`bold`, `italic`, `mono`,
    /// `size`, `color`, `bg`, `underline`) layered onto `TextArea::decorations`.
    pub spans: Vec<Span>,
    /// Byte ranges `(start, end, color)` for `~~strikethrough~~` inner text, applied via
    /// `apply_composer_textarea_decorations` (`El::strikes` / `decoration_strikes`).
    pub strikes: Vec<(usize, usize, Option<Color>)>,
}

/// Construct a plain syntax-preserving Markdown `TextEdit` with the caret at the end.
pub fn new_edit(markdown: &str) -> TextEdit {
    let mut ed = TextEdit::new(markdown);
    let end = ed.text.len();
    ed.anchor = end;
    ed.focus = end;
    ed
}

/// Return the composer's Markdown verbatim with zero lossy round-trip transformations.
pub fn to_markdown(edit: &TextEdit) -> String {
    edit.text.clone()
}

/// Paste plain text extracted from HTML-only clipboard offers when no plain text is present.
/// Returns `true` if handled, or `false` to let Rune paste `plain` natively.
pub fn try_paste_html_fallback(edit: &mut TextEdit, plain: &str, html: Option<&str>) -> bool {
    if plain.is_empty()
        && let Some(html) = html.filter(|h| !h.is_empty())
    {
        edit.paste_html(html, "");
        return true;
    }
    false
}

/// Whether byte offset `pos` falls inside an opening fence line, code body, or closing fence line
/// of a fenced code block (including fences nested inside blockquotes or indented under lists).
pub fn is_in_code_fence(text: &str, pos: usize) -> bool {
    fence_position_at(text, pos) != FencePosition::Outside
}

/// Horizontal inset applied to the inner editable `text_input` inside `TextArea`'s scroll viewport
/// so rounded `Span::bg` pills never clip on column 0, soft-wrapped line starts, or the right edge.
const INNER_INPUT_INSET_X: f32 = 2.0;

/// Attach `strikes` (`El::strikes` / `decoration_strikes`) and a small symmetric horizontal inset
/// onto the inner editable `text_input` element built by `rune_kit::TextArea::build`.
pub fn apply_composer_textarea_decorations(
    mut el: El,
    strikes: Vec<(usize, usize, Option<Color>)>,
) -> El {
    decorate_inner_input(&mut el, &strikes);
    el
}

fn decorate_inner_input(el: &mut El, strikes: &[(usize, usize, Option<Color>)]) -> bool {
    if el.cold.get().is_some_and(|c| c.input.is_some()) {
        let taken = std::mem::replace(el, rune::el());
        let mut next = taken.px(INNER_INPUT_INSET_X);
        if !strikes.is_empty() {
            next = next.strikes(strikes.iter().copied());
        }
        *el = next;
        return true;
    }
    for child in &mut el.children {
        if decorate_inner_input(child, strikes) {
            return true;
        }
    }
    false
}

/// Compute Discord-style live Markdown decorations (`Span`s + strikethrough ranges) over a plain
/// composer `TextEdit`, cached in a small thread-local LRU so idle redraws (caret blink, hover,
/// timeline streaming) skip re-parsing and re-highlighting.
pub fn composer_decorations(edit: &TextEdit, k: &Kit) -> ComposerDecorations {
    let caret = (edit.anchor == edit.focus).then_some(edit.focus);
    composer_decorations_for_text(&edit.text, caret, k)
}

/// Compute decorations for raw Markdown `text` with optional collapsed `caret` position.
pub fn composer_decorations_for_text(
    text: &str,
    caret: Option<usize>,
    k: &Kit,
) -> ComposerDecorations {
    if text.is_empty() {
        return ComposerDecorations::default();
    }

    // Only depend on caret when the caret sits right in the middle of an empty `~~~~` line
    // (inserted by `⇧⌘X` on a blank line), so normal caret navigation never misses the cache.
    let suppressed_tilde_line =
        caret.and_then(|pos| empty_strike_line_start_at_caret(text, pos));

    type SyntaxThemeSlot = Option<(u64, SyntaxTheme)>;
    type DecoCache = Vec<(u64, Option<usize>, String, ComposerDecorations)>;
    thread_local! {
        static THEMES: RefCell<(SyntaxThemeSlot, SyntaxThemeSlot)> =
            const { RefCell::new((None, None)) };
        static CACHE: RefCell<DecoCache> = const { RefCell::new(Vec::new()) };
    }

    let dark = is_dark(k);
    let area_style = k
        .metrics
        .text_area
        .unwrap_or_else(|| TextAreaMetrics::kit(k))
        .style;
    let base_size = area_style.size;
    let bold_weight = (area_style.weight + 250.0).clamp(600.0, 900.0);

    let color_key = |c: Color| [c.r.to_bits(), c.g.to_bits(), c.b.to_bits(), c.a.to_bits()];
    let link_color = k.roles.link.unwrap_or(k.c.text_accent);
    let added_color = k.role_color(TextRole::Added);
    let removed_color = k.role_color(TextRole::Removed);

    let mut th = FastHasher::new();
    k.dark.hash(&mut th);
    dark.hash(&mut th);
    k.is_increased_contrast().hash(&mut th);
    base_size.to_bits().hash(&mut th);
    bold_weight.to_bits().hash(&mut th);
    for col in [
        k.c.bg_base,
        k.c.bg_deep,
        k.c.layer_01,
        k.c.layer_02,
        k.c.layer_03,
        k.c.layer_04,
        k.c.text_strong,
        k.c.text_base,
        k.c.text_muted,
        k.c.text_faint,
        k.c.text_contrast,
        k.c.text_accent,
        link_color,
        k.c.success.fg,
        k.c.warning.fg,
        k.c.danger.fg,
        added_color,
        removed_color,
    ] {
        color_key(col).hash(&mut th);
    }
    let theme_key = th.finish();

    let mut kh = FastHasher::new();
    theme_key.hash(&mut kh);
    suppressed_tilde_line.hash(&mut kh);
    text.hash(&mut kh);
    let cache_key = kh.finish();

    if let Some(hit) = CACHE.with(|c| {
        let mut entries = c.borrow_mut();
        if let Some(pos) = entries.iter().position(|(ck, sup, cached_text, _)| {
            *ck == cache_key && *sup == suppressed_tilde_line && cached_text == text
        }) {
            let entry = entries.remove(pos);
            let decos = entry.3.clone();
            entries.push(entry);
            Some(decos)
        } else {
            None
        }
    }) {
        return hit;
    }

    let palette = StylePalette::from_kit(k, dark, base_size, bold_weight, link_color);
    let mut out = THEMES.with(|themes| {
        let mut slot = themes.borrow_mut();
        let entry = if dark { &mut slot.0 } else { &mut slot.1 };
        if entry.as_ref().is_none_or(|(tk, _)| *tk != theme_key) {
            *entry = Some((theme_key, SyntaxTheme::from_kit(k)));
        }
        let syntax_theme = &entry.as_ref().unwrap().1;
        compute_markdown_decorations(text, suppressed_tilde_line, &palette, syntax_theme)
    });
    // Pre-flatten overlapping spans once per edit so Rune's `spans_compatible` fast path can reuse
    // them without re-flattening on idle redraws.
    out.spans = flatten_spans(&out.spans);

    CACHE.with(|c| {
        let mut entries = c.borrow_mut();
        if entries.len() >= 4 {
            entries.remove(0);
        }
        entries.push((cache_key, suppressed_tilde_line, text.to_owned(), out.clone()));
    });

    out
}

#[derive(Clone, Copy)]
struct StylePalette {
    delim: Color,
    meta_fg: Color,
    code_fg: Color,
    code_bg: Color,
    code_bg_pad: f32,
    strong_fg: Color,
    quote_fg: Color,
    link_fg: Color,
    link_underline: Color,
    check_fg: Color,
    base_size: f32,
    bold_weight: f32,
}

impl StylePalette {
    fn from_kit(
        k: &Kit,
        dark: bool,
        base_size: f32,
        bold_weight: f32,
        link_fg: Color,
    ) -> Self {
        let c = &k.c;
        Self {
            // Readable muted gray delimiters (Discord-like contrast, clearly softer than prose).
            delim: c.text_faint.alpha(if dark { 0.92 } else { 0.84 }),
            // Editable URL destinations and fence language tags read slightly clearer than punctuation.
            meta_fg: c.text_muted.alpha(0.84),
            code_fg: c.text_strong,
            // Distinct rounded pill surface behind inline `` `code` ``.
            code_bg: if dark {
                c.layer_03.mix(c.layer_04, 0.35)
            } else {
                c.layer_02
            },
            code_bg_pad: 1.5,
            strong_fg: c.text_strong,
            quote_fg: c.text_muted,
            link_fg,
            link_underline: link_fg.alpha(0.55),
            check_fg: c.text_accent,
            base_size,
            bold_weight,
        }
    }

    fn heading_size(&self, level: u8) -> f32 {
        let scale = match level {
            1 => 1.45,
            2 => 1.28,
            3 => 1.14,
            4 => 1.05,
            _ => 1.0,
        };
        (self.base_size * scale).round().max(self.base_size)
    }
}

/// Flatten potentially overlapping `Span`s into sorted, disjoint elementary intervals where later
/// spans win per attribute (matching Rune's `flatten_spans` semantics).
fn flatten_spans(spans: &[Span]) -> Vec<Span> {
    if spans.is_empty() {
        return Vec::new();
    }
    if spans.len() == 1 {
        return if spans[0].start < spans[0].end {
            vec![spans[0].clone()]
        } else {
            Vec::new()
        };
    }
    if spans
        .windows(2)
        .all(|w| w[0].start < w[0].end && w[0].end <= w[1].start)
        && spans.last().is_some_and(|s| s.start < s.end)
    {
        return spans.to_vec();
    }

    let mut bounds: Vec<u32> = Vec::with_capacity(spans.len() * 2);
    let mut order: Vec<usize> = Vec::with_capacity(spans.len());
    for (i, s) in spans.iter().enumerate() {
        if s.start < s.end {
            bounds.push(s.start);
            bounds.push(s.end);
            order.push(i);
        }
    }
    if order.is_empty() {
        return Vec::new();
    }
    bounds.sort_unstable();
    bounds.dedup();
    order.sort_unstable_by_key(|&i| (spans[i].start, i));

    let mut active: Vec<usize> = Vec::new();
    let mut next = 0usize;
    let mut out: Vec<Span> = Vec::with_capacity(bounds.len());
    for win in bounds.windows(2) {
        let (a, b) = (win[0], win[1]);
        active.retain(|&i| spans[i].end > a);
        while next < order.len() && spans[order[next]].start <= a {
            let i = order[next];
            let at = active.partition_point(|&j| j < i);
            active.insert(at, i);
            next += 1;
        }
        let mut merged: Option<Span> = None;
        for &i in &active {
            let s = &spans[i];
            let m = merged.get_or_insert_with(|| Span::new(a as usize, b as usize));
            if s.weight.is_some() {
                m.weight = s.weight;
            }
            m.mono |= s.mono;
            if s.size.is_some() {
                m.size = s.size;
            }
            if s.color.is_some() {
                m.color = s.color;
            }
            if s.bg.is_some() {
                m.bg = s.bg;
                m.bg_pad = s.bg_pad;
            }
            if s.underline.is_some() {
                m.underline = s.underline;
            }
            m.italic |= s.italic;
        }
        if let Some(m) = merged {
            if let Some(last) = out.last_mut()
                && last.end == m.start
                && last.weight == m.weight
                && last.mono == m.mono
                && last.size == m.size
                && last.color == m.color
                && last.bg == m.bg
                && last.bg_pad.to_bits() == m.bg_pad.to_bits()
                && last.underline == m.underline
                && last.italic == m.italic
            {
                last.end = m.end;
            } else {
                out.push(m);
            }
        }
    }
    out
}

#[derive(Clone, Copy)]
struct LineSlice {
    start: usize,
    end: usize,
}

fn line_slices(text: &str) -> Vec<LineSlice> {
    let bytes = text.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            let end = if i > start && bytes[i - 1] == b'\r' {
                i - 1
            } else {
                i
            };
            lines.push(LineSlice { start, end });
            start = i + 1;
        }
        i += 1;
    }
    let end = if bytes.len() > start && bytes[bytes.len() - 1] == b'\r' {
        bytes.len() - 1
    } else {
        bytes.len()
    };
    lines.push(LineSlice { start, end });
    lines
}

/// Returns `Some(line_start)` when `pos` sits right in the middle (`~~|~~`) of an empty `~~~~`
/// line (as inserted by `⇧⌘X` on a blank line), so it isn't misread as an unclosed tilde fence.
fn empty_strike_line_start_at_caret(text: &str, pos: usize) -> Option<usize> {
    let pos = pos.min(text.len());
    if !text.is_char_boundary(pos) {
        return None;
    }
    let line_start = text[..pos].rfind('\n').map_or(0, |nl| nl + 1);
    let mut line_end = text[pos..]
        .find('\n')
        .map_or(text.len(), |rel| pos + rel);
    if line_end > line_start && text.as_bytes()[line_end - 1] == b'\r' {
        line_end -= 1;
    }
    let line = &text[line_start..line_end];
    let spaces = line.bytes().take_while(|&b| b == b' ').count();
    if spaces <= 3 && &line[spaces..] == "~~~~" && pos == line_start + spaces + 2 {
        Some(line_start)
    } else {
        None
    }
}

/// Strip leading blockquote prefixes (`> ` / `>`) from `text[line_start..line_end]`.
/// Returns `(quote_depth, content_start, marker_ranges)`.
fn parse_quote_prefix(
    text: &str,
    line_start: usize,
    line_end: usize,
) -> (usize, usize, Vec<Range<usize>>) {
    let mut cursor = line_start;
    let mut depth = 0usize;
    let mut markers = Vec::new();
    loop {
        let rest = &text[cursor..line_end];
        let spaces = rest.bytes().take_while(|&b| b == b' ').count();
        if spaces <= 3 && rest.as_bytes().get(spaces) == Some(&b'>') {
            let marker_end = if rest.as_bytes().get(spaces + 1) == Some(&b' ') {
                cursor + spaces + 2
            } else {
                cursor + spaces + 1
            };
            markers.push(cursor..marker_end);
            cursor = marker_end;
            depth += 1;
        } else {
            break;
        }
    }
    (depth, cursor, markers)
}

struct OpenFence {
    ch: u8,
    len: usize,
    quote_depth: usize,
    lang: Option<String>,
    body_lines: Vec<Range<usize>>,
}

fn emit_fenced_code_body(
    text: &str,
    fence: &OpenFence,
    p: &StylePalette,
    syntax_theme: &SyntaxTheme,
    out: &mut ComposerDecorations,
) {
    if fence.body_lines.is_empty() {
        return;
    }
    if fence.quote_depth == 0 {
        let body_start = fence.body_lines.first().unwrap().start;
        let body_end = fence.body_lines.last().unwrap().end;
        if body_start >= body_end {
            return;
        }
        out.spans
            .push(Span::new(body_start, body_end).mono().color(p.code_fg));
        if let Some(code) = text.get(body_start..body_end) {
            let lang = fence
                .lang
                .as_deref()
                .or_else(|| infer_code_language(code));
            let hl = Highlighter::builtin().highlight(lang, code);
            out.spans.extend(syntax_theme.spans(&hl, body_start));
        }
        return;
    }

    // Quoted fenced code block (`> ```rust ...`): join body lines without quote prefixes,
    // highlight once, then project highlight byte ranges back onto each source line.
    let mut joined = String::new();
    let mut line_map: Vec<(usize, usize, usize)> = Vec::with_capacity(fence.body_lines.len());
    for (idx, r) in fence.body_lines.iter().enumerate() {
        if idx > 0 {
            joined.push('\n');
        }
        let joined_start = joined.len();
        if let Some(seg) = text.get(r.clone()) {
            joined.push_str(seg);
        }
        let joined_end = joined.len();
        if r.start < r.end {
            out.spans
                .push(Span::new(r.start, r.end).mono().color(p.code_fg));
        }
        line_map.push((joined_start, joined_end, r.start));
    }
    if joined.is_empty() {
        return;
    }
    let lang = fence
        .lang
        .as_deref()
        .or_else(|| infer_code_language(&joined));
    let hl = Highlighter::builtin().highlight(lang, &joined);
    let hl_spans = syntax_theme.spans(&hl, 0);
    for sp in hl_spans {
        let s = sp.start as usize;
        let e = sp.end as usize;
        for &(js, je, src_start) in &line_map {
            let a = s.max(js);
            let b = e.min(je);
            if a < b {
                let mut mapped = sp.clone();
                mapped.start = (src_start + (a - js)) as u32;
                mapped.end = (src_start + (b - js)) as u32;
                out.spans.push(mapped);
            }
        }
    }
}

fn compute_markdown_decorations(
    text: &str,
    suppressed_tilde_line: Option<usize>,
    p: &StylePalette,
    syntax_theme: &SyntaxTheme,
) -> ComposerDecorations {
    let mut out = ComposerDecorations::default();
    let lines = line_slices(text);
    let mut open_fence: Option<OpenFence> = None;
    let mut in_list_context = false;
    // Track contiguous plain-paragraph range so multi-line bold/italic/strike/code/links style
    // cleanly across single `\n` breaks (matching CommonMark).
    let mut para_range: Option<Range<usize>> = None;

    let flush_para = |para_range: &mut Option<Range<usize>>, out: &mut ComposerDecorations| {
        if let Some(r) = para_range.take()
            && r.start < r.end
        {
            style_inline_commonmark(text, r.start, r.end, p, out);
        }
    };

    for line_slice in &lines {
        let line_start = line_slice.start;
        let line_end = line_slice.end;
        let (quote_depth, content_start, quote_markers) =
            parse_quote_prefix(text, line_start, line_end);
        let after_quote = &text[content_start..line_end];

        if let Some(ref mut fence) = open_fence {
            if fence.quote_depth > 0 && quote_depth < fence.quote_depth {
                // Quote ended before a closing fence; close fence and fall through to parse line.
                emit_fenced_code_body(text, fence, p, syntax_theme, &mut out);
                open_fence = None;
            } else {
                for m in &quote_markers {
                    out.spans.push(Span::new(m.start, m.end).color(p.delim));
                }
                if is_fence_close(after_quote, fence.ch, fence.len, in_list_context) {
                    emit_fenced_code_body(text, fence, p, syntax_theme, &mut out);
                    if content_start < line_end {
                        out.spans
                            .push(Span::new(content_start, line_end).mono().color(p.delim));
                    }
                    open_fence = None;
                    continue;
                }
                fence.body_lines.push(content_start..line_end);
                continue;
            }
        }

        // Opening code fence (suppressed when caret is mid-`~~|~~` on an empty line).
        let suppressed_here = suppressed_tilde_line == Some(line_start);
        if !suppressed_here
            && let Some(open) = parse_fence_open(after_quote, in_list_context)
        {
            flush_para(&mut para_range, &mut out);
            for m in &quote_markers {
                out.spans.push(Span::new(m.start, m.end).color(p.delim));
            }
            let fence_end = content_start + open.indent + open.fence_len;
            if content_start < fence_end {
                out.spans
                    .push(Span::new(content_start, fence_end).mono().color(p.delim));
            }
            if fence_end < line_end {
                out.spans
                    .push(Span::new(fence_end, line_end).mono().color(p.meta_fg));
            }
            open_fence = Some(OpenFence {
                ch: open.ch,
                len: open.fence_len,
                quote_depth,
                lang: open.lang.map(str::to_owned),
                body_lines: Vec::new(),
            });
            continue;
        }

        if after_quote.is_empty() {
            flush_para(&mut para_range, &mut out);
            for m in &quote_markers {
                out.spans.push(Span::new(m.start, m.end).color(p.delim));
            }
            in_list_context = false;
            continue;
        }

        if suppressed_here && quote_depth == 0 {
            flush_para(&mut para_range, &mut out);
            out.spans
                .push(Span::new(content_start, line_end).color(p.delim));
            in_list_context = false;
            continue;
        }

        // Thematic break (`---`, `***`, `___`, up to 3 leading spaces).
        let leading_spaces = after_quote.bytes().take_while(|&b| b == b' ').count();
        if leading_spaces <= 3 && is_thematic_break(&after_quote[leading_spaces..]) {
            flush_para(&mut para_range, &mut out);
            for m in &quote_markers {
                out.spans.push(Span::new(m.start, m.end).color(p.delim));
            }
            out.spans
                .push(Span::new(content_start, line_end).color(p.delim));
            in_list_context = false;
            continue;
        }

        // ATX headings (`# ` .. `###### `, up to 3 leading spaces).
        if leading_spaces <= 3 {
            let after_indent = &after_quote[leading_spaces..];
            let hash_count = after_indent.bytes().take_while(|&b| b == b'#').count();
            if (1..=6).contains(&hash_count)
                && after_indent.as_bytes().get(hash_count) == Some(&b' ')
            {
                flush_para(&mut para_range, &mut out);
                for m in &quote_markers {
                    out.spans.push(Span::new(m.start, m.end).color(p.delim));
                }
                let heading_size = p.heading_size(hash_count as u8);
                let marker_end = content_start + leading_spaces + hash_count + 1;
                out.spans.push(
                    Span::new(content_start, line_end)
                        .weight(p.bold_weight)
                        .size(heading_size)
                        .color(p.strong_fg),
                );
                out.spans
                    .push(Span::new(content_start, marker_end).color(p.delim));
                if marker_end < line_end {
                    style_inline_commonmark(text, marker_end, line_end, p, &mut out);
                }
                in_list_context = false;
                continue;
            }
        }

        // List items (space or tab indented; unordered `-`/`*`/`+` or ordered `1.`/`1)`; optional
        // GFM task checkbox `[ ]`/`[x]`/`[X]` on both unordered and ordered items).
        let leading_ws = after_quote
            .bytes()
            .take_while(|&b| b == b' ' || b == b'\t')
            .count();
        let after_ws = &after_quote[leading_ws..];
        if let Some(marker_len) = match_list_marker_len(after_ws) {
            flush_para(&mut para_range, &mut out);
            for m in &quote_markers {
                out.spans.push(Span::new(m.start, m.end).color(p.delim));
            }
            if quote_depth > 0 {
                out.spans
                    .push(Span::new(content_start, line_end).color(p.quote_fg));
            }
            let marker_start = content_start + leading_ws;
            let marker_end = marker_start + marker_len;
            out.spans
                .push(Span::new(marker_start, marker_end).color(p.delim));
            let mut body_start = marker_end;
            if let Some(check_bytes) = text.as_bytes().get(body_start..body_start + 4)
                && check_bytes[0] == b'['
                && matches!(check_bytes[1], b' ' | b'x' | b'X')
                && check_bytes[2] == b']'
                && check_bytes[3] == b' '
            {
                out.spans.push(
                    Span::new(body_start, body_start + 3)
                        .mono()
                        .color(p.delim),
                );
                if matches!(check_bytes[1], b'x' | b'X') {
                    out.spans.push(
                        Span::new(body_start + 1, body_start + 2)
                            .mono()
                            .weight(p.bold_weight)
                            .color(p.check_fg),
                    );
                }
                body_start += 4;
            }
            if body_start < line_end {
                style_inline_commonmark(text, body_start, line_end, p, &mut out);
            }
            in_list_context = true;
            continue;
        }

        if quote_depth > 0 {
            flush_para(&mut para_range, &mut out);
            for m in &quote_markers {
                out.spans.push(Span::new(m.start, m.end).color(p.delim));
            }
            out.spans
                .push(Span::new(content_start, line_end).color(p.quote_fg));
            style_inline_commonmark(text, content_start, line_end, p, &mut out);
            in_list_context = false;
            continue;
        }

        // Plain paragraph line: coalesce consecutive plain lines so multi-line emphasis/code/links
        // style across single line breaks.
        if in_list_context && leading_ws == 0 {
            in_list_context = false;
        }
        match para_range {
            Some(ref mut r) => r.end = line_end,
            None => para_range = Some(line_start..line_end),
        }
    }

    flush_para(&mut para_range, &mut out);
    if let Some(ref fence) = open_fence {
        emit_fenced_code_body(text, fence, p, syntax_theme, &mut out);
    }

    out
}

fn is_thematic_break(trimmed_start: &str) -> bool {
    let trimmed = trimmed_start.trim_end();
    if trimmed.len() < 3 {
        return false;
    }
    let Some(&ch) = trimmed.as_bytes().first() else {
        return false;
    };
    if !matches!(ch, b'-' | b'*' | b'_') {
        return false;
    }
    let mut count = 0usize;
    for b in trimmed.bytes() {
        if b == ch {
            count += 1;
        } else if b != b' ' && b != b'\t' {
            return false;
        }
    }
    count >= 3
}

fn match_list_marker_len(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.len() >= 2 && matches!(bytes[0], b'-' | b'*' | b'+') && bytes[1] == b' ' {
        return Some(2);
    }
    let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    if (1..=9).contains(&digits)
        && bytes.get(digits).is_some_and(|&b| b == b'.' || b == b')')
        && bytes.get(digits + 1) == Some(&b' ')
    {
        return Some(digits + 2);
    }
    None
}

fn is_escapable_md_punct(b: u8) -> bool {
    matches!(
        b,
        b'\\'
            | b'`'
            | b'*'
            | b'_'
            | b'~'
            | b'['
            | b']'
            | b'('
            | b')'
            | b'#'
            | b'>'
            | b'-'
            | b'+'
            | b'!'
            | b'.'
            | b'|'
            | b'<'
            | b'"'
            | b'\''
    )
}

fn is_commonmark_punct(ch: char) -> bool {
    ch.is_ascii_punctuation()
        || matches!(
            ch,
            '\u{2010}'..='\u{2027}'
                | '\u{2030}'..='\u{205E}'
                | '\u{3001}'..='\u{301F}'
                | '\u{FF01}'..='\u{FF0F}'
                | '\u{FF1A}'..='\u{FF20}'
                | '\u{FF3B}'..='\u{FF40}'
                | '\u{FF5B}'..='\u{FF65}'
        )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InlineKind {
    Bold,
    Italic,
    Strike,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct InlineMatch {
    kind: InlineKind,
    open: Range<usize>,
    inner: Range<usize>,
    close: Range<usize>,
}

#[derive(Clone, Debug)]
struct CodeSpanMatch {
    open: Range<usize>,
    inner: Range<usize>,
    close: Range<usize>,
}

#[derive(Clone, Debug)]
struct LinkMatch {
    bang: Option<usize>,
    open_bracket: usize,
    close_bracket: usize,
    dest: Range<usize>,
    close_paren: usize,
}

#[derive(Default)]
struct InlineParseResult {
    code_spans: Vec<CodeSpanMatch>,
    links: Vec<LinkMatch>,
    bare_urls: Vec<Range<usize>>,
    formats: Vec<InlineMatch>,
}

struct DelimRun {
    ch: u8,
    start: usize,
    len: usize,
    orig_len: usize,
    can_open: bool,
    can_close: bool,
}

/// Skip inline styling on giant single-paragraph pastes (> 64 KiB) to preserve 60fps typing.
const MAX_INLINE_PARAGRAPH_BYTES: usize = 64 * 1024;

/// Single-pass `O(N)` CommonMark §6.1–§6.5 + GFM strikethrough inline parser.
fn parse_inline_commonmark(slice: &str, base: usize) -> InlineParseResult {
    let mut res = InlineParseResult::default();
    if slice.is_empty() || slice.len() > MAX_INLINE_PARAGRAPH_BYTES {
        return res;
    }
    let bytes = slice.as_bytes();

    // Pre-index backtick runs once (`O(N)`) so unmatched backticks never cause quadratic scans.
    let mut backtick_queues: HashMap<usize, VecDeque<usize>> = HashMap::new();
    if bytes.contains(&b'`') {
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'\\' && bytes.get(i + 1).is_some_and(|&b| is_escapable_md_punct(b)) {
                i += 2;
                continue;
            }
            if bytes[i] == b'`' {
                let start = i;
                while i < bytes.len() && bytes[i] == b'`' {
                    i += 1;
                }
                backtick_queues
                    .entry(i - start)
                    .or_default()
                    .push_back(start);
            } else {
                i += 1;
            }
        }
    }

    struct BracketEntry {
        bang: Option<usize>,
        pos: usize,
        delim_idx: usize,
        active: bool,
    }

    let mut delims: Vec<DelimRun> = Vec::new();
    let mut brackets: Vec<BracketEntry> = Vec::new();
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];

        // 1. Backslash escape of ASCII Markdown punctuation (always valid UTF-8 boundary).
        if b == b'\\' && bytes.get(i + 1).is_some_and(|&next| is_escapable_md_punct(next)) {
            i += 2;
            continue;
        }

        // 2. Inline code span (`O(1)` amortized lookup in `backtick_queues`).
        if b == b'`' {
            let open_start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            let run_len = i - open_start;
            let open_end = i;
            let mut matched_close: Option<usize> = None;
            if let Some(q) = backtick_queues.get_mut(&run_len) {
                while q.front().is_some_and(|&pos| pos < open_end) {
                    q.pop_front();
                }
                if let Some(&close_pos) = q.front()
                    && close_pos > open_end
                {
                    q.pop_front();
                    matched_close = Some(close_pos);
                }
            }
            if let Some(close_start) = matched_close {
                let close_end = close_start + run_len;
                res.code_spans.push(CodeSpanMatch {
                    open: (base + open_start)..(base + open_end),
                    inner: (base + open_end)..(base + close_start),
                    close: (base + close_start)..(base + close_end),
                });
                i = close_end;
            }
            continue;
        }

        // 3. Image / link bracket opener (`![` or `[`).
        if b == b'!' && bytes.get(i + 1) == Some(&b'[') {
            brackets.push(BracketEntry {
                bang: Some(i),
                pos: i + 1,
                delim_idx: delims.len(),
                active: true,
            });
            i += 2;
            continue;
        }
        if b == b'[' {
            brackets.push(BracketEntry {
                bang: None,
                pos: i,
                delim_idx: delims.len(),
                active: true,
            });
            i += 1;
            continue;
        }

        // 4. Link / image bracket closer (`](dest "optional title")`).
        if b == b']' {
            if let Some(opener) = brackets.pop()
                && opener.active
                && bytes.get(i + 1) == Some(&b'(')
                && i > opener.pos + 1
                && let Some((dest_range, close_paren)) =
                    parse_link_dest_and_title(slice, i + 2)
            {
                // Process emphasis strictly inside the link label, then remove inner delimiters
                // from the outer stack so emphasis never crosses `[` / `]` boundaries.
                process_emphasis_range(&mut delims, opener.delim_idx, &mut res.formats, base);
                delims.truncate(opener.delim_idx);
                // CommonMark §6.5: links cannot contain other links.
                if opener.bang.is_none() {
                    for prev in &mut brackets {
                        if prev.bang.is_none() {
                            prev.active = false;
                        }
                    }
                }
                res.links.push(LinkMatch {
                    bang: opener.bang.map(|p| base + p),
                    open_bracket: base + opener.pos,
                    close_bracket: base + i,
                    dest: (base + dest_range.start)..(base + dest_range.end),
                    close_paren: base + close_paren,
                });
                i = close_paren;
                continue;
            }
            i += 1;
            continue;
        }

        // 5. Emphasis & strikethrough delimiter runs (`*`, `_`, `~`).
        if matches!(b, b'*' | b'_' | b'~') {
            let run_start = i;
            while i < bytes.len() && bytes[i] == b {
                i += 1;
            }
            let run_end = i;
            let len = run_end - run_start;
            // GFM strikethrough only matches `~~` (not single `~` and not `~~~+`).
            if b == b'~' && len != 2 {
                continue;
            }
            let prev_char = slice[..run_start].chars().next_back();
            let next_char = slice[run_end..].chars().next();
            let prev_ws = prev_char.is_none_or(char::is_whitespace);
            let next_ws = next_char.is_none_or(char::is_whitespace);
            let prev_punct = prev_char.is_some_and(is_commonmark_punct);
            let next_punct = next_char.is_some_and(is_commonmark_punct);
            let left_flanking = !next_ws && (!next_punct || prev_ws || prev_punct);
            let right_flanking = !prev_ws && (!prev_punct || next_ws || next_punct);
            let (can_open, can_close) = match b {
                b'*' | b'~' => (left_flanking, right_flanking),
                b'_' => (
                    left_flanking && (!right_flanking || prev_punct),
                    right_flanking && (!left_flanking || next_punct),
                ),
                _ => (false, false),
            };
            if can_open || can_close {
                delims.push(DelimRun {
                    ch: b,
                    start: run_start,
                    len,
                    orig_len: len,
                    can_open,
                    can_close,
                });
            }
            continue;
        }

        // 6. Bare HTTP(S) autolink (`https://...` or `http://...`).
        if b == b'h'
            && is_valid_url_boundary(slice, i)
            && let Some(url_end) = match_bare_url_end(slice, i)
        {
            res.bare_urls.push((base + i)..(base + url_end));
            i = url_end;
            continue;
        }

        if let Some(ch) = slice[i..].chars().next() {
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    process_emphasis_range(&mut delims, 0, &mut res.formats, base);
    res
}

/// CommonMark Appendix A `process_emphasis` with `openers_bottom` table (`O(N)` worst-case).
fn process_emphasis_range(
    delims: &mut [DelimRun],
    stack_bottom: usize,
    out: &mut Vec<InlineMatch>,
    base: usize,
) {
    if delims.len() <= stack_bottom + 1 {
        return;
    }
    // 3 delimiter chars (`*`, `_`, `~`) × 3 length-mod-3 classes × 2 `can_open` flags = 18 slots.
    let mut openers_bottom = [stack_bottom; 18];
    let slot_for = |ch: u8, orig_len: usize, can_open: bool| -> usize {
        let ch_idx = match ch {
            b'*' => 0,
            b'_' => 1,
            _ => 2,
        };
        (ch_idx * 3 + (orig_len % 3)) * 2 + usize::from(can_open)
    };

    let mut closer_idx = stack_bottom;
    while closer_idx < delims.len() {
        if !delims[closer_idx].can_close || delims[closer_idx].len == 0 {
            closer_idx += 1;
            continue;
        }

        let closer_ch = delims[closer_idx].ch;
        let closer_orig = delims[closer_idx].orig_len;
        let closer_can_open = delims[closer_idx].can_open;
        let slot = slot_for(closer_ch, closer_orig, closer_can_open);
        let bottom = openers_bottom[slot];

        let mut found_opener: Option<usize> = None;
        let mut scan = closer_idx;
        while scan > bottom {
            scan -= 1;
            let op = &delims[scan];
            if op.len == 0 || !op.can_open || op.ch != closer_ch {
                continue;
            }
            if closer_ch == b'~' {
                if op.len == 2 && delims[closer_idx].len == 2 {
                    found_opener = Some(scan);
                    break;
                }
                continue;
            }
            // CommonMark §6.2 Rule of 3 for interior flanking runs.
            if (op.can_close || closer_can_open)
                && !closer_orig.is_multiple_of(3)
                && (op.orig_len + closer_orig).is_multiple_of(3)
            {
                continue;
            }
            found_opener = Some(scan);
            break;
        }

        if let Some(opener_idx) = found_opener {
            let use_delims = if closer_ch == b'~'
                || (delims[opener_idx].len >= 2 && delims[closer_idx].len >= 2)
            {
                2
            } else {
                1
            };
            let open_end = delims[opener_idx].start + delims[opener_idx].len;
            let open_start = open_end - use_delims;
            let close_start = delims[closer_idx].start;
            let close_end = close_start + use_delims;

            delims[opener_idx].len -= use_delims;
            delims[closer_idx].start += use_delims;
            delims[closer_idx].len -= use_delims;

            // Drop any unmatched delimiters strictly between opener and closer.
            for mid in &mut delims[(opener_idx + 1)..closer_idx] {
                mid.len = 0;
            }

            let kind = match (closer_ch, use_delims) {
                (b'~', _) => InlineKind::Strike,
                (_, 2) => InlineKind::Bold,
                _ => InlineKind::Italic,
            };
            if open_end < close_start {
                out.push(InlineMatch {
                    kind,
                    open: (base + open_start)..(base + open_end),
                    inner: (base + open_end)..(base + close_start),
                    close: (base + close_start)..(base + close_end),
                });
            }

            if delims[closer_idx].len == 0 {
                closer_idx += 1;
            }
        } else {
            openers_bottom[slot] = closer_idx;
            if !closer_can_open {
                delims[closer_idx].len = 0;
            }
            closer_idx += 1;
        }
    }
}

/// Parse the `(dest "optional title")` portion of a Markdown link starting right after `](`.
/// Returns `(dest_and_title_range, close_paren_exclusive)` relative to `src`.
fn parse_link_dest_and_title(src: &str, url_start: usize) -> Option<(Range<usize>, usize)> {
    let bytes = src.as_bytes();
    let mut k = url_start;
    while k < bytes.len() && matches!(bytes[k], b' ' | b'\t') {
        k += 1;
    }
    if k >= bytes.len() {
        return None;
    }
    let dest_start = k;
    if bytes[k] == b'<' {
        // Angle-bracketed destination `<https://...>`.
        k += 1;
        while k < bytes.len() {
            if bytes[k] == b'\\' && bytes.get(k + 1).is_some_and(|&b| is_escapable_md_punct(b)) {
                k += 2;
                continue;
            }
            if matches!(bytes[k], b'\n' | b'\r' | b'<') {
                return None;
            }
            if bytes[k] == b'>' {
                k += 1;
                break;
            }
            k += 1;
        }
        if k <= dest_start + 2 || bytes.get(k - 1) != Some(&b'>') {
            return None;
        }
    } else {
        let mut paren_depth = 0usize;
        while k < bytes.len() {
            let b = bytes[k];
            if b == b'\\' && bytes.get(k + 1).is_some_and(|&nb| is_escapable_md_punct(nb)) {
                k += 2;
                continue;
            }
            if b.is_ascii_whitespace() || b.is_ascii_control() {
                break;
            }
            if b == b'(' {
                paren_depth += 1;
            } else if b == b')' {
                if paren_depth == 0 {
                    break;
                }
                paren_depth -= 1;
            }
            k += 1;
        }
        if k == dest_start {
            return None;
        }
    }

    // Optional whitespace + optional CommonMark link title (`"..."`, `'...'`, or `(...)`).
    let mut ws = k;
    while ws < bytes.len() && matches!(bytes[ws], b' ' | b'\t' | b'\n' | b'\r') {
        ws += 1;
    }
    if ws > k && ws < bytes.len() && matches!(bytes[ws], b'"' | b'\'' | b'(') {
        let close_quote = if bytes[ws] == b'(' { b')' } else { bytes[ws] };
        let mut t = ws + 1;
        while t < bytes.len() {
            if bytes[t] == b'\\' && bytes.get(t + 1).is_some_and(|&nb| is_escapable_md_punct(nb)) {
                t += 2;
                continue;
            }
            if bytes[t] == close_quote {
                t += 1;
                break;
            }
            t += 1;
        }
        if t <= ws + 1 || bytes.get(t - 1) != Some(&close_quote) {
            return None;
        }
        k = t;
        while k < bytes.len() && matches!(bytes[k], b' ' | b'\t' | b'\n' | b'\r') {
            k += 1;
        }
    } else {
        k = ws;
    }

    if bytes.get(k) == Some(&b')') {
        Some((dest_start..k, k + 1))
    } else {
        None
    }
}

fn style_inline_commonmark(
    text: &str,
    start: usize,
    end: usize,
    p: &StylePalette,
    out: &mut ComposerDecorations,
) {
    if start >= end {
        return;
    }
    let slice = &text[start..end];
    let mut parsed = parse_inline_commonmark(slice, start);

    // 1. Link labels (`[label](dest)`): accent + underline (before inner emphasis so bold inside
    //    links inherits link color).
    for link in &parsed.links {
        let label_start = link.open_bracket + 1;
        if label_start < link.close_bracket {
            out.spans.push(
                Span::new(label_start, link.close_bracket)
                    .color(p.link_fg)
                    .underline(p.link_underline),
            );
        }
    }

    // 2. Emphasis & strikethrough inner spans sorted outermost-first so nested styles compose.
    parsed
        .formats
        .sort_by_key(|a| std::cmp::Reverse(a.inner.end - a.inner.start));
    for fmt in &parsed.formats {
        match fmt.kind {
            InlineKind::Bold => {
                let in_link = parsed.links.iter().any(|l| {
                    l.open_bracket < fmt.inner.start && fmt.inner.end <= l.close_bracket
                });
                let mut sp = Span::new(fmt.inner.start, fmt.inner.end).weight(p.bold_weight);
                if !in_link {
                    sp = sp.color(p.strong_fg);
                }
                out.spans.push(sp);
            }
            InlineKind::Italic => {
                out.spans
                    .push(Span::new(fmt.inner.start, fmt.inner.end).italic());
            }
            InlineKind::Strike => {
                out.strikes.push((fmt.inner.start, fmt.inner.end, None));
            }
        }
    }

    // 3. Inline code spans (mono + rounded pill covering opening/inner/closing backticks).
    for code in &parsed.code_spans {
        out.spans.push(
            Span::new(code.open.start, code.open.end)
                .mono()
                .color(p.delim)
                .bg(p.code_bg, p.code_bg_pad),
        );
        if code.inner.start < code.inner.end {
            out.spans.push(
                Span::new(code.inner.start, code.inner.end)
                    .mono()
                    .color(p.code_fg)
                    .bg(p.code_bg, p.code_bg_pad),
            );
        }
        out.spans.push(
            Span::new(code.close.start, code.close.end)
                .mono()
                .color(p.delim)
                .bg(p.code_bg, p.code_bg_pad),
        );
    }

    // 4. Dimmed syntax delimiters (emitted after inner styles so delimiters always dim cleanly).
    for fmt in &parsed.formats {
        out.spans
            .push(Span::new(fmt.open.start, fmt.open.end).color(p.delim));
        out.spans
            .push(Span::new(fmt.close.start, fmt.close.end).color(p.delim));
    }
    for link in &parsed.links {
        let open_start = link.bang.unwrap_or(link.open_bracket);
        out.spans
            .push(Span::new(open_start, link.open_bracket + 1).color(p.delim));
        out.spans
            .push(Span::new(link.close_bracket, link.close_bracket + 2).color(p.delim));
        if link.dest.start < link.dest.end {
            out.spans
                .push(Span::new(link.dest.start, link.dest.end).color(p.meta_fg));
        }
        out.spans
            .push(Span::new(link.close_paren - 1, link.close_paren).color(p.delim));
    }

    // 5. Bare HTTP(S) autolinks (skip any that fell inside a `[label](url)` label).
    for url in &parsed.bare_urls {
        let inside_link = parsed
            .links
            .iter()
            .any(|l| l.open_bracket <= url.start && url.end <= l.close_paren);
        if !inside_link {
            out.spans.push(
                Span::new(url.start, url.end)
                    .color(p.link_fg)
                    .underline(p.link_underline),
            );
        }
    }
}

fn is_valid_url_boundary(src: &str, start: usize) -> bool {
    if start == 0 {
        return true;
    }
    let Some(prev) = src[..start].chars().next_back() else {
        return true;
    };
    prev.is_whitespace() || matches!(prev, '(' | '<' | '[' | '"' | '\'')
}

/// Linear-time bare HTTP(S) URL matcher (pre-counts parens/brackets once so trimming is `O(len)`).
fn match_bare_url_end(src: &str, start: usize) -> Option<usize> {
    let rest = &src[start..];
    let scheme_len = if rest.starts_with("https://") {
        8
    } else if rest.starts_with("http://") {
        7
    } else {
        return None;
    };
    let mut end = start + scheme_len;
    let mut open_parens = 0usize;
    let mut close_parens = 0usize;
    let mut open_brackets = 0usize;
    let mut close_brackets = 0usize;
    for ch in src[end..].chars() {
        if ch.is_whitespace() || matches!(ch, '<' | '>' | '"' | '\'' | '`') {
            break;
        }
        match ch {
            '(' => open_parens += 1,
            ')' => close_parens += 1,
            '[' => open_brackets += 1,
            ']' => close_brackets += 1,
            _ => {}
        }
        end += ch.len_utf8();
    }
    while end > start + scheme_len {
        let Some(last) = src[start..end].chars().next_back() else {
            break;
        };
        let trim = match last {
            '.' | ',' | ';' | ':' | '!' | '?' => true,
            ')' if close_parens > open_parens => {
                close_parens -= 1;
                true
            }
            ']' if close_brackets > open_brackets => {
                close_brackets -= 1;
                true
            }
            _ => false,
        };
        if trim {
            end -= last.len_utf8();
        } else {
            break;
        }
    }
    (end > start + scheme_len).then_some(end)
}

struct FenceOpen<'a> {
    indent: usize,
    ch: u8,
    fence_len: usize,
    lang: Option<&'a str>,
}

fn parse_fence_open(line: &str, allow_list_indent: bool) -> Option<FenceOpen<'_>> {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let indent = line.len() - trimmed.len();
    if !allow_list_indent && (indent > 3 || line[..indent].contains('\t')) {
        return None;
    }
    let fc = *trimmed.as_bytes().first()?;
    if !matches!(fc, b'`' | b'~') {
        return None;
    }
    let fence_len = trimmed.bytes().take_while(|&b| b == fc).count();
    if fence_len < 3 {
        return None;
    }
    let info = &trimmed[fence_len..];
    // Reject lines containing the fence character in the info string (CommonMark §4.5 for `` ` ``
    // and avoids treating inline `~~~foo~~~` as a code fence).
    if info.contains(fc as char) {
        return None;
    }
    let lang = info
        .split_whitespace()
        .next()
        .filter(|token| !token.is_empty());
    Some(FenceOpen {
        indent,
        ch: fc,
        fence_len,
        lang,
    })
}

fn is_fence_close(line: &str, fc: u8, open_len: usize, allow_list_indent: bool) -> bool {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let indent = line.len() - trimmed.len();
    if !allow_list_indent && (indent > 3 || line[..indent].contains('\t')) {
        return false;
    }
    let close_len = trimmed.bytes().take_while(|&b| b == fc).count();
    close_len >= open_len && trimmed[close_len..].trim().is_empty()
}

fn infer_code_language(code: &str) -> Option<&'static str> {
    let trimmed = code.trim();
    if trimmed.is_empty() {
        return None;
    }
    if (trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']'))
    {
        return Some("json");
    }
    if trimmed.contains("fn ") || trimmed.contains("impl ") || trimmed.contains("let mut ") {
        return Some("rust");
    }
    if trimmed.contains("function ")
        || trimmed.contains("const ")
        || trimmed.contains("interface ")
        || trimmed.contains("export ")
    {
        return Some("typescript");
    }
    if trimmed.contains("var ") {
        return Some("javascript");
    }
    if trimmed.contains("def ") || trimmed.contains("elif ") || trimmed.starts_with("import ") {
        return Some("python");
    }
    if trimmed.starts_with("#!/")
        || trimmed.starts_with("$ ")
        || trimmed.contains("cargo ")
        || trimmed.contains("git ")
    {
        return Some("bash");
    }
    if trimmed.len() >= 7 && trimmed.as_bytes()[..7].eq_ignore_ascii_case(b"SELECT ") {
        return Some("sql");
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FencePosition {
    Outside,
    OpeningFence { fence_chars_end: usize },
    Body,
    ClosingFence,
}

fn fence_position_at(text: &str, pos: usize) -> FencePosition {
    let pos = pos.min(text.len());
    let mut open_fence: Option<(u8, usize, usize)> = None;
    let mut in_list_context = false;
    for line_slice in line_slices(text) {
        let on_line = pos >= line_slice.start && pos <= line_slice.end;
        let (quote_depth, content_start, _) =
            parse_quote_prefix(text, line_slice.start, line_slice.end);
        let after_quote = &text[content_start..line_slice.end];

        if let Some((fc, flen, fqdepth)) = open_fence {
            if fqdepth > 0 && quote_depth < fqdepth {
                open_fence = None;
            } else if is_fence_close(after_quote, fc, flen, in_list_context) {
                open_fence = None;
                if on_line {
                    return FencePosition::ClosingFence;
                }
                continue;
            } else {
                if on_line {
                    return FencePosition::Body;
                }
                continue;
            }
        }

        if let Some(open) = parse_fence_open(after_quote, in_list_context) {
            open_fence = Some((open.ch, open.fence_len, quote_depth));
            if on_line {
                return FencePosition::OpeningFence {
                    fence_chars_end: content_start + open.indent + open.fence_len,
                };
            }
            continue;
        }

        if on_line {
            return FencePosition::Outside;
        }

        if after_quote.is_empty() {
            in_list_context = false;
        } else {
            let leading_ws = after_quote
                .bytes()
                .take_while(|&b| b == b' ' || b == b'\t')
                .count();
            if match_list_marker_len(&after_quote[leading_ws..]).is_some() {
                in_list_context = true;
            } else if leading_ws == 0 || quote_depth > 0 {
                in_list_context = false;
            }
        }
    }
    FencePosition::Outside
}

fn max_backtick_run(s: &str) -> usize {
    let mut max_run = 0usize;
    let mut cur = 0usize;
    for b in s.bytes() {
        if b == b'`' {
            cur += 1;
            max_run = max_run.max(cur);
        } else {
            cur = 0;
        }
    }
    max_run
}

fn count_left_bytes(bytes: &[u8], pos: usize, needle: u8) -> usize {
    let mut n = 0usize;
    while pos > n && bytes[pos - 1 - n] == needle {
        n += 1;
    }
    n
}

fn count_right_bytes(bytes: &[u8], pos: usize, needle: u8) -> usize {
    let mut n = 0usize;
    while pos + n < bytes.len() && bytes[pos + n] == needle {
        n += 1;
    }
    n
}

/// Paragraph range enclosing `(a, b)` (expanded to surrounding blank-line boundaries so both
/// single-line and multi-line selections validate against real CommonMark matches).
fn enclosing_paragraph_range(text: &str, a: usize, b: usize) -> Range<usize> {
    let a = a.min(text.len());
    let b = b.min(text.len());
    let mut start = text[..a].rfind('\n').map_or(0, |nl| nl + 1);
    while start > 0 {
        let prev_end = start - 1;
        let prev_start = text[..prev_end].rfind('\n').map_or(0, |nl| nl + 1);
        if text[prev_start..prev_end].trim().is_empty() {
            break;
        }
        start = prev_start;
    }
    let mut end = text[b..].find('\n').map_or(text.len(), |rel| b + rel);
    while end < text.len() {
        let next_start = end + 1;
        let next_end = text[next_start..]
            .find('\n')
            .map_or(text.len(), |rel| next_start + rel);
        if text[next_start..next_end].trim().is_empty() {
            break;
        }
        end = next_end;
    }
    start..end
}

fn inline_kind_for_delim(delim: &str) -> InlineKind {
    match delim {
        "**" => InlineKind::Bold,
        "~~" => InlineKind::Strike,
        _ => InlineKind::Italic,
    }
}

/// Find a real matched `InlineMatch` of `target_kind` whose delimiters wrap selection `(a, b)`
/// (either directly around `a..b`, including star-stack nesting like `***hello***`, or with the
/// delimiters included at the outer edges of `a..b`).
fn find_matching_inline_wrap(
    text: &str,
    a: usize,
    b: usize,
    delim: &str,
    parsed: &InlineParseResult,
) -> Option<InlineMatch> {
    let target = inline_kind_for_delim(delim);
    let delim_ch = delim.as_bytes()[0];
    for fmt in &parsed.formats {
        if fmt.kind != target {
            continue;
        }
        if text.as_bytes().get(fmt.open.clone()) != Some(delim.as_bytes())
            || text.as_bytes().get(fmt.close.clone()) != Some(delim.as_bytes())
        {
            continue;
        }
        // 1. Exact inner selection (`**hello**` with `hello` selected).
        if fmt.inner.start == a && fmt.inner.end == b {
            return Some(fmt.clone());
        }
        // 2. Exact outer selection (`**hello**` selected including delimiters).
        if fmt.open.start == a && fmt.close.end == b {
            return Some(fmt.clone());
        }
        // 3. Nested star run (`***hello***` where `Italic` wraps `**hello**` and `hello` is
        //    selected): bytes between `fmt.inner.start..a` and `b..fmt.inner.end` are symmetric `*`.
        if delim_ch == b'*'
            && fmt.inner.start < a
            && b < fmt.inner.end
            && (a - fmt.inner.start) == (fmt.inner.end - b)
            && text.as_bytes()[fmt.inner.start..a]
                .iter()
                .all(|&ch| ch == b'*')
            && text.as_bytes()[b..fmt.inner.end]
                .iter()
                .all(|&ch| ch == b'*')
        {
            return Some(fmt.clone());
        }
        // 4. Emphasis wrapped around an inline code span (`**`check`**` with `check` selected).
        if parsed.code_spans.iter().any(|cs| {
            cs.inner.start == a
                && cs.inner.end == b
                && fmt.inner.start == cs.open.start
                && fmt.inner.end == cs.close.end
        }) {
            return Some(fmt.clone());
        }
    }
    None
}

/// Remove `open` and `close` ranges of a matched `InlineMatch` and re-select the original inner
/// bytes (`sel_start..sel_end` mapped past the removed delimiters).
fn unwrap_inline_match(
    edit: &mut TextEdit,
    m: &InlineMatch,
    sel_start: usize,
    sel_end: usize,
) {
    let open_len = m.open.end - m.open.start;
    let new_sel_start = if sel_start >= m.open.end {
        sel_start - open_len
    } else {
        m.open.start
    };
    let new_sel_end = if sel_end >= m.close.end {
        m.close.start - open_len
    } else if sel_end >= m.open.end {
        sel_end - open_len
    } else {
        new_sel_start
    };
    edit.undo_group(|e| {
        // Delete closing delimiter first so opening byte offsets stay valid.
        e.set_selection(m.close.start, m.close.end);
        e.insert("");
        e.set_selection(m.open.start, m.open.end);
        e.insert("");
        e.set_selection(new_sel_start, new_sel_end);
    });
}

/// Whether caret `pos` sits directly between an empty unmatched pair `delim|delim` (never
/// splitting an existing matched delimiter like `*|*word**` or matching across unrelated spans).
fn is_caret_in_empty_delim_pair(
    text: &str,
    pos: usize,
    delim: &str,
    parsed: &InlineParseResult,
) -> bool {
    let d = delim.len();
    let bytes = text.as_bytes();
    if pos < d || pos + d > bytes.len() {
        return false;
    }
    if &bytes[pos - d..pos] != delim.as_bytes() || &bytes[pos..pos + d] != delim.as_bytes() {
        return false;
    }
    // Never delete if `pos` splits or touches an already-matched delimiter on either side.
    if parsed.formats.iter().any(|f| {
        (pos > f.open.start && pos < f.open.end)
            || (pos > f.close.start && pos < f.close.end)
            || pos == f.close.end
            || pos == f.open.start
    }) {
        return false;
    }
    if parsed.code_spans.iter().any(|c| {
        (pos > c.open.start && pos < c.open.end)
            || (pos > c.close.start && pos < c.close.end)
            || pos == c.close.end
            || pos == c.open.start
    }) {
        return false;
    }
    let ch = delim.as_bytes()[0];
    count_left_bytes(bytes, pos, ch) == d && count_right_bytes(bytes, pos, ch) == d
}

/// Toggle wrapping/unwrapping raw Markdown `delim` (`**`, `*`, `~~`) around the selection or caret.
fn toggle_inline_wrap(edit: &mut TextEdit, delim: &str) {
    let d = delim.len();
    let (a, b) = edit.range();
    let para = enclosing_paragraph_range(&edit.text, a, b);
    let parsed = parse_inline_commonmark(&edit.text[para.clone()], para.start);

    if a == b {
        // 1. Directly between an empty pair `delim|delim` -> remove the pair.
        if is_caret_in_empty_delim_pair(&edit.text, a, delim, &parsed) {
            edit.undo_group(|e| {
                e.set_selection(a - d, a + d);
                e.insert("");
                e.set_caret(a - d);
            });
            return;
        }
        // 2. Directly before the closing delimiter of an existing matched span of the same kind ->
        //    step the caret cleanly past the closing delimiter.
        let target = inline_kind_for_delim(delim);
        if let Some(m) = parsed.formats.iter().find(|f| {
            f.kind == target
                && f.close.start == a
                && edit.text.as_bytes().get(f.close.clone()) == Some(delim.as_bytes())
        }) {
            edit.set_caret(m.close.end);
            return;
        }
        // 3. Insert an empty pair and place the caret in the middle (`delim|delim`).
        let pair = format!("{delim}{delim}");
        edit.undo_group(|e| {
            e.insert(&pair);
            e.set_caret(a + d);
        });
        return;
    }

    // Non-empty selection:
    // 1. Unwrap ONLY if `(a, b)` matches an actual paired span of this kind.
    if let Some(m) = find_matching_inline_wrap(&edit.text, a, b, delim, &parsed) {
        unwrap_inline_match(edit, &m, a, b);
        return;
    }

    // 2. If `(a, b)` is the inner text of an inline code span (`` `check` `` with `check`
    //    selected), wrap outside the backticks so Markdown renders `` **`check`** `` / `` *`check`* ``
    //    instead of literal asterisks inside code!
    if let Some(cs) = parsed
        .code_spans
        .iter()
        .find(|cs| cs.inner.start == a && cs.inner.end == b)
    {
        let outer_start = cs.open.start;
        let outer_end = cs.close.end;
        let inner_lead = a - outer_start;
        let inner_len = b - a;
        let wrapped = format!("{delim}{}{delim}", &edit.text[outer_start..outer_end]);
        edit.undo_group(|e| {
            e.set_selection(outer_start, outer_end);
            e.insert(&wrapped);
            e.set_selection(
                outer_start + d + inner_lead,
                outer_start + d + inner_lead + inner_len,
            );
        });
        return;
    }

    // 3. Wrap the selection, keeping leading/trailing whitespace outside emphasis delimiters so
    //    CommonMark recognizes the wrapped span immediately.
    wrap_selection_trimmed(edit, delim);
}

/// Toggle inline code backticks around the selection or caret using matched CommonMark code spans
/// (so neighboring spans like `` `foo` or `bar` `` are never corrupted).
fn toggle_code_wrap(edit: &mut TextEdit) {
    let (a, b) = edit.range();
    let para = enclosing_paragraph_range(&edit.text, a, b);
    let parsed = parse_inline_commonmark(&edit.text[para.clone()], para.start);

    if a == b {
        // 1. Empty pair `` `|` `` -> delete.
        if is_caret_in_empty_delim_pair(&edit.text, a, "`", &parsed) {
            edit.undo_group(|e| {
                e.set_selection(a - 1, a + 1);
                e.insert("");
                e.set_caret(a - 1);
            });
            return;
        }
        // 2. Directly before closing backticks of an active code span -> step outside.
        if let Some(cs) = parsed.code_spans.iter().find(|cs| cs.close.start == a) {
            edit.set_caret(cs.close.end);
            return;
        }
        // 3. Insert `` `` `` and place caret between them.
        edit.undo_group(|e| {
            e.insert("``");
            e.set_caret(a + 1);
        });
        return;
    }

    let bytes = edit.text.as_bytes();
    let selected = &edit.text[a..b];
    // 1. Check whether `(a, b)` matches an existing CommonMark code span on the paragraph
    //    (exact inner, exact outer, or CommonMark space-padded inner when `selected` starts/ends
    //    with a backtick).
    for cs in &parsed.code_spans {
        let exact_inner = cs.inner.start == a && cs.inner.end == b;
        let exact_outer = cs.open.start == a && cs.close.end == b;
        let padded_inner = (selected.starts_with('`') || selected.ends_with('`'))
            && cs.inner.start + 1 == a
            && b + 1 == cs.inner.end
            && bytes.get(cs.inner.start) == Some(&b' ')
            && bytes.get(b) == Some(&b' ');
        if exact_inner || exact_outer || padded_inner {
            let decoded = if exact_outer {
                let raw_inner = &edit.text[cs.inner.clone()];
                if raw_inner.len() >= 2
                    && raw_inner.starts_with(' ')
                    && raw_inner.ends_with(' ')
                    && !raw_inner.bytes().all(|ch| ch == b' ')
                {
                    raw_inner[1..raw_inner.len() - 1].to_owned()
                } else {
                    raw_inner.to_owned()
                }
            } else {
                selected.to_owned()
            };
            let new_start = cs.open.start;
            let new_end = new_start + decoded.len();
            edit.undo_group(|e| {
                e.set_selection(cs.open.start, cs.close.end);
                e.insert(&decoded);
                e.set_selection(new_start, new_end);
            });
            return;
        }
    }

    // 2. Wrap with enough backticks to escape any backticks inside the selection.
    wrap_selection_as_code(edit);
}

fn wrap_selection_as_code(edit: &mut TextEdit) {
    let (a, b) = edit.range();
    let selected = edit.text[a..b].to_owned();
    let ticks = max_backtick_run(&selected) + 1;
    let fence = "`".repeat(ticks);
    let pad = selected.starts_with('`') || selected.ends_with('`');
    let (wrapped, inner_start, inner_end) = if pad {
        (
            format!("{fence} {selected} {fence}"),
            a + ticks + 1,
            a + ticks + 1 + selected.len(),
        )
    } else {
        (
            format!("{fence}{selected}{fence}"),
            a + ticks,
            a + ticks + selected.len(),
        )
    };
    edit.undo_group(|e| {
        e.set_selection(a, b);
        e.insert(&wrapped);
        e.set_selection(inner_start, inner_end);
    });
}

fn wrap_selection_trimmed(edit: &mut TextEdit, delim: &str) {
    let (a, b) = edit.range();
    let d = delim.len();
    let selected = &edit.text[a..b];
    let trimmed_start = selected.trim_start_matches(char::is_whitespace);
    let lead_len = selected.len() - trimmed_start.len();
    let core = trimmed_start.trim_end_matches(char::is_whitespace);
    let trail_len = trimmed_start.len() - core.len();
    let (wrap_a, wrap_b) = if !core.is_empty() {
        (a + lead_len, b - trail_len)
    } else {
        (a, b)
    };
    let wrapped = format!("{delim}{}{delim}", &edit.text[wrap_a..wrap_b]);
    let inner_start = wrap_a + d;
    let inner_end = wrap_b + d;
    edit.undo_group(|e| {
        e.set_selection(wrap_a, wrap_b);
        e.insert(&wrapped);
        e.set_selection(inner_start, inner_end);
    });
}

/// Indent or outdent the lines covered by the current selection or caret inside a fenced code
/// block body (using `\t` on indent, removing 1 leading `\t` or up to 2 spaces on outdent) or on
/// Markdown list lines (using 2 spaces). Returns `true` if handled.
fn handle_markdown_tab(edit: &mut TextEdit, outdent: bool) -> bool {
    let (a, b) = edit.range();
    let pos_a = fence_position_at(&edit.text, a);
    let pos_b = fence_position_at(&edit.text, b);

    // 1. Inside a fenced code block body: Tab inserts `\t` (or indents selected lines); Shift+Tab
    //    outdents covered lines.
    if pos_a == FencePosition::Body && pos_b == FencePosition::Body {
        if !outdent && a == b {
            edit.insert("\t");
            return true;
        }
        return indent_covered_lines(edit, "\t", outdent);
    }

    // 2. Markdown list lines (`- `, `* `, `+ `, `1. `, `1) `): Tab / Shift+Tab indents or outdents
    //    by 2 spaces so focus does not escape the composer while organizing lists.
    if pos_a == FencePosition::Outside && pos_b == FencePosition::Outside {
        let lines = covered_line_starts(&edit.text, a, b);
        let all_lists = !lines.is_empty()
            && lines.iter().all(|&(ls, le)| {
                let (_, cs, _) = parse_quote_prefix(&edit.text, ls, le);
                let after_q = &edit.text[cs..le];
                let ws = after_q
                    .bytes()
                    .take_while(|&ch| ch == b' ' || ch == b'\t')
                    .count();
                match_list_marker_len(&after_q[ws..]).is_some()
            });
        if all_lists {
            return indent_covered_lines(edit, "  ", outdent);
        }
    }

    false
}

fn covered_line_starts(text: &str, a: usize, b: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for ls in line_slices(text) {
        if ls.end < a {
            continue;
        }
        if ls.start > b && (a != b || ls.start > a) {
            break;
        }
        // When selection ends right at the start of a new line (`b == ls.start && b > a`),
        // don't also indent that untouched trailing line.
        if b > a && b == ls.start {
            break;
        }
        out.push((ls.start, ls.end));
    }
    out
}

fn indent_covered_lines(edit: &mut TextEdit, unit: &str, outdent: bool) -> bool {
    let orig_anchor = edit.anchor;
    let orig_focus = edit.focus;
    let (a, b) = edit.range();
    let lines = covered_line_starts(&edit.text, a, b);
    if lines.is_empty() {
        return false;
    }

    let mut shifts: Vec<(usize, isize)> = Vec::with_capacity(lines.len());
    let mut new_text = String::with_capacity(edit.text.len() + lines.len() * unit.len());
    let mut prev = 0usize;
    let mut changed = false;

    for &(ls, le) in &lines {
        new_text.push_str(&edit.text[prev..ls]);
        if outdent {
            let line = &edit.text[ls..le];
            let remove = if line.starts_with('\t') {
                1
            } else {
                line.bytes().take(2).take_while(|&c| c == b' ').count()
            };
            if remove > 0 {
                changed = true;
                shifts.push((ls, -(remove as isize)));
            }
            new_text.push_str(&edit.text[ls + remove..le]);
        } else {
            changed = true;
            shifts.push((ls, unit.len() as isize));
            new_text.push_str(unit);
            new_text.push_str(&edit.text[ls..le]);
        }
        prev = le;
    }
    new_text.push_str(&edit.text[prev..]);

    if !changed {
        // Outdenting an already-flush list/code line still consumes Shift+Tab so focus doesn't jump.
        return true;
    }

    let map_pos = |pos: usize| -> usize {
        let mut delta = 0isize;
        for &(ls, d) in &shifts {
            if d > 0 {
                if pos >= ls {
                    delta += d;
                }
            } else {
                let removed = (-d) as usize;
                if pos >= ls + removed {
                    delta += d;
                } else if pos > ls {
                    delta -= (pos - ls) as isize;
                }
            }
        }
        (pos as isize + delta).max(0) as usize
    };
    let new_anchor = map_pos(orig_anchor).min(new_text.len());
    let new_focus = map_pos(orig_focus).min(new_text.len());
    let doc_end = edit.text.len();

    edit.undo_group(|e| {
        e.set_selection(0, doc_end);
        e.insert(&new_text);
        e.set_selection(new_anchor, new_focus);
    });
    true
}

/// Handle Markdown formatting shortcuts (`⌘B`, `⌘I`, `⇧⌘X`, `⌘E`), `Tab`/`Shift+Tab` inside
/// fenced code blocks and lists, selection-surround delimiter typing (`` ` ``, `*`, `~`), and
/// plain `Enter` inside fenced code blocks BEFORE Rune's native `TextEdit::key` runs.
pub fn handle_markdown_key(edit: &mut TextEdit, ev: &KeyEvent) -> bool {
    // Never mutate the buffer while an IME composition preedit is active.
    if edit.is_composing() {
        return false;
    }

    let ctrl_blocked = cfg!(target_os = "macos") && ev.mods.ctrl;
    let (a, b) = edit.range();
    let pos_a = fence_position_at(&edit.text, a);
    let pos_b = fence_position_at(&edit.text, b);
    let outside_fence = pos_a == FencePosition::Outside && pos_b == FencePosition::Outside;

    // Formatting shortcuts (`⌘B`, `⌘I`, `⇧⌘X`, `⌘E`) only apply outside fenced code blocks.
    if outside_fence && !ctrl_blocked {
        // `⌘B` wraps/unwraps `**bold**` on a non-empty selection (empty selection keeps `⌘B`
        // toggling the sidebar).
        if ev.is_command('b') && !ev.mods.shift && !ev.mods.alt && a != b {
            toggle_inline_wrap(edit, "**");
            return true;
        }
        // `⌘I` wraps/unwraps `*italic*` around selection or caret.
        if ev.is_command('i') && !ev.mods.shift && !ev.mods.alt {
            toggle_inline_wrap(edit, "*");
            return true;
        }
        // `⇧⌘X` wraps/unwraps `~~strikethrough~~` around selection or caret.
        if ev.is_command('x') && ev.mods.shift && !ev.mods.alt {
            toggle_inline_wrap(edit, "~~");
            return true;
        }
        // `⌘E` wraps/unwraps inline `` `code` `` around selection or caret.
        if ev.is_command('e') && !ev.mods.shift && !ev.mods.alt {
            toggle_code_wrap(edit);
            return true;
        }
    }

    // `Tab` / `Shift+Tab` indents/outdents fenced code bodies and Markdown list lines so focus
    // never jumps out of the composer while editing code or lists.
    if ev.key == Key::Tab
        && !ev.mods.cmd
        && !ev.mods.ctrl
        && !ev.mods.alt
        && handle_markdown_tab(edit, ev.mods.shift)
    {
        return true;
    }

    // Surround a non-empty selection on typing `` ` ``, `*`, or `~` outside fenced code blocks.
    // Keeps the inner text selected so pressing `*` twice wraps `**bold**` naturally.
    if !ev.mods.cmd
        && !ev.mods.ctrl
        && !ev.mods.alt
        && a != b
        && outside_fence
        && let Key::Text(ref typed) = ev.key
    {
        match typed.as_str() {
            "`" => {
                // On a multi-line selection already wrapped in backticks, toggle off rather than
                // escalating into a broken triple-backtick inline span (` ```a\nb``` `).
                let para = enclosing_paragraph_range(&edit.text, a, b);
                let parsed = parse_inline_commonmark(&edit.text[para.clone()], para.start);
                if edit.text[a..b].contains('\n')
                    && parsed
                        .code_spans
                        .iter()
                        .any(|cs| cs.inner.start == a && cs.inner.end == b)
                {
                    toggle_code_wrap(edit);
                } else {
                    wrap_selection_as_code(edit);
                }
                return true;
            }
            "*" => {
                wrap_selection_trimmed(edit, "*");
                return true;
            }
            "~" => {
                // If already wrapped in `~~...~~`, absorb a habitual second `~` instead of
                // producing broken `~~~~word~~~~`.
                let para = enclosing_paragraph_range(&edit.text, a, b);
                let parsed = parse_inline_commonmark(&edit.text[para.clone()], para.start);
                if find_matching_inline_wrap(&edit.text, a, b, "~~", &parsed).is_none() {
                    wrap_selection_trimmed(edit, "~~");
                }
                return true;
            }
            _ => {}
        }
    }

    // Plain `Enter` inside an opening fence line or fenced code block body (collapsed caret OR
    // selection) inserts a newline instead of submitting an unfinished code block. Once on the
    // closing fence line (or outside a fence), plain `Enter` falls through to submit. (`⌘↩` is
    // handled in `on_key_preview` and always submits/queues.)
    if ev.key == Key::Enter
        && !ev.mods.cmd
        && !ev.mods.ctrl
        && !ev.mods.alt
        && !ev.mods.shift
    {
        let start_in_fence = match pos_a {
            FencePosition::Body => true,
            FencePosition::OpeningFence { fence_chars_end } => a >= fence_chars_end,
            FencePosition::Outside | FencePosition::ClosingFence => false,
        };
        let end_in_fence = match pos_b {
            FencePosition::Body => true,
            FencePosition::OpeningFence { fence_chars_end } => b >= fence_chars_end,
            FencePosition::Outside | FencePosition::ClosingFence => false,
        };
        if start_in_fence && end_in_fence {
            edit.insert("\n");
            return true;
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::Mods;

    fn cmd(ch: char, shift: bool) -> KeyEvent {
        KeyEvent {
            key: Key::Command(ch),
            mods: Mods {
                cmd: true,
                shift,
                ..Default::default()
            },
        }
    }

    fn text_key(s: &str) -> KeyEvent {
        KeyEvent {
            key: Key::Text(s.to_owned()),
            mods: Mods::default(),
        }
    }

    fn enter_key(shift: bool) -> KeyEvent {
        KeyEvent {
            key: Key::Enter,
            mods: Mods {
                shift,
                ..Default::default()
            },
        }
    }

    fn tab_key(shift: bool) -> KeyEvent {
        KeyEvent {
            key: Key::Tab,
            mods: Mods {
                shift,
                ..Default::default()
            },
        }
    }

    fn has_span(
        decos: &ComposerDecorations,
        text: &str,
        needle: &str,
        pred: impl Fn(&Span) -> bool,
    ) -> bool {
        let start = text.find(needle).expect("needle not in text") as u32;
        let end = start + needle.len() as u32;
        decos
            .spans
            .iter()
            .any(|s| s.start <= start && end <= s.end && pred(s))
    }

    #[test]
    fn plain_buffer_preserves_raw_markdown_verbatim() {
        let doc = "# Plan\n- First `item`\n- **Bold** and *italic* and ~~old~~\n> Quote [docs](https://t3.codes)\n```rust\nlet x = 1;\n```";
        let ed = new_edit(doc);
        assert!(ed.is_plain(), "composer must stay plain TextEdit");
        assert_eq!(ed.text, doc);
        assert_eq!(to_markdown(&ed), doc);
        assert_eq!(ed.anchor, doc.len());
        assert_eq!(ed.focus, doc.len());
    }

    #[test]
    fn discord_style_decorations_cover_inline_code_fences_strikes_and_delimiters() {
        let dark = Kit::neutral(true);
        let text = "`code`\n\n```\n\nvar a = 1;\n```\n\n~~a~~ this is nice";
        let decos = composer_decorations_for_text(text, None, &dark);

        // Pre-flattened spans must be strictly sorted and disjoint.
        assert!(
            decos
                .spans
                .windows(2)
                .all(|w| w[0].start < w[0].end && w[0].end <= w[1].start),
            "decorations must be pre-flattened and sorted"
        );

        // Inline code: rounded pill bg + mono across backticks & inner text; dimmed backticks.
        let tick_span = decos.spans.iter().find(|s| s.start == 0 && s.end == 1).unwrap();
        let code_span = decos.spans.iter().find(|s| s.start == 1 && s.end == 5).unwrap();
        let close_tick = decos.spans.iter().find(|s| s.start == 5 && s.end == 6).unwrap();
        assert!(tick_span.mono && tick_span.bg.is_some());
        assert!(code_span.mono && code_span.bg.is_some());
        assert_eq!(tick_span.bg, code_span.bg);
        assert_eq!(close_tick.bg, code_span.bg);
        assert_eq!(tick_span.bg_pad, close_tick.bg_pad);
        assert_ne!(tick_span.color, code_span.color);

        // Fenced code block: visible dimmed opening/closing fences + monospace syntax body.
        let fence_open_start = text.find("```").unwrap() as u32;
        assert!(
            decos
                .spans
                .iter()
                .any(|s| s.start == fence_open_start && s.end == fence_open_start + 3 && s.mono)
        );
        let var_start = text.find("var").unwrap() as u32;
        assert!(
            decos
                .spans
                .iter()
                .any(|s| s.start <= var_start && var_start + 3 <= s.end && s.mono)
        );
        let fence_close_start = text.rfind("```").unwrap() as u32;
        assert!(
            decos
                .spans
                .iter()
                .any(|s| s.start == fence_close_start && s.end == fence_close_start + 3 && s.mono)
        );

        // Strikethrough: strike covers ONLY `a`, NOT the `~~` delimiters.
        let strike_a_start = text.find("~~a~~").unwrap() + 2;
        assert_eq!(decos.strikes, vec![(strike_a_start, strike_a_start + 1, None)]);
        assert!(
            decos
                .spans
                .iter()
                .any(|s| s.start == (strike_a_start - 2) as u32
                    && s.end == strike_a_start as u32
                    && s.color.is_some())
        );
        assert!(
            decos
                .spans
                .iter()
                .any(|s| s.start == (strike_a_start + 1) as u32
                    && s.end == (strike_a_start + 3) as u32
                    && s.color.is_some())
        );
    }

    #[test]
    fn commonmark_edge_cases_cjk_nesting_multiline_links_fences_and_escapes() {
        let dark = Kit::neutral(true);
        let text = concat!(
            "# Heading **bold**\n",
            "> Quoted *italic* and _under_\n",
            "- [x] Check `foo` and [docs](https://t3.codes \"Title\") and ![img](a.png)\n",
            "1. [ ] Ordered ***both*** and ___underboth___\n",
            "*outer **bold*** and ***first** rest*\n",
            "中文**加粗**世界 这是~~删除~~的 これは*強調*です\n",
            "\\\\**escaped_slash_bold** and \\*literal\\*\n",
            "**multi\nline bold** and ~~multi\nline strike~~\n",
            "---\n",
            "snake_case_name and foo__bar__baz and ~50ms and ~~~foo~~ and #123 and [WIP] bar](https://a.b)\n",
        );
        let decos = composer_decorations_for_text(text, None, &dark);

        for s in &decos.spans {
            assert!(s.start < s.end && (s.end as usize) <= text.len());
            assert!(text.is_char_boundary(s.start as usize));
            assert!(text.is_char_boundary(s.end as usize));
        }
        for &(a, b, _) in &decos.strikes {
            assert!(a < b && b <= text.len());
            assert!(text.is_char_boundary(a) && text.is_char_boundary(b));
        }

        // Heading, quotes, links with titles, images, nested stars, CJK, escaped backslash, multiline.
        assert!(has_span(&decos, text, "Heading", |s| s.size.is_some() && s.weight.is_some()));
        assert!(has_span(&decos, text, "docs", |s| s.underline.is_some() && s.color.is_some()));
        assert!(has_span(&decos, text, "img", |s| s.underline.is_some() && s.color.is_some()));
        assert!(has_span(&decos, text, "both", |s| s.weight.is_some() && s.italic));
        assert!(has_span(&decos, text, "underboth", |s| s.weight.is_some() && s.italic));
        assert!(has_span(&decos, text, "outer ", |s| s.italic && s.weight.is_none()));
        assert!(has_span(&decos, text, "first", |s| s.italic && s.weight.is_some()));
        assert!(has_span(&decos, text, " rest", |s| s.italic && s.weight.is_none()));
        assert!(has_span(&decos, text, "加粗", |s| s.weight.is_some()));
        assert!(has_span(&decos, text, "強調", |s| s.italic));
        let cjk_strike_start = text.find("删除").unwrap();
        assert!(
            decos
                .strikes
                .contains(&(cjk_strike_start, cjk_strike_start + "删除".len(), None))
        );
        assert!(has_span(&decos, text, "escaped_slash_bold", |s| s.weight.is_some()));
        assert!(has_span(&decos, text, "multi\nline bold", |s| s.weight.is_some()));
        let ml_strike = text.find("multi\nline strike").unwrap();
        assert!(
            decos
                .strikes
                .contains(&(ml_strike, ml_strike + "multi\nline strike".len(), None))
        );

        // Intraword underscores, `~50ms`, `~~~foo~~`, `#123`, and `[WIP] bar](https://a.b)` stay
        // free of false emphasis/strike/link formatting (only bare `https://a.b` autolinks).
        let safe_start = text.find("snake_case_name").unwrap() as u32;
        let url_start = text.find("https://a.b").unwrap() as u32;
        assert!(
            !decos
                .spans
                .iter()
                .any(|s| s.start >= safe_start && s.end <= url_start),
            "false styling in safe line: {:?}",
            decos
                .spans
                .iter()
                .filter(|s| s.start >= safe_start && s.end <= url_start)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn utf8_escapes_and_shortcuts_beside_multibyte_chars_never_panic() {
        let dark = Kit::neutral(true);
        // Backslash before multi-byte UTF-8 inside emphasis/strike/links must never panic.
        for sample in [
            "*\\中*",
            "**\\🎉**",
            "***\\é***",
            "~~\\あ~~",
            "[\\中](https://t3.codes)",
            "`\\🎉`",
            "```rust\n// 日本語\nlet s = \"🎉\";\n```",
        ] {
            let decos = composer_decorations_for_text(sample, None, &dark);
            for s in &decos.spans {
                assert!(sample.is_char_boundary(s.start as usize));
                assert!(sample.is_char_boundary(s.end as usize));
            }
        }

        // Formatting shortcuts adjacent to CJK / emoji / accented chars must never panic.
        let mut ed1 = new_edit("中a");
        ed1.set_caret("中".len());
        assert!(handle_markdown_key(&mut ed1, &cmd('i', false)));
        assert_eq!(ed1.text, "中**a");

        let mut ed2 = new_edit("🙂");
        ed2.set_caret(0);
        assert!(handle_markdown_key(&mut ed2, &cmd('e', false)));
        assert_eq!(ed2.text, "``🙂");

        let mut ed3 = new_edit("中文");
        ed3.set_caret("中".len());
        assert!(handle_markdown_key(&mut ed3, &cmd('x', true)));
        assert_eq!(ed3.text, "中~~~~文");

        let mut ed4 = new_edit("🎉hello world");
        let hs = "🎉".len();
        ed4.set_selection(hs, hs + 5);
        assert!(handle_markdown_key(&mut ed4, &cmd('b', false)));
        assert_eq!(ed4.text, "🎉**hello** world");
    }

    #[test]
    fn linear_time_on_adversarial_unmatched_delimiters_and_json_underscores() {
        let dark = Kit::neutral(true);
        let mut adversarial = String::from("x ");
        for _ in 0..4000 {
            adversarial.push_str("_ ");
        }
        let start = std::time::Instant::now();
        let decos = composer_decorations_for_text(&adversarial, None, &dark);
        let elapsed = start.elapsed();
        assert!(decos.spans.is_empty());
        assert!(
            elapsed < std::time::Duration::from_millis(100),
            "8KB adversarial `_ ` input took {elapsed:?} (must be linear!)"
        );

        let mut json_blob = String::from("{");
        for i in 0..2000 {
            if i > 0 {
                json_blob.push(',');
            }
            json_blob.push_str("\"_id\":1");
        }
        json_blob.push('}');
        let start2 = std::time::Instant::now();
        let _ = composer_decorations_for_text(&json_blob, None, &dark);
        let elapsed2 = start2.elapsed();
        assert!(
            elapsed2 < std::time::Duration::from_millis(100),
            "16KB JSON `_id` input took {elapsed2:?} (must be linear!)"
        );
    }

    #[test]
    fn empty_line_strike_shortcut_does_not_open_tilde_fence() {
        let dark = Kit::neutral(true);
        let mut ed = new_edit("\nnormal prose below");
        ed.set_caret(0);
        assert!(handle_markdown_key(&mut ed, &cmd('x', true)));
        assert_eq!(ed.text, "~~~~\nnormal prose below");
        assert_eq!(ed.focus, 2);

        let decos = composer_decorations(&ed, &dark);
        assert!(
            !has_span(&decos, &ed.text, "normal prose below", |s| s.mono),
            "~~~~ with caret in middle must NOT turn text below into a tilde code block"
        );
    }

    #[test]
    fn neighboring_and_multi_span_unwraps_never_corrupt_text() {
        // ⌘E on `or` between `` `foo` `` and `` `bar` `` must wrap `or`, never corrupt into `fooorbar`.
        let mut ed = new_edit("`foo` or `bar`");
        let or_pos = ed.text.find("or").unwrap();
        ed.set_selection(or_pos, or_pos + 2);
        assert!(handle_markdown_key(&mut ed, &cmd('e', false)));
        assert_eq!(ed.text, "`foo` `or` `bar`");

        // ⌘B on `b` between `**a**` and `**c**` must NOT merge into `**abc**`.
        let mut bold_mid = new_edit("**a**b**c**");
        bold_mid.set_selection(5, 6);
        assert!(handle_markdown_key(&mut bold_mid, &cmd('b', false)));
        assert_eq!(bold_mid.text, "**a****b****c**");

        // ⌘B on full `**a** and **b**` must NOT strip outer stars to `a** and **b`.
        let mut multi_bold = new_edit("**a** and **b**");
        multi_bold.set_selection(0, multi_bold.text.len());
        assert!(handle_markdown_key(&mut multi_bold, &cmd('b', false)));
        assert_ne!(multi_bold.text, "a** and **b");

        // ⌘I between opening stars of `**word**` must NOT delete the opening `**`.
        let mut split_star = new_edit("**word**");
        split_star.set_caret(1);
        assert!(handle_markdown_key(&mut split_star, &cmd('i', false)));
        assert_eq!(split_star.text, "****word**");

        // ⌘E before opening backtick of a second span inserts a new pair instead of stepping in.
        let mut next_span = new_edit("`a` then `c`");
        let before_c = next_span.text.find("`c`").unwrap();
        next_span.set_caret(before_c);
        assert!(handle_markdown_key(&mut next_span, &cmd('e', false)));
        assert_eq!(next_span.text, "`a` then ```c`");
        assert_eq!(next_span.focus, before_c + 1);

        // ⇧⌘X on `a` inside `~~~a~~~` must NOT strip to `~a~`.
        let mut tilde3 = new_edit("~~~a~~~");
        tilde3.set_selection(3, 4);
        assert!(handle_markdown_key(&mut tilde3, &cmd('x', true)));
        assert_eq!(tilde3.text, "~~~~~a~~~~~");

        // ⌘I on `check` inside `` `check` `` wraps OUTSIDE backticks (`*`check`*`).
        let mut code_em = new_edit("`check`");
        code_em.set_selection(1, 6);
        assert!(handle_markdown_key(&mut code_em, &cmd('i', false)));
        assert_eq!(code_em.text, "*`check`*");
        assert_eq!(code_em.selected(), "check");
        // Pressing ⌘I again unwraps back to `` `check` ``.
        assert!(handle_markdown_key(&mut code_em, &cmd('i', false)));
        assert_eq!(code_em.text, "`check`");
    }

    #[test]
    fn formatting_shortcuts_ime_guard_fence_enter_selection_and_tab_indent() {
        // IME composition guard: formatting shortcuts must not mutate while preedit is active.
        let mut ime = new_edit("hello");
        ime.ime(&rune::Ime::Preedit(
            "にほん".to_owned(),
            Some((0, 9)),
            Vec::new(),
        ));
        assert!(!handle_markdown_key(&mut ime, &cmd('i', false)));
        assert!(!handle_markdown_key(&mut ime, &cmd('e', false)));
        assert_eq!(ime.text, "hello");
        assert!(ime.is_composing());

        // Plain Enter with a non-empty selection inside a fenced code block replaces with `\n`.
        let mut fence_sel = new_edit("```rust\nlet x = 1;\n");
        let sel_s = fence_sel.text.find("x = 1").unwrap();
        fence_sel.set_selection(sel_s, sel_s + 5);
        assert!(handle_markdown_key(&mut fence_sel, &enter_key(false)));
        assert_eq!(fence_sel.text, "```rust\nlet \n;\n");

        // Formatting shortcuts do NOT insert Markdown syntax inside fenced code bodies.
        let mut in_code = new_edit("```rust\nlet x = 1;\n```");
        let xs = in_code.text.find("let").unwrap();
        in_code.set_selection(xs, xs + 3);
        assert!(!handle_markdown_key(&mut in_code, &cmd('b', false)));
        assert!(!handle_markdown_key(&mut in_code, &cmd('i', false)));
        assert!(!handle_markdown_key(&mut in_code, &cmd('e', false)));
        assert!(!handle_markdown_key(&mut in_code, &cmd('x', true)));

        // Tab / Shift+Tab inside fenced code block indents & outdents.
        in_code.set_caret(xs);
        assert!(handle_markdown_key(&mut in_code, &tab_key(false)));
        assert_eq!(in_code.text, "```rust\n\tlet x = 1;\n```");
        assert!(handle_markdown_key(&mut in_code, &tab_key(true)));
        assert_eq!(in_code.text, "```rust\nlet x = 1;\n```");

        // Tab / Shift+Tab on Markdown list lines indents & outdents by 2 spaces.
        let mut list = new_edit("- first\n- second");
        list.set_caret(list.text.len());
        assert!(handle_markdown_key(&mut list, &tab_key(false)));
        assert_eq!(list.text, "- first\n  - second");
        assert!(handle_markdown_key(&mut list, &tab_key(true)));
        assert_eq!(list.text, "- first\n- second");

        // Tab on a plain paragraph falls through (returns false) for keyboard focus navigation.
        let mut plain = new_edit("hello world");
        plain.set_caret(5);
        assert!(!handle_markdown_key(&mut plain, &tab_key(false)));

        // Selection-surround trims trailing space on `*`/`~` and absorbs duplicate `~`.
        let mut spaced = new_edit("hello world ");
        spaced.set_selection(6, 12);
        assert!(handle_markdown_key(&mut spaced, &text_key("*")));
        assert_eq!(spaced.text, "hello *world* ");
        assert!(handle_markdown_key(&mut spaced, &text_key("*")));
        assert_eq!(spaced.text, "hello **world** ");

        let mut dup_tilde = new_edit("hello world");
        dup_tilde.set_selection(6, 11);
        assert!(handle_markdown_key(&mut dup_tilde, &text_key("~")));
        assert_eq!(dup_tilde.text, "hello ~~world~~");
        assert!(handle_markdown_key(&mut dup_tilde, &text_key("~")));
        assert_eq!(dup_tilde.text, "hello ~~world~~");
    }

    #[test]
    fn decorations_cache_invalidates_on_same_appearance_custom_theme_changes() {
        let mut kit_a = Kit::neutral(true);
        let kit_b = Kit::neutral(true).increased_contrast();
        let sample = "```rust\nfn hello(arg: u32) -> u32 { arg + 42 }\n```\n**café** `日本語` ~~🎉~~";
        let a = composer_decorations_for_text(sample, None, &kit_a);
        let b = composer_decorations_for_text(sample, None, &kit_b);
        assert_ne!(a, b, "increased_contrast change must miss cache");

        kit_a.c.text_contrast = Color::srgb(0xff3333);
        let a2 = composer_decorations_for_text(sample, None, &kit_a);
        assert_ne!(a2, a, "text_contrast change must invalidate SyntaxTheme cache");
        assert_eq!(a2.strikes, a.strikes);

        // Quoted fenced code blocks & list-indented fenced code blocks are recognized.
        let quoted_fence = "> ```rust\n> let x = 1;\n> ```";
        assert!(is_in_code_fence(quoted_fence, quoted_fence.find("let").unwrap()));
        let q_decos = composer_decorations_for_text(quoted_fence, None, &kit_a);
        assert!(has_span(&q_decos, quoted_fence, "let", |s| s.mono));

        let list_fence = "- item\n    ```rust\n    let y = 2;\n    ```";
        assert!(is_in_code_fence(list_fence, list_fence.find("let").unwrap()));
        let l_decos = composer_decorations_for_text(list_fence, None, &kit_a);
        assert!(has_span(&l_decos, list_fence, "let", |s| s.mono));
    }

    #[test]
    fn formatting_shortcuts_full_involution_code_escape_reverse_selection_and_crlf() {
        // 4-way bold + italic involution (`hello` -> `**hello**` -> `***hello***` -> `*hello*` -> `hello`)
        // starting from a reverse selection (`anchor > focus`).
        let mut ed = new_edit("say hello world");
        ed.set_selection(9, 4);
        assert!(handle_markdown_key(&mut ed, &cmd('b', false)));
        assert_eq!(ed.text, "say **hello** world");
        assert_eq!(ed.selected(), "hello");

        assert!(handle_markdown_key(&mut ed, &cmd('i', false)));
        assert_eq!(ed.text, "say ***hello*** world");
        assert_eq!(ed.selected(), "hello");

        assert!(handle_markdown_key(&mut ed, &cmd('b', false)));
        assert_eq!(ed.text, "say *hello* world");
        assert_eq!(ed.selected(), "hello");

        assert!(handle_markdown_key(&mut ed, &cmd('i', false)));
        assert_eq!(ed.text, "say hello world");
        assert_eq!(ed.selected(), "hello");

        // ⌘E with embedded backticks uses multi-backtick escape and unwraps cleanly.
        let mut tick = new_edit("use a`b here");
        tick.set_selection(4, 7);
        assert!(handle_markdown_key(&mut tick, &cmd('e', false)));
        assert_eq!(tick.text, "use ``a`b`` here");
        assert_eq!(tick.selected(), "a`b");
        assert!(handle_markdown_key(&mut tick, &cmd('e', false)));
        assert_eq!(tick.text, "use a`b here");
        assert_eq!(tick.selected(), "a`b");

        // Collapsed caret ⌘E: insert empty pair, delete empty pair, and step past closing tick.
        let mut caret = new_edit("hi ");
        caret.set_caret(3);
        assert!(handle_markdown_key(&mut caret, &cmd('e', false)));
        assert_eq!(caret.text, "hi ``");
        assert_eq!(caret.focus, 4);
        assert!(handle_markdown_key(&mut caret, &cmd('e', false)));
        assert_eq!(caret.text, "hi ");
        assert_eq!(caret.focus, 3);
        assert!(handle_markdown_key(&mut caret, &cmd('e', false)));
        caret.insert("x");
        assert_eq!(caret.text, "hi `x`");
        assert_eq!(caret.focus, 5);
        assert!(handle_markdown_key(&mut caret, &cmd('e', false)));
        assert_eq!(caret.text, "hi `x`");
        assert_eq!(caret.focus, 6);

        // Reverse multi-line selection Tab indent/outdent preserves reverse endpoint direction.
        let mut rev_list = new_edit("- one\n- two");
        rev_list.set_selection(rev_list.text.len(), 2);
        assert!(handle_markdown_key(&mut rev_list, &tab_key(false)));
        assert_eq!(rev_list.text, "  - one\n  - two");
        assert!(rev_list.anchor > rev_list.focus);
        assert!(handle_markdown_key(&mut rev_list, &tab_key(true)));
        assert_eq!(rev_list.text, "- one\n- two");
        assert!(rev_list.anchor > rev_list.focus);

        // CRLF decorations & unclosed fences stay char-boundary safe and properly styled.
        let dark = Kit::neutral(true);
        let crlf = "# Title\r\n**bold** and ~~del~~ and `code`\r\n```rust\r\nlet x = 1;\r\n";
        let decos = composer_decorations_for_text(crlf, None, &dark);
        for s in &decos.spans {
            assert!(crlf.is_char_boundary(s.start as usize));
            assert!(crlf.is_char_boundary(s.end as usize));
        }
        assert!(has_span(&decos, crlf, "Title", |s| s.size.is_some()));
        assert!(has_span(&decos, crlf, "bold", |s| s.weight.is_some()));
        assert!(has_span(&decos, crlf, "code", |s| s.mono && s.bg.is_some()));
        assert!(has_span(&decos, crlf, "let", |s| s.mono));
        let del_s = crlf.find("del").unwrap();
        assert_eq!(decos.strikes, vec![(del_s, del_s + 3, None)]);

        // Unlabeled fence language inference (including case-insensitive SQL).
        assert_eq!(infer_code_language("var a = 1;"), Some("javascript"));
        assert_eq!(infer_code_language("fn main() {}"), Some("rust"));
        assert_eq!(infer_code_language("def foo():\n    pass"), Some("python"));
        assert_eq!(infer_code_language("select id from users"), Some("sql"));
        assert_eq!(infer_code_language("{\"k\": 1}"), Some("json"));
    }

    #[test]
    fn apply_composer_textarea_decorations_sets_strikes_and_inset() {
        let dark = Kit::neutral(true);
        let edit = new_edit("~~old~~ keep");
        let decos = composer_decorations(&edit, &dark);
        assert_eq!(decos.strikes, vec![(2, 5, None)]);

        let built = rune_kit::TextArea::new(&edit)
            .plain()
            .auto_grow(1, 6)
            .decorations(decos.spans)
            .build(&dark);
        let built = apply_composer_textarea_decorations(built, decos.strikes);

        fn find_strikes(el: &El) -> Option<Vec<(u32, u32, Option<Color>)>> {
            if let Some(inp) = el.cold.get().and_then(|c| c.input.as_deref()) {
                return Some(inp.decoration_strikes.clone());
            }
            el.children.iter().find_map(find_strikes)
        }

        assert_eq!(find_strikes(&built), Some(vec![(2, 5, None)]));
    }

    #[test]
    fn html_only_clipboard_fallback_extracts_plain_text_on_plain_edit() {
        let mut ed = new_edit("prefix ");
        assert!(try_paste_html_fallback(
            &mut ed,
            "",
            Some("<p>Hello <b>world</b></p>")
        ));
        assert!(ed.is_plain());
        assert_eq!(ed.text, "prefix Hello world");
    }
}
